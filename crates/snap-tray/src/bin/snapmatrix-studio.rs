#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    const USAGE: &str = "snapmatrix-studio [--config <path>] [--cursor <path>]";
    let mut config = None;
    let mut cursor = None;
    let mut args = env::args_os().skip(1);
    while let Some(option) = args.next() {
        let target = match option.to_str() {
            Some("--config") if config.is_none() => &mut config,
            Some("--cursor") if cursor.is_none() => &mut cursor,
            _ => return Err(USAGE.into()),
        };
        let value = args
            .next()
            .filter(|s| !s.to_string_lossy().starts_with("--"))
            .ok_or(USAGE)?;
        *target = Some(PathBuf::from(value));
    }
    Ok(snap_tray::studio_server::open_studio(config, cursor)?)
}

fn main() -> ExitCode {
    if let Err(e) = run() {
        eprintln!("snapmatrix-studio: {e}");
        #[cfg(windows)]
        snap_tray::daemon_win32::show_error(&format!("无法打开 Rule Studio。\n\n{e}"));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
