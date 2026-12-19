//! Shared tray and CLI logic. No capture engine or Office application is loaded here.
pub mod config_store;
pub mod cursor_pill;
pub mod plan_preview;
pub mod studio_host;

#[cfg(test)]
mod tests;

pub use config_store::{default_industrial_config, ProfileDto, SnapMatrixConfig};
pub use cursor_pill::{format_pill_badge, CursorController};
pub use plan_preview::{simulate_batch_plan, PlannedShotRow};
pub use snap_types::{CursorSnapshot, OutputProfile};
pub use studio_host::{render_offline_studio_html, StudioHostManager, StudioState};
