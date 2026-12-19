//! Shared tray and CLI logic. Capture and Office writes run only on an explicit shot.
pub mod config_store;
pub mod cursor_pill;
pub mod pipeline;
pub mod plan_preview;
pub mod studio_host;

#[cfg(test)]
mod tests;

pub use config_store::{default_industrial_config, ProfileDto, SnapMatrixConfig};
pub use cursor_pill::{format_pill_badge, CursorController};
pub use pipeline::{execute_capture_shot, ShotExecutionSummary};
pub use plan_preview::{simulate_batch_plan, PlannedShotRow};
pub use snap_types::{CursorSnapshot, OutputProfile};
pub use studio_host::{render_offline_studio_html, StudioHostManager, StudioState};
