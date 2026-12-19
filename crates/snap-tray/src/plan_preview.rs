//! Deterministic, side-effect-free planning. Positions are one-based for display.
use serde::Serialize;
use snap_types::{CellCoord, ExcelLayoutRule, FileNamingRule, OutputProfile, WordLayoutRule};

use crate::cursor_pill::CursorController;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedShotRow {
    pub seq: u32,
    pub filename: Option<String>,
    pub word: Option<WordPosition>,
    pub excel: Option<ExcelPosition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WordPosition {
    pub page: u32,
    pub row: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExcelPosition {
    pub sheet_name: String,
    pub cell_a1: String,
    /// Inclusive last occupied cell. The span is (row count, column count).
    pub span_end_a1: String,
}

pub(crate) fn word_slot(rule: &WordLayoutRule, index: u32) -> (u32, u32) {
    let slots = rule.slots_per_page();
    ((index / slots).saturating_add(1), index % slots + 1)
}

pub(crate) fn excel_slot(rule: &ExcelLayoutRule, index: u32) -> (String, CellCoord) {
    let (sheet, cell) = rule.resolve_slot(index);
    let name = expand(
        &rule.sheet_name_template,
        "sheet_seq",
        sheet.saturating_add(1),
        1,
    );
    (name, cell)
}

// Render {seq} and decimal widths such as {seq:04d}. Keep capture-time tokens
// intact because a dry run has no frame metadata or filesystem conflicts.
fn expand(pattern: &str, key: &str, value: u32, default_width: u8) -> String {
    let mut text = String::new();
    let mut rest = pattern;
    while let Some((prefix, token)) = rest.split_once('{') {
        let Some((field, tail)) = token.split_once('}') else {
            break;
        };
        text.push_str(prefix);
        let width = if field == key {
            Some(default_width)
        } else {
            field
                .strip_prefix(key)
                .and_then(|s| s.strip_prefix(':'))
                .and_then(|s| s.strip_suffix('d'))
                .and_then(|s| s.parse::<u8>().ok())
        };
        match width {
            Some(w) => text.push_str(&format!("{value:0width$}", width = usize::from(w))),
            None => text.push_str(&format!("{{{field}}}")),
        }
        rest = tail;
    }
    text.push_str(rest);
    text
}

fn filename(rule: &FileNamingRule, seq: u32) -> String {
    let prefix = FileNamingRule::sanitize_token(&rule.project_prefix, usize::MAX);
    expand(&rule.pattern, "seq", seq, rule.seq_padding).replace("{proj}", &prefix)
}

pub fn simulate_batch_plan(
    profile: &OutputProfile,
    start_cursor: &CursorController,
    count: u32,
) -> Vec<PlannedShotRow> {
    planned_shots(profile, start_cursor, count).collect()
}

/// Stream large CLI plans without retaining every filename and coordinate.
pub fn planned_shots<'a>(
    profile: &'a OutputProfile,
    start_cursor: &CursorController,
    count: u32,
) -> impl Iterator<Item = PlannedShotRow> + 'a {
    let mut cursor = *start_cursor;
    (0..count).map(move |_| {
        let shot = PlannedShotRow {
            seq: cursor.next_seq,
            filename: profile
                .file_sink
                .as_ref()
                .map(|rule| filename(rule, cursor.next_seq)),
            word: profile.word_sink.as_ref().map(|rule| {
                let (page, slot) = word_slot(rule, cursor.word_index);
                let cols = u32::from(rule.grid_cols_per_page.max(1));
                WordPosition {
                    page,
                    row: (slot - 1) / cols + 1,
                    col: (slot - 1) % cols + 1,
                }
            }),
            excel: profile.excel_sink.as_ref().map(|rule| {
                let (sheet_name, cell) = excel_slot(rule, cursor.excel_index);
                let (rows, cols) = rule.cell_span;
                let end = CellCoord {
                    row: cell.row + u32::from(rows.saturating_sub(1)),
                    col: cell.col + u32::from(cols.saturating_sub(1)),
                };
                ExcelPosition {
                    sheet_name,
                    cell_a1: cell.to_a1(),
                    span_end_a1: end.to_a1(),
                }
            }),
        };
        cursor.record_capture();
        shot
    })
}
