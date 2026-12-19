//! Shared tray and CLI logic. Capture and Office writes run only on an explicit shot.
pub mod config_store;
pub mod cursor_pill;
pub mod daemon_win32;
#[cfg(windows)]
mod icon;
#[cfg(windows)]
mod launcher;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod overlay_view;
#[cfg(windows)]
mod pin;
pub mod pipeline;
pub mod plan_preview;
#[cfg(windows)]
mod settings;
pub mod studio_host;
#[cfg(any(test, feature = "studio-compat"))]
pub mod studio_server;
#[cfg(windows)]
mod toast;

#[cfg(test)]
mod tests;

pub use config_store::{
    default_industrial_config, resolve_default_paths, ImageOptimizationDto, ProfileDto,
    SnapMatrixConfig,
};
pub use cursor_pill::{format_pill_badge, CursorController, RememberedRect};
pub use pipeline::{execute_capture_shot, execute_capture_shot_with_options, ShotExecutionSummary};
pub use plan_preview::{simulate_batch_plan, PlannedShotRow};
pub use snap_types::{CursorSnapshot, OutputProfile};
pub use studio_host::{render_offline_studio_html, StudioHostManager, StudioState};
