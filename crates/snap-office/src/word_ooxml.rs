//! A4 fixed tables. Margins use top, right, bottom, left order (millimetres).
use std::fmt::Write;

use roxmltree::Node;
use snap_types::{CapturedFrameMeta, PageOrientation, SnapError, WordLayoutRule};

use crate::ooxml::{child, declare, insert, parse, Relationships, WORD as W};
use crate::package::{append, error, xml, Package, Shot, DRAW, REL};

use crate::{InsertLocation, OfficeTarget};

const DOCUMENT: &str = "word/document.xml";
const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const PAGE_BREAK: &str = r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#;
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
        let rows = u32::from(rule.grid_rows_per_page);
        let cols = u32::from(rule.grid_cols_per_page);
        if rows == 0 || cols == 0 {
            return Err(error("Word rows and columns must be positive"));
        }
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

    // Keep the cover's page settings and header/footer references intact.
    // A template with less usable space than the requested A4 layout bounds
    // both the fixed table and the picture inside each cell (635 EMU/twip).
    fn fit_section(&mut self, section: Node<'_, '_>, caption: bool) -> Result<(), SnapError> {
        let size = section.children().find(|n| n.has_tag_name((W, "pgSz")));
        let margins = section.children().find(|n| n.has_tag_name((W, "pgMar")));
        let twips = |node: Option<Node<'_, '_>>, name: &str, default: u32| {
            node.and_then(|n| n.attribute((W, name)))
                .and_then(|s| s.parse::<i32>().ok())
                .map_or(default, i32::unsigned_abs)
        };
        let [top, right, bottom, left] = self.margins;
        let width = twips(size, "w", self.page[0])
            .saturating_sub(twips(margins, "left", left))
            .saturating_sub(twips(margins, "right", right))
            .saturating_sub(twips(margins, "gutter", 0));
        let height = twips(size, "h", self.page[1])
            .saturating_sub(twips(margins, "top", top))
            .saturating_sub(twips(margins, "bottom", bottom));
        let row_height = height.saturating_sub(2) / self.rows;
        let caption_height = if caption { dxa(CAPTION_MM) } else { 0 };
        if width / self.cols <= 2 * self.pad || row_height <= 2 * self.pad + caption_height {
            return Err(error("Word grid exceeds the template section"));
        }
        if width < self.table_width {
            self.table_width = width;
            self.image_box[0] = f64::from(width / self.cols - 2 * self.pad) * 635.;
        }
        if row_height < self.row_height {
            self.row_height = row_height;
            self.image_box[1] = f64::from(row_height - 2 * self.pad - caption_height) * 635.;
        }
        Ok(())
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

    fn start_table(&self, body: &mut String, page: u32) {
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

fn picture(
    body: &mut String,
    shot: &Shot,
    id: usize,
    rid: &str,
    media: &str,
    (cx, cy): (u64, u64),
    caption: Option<&str>,
) {
    let title = xml(&shot.title);
    let tag = shot.tag();
    let line = cy.div_ceil(635);
    write!(body,r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="{line}" w:lineRule="exact"/><w:jc w:val="center"/></w:pPr><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="Snap {id}" descr="{title}" title="{tag}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="{media}" descr="{title}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#).unwrap();
    if let Some(template) = caption {
        let text = xml(&shot.expand(template));
        write!(body,r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="280" w:lineRule="exact"/><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#).unwrap();
    }
}

pub(crate) fn render(
    pkg: &mut Package<'_>,
    rule: &WordLayoutRule,
    shots: &[Shot],
    current: usize,
) -> Result<WordInsertReport, SnapError> {
    let mut grid = Grid::new(rule)?;
    let base = pkg
        .template_xml(DOCUMENT)?
        .unwrap_or_else(|| format!(r#"<w:document xmlns:w="{W}"><w:body/></w:document>"#));
    let base = declare(
        base,
        &[("w", W), ("r", REL), ("a", DRAW), ("wp", WP), ("pic", PIC)],
    )?;
    let doc = parse(&base, W, "document")?;
    let template_body = child(doc.root_element(), "body")?;
    let section = template_body
        .children()
        .find(|n| n.has_tag_name((W, "sectPr")));
    if let Some(section) = section {
        grid.fit_section(section, rule.caption_template.is_some())?;
    }
    // An empty starter paragraph in a blank DOCX is not a cover page.
    let mut content = template_body
        .children()
        .filter(|n| n.is_element() && Some(*n) != section);
    let first = content.next();
    let placeholder =
        first.filter(|n| n.has_tag_name((W, "p")) && !n.has_children() && content.next().is_none());
    let has_cover = first.is_some() && placeholder.is_none();
    let first_id = template_body
        .descendants()
        .filter(|n| n.has_tag_name("docPr") || n.has_tag_name("cNvPr"))
        .filter_map(|n| n.attribute("id")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0) as usize;
    let mut rels = Relationships::load(pkg, DOCUMENT)?;
    if !pkg.adopted() {
        rels.add("rStyles", &format!("{REL}/styles"), "styles.xml");
        pkg.content_type("word/styles.xml", "wordprocessingml.styles+xml");
        pkg.xml("word/styles.xml",&format!(r#"<w:styles xmlns:w="{W}"><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="2"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:before="0" w:after="0" w:line="1" w:lineRule="exact"/></w:pPr></w:pPrDefault></w:docDefaults></w:styles>"#))?;
    }
    let mut body = String::new();
    let slots = rule.slots_per_page();
    // Emit one physical table per populated logical page. Media ordinals
    // stay contiguous even across a jump of many pages.
    let mut index = 0;
    while index < shots.len() {
        let page = shots[index].logical_slot / slots;
        if index != 0 || has_cover {
            body.push_str(PAGE_BREAK);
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
                let slot = row * grid.cols + col;
                if let Some(shot) = shots
                    .get(index)
                    .filter(|s| s.logical_slot / slots == page && s.logical_slot % slots == slot)
                {
                    index += 1;
                    let ordinal = index;
                    let id = first_id
                        .checked_add(ordinal)
                        .filter(|n| u32::try_from(*n).is_ok())
                        .ok_or_else(|| error("Word drawing ID exhausted"))?;
                    let media = pkg.media_name(ordinal);
                    let rid = rels.add(
                        &format!("rIdSnap{ordinal}"),
                        &format!("{REL}/image"),
                        &format!("media/{media}"),
                    );
                    let extent = grid.extent(shot)?;
                    picture(
                        &mut body,
                        shot,
                        id,
                        &rid,
                        &media,
                        extent,
                        rule.caption_template.as_deref(),
                    );
                } else {
                    body.push_str("<w:p/>");
                }
                body.push_str("</w:tc>");
            }
            body.push_str("</w:tr>");
        }
        body.push_str("</w:tbl>");
    }
    // Leave the original body prefix and final section (including header
    // and footer references) in place. The template's default paragraph
    // spacing must not push the final empty paragraph onto a blank page.
    body.push_str(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="1" w:lineRule="exact"/></w:pPr></w:p>"#);
    if section.is_none() {
        let [w, h] = grid.page;
        let [t, r, b, l] = grid.margins;
        let orient = if w > h { "landscape" } else { "portrait" };
        write!(body,r#"<w:sectPr><w:pgSz w:w="{w}" w:h="{h}" w:orient="{orient}"/><w:pgMar w:top="{t}" w:right="{r}" w:bottom="{b}" w:left="{l}" w:header="0" w:footer="0" w:gutter="0"/></w:sectPr>"#).unwrap();
    }
    let document = if let Some(empty) = placeholder {
        let mut source = base.clone();
        source.replace_range(empty.range(), &body);
        source
    } else {
        insert(template_body, &body, &["sectPr"])
    };
    pkg.xml(DOCUMENT, &document)?;
    rels.write(pkg)?;
    let total_images = u32::try_from(shots.len()).map_err(error)?;
    let shot = &shots[current];
    let (cx_emu, cy_emu) = grid.extent(shot)?;
    Ok(WordInsertReport {
        total_images,
        page_1based: shot.logical_slot / slots + 1,
        slot_in_page_1based: shot.logical_slot % slots + 1,
        cx_emu,
        cy_emu,
    })
}

/// Lay out all shots after the original template body, if present.
pub fn append_image_to_docx(
    rule: &WordLayoutRule,
    png_bytes: &[u8],
    meta: &CapturedFrameMeta,
    seq: u32,
) -> Result<WordInsertReport, SnapError> {
    match append(
        OfficeTarget::Word(rule),
        None,
        Some(png_bytes),
        Shot::new(meta, seq),
    )?
    .location
    {
        InsertLocation::Word(r) => Ok(r),
        _ => unreachable!(),
    }
}
