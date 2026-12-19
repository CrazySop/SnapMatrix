use super::{
    hit_test_handle, ResizeHandle as H, SelectionAction as Action, SelectionKey as Key,
    SelectionMode as Mode, SelectionSession as Session, SelectionState as State, TargetKind,
};
use crate::{
    AnnotationTool as Tool, CandidateKind, ColorFormat, FrozenDesktop, Modifiers, MonitorRect,
    MonitorScope, Point, RgbaFrame, ScreenRect as R, Shape, SnapCandidate, WindowNode,
};

const NONE: Modifiers = Modifiers {
    alt: false,
    shift: false,
    ctrl: false,
    win: false,
};
const SHIFT: Modifiers = Modifiers {
    shift: true,
    ..NONE
};
const CTRL: Modifiers = Modifiers { ctrl: true, ..NONE };
const ALT: Modifiers = Modifiers { alt: true, ..NONE };

fn desktop() -> FrozenDesktop {
    let a = MonitorRect {
        id: 0,
        x: -200,
        y: -100,
        width: 200,
        height: 300,
        dpi: 144,
        is_primary: false,
    };
    let b = MonitorRect {
        id: 1,
        x: 0,
        y: -100,
        width: 200,
        height: 300,
        dpi: 96,
        is_primary: true,
    };
    FrozenDesktop::new(
        RgbaFrame::new(400, 300, 96, 96, [18, 103, 203, 255].repeat(400 * 300)).unwrap(),
        vec![a, b],
        42,
    )
    .unwrap()
}

fn drag(s: &mut Session<'_>, from: Point, to: Point, m: Modifiers) {
    s.pointer_down(from, m);
    s.pointer_move(to, m);
    s.pointer_up(to, m);
}

fn windows() -> Vec<WindowNode> {
    vec![WindowNode {
        hwnd: 1,
        rect: R::new(0, 0, 140, 140),
        children: vec![WindowNode {
            hwnd: 2,
            rect: R::new(10, 10, 90, 90),
            children: vec![
                WindowNode {
                    hwnd: 3,
                    rect: R::new(20, 20, 30, 30),
                    children: vec![],
                },
                WindowNode {
                    hwnd: 4,
                    rect: R::new(50, 20, 30, 30),
                    children: vec![],
                },
            ],
        }],
    }]
}

#[test]
fn wheel_remainder_ancestor_stability_endpoints_and_pressed_target() {
    let desktop = desktop();
    let mut s = Session::new(&desktop, (25, 25));
    s.set_windows(windows());
    assert_eq!(s.hover().unwrap().hwnd, 3);
    s.wheel(55);
    s.pointer_move((26, 26), NONE);
    s.wheel(65);
    assert_eq!(s.hover().unwrap().hwnd, 2);
    s.wheel(70);
    s.pointer_move((60, 26), NONE);
    assert_eq!(s.hover().unwrap().hwnd, 2);
    s.wheel(50);
    s.wheel(240);
    assert_eq!(s.hover().unwrap().hwnd, 1);
    s.wheel(-60);
    s.wheel(-60);
    assert_eq!(s.hover().unwrap().hwnd, 2);
    s.wheel(-240);
    assert_eq!(s.hover().unwrap().hwnd, 4);
    s.wheel(100);
    s.pointer_move((180, 180), NONE);
    s.pointer_move((25, 25), NONE);
    s.wheel(20);
    assert_eq!(s.hover().unwrap().hwnd, 3);
    s.pointer_down((25, 25), NONE);
    s.set_hit_chain((25, 25), Vec::new());
    s.pointer_move((27, 27), NONE);
    assert_eq!(s.state(), State::Pressed);
    s.pointer_up((27, 27), NONE);
    assert_eq!(s.target().unwrap().rect, R::new(20, 20, 30, 30));
    assert_eq!(s.target().unwrap().kind, TargetKind::Region);
    s.set_mode(Mode::Window);
    assert_eq!(s.hover().unwrap().hwnd, 1);
    s.key_down(Key::Space, NONE, 10);
    s.key_up(Key::Space, 189);
    assert_eq!(s.target().unwrap().kind, TargetKind::Window(1));
    s.key_down(Key::Left, NONE, 200);
    assert_eq!(s.target().unwrap().kind, TargetKind::Region);
}

#[test]
fn uia_refinement_sticks_until_leaving_and_never_retargets_a_press() {
    let d = desktop();
    let mut s = Session::new(&d, (8, 8));
    s.set_windows(windows());
    let root = s.chain()[0];
    let element = SnapCandidate {
        rect: R::new(2, 2, 8, 8),
        kind: CandidateKind::Automation,
        ..root
    };
    s.set_hit_chain((7, 8), vec![element, root]);
    assert_eq!(s.hover(), Some(root));
    s.set_hit_chain((8, 8), vec![element, root]);
    assert_eq!(s.hover(), Some(element));
    s.pointer_down((8, 8), NONE);
    s.set_hit_chain((8, 8), vec![root]);
    s.pointer_up((8, 8), NONE);
    assert_eq!(s.selection(), Some(element.rect));
}

#[test]
fn reverse_drag_threshold_dpi_square_and_extreme_ends() {
    let d = desktop();
    let mut s = Session::new(&d, (-4, 10));
    s.pointer_down((-4, 10), NONE);
    s.pointer_move((-8, 10), NONE);
    assert_eq!(s.state(), State::Pressed);
    s.pointer_move((-9, 10), NONE);
    assert_eq!(s.state(), State::Drawing);
    s.pointer_up((-14, 5), NONE);
    assert_eq!(s.selection(), Some(R::new(-14, 5, 11, 6)));
    s.key_down(Key::Char('d'), NONE, 0);
    assert_eq!(s.selection(), Some(R::new(-13, 5, 11, 6)));
    s.right_click();
    drag(&mut s, (50, 50), (80, 58), SHIFT);
    assert_eq!(s.selection(), Some(R::new(50, 50, 31, 31)));
    s.right_click();
    drag(&mut s, (i32::MAX, i32::MAX), (i32::MIN, i32::MIN), NONE);
    assert_eq!(s.selection(), Some(d.bounds()));
    assert!(s.set_mode(Mode::FullScreen(MonitorScope::CursorMonitor)));
    assert_eq!(s.selection(), Some(d.monitors()[0].bounds()));
    drag(&mut s, (100, 60), (100, 60), NONE);
    assert_eq!(s.selection(), Some(d.monitors()[1].bounds()));
}

#[test]
fn all_eight_handles_flip_across_fixed_anchor_and_undo_in_one_step() {
    let d = desktop();
    let original = R::new(20, 30, 61, 41);
    for (handle, to, flipped, expected) in [
        (H::NW, (90, 90), H::SE, R::new(80, 70, 11, 21)),
        (H::N, (50, 90), H::S, R::new(20, 70, 61, 21)),
        (H::NE, (10, 90), H::SW, R::new(10, 70, 11, 21)),
        (H::E, (10, 50), H::W, R::new(10, 30, 11, 41)),
        (H::SE, (10, 10), H::NW, R::new(10, 10, 11, 21)),
        (H::S, (50, 10), H::N, R::new(20, 10, 61, 21)),
        (H::SW, (90, 10), H::NE, R::new(80, 10, 11, 21)),
        (H::W, (90, 50), H::E, R::new(80, 30, 11, 41)),
    ] {
        let mut s = Session::new(&d, (0, 0));
        s.lock_rect(original);
        let start = handle.center(original);
        assert_eq!(hit_test_handle(original, start, 96), Some(handle));
        s.pointer_down(start, NONE);
        s.pointer_move(to, NONE);
        assert_eq!(s.active_handle(), Some(flipped));
        assert_eq!(s.state(), State::Resizing);
        s.pointer_up(to, NONE);
        assert_eq!(s.selection(), Some(expected));
        assert!(s.undo());
        assert_eq!(s.selection(), Some(original));
        assert!(s.redo());
        assert_eq!(s.selection(), Some(expected));
    }
}

#[test]
fn handle_hit_dpi_ties_edge_aspect_and_boundary() {
    let d = desktop();
    let r = R::new(20, 30, 80, 40);
    assert_eq!(hit_test_handle(r, (9, 19), 144), Some(H::NW));
    assert_eq!(hit_test_handle(r, (9, 19), 96), None);
    assert_eq!(hit_test_handle(r, (40, 28), 96), Some(H::N));
    assert_eq!(hit_test_handle(R::new(2, 2, 1, 1), (2, 2), 96), Some(H::NW));
    let mut s = Session::new(&d, (0, 0));
    s.lock_rect(r);
    drag(&mut s, (99, 69), (179, 80), SHIFT);
    assert_eq!(s.selection(), Some(R::new(20, 30, 160, 80)));
    s.undo();
    drag(&mut s, (99, 49), (139, 49), SHIFT);
    assert_eq!(s.selection(), Some(R::new(20, 20, 120, 60)));
    s.undo();
    drag(&mut s, (99, 69), (i32::MAX, i32::MAX), NONE);
    assert_eq!(s.selection(), Some(R::new(20, 30, 180, 170)));
    s.undo();
    drag(&mut s, (104, 74), (199, 199), NONE);
    assert_eq!(s.selection(), Some(R::new(20, 30, 180, 170)));
    s.undo();
    drag(&mut s, (99, 69), (20, 30), NONE);
    assert_eq!(s.selection(), Some(R::new(20, 30, 1, 1)));
    drag(&mut s, (20, 30), (-100, -50), ALT);
    assert_eq!(s.selection(), Some(R::new(-100, -50, 1, 1)));
}

#[test]
fn move_clamps_without_drift_cancel_rolls_back_and_keys_nudge_physical_edges() {
    let d = desktop();
    let mut s = Session::new(&d, (-1, 0));
    s.key_down(Key::Right, NONE, 1);
    assert_eq!(s.cursor(), (0, 0));
    s.key_down(Key::Char('w'), NONE, 2);
    assert_eq!(s.cursor(), (0, -1));
    let r = R::new(-50, -40, 100, 80);
    s.lock_rect(r);
    s.pointer_down((0, 0), NONE);
    s.pointer_move((199, 180), SHIFT);
    assert_eq!(s.state(), State::Moving);
    assert_eq!(s.selection(), Some(R::new(100, -40, 100, 80)));
    s.pointer_move((10, 8), SHIFT);
    assert_eq!(s.selection(), Some(R::new(-40, -40, 100, 80)));
    s.cancel_gesture();
    assert_eq!(s.selection(), Some(r));
    s.key_down(Key::Right, CTRL, 0);
    s.key_down(Key::Down, CTRL, 0);
    s.key_down(
        Key::Left,
        Modifiers {
            shift: true,
            ..CTRL
        },
        0,
    );
    s.key_down(
        Key::Up,
        Modifiers {
            shift: true,
            ..CTRL
        },
        0,
    );
    assert_eq!(s.selection(), Some(R::new(-51, -41, 102, 82)));
    assert_eq!(s.key_down(Key::Char('s'), CTRL, 0), Action::SaveAs);
    let target = s.target().unwrap();
    assert_eq!(s.confirm(), Action::Commit(target));
    assert_eq!(s.state(), State::Committing);
    assert_eq!(s.confirm(), Action::None);
    assert_eq!(s.right_click(), Action::None);
    s.retry_editing();
    assert_eq!(s.state(), State::Locked);
}

#[test]
fn peek_defers_release_and_standalone_shift_only_changes_the_format() {
    let d = desktop();
    let mut s = Session::new(&d, (0, 0));
    assert_eq!(s.confirm(), Action::None);
    assert_eq!(
        s.key_down(Key::Char('c'), NONE, 0),
        Action::CopyColor("#1267CB".into())
    );
    s.key_down(Key::Shift, SHIFT, 10);
    s.key_up(Key::Shift, 20);
    assert_eq!(
        s.key_down(Key::Char('C'), NONE, 30),
        Action::CopyColor("RGB(18, 103, 203)".into())
    );
    s.key_down(Key::Space, NONE, 40);
    s.tick(219);
    assert!(!s.peek_hide_chrome());
    s.tick(220);
    assert!(s.peek_hide_chrome());
    s.key_down(Key::Shift, SHIFT, 230);
    s.pointer_down((0, 0), SHIFT);
    s.pointer_move((20, 30), SHIFT);
    s.key_up(Key::Shift, 240);
    assert_eq!(s.color_format(), ColorFormat::Rgb);
    s.key_up(Key::Space, 260);
    assert!(s.peek_hide_chrome());
    s.pointer_up((20, 30), NONE);
    assert!(!s.peek_hide_chrome());
    s.right_click();
    s.key_down(Key::Space, NONE, 270);
    s.key_up(Key::Space, 300);
    assert_eq!(s.selection(), Some(R::new(20, 30, 1, 1)));
}

#[test]
fn text_ime_and_two_stage_right_click_keep_drafts_recoverable() {
    let d = desktop();
    let mut s = Session::new(&d, (0, 0));
    s.lock_rect(d.bounds());
    s.set_tool(Tool::Text);
    drag(&mut s, (10, 20), (10, 20), NONE);
    assert!(s.is_editing_text());
    s.update_text("输入中\nあいう".into());
    for c in "1234CZWASD".chars() {
        assert_eq!(s.key_down(Key::Char(c), NONE, 0), Action::None);
    }
    s.key_down(Key::Space, NONE, 0);
    s.tick(200);
    assert!(!s.peek_hide_chrome());
    s.key_down(Key::Enter, NONE, 0);
    assert!(s.is_editing_text());
    assert_eq!(s.tool(), Tool::Text);
    assert_eq!(s.target().unwrap().rect, d.bounds());
    s.key_down(Key::Enter, CTRL, 0);
    assert_eq!(s.scene().items().len(), 1);
    s.set_tool(Tool::Select);
    s.double_click((15, 23));
    assert!(s.is_editing_text());
    s.update_text("discard".into());
    s.key_down(Key::Escape, NONE, 0);
    assert!(matches!(&s.scene().items()[0].shape,Shape::Text{text,..} if text=="输入中\nあいう"));
    s.set_tool(Tool::Pen);
    s.pointer_down((60, 80), NONE);
    assert_eq!(s.state(), State::Annotating);
    s.right_click();
    assert_eq!(s.state(), State::Locked);
    assert_eq!(s.scene().items().len(), 1);
    s.open_annotation_panel();
    s.right_click();
    assert_eq!(s.state(), State::Locked);
    s.right_click();
    assert_eq!(s.state(), State::Hover);
    assert!(s.undo());
    assert_eq!(s.state(), State::Locked);
    assert_eq!(s.scene().items().len(), 1);
    assert!(s.redo());
    assert_eq!(s.right_click(), Action::Cancel);
    assert_eq!(s.state(), State::Cancelled);
    assert_eq!(s.confirm(), Action::None);
}

#[test]
fn tools_snap_pick_move_delete_and_restore_badges_without_renumbering() {
    let d = desktop();
    let mut s = Session::new(&d, (0, 0));
    s.lock_rect(d.bounds());
    s.set_tool(Tool::Rect);
    drag(&mut s, (-80, -20), (-65, 0), SHIFT);
    assert_eq!(
        s.scene().items()[0].shape,
        Shape::Rect(R::new(-80, -20, 21, 21))
    );
    s.set_tool(Tool::Ellipse);
    drag(&mut s, (-20, 20), (-10, 50), SHIFT);
    assert_eq!(
        s.scene().items()[1].shape,
        Shape::Ellipse(R::new(-20, 20, 31, 31))
    );
    s.set_tool(Tool::Arrow);
    drag(&mut s, (5, 5), (45, 35), SHIFT);
    assert_eq!(
        s.scene().items()[2].shape,
        Shape::Arrow {
            from: (5, 5),
            to: (40, 40)
        }
    );
    s.set_tool(Tool::StepBadge);
    for i in [20, 60, 100] {
        drag(&mut s, (i, 100), (i, 100), NONE);
    }
    assert!(s.undo());
    assert_eq!(s.scene().next_step(), 3);
    drag(&mut s, (110, 100), (110, 100), NONE);
    assert!(!s.redo());
    s.set_tool(Tool::Select);
    drag(&mut s, (60, 100), (60, 130), NONE);
    assert_eq!(s.picked(), Some(4));
    assert_eq!(
        s.scene().items()[4].shape,
        Shape::StepBadge {
            center: (60, 130),
            number: 2
        }
    );
    s.key_down(Key::Delete, NONE, 0);
    assert_eq!(
        s.scene().items()[4].shape,
        Shape::StepBadge {
            center: (110, 100),
            number: 3
        }
    );
    assert_eq!(s.scene().next_step(), 4);
    assert!(s.undo());
    assert!(s.undo());
    assert_eq!(
        s.scene().items()[4].shape,
        Shape::StepBadge {
            center: (60, 100),
            number: 2
        }
    );
}
