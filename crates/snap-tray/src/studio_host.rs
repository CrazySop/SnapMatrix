//! The tray owns the lifetime of the Studio, never a global browser process.
use std::io;

use snap_types::{CursorSnapshot, OutputProfile};

use crate::{format_pill_badge, simulate_batch_plan, CursorController, SnapMatrixConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioState {
    UnloadedTrayResident,
    StudioActive { pid: Option<u32> },
}

struct Session {
    pid: Option<u32>,
    destroy: Box<dyn FnMut() -> io::Result<()>>,
}

pub struct StudioHostManager {
    destroy_on_close: bool,
    session: Option<Session>,
}

impl StudioHostManager {
    pub fn new(config: &SnapMatrixConfig) -> Self {
        Self {
            destroy_on_close: config.destroy_webview_on_studio_close,
            session: None,
        }
    }

    pub fn state(&self) -> StudioState {
        match &self.session {
            Some(session) => StudioState::StudioActive { pid: session.pid },
            None => StudioState::UnloadedTrayResident,
        }
    }

    /// Launch at most once. The returned closure must own and synchronously close
    /// the WebView/controller (or the dedicated host handle). PID is informational.
    pub fn open_studio<F: FnMut() -> io::Result<()> + 'static>(
        &mut self,
        launch: impl FnOnce() -> io::Result<(Option<u32>, F)>,
    ) -> io::Result<StudioState> {
        if self.session.is_none() {
            let (pid, destroy) = launch()?;
            self.session = Some(Session {
                pid,
                destroy: Box::new(destroy),
            });
        }
        Ok(self.state())
    }

    pub fn close_studio(&mut self) -> io::Result<StudioState> {
        if self.destroy_on_close {
            self.unload()?;
        }
        Ok(self.state())
    }

    /// Also used at tray exit or when changing a keep-warm policy.
    pub fn unload(&mut self) -> io::Result<()> {
        if let Some(session) = &mut self.session {
            // Keep ownership on failure so a close can be retried without relaunching.
            (session.destroy)()?;
            self.session = None;
            #[cfg(windows)]
            trim_tray_working_set()?;
        }
        Ok(())
    }
}

impl Drop for StudioHostManager {
    fn drop(&mut self) {
        let _ = self.unload();
    }
}

#[cfg(windows)]
fn trim_tray_working_set() -> io::Result<()> {
    use windows_sys::Win32::System::{
        ProcessStatus::K32EmptyWorkingSet,
        Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
    };

    // SAFETY: The pseudo-handle is valid for this process and must not be closed.
    // SIZE_T(-1) for both limits asks Windows to discard unneeded resident pages.
    unsafe {
        let tray = GetCurrentProcess();
        if K32EmptyWorkingSet(tray) == 0
            && SetProcessWorkingSetSize(tray, usize::MAX, usize::MAX) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Embed data as inert JSON. Escaping '<' prevents a profile from ending the
/// script element. The page renders all user strings via textContent.
pub(crate) fn studio_data(config: &SnapMatrixConfig, cursor: &CursorSnapshot) -> serde_json::Value {
    // The diagram shows one page/sheet from its origin, using the same rules as the CLI.
    let start = CursorController::new(cursor.next_seq);
    let previews: Vec<_> = config
        .profiles
        .iter()
        .map(|dto| {
            let profile = OutputProfile::try_from(dto).ok()?;
            let count = profile
                .excel_sink
                .as_ref()
                .map_or(1, |rule| rule.max_images_per_sheet.min(24));
            let plan = simulate_batch_plan(&profile, &start, count);
            let cells: Vec<_> = plan.iter().filter_map(|row| row.excel.as_ref()).collect();
            Some(serde_json::json!({ "filename": plan.first()?.filename, "cells": cells }))
        })
        .collect();
    serde_json::json!({
        "config": config,
        "previews": previews,
        "wordSlot": cursor.word_slot_in_page_1based,
        "excelSlot": cursor.excel_slot_in_sheet_1based,
        "badge": format_pill_badge(cursor),
        "nextSeq": cursor.next_seq,
    })
}

pub(crate) fn render_studio(data: &serde_json::Value) -> String {
    let template = include_str!("studio.html");
    let template = if data.get("apiToken").is_some() {
        template
            .replace("/*STUDIO_LIVE*/", include_str!("studio_live.js"))
            .replace(
                "default-src 'none';",
                "default-src 'none'; connect-src 'self';",
            )
    } else {
        template.replace("/*STUDIO_LIVE*/", "")
    };
    template.replace("/*STUDIO_DATA*/", &data.to_string().replace('<', "\\u003c"))
}

pub fn render_offline_studio_html(config: &SnapMatrixConfig, cursor: &CursorSnapshot) -> String {
    render_studio(&studio_data(config, cursor))
}
