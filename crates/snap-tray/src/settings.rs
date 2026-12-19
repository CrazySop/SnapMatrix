//! A settings draft owns no live output resources. Applying it is a tray transaction.
use crate::{
    config_store::{binding_issues, bindings_v2, Action, Theme},
    native::{self, px, Button, Edit, Icon, Painter, Window, R},
    simulate_batch_plan, CursorController, SnapMatrixConfig,
};
use snap_types::{
    CellCoord, ExcelStepPolicy as Step, MonitorScope, OfficeRoutePolicy as Route, PageOrientation,
};
use std::{
    io,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::HWND,
        System::Registry as reg,
        UI::{Input::KeyboardAndMouse as kb, WindowsAndMessaging as wm},
    },
};

const GROUPS: [&str; 5] = [
    "常规与启动",
    "快捷键与动作",
    "截图与标注",
    "贴图",
    "Word & Excel 自动排版",
];
const RUN: windows_sys::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_NAME: windows_sys::core::PCWSTR = w!("SnapMatrix");

fn login_command() -> io::Result<String> {
    Ok(format!(
        "\"{}\" --gui-daemon",
        std::env::current_exe()?.display()
    ))
}
fn login_state() -> io::Result<bool> {
    let mut buf = vec![0u16; 32768];
    let mut n = 65536;
    let status = unsafe {
        reg::RegGetValueW(
            reg::HKEY_CURRENT_USER,
            RUN,
            RUN_NAME,
            reg::RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut n,
        )
    };
    if matches!(status, 2 | 3) {
        return Ok(false);
    }
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let value =
        String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
    if value.eq_ignore_ascii_case(&login_command()?) {
        Ok(true)
    } else {
        Err(io::Error::other("启动项属于其他安装"))
    }
}
pub fn set_login(on: bool) -> io::Result<()> {
    if login_state()? == on {
        return Ok(());
    }
    let command = native::wide(&login_command()?);
    let status = unsafe {
        if on {
            reg::RegSetKeyValueW(
                reg::HKEY_CURRENT_USER,
                RUN,
                RUN_NAME,
                reg::REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        } else {
            reg::RegDeleteKeyValueW(reg::HKEY_CURRENT_USER, RUN, RUN_NAME)
        }
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

pub fn choose_target(h: HWND, c: &mut SnapMatrixConfig, excel: bool) -> io::Result<bool> {
    let profile = c.session_layout().map_err(io::Error::other)?;
    let (ext, current, original) = if excel {
        (
            "xlsx",
            &mut c.office_targets.excel,
            profile.excel_sink.map(|r| r.xlsx_path),
        )
    } else {
        (
            "docx",
            &mut c.office_targets.word,
            profile.word_sink.map(|r| r.docx_path),
        )
    };
    let path = original.ok_or_else(|| io::Error::other("需要唯一的排版规则，请核对当前工作流"))?;
    let Some(file) = native::choose(h, ext, current.as_deref().unwrap_or(&path))? else {
        return Ok(false);
    };
    if file.exists() {
        let text = native::wide(&format!(
            "确认续写原文件？\n{}\n\n请先保留副本。已打开的文档需手动保存。",
            file.display()
        ));
        if unsafe {
            wm::MessageBoxW(
                h,
                text.as_ptr(),
                w!("SnapMatrix"),
                wm::MB_YESNO | wm::MB_DEFBUTTON2 | wm::MB_ICONWARNING,
            )
        } != wm::IDYES
        {
            return Ok(false);
        }
    }
    *current = Some(file);
    Ok(true)
}

fn hotkey(k: u16) -> Option<String> {
    let key = match k {
        kb::VK_A..=kb::VK_Z | kb::VK_0..=kb::VK_9 => char::from(k as u8).to_string(),
        kb::VK_SNAPSHOT => "PrtSc".into(),
        kb::VK_F1..=kb::VK_F24 => format!("F{}", k - kb::VK_F1 + 1),
        _ => return None,
    };
    let mut parts = vec![];
    if native::ctrl() {
        parts.push("Ctrl")
    }
    if native::key(kb::VK_MENU) {
        parts.push("Alt")
    }
    if native::shift() {
        parts.push("Shift")
    }
    if native::key(kb::VK_LWIN) || native::key(kb::VK_RWIN) {
        parts.push("Win")
    }
    parts.push(&key);
    Some(parts.join("+"))
}
fn route(r: Route) -> &'static str {
    match r {
        Route::AutoDualProbeRot => "自动",
        Route::OfflineOoxmlOnly => "仅关闭文档",
        Route::LiveComOnly => "仅打开文档",
    }
}
fn cycle(r: &mut Route) {
    *r = match *r {
        Route::AutoDualProbeRot => Route::OfflineOoxmlOnly,
        Route::OfflineOoxmlOnly => Route::LiveComOnly,
        Route::LiveComOnly => Route::AutoDualProbeRot,
    }
}
fn on(v: bool) -> String {
    if v { "开" } else { "关" }.into()
}
fn parse<T: std::str::FromStr>(value: &str) -> io::Result<T> {
    value
        .trim()
        .parse()
        .map_err(|_| io::Error::other("输入格式无效"))
}

pub enum Request {
    Close,
    Apply(bool),
}
pub struct Settings {
    edit: Option<(Edit, usize, String)>,
    pub window: Window,
    pub draft: SnapMatrixConfig,
    pub original: SnapMatrixConfig,
    pub revision: Vec<u8>,
    pub login: Option<bool>,
    pub initial_login: Option<bool>,
    pub error: String,
    pub group: usize,
    pub excel: bool,
    focus: usize,
    scroll: usize,
    hover: usize,
    pub record: Option<usize>,
    advanced: bool,
}
impl Settings {
    pub fn new(
        group: usize,
        config: &SnapMatrixConfig,
        path: &Path,
        revision: &[u8],
    ) -> io::Result<Self> {
        let portable = std::env::current_exe()?.parent() == path.parent();
        let login = (!portable).then(login_state).and_then(Result::ok);
        Ok(Self {
            window: Window::framed(true, 1020, 680)?,
            draft: config.clone(),
            original: config.clone(),
            revision: revision.to_vec(),
            login,
            initial_login: login,
            error: String::new(),
            group,
            excel: false,
            edit: None,
            focus: group,
            scroll: 0,
            hover: usize::MAX,
            record: None,
            advanced: false,
        })
    }
    pub fn owns(&self, h: HWND) -> bool {
        h == self.window.hwnd || self.edit.as_ref().is_some_and(|(e, _, _)| e.0 == h)
    }
    pub fn select(&mut self, i: usize) {
        if self.edit.is_some() {
            return;
        }
        self.group = i;
        self.focus = i;
        self.scroll = 0;
        self.record = None;
        self.error.clear();
    }
    fn rows(&self) -> Vec<(String, String)> {
        let c = &self.draft;
        let mut rows = Vec::new();
        let mut add = |name: &str, s: String| rows.push((name.to_owned(), s));
        match self.group {
            0 => {
                add(
                    "登录后驻托盘",
                    self.login
                        .map_or_else(|| "不可用 · 便携版或其他安装".into(), on),
                );
                add(
                    "外观",
                    match c.ui.theme {
                        Theme::System => "跟随 Windows",
                        Theme::Light => "浅色",
                        Theme::Dark => "深色",
                    }
                    .into(),
                );
                add("本次最近记录", on(c.ui.history));
                add("截后卡片 · 4 秒", on(c.ui.drag_card));
                add("另存默认目录", c.ui.save_directory.display().to_string());
            }
            1 => {
                for (i, b) in c.bindings.iter().enumerate() {
                    let label = match &b.action {
                        Action::Capture => "统一捕获",
                        Action::Window => "活动窗口",
                        Action::Pin => "贴图",
                        Action::Fullscreen => "全屏或复现",
                        Action::Launcher => "打开主窗",
                        Action::RestorePins => "恢复穿透",
                        Action::Profile(name) if self.advanced => name,
                        Action::Profile(_) => continue,
                    };
                    add(
                        label,
                        if self.record == Some(i) {
                            "请按快捷键…".into()
                        } else {
                            b.key.clone().unwrap_or_else(|| "未分配".into())
                        },
                    );
                }
                if c.bindings
                    .iter()
                    .any(|b| matches!(b.action, Action::Profile(_)))
                {
                    add(
                        "旧工作流",
                        if self.advanced { "收起" } else { "展开" }.into(),
                    )
                }
            }
            2 => {
                add(
                    "全屏快捷键行为",
                    if c.capture.repeat {
                        "复现上次选区"
                    } else {
                        "截取光标屏"
                    }
                    .into(),
                );
                add(
                    "全屏确认范围",
                    match c.capture.scope {
                        MonitorScope::CursorMonitor => "光标屏",
                        MonitorScope::PrimaryMonitor => "主屏",
                        MonitorScope::AllVirtualDesktop => "全部屏幕",
                    }
                    .into(),
                );
                add("色值格式", if c.capture.rgb { "RGB" } else { "HEX" }.into());
                add("标注线宽 px", c.capture.stroke.to_string());
                add("标注颜色", format!("#{:06X}", c.capture.color));
                add(
                    "PNG 长边 px",
                    c.image_optimization
                        .max_long_edge_px
                        .map_or_else(|| "原尺寸".into(), |n| n.to_string()),
                );
                add(
                    "不透明图 RGB24",
                    on(c.image_optimization.strip_opaque_alpha_rgb24),
                );
            }
            3 => {
                add("初始缩放 %", c.pin.zoom.to_string());
                add("不透明度 %", c.pin.opacity.to_string());
                add("边框与阴影", on(c.pin.border));
            }
            _ => {
                if self.excel {
                    if let Some(x) = c.profiles.iter().find_map(|p| p.excel_sink.as_ref()) {
                        add(
                            "Excel 目标",
                            c.office_targets
                                .excel
                                .as_ref()
                                .unwrap_or(&x.xlsx_path)
                                .display()
                                .to_string(),
                        );
                        add("每表图片数", x.max_images_per_sheet.to_string());
                        add("起点", x.start_cell.clone());
                        add(
                            "占用行, 列",
                            format!("{}, {}", x.cell_span.0, x.cell_span.1),
                        );
                        let (name, step) = match x.step_policy {
                            Step::Grid {
                                grid_cols,
                                row_step,
                                col_step,
                            } => (
                                "网格 · 列,行步,列步",
                                format!("{grid_cols},{row_step},{col_step}"),
                            ),
                            Step::Down { row_step } => ("向下 · 行步长", row_step.to_string()),
                            Step::Right { col_step } => ("向右 · 列步长", col_step.to_string()),
                        };
                        add("步进方式", name.split(' ').next().unwrap().into());
                        add(name, step);
                        add("工作表名称", x.sheet_name_template.clone());
                        add("写入方式", route(x.route_policy).into());
                        add("内边距 px", x.inner_margin_px.to_string());
                        if let Some(meta) = x.companion_writes.first() {
                            add("伴随字段", meta.value_template.clone());
                            add(
                                "偏移行, 列",
                                format!("{},{}", meta.row_offset, meta.col_offset),
                            );
                        }
                    }
                } else if let Some(w) = c.profiles.iter().find_map(|p| p.word_sink.as_ref()) {
                    add(
                        "Word 目标",
                        c.office_targets
                            .word
                            .as_ref()
                            .unwrap_or(&w.docx_path)
                            .display()
                            .to_string(),
                    );
                    add("每页行数", w.grid_rows_per_page.to_string());
                    add("每页列数", w.grid_cols_per_page.to_string());
                    add(
                        "A4 方向",
                        if w.orientation == PageOrientation::PortraitA4 {
                            "纵向"
                        } else {
                            "横向"
                        }
                        .into(),
                    );
                    let (a, b, c, d) = w.page_margins_mm;
                    add("上右下左 mm", format!("{a},{b},{c},{d}"));
                    add("内边距 mm", w.cell_padding_mm.to_string());
                    add("图注模板", w.caption_template.clone().unwrap_or_default());
                    add("写入方式", route(w.route_policy).into());
                }
            }
        }
        rows
    }
    fn update(&mut self, i: usize, value: &str) -> io::Result<()> {
        let c = &mut self.draft;
        let parts = value.split(',').map(str::trim).collect::<Vec<_>>();
        match self.group {
            0 => c.ui.save_directory = PathBuf::from(value),
            2 => match i {
                3 => c.capture.stroke = parse(value)?,
                4 => {
                    c.capture.color = u32::from_str_radix(value.trim_start_matches('#'), 16)
                        .ok()
                        .filter(|v| *v <= 0xffffff)
                        .ok_or_else(|| io::Error::other("请输入 #RRGGBB"))?
                }
                _ => {
                    c.image_optimization.max_long_edge_px = if value.is_empty() || value == "原尺寸"
                    {
                        None
                    } else {
                        Some(parse(value)?)
                    }
                }
            },
            3 if i == 0 => c.pin.zoom = parse(value)?,
            3 => c.pin.opacity = parse(value)?,
            4 if self.excel => {
                let Some(x) = c.profiles.iter_mut().find_map(|p| p.excel_sink.as_mut()) else {
                    return Ok(());
                };
                match (i, parts.as_slice()) {
                    (1, _) => x.max_images_per_sheet = parse(value)?,
                    (2, _) => x.start_cell = value.into(),
                    (3, [a, b]) => x.cell_span = (parse(a)?, parse(b)?),
                    (5, [a, b, d]) if matches!(x.step_policy, Step::Grid { .. }) => {
                        x.step_policy = Step::Grid {
                            grid_cols: parse(a)?,
                            row_step: parse(b)?,
                            col_step: parse(d)?,
                        }
                    }
                    (5, [a]) if matches!(x.step_policy, Step::Down { .. }) => {
                        x.step_policy = Step::Down {
                            row_step: parse(a)?,
                        }
                    }
                    (5, [a]) if matches!(x.step_policy, Step::Right { .. }) => {
                        x.step_policy = Step::Right {
                            col_step: parse(a)?,
                        }
                    }
                    (6, _) => x.sheet_name_template = value.into(),
                    (8, _) => x.inner_margin_px = parse(value)?,
                    (9, _) => x.companion_writes[0].value_template = value.into(),
                    (10, [a, b]) => {
                        let offsets = (parse(a)?, parse(b)?);
                        (
                            x.companion_writes[0].row_offset,
                            x.companion_writes[0].col_offset,
                        ) = offsets;
                    }
                    _ => return Err(io::Error::other("请按示例输入，用逗号分隔数值")),
                }
            }
            4 => {
                let Some(w) = c.profiles.iter_mut().find_map(|p| p.word_sink.as_mut()) else {
                    return Ok(());
                };
                match (i, parts.as_slice()) {
                    (1, _) => w.grid_rows_per_page = parse(value)?,
                    (2, _) => w.grid_cols_per_page = parse(value)?,
                    (4, [a, b, c, d]) => {
                        w.page_margins_mm = (parse(a)?, parse(b)?, parse(c)?, parse(d)?)
                    }
                    (5, _) => w.cell_padding_mm = parse(value)?,
                    (6, _) => w.caption_template = (!value.is_empty()).then(|| value.to_owned()),
                    _ => {
                        return Err(io::Error::other(
                            "请按上、右、下、左顺序输入四个逗号分隔的数值",
                        ))
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn finish_edit(&mut self, keep: bool) -> io::Result<()> {
        if let Some((edit, i, initial)) = self.edit.take() {
            if keep {
                if let Err(e) = self.update(i, &edit.value()) {
                    self.edit = Some((edit, i, initial));
                    return Err(e);
                }
            }
            if !keep {
                self.update(i, &initial)?;
            }
            drop(edit);
            unsafe {
                kb::SetFocus(self.window.hwnd);
            }
        }
        Ok(())
    }
    fn activate_row(&mut self, i: usize, r: R) -> io::Result<()> {
        let hwnd = self.window.hwnd;
        let rows = self.rows();
        let Some((_, text)) = rows.get(i) else {
            return Ok(());
        };
        let c = &mut self.draft;
        match (self.group, i) {
            (0, 0) => self.login = self.login.map(|v| !v),
            (0, 1) => {
                c.ui.theme = match c.ui.theme {
                    Theme::System => Theme::Light,
                    Theme::Light => Theme::Dark,
                    Theme::Dark => Theme::System,
                }
            }
            (0, 2) => c.ui.history = !c.ui.history,
            (0, 3) => c.ui.drag_card = !c.ui.drag_card,
            (1, _) if i + 1 == rows.len() && rows[i].0 == "旧工作流" => {
                self.advanced = !self.advanced
            }
            (1, _) => self.record = Some(i),
            (2, 0) => c.capture.repeat = !c.capture.repeat,
            (2, 1) => {
                c.capture.scope = match c.capture.scope {
                    MonitorScope::CursorMonitor => MonitorScope::PrimaryMonitor,
                    MonitorScope::PrimaryMonitor => MonitorScope::AllVirtualDesktop,
                    MonitorScope::AllVirtualDesktop => MonitorScope::CursorMonitor,
                }
            }
            (2, 2) => c.capture.rgb = !c.capture.rgb,
            (2, 6) => {
                c.image_optimization.strip_opaque_alpha_rgb24 =
                    !c.image_optimization.strip_opaque_alpha_rgb24
            }
            (3, 2) => c.pin.border = !c.pin.border,
            (4, 0) => {
                choose_target(hwnd, c, self.excel)?;
            }
            (4, 3) if !self.excel => {
                if let Some(w) = c.profiles.iter_mut().find_map(|p| p.word_sink.as_mut()) {
                    w.orientation = if w.orientation == PageOrientation::PortraitA4 {
                        PageOrientation::LandscapeA4
                    } else {
                        PageOrientation::PortraitA4
                    }
                }
            }
            (4, 4) if self.excel => {
                if let Some(x) = c.profiles.iter_mut().find_map(|p| p.excel_sink.as_mut()) {
                    x.step_policy = match x.step_policy {
                        Step::Grid { row_step, .. } => Step::Down { row_step },
                        Step::Down { .. } => Step::Right { col_step: 4 },
                        Step::Right { col_step } => Step::Grid {
                            grid_cols: 2,
                            row_step: 5,
                            col_step,
                        },
                    }
                }
            }
            (4, 7) => {
                if self.excel {
                    if let Some(x) = c.profiles.iter_mut().find_map(|p| p.excel_sink.as_mut()) {
                        cycle(&mut x.route_policy)
                    }
                } else if let Some(w) = c.profiles.iter_mut().find_map(|p| p.word_sink.as_mut()) {
                    cycle(&mut w.route_policy)
                }
            }
            _ => {
                self.edit = Some((
                    Edit::new(hwnd, r.scale(native::scale(hwnd)), text, false)?,
                    i,
                    text.clone(),
                ))
            }
        }
        Ok(())
    }
    fn preview(&self, p: &Painter, slot: R, cursor: &CursorController) {
        let t = p.t;
        p.fill(slot, 10, t.surface);
        p.border(slot, 10, t.divider);
        let Ok(profile) = self.draft.session_layout() else {
            return;
        };
        let mut origin = *cursor;
        let title = R::new(slot.x + 8, slot.y + 6, slot.w - 16, 26);
        let footer = R::new(slot.x + 8, slot.bottom() - 36, slot.w - 16, 26);
        if self.excel {
            let Some(x) = &profile.excel_sink else { return };
            let quota = x.max_images_per_sheet.max(1);
            origin.excel_index -= origin.excel_index % quota;
            let start = x.start_cell;
            let mut area = R::new(slot.x + (slot.w - 280) / 2, slot.y + 42, 280, 264);
            p.center(title, "Excel  ·  规划示例", 14, t.text);
            p.fill(area, 3, t.canvas);
            let plan = simulate_batch_plan(&profile, &origin, quota.min(12));
            let n = cursor.excel_index % quota;
            let mut cells = vec![];
            for row in plan {
                let Some(pos) = row.excel else { continue };
                if let (Ok(a), Ok(b)) = (
                    CellCoord::parse_a1(&pos.cell_a1),
                    CellCoord::parse_a1(&pos.span_end_a1),
                ) {
                    cells.push((a, b))
                }
            }
            let cols = cells
                .iter()
                .map(|(_, e)| e.col - start.col + 1)
                .max()
                .unwrap_or(1);
            let rows = cells
                .iter()
                .map(|(_, e)| e.row - start.row + 2)
                .max()
                .unwrap_or(1);
            area = area.inset(8);
            let cw = (area.w - 22) as f32 / cols as f32;
            let rh = (area.h - 20) as f32 / rows as f32;
            for col in 0..cols.min(12) {
                let name = CellCoord {
                    row: 0,
                    col: start.col + col,
                }
                .to_a1();
                p.center(
                    R::new(area.x + 22 + px(col as i32, cw), area.y, px(1, cw), 18),
                    name.trim_end_matches('1'),
                    11,
                    t.secondary,
                )
            }
            for row in 0..rows.min(24) {
                p.center(
                    R::new(area.x, area.y + 20 + px(row as i32, rh), 22, px(1, rh)),
                    &(start.row + row + 1).to_string(),
                    10,
                    t.secondary,
                )
            }
            let mut previous: Option<R> = None;
            for (i, (a, b)) in cells.iter().enumerate() {
                let r = R::new(
                    area.x + 22 + px((a.col - start.col) as i32, cw),
                    area.y + 20 + px((a.row - start.row) as i32, rh),
                    px((b.col - a.col + 1) as i32, cw),
                    px((b.row - a.row + 1) as i32, rh),
                );
                if let Some(prev) = previous {
                    if prev.y == r.y && prev.right() < r.x {
                        p.line(
                            (prev.right(), prev.center().1),
                            (r.x, r.center().1),
                            t.secondary,
                            1.,
                        );
                    }
                }
                previous = Some(r);
                let conflict = cells.iter().enumerate().any(|(j, (l, h))| {
                    i != j && l.row <= b.row && h.row >= a.row && l.col <= b.col && h.col >= a.col
                });
                let active = i == n as usize;
                p.fill(r.inset(1), 3, if active { t.selected } else { t.surface });
                p.border(
                    r.inset(1),
                    3,
                    if conflict {
                        t.danger
                    } else if active {
                        t.accent
                    } else {
                        t.stroke
                    },
                );
                p.center(
                    r,
                    &format!("{}:{}", a.to_a1(), b.to_a1()),
                    11,
                    if conflict { t.danger } else { t.text },
                );
                if let Some(meta) = x.companion_writes.first() {
                    let x = a.col as i64 - start.col as i64 + meta.col_offset as i64;
                    let y = a.row as i64 - start.row as i64 + meta.row_offset as i64;
                    if (0..i64::from(cols)).contains(&x) && (0..i64::from(rows)).contains(&y) {
                        p.fill(
                            R::new(
                                area.x + 22 + px(x as i32, cw),
                                area.y + 20 + px(y as i32, rh),
                                px(1, cw),
                                px(1, rh),
                            )
                            .inset(2),
                            2,
                            t.success,
                        )
                    }
                }
            }
            let next = cursor.snapshot_for_profile(&profile);
            p.center(
                footer,
                &format!(
                    "下一张  {}  ·  {}   {}/{}",
                    next.excel_sheet_name,
                    next.excel_cell_a1,
                    n + 1,
                    quota
                ),
                12,
                t.accent,
            );
        } else if let Some(w) = &profile.word_sink {
            let land = w.orientation == PageOrientation::LandscapeA4;
            let (width, height) = if land { (297, 210) } else { (210, 297) };
            let paper =
                R::new(slot.x + (slot.w - 264) / 2, slot.y + 8, 264, 312).contain(width, height);
            let s = paper.w as f32 / width as f32;
            p.fill(paper, 2, t.canvas);
            p.border(paper, 2, t.stroke);
            let (a, b, c, d) = w.page_margins_mm;
            let x = paper.x + (d * s) as i32;
            let y = paper.y + (a * s) as i32;
            let cols = i32::from(w.grid_cols_per_page);
            let rows = i32::from(w.grid_rows_per_page);
            let cw = (paper.w as f32 - (b + d) * s) / cols as f32;
            let rh = (paper.h as f32 - (a + c) * s) / rows as f32;
            let pad = (w.cell_padding_mm * s).round() as i32;
            let slots = w.slots_per_page();
            let current = cursor.word_index % slots;
            origin.word_index -= current;
            for (i, pos) in simulate_batch_plan(&profile, &origin, slots.min(256))
                .into_iter()
                .filter_map(|v| v.word)
                .enumerate()
            {
                let r = R::new(
                    x + px(pos.col as i32 - 1, cw),
                    y + px(pos.row as i32 - 1, rh),
                    px(1, cw),
                    px(1, rh),
                );
                let active = i as u32 == current;
                p.border(r, 0, if active { t.accent } else { t.stroke });
                let mut inner = r.inset(pad.max(1));
                if w.caption_template.is_some() {
                    inner.h -= px(6, s);
                    p.fill(
                        R::new(inner.x + 2, inner.bottom() + 1, inner.w - 4, 2),
                        0,
                        t.secondary,
                    )
                }
                if inner.w < 2 || inner.h < 2 {
                    continue;
                }
                p.fill(
                    inner.contain(16, 9),
                    3,
                    if active { t.selected } else { t.divider },
                );
                p.center(
                    inner,
                    &if active {
                        "下一张".into()
                    } else {
                        (i + 1).to_string()
                    },
                    12,
                    if active { t.accent } else { t.secondary },
                );
            }
            p.center(
                footer,
                &format!(
                    "A4  ·  第 {} 页   第 {}/{} 格",
                    cursor.word_index / slots + 1,
                    current + 1,
                    slots
                ),
                13,
                t.accent,
            );
        }
    }
    fn layout(&self) -> (R, usize, Vec<(usize, R)>) {
        let h = self.window.hwnd;
        let client = native::client(h).scale(1. / native::scale(h));
        let narrow = client.w < 760;
        let x = if narrow { 20 } else { 264 };
        let width = (client.w - x - 24).max(280);
        let form = if self.group == 4 && width >= 696 {
            (width - 332).max(364)
        } else {
            width
        };
        let mut list = vec![];
        if narrow {
            list.push((self.group, R::new(16, 12, client.w - 32, 38)));
        } else {
            for i in 0..5 {
                list.push((i, R::new(12, 68 + 46 * i as i32, 216, 42)))
            }
        }
        for i in 0..3 {
            list.push((
                5 + i,
                R::new(client.w - 316 + i as i32 * 100, client.h - 52, 92, 36),
            ))
        }
        let mut y = if narrow { 64 } else { 72 };
        if self.group == 4 {
            list.push((8, R::new(x, y, 132, 36)));
            list.push((9, R::new(x + 140, y, 132, 36)));
            y += 50;
        }
        let count = ((client.h - y - 96) / 46).max(1) as usize;
        let label_col = 168;
        for i in 0..count {
            let index = i + self.scroll;
            let reset = self.group == 1
                && index < self.draft.bindings.len()
                && (self.advanced || index < 6);
            let bw = if reset {
                (form - label_col - 104).max(96)
            } else {
                (form - label_col).max(110)
            };
            list.push((10 + index, R::new(x + label_col, y, bw, 36)));
            if reset {
                list.push((10000 + index, R::new(x + form - 94, y, 94, 36)))
            }
            y += 46;
        }
        (client, count, list)
    }
    pub fn paint(
        &self,
        cursor: &CursorController,
        conflicts: &[(usize, String)],
    ) -> io::Result<()> {
        let h = self.window.hwnd;
        let s = native::scale(h);
        let t = native::palette(&self.draft.ui.theme);
        let (client, count, list) = self.layout();
        let rows = self.rows();
        let x = if client.w < 760 { 20 } else { 264 };
        let width = (client.w - x - 24).max(280);
        let issues = binding_issues(&self.draft.bindings);
        self.window.paint(t, s, |p| {
            if client.w >= 760 {
                p.fill(R::new(0, 0, 240, client.h), 0, t.surface);
                p.text(
                    R::new(24, 10, 180, 42),
                    "SnapMatrix",
                    20,
                    t.text,
                    false,
                    true,
                    false,
                );
                p.text(
                    R::new(x, 10, width, 42),
                    GROUPS[self.group],
                    20,
                    t.text,
                    false,
                    true,
                    false,
                );
                if rows.len() > count {
                    p.center(
                        R::new(client.right() - 156, 16, 132, 30),
                        "滚轮查看更多",
                        12,
                        t.secondary,
                    )
                }
            }
            p.fill(R::new(x, client.h - 64, width, 1), 0, t.divider);
            for &(id, r) in &list {
                let mut state = Button {
                    hover: self.hover == id,
                    focus: self.focus == id,
                    ..Default::default()
                };
                match id {
                    0..=4 => {
                        state.flat = true;
                        state.selected = self.group == id;
                        p.button(r, if client.w < 760 { GROUPS[id] } else { "" }, None, state);
                        if client.w >= 760 {
                            let fg = if state.selected { t.accent } else { t.text };
                            if state.selected {
                                p.fill(R::new(r.x, r.y + 11, 3, 20), 1, t.accent)
                            }
                            p.icon(
                                R::new(r.x + 12, r.y, 18, r.h),
                                [
                                    Icon::Settings,
                                    Icon::Select,
                                    Icon::Region,
                                    Icon::Pin,
                                    Icon::Word,
                                ][id],
                                fg,
                            );
                            p.label(R::new(r.x + 38, r.y, r.w - 44, r.h), GROUPS[id], 13, fg);
                        }
                    }
                    5..=7 => {
                        state.primary = id == 7;
                        p.button(r, ["取消", "应用", "确定"][id - 5], None, state)
                    }
                    8 | 9 => {
                        state.selected = self.excel == (id == 9);
                        p.button(
                            r,
                            if id == 8 { "Word" } else { "Excel" },
                            Some(if id == 8 { Icon::Word } else { Icon::Excel }),
                            state,
                        );
                    }
                    10000.. => p.button(r, "恢复默认", None, state),
                    _ => {
                        let i = id - 10;
                        let Some((label, value)) = rows.get(i) else {
                            continue;
                        };
                        let conflict = self.group == 1
                            && (issues.iter().any(|r| r.0 == i)
                                || conflicts.iter().any(|r| r.0 == i)
                                    && self.original.bindings.get(i) == self.draft.bindings.get(i));
                        p.label(
                            R::new(x, r.y, 156, r.h),
                            label,
                            13,
                            if conflict { t.danger } else { t.text },
                        );
                        state.selected = self.record == Some(i);
                        p.button(r, "", None, state);
                        let val_rect = R::new(r.x + 12, r.y, (r.w - 24).max(1), r.h);
                        let display_val = if (value.contains('\\') || value.contains('/'))
                            && p.measure_width(value, 13, false, false) > val_rect.w
                        {
                            let chars: Vec<char> = value.chars().collect();
                            let mut keep = chars.len().saturating_sub(1);
                            let mut candidate = value.clone();
                            while keep > 10 {
                                keep -= 2;
                                let head = 6.min(keep / 3);
                                let tail = keep - head;
                                let s1: String = chars[..head].iter().collect();
                                let s2: String = chars[chars.len() - tail..].iter().collect();
                                candidate = format!("{s1}…{s2}");
                                if p.measure_width(&candidate, 13, false, false) <= val_rect.w {
                                    break;
                                }
                            }
                            candidate
                        } else {
                            value.clone()
                        };
                        p.label(
                            val_rect,
                            &display_val,
                            13,
                            if conflict { t.danger } else { t.text },
                        );
                        if conflict {
                            p.border(r, 6, t.danger)
                        }
                    }
                }
            }
            let guidance = match self.group {
                0 => "历史仅保留本次会话中的 6 张截图，关闭后清空。",
                1 => "点击录键，Backspace 清除，Esc 取消。",
                2 => "PNG 长边留空使用原尺寸。",
                3 => "缩放 10–800%  ·  不透明度 20–100%",
                _ => "预览为示例尺寸。在线插入后请在文档中保存。",
            };
            let mut message = if self.error.is_empty() {
                None
            } else {
                Some(self.error.clone())
            };
            if self.group == 1 && message.is_none() {
                message = issues
                    .first()
                    .or_else(|| {
                        conflicts.iter().find(|(i, _)| {
                            self.draft.bindings.get(*i) == self.original.bindings.get(*i)
                        })
                    })
                    .map(|v| v.1.clone());
            }
            if self.group == 4 {
                if rows.is_empty() {
                    message = Some("当前配置缺少对应的 Office 规则".into())
                }
                if let Err(reason) = self.draft.validate() {
                    message = Some(reason)
                } else if width >= 696 {
                    self.preview(p, R::new(client.w - 336, 122, 312, 368), cursor);
                } else if self.scroll >= rows.len() {
                    self.preview(p, R::new(x, 122, 312, 368), cursor);
                }
            }
            p.label(
                R::new(x, client.h - 96, width, 30),
                message.as_deref().unwrap_or(guidance),
                12,
                if message.is_some() {
                    t.danger
                } else {
                    t.secondary
                },
            );
            Ok(())
        })
    }
    fn close(&self) -> Option<Request> {
        if self.original == self.draft && self.login == self.initial_login {
            return Some(Request::Close);
        }
        match unsafe {
            wm::MessageBoxW(
                self.window.hwnd,
                w!("保存更改？\n选择“否”放弃更改，选择“取消”继续编辑。"),
                w!("SnapMatrix 设置"),
                wm::MB_YESNOCANCEL | wm::MB_ICONQUESTION,
            )
        } {
            wm::IDYES => Some(Request::Apply(true)),
            wm::IDNO => Some(Request::Close),
            _ => None,
        }
    }
    pub fn assign(&mut self, key: Option<String>) {
        if let Some(i) = self.record.take() {
            self.draft.bindings[i].key = key;
        }
    }
    pub fn event(&mut self, m: &wm::MSG) -> io::Result<Option<Request>> {
        let h = self.window.hwnd;
        if m.message == native::EDIT_CHANGED {
            if let Some((edit, i, _)) = &self.edit {
                let value = edit.value();
                self.update(*i, &value)?;
                self.error.clear();
            }
            return Ok(None);
        }
        if self.edit.as_ref().is_some_and(|(e, _, _)| e.0 == m.hwnd) {
            if m.message == wm::WM_KEYDOWN
                && matches!(m.wParam as u16, kb::VK_RETURN | kb::VK_ESCAPE | kb::VK_TAB)
            {
                self.finish_edit(m.wParam as u16 != kb::VK_ESCAPE)?;
                self.error.clear();
                if m.wParam as u16 == kb::VK_RETURN && native::ctrl() {
                    return Ok(Some(Request::Apply(false)));
                }
            } else {
                unsafe {
                    wm::TranslateMessage(m);
                    wm::DispatchMessageW(m);
                }
            }
            return Ok(None);
        }
        let (client, count, list) = self.layout();
        let s = native::scale(h);
        let at = native::client_point(h, (m.pt.x, m.pt.y));
        let hit = list.iter().find(|(_, r)| r.scale(s).has(at));
        let mut action = None;
        let rows = self.rows();
        let max = if self.group == 4 && client.w < 984 {
            rows.len()
        } else {
            rows.len().saturating_sub(count)
        };
        match m.message {
            native::CLOSE => {
                self.finish_edit(true)?;
                return Ok(self.close());
            }
            wm::WM_MOUSEMOVE => self.hover = hit.map_or(usize::MAX, |item| item.0),
            wm::WM_MOUSEWHEEL => {
                self.finish_edit(true)?;
                self.scroll = self
                    .scroll
                    .saturating_add_signed(if (m.wParam >> 16) as i16 > 0 { -1 } else { 1 })
                    .min(max);
            }
            wm::WM_LBUTTONUP => {
                self.finish_edit(true)?;
                self.record = None;
                action = hit.copied();
            }
            wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN if self.record.is_some() => match m.wParam as u16 {
                kb::VK_ESCAPE => self.record = None,
                kb::VK_BACK => self.assign(None),
                k => {
                    if let Some(key) = hotkey(k) {
                        self.assign(Some(key))
                    }
                }
            },
            wm::WM_KEYDOWN => match m.wParam as u16 {
                kb::VK_ESCAPE => return Ok(self.close()),
                kb::VK_RETURN if native::ctrl() => return Ok(Some(Request::Apply(false))),
                kb::VK_UP | kb::VK_DOWN if self.focus < 5 => self
                    .select((self.group + if m.wParam as u16 == kb::VK_DOWN { 1 } else { 4 }) % 5),
                kb::VK_TAB | kb::VK_UP | kb::VK_DOWN => {
                    let mut ids = list
                        .iter()
                        .map(|&(id, _)| id)
                        .filter(|&id| !(10..10000).contains(&id) || id - 10 < rows.len())
                        .collect::<Vec<_>>();
                    ids.sort_by_key(|id| {
                        if (5..=7).contains(id) {
                            20000 + *id
                        } else {
                            *id
                        }
                    });
                    let i = ids
                        .iter()
                        .position(|&id| id == self.focus)
                        .unwrap_or_default();
                    self.focus = ids[(i + if native::shift() || m.wParam as u16 == kb::VK_UP {
                        ids.len() - 1
                    } else {
                        1
                    }) % ids.len()];
                }
                kb::VK_SPACE | kb::VK_RETURN => {
                    action = list.iter().find(|&&(id, _)| self.focus == id).copied()
                }
                _ => {}
            },
            _ => {}
        }
        if let Some((id, r)) = action {
            self.focus = id;
            self.error.clear();
            match id {
                0..=4 if client.w < 760 => {
                    let n = native::menu(h, &GROUPS);
                    if n > 0 {
                        self.select(n - 1);
                    }
                }
                0..=4 => self.select(id),
                5 => return Ok(self.close()),
                6 | 7 => return Ok(Some(Request::Apply(id == 7))),
                8 | 9 => {
                    self.excel = id == 9;
                    self.scroll = 0;
                }
                10000.. => {
                    let b = &mut self.draft.bindings[id - 10000];
                    b.key = bindings_v2()
                        .into_iter()
                        .find(|item| item.action == b.action)
                        .and_then(|item| item.key)
                        .or_else(|| {
                            if let Action::Profile(ref id) = b.action {
                                self.draft
                                    .profiles
                                    .iter()
                                    .find(|p| &p.profile_id == id)
                                    .map(|p| p.hotkey.clone())
                            } else {
                                None
                            }
                        });
                }
                _ => self.activate_row(id - 10, r)?,
            }
        }
        Ok(None)
    }
}
