#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serializer;
use snap_capture::ScreenRect;
use snap_office::{
    discover_cursor, discover_next_sequence, is_file_locked, select_route, OfficeInsertReport,
    OfficeRoute,
};
use snap_tray::{
    default_industrial_config, execute_capture_shot_with_options, format_pill_badge,
    plan_preview::planned_shots, render_offline_studio_html, resolve_default_paths,
    CursorController, OutputProfile, SnapMatrixConfig,
};

const USAGE: &str = "\
snapmatrix [--gui-daemon]
snapmatrix --open-studio [--config <path>] [--cursor <cursor.json>]
snapmatrix init-config <path>
snapmatrix daemon [--config <path>] [--cursor <cursor.json>] [--max-events <N>]
snapmatrix capture --config <path> [--profile <id>] [--cursor <cursor.json>] [--rect x,y,w,h | --synthetic WxH] [--title <win_title>] [--no-clipboard] [--interactive]
snapmatrix batch-capture --config <path> [--profile <id>] [--cursor <cursor.json>] --shots <N> [--synthetic WxH] [--title <win_title>] [--no-clipboard]
  Region profiles default to the primary monitor. Repeat uses the last saved rectangle when available.
  Daemon counts hotkey and menu commands. Use --max-events 0 for an initialization check.
snapmatrix status [--config <path>] [--cursor <cursor.json>]
snapmatrix preview-plan --config <path> [--profile <id>] [--shots <N>] [--cursor <cursor.json>]
snapmatrix cursor <skip-word|next-page|skip-excel|next-sheet|reset> --cursor <cursor.json> --config <path>
snapmatrix export-studio --config <path> --out <studio.html> [--cursor <cursor.json>]";

fn main() -> ExitCode {
    #[cfg(windows)]
    if env::args_os().len() > 1 {
        snap_tray::daemon_win32::attach_parent_console();
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("snapmatrix: {err}");
            #[cfg(windows)]
            if matches!(
                env::args().nth(1).as_deref(),
                None | Some("--gui-daemon" | "--open-studio")
            ) {
                snap_tray::daemon_win32::show_error(&format!("无法启动 SnapMatrix。\n\n{err}"));
            }
            ExitCode::FAILURE
        }
    }
}

fn parse_rect(value: &str) -> Result<ScreenRect, Box<dyn Error>> {
    let parts: Vec<_> = value.split(',').map(str::trim).collect();
    let [x, y, w, h] = parts.as_slice() else {
        return Err("expected --rect x,y,w,h".into());
    };
    Ok(ScreenRect::new(
        x.parse()?,
        y.parse()?,
        w.parse()?,
        h.parse()?,
    ))
}

fn parse_size(value: &str) -> Result<(u32, u32), Box<dyn Error>> {
    let (w, h) = value
        .split_once(['x', 'X'])
        .ok_or("expected --synthetic WxH")?;
    Ok((w.parse()?, h.parse()?))
}

fn capture_cursor(
    profile: &OutputProfile,
    path: Option<&Path>,
) -> Result<CursorController, Box<dyn Error>> {
    if let Some(path) = path {
        match CursorController::load(path) {
            Ok(cursor) => return Ok(cursor),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    // Offline reports restore their own counts after append. Never require a
    // SnapMatrix ZIP manifest from a locked or live-only Office document.
    let seq = if let Some(rule) = &profile.file_sink {
        discover_next_sequence(rule)
    } else {
        let mut offline = profile.clone();
        offline.word_sink = offline.word_sink.filter(|r| {
            select_route(r.route_policy, is_file_locked(&r.docx_path)) == OfficeRoute::OfflineOoxml
        });
        offline.excel_sink = offline.excel_sink.filter(|r| {
            select_route(r.route_policy, is_file_locked(&r.xlsx_path)) == OfficeRoute::OfflineOoxml
        });
        discover_cursor(&offline)?.next_seq
    };
    Ok(CursorController::new(seq))
}

fn run_capture(
    config: &SnapMatrixConfig,
    cursor_path: Option<&Path>,
    batch: bool,
    mut flags: HashMap<String, String>,
) -> Result<(), Box<dyn Error>> {
    let profile_id = flags.remove("--profile");
    let profile = config.profile(profile_id.as_deref().unwrap_or(&config.active_profile_id))?;
    let title = flags.remove("--title").unwrap_or_default();
    let allow_clipboard = flags.remove("--no-clipboard").is_none();
    let interactive_ui = !batch && flags.remove("--interactive").is_some();
    let synthetic = flags
        .remove("--synthetic")
        .as_deref()
        .map(parse_size)
        .transpose()?;
    let (shots, rect) = if batch {
        let shots = flags.remove("--shots").ok_or(USAGE)?.parse::<u32>()?;
        if shots == 0 {
            return Err("--shots must be positive".into());
        }
        (shots, None)
    } else {
        (
            1,
            flags
                .remove("--rect")
                .as_deref()
                .map(parse_rect)
                .transpose()?,
        )
    };
    if !flags.is_empty() {
        return Err(USAGE.into());
    }
    let mut cursor = capture_cursor(&profile, cursor_path)?;
    for i in 1..=shots {
        let before = cursor;
        let result = execute_capture_shot_with_options(
            &profile,
            &mut cursor,
            rect,
            synthetic,
            &title,
            allow_clipboard,
            config.image_optimization.into(),
            interactive_ui,
        );
        // Checkpoint each shot, including already committed sinks on a partial failure.
        if let Some(path) = cursor_path.filter(|_| cursor != before) {
            cursor.save(path)?;
        }
        let shot = result.map_err(|e| {
            if (cursor.next_seq, cursor.word_index, cursor.excel_index)
                == (before.next_seq, before.word_index, before.excel_index) {
                format!("shot {i}/{shots}: {e}")
            } else {
                format!("shot {i}/{shots} partially written (next_seq={} word_index={} excel_index={}): {e}",
                    cursor.next_seq, cursor.word_index, cursor.excel_index)
            }
        })?;
        println!(
            "shot={i}/{shots} profile={} seq={} size={}x{} clipboard={} next_seq={}",
            profile.profile_id,
            shot.seq,
            shot.meta.width_px,
            shot.meta.height_px,
            shot.clipboard_written,
            shot.snapshot.next_seq
        );
        if let Some(file) = shot.saved_file {
            println!("file={}", file.display());
        }
        for (sink, report) in [("word", shot.word_report), ("excel", shot.excel_report)] {
            match report {
                Some(OfficeInsertReport::Word(r)) => println!(
                    "word=docx page={} slot={} images={}",
                    r.page_1based, r.slot_in_page_1based, r.total_images
                ),
                Some(OfficeInsertReport::Excel(r)) => println!(
                    "excel=xlsx sheet={} cell={} images={}",
                    r.sheet_name,
                    r.coord.to_a1(),
                    r.total_images
                ),
                Some(OfficeInsertReport::LiveCom) => println!("{sink}=live-com unsaved"),
                None => {}
            }
        }
        if config.show_cursor_pill {
            println!("{}", shot.pill_badge);
        }
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_default();
    if command.is_empty() || command == "--gui-daemon" {
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let (config, cursor) = resolve_default_paths()?;
        return Ok(snap_tray::daemon_win32::run_gui(
            &config,
            Some(&cursor),
            if command.is_empty() {
                snap_tray::daemon_win32::Startup::Launcher
            } else {
                snap_tray::daemon_win32::Startup::Quiet
            },
        )?);
    }
    if matches!(command.as_str(), "-h" | "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    if command == "init-config" {
        let name = args.next().ok_or(USAGE)?;
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        let path = Path::new(&name);
        let parent = path.parent().ok_or("expected a config filename")?;
        fs::create_dir_all(parent)?;
        let config = default_industrial_config(&parent.join("Captures"));
        config.validate()?;
        serde_json::to_writer_pretty(File::create_new(path)?, &config)?;
        println!("Created {}", path.display());
        return Ok(());
    }

    if command == "studio" {
        return Err("浏览器服务已停用。请使用 --open-studio 打开原生设置。".into());
    }
    let action = if command == "cursor" {
        Some(args.next().ok_or(USAGE)?)
    } else {
        None
    };
    let mut flags = HashMap::new();
    while let Some(flag) = args.next() {
        let value = if matches!(
            flag.as_str(),
            "--no-clipboard" | "--interactive" | "--no-open"
        ) {
            String::new()
        } else {
            args.next().filter(|s| !s.starts_with("--")).ok_or(USAGE)?
        };
        if flags.insert(flag, value).is_some() {
            return Err("duplicate option".into());
        }
    }
    let path = flags.remove("--config").map(PathBuf::from);
    let mut cursor_path = flags.remove("--cursor").map(PathBuf::from);
    if command == "--open-studio" && flags.is_empty() {
        let (path, default_cursor) = match path {
            Some(p) => {
                let cursor = p.with_file_name("cursor.json");
                (p, cursor)
            }
            None => resolve_default_paths()?,
        };
        return Ok(snap_tray::daemon_win32::run_gui(
            &path,
            Some(cursor_path.as_deref().unwrap_or(&default_cursor)),
            snap_tray::daemon_win32::Startup::Settings,
        )?);
    }
    let path = match path {
        Some(path) => path,
        None if matches!(command.as_str(), "daemon" | "status") => {
            let (path, cursor) = resolve_default_paths()?;
            if cursor_path.is_none() && (command != "status" || cursor.is_file()) {
                cursor_path = Some(cursor);
            }
            path
        }
        None => return Err(USAGE.into()),
    };
    let mut shots = 12;
    let mut profile_id = None;
    let mut output = None;
    match command.as_str() {
        "daemon" => {
            let limit = flags
                .remove("--max-events")
                .map(|s| s.parse::<u32>())
                .transpose()?;
            if !flags.is_empty() {
                return Err(USAGE.into());
            }
            snap_tray::daemon_win32::run_daemon(&path, cursor_path.as_deref(), limit)?;
            return Ok(());
        }
        "capture" | "batch-capture" => {
            let config = SnapMatrixConfig::load(&path)?;
            return run_capture(
                &config,
                cursor_path.as_deref(),
                command == "batch-capture",
                flags,
            );
        }
        "status" => {}
        "cursor" if cursor_path.is_some() => {}
        "preview-plan" => {
            profile_id = flags.remove("--profile");
            if let Some(n) = flags.remove("--shots") {
                shots = n.parse::<u32>()?;
            }
        }
        "export-studio" => output = Some(flags.remove("--out").ok_or(USAGE)?),
        _ => return Err(USAGE.into()),
    }
    if !flags.is_empty() {
        return Err(USAGE.into());
    }

    let config = SnapMatrixConfig::load(&path)?;
    let profile = config.profile(profile_id.as_deref().unwrap_or(&config.active_profile_id))?;
    let seq_start = profile.file_sink.as_ref().map_or(1, |rule| rule.seq_start);
    let mut cursor = match cursor_path.as_deref() {
        Some(file) => match CursorController::load(file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && action.is_some() => {
                CursorController::new(seq_start)
            }
            result => result?,
        },
        None => CursorController::new(seq_start),
    };

    if command == "preview-plan" {
        let mut stdout = io::BufWriter::new(io::stdout().lock());
        serde_json::Serializer::pretty(&mut stdout)
            .collect_seq(planned_shots(&profile, &cursor, shots))?;
        writeln!(stdout)?;
        stdout.flush()?;
        return Ok(());
    }

    let layout = config.session_layout()?;
    if let Some(action) = action {
        cursor.apply_action(&action, &layout)?;
        cursor.save(cursor_path.as_deref().ok_or(USAGE)?)?;
    }
    let snapshot = cursor.snapshot_for_profile(&layout);
    if let Some(file) = output {
        let html = render_offline_studio_html(&config, &snapshot);
        File::create_new(&file)?.write_all(html.as_bytes())?;
        println!("Created {file}");
    } else {
        println!(
            "profile={} hotkey={} next_seq={} word_index={} excel_index={}",
            layout.profile_id,
            layout.hotkey,
            cursor.next_seq,
            cursor.word_index,
            cursor.excel_index
        );
        if config.show_cursor_pill {
            println!("{}", format_pill_badge(&snapshot));
        }
    }
    Ok(())
}
