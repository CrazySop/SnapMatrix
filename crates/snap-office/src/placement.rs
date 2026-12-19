//! Explicit slots are zero based. Advancing a plan never writes a document.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{json, Value};
use snap_types::{CapturedFrameMeta, ExcelStepPolicy, OfficeRoutePolicy, SnapError};

use crate::excel_ooxml::checked_slot;
use crate::package::{self, error, Format, Shot};
use crate::word_ooxml::Grid;
use crate::{dual_router, ExcelInsertReport, OfficeRoute, OfficeTarget, WordInsertReport};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotAdvanceOp {
    NextSlot,
    SkipOneSlot,
    ForceNextPageOrSheet,
}

impl SlotAdvanceOp {
    pub fn apply(self, logical_slot: u32, quota: u32) -> Result<u32, SnapError> {
        if quota == 0 {
            return Err(error("Page/sheet capacity must be positive"));
        }
        let delta = match self {
            Self::NextSlot | Self::SkipOneSlot => 1,
            Self::ForceNextPageOrSheet => quota - logical_slot % quota,
        };
        logical_slot
            .checked_add(delta)
            .ok_or_else(|| error("Logical slot exhausted"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertLocation {
    Word(WordInsertReport),
    Excel(ExcelInsertReport),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertReceipt {
    pub op_id: String,
    pub seq: u32,
    pub logical_slot: u32,
    pub location: InsertLocation,
    pub written_image_count: u32,
    pub next_logical_slot: u32,
    pub route: OfficeRoute,
    pub saved_on_disk: bool,
    pub replayed: bool,
    pub backup_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Version {
    len: u64,
    created: Option<SystemTime>,
    modified: SystemTime,
}

impl Version {
    pub fn read(path: &Path) -> Result<Option<Self>, SnapError> {
        match fs::metadata(path) {
            Ok(m) if m.is_file() => Ok(Some(Self {
                len: m.len(),
                created: m.created().ok(),
                modified: m.modified().map_err(error)?,
            })),
            Ok(_) => Err(error("Expected a regular Office file")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(error(e)),
        }
    }
}

impl OfficeTarget<'_> {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Word(r) => &r.docx_path,
            Self::Excel(r) => &r.xlsx_path,
        }
    }

    pub(crate) fn format(self) -> Format {
        match self {
            Self::Word(_) => Format::Word,
            Self::Excel(_) => Format::Excel,
        }
    }

    pub(crate) fn policy(self) -> OfficeRoutePolicy {
        match self {
            Self::Word(r) => r.route_policy,
            Self::Excel(r) => r.route_policy,
        }
    }

    fn quota(self) -> u32 {
        match self {
            Self::Word(r) => r.slots_per_page(),
            Self::Excel(r) => r.max_images_per_sheet,
        }
    }

    // Exclude route and path: moving a file or opening it in Office is not a reflow.
    pub(crate) fn signature(self) -> Value {
        match self {
            Self::Word(r) => json!({
                "grid":[r.grid_rows_per_page,r.grid_cols_per_page],
                "landscape":matches!(r.orientation,snap_types::PageOrientation::LandscapeA4),
                "margins":r.page_margins_mm,"padding":r.cell_padding_mm,"caption":r.caption_template
            }),
            Self::Excel(r) => {
                let step = match r.step_policy {
                    ExcelStepPolicy::Down { row_step } => json!(["down", row_step]),
                    ExcelStepPolicy::Right { col_step } => json!(["right", col_step]),
                    ExcelStepPolicy::Grid {
                        grid_cols,
                        row_step,
                        col_step,
                    } => json!(["grid", grid_cols, row_step, col_step]),
                };
                json!({
                    "sheets":r.sheet_name_template,"capacity":r.max_images_per_sheet,
                    "start":[r.start_cell.row,r.start_cell.col],"step":step,"span":r.cell_span,
                    "margin":r.inner_margin_px,"move_only":matches!(r.anchor_mode,snap_types::AnchorMode::OneCellMoveOnly),
                    "companions":r.companion_writes.iter().map(|c| (c.row_offset,c.col_offset,&c.value_template)).collect::<Vec<_>>()
                })
            }
        }
    }
}

/// A retry must reuse the same plan (or supply the same operation ID and slot).
/// The file version is captured at planning time and checked again at commit.
#[derive(Debug, Clone)]
pub struct PlacementPlan<'a> {
    pub(crate) target: OfficeTarget<'a>,
    pub(crate) seq: u32,
    pub(crate) logical_slot: u32,
    pub(crate) op_id: String,
    pub(crate) expected_version: Option<Version>,
}

impl<'a> PlacementPlan<'a> {
    pub fn new(target: OfficeTarget<'a>, seq: u32, logical_slot: u32) -> Result<Self, SnapError> {
        if logical_slot == u32::MAX {
            return Err(error("Logical slot exhausted"));
        }
        match target {
            OfficeTarget::Word(r) => {
                Grid::new(r)?;
            }
            OfficeTarget::Excel(r) => {
                checked_slot(r, logical_slot)?;
            }
        }
        Ok(Self {
            target,
            seq,
            logical_slot,
            op_id: operation_id(seq, logical_slot),
            expected_version: Version::read(target.path())?,
        })
    }

    /// Restore the next free slot from a closed document, including skipped slots.
    pub fn resume(target: OfficeTarget<'a>, seq: u32) -> Result<Self, SnapError> {
        let version = Version::read(target.path())?;
        let mut plan = Self::new(target, seq, package::next_slot(target)?)?;
        plan.expected_version = version;
        Ok(plan)
    }

    /// Move the pending cursor, without consuming a sequence or emitting empty pages.
    pub fn advance(&self, op: SlotAdvanceOp) -> Result<Self, SnapError> {
        let mut plan = Self::new(
            self.target,
            self.seq,
            op.apply(self.logical_slot, self.target.quota())?,
        )?;
        plan.expected_version.clone_from(&self.expected_version);
        Ok(plan)
    }

    /// IDs are scoped to a document. Assign a caller-provided ID after advancing.
    pub fn with_op_id(mut self, id: impl Into<String>) -> Result<Self, SnapError> {
        let id = id.into();
        if !valid_id(&id) {
            return Err(error("Invalid Office operation ID"));
        }
        self.op_id = id;
        Ok(self)
    }

    pub fn logical_slot(&self) -> u32 {
        self.logical_slot
    }
    pub fn op_id(&self) -> &str {
        &self.op_id
    }
    pub fn seq(&self) -> u32 {
        self.seq
    }

    /// Dry-run the same template checks and renderer as a closed-file insert.
    /// Live targets additionally require a fresh check inside the COM transaction.
    pub fn precheck(&self, meta: &CapturedFrameMeta) -> Result<InsertLocation, SnapError> {
        let result = package::append(self.target, Some(self), None, Shot::new(meta, self.seq))?;
        Ok(result.location)
    }

    pub fn insert(&self, png: &[u8], meta: &CapturedFrameMeta) -> Result<InsertReceipt, SnapError> {
        dispatch_planned_capture(self, png, meta)
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(crate) fn operation_id(seq: u32, slot: u32) -> String {
    format!("sm-{seq}-{slot}")
}

pub fn dispatch_planned_capture(
    plan: &PlacementPlan<'_>,
    png: &[u8],
    meta: &CapturedFrameMeta,
) -> Result<InsertReceipt, SnapError> {
    dual_router::dispatch(
        plan.target,
        png,
        meta,
        plan.seq,
        plan.logical_slot,
        Some(plan),
    )
}
