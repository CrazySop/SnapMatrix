use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use serde::Serializer;
use snap_tray::{
    default_industrial_config, format_pill_badge, plan_preview::planned_shots,
    render_offline_studio_html, CursorController, OutputProfile, SnapMatrixConfig,
};

const USAGE: &str = "\
snapmatrix init-config <path>
snapmatrix status --config <path> [--cursor <cursor.json>]
snapmatrix preview-plan --config <path> [--profile <id>] [--shots <N>] [--cursor <cursor.json>]
snapmatrix cursor <skip-word|next-page|skip-excel|next-sheet|reset> --cursor <cursor.json> --config <path>
snapmatrix export-studio --config <path> --out <studio.html> [--cursor <cursor.json>]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("snapmatrix: {err}");
            ExitCode::FAILURE
        }
    }
}

// The desktop session has independent Word and Excel controls even when F1
// is active. Only borrow a layout from another profile if it is unambiguous.
fn session_layout(
    config: &SnapMatrixConfig,
    mut active: OutputProfile,
) -> Result<OutputProfile, String> {
    let mut words = config.profiles.iter().filter_map(|p| p.word_sink.as_ref());
    if active.word_sink.is_none() {
        if let (Some(word), None) = (words.next(), words.next()) {
            active.word_sink = Some(word.clone().into());
        }
    }
    let mut sheets = config.profiles.iter().filter_map(|p| p.excel_sink.as_ref());
    if active.excel_sink.is_none() {
        if let (Some(excel), None) = (sheets.next(), sheets.next()) {
            active.excel_sink = Some(excel.clone().try_into()?);
        }
    }
    Ok(active)
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_default();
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

    let action = if command == "cursor" {
        Some(args.next().ok_or(USAGE)?)
    } else {
        None
    };
    let mut flags = HashMap::new();
    while let Some(flag) = args.next() {
        let value = args.next().filter(|s| !s.starts_with("--")).ok_or(USAGE)?;
        if flags.insert(flag, value).is_some() {
            return Err("duplicate option".into());
        }
    }
    let path = flags.remove("--config").ok_or(USAGE)?;
    let cursor_path = flags.remove("--cursor");
    let mut shots = 12;
    let mut profile_id = None;
    let mut output = None;
    match command.as_str() {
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

    let config = SnapMatrixConfig::load(Path::new(&path))?;
    let profile = config.profile(profile_id.as_deref().unwrap_or(&config.active_profile_id))?;
    let seq_start = profile.file_sink.as_ref().map_or(1, |rule| rule.seq_start);
    let mut cursor = match cursor_path.as_deref() {
        Some(file) => match CursorController::load(Path::new(file)) {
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

    let layout = session_layout(&config, profile)?;
    if let Some(action) = action {
        match action.as_str() {
            "skip-word" => cursor.skip_word_slot(),
            "next-page" => {
                let word = layout
                    .word_sink
                    .as_ref()
                    .ok_or("select a profile with a Word layout")?;
                cursor.force_next_word_page(word.slots_per_page());
            }
            "skip-excel" => cursor.skip_excel_cell(),
            "next-sheet" => {
                let excel = layout
                    .excel_sink
                    .as_ref()
                    .ok_or("select a profile with an Excel layout")?;
                cursor.force_next_excel_sheet(excel.max_images_per_sheet);
            }
            "reset" => cursor.reset_all(seq_start),
            _ => return Err(USAGE.into()),
        }
        cursor.save(Path::new(cursor_path.as_deref().ok_or(USAGE)?))?;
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
