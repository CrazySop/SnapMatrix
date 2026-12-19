use std::cell::Cell;
use std::fs;
use std::io;
use std::path::Path;
use std::rc::Rc;

use snap_types::{CaptureMode, ExcelStepPolicy, MonitorScope, OutputProfile, PageOrientation};

use crate::{
    default_industrial_config, format_pill_badge, render_offline_studio_html, simulate_batch_plan,
    CursorController, ProfileDto, SnapMatrixConfig, StudioHostManager, StudioState,
};

fn defaults() -> SnapMatrixConfig {
    default_industrial_config(Path::new("测试输出"))
}

fn combined() -> OutputProfile {
    let config = defaults();
    let mut profile = config.profile("word").unwrap();
    profile.excel_sink = config.profile("excel").unwrap().excel_sink;
    profile
}

#[test]
fn five_workflows_round_trip_through_json_and_shared_types() {
    let config = defaults();
    config.validate().unwrap();
    let json = serde_json::to_string(&config).unwrap();
    assert_eq!(
        serde_json::from_str::<SnapMatrixConfig>(&json).unwrap(),
        config
    );
    let keys: Vec<_> = config.profiles.iter().map(|p| p.hotkey.as_str()).collect();
    assert_eq!(
        keys,
        [
            "Ctrl+Alt+A",
            "Alt+PrtSc",
            "Ctrl+Shift+W",
            "Ctrl+Shift+E",
            "Ctrl+Shift+R"
        ]
    );
    for dto in &config.profiles {
        assert_eq!(
            ProfileDto::from(OutputProfile::try_from(dto).unwrap()),
            *dto
        );
    }
    let active = config.active_profile().unwrap();
    assert_eq!(active.mode, CaptureMode::RegionInteractive);
    assert!(active.copy_to_clipboard && active.file_sink.is_none());
    assert_eq!(
        config.profile("window").unwrap().mode,
        CaptureMode::ActiveWindowShadowless
    );
    let word = config.profile("word").unwrap().word_sink.unwrap();
    assert_eq!(
        (word.orientation, word.slots_per_page()),
        (PageOrientation::PortraitA4, 4)
    );
    let repeat = config.profile("repeat").unwrap();
    assert_eq!(repeat.mode, CaptureMode::RepeatLastRegion);
    assert!(!repeat.copy_to_clipboard && repeat.file_sink.is_some());
}

#[test]
fn omitted_ui_flags_default_to_true_and_explicit_false_survives() {
    let mut value = serde_json::to_value(defaults()).unwrap();
    let obj = value.as_object_mut().unwrap();
    obj.remove("destroy_webview_on_studio_close");
    obj.remove("show_cursor_pill");
    let mut config: SnapMatrixConfig = serde_json::from_value(value).unwrap();
    assert!(config.destroy_webview_on_studio_close && config.show_cursor_pill);
    config.destroy_webview_on_studio_close = false;
    config.show_cursor_pill = false;
    config.profiles[0].mode = CaptureMode::FullScreen(MonitorScope::AllVirtualDesktop);
    let value = serde_json::to_value(&config).unwrap();
    assert_eq!(
        serde_json::from_value::<SnapMatrixConfig>(value).unwrap(),
        config
    );
}

#[test]
fn previous_config_and_cursor_json_gain_safe_defaults_and_roundtrip_negative_origins() {
    let mut old = serde_json::to_value(defaults()).unwrap();
    old.as_object_mut().unwrap().remove("image_optimization");
    let config: SnapMatrixConfig = serde_json::from_value(old).unwrap();
    assert_eq!(
        config.image_optimization,
        crate::ImageOptimizationDto::default()
    );
    assert_eq!(
        snap_capture::ImageEncodeOptions::from(config.image_optimization),
        snap_capture::ImageEncodeOptions::default()
    );
    let old = serde_json::json!({"next_seq":17,"word_index":5,"excel_index":8});
    let mut cursor: CursorController = serde_json::from_value(old.clone()).unwrap();
    assert!(cursor.last_region.is_none());
    assert_eq!(serde_json::to_value(cursor).unwrap(), old);
    let rect = snap_capture::ScreenRect::new(-1600, -24, 1200, 800);
    cursor.last_region = Some(rect.into());
    let restored: CursorController =
        serde_json::from_slice(&serde_json::to_vec(&cursor).unwrap()).unwrap();
    assert_eq!(restored, cursor);
    assert_eq!(
        restored.last_region.map(snap_capture::ScreenRect::from),
        Some(rect)
    );
}

#[test]
fn rejects_duplicate_hotkeys_independent_of_case_spacing_and_modifier_order() {
    let mut config = defaults();
    config.profiles[0].hotkey = " shift + Ctrl + w ".into();
    assert!(config.validate().unwrap_err().contains("duplicate hotkey"));
}

#[test]
fn rejects_bad_cell_references_and_off_sheet_spans() {
    let mut config = defaults();
    for cell in ["", "1B", "A+1", "B0", "B2:D3", "XFE1", "XFD1048576"] {
        config.profiles[3].excel_sink.as_mut().unwrap().start_cell = cell.into();
        assert!(config.validate().is_err(), "{cell}");
    }
}

#[test]
fn rejects_blank_pattern() {
    let mut config = defaults();
    config.profiles[1].file_sink.as_mut().unwrap().pattern = " \t".into();
    assert!(config.validate().is_err());
}

#[test]
fn rejects_empty_word_grid() {
    let mut config = defaults();
    config.profiles[2]
        .word_sink
        .as_mut()
        .unwrap()
        .grid_rows_per_page = 0;
    assert!(config.validate().is_err());
}

#[test]
fn rejects_empty_excel_sheet_and_overflowing_steps() {
    let mut config = defaults();
    config.profiles[3]
        .excel_sink
        .as_mut()
        .unwrap()
        .max_images_per_sheet = 0;
    assert!(config.validate().is_err());
    let rule = config.profiles[3].excel_sink.as_mut().unwrap();
    rule.max_images_per_sheet = u32::MAX;
    rule.step_policy = ExcelStepPolicy::Right { col_step: u32::MAX };
    assert!(config.validate().is_err());
}

#[test]
fn rejects_unknown_active_profile_and_duplicate_ids() {
    let mut config = defaults();
    config.active_profile_id = "gone".into();
    assert!(config.validate().is_err());
    config.active_profile_id = "word".into();
    config.profiles[0].profile_id = "word".into();
    assert!(config.validate().is_err());
}

#[test]
fn captures_advance_all_positions_skips_only_move_one() {
    let mut cursor = CursorController::new(41);
    cursor.record_capture();
    assert_eq!(
        cursor,
        CursorController {
            next_seq: 42,
            word_index: 1,
            excel_index: 1,
            last_region: None,
        }
    );
    cursor.skip_word_slot();
    assert_eq!(
        (cursor.next_seq, cursor.word_index, cursor.excel_index),
        (42, 2, 1)
    );
    cursor.skip_excel_cell();
    assert_eq!(
        (cursor.next_seq, cursor.word_index, cursor.excel_index),
        (42, 2, 2)
    );
}

#[test]
fn force_next_always_advances_even_on_boundary_and_reset_restores_origin() {
    let mut cursor = CursorController::default();
    cursor.skip_word_slot();
    cursor.force_next_word_page(4);
    assert_eq!((cursor.word_index, cursor.excel_index), (4, 0));
    cursor.force_next_word_page(4);
    cursor.skip_excel_cell();
    cursor.force_next_excel_sheet(8);
    assert_eq!((cursor.word_index, cursor.excel_index), (8, 8));
    cursor.force_next_excel_sheet(8);
    assert_eq!(
        (cursor.next_seq, cursor.word_index, cursor.excel_index),
        (1, 8, 16)
    );
    cursor.reset_all(100);
    assert_eq!(cursor, CursorController::new(100));
}

#[test]
fn badge_shows_one_based_positions_and_omits_disabled_sinks() {
    let cursor = CursorController {
        next_seq: 10,
        word_index: 9,
        excel_index: 9,
        last_region: None,
    };
    assert_eq!(
        format_pill_badge(&cursor.snapshot_for_profile(&combined())),
        "DOCX P.03 [2/4] | XLSX 测试截图_02 -> F2 [2/8]"
    );
    let config = defaults();
    let word = config.profile("word").unwrap();
    assert_eq!(
        format_pill_badge(&cursor.snapshot_for_profile(&word)),
        "DOCX P.03 [2/4]"
    );
    assert_eq!(
        format_pill_badge(&cursor.snapshot_for_profile(&config.active_profile().unwrap())),
        "SEQ 0010"
    );
}

#[test]
fn json_state_can_replace_an_existing_file_and_rejects_corruption() {
    let dir = std::env::current_exe()
        .unwrap()
        .with_file_name(format!("tray-state-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("cursor.json");
    let mut cursor = CursorController::new(7);
    cursor.save(&path).unwrap();
    cursor.skip_excel_cell();
    cursor.save(&path).unwrap();
    assert_eq!(CursorController::load(&path).unwrap(), cursor);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    fs::write(&path, b"{").unwrap();
    assert!(CursorController::load(&path).is_err());
    let config = defaults();
    config.save(&path).unwrap();
    assert_eq!(SnapMatrixConfig::load(&path).unwrap(), config);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn twelve_shots_match_word_and_excel_boundaries() {
    let cursor = CursorController::default();
    let rows = simulate_batch_plan(&combined(), &cursor, 12);
    assert_eq!(rows.len(), 12);
    let cells = [
        ("B2", "D5"),
        ("F2", "H5"),
        ("B7", "D10"),
        ("F7", "H10"),
        ("B12", "D15"),
        ("F12", "H15"),
        ("B17", "D20"),
        ("F17", "H20"),
    ];
    for (i, shot) in rows.iter().enumerate() {
        assert_eq!(
            shot.filename.as_ref().unwrap(),
            &format!("word_{:04}.png", i + 1)
        );
        let word = shot.word.as_ref().unwrap();
        assert_eq!(word.page as usize, i / 4 + 1);
        assert_eq!(
            (word.row, word.col),
            [(1, 1), (1, 2), (2, 1), (2, 2)][i % 4]
        );
        let excel = shot.excel.as_ref().unwrap();
        assert_eq!(
            excel.sheet_name,
            if i < 8 {
                "测试截图_01"
            } else {
                "测试截图_02"
            }
        );
        assert_eq!(
            (excel.cell_a1.as_str(), excel.span_end_a1.as_str()),
            cells[i % 8]
        );
    }
    assert_eq!(cursor, CursorController::default());
}

#[test]
fn preview_honors_independent_offsets_and_filename_widths() {
    let mut profile = combined();
    let rule = profile.file_sink.as_mut().unwrap();
    rule.project_prefix = "UI/ QA".into();
    rule.pattern = "{proj}_{seq}_{seq:06d}.png".into();
    rule.seq_padding = 3;
    let cursor = CursorController {
        next_seq: 27,
        word_index: 6,
        excel_index: 8,
        last_region: None,
    };
    let rows = simulate_batch_plan(&profile, &cursor, 1);
    let shot = &rows[0];
    assert_eq!(shot.filename.as_deref(), Some("UI_QA_027_000027.png"));
    assert_eq!(shot.word.as_ref().unwrap().row, 2);
    assert_eq!(shot.excel.as_ref().unwrap().sheet_name, "测试截图_02");
    assert_eq!(shot.excel.as_ref().unwrap().cell_a1, "B2");
}

#[test]
fn preview_handles_down_right_and_disabled_sinks() {
    let cursor = CursorController::default();
    let mut profile = combined();
    for (step, cell) in [
        (ExcelStepPolicy::Down { row_step: 12 }, "B14"),
        (ExcelStepPolicy::Right { col_step: 25 }, "AA2"),
    ] {
        profile.excel_sink.as_mut().unwrap().step_policy = step;
        let rows = simulate_batch_plan(&profile, &cursor, 2);
        assert_eq!(rows[1].excel.as_ref().unwrap().cell_a1, cell);
    }
    let clipboard = defaults().active_profile().unwrap();
    assert!(simulate_batch_plan(&clipboard, &cursor, 0).is_empty());
    let rows = simulate_batch_plan(&clipboard, &cursor, 1);
    assert!(rows[0].filename.is_none() && rows[0].word.is_none() && rows[0].excel.is_none());
}

#[test]
fn studio_launches_once_and_destroys_exactly_once_on_close() {
    let destroyed = Rc::new(Cell::new(0));
    let count = Rc::clone(&destroyed);
    let mut host = StudioHostManager::new(&defaults());
    assert_eq!(host.state(), StudioState::UnloadedTrayResident);
    let active = host
        .open_studio(|| {
            Ok((Some(42), move || {
                count.set(count.get() + 1);
                Ok(())
            }))
        })
        .unwrap();
    assert_eq!(active, StudioState::StudioActive { pid: Some(42) });
    assert_eq!(
        host.open_studio::<fn() -> io::Result<()>>(|| panic!("duplicate launch"))
            .unwrap(),
        active
    );
    assert_eq!(
        host.close_studio().unwrap(),
        StudioState::UnloadedTrayResident
    );
    host.close_studio().unwrap();
    assert_eq!(destroyed.get(), 1);
}

#[test]
fn launch_failure_and_keep_warm_policy_preserve_ownership() {
    let destroyed = Rc::new(Cell::new(false));
    let flag = Rc::clone(&destroyed);
    let mut config = defaults();
    config.destroy_webview_on_studio_close = false;
    let mut host = StudioHostManager::new(&config);
    assert!(host
        .open_studio::<fn() -> io::Result<()>>(|| Err(io::Error::other("launch failed")))
        .is_err());
    assert_eq!(host.state(), StudioState::UnloadedTrayResident);
    host.open_studio(|| {
        Ok((None, move || {
            flag.set(true);
            Ok(())
        }))
    })
    .unwrap();
    assert_eq!(
        host.close_studio().unwrap(),
        StudioState::StudioActive { pid: None }
    );
    assert!(!destroyed.get());
    drop(host);
    assert!(destroyed.get());
}

#[test]
fn failed_close_keeps_session_available_for_retry() {
    let mut host = StudioHostManager::new(&defaults());
    let mut busy = true;
    let active = host
        .open_studio(|| {
            Ok((None, move || {
                if std::mem::take(&mut busy) {
                    return Err(io::Error::other("busy"));
                }
                Ok(())
            }))
        })
        .unwrap();
    assert!(host.close_studio().is_err());
    assert_eq!(host.state(), active);
    assert_eq!(
        host.close_studio().unwrap(),
        StudioState::UnloadedTrayResident
    );
}

#[test]
fn offline_studio_has_no_external_assets_or_emoji() {
    let cursor = CursorController::default().snapshot_for_profile(&combined());
    let html = render_offline_studio_html(&defaults(), &cursor);
    assert!(html.contains("Rule Studio") && html.contains("Ctrl+Shift+E"));
    assert!(html.contains("测试截图_01") && html.contains("DOCX P.01"));
    for external in ["http:", "https:", "src=", "href=\"//", "@import", "fetch("] {
        assert!(!html.contains(external), "{external}");
    }
    assert!(!html
        .chars()
        .any(|c| matches!(c, '\u{1f000}'..='\u{1faff}' | '\u{2600}'..='\u{27bf}' | '\u{fe0f}')));
}

#[test]
fn studio_escapes_embedded_json_without_corrupting_profile_data() {
    let mut config = defaults();
    let raw = "</script><script>alert(1)</script>";
    config.profiles[1]
        .file_sink
        .as_mut()
        .unwrap()
        .project_prefix = raw.into();
    let cursor = CursorController::default().snapshot_for_profile(&combined());
    let html = render_offline_studio_html(&config, &cursor);
    assert!(!html.contains(raw));
    let (_, script) = html.split_once("id=\"data\">").unwrap();
    let (json, _) = script.split_once("</script>").unwrap();
    let data: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(data["config"], serde_json::to_value(&config).unwrap());
}

#[cfg(windows)]
#[test]
fn isolated_native_surfaces_never_bake_chrome_into_export() {
    use crate::{
        config_store::Theme,
        launcher::{History, Launcher, State},
        native::{self, R},
        overlay_view::Overlay,
        pipeline::gui::{FrozenDesktop, Mode, Office},
        settings::Settings,
    };
    use std::ptr::null;
    use windows_sys::Win32::{
        System::StationsAndDesktops as desktop, UI::WindowsAndMessaging as wm,
    };
    // This desktop is never made the input desktop. No real screenshot, system
    // keyboard events, global registrations, file dialogs or clipboard writes.
    let name = native::wide(&format!("SnapMatrix-test-{}", std::process::id()));
    let handle = unsafe {
        desktop::CreateDesktopW(
            name.as_ptr(),
            null(),
            null(),
            0,
            desktop::DESKTOP_READOBJECTS
                | desktop::DESKTOP_WRITEOBJECTS
                | desktop::DESKTOP_CREATEWINDOW
                | desktop::DESKTOP_CREATEMENU,
            null(),
        )
    };
    assert!(!handle.is_null(), "{}", io::Error::last_os_error());
    let id = handle as usize;
    let worker = std::thread::spawn(move || {
        assert_ne!(
            unsafe { desktop::SetThreadDesktop(id as desktop::HDESK) },
            0
        );
        let mut config = defaults();
        config.ui.theme = Theme::Light;
        let t = native::palette(&config.ui.theme);
        let history = History::default();
        let cursor = CursorController::default();
        let state = State {
            config: &config,
            cursor: &cursor,
            history: &history,
            office: Office::default(),
            conflict: None,
            theme: t,
        };
        let a = Launcher::new(&state).unwrap();
        a.window.show(false);
        a.paint(&state).unwrap();
        let mut e = Settings::new(4, &config, Path::new("config.json"), &[]).unwrap();
        e.window.show(false);
        e.paint(&cursor, &[]).unwrap();
        e.excel = true;
        e.draft.ui.theme = Theme::Dark;
        e.paint(&cursor, &[]).unwrap();
        let hidden = native::Hidden::begin().unwrap();
        assert!(!a.window.visible() && !e.window.visible());
        let bounds = R::new(0, 0, 800, 480);
        let src = FrozenDesktop {
            pixels: snap_capture::RgbaFrame::new(
                800,
                480,
                96,
                96,
                [5, 47, 98, 255].repeat(800 * 480),
            )
            .unwrap(),
            bounds,
            monitors: vec![bounds],
            primary: bounds,
            start: (110, 120),
        };
        let mut v = Overlay::new(
            src,
            Mode::Region,
            &config.capture,
            t,
            None,
            None,
            String::new(),
        )
        .unwrap();
        let hwnd = v.owner();
        for (message, x, y) in [
            (wm::WM_LBUTTONDOWN, 110, 120),
            (wm::WM_MOUSEMOVE, 409, 299),
            (wm::WM_LBUTTONUP, 409, 299),
        ] {
            let m = wm::MSG {
                hwnd,
                message,
                pt: windows_sys::Win32::Foundation::POINT { x, y },
                ..Default::default()
            };
            v.event(&m).unwrap();
        }
        let (frame, region) = v.export().unwrap().unwrap();
        assert_eq!(region, R::new(110, 120, 300, 180));
        assert_eq!(frame.pixels, [5, 47, 98, 255].repeat(300 * 180));
        drop(v);
        drop(hidden);
        assert!(a.window.visible() && e.window.visible());
        let mut pin =
            crate::pin::Pin::new(frame.clone(), Some((110, 120)), &config.pin, t).unwrap();
        pin.click_through(true, t).unwrap();
        let h = pin.window.hwnd;
        let style = || unsafe { wm::GetWindowLongW(h, wm::GWL_EXSTYLE) as u32 };
        assert_ne!(style() & wm::WS_EX_TRANSPARENT, 0);
        pin.click_through(false, t).unwrap();
        assert_eq!(style() & wm::WS_EX_TRANSPARENT, 0);
        let card = crate::toast::Card::new(frame, (110, 120), t).unwrap();
        assert!(card.window.visible());
    });
    let outcome = worker.join();
    unsafe {
        desktop::CloseDesktop(handle);
    }
    outcome.unwrap();
}
