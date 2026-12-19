//! SpreadsheetML writer. Coordinates are zero based and cell_span is (rows, columns).
mod precheck;
use std::collections::BTreeMap;
use std::fmt::Write;

use roxmltree::Node;
use snap_types::{
    AnchorMode, CapturedFrameMeta, CellCoord, ExcelLayoutRule, ExcelStepPolicy, SnapError,
};

use crate::ooxml::{
    child, declare, insert, parse, raw, rels_path, with_children, Relationships, SHEET as S,
};
use crate::package::{append, error, xml, Package, Shot, DRAW, REL};

use crate::{InsertLocation, OfficeTarget};
use precheck::SheetCheck;

const XDR: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
const BOOK: &str = "xl/workbook.xml";
const ROWS: u32 = 1_048_576;
const COLS: u32 = 16_384;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcelInsertReport {
    pub total_images: u32,
    pub sheet_1based: u32,
    pub sheet_name: String,
    pub slot_in_sheet_1based: u32,
    pub coord: CellCoord,
}

/// DrawingML insets (left, top, right, bottom) in hundred-thousandths of
/// the anchor. The anchor already excludes the top and left margins.
pub fn compute_excel_aspect_fill_rect(
    cell_span: (u16, u16),
    inner_margin_px: u8,
    img_w: u32,
    img_h: u32,
) -> Result<(u32, u32, u32, u32), SnapError> {
    aspect_fill_rect(
        (
            u64::from(cell_span.1) * 609_600,
            u64::from(cell_span.0) * 190_500,
        ),
        inner_margin_px,
        img_w,
        img_h,
    )
}

fn aspect_fill_rect(
    size: (u64, u64),
    inner_margin_px: u8,
    img_w: u32,
    img_h: u32,
) -> Result<(u32, u32, u32, u32), SnapError> {
    // Cross-products of a cell span in EMUs and a u32 pixel size can exceed u64.
    let (full_w, full_h) = (u128::from(size.0), u128::from(size.1));
    let pad = u128::from(inner_margin_px) * 9_525;
    if full_w <= 2 * pad || full_h <= 2 * pad {
        return Err(error("Excel margins leave no room for the image"));
    }
    if img_w == 0 || img_h == 0 {
        return Err(error("Invalid image dimensions"));
    }
    let (w, h) = (u128::from(img_w), u128::from(img_h));
    let (avail_w, avail_h) = (full_w - 2 * pad, full_h - 2 * pad);
    let (fit_w, fit_h) = if avail_w * h <= avail_h * w {
        (avail_w, ((avail_w * h + w / 2) / w).max(1))
    } else {
        (((avail_h * w + h / 2) / h).max(1), avail_h)
    };
    let (x0, y0) = ((full_w - fit_w) / 2, (full_h - fit_h) / 2);
    let inset = |distance: u128, anchor: u128| ((distance * 100_000 + anchor / 2) / anchor) as u32;
    Ok((
        inset(x0 - pad, full_w - pad),
        inset(y0 - pad, full_h - pad),
        inset(full_w - x0 - fit_w, full_w - pad),
        inset(full_h - y0 - fit_h, full_h - pad),
    ))
}

/// Keep a unique sequence suffix even if an overlong prefix needs truncation.
pub fn sheet_name(rule: &ExcelLayoutRule, sheet_1based: u32) -> String {
    let template = &rule.sheet_name_template;
    let numbered = template.contains("{sheet_seq:02d}") || template.contains("{sheet_seq}");
    let padded = format!("{sheet_1based:02}");
    let plain = sheet_1based.to_string();
    let clean = |s: &str| {
        s.chars()
            .map(|c| {
                if c.is_control() || r"\/?*:[]".contains(c) || matches!(c, '\u{fffe}' | '\u{ffff}')
                {
                    '_'
                } else {
                    c
                }
            })
            .collect::<String>()
    };
    let expanded = clean(
        &template
            .replace("{sheet_seq:02d}", &padded)
            .replace("{sheet_seq}", &plain),
    );
    let name = expanded.trim().trim_matches('\'');
    if numbered && name.encode_utf16().count() <= 31 && !name.is_empty() {
        return name.to_owned();
    }
    let prefix = clean(
        &template
            .replace("{sheet_seq:02d}", "")
            .replace("{sheet_seq}", ""),
    );
    let prefix = prefix.trim_matches([' ', '\'', '_']);
    let prefix = if prefix.is_empty() { "Sheet" } else { prefix };
    let suffix = if template.contains("{sheet_seq}") {
        plain
    } else {
        padded
    };
    let mut left = 30 - suffix.len();
    let mut result = String::new();
    for c in prefix.chars() {
        if c.len_utf16() > left {
            break;
        }
        result.push(c);
        left -= c.len_utf16();
    }
    format!("{result}_{suffix}")
}

// The frozen resolve_slot uses u32 arithmetic. Validate the intermediate steps
// before calling it, including on debug builds where overflow would panic.
pub(crate) fn checked_slot(
    rule: &ExcelLayoutRule,
    index: u32,
) -> Result<(u32, CellCoord), SnapError> {
    let quota = rule.max_images_per_sheet;
    if quota == 0 {
        return Err(error("Excel sheet capacity must be positive"));
    }
    let local = index % quota;
    let (row_count, col_count, rs, cs) = match rule.step_policy {
        ExcelStepPolicy::Down { row_step } => (local, 0, row_step, 1),
        ExcelStepPolicy::Right { col_step } => (0, local, 1, col_step),
        ExcelStepPolicy::Grid {
            grid_cols,
            row_step,
            col_step,
        } => {
            if grid_cols == 0 {
                return Err(error("Excel grid columns must be positive"));
            }
            let cols = grid_cols;
            (local / cols, local % cols, row_step, col_step)
        }
    };
    if rs == 0 || cs == 0 {
        return Err(error("Excel step must be positive"));
    }
    let (rows, cols) = rule.cell_span;
    let fits = |start: u32, count: u32, step: u32, span: u16, limit: u32| {
        span > 0
            && u64::from(start) + u64::from(count) * u64::from(step) + u64::from(span)
                <= u64::from(limit)
    };
    if index == u32::MAX
        || !fits(rule.start_cell.row, row_count, rs, rows, ROWS)
        || !fits(rule.start_cell.col, col_count, cs, cols, COLS)
    {
        return Err(error("Excel anchor outside worksheet or empty cell span"));
    }
    Ok(rule.resolve_slot(index))
}

pub(crate) fn companions(
    rule: &ExcelLayoutRule,
    coord: CellCoord,
    shot: &Shot,
    strict: bool,
) -> Result<Vec<(CellCoord, String)>, SnapError> {
    let mut cells = Vec::new();
    for write in &rule.companion_writes {
        let row = i64::from(coord.row) + i64::from(write.row_offset);
        let col = i64::from(coord.col) + i64::from(write.col_offset);
        if row < 0 || col < 0 {
            if strict {
                return Err(error("Companion cell outside Excel worksheet"));
            }
            continue;
        }
        if row >= i64::from(ROWS) || col >= i64::from(COLS) {
            return Err(error("Companion cell outside Excel worksheet"));
        }
        let value = shot.expand(&write.value_template);
        if value.encode_utf16().count() > 32767 {
            return Err(error("Excel cell text exceeds 32767 characters"));
        }
        cells.push((
            CellCoord {
                row: row as u32,
                col: col as u32,
            },
            value,
        ));
    }
    Ok(cells)
}

fn anchor(
    drawing: &mut String,
    rule: &ExcelLayoutRule,
    coord: CellCoord,
    size: (u64, u64),
    id: usize,
    rid: &str,
    shot: &Shot,
) -> Result<(), SnapError> {
    let mode = match rule.anchor_mode {
        AnchorMode::TwoCellMoveAndSize => "twoCell",
        AnchorMode::OneCellMoveOnly => "oneCell",
    };
    let pad = u32::from(rule.inner_margin_px) * 9525;
    let CellCoord { row, col } = coord;
    let end_row = row + u32::from(rule.cell_span.0);
    let end_col = col + u32::from(rule.cell_span.1);
    let title = xml(&shot.title);
    let tag = shot.tag();
    let (l, t, r, b) = aspect_fill_rect(size, rule.inner_margin_px, shot.width, shot.height)?;
    write!(drawing,r#"<xdr:twoCellAnchor editAs="{mode}"><xdr:from><xdr:col>{col}</xdr:col><xdr:colOff>{pad}</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>{pad}</xdr:rowOff></xdr:from><xdr:to><xdr:col>{end_col}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{end_row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:pic><xdr:nvPicPr><xdr:cNvPr id="{id}" name="Snap {id}" descr="{title}" title="{tag}"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect l="{l}" t="{t}" r="{r}" b="{b}"/></a:stretch></xdr:blipFill><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic><xdr:clientData/></xdr:twoCellAnchor>"#).unwrap();
    Ok(())
}

type Cells = BTreeMap<u32, BTreeMap<u32, String>>;

fn merge_row(
    row: u32,
    original: Option<Node<'_, '_>>,
    mut writes: BTreeMap<u32, String>,
) -> Result<String, SnapError> {
    let mut cells = BTreeMap::new();
    let mut tail = String::new();
    let mut next_col = 0;
    if let Some(node) = original {
        for c in node.children() {
            if !c.has_tag_name((S, "c")) {
                tail.push_str(raw(c));
                continue;
            }
            let coord = match c.attribute("r") {
                Some(address) => CellCoord::parse_a1(address).map_err(error)?,
                None => CellCoord { row, col: next_col },
            };
            if coord.row != row
                || coord.col >= COLS
                || cells.insert(coord.col, raw(c).to_owned()).is_some()
            {
                return Err(error("Invalid template cell reference"));
            }
            next_col = coord.col + 1;
            if let Some(value) = writes.remove(&coord.col) {
                cells.insert(coord.col, inline_cell(coord, &value, c.attribute("s")));
            }
        }
    }
    for (col, value) in writes {
        cells.insert(col, inline_cell(CellCoord { row, col }, &value, None));
    }
    let mut content: String = cells.into_values().collect();
    content.push_str(&tail);
    match original {
        Some(node) => {
            let mut result = with_children(node, &content);
            // spans is an optional optimization which may now be out of date.
            if let Some(spans) = node.attribute_node("spans") {
                let start = node.range().start;
                result.replace_range(spans.range().start - start..spans.range().end - start, "");
            }
            Ok(result)
        }
        None => Ok(format!(r#"<row r="{}">{content}</row>"#, row + 1)),
    }
}

fn inline_cell(coord: CellCoord, value: &str, style: Option<&str>) -> String {
    let space = if value.trim() != value {
        r#" xml:space="preserve""#
    } else {
        ""
    };
    let style = style
        .map(|s| format!(r#" s="{}""#, xml(s)))
        .unwrap_or_default();
    format!(
        r#"<c r="{}"{style} t="inlineStr"><is><t{space}>{}</t></is></c>"#,
        coord.to_a1(),
        xml(value)
    )
}

fn worksheet(root: Node<'_, '_>, mut writes: Cells, drawing: &str) -> Result<String, SnapError> {
    let data = child(root, "sheetData")?;
    const AFTER_DRAWING: &[&str] = &[
        "legacyDrawing",
        "legacyDrawingHF",
        "picture",
        "oleObjects",
        "controls",
        "webPublishItems",
        "tableParts",
        "extLst",
    ];
    if data.prev_siblings().any(|n| {
        n.has_tag_name((S, "drawing"))
            || (n.tag_name().namespace() == Some(S) && AFTER_DRAWING.contains(&n.tag_name().name()))
    }) {
        return Err(error("Invalid template worksheet element order"));
    }
    let mut output = insert(root, drawing, AFTER_DRAWING);
    if writes.is_empty() {
        return Ok(output);
    }
    // Some readers trust the cached used range instead of scanning sheetData.
    let dimension = root
        .children()
        .find(|n| n.has_tag_name((S, "dimension")))
        .and_then(|n| n.attribute_node("ref"));
    let mut bounds = None;
    if let Some(attr) = dimension {
        if attr.range().end > data.range().start {
            return Err(error("Template dimension must precede sheetData"));
        }
        let range = attr.value().replace('$', "");
        let (from, to) = range.split_once(':').unwrap_or((&range, &range));
        let mut min = CellCoord::parse_a1(from).map_err(error)?;
        let mut max = CellCoord::parse_a1(to).map_err(error)?;
        for (&row, cells) in &writes {
            for &col in cells.keys() {
                min.row = min.row.min(row);
                min.col = min.col.min(col);
                max.row = max.row.max(row);
                max.col = max.col.max(col);
            }
        }
        bounds = Some((
            attr.range_value(),
            format!("{}:{}", min.to_a1(), max.to_a1()),
        ));
    }
    let mut rows = BTreeMap::new();
    let mut extra = String::new();
    let mut next_row = 0;
    for node in data.children() {
        if !node.has_tag_name((S, "row")) {
            extra.push_str(raw(node));
            continue;
        }
        let row = match node.attribute("r") {
            Some(r) => r
                .parse::<u32>()
                .map_err(error)?
                .checked_sub(1)
                .ok_or_else(|| error("Invalid row 0"))?,
            None => next_row,
        };
        if row >= ROWS || rows.contains_key(&row) {
            return Err(error("Invalid template row"));
        }
        next_row = row + 1;
        let text = match writes.remove(&row) {
            Some(cells) => merge_row(row, Some(node), cells)?,
            None => raw(node).to_owned(),
        };
        rows.insert(row, text);
    }
    for (row, cells) in writes {
        rows.insert(row, merge_row(row, None, cells)?);
    }
    let mut content: String = rows.into_values().collect();
    content.push_str(&extra);
    // Edit in reverse document order so the original byte offsets stay valid.
    output.replace_range(data.range(), &with_children(data, &content));
    if let Some((range, value)) = bounds {
        output.replace_range(range, &value);
    }
    Ok(output)
}

fn available_part(pkg: &Package<'_>, stem: &str, mut n: usize) -> String {
    loop {
        let path = format!("xl/{stem}{n}.xml");
        if !pkg.contains(&path) && !pkg.contains(&rels_path(&path)) {
            return path;
        }
        n += 1;
    }
}

fn render_sheet(
    pkg: &mut Package<'_>,
    rule: &ExcelLayoutRule,
    sheet_path: &str,
    first: usize,
    shots: &[Shot],
) -> Result<(), SnapError> {
    let sheet_index = (shots[0].logical_slot / rule.max_images_per_sheet) as usize;
    let base = pkg
        .template_xml(sheet_path)?
        .unwrap_or_else(|| format!(r#"<worksheet xmlns="{S}"><sheetData/></worksheet>"#));
    let base = declare(base, &[("", S), ("r", REL)])?;
    let doc = parse(&base, S, "worksheet")?;
    let root = doc.root_element();
    let mut sheet_rels = Relationships::load(pkg, sheet_path)?;
    let mut drawing_tag = String::new();
    let drawing_path = if let Some(node) = root.children().find(|n| n.has_tag_name((S, "drawing")))
    {
        let path = sheet_rels.target(node.attribute((REL, "id")).unwrap_or_default(), "drawing")?;
        if !pkg.contains(&path) {
            return Err(error("Missing template drawing"));
        }
        path
    } else {
        let path = available_part(pkg, "drawings/drawing", sheet_index + 1);
        let target = if sheet_path.rsplit_once('/').map(|p| p.0) == Some("xl/worksheets") {
            format!("../{}", &path[3..])
        } else {
            format!("/{path}")
        };
        let rid = sheet_rels.add("rId1", &format!("{REL}/drawing"), &target);
        drawing_tag = format!(r#"<drawing r:id="{rid}"/>"#);
        path
    };

    let drawing = pkg
        .template_xml(&drawing_path)?
        .unwrap_or_else(|| format!(r#"<xdr:wsDr xmlns:xdr="{XDR}"/>"#));
    let drawing = declare(drawing, &[("xdr", XDR), ("a", DRAW), ("r", REL)])?;
    let drawing_doc = parse(&drawing, XDR, "wsDr")?;
    let mut drawing_rels = Relationships::load(pkg, &drawing_path)?;
    let max_id = drawing_doc
        .descendants()
        .filter(|n| n.has_tag_name("cNvPr"))
        .filter_map(|n| n.attribute("id")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0) as usize;
    let mut anchors = String::new();
    let mut cells = Cells::new();
    let mut check = SheetCheck::new(root, drawing_doc.root_element(), pkg.strict)?;
    for (offset, shot) in shots.iter().enumerate() {
        let (_, cell) = checked_slot(rule, shot.logical_slot)?;
        let size = check.image(cell, rule.cell_span)?;
        let ordinal = first + offset + 1;
        let media = pkg.media_name(ordinal);
        let target = if drawing_path.rsplit_once('/').map(|p| p.0) == Some("xl/drawings") {
            format!("../media/{media}")
        } else {
            format!("/xl/media/{media}")
        };
        let rid = drawing_rels.add(&format!("rId{ordinal}"), &format!("{REL}/image"), &target);
        let id = max_id
            .checked_add(ordinal)
            .filter(|n| u32::try_from(*n).is_ok())
            .ok_or_else(|| error("Excel drawing ID exhausted"))?;
        anchor(&mut anchors, rule, cell, size, id, &rid, shot)?;
        for (cell, value) in companions(rule, cell, shot, pkg.strict)? {
            check.companion(cell)?;
            cells.entry(cell.row).or_default().insert(cell.col, value);
        }
    }
    pkg.content_type(sheet_path, "spreadsheetml.worksheet+xml");
    pkg.content_type(&drawing_path, "drawing+xml");
    pkg.xml(sheet_path, &worksheet(root, cells, &drawing_tag)?)?;
    sheet_rels.write(pkg)?;
    pkg.xml(
        &drawing_path,
        &insert(drawing_doc.root_element(), &anchors, &["extLst"]),
    )?;
    drawing_rels.write(pkg)
}

pub(crate) fn render(
    pkg: &mut Package<'_>,
    rule: &ExcelLayoutRule,
    shots: &[Shot],
    current: usize,
) -> Result<ExcelInsertReport, SnapError> {
    let total_images = u32::try_from(shots.len()).map_err(error)?;
    let quota = rule.max_images_per_sheet;
    let index = shots[current].logical_slot;
    let (last_sheet, coord) = checked_slot(rule, index)?;
    let base = pkg
        .template_xml(BOOK)?
        .unwrap_or_else(|| format!(r#"<workbook xmlns="{S}"><sheets/></workbook>"#));
    let base = declare(base, &[("", S), ("r", REL)])?;
    let book = parse(&base, S, "workbook")?;
    if book
        .root_element()
        .children()
        .any(|n| n.has_tag_name((S, "workbookProtection")))
    {
        return Err(error("Protected Excel workbook"));
    }
    let sheets = child(book.root_element(), "sheets")?;
    let mut rels = Relationships::load(pkg, BOOK)?;
    if !pkg.adopted() {
        pkg.content_type("xl/styles.xml", "spreadsheetml.styles+xml");
        rels.add("rStyles", &format!("{REL}/styles"), "styles.xml");
        pkg.xml("xl/styles.xml",&format!(r#"<styleSheet xmlns="{S}"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#))?;
    }

    let mut tabs = BTreeMap::new();
    let mut max_sheet_id = 0;
    for tab in sheets.children().filter(|n| n.has_tag_name((S, "sheet"))) {
        let name = tab
            .attribute("name")
            .ok_or_else(|| error("Missing sheet name"))?;
        let id = tab
            .attribute("sheetId")
            .unwrap_or_default()
            .parse::<u32>()
            .map_err(error)?;
        max_sheet_id = max_sheet_id.max(id);
        let rid = tab
            .attribute((REL, "id"))
            .ok_or_else(|| error("Missing sheet relationship"))?;
        if tabs.insert(name.to_lowercase(), (rid, name)).is_some() {
            return Err(error("Duplicate template sheet name"));
        }
    }
    let mut added = String::new();
    let mut first = 0;
    for chunk in shots.chunk_by(|a, b| a.logical_slot / quota == b.logical_slot / quota) {
        let n = (chunk[0].logical_slot / quota) as usize + 1;
        let name = sheet_name(rule, n as u32);
        let path = if let Some((rid, _)) = tabs.get(&name.to_lowercase()) {
            let path = rels.target(rid, "worksheet")?;
            if !pkg.contains(&path) {
                return Err(error("Missing template worksheet"));
            }
            path
        } else {
            max_sheet_id = max_sheet_id
                .checked_add(1)
                .ok_or_else(|| error("Excel sheet ID exhausted"))?;
            let path = available_part(pkg, "worksheets/sheet", n);
            let rid = rels.add(&format!("rId{n}"), &format!("{REL}/worksheet"), &path[3..]);
            write!(
                added,
                r#"<sheet name="{}" sheetId="{max_sheet_id}" r:id="{rid}"/>"#,
                xml(&name)
            )
            .unwrap();
            path
        };
        render_sheet(pkg, rule, &path, first, chunk)?;
        first += chunk.len();
    }
    pkg.xml(BOOK, &insert(sheets, &added, &[]))?;
    rels.write(pkg)?;
    let requested = sheet_name(rule, last_sheet + 1);
    let actual = tabs
        .get(&requested.to_lowercase())
        .map_or(requested, |(_, name)| name.to_string());
    Ok(ExcelInsertReport {
        total_images,
        sheet_1based: last_sheet + 1,
        sheet_name: actual,
        slot_in_sheet_1based: index % quota + 1,
        coord,
    })
}

pub fn append_image_to_xlsx(
    rule: &ExcelLayoutRule,
    png_bytes: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
) -> Result<ExcelInsertReport, SnapError> {
    match append(
        OfficeTarget::Excel(rule),
        None,
        Some(png_bytes),
        Shot::new(meta, seq),
    )?
    .location
    {
        InsertLocation::Excel(r) => Ok(r),
        _ => unreachable!(),
    }
}
