//! Static overlap witnesses for the half-open, zero-based Excel cell ranges.
use snap_types::{ExcelLayoutRule, ExcelStepPolicy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlapWarning {
    pub first_slot: u32,
    pub second_slot: u32,
    pub overlapping_rows: u32,
    pub overlapping_cols: u32,
}

/// Represent Down and Right as single-column and single-row grids, respectively.
/// Normalization matches ExcelLayoutRule::resolve_slot, including zero steps.
pub(crate) fn grid_steps(rule: &ExcelLayoutRule) -> (u32, u32, u32) {
    match rule.step_policy {
        ExcelStepPolicy::Down { row_step } => (1, row_step.max(1), 1),
        ExcelStepPolicy::Right { col_step } => {
            (rule.max_images_per_sheet.max(1), 1, col_step.max(1))
        }
        ExcelStepPolicy::Grid {
            grid_cols,
            row_step,
            col_step,
        } => (grid_cols.max(1), row_step.max(1), col_step.max(1)),
    }
}

/// Returns one concrete pair per colliding axis in O(1) time.
///
/// Any two distinct slots differ by at least one grid step on some axis.
/// The nearest horizontal and vertical neighbors of slot zero realize those
/// minima whenever that axis is used, even with a partially filled last row.
/// An empty result thus proves disjointness for the entire sheet.
pub fn lint_excel_rule_overlap(rule: &ExcelLayoutRule) -> Vec<OverlapWarning> {
    let mut warnings = Vec::new();
    let count = rule.max_images_per_sheet.max(1);
    let (cols, down, right) = grid_steps(rule);
    let (height, width) = (u32::from(rule.cell_span.0), u32::from(rule.cell_span.1));
    if height == 0 || width == 0 {
        return warnings;
    }
    if count.min(cols) > 1 && right < width {
        warnings.push(OverlapWarning {
            first_slot: 0,
            second_slot: 1,
            overlapping_rows: height,
            overlapping_cols: width - right,
        });
    }
    if count > cols && down < height {
        warnings.push(OverlapWarning {
            first_slot: 0,
            second_slot: cols,
            overlapping_rows: height - down,
            overlapping_cols: width,
        });
    }
    warnings
}
