//! Probe without opening the document for truncation. Live COM attaches only to
//! the requested file. It never saves, closes, or quits a user's Office session.
use std::fs::OpenOptions;
use std::path::Path;

use serde_json::{json, Value};
use snap_types::{
    AnchorMode, CapturedFrameMeta, ExcelLayoutRule, OfficeRoutePolicy, SnapError, WordLayoutRule,
};

use crate::excel_ooxml::{checked_slot, companions, sheet_name};
use crate::package::{self, error, Shot};
use crate::placement::operation_id;
use crate::word_ooxml::Grid;
use crate::{ExcelInsertReport, InsertLocation, InsertReceipt, PlacementPlan, WordInsertReport};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficeRoute {
    OfflineOoxml,
    LiveCom,
}

#[derive(Clone, Copy, Debug)]
pub enum OfficeTarget<'a> {
    Word(&'a WordLayoutRule),
    Excel(&'a ExcelLayoutRule),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfficeInsertReport {
    Word(WordInsertReport),
    Excel(ExcelInsertReport),
    /// Inserted into the live document. Changes are still unsaved.
    LiveCom,
}

pub fn is_file_locked(path: &Path) -> bool {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    match options.open(path) {
        #[cfg(windows)]
        Err(e) => matches!(e.raw_os_error(), Some(32 | 33)),
        #[cfg(not(windows))]
        Ok(file) => file.try_lock().is_err(),
        _ => false,
    }
}

pub fn select_route(policy: OfficeRoutePolicy, locked: bool) -> OfficeRoute {
    match policy {
        OfficeRoutePolicy::LiveComOnly => OfficeRoute::LiveCom,
        OfficeRoutePolicy::AutoDualProbeRot if locked => OfficeRoute::LiveCom,
        _ => OfficeRoute::OfflineOoxml,
    }
}

// Compact JSON has no literal line breaks. No title, path, or cell value can
// terminate this single-quoted here-string or be evaluated as PowerShell.
fn script(data: Value, commands: &str) -> String {
    let attach = include_str!("com/attach.ps1");
    format!("$ErrorActionPreference = 'Stop'\n$d = ConvertFrom-Json -InputObject @'\n{data}\n'@\n{attach}\n{commands}")
}

const WORD: &str = include_str!("com/word.ps1");
const EXCEL: &str = include_str!("com/excel.ps1");

fn live_data(
    target: OfficeTarget<'_>,
    png_path: &Path,
    meta: &CapturedFrameMeta,
    seq: u32,
    index: u32,
    strict: bool,
) -> Result<(Value, &'static str), SnapError> {
    if meta.width_px == 0 || meta.height_px == 0 || index == u32::MAX {
        return Err(error("Invalid image dimensions or logical slot"));
    }
    let shot = Shot::new(meta, seq);
    let (mut data, commands) = match target {
        OfficeTarget::Word(rule) => {
            let grid = Grid::new(rule)?;
            let (cx, cy) = grid.extent(&shot)?;
            let slot = index % rule.slots_per_page();
            let page = index / rule.slots_per_page() + 1;
            (
                json!({
                    "table":format!("SnapMatrix {page}"),"slot":slot,"capacity":rule.slots_per_page(),"createPage":true,
                    "width":grid.page[0],"height":grid.page[1],"landscape":grid.page[0]>grid.page[1],
                    "margins":grid.margins, "pad":grid.pad, "rows":grid.rows, "cols":grid.cols,
                    "tableWidth":grid.table_width,"rowHeight":grid.row_height,
                    "row":slot/grid.cols+1,"col":slot%grid.cols+1,"cx":cx,"cy":cy,
                    "captionHeight":if rule.caption_template.is_some() { 6.0*72.0/25.4 } else { 0. },
                    "caption":rule.caption_template.as_ref().map(|t|shot.expand(t))
                }),
                WORD,
            )
        }
        OfficeTarget::Excel(rule) => {
            let (sheet, coord) = checked_slot(rule, index)?;
            let mut cells = std::collections::BTreeMap::new();
            for (cell, value) in companions(rule, coord, &shot, strict)? {
                let address = cell.to_a1();
                if cell.row >= coord.row
                    && cell.row < coord.row + u32::from(rule.cell_span.0)
                    && cell.col >= coord.col
                    && cell.col < coord.col + u32::from(rule.cell_span.1)
                {
                    return Err(error(format!("{address}: companion overlaps image")));
                }
                if cells
                    .insert(address.clone(), json!({"address":address,"value":value}))
                    .is_some()
                    && strict
                {
                    return Err(error(format!("{address}: duplicate companion")));
                }
            }
            (
                json!({
                    "sheet":sheet_name(rule,sheet+1), "address":coord.to_a1(),
                    "imgW":meta.width_px,"imgH":meta.height_px,
                    "row":coord.row+1,"col":coord.col+1,"rows":rule.cell_span.0,"cols":rule.cell_span.1,
                    "margin":rule.inner_margin_px,"moveOnly":rule.anchor_mode==AnchorMode::OneCellMoveOnly,
                    "cells":cells.into_values().collect::<Vec<_>>()
                }),
                EXCEL,
            )
        }
    };
    data["path"] = json!(target.path());
    data["png"] = json!(png_path);
    data["seq"] = seq.into();
    data["title"] = shot.title.into();
    data["logical_slot"] = index.into();
    data["op_id"] = operation_id(seq, index).into();
    data["strict"] = strict.into();
    Ok((data, commands))
}

/// The live index is zero based and independent of the file naming sequence.
pub fn build_word_com_script(
    rule: &WordLayoutRule,
    png_path: &Path,
    meta: &CapturedFrameMeta,
    seq: u32,
    index: u32,
) -> String {
    match live_data(OfficeTarget::Word(rule), png_path, meta, seq, index, false) {
        Ok((data, commands)) => script(data, commands),
        Err(_) => "throw 'Invalid Word layout or image dimensions'".into(),
    }
}

pub fn build_excel_com_script(
    rule: &ExcelLayoutRule,
    png_path: &Path,
    meta: &CapturedFrameMeta,
    seq: u32,
    index: u32,
) -> String {
    match live_data(OfficeTarget::Excel(rule), png_path, meta, seq, index, false) {
        Ok((data, commands)) => script(data, commands),
        Err(_) => "throw 'Invalid Excel layout or image dimensions'".into(),
    }
}

#[cfg(windows)]
#[path = "com/worker.rs"]
pub(crate) mod worker;

#[cfg(windows)]
#[path = "com/live.rs"]
pub(crate) mod live;
#[cfg(windows)]
pub(crate) use live::check_live_state;
#[cfg(windows)]
use live::run_live;

#[cfg(not(windows))]
fn run_live(
    _: OfficeTarget<'_>,
    _: &[u8],
    _: &CapturedFrameMeta,
    _: u32,
    _: u32,
    _: Option<&PlacementPlan<'_>>,
) -> Result<InsertReceipt, SnapError> {
    Err(error("Live Office COM requires Windows"))
}

/// Dispatch a single sink. Offline position comes from the package, while
/// live_index is the number of previous inserts in the open target.
pub fn dispatch_office_capture(
    target: OfficeTarget<'_>,
    png_bytes: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
    live_index: u32,
) -> Result<OfficeInsertReport, SnapError> {
    let receipt = dispatch(target, png_bytes, meta, seq, live_index, None)?;
    if !receipt.saved_on_disk {
        return Ok(OfficeInsertReport::LiveCom);
    }
    Ok(match receipt.location {
        InsertLocation::Word(r) => OfficeInsertReport::Word(r),
        InsertLocation::Excel(r) => OfficeInsertReport::Excel(r),
    })
}

pub(crate) fn dispatch(
    target: OfficeTarget<'_>,
    png: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
    index: u32,
    plan: Option<&PlacementPlan<'_>>,
) -> Result<InsertReceipt, SnapError> {
    let path = target.path();
    // A concurrent local rebuild also holds an exclusive handle. Wait for
    // that transaction before interpreting a sharing violation as a live host.
    let locked = {
        let _guard = package::APPEND_LOCK.lock().map_err(error)?;
        is_file_locked(path)
    };
    if select_route(target.policy(), locked) == OfficeRoute::LiveCom {
        if path.to_str().is_none()
            || meta.width_px == 0
            || meta.height_px == 0
            || !png.starts_with(b"\x89PNG\r\n\x1a\n")
        {
            return Err(error("Invalid target path or PNG frame"));
        }
        return run_live(target, png, meta, seq, index, plan);
    }
    if locked {
        return Err(error("Offline Office target is locked"));
    }
    let mut shot = Shot::new(meta, seq);
    if plan.is_none() {
        shot.op_id = operation_id(seq, index);
    }
    package::append(target, plan, Some(png), shot)
}
