//! Structural checks for SnapMatrix's transitional OOXML exports.
//! Coordinates and shot indices are zero-based. Each XML or PNG part is limited to 128 MiB.

mod package;

use std::collections::HashSet;
use std::fmt;

use package::{open, parse, png_size, xml, Package, Relationships};
use roxmltree::Node;
use snap_types::{AnchorMode, CellCoord, ExcelLayoutRule};

use crate::layout_lint::{grid_steps, lint_excel_rule_overlap};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const XDR: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
const WORD: &str = "word/document.xml";
const BOOK: &str = "xl/workbook.xml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFailure {
    pub part: String,
    pub reason: String,
}

impl AuditFailure {
    fn new(part: &str, reason: impl fmt::Display) -> Self {
        Self {
            part: part.to_owned(),
            reason: reason.to_string(),
        }
    }
}

impl fmt::Display for AuditFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.part, self.reason)
    }
}

impl std::error::Error for AuditFailure {}
type AuditResult<T> = Result<T, AuditFailure>;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct DocxAuditSummary {
    pub drawings: usize,
    pub tables: usize,
    pub page_breaks: usize,
    /// Relative error as a fraction (0.0025 = 0.25%).
    pub max_aspect_error: f64,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct XlsxAuditSummary {
    pub sheet_names: Vec<String>,
    pub anchors_per_sheet: Vec<usize>,
    pub anchors: usize,
    /// Maximum relative error across pictures with explicit DrawingML insets.
    pub max_aspect_error: f64,
}

fn one<'a, 'i>(
    mut nodes: impl Iterator<Item = Node<'a, 'i>>,
    part: &str,
    name: &str,
) -> AuditResult<Node<'a, 'i>> {
    match (nodes.next(), nodes.next()) {
        (Some(node), None) => Ok(node),
        _ => Err(AuditFailure::new(
            part,
            format!("expected exactly one {name}"),
        )),
    }
}

fn child<'a, 'i>(
    parent: Node<'a, 'i>,
    part: &str,
    ns: &str,
    name: &str,
) -> AuditResult<Node<'a, 'i>> {
    one(
        parent.children().filter(|n| n.has_tag_name((ns, name))),
        part,
        name,
    )
}

fn blip<'a, 'i>(node: Node<'a, 'i>, part: &str) -> AuditResult<Node<'a, 'i>> {
    one(
        node.descendants().filter(|n| n.has_tag_name((A, "blip"))),
        part,
        "a:blip",
    )
}

// Each shot consumes exactly one blip. Reject additional embeds outside those shots.
fn check_embeds(root: Node<'_, '_>, part: &str, count: usize) -> AuditResult<()> {
    let refs = root
        .descendants()
        .filter(|n| n.has_tag_name((A, "blip")) || n.has_attribute((R, "embed")));
    if refs.count() != count {
        return Err(AuditFailure::new(
            part,
            "unexpected blip or r:embed outside a shot",
        ));
    }
    Ok(())
}

fn aspect_error(drawing: Node<'_, '_>, width: u32, height: u32, shot: usize) -> AuditResult<f64> {
    let extent = one(
        drawing
            .descendants()
            .filter(|n| n.has_tag_name((WP, "extent"))),
        WORD,
        "wp:extent",
    )?;
    let dimension = |name: &str| {
        extent
            .attribute(name)
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v > 0)
            .ok_or_else(|| AuditFailure::new(WORD, format!("drawing {shot}: invalid {name}")))
    };
    // |(cx / cy) / (width / height) - 1| <= 1/400, inclusive and exact.
    let actual = u128::from(dimension("cx")?) * u128::from(height);
    let expected = u128::from(dimension("cy")?) * u128::from(width);
    let delta = actual.abs_diff(expected);
    if delta * 400 > expected {
        return Err(AuditFailure::new(
            WORD,
            format!("drawing {shot}: aspect ratio error exceeds 0.25%"),
        ));
    }
    Ok(delta as f64 / expected as f64)
}

/// Checks fixed tables, individual image relationships, aspect ratios and page boundaries.
pub fn audit_docx_bytes(
    docx_zip_bytes: &[u8],
    expected_shots: usize,
    rows_per_page: u8,
    cols_per_page: u8,
) -> Result<DocxAuditSummary, AuditFailure> {
    let capacity = usize::from(rows_per_page.max(1)) * usize::from(cols_per_page.max(1));
    let expected_breaks = expected_shots.div_ceil(capacity).saturating_sub(1);
    let mut zip = open(docx_zip_bytes)?;
    package::check_manifest(&mut zip)?;
    let rels = Relationships::load(&mut zip, WORD)?;
    let text = xml(&mut zip, WORD)?;
    let doc = parse(WORD, &text, (W, "document"))?;
    let root = doc.root_element();
    let body = child(root, WORD, W, "body")?;
    let mut summary = DocxAuditSummary::default();
    let mut on_page = 0;
    for node in root.descendants().filter(Node::is_element) {
        if node.has_tag_name((W, "tbl")) {
            let props = child(node, WORD, W, "tblPr")?;
            let layout = child(props, WORD, W, "tblLayout")?;
            if layout.attribute((W, "type")) != Some("fixed") {
                return Err(AuditFailure::new(WORD, "table layout must be fixed"));
            }
            summary.tables += 1;
        } else if node.has_tag_name((W, "br")) && node.attribute((W, "type")) == Some("page") {
            if on_page != capacity || summary.drawings >= expected_shots {
                return Err(AuditFailure::new(
                    WORD,
                    format!("misplaced page break after {} drawings", summary.drawings),
                ));
            }
            on_page = 0;
            summary.page_breaks += 1;
        } else if node.has_tag_name((W, "drawing")) {
            if node
                .ancestors()
                .skip(1)
                .any(|p| p.has_tag_name((W, "drawing")))
            {
                return Err(AuditFailure::new(WORD, "nested drawing"));
            }
            if !node.ancestors().any(|p| p == body)
                || !node.ancestors().any(|p| p.has_tag_name((W, "tbl")))
            {
                return Err(AuditFailure::new(WORD, "drawing outside a body table"));
            }
            if on_page == capacity {
                return Err(AuditFailure::new(
                    WORD,
                    "missing page break before next drawing",
                ));
            }
            let path = rels.target(blip(node, WORD)?, "image")?;
            let (width, height) = png_size(&mut zip, path, "word/media/")?;
            summary.drawings += 1;
            on_page += 1;
            let error = aspect_error(node, width, height, summary.drawings)?;
            summary.max_aspect_error = summary.max_aspect_error.max(error);
        }
    }
    if summary.drawings != expected_shots || summary.page_breaks != expected_breaks {
        return Err(AuditFailure::new(
            WORD,
            format!(
            "expected {expected_shots} drawings and {expected_breaks} page breaks, found {} and {}",
            summary.drawings, summary.page_breaks
        ),
        ));
    }
    check_embeds(root, WORD, summary.drawings)?;
    Ok(summary)
}

// Derive the expected tab independently of the writer. Only these two fields
// are recognized. A missing or overlong expansion needs a unique suffix.
fn sheet_name(template: &str, seq: usize) -> String {
    const PLAIN: &str = "{sheet_seq}";
    const PADDED: &str = "{sheet_seq:02d}";
    let expand = |plain: &str, padded: &str| {
        template
            .replace(PADDED, padded)
            .replace(PLAIN, plain)
            .chars()
            .map(|c| match c {
                '\\' | '/' | '?' | '*' | ':' | '[' | ']' | '\u{fffe}' | '\u{ffff}' => '_',
                c if c.is_control() => '_',
                c => c,
            })
            .collect::<String>()
    };
    let plain = seq.to_string();
    let padded = format!("{seq:02}");
    if template.contains(PLAIN) || template.contains(PADDED) {
        let expanded = expand(&plain, &padded);
        let name = expanded.trim().trim_matches('\'');
        if !name.is_empty() && name.encode_utf16().count() <= 31 {
            return name.to_owned();
        }
    }
    let base = expand("", "");
    let base = base.trim_matches([' ', '\'', '_']);
    let base = if base.is_empty() { "Sheet" } else { base };
    let suffix = if template.contains(PLAIN) {
        plain
    } else {
        padded
    };
    let mut units = 1 + suffix.len();
    let prefix: String = base
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 31
        })
        .collect();
    format!("{prefix}_{suffix}")
}

// Guard resolve_slot's u32 multiplication and addition for the occupied part
// of the grid. The last shot need not be in the rightmost column.
fn validate_grid(rule: &ExcelLayoutRule, count: usize) -> AuditResult<()> {
    let (rows, cols) = rule.cell_span;
    if count == 0 {
        return Ok(());
    }
    if rows == 0 || cols == 0 || count > u32::MAX as usize {
        return Err(AuditFailure::new(
            BOOK,
            "invalid shot count or empty cell span",
        ));
    }
    let used = (count as u32).min(rule.max_images_per_sheet.max(1));
    let (columns, down, right) = grid_steps(rule);
    let end_row = u64::from(rule.start_cell.row)
        + u64::from((used - 1) / columns) * u64::from(down)
        + u64::from(rows);
    let end_col = u64::from(rule.start_cell.col)
        + u64::from(used.min(columns) - 1) * u64::from(right)
        + u64::from(cols);
    if end_row > 1_048_576 || end_col > 16_384 {
        return Err(AuditFailure::new(BOOK, "slot exceeds Excel grid"));
    }
    Ok(())
}

fn sheet_drawing(zip: &mut Package<'_>, part: &str) -> AuditResult<String> {
    let text = xml(zip, part)?;
    let sheet = parse(part, &text, (S, "worksheet"))?;
    let root = sheet.root_element();
    let data = child(root, part, S, "sheetData")?;
    let mut prev = 0;
    for row in data.children().filter(|n| n.has_tag_name((S, "row"))) {
        let index = row
            .attribute("r")
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| AuditFailure::new(part, "missing or invalid row r"))?;
        if index <= prev {
            return Err(AuditFailure::new(
                part,
                format!("row indices not strictly ascending: {prev} then {index}"),
            ));
        }
        prev = index;
    }
    let drawing = child(root, part, S, "drawing")?;
    Ok(Relationships::load(zip, part)?
        .target(drawing, "drawing")?
        .to_owned())
}

fn marker(anchor: Node<'_, '_>, part: &str, name: &str) -> AuditResult<CellCoord> {
    let point = child(anchor, part, XDR, name)?;
    let coordinate = |axis: &str| {
        let value = child(point, part, XDR, axis)?;
        let invalid = || AuditFailure::new(part, format!("invalid {name}/{axis}"));
        if value.children().any(|n| n.is_element()) {
            return Err(invalid());
        }
        let text: String = value
            .children()
            .filter(Node::is_text)
            .filter_map(|n| n.text())
            .collect();
        text.trim().parse::<u32>().map_err(|_| invalid())
    };
    Ok(CellCoord {
        row: coordinate("row")?,
        col: coordinate("col")?,
    })
}

#[derive(Clone, Copy)]
struct CellBox {
    from: CellCoord,
    to: CellCoord,
}

impl CellBox {
    fn overlaps(&self, other: &Self) -> bool {
        self.from.row < other.to.row
            && other.from.row < self.to.row
            && self.from.col < other.to.col
            && other.from.col < self.to.col
    }
}

fn excel_aspect_error(
    anchor: Node<'_, '_>,
    part: &str,
    rule: &ExcelLayoutRule,
    (width, height): (u32, u32),
    shot: usize,
) -> AuditResult<f64> {
    let mut fills = anchor
        .descendants()
        .filter(|n| n.has_tag_name((A, "fillRect")));
    let Some(fill) = fills.next() else {
        return Ok(0.0);
    };
    if fills.next().is_some() {
        return Err(AuditFailure::new(
            part,
            format!("shot {shot}: duplicate fillRect"),
        ));
    }
    // Older raw-XML fixtures omit the insets entirely. Once any is supplied,
    // missing sides have DrawingML's zero default, including on a full-width fit.
    if ["l", "t", "r", "b"]
        .iter()
        .all(|&key| !fill.has_attribute(key))
    {
        return Ok(0.0);
    }
    let invalid = || {
        AuditFailure::new(
            part,
            format!("shot {shot}: invalid fillRect or anchor padding"),
        )
    };
    let inset = |key| {
        fill.attribute(key)
            .unwrap_or("0")
            .parse::<u32>()
            .ok()
            .filter(|&v| v < 100_000)
            .map(u128::from)
            .ok_or_else(invalid)
    };
    let pad = u128::from(rule.inner_margin_px) * 9_525;
    for (name, expected) in [("from", pad), ("to", 0)] {
        let marker = child(anchor, part, XDR, name)?;
        for axis in ["colOff", "rowOff"] {
            let offset = child(marker, part, XDR, axis)?
                .text()
                .and_then(|s| s.trim().parse::<u128>().ok());
            if offset != Some(expected) {
                return Err(invalid());
            }
        }
    }
    // Default columns are 64 px and rows 20 px at 96 dpi. Only the leading
    // margin is in the anchor. The opposite margin is part of fillRect.
    let extent = |cells: u16, pixels: u128, a, b| -> AuditResult<u128> {
        let full = u128::from(cells) * pixels * 9_525;
        let insets = inset(a)? + inset(b)?;
        if full <= 2 * pad || insets >= 100_000 {
            return Err(invalid());
        }
        Ok((full - pad) * (100_000 - insets))
    };
    // Compare exact cross-products of the encoded, already rounded percentages.
    let actual = extent(rule.cell_span.1, 64, "l", "r")? * u128::from(height);
    let expected = extent(rule.cell_span.0, 20, "t", "b")? * u128::from(width);
    let delta = actual.abs_diff(expected);
    if delta * 200 > expected {
        return Err(AuditFailure::new(
            part,
            format!("shot {shot}: aspect ratio error exceeds 0.5%"),
        ));
    }
    Ok(delta as f64 / expected as f64)
}

fn audit_drawing(
    zip: &mut Package<'_>,
    part: &str,
    rule: &ExcelLayoutRule,
    sheet: usize,
    first: usize,
    count: usize,
) -> AuditResult<f64> {
    let text = xml(zip, part)?;
    let doc = parse(part, &text, (XDR, "wsDr"))?;
    let root = doc.root_element();
    let anchors = root.children().filter(|n| {
        n.tag_name().namespace() == Some(XDR)
            && matches!(
                n.tag_name().name(),
                "twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor"
            )
    });
    let found = anchors.clone().count();
    if found != count {
        return Err(AuditFailure::new(
            part,
            format!("expected {count} anchors, found {found}"),
        ));
    }
    let rels = Relationships::load(zip, part)?;
    let mode = match rule.anchor_mode {
        AnchorMode::TwoCellMoveAndSize => "twoCell",
        AnchorMode::OneCellMoveOnly => "oneCell",
    };
    let check_overlap = lint_excel_rule_overlap(rule).is_empty();
    let mut boxes = Vec::new();
    let mut max_error = 0.0_f64;
    for (local, anchor) in anchors.enumerate() {
        let idx = first + local;
        if !anchor.has_tag_name((XDR, "twoCellAnchor")) || anchor.attribute("editAs") != Some(mode)
        {
            return Err(AuditFailure::new(
                part,
                format!("shot {idx}: expected twoCellAnchor editAs={mode}"),
            ));
        }
        let rect = CellBox {
            from: marker(anchor, part, "from")?,
            to: marker(anchor, part, "to")?,
        };
        if check_overlap {
            if let Some(prev) = boxes.iter().position(|b| rect.overlaps(b)) {
                return Err(AuditFailure::new(
                    part,
                    format!("shots {} and {idx} overlap", first + prev),
                ));
            }
            boxes.push(rect);
        }
        let (expected_sheet, from) = rule.resolve_slot(idx as u32);
        let to = CellCoord {
            row: from.row + u32::from(rule.cell_span.0),
            col: from.col + u32::from(rule.cell_span.1),
        };
        if expected_sheet as usize != sheet || rect.from != from || rect.to != to {
            return Err(AuditFailure::new(
                part,
                format!(
                    "shot {idx}: expected {from:?}..{to:?}, found {:?}..{:?}",
                    rect.from, rect.to
                ),
            ));
        }
        let path = rels.target(blip(anchor, part)?, "image")?;
        let size = png_size(zip, path, "xl/media/")?;
        max_error = max_error.max(excel_aspect_error(anchor, part, rule, size, idx)?);
    }
    check_embeds(root, part, count)?;
    Ok(max_error)
}

fn numbered_parts(zip: &Package<'_>, prefix: &str) -> HashSet<String> {
    zip.file_names()
        .filter(|name| {
            name.strip_prefix(prefix)
                .and_then(|s| s.strip_suffix(".xml"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_owned)
        .collect()
}

/// Follows workbook and worksheet relationships in tab order. Part numbers
/// need not agree with tab indices. Spans are (rows, columns), end exclusive.
pub fn audit_xlsx_bytes(
    xlsx_zip_bytes: &[u8],
    rule: &ExcelLayoutRule,
    expected_shots: usize,
) -> Result<XlsxAuditSummary, AuditFailure> {
    validate_grid(rule, expected_shots)?;
    let quota = rule.max_images_per_sheet.max(1) as usize;
    let expected_sheets = expected_shots.div_ceil(quota);
    let mut zip = open(xlsx_zip_bytes)?;
    let text = xml(&mut zip, BOOK)?;
    let book = parse(BOOK, &text, (S, "workbook"))?;
    let sheets = child(book.root_element(), BOOK, S, "sheets")?;
    let tabs = sheets.children().filter(|n| n.has_tag_name((S, "sheet")));
    let found = tabs.clone().count();
    if found != expected_sheets {
        return Err(AuditFailure::new(
            BOOK,
            format!("expected {expected_sheets} sheets, found {found}"),
        ));
    }
    let mut worksheets = numbered_parts(&zip, "xl/worksheets/sheet");
    let mut drawings = numbered_parts(&zip, "xl/drawings/drawing");
    if worksheets.len() != found || drawings.len() != found {
        return Err(AuditFailure::new(
            BOOK,
            "missing or orphaned worksheet/drawing parts",
        ));
    }
    let mut summary = XlsxAuditSummary::default();
    if found == 0 {
        return Ok(summary);
    }
    let rels = Relationships::load(&mut zip, BOOK)?;
    let mut names = HashSet::new();
    for (index, tab) in tabs.enumerate() {
        let expected = sheet_name(&rule.sheet_name_template, index + 1);
        let name = tab.attribute("name").unwrap_or_default();
        if name.is_empty() || name != expected || !names.insert(name) {
            return Err(AuditFailure::new(
                BOOK,
                format!(
                    "sheet {}: expected unique name {expected:?}, found {name:?}",
                    index + 1
                ),
            ));
        }
        let part = rels.target(tab, "worksheet")?;
        if !worksheets.remove(part) {
            return Err(AuditFailure::new(
                BOOK,
                format!("missing or reused worksheet {part}"),
            ));
        }
        let drawing = sheet_drawing(&mut zip, part)?;
        if !drawings.remove(&drawing) {
            return Err(AuditFailure::new(
                part,
                format!("missing or reused drawing {drawing}"),
            ));
        }
        let count = quota.min(expected_shots - summary.anchors);
        let error = audit_drawing(&mut zip, &drawing, rule, index, summary.anchors, count)?;
        summary.max_aspect_error = summary.max_aspect_error.max(error);
        summary.sheet_names.push(name.to_owned());
        summary.anchors_per_sheet.push(count);
        summary.anchors += count;
    }
    Ok(summary)
}
