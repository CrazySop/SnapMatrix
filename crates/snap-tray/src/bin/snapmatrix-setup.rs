#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

//! For redistributable MSVC builds set RUSTFLAGS to "-C target-feature=+crt-static"
//! for all three binaries. Run the resulting stub with --pack-installer to bundle them.

#[cfg(windows)]
#[path = "setup/archive.rs"]
mod archive;
#[cfg(windows)]
#[path = "setup/install.rs"]
mod install;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use snap_tray::daemon_win32::{attach_parent_console, show_error};
    use std::env;
    use std::process::ExitCode;

    let args: Vec<_> = env::args_os().skip(1).collect();
    let cli = args
        .iter()
        .any(|arg| arg == "--silent" || arg == "--pack-installer" || arg == "--finish-removal");
    if cli {
        attach_parent_console();
    }
    match install::run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("SnapMatrix Setup: {e}");
            if !cli {
                show_error(&format!("操作未完成。\n\n{e}"));
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("SnapMatrix Setup requires Windows.");
    std::process::ExitCode::FAILURE
}
