//! Pure capture interaction. A host feeds physical points, key edges and a
//! monotonic clock in milliseconds. It owns mouse capture and all actual UI.
use super::{
    clamp_point,
    geometry::{drag, moved, resize},
    hit_test_handle, ResizeHandle,
};
use crate::{
    hit_chain, Annotation, AnnotationScene, AnnotationTool, CandidateKind, ColorFormat, Edge,
    FrozenDesktop, HitChain, Modifiers, MonitorScope, Point, RegionSelection, ScreenRect, Shape,
    SnapCandidate, ToolOptions, WindowNode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionState {
    Hover,
    Pressed,
    Drawing,
    Locked,
    Moving,
    Resizing,
    Annotating,
    Committing,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    Region,
    Window,
    FullScreen(MonitorScope),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Region,
    Window(isize),
    Monitor(MonitorScope),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionTarget {
    pub rect: ScreenRect,
    pub kind: TargetKind,
}
impl SelectionTarget {
    fn region(rect: ScreenRect) -> Self {
        Self {
            rect,
            kind: TargetKind::Region,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKey {
    Left,
    Right,
    Up,
    Down,
    Char(char),
    Enter,
    Escape,
    Space,
    Shift,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionAction {
    None,
    CopyColor(String),
    SaveAs,
    Commit(SelectionTarget),
    Cancel,
}

#[derive(Clone, Copy)]
enum Drag {
    Draw(Option<SelectionTarget>),
    Move,
    Resize(ResizeHandle),
}

#[derive(Clone, Copy)]
enum Gesture {
    Pressed(Drag, u32),
    Drag(Drag),
    Paint,
    Item(usize),
    Text(Option<usize>),
    Panel,
}

pub struct SelectionSession<'a> {
    desktop: &'a FrozenDesktop,
    windows: Vec<WindowNode>,
    cursor: Point,
    mode: SelectionMode,
    chain: HitChain,
    depth: usize,
    remainder: i32,
    stepped: bool,
    start: Point,
    gesture: Option<Gesture>,
    preview: Option<ScreenRect>,
    handle: Option<ResizeHandle>,
    scene: AnnotationScene,
    tool: AnnotationTool,
    options: ToolOptions,
    draft: Option<Annotation>,
    picked: Option<usize>,
    terminal: Option<SelectionState>,
    color_format: ColorFormat,
    shift_tap: bool,
    space_since: Option<u64>,
    peek_hide_chrome: bool,
}

impl<'a> SelectionSession<'a> {
    pub fn new(desktop: &'a FrozenDesktop, cursor: Point) -> Self {
        let cursor = clamp_point(cursor, desktop.bounds());
        Self {
            desktop,
            windows: Vec::new(),
            cursor,
            mode: SelectionMode::Region,
            chain: Vec::new(),
            depth: 0,
            remainder: 0,
            stepped: false,
            start: cursor,
            gesture: None,
            preview: None,
            handle: None,
            scene: AnnotationScene::new(),
            tool: AnnotationTool::Select,
            options: AnnotationTool::Select.defaults(),
            draft: None,
            picked: None,
            terminal: None,
            color_format: ColorFormat::Hex,
            shift_tap: false,
            space_since: None,
            peek_hide_chrome: false,
        }
    }

    pub fn state(&self) -> SelectionState {
        use SelectionState::*;
        if let Some(state) = self.terminal {
            return state;
        }
        match self.gesture {
            Some(Gesture::Pressed(..)) => Pressed,
            Some(Gesture::Drag(Drag::Draw(_))) => Drawing,
            Some(Gesture::Drag(Drag::Move)) => Moving,
            Some(Gesture::Drag(Drag::Resize(_))) => Resizing,
            Some(_) => Annotating,
            None if self.target().is_some() => Locked,
            None => Hover,
        }
    }
    pub fn cursor(&self) -> Point {
        self.cursor
    }
    pub fn scene(&self) -> &AnnotationScene {
        &self.scene
    }
    pub fn draft(&self) -> Option<&Annotation> {
        self.draft.as_ref()
    }
    pub fn picked(&self) -> Option<usize> {
        self.picked
    }
    pub fn target(&self) -> Option<SelectionTarget> {
        self.scene.target()
    }
    pub fn tool(&self) -> AnnotationTool {
        self.tool
    }
    pub fn options(&self) -> ToolOptions {
        self.options
    }
    pub fn mode(&self) -> SelectionMode {
        self.mode
    }
    pub fn active_handle(&self) -> Option<ResizeHandle> {
        self.handle
    }
    pub fn is_editing_text(&self) -> bool {
        matches!(self.gesture, Some(Gesture::Text(_)))
    }
    pub fn peek_hide_chrome(&self) -> bool {
        self.peek_hide_chrome
    }
    pub fn color_format(&self) -> ColorFormat {
        self.color_format
    }
    pub fn chain(&self) -> &[SnapCandidate] {
        &self.chain
    }
    pub fn hover(&self) -> Option<SnapCandidate> {
        self.chain.get(self.depth).copied()
    }
    pub fn selection(&self) -> Option<ScreenRect> {
        self.preview
            .or_else(|| self.target().map(|t| t.rect))
            .or_else(|| {
                if let Some(Gesture::Pressed(Drag::Draw(t), _)) = self.gesture {
                    return t.map(|t| t.rect);
                }
                self.hover().map(|c| c.rect)
            })
    }
    fn idle(&self) -> bool {
        self.gesture.is_none() && self.terminal.is_none()
    }
    fn dpi(&self) -> u32 {
        self.desktop
            .monitors()
            .iter()
            .find(|m| m.bounds().contains(self.cursor.0, self.cursor.1))
            .map_or(96, |m| m.dpi)
    }
    fn candidate(&self) -> Option<SelectionTarget> {
        let c = self.hover()?;
        Some(SelectionTarget {
            rect: c.rect,
            kind: if c.kind == CandidateKind::Window {
                TargetKind::Window(c.hwnd)
            } else {
                TargetKind::Region
            },
        })
    }

    /// Supply the external HWND tree after the freeze. Late updates never
    /// replace the target saved at pointer down.
    pub fn set_windows(&mut self, windows: Vec<WindowNode>) {
        self.windows = windows;
        if self.windows.is_empty() {
            self.chain.clear();
            self.depth = 0;
        }
        self.refresh_hover();
    }
    fn refresh_hover(&mut self) {
        if self.state() != SelectionState::Hover {
            return;
        }
        let (x, y) = self.cursor;
        let mut chain = if self.windows.is_empty() {
            self.chain
                .iter()
                .filter(|c| c.rect.contains(x, y))
                .copied()
                .collect()
        } else {
            hit_chain(x, y, &self.windows)
        };
        // Preserve the settled branch on small moves and on pointer-down.
        // The HWND tree by itself contains only the root for such applications.
        if chain.len() == 1
            && chain.last() == self.chain.last()
            && self
                .chain
                .first()
                .is_some_and(|c| c.kind == CandidateKind::Automation)
        {
            chain = self
                .chain
                .iter()
                .filter(|c| c.rect.contains(x, y))
                .copied()
                .collect();
        }
        self.set_hit_chain(self.cursor, chain);
    }

    /// An optional settled UIA result must match both the point and root.
    pub fn set_hit_chain(&mut self, at: Point, mut chain: HitChain) {
        if self.state() != SelectionState::Hover || at != self.cursor {
            return;
        }
        if chain
            .first()
            .is_some_and(|c| c.kind == CandidateKind::Automation)
            && self.chain.last() != chain.last()
        {
            return;
        }
        let bounds = self.desktop.bounds();
        chain.retain_mut(|c| {
            let Some(rect) = bounds.intersection(c.rect) else {
                return false;
            };
            c.rect = rect;
            rect.contains(at.0, at.1) && self.desktop.valid_selection(rect)
        });
        chain.reverse();
        chain.dedup_by_key(|c| c.rect);
        chain.reverse();
        if chain.windows(2).any(|w| !w[1].rect.encloses(w[0].rect)) {
            return;
        }
        let same = self.chain.last() == chain.last();
        let current = self
            .hover()
            .filter(|c| same && c.rect.contains(at.0, at.1))
            .and_then(|c| chain.iter().position(|n| *n == c));
        if current.is_none() {
            self.remainder = 0;
            self.stepped = false;
        }
        self.depth = if self.stepped {
            current.unwrap_or(0)
        } else if self.mode == SelectionMode::Window {
            chain.len().saturating_sub(1)
        } else {
            0
        };
        self.chain = chain;
    }
    pub fn wheel(&mut self, delta: i32) {
        self.shift_tap = false;
        if self.state() != SelectionState::Hover || self.chain.is_empty() {
            return;
        }
        let total = i64::from(self.remainder) + i64::from(delta);
        self.remainder = (total % 120) as i32;
        if total.abs() >= 120 {
            self.depth =
                (self.depth as i64 + total / 120).clamp(0, self.chain.len() as i64 - 1) as usize;
            self.stepped = true;
        }
    }

    pub fn set_mode(&mut self, mode: SelectionMode) -> bool {
        if !self.idle() {
            return false;
        }
        match mode {
            SelectionMode::FullScreen(scope) => {
                let Ok(rect) = self.desktop.scope_rect(scope, self.cursor) else {
                    return false;
                };
                self.scene.select(Some(SelectionTarget {
                    rect,
                    kind: TargetKind::Monitor(scope),
                }));
            }
            SelectionMode::Window => self.scene.select(None),
            SelectionMode::Region => (),
        }
        self.mode = mode;
        self.reset_tool();
        self.stepped = false;
        self.remainder = 0;
        self.refresh_hover();
        true
    }

    pub fn lock_rect(&mut self, rect: ScreenRect) -> bool {
        if !self.idle() || !self.desktop.valid_selection(rect) {
            return false;
        }
        self.scene.select(Some(SelectionTarget::region(rect)));
        self.mode = SelectionMode::Region;
        self.reset_tool();
        true
    }

    fn lock_at(&mut self, at: Point, candidate: Option<SelectionTarget>) {
        let target =
            candidate.unwrap_or_else(|| SelectionTarget::region(ScreenRect::new(at.0, at.1, 1, 1)));
        if self.desktop.valid_selection(target.rect) {
            self.scene.select(Some(target));
        }
    }
    fn reset_tool(&mut self) {
        self.picked = None;
        self.tool = AnnotationTool::Select;
        self.options = self.tool.defaults();
    }
    pub fn set_tool(&mut self, tool: AnnotationTool) {
        if matches!(self.gesture, Some(Gesture::Panel)) {
            self.cancel_gesture();
        }
        if self.state() == SelectionState::Locked {
            self.picked = None;
            self.tool = tool;
            self.options = tool.defaults();
        }
    }
    pub fn open_annotation_panel(&mut self) {
        if self.state() == SelectionState::Locked {
            self.gesture = Some(Gesture::Panel);
        }
    }
    pub fn set_options(&mut self, options: ToolOptions) -> bool {
        if (!self.idle() && !matches!(self.gesture, Some(Gesture::Panel)))
            || options.stroke_width == 0
            || !matches!(options.font_size, 14 | 18 | 24 | 32)
            || !matches!(options.block_size, 6 | 12 | 24)
            || !matches!(options.blur_radius, 4 | 8 | 16)
        {
            return false;
        }
        self.options = options;
        true
    }

    pub fn pointer_down(&mut self, at: Point, mods: Modifiers) {
        if matches!(self.gesture, Some(Gesture::Panel)) {
            self.cancel_gesture();
            return;
        }
        if self.is_editing_text() {
            self.commit_text();
            return;
        }
        if !self.idle() {
            return;
        }
        self.shift_tap = false;
        self.pointer_move(at, mods);
        self.start = self.cursor;
        let (x, y) = self.start;
        self.picked = None;
        let mut action = Drag::Draw(self.candidate());
        if let Some(t) = self.target() {
            let inside = t.rect.contains(x, y);
            if inside && mods.alt {
                action = Drag::Move;
            } else if inside && self.tool != AnnotationTool::Select {
                self.gesture = Some(Gesture::Paint);
                self.update_paint(mods.shift);
                if self.tool == AnnotationTool::Text {
                    self.gesture = Some(Gesture::Text(None));
                    self.clear_space();
                }
                return;
            } else if let Some(h) = hit_test_handle(t.rect, self.start, self.dpi()) {
                self.handle = Some(h);
                action = Drag::Resize(h);
            } else if inside {
                if let Some(index) = self.scene.pick(self.start) {
                    self.picked = Some(index);
                    self.gesture = Some(Gesture::Item(index));
                    self.draft = Some(self.scene.items()[index].clone());
                    return;
                }
                action = Drag::Move;
            } else {
                action = Drag::Draw(None);
            }
        }
        self.gesture = Some(Gesture::Pressed(action, self.dpi()));
    }

    pub fn pointer_move(&mut self, at: Point, mods: Modifiers) {
        if self.terminal.is_some() || self.is_editing_text() {
            return;
        }
        let bounds = self.desktop.bounds();
        self.cursor = clamp_point(at, bounds);
        if self.gesture.is_none() {
            self.refresh_hover();
            return;
        }
        self.shift_tap = false;
        let mut dx = i64::from(self.cursor.0) - i64::from(self.start.0);
        let mut dy = i64::from(self.cursor.1) - i64::from(self.start.1);
        if let Some(Gesture::Pressed(action, dpi)) = self.gesture {
            if dx.abs().max(dy.abs()) * 96 < 3 * i64::from(dpi) {
                return;
            }
            self.gesture = Some(Gesture::Drag(action));
        }
        match self.gesture {
            Some(Gesture::Drag(Drag::Draw(_))) => {
                self.preview = Some(drag(self.start, self.cursor, bounds, mods.shift))
            }
            Some(Gesture::Drag(Drag::Move)) => {
                if mods.shift {
                    if dx.abs() >= dy.abs() {
                        dy = 0;
                    } else {
                        dx = 0;
                    }
                }
                self.preview = Some(moved(self.target().unwrap().rect, bounds, dx, dy));
            }
            Some(Gesture::Drag(Drag::Resize(h))) => {
                // A grab outside the handle center should still be able to
                // reach the very last pixel, without an initial size jump.
                let original = self.target().unwrap().rect;
                let center = h.center(original);
                let edge_delta = |delta: i64, p: i32, c: i32, min: i32, end: i64| {
                    if (delta < 0 && p == min) || (delta > 0 && i64::from(p) == end - 1) {
                        i64::from(p) - i64::from(c)
                    } else {
                        delta
                    }
                };
                dx = edge_delta(dx, self.cursor.0, center.0, bounds.x, bounds.right());
                dy = edge_delta(dy, self.cursor.1, center.1, bounds.y, bounds.bottom());
                let (rect, active) = resize(original, bounds, h, dx, dy, mods.shift);
                self.preview = Some(rect);
                self.handle = Some(active);
            }
            Some(Gesture::Paint) => self.update_paint(mods.shift),
            Some(Gesture::Item(i)) => self.draft = Some(self.scene.items()[i].translated(dx, dy)),
            _ => (),
        }
    }

    pub fn pointer_up(&mut self, at: Point, mods: Modifiers) {
        if self.terminal.is_some() || self.gesture.is_none() || self.is_editing_text() {
            return;
        }
        self.pointer_move(at, mods);
        match self.gesture {
            Some(Gesture::Pressed(Drag::Draw(candidate), _)) => {
                if let SelectionMode::FullScreen(_) = self.mode {
                    if let Ok(rect) = self
                        .desktop
                        .scope_rect(MonitorScope::CursorMonitor, self.start)
                    {
                        self.scene.select(Some(SelectionTarget {
                            rect,
                            kind: TargetKind::Monitor(MonitorScope::CursorMonitor),
                        }));
                        self.mode = SelectionMode::FullScreen(MonitorScope::CursorMonitor);
                    }
                } else {
                    self.lock_at(self.start, candidate);
                }
            }
            Some(Gesture::Drag(_)) => {
                if let Some(rect) = self.preview.filter(|r| self.desktop.valid_selection(*r)) {
                    if self.target().is_none_or(|t| t.rect != rect) {
                        self.scene.select(Some(SelectionTarget::region(rect)));
                        self.mode = SelectionMode::Region;
                        self.reset_tool();
                    }
                }
            }
            Some(Gesture::Paint) => {
                if let Some(item) = self.draft.take() {
                    self.scene.push(item);
                }
            }
            Some(Gesture::Item(i)) => {
                if let Some(item) = self.draft.take() {
                    self.scene.replace(i, item);
                }
            }
            _ => (),
        }
        self.cancel_gesture();
    }

    fn update_paint(&mut self, shift: bool) {
        let r = self.target().unwrap().rect;
        let from = self.start;
        let to = clamp_point(self.cursor, r);
        let area = drag(from, to, r, shift);
        use AnnotationTool::*;
        let shape = match self.tool {
            Select => return,
            Rect => Shape::Rect(area),
            Ellipse => Shape::Ellipse(area),
            Arrow => Shape::Arrow {
                from,
                to: if shift { snap_arrow(from, to, r) } else { to },
            },
            Pen | Highlighter => {
                if let Some(mark) = &mut self.draft {
                    if let Shape::Pen(path) | Shape::Highlighter(path) = &mut mark.shape {
                        if path.last() != Some(&to) {
                            path.push(to);
                        }
                    }
                    return;
                }
                if self.tool == Pen {
                    Shape::Pen(vec![from])
                } else {
                    Shape::Highlighter(vec![from])
                }
            }
            Text => Shape::Text {
                at: from,
                text: String::new(),
            },
            StepBadge => Shape::StepBadge {
                center: to,
                number: self.scene.next_step(),
            },
            SolidRedact => Shape::SolidRedact(area),
            Mosaic => Shape::Mosaic(area),
            Blur => Shape::Blur(area),
        };
        self.draft = Some(Annotation {
            shape,
            style: self.options,
        });
    }

    /// The native IME owns text and line breaks. These are complete editor
    /// contents, not key events. No command is recorded until commit.
    pub fn update_text(&mut self, text: String) {
        if let Some(Annotation {
            shape: Shape::Text { text: value, .. },
            ..
        }) = &mut self.draft
        {
            *value = text;
        }
    }
    pub fn commit_text(&mut self) {
        if let Some(Gesture::Text(index)) = self.gesture {
            if let Some(item) = self.draft.take() {
                if let Some(i) = index {
                    self.scene.replace(i, item);
                } else {
                    self.scene.push(item);
                }
            }
            self.cancel_gesture();
        }
    }
    pub fn double_click(&mut self, at: Point) -> SelectionAction {
        if !self.idle() {
            return SelectionAction::None;
        }
        self.pointer_move(at, Modifiers::default());
        if let Some(t) = self.target() {
            if !t.rect.contains(at.0, at.1) || self.tool != AnnotationTool::Select {
                return SelectionAction::None;
            }
            if let Some(i) = self.scene.pick(at) {
                let item = &self.scene.items()[i];
                if matches!(item.shape, Shape::Text { .. }) {
                    self.draft = Some(item.clone());
                    self.gesture = Some(Gesture::Text(Some(i)));
                    self.picked = Some(i);
                    self.clear_space();
                }
                return SelectionAction::None;
            }
        }
        self.confirm()
    }

    /// Also used on lost mouse capture. The original selection and committed
    /// objects were never mutated by the preview.
    pub fn cancel_gesture(&mut self) {
        self.gesture = None;
        self.preview = None;
        self.handle = None;
        self.draft = None;
        if self.space_since.is_none() {
            self.peek_hide_chrome = false;
        }
        self.refresh_hover();
    }
    pub fn right_click(&mut self) -> SelectionAction {
        if self.terminal.is_some() {
            return SelectionAction::None;
        }
        self.clear_space();
        self.shift_tap = false;
        if self.gesture.is_some() {
            self.cancel_gesture();
            self.reset_tool();
        } else if self.target().is_some() {
            self.reset_tool();
            self.scene.select(None);
            if matches!(self.mode, SelectionMode::FullScreen(_)) {
                self.mode = SelectionMode::Region;
            }
            self.refresh_hover();
        } else {
            return self.cancel();
        }
        SelectionAction::None
    }
    pub fn cancel(&mut self) -> SelectionAction {
        if self.terminal.is_some() {
            return SelectionAction::None;
        }
        self.terminal = Some(SelectionState::Cancelled);
        self.clear_space();
        self.cancel_gesture();
        SelectionAction::Cancel
    }
    pub fn confirm(&mut self) -> SelectionAction {
        if !self.idle() {
            return SelectionAction::None;
        }
        let Some(target) = self.target().or_else(|| self.candidate()) else {
            return SelectionAction::None;
        };
        self.scene.select(Some(target));
        self.terminal = Some(SelectionState::Committing);
        self.clear_space();
        SelectionAction::Commit(target)
    }
    pub fn retry_editing(&mut self) {
        if self.terminal == Some(SelectionState::Committing) {
            self.terminal = None;
        }
    }
    pub fn undo(&mut self) -> bool {
        self.history(false)
    }
    pub fn redo(&mut self) -> bool {
        self.history(true)
    }
    fn history(&mut self, redo: bool) -> bool {
        if !self.idle() {
            return false;
        }
        let changed = if redo {
            self.scene.redo()
        } else {
            self.scene.undo()
        };
        if changed {
            self.picked = None;
            self.mode = match self.target().map(|t| t.kind) {
                Some(TargetKind::Window(_)) => SelectionMode::Window,
                Some(TargetKind::Monitor(s)) => SelectionMode::FullScreen(s),
                _ => SelectionMode::Region,
            };
            if self.target().is_none() {
                self.reset_tool();
                self.refresh_hover();
            }
        }
        changed
    }

    fn nudge(&mut self, dx: i32, dy: i32, mods: Modifiers) {
        let Some(target) = self.target() else {
            let p = (
                self.cursor.0.saturating_add(dx),
                self.cursor.1.saturating_add(dy),
            );
            self.pointer_move(p, mods);
            return;
        };
        let mut r = RegionSelection::new(target.rect, self.desktop.bounds()).unwrap();
        if mods.ctrl {
            let edge = match (dx != 0, mods.shift) {
                (true, true) => Edge::Left,
                (true, false) => Edge::Right,
                (false, true) => Edge::Top,
                (false, false) => Edge::Bottom,
            };
            r.nudge_resize_edge(edge, dx + dy);
        } else {
            r.nudge_1px(dx, dy);
        }
        if target.rect != r.rect() && self.desktop.valid_selection(r.rect()) {
            self.scene.select(Some(SelectionTarget::region(r.rect())));
            self.mode = SelectionMode::Region;
        }
    }

    fn clear_space(&mut self) {
        self.space_since = None;
        self.peek_hide_chrome = false;
    }
    pub fn tick(&mut self, now_ms: u64) {
        if self
            .space_since
            .is_some_and(|t| now_ms.saturating_sub(t) >= 180)
        {
            self.peek_hide_chrome = true;
        }
    }
    pub fn key_up(&mut self, key: SelectionKey, now_ms: u64) {
        if self.terminal.is_some() || self.is_editing_text() {
            return;
        }
        match key {
            SelectionKey::Space => {
                if self.space_since.is_none() {
                    return;
                }
                self.tick(now_ms);
                self.space_since = None;
                if !self.peek_hide_chrome && self.state() == SelectionState::Hover {
                    self.lock_at(self.cursor, self.candidate());
                }
                if self.gesture.is_none() {
                    self.peek_hide_chrome = false;
                }
            }
            SelectionKey::Shift if std::mem::take(&mut self.shift_tap) => {
                self.color_format = match self.color_format {
                    ColorFormat::Hex => ColorFormat::Rgb,
                    ColorFormat::Rgb => ColorFormat::Hex,
                };
            }
            _ => (),
        }
    }
    pub fn key_down(&mut self, key: SelectionKey, m: Modifiers, now_ms: u64) -> SelectionAction {
        use SelectionKey::*;
        if self.terminal.is_some() {
            return SelectionAction::None;
        }
        if key != Shift {
            self.shift_tap = false;
        }
        if self.is_editing_text() {
            match key {
                Escape => self.cancel_gesture(),
                Enter if m.ctrl => self.commit_text(),
                _ => (),
            }
            return SelectionAction::None;
        }
        let key = if let Char(c) = key {
            Char(c.to_ascii_uppercase())
        } else {
            key
        };
        match key {
            Shift => self.shift_tap = self.idle() && !m.ctrl && !m.alt && !m.win,
            Escape if self.gesture.is_some() => self.cancel_gesture(),
            Escape => return self.cancel(),
            Space if !m.ctrl && !m.alt => {
                self.space_since.get_or_insert(now_ms);
            }
            Char('C')
                if !m.ctrl && !m.alt && !m.win && !matches!(self.gesture, Some(Gesture::Panel)) =>
            {
                if let Ok(sample) = self.desktop.sample_magnifier(self.cursor) {
                    return SelectionAction::CopyColor(sample.color_string(self.color_format));
                }
            }
            _ if !self.idle() || m.alt || m.win => (),
            Enter => return self.confirm(),
            Char('S') if m.ctrl => return SelectionAction::SaveAs,
            Char('Z') if m.ctrl && m.shift => {
                self.redo();
            }
            Char('Y') if m.ctrl => {
                self.redo();
            }
            Char('Z') => {
                self.undo();
            }
            Left => self.nudge(-1, 0, m),
            Right => self.nudge(1, 0, m),
            Up => self.nudge(0, -1, m),
            Down => self.nudge(0, 1, m),
            _ if m.ctrl => (),
            Char('A') => self.nudge(-1, 0, m),
            Char('D') => self.nudge(1, 0, m),
            Char('W') => self.nudge(0, -1, m),
            Char('S') => self.nudge(0, 1, m),
            Char(c @ '1'..='4') => {
                let tool = match c {
                    '1' => AnnotationTool::Rect,
                    '2' => AnnotationTool::Arrow,
                    '3' => AnnotationTool::StepBadge,
                    _ => AnnotationTool::Mosaic,
                };
                self.set_tool(if self.tool == tool {
                    AnnotationTool::Select
                } else {
                    tool
                });
            }
            Delete => {
                if let Some(i) = self.picked.take() {
                    self.scene.delete(i);
                }
            }
            _ => (),
        }
        SelectionAction::None
    }
}

// Round to the closest octant, clipping both diagonal components together.
fn snap_arrow(a: Point, b: Point, bounds: ScreenRect) -> Point {
    let (x, y) = (i64::from(a.0), i64::from(a.1));
    let (dx, dy) = (i64::from(b.0) - x, i64::from(b.1) - y);
    let tan = std::f64::consts::SQRT_2 - 1.0;
    if dy.abs() as f64 <= dx.abs() as f64 * tan {
        return (b.0, a.1);
    }
    if dx.abs() as f64 <= dy.abs() as f64 * tan {
        return (a.0, b.1);
    }
    let mx = if dx < 0 {
        x - i64::from(bounds.x)
    } else {
        bounds.right() - 1 - x
    };
    let my = if dy < 0 {
        y - i64::from(bounds.y)
    } else {
        bounds.bottom() - 1 - y
    };
    let n = ((dx.abs() + dy.abs() + 1) / 2).min(mx).min(my);
    ((x + n * dx.signum()) as i32, (y + n * dy.signum()) as i32)
}
