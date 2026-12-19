//! Local screenshot sinks. Offline appends preserve the original Office template.
//! Live inserts target only the specified open document and leave saving to its owner.
pub mod dual_router;
pub mod excel_ooxml;
pub mod naming_sink;
mod ooxml;
mod package;
mod placement;
pub mod word_ooxml;

pub use dual_router::{
    build_excel_com_script, build_word_com_script, dispatch_office_capture, is_file_locked,
    select_route, OfficeInsertReport, OfficeRoute, OfficeTarget,
};
pub use excel_ooxml::{
    append_image_to_xlsx, compute_excel_aspect_fill_rect, sheet_name, ExcelInsertReport,
};
pub use naming_sink::{
    cursor_snapshot, discover_cursor, discover_next_sequence, expand_filename, write_capture,
    FileWriteReport,
};
pub use placement::{
    dispatch_planned_capture, InsertLocation, InsertReceipt, PlacementPlan, SlotAdvanceOp,
};
pub use snap_types::{ExcelLayoutRule, FileNamingRule, WordLayoutRule};
pub use word_ooxml::{append_image_to_docx, WordInsertReport};

#[cfg(test)]
mod tests;
