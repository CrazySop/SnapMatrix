use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{json, Value};
use snap_types::{CapturedFrameMeta, SnapError};

use super::{error, live_data, script, worker};
use crate::excel_ooxml::{checked_slot, sheet_name};
use crate::package;
use crate::placement::Version;
use crate::{
    ExcelInsertReport, InsertLocation, InsertReceipt, OfficeRoute, OfficeTarget, PlacementPlan,
    WordInsertReport,
};

// Reconcile with the target's actual shapes on each request, including after a
// PowerShell restart. Never save/close a user document to resolve an ambiguity.
#[derive(Default)]
struct Session {
    layout: Value,
    confirmed: BTreeSet<String>,
    pending: Option<String>,
}

static SESSIONS: Mutex<BTreeMap<String, Session>> = Mutex::new(BTreeMap::new());

fn identity(path: &Path) -> Result<String, SnapError> {
    let path = path
        .canonicalize()
        .or_else(|_| std::path::absolute(path))
        .map_err(error)?;
    Ok(path
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_lowercase())
}

pub(crate) fn check_live_state(path: &Path) -> Result<(), SnapError> {
    let sessions = SESSIONS.lock().map_err(error)?;
    if !sessions.is_empty() && sessions.contains_key(&identity(path)?) {
        return Err(error(
            "Unsaved or unreconciled live operations; check the document or copy as new",
        ));
    }
    Ok(())
}

fn number(value: &Value) -> Result<u32, SnapError> {
    value
        .as_u64()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| error("Invalid COM receipt number"))
}

pub(crate) fn receipt(
    target: OfficeTarget<'_>,
    data: &Value,
    reply: Value,
) -> Result<InsertReceipt, SnapError> {
    for key in ["op_id", "logical_slot", "row", "col", "table"] {
        if reply[key] != data[key] {
            return Err(error(
                "COM receipt does not match requested operation or position",
            ));
        }
    }
    let index = number(&reply["logical_slot"])?;
    let total_images = number(&reply["count"])?;
    let next_logical_slot = number(&reply["next"])?;
    if total_images == 0 || next_logical_slot <= index || total_images > next_logical_slot {
        return Err(error("Inconsistent COM count or cursor"));
    }
    let location = match target {
        OfficeTarget::Word(rule) => InsertLocation::Word(WordInsertReport {
            total_images,
            page_1based: index / rule.slots_per_page() + 1,
            slot_in_page_1based: index % rule.slots_per_page() + 1,
            cx_emu: reply["cx"]
                .as_u64()
                .ok_or_else(|| error("Missing live Word width"))?,
            cy_emu: reply["cy"]
                .as_u64()
                .ok_or_else(|| error("Missing live Word height"))?,
        }),
        OfficeTarget::Excel(rule) => {
            let (sheet, coord) = checked_slot(rule, index)?;
            let actual = reply["sheet"]
                .as_str()
                .ok_or_else(|| error("Missing worksheet name"))?;
            if actual.to_lowercase() != sheet_name(rule, sheet + 1).to_lowercase() {
                return Err(error("COM receipt worksheet does not match target"));
            }
            InsertLocation::Excel(ExcelInsertReport {
                total_images,
                sheet_1based: sheet + 1,
                sheet_name: actual.to_owned(),
                slot_in_sheet_1based: index % rule.max_images_per_sheet + 1,
                coord,
            })
        }
    };
    Ok(InsertReceipt {
        op_id: reply["op_id"]
            .as_str()
            .ok_or_else(|| error("Missing operation ID"))?
            .into(),
        seq: number(&data["seq"])?,
        logical_slot: index,
        location,
        written_image_count: total_images,
        next_logical_slot,
        route: OfficeRoute::LiveCom,
        saved_on_disk: false,
        replayed: reply["replayed"]
            .as_bool()
            .ok_or_else(|| error("Invalid COM replay status"))?,
        backup_path: None,
    })
}

pub(super) fn run_live(
    target: OfficeTarget<'_>,
    png: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
    index: u32,
    plan: Option<&PlacementPlan<'_>>,
) -> Result<InsertReceipt, SnapError> {
    let path = target.path();
    let key = identity(path)?;
    let mut sessions = SESSIONS.lock().map_err(error)?;
    let mut image = tempfile::Builder::new()
        .suffix(".png")
        .tempfile()
        .map_err(error)?;
    image.write_all(png).map_err(error)?;
    let image = image.into_temp_path();
    let (mut data, commands) = live_data(target, &image, meta, seq, index, plan.is_some())?;
    data["path"] = json!(key);
    let version = Version::read(path)?;
    let mut reconcile_only = false;
    if let Some(plan) = plan {
        data["op_id"] = json!(plan.op_id);
        reconcile_only = plan.expected_version != version;
    }
    let tag = format!(
        "SnapMatrix:op={}:slot={index}",
        data["op_id"].as_str().unwrap()
    );
    let layout = target.signature();
    let mut expected = package::live_tags(target)?;
    if let Some(session) = sessions.get(&key) {
        if session.layout != layout {
            return Err(error("Live layout-version mismatch; copy as new"));
        }
        if let Some(pending) = &session.pending {
            if *pending != tag {
                return Err(error("Reconcile the previous Office operation first"));
            }
            reconcile_only = true;
        }
        expected.extend(session.confirmed.iter().cloned());
    }
    data["reconcileOnly"] = reconcile_only.into();
    data["expected"] = json!(expected);
    let mut uncertain = false;
    let result = worker::request(&script(data.clone(), commands), &mut uncertain)
        .and_then(|reply| receipt(target, &data, reply));
    if result.is_ok() || uncertain {
        let state = sessions.entry(key).or_default();
        state.layout = layout;
        if result.is_ok() {
            state.pending = None;
            state.confirmed.insert(tag);
        } else {
            state.pending = Some(tag);
        }
    }
    result
}
