//! Validate only the occupied slots; a large quota never allocates a whole sheet.
use roxmltree::Node;
use snap_types::{CellCoord, SnapError};
use std::collections::BTreeMap;

use super::{child, error, COLS, ROWS, S, XDR};

#[derive(Clone, Copy)]
struct Rect {
    left: u64,
    top: u64,
    right: u64,
    bottom: u64,
}

impl Rect {
    fn overlaps(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }
}

// Non-overlapping half-open runs in worksheet coordinates. Only custom rows
// and column ranges are stored; all distances are in EMUs.
struct Axis {
    default: u64,
    runs: BTreeMap<u32, (u32, u64)>,
}

impl Axis {
    fn new(default: u64) -> Self {
        Self {
            default,
            runs: BTreeMap::new(),
        }
    }

    fn add(&mut self, start: u32, end: u32, size: u64) -> Result<(), SnapError> {
        if start >= end
            || self
                .runs
                .range(..end)
                .next_back()
                .is_some_and(|(_, (last, _))| *last > start)
        {
            return Err(error("Ambiguous custom worksheet dimensions"));
        }
        self.runs.insert(start, (end, size));
        Ok(())
    }

    fn offset(&self, index: u32) -> u64 {
        let mut result = u64::from(index) * self.default;
        for (&start, &(end, size)) in self.runs.range(..index) {
            let len = u64::from(end.min(index) - start);
            result = result - len * self.default + len * size;
        }
        result
    }
}

fn dimension(text: &str, column: bool) -> Result<u64, SnapError> {
    let value = text.parse::<f64>().map_err(error)?;
    if !value.is_finite() || value < 0. || value > if column { 255. } else { 409.5 } {
        return Err(error("Invalid Excel row height or column width"));
    }
    // SpreadsheetML stores column widths including padding. Use the standard
    // 7px maximum digit width at 96 DPI. Row heights are expressed in points.
    Ok(if column {
        ((value * 256. + 18.) * 7. / 256.).floor() as u64 * 9525
    } else {
        (value * 12700.).round() as u64
    })
}

fn flag(node: Node<'_, '_>, name: &str) -> bool {
    matches!(node.attribute(name), Some("1" | "true" | "on"))
}

fn integer(node: Node<'_, '_>, name: &str) -> Result<u32, SnapError> {
    node.attribute(name)
        .unwrap_or_default()
        .parse()
        .map_err(error)
}

fn conflict(cell: CellCoord, what: &str) -> SnapError {
    error(format!(
        "{}: {what}; choose another position or copy as new",
        cell.to_a1()
    ))
}

pub(super) struct SheetCheck {
    cols: Axis,
    rows: Axis,
    occupied: BTreeMap<(u32, u32), &'static str>,
    drawings: Vec<Rect>,
    images: Vec<(Rect, CellCoord)>,
    companions: BTreeMap<(u32, u32), Rect>,
    strict: bool,
}

impl SheetCheck {
    pub fn new(root: Node<'_, '_>, drawing: Node<'_, '_>, strict: bool) -> Result<Self, SnapError> {
        if root
            .children()
            .any(|n| n.has_tag_name((S, "sheetProtection")))
        {
            return Err(error("Protected Excel worksheet"));
        }
        let format = root
            .children()
            .find(|n| n.has_tag_name((S, "sheetFormatPr")));
        let width = format
            .and_then(|n| n.attribute("defaultColWidth"))
            .map(|w| dimension(w, true))
            .transpose()?
            .unwrap_or(609_600);
        let height = format
            .and_then(|n| n.attribute("defaultRowHeight"))
            .map(|h| dimension(h, false))
            .transpose()?
            .unwrap_or(190_500);
        let mut cols = Axis::new(width);
        let mut rows = Axis::new(if format.is_some_and(|n| flag(n, "zeroHeight")) {
            0
        } else {
            height
        });
        for col in root
            .children()
            .filter(|n| n.has_tag_name((S, "cols")))
            .flat_map(|n| n.children())
            .filter(|n| n.has_tag_name((S, "col")))
        {
            let start = integer(col, "min")?
                .checked_sub(1)
                .ok_or_else(|| error("Invalid column 0"))?;
            let end = integer(col, "max")?;
            if end > COLS {
                return Err(error("Template column outside worksheet"));
            }
            let size = if flag(col, "hidden") {
                0
            } else if let Some(w) = col.attribute("width") {
                dimension(w, true)?
            } else if flag(col, "customWidth") {
                return Err(error("Unknown custom column width"));
            } else {
                width
            };
            cols.add(start, end, size)?;
        }
        let mut occupied = BTreeMap::new();
        let mut next_row = 0;
        for row in child(root, "sheetData")?
            .children()
            .filter(|n| n.has_tag_name((S, "row")))
        {
            let r = match row.attribute("r") {
                Some(_) => integer(row, "r")?
                    .checked_sub(1)
                    .ok_or_else(|| error("Invalid row 0"))?,
                None => next_row,
            };
            if r < next_row || r >= ROWS {
                return Err(error("Invalid template row"));
            }
            next_row = r + 1;
            let size = if flag(row, "hidden") {
                0
            } else if let Some(h) = row.attribute("ht") {
                dimension(h, false)?
            } else if flag(row, "customHeight") {
                return Err(error("Unknown custom row height"));
            } else {
                height
            };
            if size != rows.default {
                rows.add(r, r + 1, size)?;
            }
            let mut col = 0;
            for c in row.children().filter(|n| n.has_tag_name((S, "c"))) {
                let coord = match c.attribute("r") {
                    Some(address) => CellCoord::parse_a1(address).map_err(error)?,
                    None => CellCoord { row: r, col },
                };
                if coord.row != r || coord.col >= COLS || coord.col < col {
                    return Err(error("Invalid template cell reference"));
                }
                col = coord.col + 1;
                let reason = if c.children().any(|n| n.has_tag_name((S, "f"))) {
                    "template cell contains a formula"
                } else if c
                    .children()
                    .any(|n| n.has_tag_name((S, "v")) || n.has_tag_name((S, "is")))
                {
                    "template cell contains a user value"
                } else {
                    continue;
                };
                occupied.insert((r, coord.col), reason);
            }
        }
        let mut check = Self {
            cols,
            rows,
            occupied,
            drawings: Vec::new(),
            images: Vec::new(),
            companions: BTreeMap::new(),
            strict,
        };
        for anchor in drawing
            .children()
            .filter(|n| n.tag_name().namespace() == Some(XDR))
        {
            if anchor.has_tag_name("extLst") {
                continue;
            }
            let (left, top) = if anchor.has_tag_name("absoluteAnchor") {
                let pos = child(anchor, "pos")?;
                (integer(pos, "x")? as u64, integer(pos, "y")? as u64)
            } else {
                check.marker(child(anchor, "from")?)?
            };
            let (right, bottom) = if anchor.has_tag_name("twoCellAnchor") {
                check.marker(child(anchor, "to")?)?
            } else {
                let ext = child(anchor, "ext")?;
                (
                    left + u64::from(integer(ext, "cx")?),
                    top + u64::from(integer(ext, "cy")?),
                )
            };
            if right <= left || bottom <= top {
                return Err(error("Unresolved template drawing extent"));
            }
            check.drawings.push(Rect {
                left,
                top,
                right,
                bottom,
            });
        }
        for merge in root
            .descendants()
            .filter(|n| n.has_tag_name((S, "mergeCell")))
        {
            let address = merge.attribute("ref").unwrap_or_default();
            let (from, to) = address
                .split_once(':')
                .ok_or_else(|| error("Invalid merged cells"))?;
            let from = CellCoord::parse_a1(from).map_err(error)?;
            let to = CellCoord::parse_a1(to).map_err(error)?;
            if to.col >= COLS || to.row >= ROWS || to.col < from.col || to.row < from.row {
                return Err(error("Invalid merged cells"));
            }
            check.drawings.push(Rect {
                left: check.cols.offset(from.col),
                top: check.rows.offset(from.row),
                right: check.cols.offset(to.col + 1),
                bottom: check.rows.offset(to.row + 1),
            });
        }
        Ok(check)
    }

    fn marker(&self, node: Node<'_, '_>) -> Result<(u64, u64), SnapError> {
        let read = |key| {
            child(node, key)?
                .text()
                .unwrap_or_default()
                .parse::<u32>()
                .map_err(error)
        };
        let (row, col) = (read("row")?, read("col")?);
        if row > ROWS || col > COLS {
            return Err(error("Invalid drawing marker"));
        }
        Ok((
            self.cols.offset(col) + u64::from(read("colOff")?),
            self.rows.offset(row) + u64::from(read("rowOff")?),
        ))
    }

    fn area(&self, cell: CellCoord, (rows, cols): (u16, u16)) -> Result<Rect, SnapError> {
        let end_row = cell.row + u32::from(rows);
        let end_col = cell.col + u32::from(cols);
        let rect = Rect {
            left: self.cols.offset(cell.col),
            top: self.rows.offset(cell.row),
            right: self.cols.offset(end_col),
            bottom: self.rows.offset(end_row),
        };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return Err(conflict(cell, "hidden or empty Excel range"));
        }
        if self.drawings.iter().any(|r| r.overlaps(rect)) {
            return Err(conflict(
                cell,
                "overlaps a template drawing or merged range",
            ));
        }
        // Legacy append may preserve non-anchor values underneath a drawing,
        // but must never overwrite an anchor or companion cell.
        if self.strict {
            for (&(row, col), reason) in self.occupied.range((cell.row, cell.col)..(end_row, 0)) {
                if col >= cell.col && col < end_col {
                    return Err(conflict(CellCoord { row, col }, reason));
                }
            }
        } else if let Some(reason) = self.occupied.get(&(cell.row, cell.col)) {
            return Err(conflict(cell, reason));
        }
        if let Some((_, other)) = self.images.iter().find(|(r, _)| r.overlaps(rect)) {
            return Err(conflict(
                cell,
                &format!("overlaps image at {}", other.to_a1()),
            ));
        }
        Ok(rect)
    }

    pub fn image(&mut self, cell: CellCoord, span: (u16, u16)) -> Result<(u64, u64), SnapError> {
        let rect = self.area(cell, span)?;
        if let Some((&(row, col), _)) = self.companions.iter().find(|(_, r)| r.overlaps(rect)) {
            return Err(conflict(CellCoord { row, col }, "companion overlaps image"));
        }
        self.images.push((rect, cell));
        Ok((rect.right - rect.left, rect.bottom - rect.top))
    }

    pub fn companion(&mut self, cell: CellCoord) -> Result<(), SnapError> {
        let rect = self.area(cell, (1, 1))?;
        if self.companions.insert((cell.row, cell.col), rect).is_some() && self.strict {
            return Err(conflict(cell, "duplicate companion cell"));
        }
        Ok(())
    }
}
