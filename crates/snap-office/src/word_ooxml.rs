//! A4 fixed tables. Margins use top, right, bottom, left order (millimetres).
use std::fmt::Write;

use snap_types::{CapturedFrameMeta, PageOrientation, SnapError, WordLayoutRule};

use crate::package::{append, error, xml, Format, Package, Shot, DRAW, REL, RELS, TYPES};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const CAPTION_MM: f64 = 6.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordInsertReport {
    pub total_images: u32,
    pub page_1based: u32,
    pub slot_in_page_1based: u32,
    pub cx_emu: u64,
    pub cy_emu: u64,
}

fn dxa(mm: f64) -> u32 {
    (mm * 1440.0 / 25.4).round() as u32
}

pub(crate) struct Grid {
    pub rows: u32,
    pub cols: u32,
    pub page: [u32; 2],
    pub margins: [u32; 4],
    pub pad: u32,
    pub table_width: u32,
    pub row_height: u32,
    image_box: [f64; 2],
}

impl Grid {
    pub fn new(rule: &WordLayoutRule) -> Result<Self, SnapError> {
        let (width, height) = match rule.orientation {
            PageOrientation::PortraitA4 => (210., 297.),
            PageOrientation::LandscapeA4 => (297., 210.),
        };
        let (t, r, b, l) = rule.page_margins_mm;
        let [top, right, bottom, left] = [t, r, b, l].map(f64::from);
        let pad = f64::from(rule.cell_padding_mm);
        if [top, right, bottom, left, pad]
            .iter()
            .any(|v| !v.is_finite() || *v < 0.)
        {
            return Err(error("Invalid Word margins or padding"));
        }
        let rows = u32::from(rule.grid_rows_per_page.max(1));
        let cols = u32::from(rule.grid_cols_per_page.max(1));
        let caption = if rule.caption_template.is_some() {
            CAPTION_MM
        } else {
            0.
        };
        let inner_w = (width - left - right) / f64::from(cols) - 2. * pad;
        let inner_h = (height - top - bottom) / f64::from(rows) - 2. * pad - caption;
        if inner_w <= 0. || inner_h <= 0. || cols > 63 {
            return Err(error(
                "Word grid exceeds the available page or column limit",
            ));
        }
        let margins = [top, right, bottom, left].map(dxa);
        let page = [width, height].map(dxa);
        let table_width = page[0].saturating_sub(margins[1] + margins[3]);
        // Leave room for Word's mandatory trailing paragraph and the break run.
        let row_height = page[1].saturating_sub(margins[0] + margins[2] + 2) / rows;
        if row_height <= 2 * dxa(pad) + dxa(caption) || table_width / cols <= 2 * dxa(pad) {
            return Err(error("Word grid rounds to an empty image slot"));
        }
        Ok(Self {
            rows,
            cols,
            page,
            margins,
            pad: dxa(pad),
            table_width,
            row_height,
            image_box: [inner_w * 36000., inner_h * 36000.],
        })
    }

    pub fn extent(&self, shot: &Shot) -> Result<(u64, u64), SnapError> {
        let (w, h) = (f64::from(shot.width), f64::from(shot.height));
        if w == 0. || h == 0. {
            return Err(error("Invalid image dimensions"));
        }
        let scale = (self.image_box[0] / w).min(self.image_box[1] / h);
        Ok((
            (w * scale).round().max(1.) as u64,
            (h * scale).round().max(1.) as u64,
        ))
    }

    fn col_width(&self, col: u32) -> u32 {
        self.table_width / self.cols + u32::from(col < self.table_width % self.cols)
    }

    fn start_table(&self, body: &mut String, page: usize) {
        write!(body,r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/><w:jc w:val="center"/><w:tblBorders>"#,self.table_width).unwrap();
        for edge in ["top", "left", "bottom", "right", "insideH", "insideV"] {
            write!(body, r#"<w:{edge} w:val="nil"/>"#).unwrap();
        }
        body.push_str(r#"</w:tblBorders><w:tblLayout w:type="fixed"/><w:tblCellMar>"#);
        for side in ["top", "left", "bottom", "right"] {
            // Word adds vertical cell margins to exact row heights. Contain
            // already reserves this space, and vAlign centers the content.
            let pad = if matches!(side, "left" | "right") {
                self.pad
            } else {
                0
            };
            write!(body, r#"<w:{side} w:w="{pad}" w:type="dxa"/>"#).unwrap();
        }
        write!(
            body,
            r#"</w:tblCellMar><w:tblCaption w:val="SnapMatrix {page}"/></w:tblPr><w:tblGrid>"#
        )
        .unwrap();
        for col in 0..self.cols {
            write!(body, r#"<w:gridCol w:w="{}"/>"#, self.col_width(col)).unwrap();
        }
        body.push_str("</w:tblGrid>");
    }
}

fn picture(body: &mut String, shot: &Shot, id: usize, (cx, cy): (u64, u64), caption: Option<&str>) {
    let title = xml(&shot.title);
    let line = cy.div_ceil(635);
    write!(body,r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="{line}" w:lineRule="exact"/><w:jc w:val="center"/></w:pPr><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="Snap {id}" descr="{title}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="snap_{id:04}.png" descr="{title}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId{id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#).unwrap();
    if let Some(template) = caption {
        let text = xml(&shot.expand(template));
        write!(body,r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="280" w:lineRule="exact"/><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#).unwrap();
    }
}

fn render(
    pkg: &mut Package<'_>,
    rule: &WordLayoutRule,
    grid: &Grid,
    shots: &[Shot],
) -> Result<WordInsertReport, SnapError> {
    let mut body = format!(
        r#"<w:document xmlns:w="{W}" xmlns:r="{REL}" xmlns:a="{DRAW}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>"#
    );
    let mut rels =
        format!(r#"{RELS}<Relationship Id="rStyles" Type="{REL}/styles" Target="styles.xml"/>"#);
    let slots = rule.slots_per_page();
    let mut last = (0, 0);
    for (page, chunk) in shots.chunks(slots as usize).enumerate() {
        if page != 0 {
            body.push_str(r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#);
        }
        grid.start_table(&mut body, page + 1);
        for row in 0..grid.rows {
            write!(
                body,
                r#"<w:tr><w:trPr><w:cantSplit/><w:trHeight w:val="{}" w:hRule="exact"/></w:trPr>"#,
                grid.row_height
            )
            .unwrap();
            for col in 0..grid.cols {
                write!(body,r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/><w:vAlign w:val="center"/></w:tcPr>"#,grid.col_width(col)).unwrap();
                let slot = (row * grid.cols + col) as usize;
                if let Some(shot) = chunk.get(slot) {
                    let id = page * slots as usize + slot + 1;
                    last = grid.extent(shot)?;
                    picture(&mut body, shot, id, last, rule.caption_template.as_deref());
                    write!(rels,r#"<Relationship Id="rId{id}" Type="{REL}/image" Target="media/snap_{id:04}.png"/>"#).unwrap();
                } else {
                    body.push_str("<w:p/>");
                }
                body.push_str("</w:tc>");
            }
            body.push_str("</w:tr>");
        }
        body.push_str("</w:tbl>");
    }
    let [w, h] = grid.page;
    let [t, r, b, l] = grid.margins;
    let orient = if w > h { "landscape" } else { "portrait" };
    write!(body,r#"<w:p/><w:sectPr><w:pgSz w:w="{w}" w:h="{h}" w:orient="{orient}"/><w:pgMar w:top="{t}" w:right="{r}" w:bottom="{b}" w:left="{l}" w:header="0" w:footer="0" w:gutter="0"/></w:sectPr></w:body></w:document>"#).unwrap();
    rels.push_str("</Relationships>");
    pkg.xml("[Content_Types].xml",&format!(r#"{TYPES}<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#))?;
    pkg.xml("word/document.xml", &body)?;
    pkg.xml("word/_rels/document.xml.rels", &rels)?;
    pkg.xml("word/styles.xml",&format!(r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="2"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:before="0" w:after="0" w:line="1" w:lineRule="exact"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#))?;
    let total_images = u32::try_from(shots.len()).map_err(error)?;
    Ok(WordInsertReport {
        total_images,
        page_1based: (total_images - 1) / slots + 1,
        slot_in_page_1based: (total_images - 1) % slots + 1,
        cx_emu: last.0,
        cy_emu: last.1,
    })
}

/// Rebuild a SnapMatrix-only document using the current layout for all shots.
pub fn append_image_to_docx(
    rule: &WordLayoutRule,
    png_bytes: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
) -> Result<WordInsertReport, SnapError> {
    let grid = Grid::new(rule)?;
    append(
        &rule.docx_path,
        Format::Word,
        png_bytes,
        Shot::new(meta, seq),
        |pkg, shots| render(pkg, rule, &grid, shots),
    )
}
