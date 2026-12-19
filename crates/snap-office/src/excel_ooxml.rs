//! SpreadsheetML writer. Coordinates are zero based and cell_span is (rows, columns).
use std::collections::BTreeMap;
use std::fmt::Write;

use snap_types::{
    AnchorMode, CapturedFrameMeta, CellCoord, ExcelLayoutRule, ExcelStepPolicy, SnapError,
};

use crate::package::{append, error, xml, Format, Package, Shot, DRAW, REL, RELS, TYPES};

const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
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
    let quota = rule.max_images_per_sheet.max(1);
    let local = index % quota;
    let (row_count, col_count, rs, cs) = match rule.step_policy {
        ExcelStepPolicy::Down { row_step } => (local, 0, row_step, 1),
        ExcelStepPolicy::Right { col_step } => (0, local, 1, col_step),
        ExcelStepPolicy::Grid {
            grid_cols,
            row_step,
            col_step,
        } => {
            let cols = grid_cols.max(1);
            (local / cols, local % cols, row_step, col_step)
        }
    };
    let (rows, cols) = rule.cell_span;
    let fits = |start: u32, count: u32, step: u32, span: u16, limit: u32| {
        span > 0
            && u64::from(start) + u64::from(count) * u64::from(step.max(1)) + u64::from(span)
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
) -> Result<Vec<(CellCoord, String)>, SnapError> {
    let mut cells = Vec::new();
    for write in &rule.companion_writes {
        let row = i64::from(coord.row) + i64::from(write.row_offset);
        let col = i64::from(coord.col) + i64::from(write.col_offset);
        if row < 0 || col < 0 {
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

fn anchor(drawing: &mut String, rule: &ExcelLayoutRule, coord: CellCoord, id: usize, title: &str) {
    let mode = match rule.anchor_mode {
        AnchorMode::TwoCellMoveAndSize => "twoCell",
        AnchorMode::OneCellMoveOnly => "oneCell",
    };
    let pad = u32::from(rule.inner_margin_px) * 9525;
    let CellCoord { row, col } = coord;
    let end_row = row + u32::from(rule.cell_span.0);
    let end_col = col + u32::from(rule.cell_span.1);
    let title = xml(title);
    write!(drawing,r#"<xdr:twoCellAnchor editAs="{mode}"><xdr:from><xdr:col>{col}</xdr:col><xdr:colOff>{pad}</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>{pad}</xdr:rowOff></xdr:from><xdr:to><xdr:col>{end_col}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{end_row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:pic><xdr:nvPicPr><xdr:cNvPr id="{id}" name="Snap {id}" descr="{title}"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="rId{id}"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic><xdr:clientData/></xdr:twoCellAnchor>"#).unwrap();
}

fn worksheet(cells: BTreeMap<(u32, u32), String>) -> String {
    let mut result = format!(r#"<worksheet xmlns="{S}" xmlns:r="{REL}"><sheetData>"#);
    let mut current = None;
    for ((row, col), value) in cells {
        if current != Some(row) {
            if current.is_some() {
                result.push_str("</row>");
            }
            write!(result, r#"<row r="{}">"#, row + 1).unwrap();
            current = Some(row);
        }
        let a1 = CellCoord { row, col }.to_a1();
        let space = if value.trim() != value {
            r#" xml:space="preserve""#
        } else {
            ""
        };
        write!(
            result,
            r#"<c r="{a1}" t="inlineStr"><is><t{space}>{}</t></is></c>"#,
            xml(&value)
        )
        .unwrap();
    }
    if current.is_some() {
        result.push_str("</row>");
    }
    result.push_str(r#"</sheetData><drawing r:id="rId1"/></worksheet>"#);
    result
}

fn render(
    pkg: &mut Package<'_>,
    rule: &ExcelLayoutRule,
    shots: &[Shot],
) -> Result<ExcelInsertReport, SnapError> {
    let mut types = format!(
        r#"{TYPES}<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#
    );
    let mut book = format!(r#"<workbook xmlns="{S}" xmlns:r="{REL}"><sheets>"#);
    let mut book_rels =
        format!(r#"{RELS}<Relationship Id="rStyles" Type="{REL}/styles" Target="styles.xml"/>"#);
    let total_images = u32::try_from(shots.len()).map_err(error)?;
    let quota = rule.max_images_per_sheet.max(1);
    let (last_sheet, coord) = checked_slot(rule, total_images - 1)?;
    for (idx, chunk) in shots.chunks(quota as usize).enumerate() {
        let n = idx + 1;
        let name = xml(&sheet_name(rule, n as u32));
        write!(types,r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/drawings/drawing{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.drawing+xml"/>"#).unwrap();
        write!(
            book,
            r#"<sheet name="{name}" sheetId="{n}" r:id="rId{n}"/>"#
        )
        .unwrap();
        write!(
            book_rels,
            r#"<Relationship Id="rId{n}" Type="{REL}/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        )
        .unwrap();
        let mut drawing = format!(
            r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="{DRAW}" xmlns:r="{REL}">"#
        );
        let mut drawing_rels = RELS.to_owned();
        let mut cells = BTreeMap::new();
        for (slot, shot) in chunk.iter().enumerate() {
            let index = idx * quota as usize + slot;
            let (_, cell) = checked_slot(rule, index as u32)?;
            let id = index + 1;
            anchor(&mut drawing, rule, cell, id, &shot.title);
            write!(drawing_rels,r#"<Relationship Id="rId{id}" Type="{REL}/image" Target="../media/snap_{id:04}.png"/>"#).unwrap();
            for (cell, value) in companions(rule, cell, shot)? {
                // Excel requires one value per address. Later writes win, as in COM.
                cells.insert((cell.row, cell.col), value);
            }
        }
        drawing.push_str("</xdr:wsDr>");
        drawing_rels.push_str("</Relationships>");
        pkg.xml(&format!("xl/worksheets/sheet{n}.xml"), &worksheet(cells))?;
        pkg.xml(&format!("xl/worksheets/_rels/sheet{n}.xml.rels"),&format!(r#"{RELS}<Relationship Id="rId1" Type="{REL}/drawing" Target="../drawings/drawing{n}.xml"/></Relationships>"#))?;
        pkg.xml(&format!("xl/drawings/drawing{n}.xml"), &drawing)?;
        pkg.xml(
            &format!("xl/drawings/_rels/drawing{n}.xml.rels"),
            &drawing_rels,
        )?;
    }
    book.push_str("</sheets></workbook>");
    book_rels.push_str("</Relationships>");
    types.push_str("</Types>");
    pkg.xml("[Content_Types].xml", &types)?;
    pkg.xml("xl/workbook.xml", &book)?;
    pkg.xml("xl/_rels/workbook.xml.rels", &book_rels)?;
    pkg.xml("xl/styles.xml",&format!(r#"<styleSheet xmlns="{S}"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#))?;
    Ok(ExcelInsertReport {
        total_images,
        sheet_1based: last_sheet + 1,
        sheet_name: sheet_name(rule, last_sheet + 1),
        slot_in_sheet_1based: (total_images - 1) % quota + 1,
        coord,
    })
}

pub fn append_image_to_xlsx(
    rule: &ExcelLayoutRule,
    png_bytes: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
) -> Result<ExcelInsertReport, SnapError> {
    append(
        &rule.xlsx_path,
        Format::Excel,
        png_bytes,
        Shot::new(meta, seq),
        |pkg, shots| render(pkg, rule, shots),
    )
}
