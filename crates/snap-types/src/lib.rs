//! Frozen shared data contract for SnapMatrix across Agy, Codex, and Devin SWE-2.1 Max worktrees.

use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorScope {
    CursorMonitor,
    PrimaryMonitor,
    AllVirtualDesktop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    RegionInteractive,
    RepeatLastRegion,
    ActiveWindowShadowless,
    WindowOrControlPicker,
    FullScreen(MonitorScope),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    AutoIncrement,
    OverwriteTarget,
    TimestampSuffix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNamingRule {
    pub target_dir: PathBuf,
    pub project_prefix: String,
    pub pattern: String,
    pub seq_start: u32,
    pub seq_padding: u8,
    pub conflict: ConflictPolicy,
}

impl FileNamingRule {
    pub fn sanitize_token(raw: &str, max_chars: usize) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut prev_underscore = false;
        for ch in raw.chars() {
            let illegal = matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || ch.is_control()
                || ch.is_whitespace();
            if illegal {
                if !prev_underscore && !out.is_empty() {
                    out.push('_');
                    prev_underscore = true;
                }
            } else {
                out.push(ch);
                prev_underscore = false;
            }
        }
        let trimmed = out.trim_matches('_');
        if trimmed.is_empty() {
            return String::from("Capture");
        }
        trimmed.chars().take(max_chars.max(1)).collect()
    }

    pub fn format_seq(&self, seq: u32) -> String {
        let width = usize::from(self.seq_padding.max(1));
        format!("{seq:0width$}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageOrientation {
    PortraitA4,
    LandscapeA4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfficeRoutePolicy {
    AutoDualProbeRot,
    OfflineOoxmlOnly,
    LiveComOnly,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WordLayoutRule {
    pub docx_path: PathBuf,
    pub grid_rows_per_page: u8,
    pub grid_cols_per_page: u8,
    pub orientation: PageOrientation,
    pub page_margins_mm: (f32, f32, f32, f32),
    pub cell_padding_mm: f32,
    pub caption_template: Option<String>,
    pub route_policy: OfficeRoutePolicy,
}

impl WordLayoutRule {
    pub fn slots_per_page(&self) -> u32 {
        u32::from(self.grid_rows_per_page.max(1)) * u32::from(self.grid_cols_per_page.max(1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellCoord {
    pub row: u32,
    pub col: u32,
}

impl CellCoord {
    pub fn parse_a1(s: &str) -> Result<Self, SnapError> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(SnapError::InvalidCellReference(String::from(s)));
        }
        let mut col_val: u32 = 0;
        let mut has_letters = false;
        let mut idx = 0;
        let bytes = trimmed.as_bytes();
        while idx < bytes.len() && bytes[idx].is_ascii_alphabetic() {
            has_letters = true;
            let upper = bytes[idx].to_ascii_uppercase();
            col_val = col_val
                .checked_mul(26)
                .and_then(|v| v.checked_add(u32::from(upper - b'A') + 1))
                .ok_or_else(|| SnapError::InvalidCellReference(String::from(s)))?;
            idx += 1;
        }
        if !has_letters || idx == bytes.len() {
            return Err(SnapError::InvalidCellReference(String::from(s)));
        }
        let row_1based: u32 = trimmed[idx..]
            .parse()
            .map_err(|_| SnapError::InvalidCellReference(String::from(s)))?;
        if row_1based == 0 {
            return Err(SnapError::InvalidCellReference(String::from(s)));
        }
        Ok(Self {
            row: row_1based - 1,
            col: col_val - 1,
        })
    }

    pub fn to_a1(self) -> String {
        let mut n = self.col + 1;
        let mut letters = Vec::new();
        while n > 0 {
            let rem = ((n - 1) % 26) as u8;
            letters.push((b'A' + rem) as char);
            n = (n - 1) / 26;
        }
        letters.reverse();
        let col_str: String = letters.into_iter().collect();
        format!("{}{}", col_str, self.row + 1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExcelStepPolicy {
    Down { row_step: u32 },
    Right { col_step: u32 },
    Grid { grid_cols: u32, row_step: u32, col_step: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorMode {
    TwoCellMoveAndSize,
    OneCellMoveOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionCellRule {
    pub row_offset: i32,
    pub col_offset: i32,
    pub value_template: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcelLayoutRule {
    pub xlsx_path: PathBuf,
    pub sheet_name_template: String,
    pub max_images_per_sheet: u32,
    pub start_cell: CellCoord,
    pub step_policy: ExcelStepPolicy,
    pub cell_span: (u16, u16),
    pub inner_margin_px: u8,
    pub anchor_mode: AnchorMode,
    pub companion_writes: Vec<CompanionCellRule>,
    pub route_policy: OfficeRoutePolicy,
}

impl ExcelLayoutRule {
    pub fn resolve_slot(&self, zero_based_shot_index: u32) -> (u32, CellCoord) {
        let quota = self.max_images_per_sheet.max(1);
        let sheet_idx = zero_based_shot_index / quota;
        let local_idx = zero_based_shot_index % quota;
        let coord = match self.step_policy {
            ExcelStepPolicy::Down { row_step } => CellCoord {
                row: self.start_cell.row + local_idx * row_step.max(1),
                col: self.start_cell.col,
            },
            ExcelStepPolicy::Right { col_step } => CellCoord {
                row: self.start_cell.row,
                col: self.start_cell.col + local_idx * col_step.max(1),
            },
            ExcelStepPolicy::Grid { grid_cols, row_step, col_step } => {
                let cols = grid_cols.max(1);
                CellCoord {
                    row: self.start_cell.row + (local_idx / cols) * row_step.max(1),
                    col: self.start_cell.col + (local_idx % cols) * col_step.max(1),
                }
            }
        };
        (sheet_idx, coord)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFrameMeta {
    pub width_px: u32,
    pub height_px: u32,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub window_title: String,
    pub timestamp_hms: String,
    pub date_ymd: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorSnapshot {
    pub next_seq: u32,
    pub word_page_1based: u32,
    pub word_slot_in_page_1based: u32,
    pub word_slots_per_page: u32,
    pub excel_sheet_name: String,
    pub excel_cell_a1: String,
    pub excel_slot_in_sheet_1based: u32,
    pub excel_max_per_sheet: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutputProfile {
    pub profile_id: String,
    pub hotkey: String,
    pub mode: CaptureMode,
    pub copy_to_clipboard: bool,
    pub file_sink: Option<FileNamingRule>,
    pub word_sink: Option<WordLayoutRule>,
    pub excel_sink: Option<ExcelLayoutRule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapError {
    InvalidCellReference(String),
    CaptureFailed(String),
    ClipboardBusy,
    OfficeWriteFailed(String),
    IoError(String),
}

impl fmt::Display for SnapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCellReference(s) => write!(f, "invalid Excel cell reference: {s}"),
            Self::CaptureFailed(s) => write!(f, "screen capture failed: {s}"),
            Self::ClipboardBusy => write!(f, "system clipboard is locked by another process"),
            Self::OfficeWriteFailed(s) => write!(f, "Office sink write failed: {s}"),
            Self::IoError(s) => write!(f, "I/O error: {s}"),
        }
    }
}

impl std::error::Error for SnapError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_a1_roundtrip() {
        let b2 = CellCoord::parse_a1("B2").unwrap();
        assert_eq!(b2, CellCoord { row: 1, col: 1 });
        assert_eq!(b2.to_a1(), "B2");

        let aa15 = CellCoord::parse_a1("aa15").unwrap();
        assert_eq!(aa15, CellCoord { row: 14, col: 26 });
        assert_eq!(aa15.to_a1(), "AA15");
        assert!(CellCoord::parse_a1("B0").is_err());
    }

    #[test]
    fn excel_grid_rollover_and_stepping() {
        let rule = ExcelLayoutRule {
            xlsx_path: PathBuf::from("audit.xlsx"),
            sheet_name_template: String::from("测试截图_{sheet_seq:02d}"),
            max_images_per_sheet: 8,
            start_cell: CellCoord { row: 1, col: 1 },
            step_policy: ExcelStepPolicy::Grid { grid_cols: 2, row_step: 5, col_step: 4 },
            cell_span: (4, 3),
            inner_margin_px: 4,
            anchor_mode: AnchorMode::TwoCellMoveAndSize,
            companion_writes: Vec::new(),
            route_policy: OfficeRoutePolicy::AutoDualProbeRot,
        };
        assert_eq!(rule.resolve_slot(0), (0, CellCoord { row: 1, col: 1 }));
        assert_eq!(rule.resolve_slot(1), (0, CellCoord { row: 1, col: 5 }));
        assert_eq!(rule.resolve_slot(2), (0, CellCoord { row: 6, col: 1 }));
        assert_eq!(rule.resolve_slot(8), (1, CellCoord { row: 1, col: 1 }));
    }

    #[test]
    fn sanitize_and_zero_pad_sorting() {
        let clean = FileNamingRule::sanitize_token("订单/结算:异常*弹窗?.exe", 14);
        assert_eq!(clean, "订单_结算_异常_弹窗_.e");
        let rule = FileNamingRule {
            target_dir: PathBuf::from("D:/Captures"),
            project_prefix: String::from("ERP"),
            pattern: String::from("{proj}_{seq}.png"),
            seq_start: 1,
            seq_padding: 4,
            conflict: ConflictPolicy::AutoIncrement,
        };
        assert!(rule.format_seq(2) < rule.format_seq(10));
    }
}
