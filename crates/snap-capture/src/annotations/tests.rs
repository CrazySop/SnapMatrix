use super::{
    arrow, render_cropped_output, Annotation, AnnotationScene, AnnotationTool as Tool, Shape,
};
use crate::{FrozenDesktop, Modifiers, MonitorRect, RgbaFrame, ScreenRect as R, SelectionSession};

fn desktop(pixels: Vec<u8>) -> FrozenDesktop {
    let m = MonitorRect {
        id: 0,
        x: -64,
        y: -32,
        width: 128,
        height: 96,
        dpi: 144,
        is_primary: true,
    };
    FrozenDesktop::new(
        RgbaFrame::new(128, 96, 144, 144, pixels).unwrap(),
        vec![m],
        1,
    )
    .unwrap()
}
fn mark(tool: Tool, shape: Shape) -> Annotation {
    Annotation {
        shape,
        style: tool.defaults(),
    }
}

#[test]
fn only_committed_marks_reach_crop_and_raw_magnifier_does_not_change() {
    let pixels = [1, 2, 3, 255].repeat(128 * 96);
    let d = desktop(pixels.clone());
    let mut s = SelectionSession::new(&d, (0, 0));
    let crop = R::new(-6, -4, 18, 20);
    s.lock_rect(crop);
    s.set_tool(Tool::Rect);
    let m = Modifiers::default();
    s.pointer_down((-4, -1), m);
    s.pointer_move((6, 10), m);
    assert!(s.draft().is_some());
    let raw = render_cropped_output(&d, crop, s.scene()).unwrap();
    assert_eq!(raw.pixels, [1, 2, 3, 255].repeat(18 * 20));
    s.pointer_up((6, 10), m);
    let out = render_cropped_output(&d, crop, s.scene()).unwrap();
    assert_eq!((out.width, out.height, out.dpi_x), (18, 20, 144));
    assert_eq!(out.rgb_hex_at(2, 3), "#F03740");
    assert_eq!(out.rgb_hex_at(5, 7), "#010203");
    assert_eq!(d.sample_magnifier((-4, -1)).unwrap().rgb, [1, 2, 3]);
    assert_eq!(d.frame().pixels, pixels);
    assert!(s.undo());
    assert_eq!(render_cropped_output(&d, crop, s.scene()).unwrap(), raw);
    assert!(render_cropped_output(&d, R::new(-80, -4, 18, 20), s.scene()).is_err());
}

#[test]
fn one_crossing_highlighter_blends_once_two_strokes_blend_twice() {
    let d = desktop([0, 0, 0, 255].repeat(128 * 96));
    let mut scene = AnnotationScene::new();
    let mut stroke = mark(
        Tool::Highlighter,
        Shape::Highlighter(vec![(-30, 0), (30, 0), (0, -25), (0, 25)]),
    );
    stroke.style.color = [255; 3];
    scene.push(stroke.clone());
    let r = R::new(-36, -28, 72, 56);
    let out = render_cropped_output(&d, r, &scene).unwrap();
    assert_eq!(out.rgb_hex_at(36, 28), "#595959");
    assert_eq!(out.rgb_hex_at(16, 28), "#595959");
    assert_eq!(out.rgb_hex_at(2, 28), "#595959"); // round cap
    assert_eq!(out.rgb_hex_at(1, 23), "#000000");
    scene.push(stroke);
    assert_eq!(
        render_cropped_output(&d, r, &scene)
            .unwrap()
            .rgb_hex_at(36, 28),
        "#939393"
    );
}

#[test]
fn privacy_filters_replace_pixels_at_crop_edges_without_hidden_alpha() {
    let pixels = (0..96u8)
        .flat_map(|y| (0..128u8).map(move |x| [x, y, 123, 127]))
        .flatten()
        .collect::<Vec<_>>();
    let d = desktop(pixels.clone());
    let crop = R::new(-6, -6, 15, 15);
    let mut scene = AnnotationScene::new();
    let mut tile = mark(Tool::Mosaic, Shape::Mosaic(R::new(-8, -6, 14, 6)));
    tile.style.block_size = 6;
    assert!(scene.push(tile));
    let mut blur = mark(Tool::Blur, Shape::Blur(R::new(-6, 0, 12, 9)));
    blur.style.blur_radius = 4;
    assert!(scene.push(blur));
    let mut redact = mark(Tool::SolidRedact, Shape::SolidRedact(R::new(4, 2, 5, 7)));
    redact.style.color = [9, 8, 7];
    scene.push(redact);
    let out = render_cropped_output(&d, crop, &scene).unwrap();
    assert_eq!(&out.pixels[0..4], &[59, 28, 123, 255]); // clipped first block, x=58..61
    assert_eq!(&out.pixels[16..20], &[64, 28, 123, 255]);
    assert_eq!(&out.pixels[360..364], &[60, 34, 123, 255]); // 5x5 edge kernel
    assert_eq!(&out.pixels[896..900], &[9, 8, 7, 255]);
    assert_eq!(&out.pixels[56..60], &[72, 26, 123, 127]); // outside
    assert_eq!(out.pixels.len(), 900);
    assert_eq!(d.frame().pixels, pixels);
}

#[test]
fn opaque_filters_cannot_reveal_transparent_source_rgb() {
    let d = desktop([255, 85, 170, 0].repeat(128 * 96));
    let mut scene = AnnotationScene::new();
    scene.push(mark(Tool::Mosaic, Shape::Mosaic(R::new(-5, -5, 5, 10))));
    scene.push(mark(Tool::Blur, Shape::Blur(R::new(0, -5, 5, 10))));
    let result = render_cropped_output(&d, R::new(-5, -5, 10, 10), &scene).unwrap();
    assert_eq!(result.pixels, [0, 0, 0, 255].repeat(100));
}

#[test]
fn ellipse_pen_arrow_badge_and_multiline_text_rasterize_at_image_scale() {
    let d = desktop([0, 0, 0, 255].repeat(128 * 96));
    let mut scene = AnnotationScene::new();
    for a in [
        mark(Tool::Ellipse, Shape::Ellipse(R::new(-60, -30, 30, 30))),
        mark(Tool::Pen, Shape::Pen(vec![(-10, -12), (0, -12), (18, -9)])),
        mark(
            Tool::Arrow,
            Shape::Arrow {
                from: (-60, 44),
                to: (50, 44),
            },
        ),
        mark(
            Tool::StepBadge,
            Shape::StepBadge {
                center: (40, -16),
                number: 0,
            },
        ),
        mark(
            Tool::Text,
            Shape::Text {
                at: (-60, 0),
                text: "AZ\n文字".into(),
            },
        ),
    ] {
        assert!(scene.push(a));
    }
    let out = render_cropped_output(&d, d.bounds(), &scene).unwrap();
    assert_eq!(out.rgb_hex_at(19, 3), "#F03740");
    assert_eq!(out.rgb_hex_at(19, 17), "#000000");
    assert_eq!(out.rgb_hex_at(54, 20), "#F03740");
    assert_eq!(out.rgb_hex_at(105, 76), "#F03740");
    assert_eq!(out.rgb_hex_at(106, 72), "#F03740");
    assert_eq!(out.rgb_hex_at(106, 80), "#F03740");
    assert_eq!(out.rgb_hex_at(94, 16), "#F03740");
    assert_eq!(out.rgb_hex_at(91, 16), "#000000");
    for y in [32, 54] {
        let row = out.crop_rect(R::new(4, y, 50, 20)).unwrap();
        assert!(row.pixels.chunks_exact(4).any(|p| p[0] > 100));
    }
    assert_eq!(arrow((0, 0), (80, 0), 5)[1].1 .0, 60.0);
    assert!(arrow((0, 0), (4, 0), 5)[1].1 .0 > 0.0);
}

#[test]
fn history_holds_a_hundred_edits_and_invalid_parameters_are_rejected() {
    let mut scene = AnnotationScene::new();
    for x in 0..105 {
        assert!(scene.push(mark(
            Tool::StepBadge,
            Shape::StepBadge {
                center: (x, 0),
                number: 0
            }
        )));
    }
    for _ in 0..100 {
        assert!(scene.undo());
    }
    assert!(!scene.undo());
    assert_eq!((scene.items().len(), scene.next_step()), (5, 6));
    for _ in 0..100 {
        assert!(scene.redo());
    }
    assert_eq!(scene.next_step(), 106);
    assert!(!scene.redo());
    let mut bad = mark(Tool::Blur, Shape::Blur(R::new(0, 0, 2, 2)));
    bad.style.blur_radius = 0;
    assert!(!scene.push(bad));
    assert!(!scene.push(mark(Tool::Pen, Shape::Pen(vec![]))));
}
