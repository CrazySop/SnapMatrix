//! Session positions refer to the *next* capture. Only the sequence is user-based.
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use snap_types::{CursorSnapshot, OutputProfile};

use crate::config_store::save_json_atomic;
use crate::plan_preview::{excel_slot, word_slot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorController {
    pub next_seq: u32,
    pub word_index: u32,
    pub excel_index: u32,
}

impl Default for CursorController {
    fn default() -> Self {
        Self::new(1)
    }
}

impl CursorController {
    pub fn new(seq_start: u32) -> Self {
        Self {
            next_seq: seq_start,
            word_index: 0,
            excel_index: 0,
        }
    }

    pub fn record_capture(&mut self) {
        self.next_seq = self.next_seq.saturating_add(1);
        self.skip_word_slot();
        self.skip_excel_cell();
    }

    pub fn skip_word_slot(&mut self) {
        self.word_index = self.word_index.saturating_add(1);
    }

    pub fn force_next_word_page(&mut self, slots_per_page: u32) {
        self.word_index = next_boundary(self.word_index, slots_per_page);
    }

    pub fn skip_excel_cell(&mut self) {
        self.excel_index = self.excel_index.saturating_add(1);
    }

    pub fn force_next_excel_sheet(&mut self, max_per_sheet: u32) {
        self.excel_index = next_boundary(self.excel_index, max_per_sheet);
    }

    pub fn reset_all(&mut self, seq_start: u32) {
        *self = Self::new(seq_start);
    }

    /// A zero quota denotes a disabled sink. No fictitious page or sheet is displayed.
    pub fn snapshot_for_profile(&self, profile: &OutputProfile) -> CursorSnapshot {
        let (page, word_slot, slots) = profile.word_sink.as_ref().map_or((0, 0, 0), |rule| {
            let (page, slot) = word_slot(rule, self.word_index);
            (page, slot, rule.slots_per_page())
        });
        let (sheet, cell, excel_slot, quota) = profile.excel_sink.as_ref().map_or_else(
            || (String::new(), String::new(), 0, 0),
            |rule| {
                let (sheet, cell) = excel_slot(rule, self.excel_index);
                let quota = rule.max_images_per_sheet.max(1);
                (sheet, cell.to_a1(), self.excel_index % quota + 1, quota)
            },
        );
        CursorSnapshot {
            next_seq: self.next_seq,
            word_page_1based: page,
            word_slot_in_page_1based: word_slot,
            word_slots_per_page: slots,
            excel_sheet_name: sheet,
            excel_cell_a1: cell,
            excel_slot_in_sheet_1based: excel_slot,
            excel_max_per_sheet: quota,
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        save_json_atomic(path, self)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }
}

fn next_boundary(index: u32, quota: u32) -> u32 {
    let size = quota.max(1);
    index.saturating_add(size - index % size)
}

pub fn format_pill_badge(snapshot: &CursorSnapshot) -> String {
    let mut labels = Vec::with_capacity(2);
    if snapshot.word_slots_per_page > 0 {
        labels.push(format!(
            "DOCX P.{:02} [{}/{}]",
            snapshot.word_page_1based,
            snapshot.word_slot_in_page_1based,
            snapshot.word_slots_per_page
        ));
    }
    if snapshot.excel_max_per_sheet > 0 {
        labels.push(format!(
            "XLSX {} -> {} [{}/{}]",
            snapshot.excel_sheet_name,
            snapshot.excel_cell_a1,
            snapshot.excel_slot_in_sheet_1based,
            snapshot.excel_max_per_sheet
        ));
    }
    if labels.is_empty() {
        return format!("SEQ {:04}", snapshot.next_seq);
    }
    labels.join(" | ")
}
