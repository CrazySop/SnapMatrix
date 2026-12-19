//! Independent, in-memory contract checks for SnapMatrix Office exports.

pub mod layout_lint;
pub mod ooxml_auditor;

pub use layout_lint::{lint_excel_rule_overlap, OverlapWarning};
pub use ooxml_auditor::{
    audit_docx_bytes, audit_xlsx_bytes, AuditFailure, DocxAuditSummary, XlsxAuditSummary,
};
