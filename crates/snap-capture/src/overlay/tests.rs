use super::{OverlayKey, OverlaySession, OverlayStatus, OverlayTool};
use crate::{AnnotationPrimitive, RgbaFrame, ScreenRect, WindowCandidate, MAGNIFIER_SCALE};

fn desktop() -> RgbaFrame {
    let pixels = (0..240)
        .flat_map(|y| (0..320).flat_map(move |x| [x as u8, y as u8, 200, 255]))
        .collect();
    RgbaFrame::new(320, 240, 144, 192, pixels).unwrap()
}

fn drag(session: &mut OverlaySession, a: (i32, i32), b: (i32, i32)) {
    session.pointer_down(a.0, a.1);
    session.pointer_move(b.0, b.1);
    session.pointer_up(b.0, b.1);
}

#[test]
fn hover_finds_deepest_child_and_click_locks_until_confirm() {
    let child = ScreenRect::new(-105, -65, 25, 14);
    let window = WindowCandidate {
        hwnd: 1,
        title: "test".into(),
        frame_rect: ScreenRect::new(-180, -100, 180, 150),
        child_controls: vec![ScreenRect::new(-115, -70, 90, 60), child],
        is_cloaked: false,
        z_order: 0,
    };
    let mut s = OverlaySession::new(desktop(), -160, -120, vec![window], None).unwrap();
    assert_eq!(s.selection(), None);
    s.pointer_move(-150, -90);
    assert_eq!(s.selection(), Some(ScreenRect::new(-160, -100, 160, 150)));
    s.pointer_move(-100, -60);
    assert_eq!(s.selection(), Some(child));
    let hud = s.magnifier_hud().unwrap();
    assert_eq!(hud.selection, Some(child));
    assert_eq!(hud.cursor, (-100, -60));
    assert_eq!(hud.grid.rgb_hex_at(54, 54), "#3C3CC8");
    drag(&mut s, (-100, -60), (-100, -60));
    s.pointer_move(150, 110);
    assert_eq!(s.selection(), Some(child));
    s.key_down(OverlayKey::Enter);
    s.cancel();
    assert_eq!(s.status(), OverlayStatus::Confirmed);
    let (image, rect) = s.finish().unwrap().unwrap();
    assert_eq!(rect, child);
    assert_eq!(
        image,
        desktop()
            .crop_rect(ScreenRect::new(55, 55, 25, 14))
            .unwrap()
    );
}

#[test]
fn reverse_drag_nudge_and_recall_use_signed_physical_coordinates() {
    let last = ScreenRect::new(130, 90, 30, 30);
    let mut s = OverlaySession::new(desktop(), -160, -120, None, Some(last)).unwrap();
    s.pointer_down(-130, -100);
    s.pointer_move(-159, -119);
    assert_eq!(s.selection(), Some(ScreenRect::new(-159, -119, 30, 20)));
    s.pointer_up(-159, -119);
    for key in [
        OverlayKey::Char('w'),
        OverlayKey::Char('A'),
        OverlayKey::Left,
        OverlayKey::Up,
    ] {
        s.key_down(key);
    }
    assert_eq!(s.selection(), Some(ScreenRect::new(-160, -120, 30, 20)));
    for key in [
        OverlayKey::Char('D'),
        OverlayKey::Char('s'),
        OverlayKey::Right,
        OverlayKey::Down,
    ] {
        s.key_down(key);
    }
    assert_eq!(s.selection(), Some(ScreenRect::new(-158, -118, 30, 20)));
    s.key_down(OverlayKey::Char('R'));
    s.key_down(OverlayKey::Down);
    s.key_down(OverlayKey::Right);
    assert_eq!(s.selection(), Some(last));
    s.confirm();
    let (crop, rect) = s.finish().unwrap().unwrap();
    assert_eq!(rect, last);
    assert_eq!(
        crop,
        desktop()
            .crop_rect(ScreenRect::new(290, 210, 30, 30))
            .unwrap()
    );
}

#[test]
fn preview_mask_border_handles_and_live_marks_never_leak_into_the_crop() {
    let mut s = OverlaySession::new(desktop(), 0, 0, None, None).unwrap();
    drag(&mut s, (20, 30), (109, 99));
    s.pointer_move(319, 239);
    let preview = s.render_overlay_preview();
    assert_eq!(preview.rgb_hex_at(10, 10), "#050564");
    assert_eq!(preview.rgb_hex_at(60, 30), "#00D6FF");
    assert_eq!(preview.rgb_hex_at(60, 31), "#3C1FC8");
    assert_eq!(preview.rgb_hex_at(18, 28), "#00D6FF");
    assert_eq!(preview.rgb_hex_at(110, 80), "#372864");

    s.key_down(OverlayKey::Char('1'));
    s.pointer_down(30, 40);
    s.pointer_move(70, 80);
    assert_eq!(s.render_overlay_preview().rgb_hex_at(30, 40), "#F03740");
    assert!(s.annotations().is_empty());
    s.pointer_up(70, 80);
    s.key_down(OverlayKey::Char('Z'));
    s.key_down(OverlayKey::Enter);
    let (crop, rect) = s.finish().unwrap().unwrap();
    assert_eq!(crop, desktop().crop_rect(rect).unwrap());
}

#[test]
fn tools_position_marks_on_frozen_pixels_and_undo_restores_badge_sequence() {
    let mut s = OverlaySession::new(desktop(), -50, -40, None, None).unwrap();
    drag(&mut s, (-30, -20), (169, 129));
    s.key_down(OverlayKey::Char('1'));
    assert_eq!(s.tool(), OverlayTool::Rectangle);
    drag(&mut s, (-25, -15), (0, 10));
    s.key_down(OverlayKey::Char('2'));
    drag(&mut s, (0, 20), (60, 20));
    s.key_down(OverlayKey::Char('3'));
    for x in [10, 40, 70] {
        drag(&mut s, (x, 50), (x, 50));
    }
    s.key_down(OverlayKey::Char('z'));
    drag(&mut s, (100, 50), (100, 50));
    assert!(matches!(
        s.annotations()[0].primitive,
        AnnotationPrimitive::Rect { .. }
    ));
    assert!(matches!(
        s.annotations()[1].primitive,
        AnnotationPrimitive::Arrow { .. }
    ));
    for (index, mark) in s.annotations()[2..].iter().enumerate() {
        assert_eq!(
            mark.primitive,
            AnnotationPrimitive::StepBadge(index as u32 + 1)
        );
    }
    s.key_down(OverlayKey::Char('4'));
    drag(&mut s, (110, 80), (121, 91));
    assert_eq!(s.annotations()[5].bounds, ScreenRect::new(160, 120, 12, 12));
    assert!(matches!(
        s.annotations()[5].primitive,
        AnnotationPrimitive::Mosaic { .. }
    ));
    s.key_down(OverlayKey::Right);
    s.confirm();
    let (crop, rect) = s.finish().unwrap().unwrap();
    assert_eq!(rect, ScreenRect::new(-29, -20, 200, 150));
    assert_eq!(crop.rgb_hex_at(4, 5), "#F03740");
    assert_eq!(crop.rgb_hex_at(39, 40), "#F03740");
    assert_eq!(crop.rgb_hex_at(35, 63), "#D62432");
    assert_eq!(crop.rgb_hex_at(99, 70), "#785AC8"); // undone badge
    assert_eq!(crop.rgb_hex_at(139, 100), "#A57DC8");
    assert_eq!(crop.rgb_hex_at(150, 111), "#A57DC8");
    assert_eq!(crop.rgb_hex_at(151, 111), "#AC83C8"); // just outside mosaic
}

#[test]
fn magnifier_grid_and_two_hud_lines_fit_each_corner() {
    let mut s = OverlaySession::new(desktop(), -160, -120, None, None).unwrap();
    drag(&mut s, (-160, -120), (159, 119));
    assert_eq!(s.selection(), Some(ScreenRect::new(-160, -120, 320, 240)));
    for (x, y) in [(-160, -120), (159, -120), (-160, 119), (159, 119)] {
        s.pointer_move(x, y);
        let hud = s.magnifier_hud().unwrap();
        assert!(ScreenRect::new(0, 0, 320, 240).encloses(hud.bounds));
        assert_eq!(hud.grid.width, 9 * MAGNIFIER_SCALE);
        assert_eq!(hud.grid.height, 9 * MAGNIFIER_SCALE);
        let preview = s.render_overlay_preview().crop_rect(hud.bounds).unwrap();
        let expected = desktop().rgb_hex_at((x + 160) as u32, (y + 120) as u32);
        assert_eq!(preview.rgb_hex_at(58, 58), expected);
        assert_eq!(preview.rgb_hex_at(52, 52), "#00D6FF");
        assert_eq!(preview.rgb_hex_at(16, 10), "#3D4753");
        for y in [116, 130] {
            let line = preview.crop_rect(ScreenRect::new(0, y, 116, 10)).unwrap();
            assert!(line.pixels.chunks_exact(4).any(|p| p == [255; 4]));
        }
    }
}

#[test]
fn tiny_desktop_extreme_origins_and_cancellation_are_safe() {
    for key in [true, false] {
        let frame = RgbaFrame::new(1, 1, 96, 96, vec![255; 4]).unwrap();
        let mut s = OverlaySession::new(frame, i32::MIN, i32::MAX - 1, None, None).unwrap();
        s.key_down(OverlayKey::Enter);
        assert_eq!(s.status(), OverlayStatus::Active);
        s.pointer_down(0, 0);
        s.pointer_move(i32::MAX, i32::MIN);
        assert_eq!(s.cursor(), (i32::MIN, i32::MAX - 1));
        assert_eq!(s.render_overlay_preview().pixels.len(), 4);
        if key {
            s.key_down(OverlayKey::Escape);
        } else {
            s.right_click();
        }
        s.pointer_up(0, 0);
        s.confirm();
        assert_eq!(s.status(), OverlayStatus::Cancelled);
        assert_eq!(s.finish().unwrap(), None);
    }
}
