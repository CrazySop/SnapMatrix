//! One STA owns all windows. The worker channel transfers values, never UI
//! borrows or COM pointers. A generation rejects stale frames and completions.
use super::{
    host::{self, Tray, COMMAND, LAUNCHER},
    Startup, EXIT, STUDIO,
};
use crate::{
    config_store::Action,
    launcher::{self, History, Launcher},
    native::{self, wide, Hidden, Palette, P, R},
    overlay_view::{self, Overlay},
    pin::Pin,
    pipeline::gui::{self, Acquired, CaptureIntent, Mode, Office, Output, OutputPlan},
    settings::{self, Settings},
    toast::Card,
    CursorController, SnapMatrixConfig,
};
use snap_capture::{RgbaFrame, WindowCandidate};
use snap_types::{CaptureMode, MonitorScope};
use std::{
    fs, io,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Input::KeyboardAndMouse as kb, WindowsAndMessaging as wm},
};

const WORK: u32 = wm::WM_APP + 12;
const CANCEL_DELAY: i32 = 0xbfff;
fn external(hwnd: HWND) -> bool {
    let mut pid = 0;
    unsafe {
        wm::GetWindowThreadProcessId(hwnd, &mut pid) != 0
            && pid != std::process::id()
            && wm::IsWindowVisible(hwnd) != 0
            && wm::IsIconic(hwnd) == 0
    }
}

struct Session {
    id: u64,
    hidden: Hidden,
    overlay: Option<Overlay>,
    from_launcher: bool,
    legacy: Option<String>,
    at: P,
    external: HWND,
    intent: CaptureIntent,
    deadline: Option<Instant>,
    countdown: u32,
    freezing: Option<Instant>,
    sending: bool,
    edit: bool,
    failed: bool,
}
struct Delivery {
    cursor: CursorController,
    result: Result<(), String>,
    picture: Option<(RgbaFrame, Vec<u8>)>,
    at: P,
}
enum Event {
    Frame(Result<Acquired, String>),
    Candidates(Vec<WindowCandidate>),
    Done(Delivery),
}
struct App {
    session: Option<Session>,
    launcher: Option<Launcher>,
    settings: Option<Settings>,
    pins: Vec<Pin>,
    card: Option<Card>,
    config: SnapMatrixConfig,
    theme: Palette,
    path: PathBuf,
    revision: Vec<u8>,
    cursor: CursorController,
    cursor_path: Option<PathBuf>,
    office: Office,
    history: History,
    tray: Tray,
    last: HWND,
    serial: u64,
    sender: mpsc::Sender<(u64, Event)>,
    receiver: mpsc::Receiver<(u64, Event)>,
    printing: Arc<AtomicBool>,
    exit: bool,
    events: u32,
    locked: bool,
}
impl App {
    fn remember(&mut self) {
        let h = unsafe { wm::GetForegroundWindow() };
        if external(h) {
            self.last = h;
        }
    }
    fn launch(&mut self) -> io::Result<()> {
        if self.session.is_some() {
            return Ok(());
        }
        self.remember();
        let state = launcher::State {
            config: &self.config,
            cursor: &self.cursor,
            history: &self.history,
            office: self.office,
            conflict: self.tray.errors.first().map(|r| r.1.as_str()),
            theme: self.theme,
        };
        if self
            .launcher
            .as_ref()
            .is_none_or(|v| v.needs_resize(&state))
        {
            self.launcher = Some(Launcher::new(&state)?);
        }
        let a = self.launcher.as_ref().unwrap();
        a.window.show(true);
        a.paint(&state)
    }
    fn open_settings(&mut self, group: usize) -> io::Result<()> {
        self.remember();
        if self.settings.is_none() {
            self.settings = Some(Settings::new(
                group,
                &self.config,
                &self.path,
                &self.revision,
            )?);
        }
        let e = self.settings.as_mut().unwrap();
        if group != 0 {
            e.select(group)
        }
        e.window.show(true);
        e.paint(&self.cursor, &self.tray.errors)
    }
    fn store(
        &mut self,
        config: SnapMatrixConfig,
        revision: &[u8],
        login: Option<bool>,
    ) -> io::Result<()> {
        config.validate().map_err(io::Error::other)?;
        if fs::read(&self.path)? != revision {
            return Err(io::Error::other(
                "配置已被外部修改，请保留草稿核对或重新加载",
            ));
        }
        let trial = self.tray.stage(&config, false)?;
        if let Some(on) = login {
            settings::set_login(on)?;
        }
        if let Err(e) = config.save(&self.path) {
            if let Some(on) = login {
                settings::set_login(!on)?;
            }
            return Err(e);
        }
        self.revision = fs::read(&self.path)?;
        self.tray.commit(trial);
        if !config.ui.history {
            self.history.0.clear()
        }
        if !config.ui.drag_card {
            self.card = None
        }
        if self.config.ui.history != config.ui.history {
            self.launcher = None;
        }
        if config.office_targets.word != self.config.office_targets.word {
            self.cursor.word_index = 0;
        }
        if config.office_targets.excel != self.config.office_targets.excel {
            self.cursor.excel_index = 0;
        }
        self.theme = native::palette(&config.ui.theme);
        self.config = config;
        Ok(())
    }
    fn apply(&mut self, close: bool) -> io::Result<()> {
        let Some(e) = &self.settings else {
            return Ok(());
        };
        let login = if e.login != e.initial_login {
            e.login
        } else {
            None
        };
        if e.original.ui.history && !e.draft.ui.history && !self.history.0.is_empty() {
            let message = wide(&format!(
                "关闭历史将移除本次会话中的 {} 张记录，继续？",
                self.history.0.len()
            ));
            if unsafe {
                wm::MessageBoxW(
                    e.window.hwnd,
                    message.as_ptr(),
                    wide("SnapMatrix").as_ptr(),
                    wm::MB_YESNO,
                )
            } != wm::IDYES
            {
                return Ok(());
            }
        }
        let refresh = self.launcher.as_ref().is_some_and(|v| v.window.visible());
        self.store(e.draft.clone(), &e.revision.clone(), login)?;
        if close {
            self.settings = None;
        } else if let Some(e) = &mut self.settings {
            e.original = e.draft.clone();
            e.revision.clone_from(&self.revision);
            e.initial_login = e.login;
            e.error.clear();
        }
        if refresh {
            self.launch()?;
            if let Some(e) = &self.settings {
                e.window.show(true);
            }
        }
        for pin in self.pins.iter_mut().filter(|pin| pin.window.visible()) {
            pin.paint(self.theme)?
        }
        Ok(())
    }
    fn owner(&self) -> HWND {
        if let Some(v) = self.session.as_ref().and_then(|s| s.overlay.as_ref()) {
            v.owner()
        } else if let Some(a) = self.launcher.as_ref().filter(|a| a.window.visible()) {
            a.window.hwnd
        } else {
            self.tray.hwnd
        }
    }
    fn ensure(&mut self, office: Office, force: bool) -> io::Result<bool> {
        let mut c = self.config.clone();
        for (excel, enabled) in [(false, office.word), (true, office.excel)] {
            let current = if excel {
                &c.office_targets.excel
            } else {
                &c.office_targets.word
            };
            if enabled
                && (force || current.is_none())
                && !settings::choose_target(self.owner(), &mut c, excel)?
            {
                return Ok(false);
            }
        }
        if c != self.config {
            self.store(c, &self.revision.clone(), None)?;
            if let Some(v) = self.session.as_mut().and_then(|s| s.overlay.as_mut()) {
                v.update_targets(&self.config, &self.cursor)?;
            }
            if let Some(e) = &mut self.settings {
                if e.draft.office_targets == e.original.office_targets {
                    e.draft
                        .office_targets
                        .clone_from(&self.config.office_targets);
                    e.original
                        .office_targets
                        .clone_from(&self.config.office_targets);
                    e.revision.clone_from(&self.revision);
                }
            }
        }
        Ok(true)
    }
    fn toggle(&mut self) -> io::Result<()> {
        if self.office.active() {
            self.office = Office::default();
        } else {
            let n = native::menu(self.owner(), &["Word", "Excel", "Word + Excel"]);
            if n == 0 {
                return Ok(());
            }
            let office = Office {
                word: n != 2,
                excel: n != 1,
            };
            if self.ensure(office, false)? {
                self.office = office
            }
        }
        self.refresh()
    }
    fn refresh(&mut self) -> io::Result<()> {
        let tip = if self.office.active() {
            format!(
                "SnapMatrix · 连拍 {}   {}",
                self.office.label(),
                launcher::progress(&self.config, &self.cursor, !self.office.word)
            )
        } else {
            "SnapMatrix".into()
        };
        self.tray.tip(&tip);
        if let Some(a) = self.launcher.as_ref().filter(|a| a.window.visible()) {
            a.paint(&launcher::State {
                config: &self.config,
                cursor: &self.cursor,
                history: &self.history,
                office: self.office,
                conflict: self.tray.errors.first().map(|r| r.1.as_str()),
                theme: self.theme,
            })?;
        }
        Ok(())
    }
    fn step(&mut self, excel: bool, skip: bool) -> io::Result<()> {
        let layout = self.config.session_layout().map_err(io::Error::other)?;
        let mut next = self.cursor;
        next.apply_action(
            match (excel, skip) {
                (true, true) => "skip-excel",
                (true, false) => "next-sheet",
                (false, true) => "skip-word",
                _ => "next-page",
            },
            &layout,
        )
        .map_err(io::Error::other)?;
        let message =
            wide("当前离线引擎按已写图片数连续排版，跳位仅对在线插入及预览有效。继续调整游标？");
        if unsafe {
            wm::MessageBoxW(
                self.owner(),
                message.as_ptr(),
                wide("SnapMatrix").as_ptr(),
                wm::MB_YESNO | wm::MB_DEFBUTTON2,
            )
        } == wm::IDYES
        {
            if let Some(p) = &self.cursor_path {
                next.save(p)?
            }
            self.cursor = next;
            if let Some(v) = self.session.as_mut().and_then(|s| s.overlay.as_mut()) {
                v.update_targets(&self.config, &self.cursor)?;
            }
        }
        self.refresh()
    }

    fn worker(&self, job: impl FnOnce() -> Event + Send + 'static) -> io::Result<()> {
        let tx = self.sender.clone();
        let h = self.tray.hwnd as usize;
        let id = self.serial;
        std::thread::Builder::new()
            .name("SnapMatrix work".into())
            .spawn(move || {
                let event = job();
                if tx.send((id, event)).is_ok() {
                    native::post(h as HWND, WORK, 0)
                }
            })?;
        Ok(())
    }
    fn install_overlay(&mut self, result: io::Result<Overlay>) -> io::Result<()> {
        match result.and_then(|mut v| {
            v.update_targets(&self.config, &self.cursor)?;
            Ok(v)
        }) {
            Ok(v) => self.session.as_mut().unwrap().overlay = Some(v),
            Err(e) => {
                self.end(false)?;
                return Err(e);
            }
        }
        Ok(())
    }
    fn begin(
        &mut self,
        intent: CaptureIntent,
        delay: u32,
        from_launcher: bool,
        legacy: Option<String>,
        image: Option<RgbaFrame>,
    ) -> io::Result<()> {
        if self.session.is_some() {
            return Ok(());
        }
        self.remember();
        self.card = None;
        let at = native::cursor();
        let hidden = Hidden::begin()?;
        self.serial += 1;
        self.session = Some(Session {
            id: self.serial,
            hidden,
            overlay: None,
            from_launcher,
            legacy,
            at,
            external: self.last,
            intent,
            deadline: None,
            countdown: delay,
            freezing: None,
            sending: false,
            edit: image.is_some(),
            failed: false,
        });
        if let Some(frame) = image {
            return self.install_overlay(Overlay::image(frame, &self.config.capture, self.theme));
        }
        if delay != 0 {
            if unsafe {
                kb::RegisterHotKey(
                    self.tray.hwnd,
                    CANCEL_DELAY,
                    kb::MOD_NOREPEAT,
                    kb::VK_ESCAPE as u32,
                )
            } == 0
            {
                self.end(false)?;
                return Err(io::Error::other("无法注册延时取消键 Esc"));
            }
            self.session.as_mut().unwrap().deadline =
                Some(Instant::now() + Duration::from_secs(delay.into()));
            self.tray
                .tip(&format!("SnapMatrix · {delay} 秒后捕获，Esc 取消"));
            return Ok(());
        }
        self.freeze()
    }
    fn freeze(&mut self) -> io::Result<()> {
        self.remember();
        let s = self.session.as_mut().unwrap();
        if s.deadline.take().is_some() {
            unsafe {
                kb::UnregisterHotKey(self.tray.hwnd, CANCEL_DELAY);
            }
            s.at = native::cursor();
            s.external = self.last;
            if unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() } < 0 {
                self.end(false)?;
                return Err(io::Error::other("截图同步失败"));
            }
        }
        let intent = s.intent;
        let at = s.at;
        let printing = matches!(intent, CaptureIntent::Window(_));
        if printing && self.printing.swap(true, Ordering::AcqRel) {
            s.intent = CaptureIntent::Select(Mode::Window);
            return self.freeze();
        }
        let flag = self.printing.clone();
        s.freezing = Some(Instant::now());
        if let Err(e) = self.worker(move || {
            let result = gui::acquire(intent, at).map_err(|e| e.to_string());
            if printing {
                flag.store(false, Ordering::Release);
            }
            Event::Frame(result)
        }) {
            if printing {
                self.printing.store(false, Ordering::Release)
            }
            self.end(false)?;
            return Err(e);
        }
        Ok(())
    }
    fn end(&mut self, success: bool) -> io::Result<()> {
        let Some(mut s) = self.session.take() else {
            return Ok(());
        };
        if s.deadline.is_some() {
            unsafe {
                kb::UnregisterHotKey(self.tray.hwnd, CANCEL_DELAY);
            }
        }
        let foreground = unsafe { wm::GetForegroundWindow() };
        let restore = !self.locked && (!external(foreground) || foreground == s.external);
        drop(s.overlay.take());
        if let Some(a) = &self.launcher {
            if success || !s.from_launcher {
                s.hidden.forget(a.window.hwnd);
                a.window.hide();
            }
        }
        drop(s.hidden);
        if !success && s.from_launcher && restore {
            self.launch()?
        } else if restore && external(s.external) {
            unsafe {
                wm::SetForegroundWindow(s.external);
            }
        }
        self.refresh()
    }
    fn pin(&mut self, frame: RgbaFrame, at: Option<P>) -> io::Result<()> {
        self.pins
            .push(Pin::new(frame, at, &self.config.pin, self.theme)?);
        Ok(())
    }
    fn restore_pins(&mut self) -> io::Result<()> {
        for pin in &mut self.pins {
            pin.click_through(false, self.theme)?
        }
        Ok(())
    }
    fn picture(&mut self, frame: RgbaFrame, id: usize) -> io::Result<()> {
        match id {
            1 => snap_capture::write_clipboard_multi_format(&frame, None)
                .map_err(io::Error::other)?,
            2 => {
                native::save_as(self.owner(), &frame, &self.config.ui.save_directory)?;
            }
            3 => self.pin(frame, None)?,
            4 => self.begin(
                CaptureIntent::Select(Mode::Region),
                0,
                true,
                None,
                Some(frame),
            )?,
            _ => {}
        }
        Ok(())
    }
    fn publish(&mut self, action: Output, direct: Option<(RgbaFrame, R)>) -> io::Result<()> {
        let Some(s) = self.session.as_ref() else {
            return Ok(());
        };
        if s.sending {
            return Ok(());
        }
        if s.failed && matches!(action, Output::Finish | Output::Word | Output::Excel) {
            return Err(io::Error::other("上次写入结果需核对。请先另存为或复制。"));
        }
        if matches!(action, Output::Word | Output::Excel)
            && !self.ensure(
                Office {
                    word: action == Output::Word,
                    excel: action == Output::Excel,
                },
                false,
            )?
        {
            return Ok(());
        }
        let s = self.session.as_mut().unwrap();
        let (frame, r, mode, title) = if let Some((frame, r)) = direct {
            let mode = match s.intent {
                CaptureIntent::Window(_) => Mode::Window,
                CaptureIntent::Repeat(_) => Mode::Region,
                _ => Mode::Full,
            };
            (frame, r, mode, String::new())
        } else {
            let Some(v) = &mut s.overlay else {
                return Ok(());
            };
            let Some((frame, r)) = v.export()? else {
                return Ok(());
            };
            (frame, r, v.mode(), v.title())
        };
        let at = (r.x, r.y);
        if !s.edit && mode == Mode::Region {
            self.cursor.last_region = Some(snap_capture::ScreenRect::from(r).into())
        }
        if action == Output::Pin {
            let origin = (!s.edit).then_some(at);
            self.end(true)?;
            return self.pin(frame, origin);
        }
        if action == Output::Save {
            if native::save_as(self.owner(), &frame, &self.config.ui.save_directory)? {
                self.end(true)?
            }
            return Ok(());
        }
        let plan = OutputPlan::new(
            &self.config,
            mode,
            action,
            self.office,
            s.legacy.as_deref(),
            s.edit,
        )
        .map_err(io::Error::other)?;
        let remember = s.legacy.is_none()
            && plan.profile.word_sink.is_none()
            && plan.profile.excel_sink.is_none()
            && (self.config.ui.history || self.config.ui.drag_card);
        let mut cursor = self.cursor;
        let path = self.cursor_path.clone();
        s.sending = true;
        let job = self.worker(move || {
            let (result, picture) = match plan.send(&mut cursor, frame, title) {
                Ok((_, encoded, png)) => (Ok(()), remember.then_some((encoded, png))),
                Err(e) => (Err(e.to_string()), None),
            };
            let checkpoint =
                path.map_or(Ok(()), |file| cursor.save(&file).map_err(|e| e.to_string()));
            Event::Done(Delivery {
                cursor,
                result: result.and(checkpoint),
                picture,
                at,
            })
        });
        if job.is_err() {
            self.session.as_mut().unwrap().sending = false
        }
        job
    }
    fn fallback(&mut self) -> io::Result<()> {
        self.serial += 1;
        let s = self.session.as_mut().unwrap();
        s.id = self.serial;
        s.intent = CaptureIntent::Select(Mode::Window);
        self.freeze()
    }
    fn receive(&mut self) -> io::Result<()> {
        let Ok((id, event)) = self.receiver.try_recv() else {
            return Ok(());
        };
        let Some(s) = self.session.as_mut().filter(|s| s.id == id) else {
            return Ok(());
        };
        match event {
            Event::Frame(response) => {
                s.freezing = None;
                match response {
                    Err(_)
                        if matches!(s.intent, CaptureIntent::Window(_)) && s.legacy.is_none() =>
                    {
                        self.fallback()?
                    }
                    Err(e) => {
                        self.end(false)?;
                        return Err(io::Error::other(e));
                    }
                    Ok(Acquired::Direct(frame, r)) => {
                        if let Err(e) = self.publish(Output::Finish, Some((frame, r))) {
                            self.end(false)?;
                            return Err(e);
                        }
                    }
                    Ok(Acquired::Frozen(desktop)) => {
                        let mode = if let CaptureIntent::Select(mode) = s.intent {
                            mode
                        } else {
                            Mode::Region
                        };
                        let hint = if let Some(id) = &s.legacy {
                            format!("工作流 · {id}")
                        } else if self.office.active() {
                            format!("剪贴板 + {}", self.office.label())
                        } else {
                            String::new()
                        };
                        self.install_overlay(Overlay::new(
                            desktop,
                            mode,
                            &self.config.capture,
                            self.theme,
                            None,
                            self.cursor
                                .last_region
                                .map(|r| R::from(snap_capture::ScreenRect::from(r))),
                            hint,
                        ))?;
                        self.worker(|| {
                            let mut items =
                                snap_capture::enumerate_windows_and_controls_win32(None)
                                    .unwrap_or_default();
                            items.retain(|w| external(w.hwnd as HWND));
                            Event::Candidates(items)
                        })?;
                    }
                }
            }
            Event::Candidates(items) => {
                if let Some(v) = &mut s.overlay {
                    v.set_candidates(items)?
                }
            }
            Event::Done(d) => {
                s.sending = false;
                let partial = self.cursor.word_index != d.cursor.word_index
                    || self.cursor.excel_index != d.cursor.excel_index
                    || self.cursor.next_seq != d.cursor.next_seq;
                self.cursor = d.cursor;
                if let Err(reason) = d.result {
                    s.failed = partial || self.office.active();
                    self.office = Office::default();
                    if s.overlay.is_none() {
                        self.end(false)?;
                    }
                    return Err(io::Error::other(if partial {
                        format!("部分目标已完成，请核对后再试。{reason}")
                    } else {
                        reason
                    }));
                }
                self.end(true)?;
                if let Some((frame, png)) = d.picture {
                    if self.config.ui.history {
                        self.history.push(&frame, png)?;
                    }
                    if self.config.ui.drag_card && !self.locked {
                        self.card = Some(Card::new(frame, d.at, self.theme)?);
                    }
                }
            }
        }
        Ok(())
    }
    fn hotkey(&mut self, wp: usize) -> io::Result<()> {
        if wp == CANCEL_DELAY as usize {
            if self.session.as_ref().is_some_and(|s| s.deadline.is_some()) {
                self.end(false)?
            }
            return Ok(());
        }
        let Some(row) = self.tray.lookup(wp) else {
            return Ok(());
        };
        let binding = self.config.bindings[row].clone();
        if let Some(e) = self
            .settings
            .as_mut()
            .filter(|e| e.record.is_some() && e.window.visible())
        {
            e.assign(binding.key.clone());
            return e.paint(&self.cursor, &self.tray.errors);
        }
        if self.session.is_some() {
            if binding.action == Action::Pin {
                self.publish(Output::Pin, None)?
            }
            return Ok(());
        }
        self.remember();
        let window = if external(self.last) {
            CaptureIntent::Window(self.last as u64)
        } else {
            CaptureIntent::Select(Mode::Window)
        };
        let repeat = || {
            self.cursor
                .last_region
                .map_or(CaptureIntent::Select(Mode::Region), |r| {
                    CaptureIntent::Repeat(r.into())
                })
        };
        let mut legacy = None;
        let intent = match binding.action {
            Action::Launcher => return self.launch(),
            Action::Capture => CaptureIntent::Select(Mode::Region),
            Action::Window => window,
            Action::Fullscreen if self.config.capture.repeat => repeat(),
            Action::Fullscreen => CaptureIntent::Screen(MonitorScope::CursorMonitor),
            Action::Pin => return self.pin(native::clipboard::read()?, None),
            Action::RestorePins => return self.restore_pins(),
            Action::Profile(id) => {
                let profile = self.config.profile(&id).map_err(io::Error::other)?;
                legacy = Some(id);
                match profile.mode {
                    CaptureMode::RegionInteractive => CaptureIntent::Select(Mode::Region),
                    CaptureMode::RepeatLastRegion => repeat(),
                    CaptureMode::WindowOrControlPicker => CaptureIntent::Select(Mode::Window),
                    CaptureMode::ActiveWindowShadowless => window,
                    CaptureMode::FullScreen(scope) => CaptureIntent::Screen(scope),
                }
            }
        };
        self.begin(intent, 0, false, legacy, None)
    }
    fn menu(&mut self) -> io::Result<()> {
        if self.session.is_some() {
            return Ok(());
        }
        self.remember();
        let cmd = unsafe {
            let menu = wm::CreatePopupMenu();
            let pins = wm::CreatePopupMenu();
            if menu.is_null() || pins.is_null() {
                return Err(io::Error::last_os_error());
            }
            let add = |m, id, text: &str| {
                wm::AppendMenuW(m, wm::MF_STRING, id, wide(text).as_ptr());
            };
            add(menu, 1, "新建捕获");
            add(menu, LAUNCHER, "打开主窗");
            add(pins, 11, "恢复全部可操作");
            add(pins, 15, "从剪贴板贴图");
            for i in 0..self.pins.len() {
                add(pins, 100 + i, &format!("关闭贴图 {}", i + 1));
            }
            wm::AppendMenuW(menu, wm::MF_POPUP, pins as usize, wide("贴图管理").as_ptr());
            add(
                menu,
                12,
                if self.office.active() {
                    "关闭连拍取证"
                } else {
                    "开启连拍取证…"
                },
            );
            if self.office.word {
                add(menu, 13, "Word 下一页")
            }
            if self.office.excel {
                add(menu, 14, "Excel 下一表")
            }
            add(menu, STUDIO, "设置");
            add(menu, EXIT, "退出");
            let cmd = native::track(self.tray.hwnd, menu);
            wm::DestroyMenu(menu);
            cmd
        };
        match cmd {
            1 => self.begin(CaptureIntent::Select(Mode::Region), 0, false, None, None)?,
            LAUNCHER => self.launch()?,
            STUDIO => self.open_settings(0)?,
            EXIT => self.request_exit()?,
            11 => self.restore_pins()?,
            12 => self.toggle()?,
            13 | 14 => self.step(cmd == 14, false)?,
            15 => self.pin(native::clipboard::read()?, None)?,
            i if i >= 100 && i - 100 < self.pins.len() => {
                self.pins.remove(i - 100);
            }
            _ => {}
        }
        Ok(())
    }
    fn request_exit(&mut self) -> io::Result<()> {
        if self.session.as_ref().is_some_and(|s| s.sending) {
            return Ok(());
        }
        if let Some(e) = self
            .settings
            .as_ref()
            .filter(|e| e.draft != e.original || e.login != e.initial_login)
        {
            e.window.show(true);
            return Err(io::Error::other("请先处理未保存的设置"));
        }
        self.exit = true;
        Ok(())
    }
    fn tick(&mut self) -> io::Result<()> {
        if let Some(s) = &mut self.session {
            if let Some(deadline) = s.deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return self.freeze();
                }
                let seconds = remaining.as_millis().div_ceil(1000).max(1) as u32;
                if seconds != s.countdown {
                    s.countdown = seconds;
                    self.tray
                        .tip(&format!("SnapMatrix · {seconds} 秒后捕获，Esc 取消"));
                }
            } else if s
                .freezing
                .is_some_and(|t| t.elapsed() > Duration::from_millis(250))
                && matches!(s.intent, CaptureIntent::Window(_))
                && s.legacy.is_none()
            {
                self.fallback()?
            } else if let Some(v) = &mut s.overlay {
                v.tick()?
            }
            return Ok(());
        }
        if self.locked {
            return Ok(());
        }
        if let Some(card) = &mut self.card {
            if card.tick(self.theme)? {
                self.card = None;
            }
        }
        for pin in self.pins.iter_mut().filter(|pin| pin.window.visible()) {
            pin.tick(self.theme)?
        }
        Ok(())
    }
    fn overlay_event(&mut self, req: overlay_view::Request) -> io::Result<()> {
        match req {
            overlay_view::Request::Cancel => self.end(false)?,
            overlay_view::Request::Publish(out) => self.publish(out, None)?,
            overlay_view::Request::Target(excel, id) => match id {
                1 => {
                    self.ensure(
                        Office {
                            word: !excel,
                            excel,
                        },
                        true,
                    )?;
                }
                2 | 3 => self.step(excel, id == 2)?,
                4 => {
                    let layout = self.config.session_layout().map_err(io::Error::other)?;
                    let preview = crate::simulate_batch_plan(&layout, &self.cursor, 12)
                        .into_iter()
                        .filter_map(|r| {
                            if excel {
                                r.excel.map(|v| {
                                    format!("{}   {}:{} ", v.sheet_name, v.cell_a1, v.span_end_a1)
                                })
                            } else {
                                r.word.map(|v| {
                                    format!("第 {} 页    第 {} 行   第 {} 列", v.page, v.row, v.col)
                                })
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    unsafe {
                        wm::MessageBoxW(
                            self.owner(),
                            wide(&preview).as_ptr(),
                            wide("接下来 12 张 · 预览").as_ptr(),
                            wm::MB_OK,
                        );
                    }
                }
                _ => {}
            },
        }
        Ok(())
    }

    fn handle(&mut self, m: &wm::MSG) -> io::Result<()> {
        let (h, msg, wp) = (m.hwnd, m.message, m.wParam);
        if h == self.tray.hwnd {
            if (host::suspended() || self.locked)
                && (matches!(msg, wm::WM_HOTKEY | COMMAND | host::MENU)
                    || (msg == wm::WM_TIMER && wp != 9))
            {
                return Ok(());
            }
            match msg {
                wm::WM_HOTKEY => {
                    self.events += 1;
                    return self.hotkey(wp);
                }
                WORK => return self.receive(),
                host::MENU => {
                    self.events += 1;
                    return self.menu();
                }
                COMMAND => {
                    self.events += 1;
                    if wp == EXIT {
                        self.request_exit()?;
                    } else if self.session.is_none() && !self.locked {
                        match wp {
                            LAUNCHER => self.launch()?,
                            STUDIO => self.open_settings(0)?,
                            _ => {}
                        }
                    }
                    return Ok(());
                }
                host::READY => {
                    self.tray.add();
                    return Ok(());
                }
                host::UNLOCK => {
                    self.locked = false;
                    return Ok(());
                }
                native::CHANGED => {
                    self.cursor.last_region = None;
                    if !self.session.as_ref().is_some_and(|s| s.sending) {
                        self.end(false)?;
                    }
                    return Ok(());
                }
                host::LOCK => {
                    self.locked = true;
                    if let Some(session) = &mut self.session {
                        session.hidden.cancel_restore();
                    }
                    if let Some(a) = &self.launcher {
                        a.window.hide();
                    }
                    if let Some(e) = &self.settings {
                        e.window.hide();
                    }
                    if !self.session.as_ref().is_some_and(|s| s.sending) {
                        self.end(false)?
                    }
                    for pin in &self.pins {
                        pin.window.hide();
                    }
                    self.card = None;
                    return Ok(());
                }
                wm::WM_TIMER if wp == 1 => return self.tick(),
                wm::WM_TIMER if wp == 2 => {
                    native::drag::cleanup();
                    return Ok(());
                }
                _ => {}
            }
        }
        if msg == native::THEME {
            self.theme = native::palette(&self.config.ui.theme);
            if self.session.is_none() && !self.locked {
                for pin in self.pins.iter_mut().filter(|pin| pin.window.visible()) {
                    pin.paint(self.theme)?
                }
            }
            self.refresh()?;
        }
        let routed = matches!(
            msg,
            wm::WM_KEYDOWN
                | wm::WM_KEYUP
                | wm::WM_SYSKEYDOWN
                | wm::WM_MOUSEMOVE
                | wm::WM_MOUSEWHEEL
                | wm::WM_LBUTTONDOWN
                | wm::WM_LBUTTONDBLCLK
                | wm::WM_LBUTTONUP
                | wm::WM_RBUTTONUP
                | native::EDIT_CHANGED
                | native::REDRAW
                | native::CLOSE
                | native::CHANGED
                | native::LOST
                | native::LEAVE
                | native::CAPTURE_LOST
                | native::THEME
        );
        if !routed || (msg == wm::WM_SYSKEYDOWN && wp == kb::VK_F4 as usize) {
            unsafe {
                wm::TranslateMessage(m);
                wm::DispatchMessageW(m);
            }
            return Ok(());
        }
        if host::suspended() {
            return Ok(());
        }
        if let Some(s) = &mut self.session {
            if !s.sending {
                if let Some(v) = s.overlay.as_mut().filter(|v| v.owns(h)) {
                    match v.event(m) {
                        Ok(Some(req)) => self.overlay_event(req)?,
                        Ok(None) => {}
                        Err(e) => {
                            self.end(false)?;
                            return Err(e);
                        }
                    }
                }
            }
            return Ok(());
        }
        if let Some(a) = self
            .launcher
            .as_mut()
            .filter(|a| a.window.hwnd == h && (a.window.visible() || msg == native::CLOSE))
        {
            let state = launcher::State {
                config: &self.config,
                cursor: &self.cursor,
                history: &self.history,
                office: self.office,
                conflict: self.tray.errors.first().map(|r| r.1.as_str()),
                theme: self.theme,
            };
            if let Some(req) = a.event(m, &state)? {
                match req {
                    launcher::Request::New(mode, delay) => {
                        self.begin(CaptureIntent::Select(mode), delay, true, None, None)?
                    }
                    launcher::Request::Settings(group) => self.open_settings(group)?,
                    launcher::Request::Toggle => self.toggle()?,
                    launcher::Request::Step(excel) => self.step(excel, false)?,
                    launcher::Request::History(i, 5) if i < self.history.0.len() => {
                        self.history.0.remove(i);
                        self.refresh()?
                    }
                    launcher::Request::History(i, id) => {
                        self.picture(self.history.frame(i)?, id)?
                    }
                }
            }
        } else if let Some(e) = self.settings.as_mut().filter(|e| e.owns(h)) {
            match e.event(m) {
                Ok(Some(settings::Request::Close)) => self.settings = None,
                Ok(Some(settings::Request::Apply(close))) => {
                    if let Err(err) = self.apply(close) {
                        if let Some(e) = &mut self.settings {
                            e.error = err.to_string()
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => e.error = err.to_string(),
            }
            if let Some(e) = &self.settings {
                e.paint(&self.cursor, &self.tray.errors)?
            }
        } else if let Some(i) = self.pins.iter().position(|pin| pin.window.hwnd == h) {
            if !self.locked
                && self.pins[i].window.visible()
                && self.pins[i].event(m, self.theme, &self.config.ui.save_directory)?
            {
                self.pins.remove(i);
            }
        } else if let Some(card) = self.card.as_mut().filter(|card| card.window.hwnd == h) {
            if let Some(i) = card.event(m, self.theme)? {
                let card = self.card.take().unwrap();
                if i != 4 {
                    self.picture(card.frame, if i == 0 { 4 } else { i })?;
                }
            }
        }
        Ok(())
    }
}
pub fn run(
    mut tray: Tray,
    path: &Path,
    cursor_path: Option<&Path>,
    start: Startup,
    max: Option<u32>,
) -> io::Result<()> {
    let revision = fs::read(path)?;
    let config = SnapMatrixConfig::from_bytes(&revision)?;
    let theme = native::palette(&config.ui.theme);
    let mut cursor = CursorController::new(
        config
            .active_profile()
            .map_err(io::Error::other)?
            .file_sink
            .map_or(1, |f| f.seq_start),
    );
    if let Some(file) = cursor_path {
        if file.try_exists()? {
            cursor = CursorController::load(file)?
        } else if let Some(dir) = file.parent() {
            fs::create_dir_all(dir)?
        }
    }
    let keys = tray.stage(&config, true)?;
    tray.commit(keys);
    tray.add();
    let (sender, receiver) = mpsc::channel();
    let mut app = App {
        tray,
        path: path.to_owned(),
        config,
        theme,
        revision,
        cursor,
        cursor_path: cursor_path.map(Path::to_owned),
        launcher: None,
        settings: None,
        session: None,
        card: None,
        pins: vec![],
        office: Office::default(),
        history: History::default(),
        sender,
        receiver,
        serial: 0,
        exit: false,
        events: 0,
        last: null_mut(),
        printing: Arc::new(AtomicBool::new(false)),
        locked: false,
    };
    app.remember();
    match start {
        Startup::Launcher => app.launch()?,
        Startup::Settings => app.open_settings(0)?,
        Startup::Quiet => {}
    }
    native::drag::cleanup();
    let hwnd = app.tray.hwnd;
    unsafe {
        wm::SetTimer(hwnd, 2, 60000, None);
    }
    let mut timer = false;
    while !app.exit && (max.is_none_or(|n| app.events < n) || app.session.is_some()) {
        let active = app.session.is_some()
            || app.card.is_some()
            || app.pins.iter().any(|pin| pin.window.visible());
        if active != timer {
            unsafe {
                if active {
                    wm::SetTimer(hwnd, 1, 32, None);
                } else {
                    wm::KillTimer(hwnd, 1);
                }
            }
            timer = active;
        }
        host::busy(app.session.is_some());
        let mut msg = wm::MSG::default();
        match unsafe { wm::GetMessageW(&mut msg, null_mut(), 0, 0) } {
            -1 => return Err(io::Error::last_os_error()),
            0 => break,
            _ => {}
        }
        host::busy(true);
        if let Err(e) = app.handle(&msg) {
            unsafe {
                wm::MessageBoxW(
                    app.owner(),
                    wide(&e.to_string()).as_ptr(),
                    wide("SnapMatrix").as_ptr(),
                    wm::MB_OK | wm::MB_ICONWARNING,
                );
            }
        }
    }
    native::drag::cleanup();
    Ok(())
}
