//! In-memory fixtures. Geometry and XML are independent of the auditor and resolve_slot.
use std::collections::BTreeMap;
use std::io::{Cursor, Write};

use zip::write::FileOptions;
use zip::ZipWriter;

const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
pub const WORD: &str = "word/document.xml";
pub const WORD_RELS: &str = "word/_rels/document.xml.rels";
pub const BOOK: &str = "xl/workbook.xml";
pub const BREAK: &str = r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#;

#[derive(Clone, Default)]
pub struct Corpus(pub BTreeMap<String, Vec<u8>>);

impl Corpus {
    fn add(&mut self, path: &str, data: impl Into<Vec<u8>>) {
        assert!(self.0.insert(path.to_owned(), data.into()).is_none());
    }

    fn manifest(&mut self, main: &str) {
        self.add(
            "_rels/.rels",
            relationships(&link(1, "officeDocument", main)),
        );
        let mut types = String::from(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
          <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
          <Default Extension="xml" ContentType="application/xml"/>
          <Default Extension="png" ContentType="image/png"/>"#,
        );
        for name in self.0.keys().filter(|p| p.ends_with(".xml")) {
            let kind = match name.as_str() {
                WORD => "wordprocessingml.document.main",
                BOOK => "spreadsheetml.sheet.main",
                _ if name.starts_with("xl/drawings/") => "drawing",
                _ => "spreadsheetml.worksheet",
            };
            types.push_str(&format!(
                r#"<Override PartName="/{name}" ContentType="application/vnd.openxmlformats-officedocument.{kind}+xml"/>"#
            ));
        }
        types.push_str("</Types>");
        self.add("[Content_Types].xml", types);
    }

    pub fn replace(&self, part: &str, before: &str, after: &str) -> Self {
        let mut changed = self.clone();
        let bytes = changed.0.get_mut(part).unwrap();
        let text = std::str::from_utf8(bytes).unwrap();
        assert!(
            text.contains(before),
            "mutation did not match {part}: {before}"
        );
        *bytes = text.replacen(before, after, 1).into_bytes();
        changed
    }

    pub fn zip(&self) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in &self.0 {
            writer.start_file(name, FileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }
}

fn link(id: usize, kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="rId{id}" Type="{R}/{kind}" Target="{target}"/>"#)
}

fn relationships(links: &str) -> String {
    format!(r#"<Relationships xmlns="{REL}">{links}</Relationships>"#)
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let encoder = png::Encoder::new(&mut bytes, width, height);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![128; (width * height) as usize])
        .unwrap();
    writer.finish().unwrap();
    bytes
}

pub fn word(shots: usize) -> Corpus {
    let mut files = Corpus::default();
    let mut links = String::new();
    let mut body = String::new();
    for page in 0..shots.div_ceil(2) {
        if page > 0 {
            body.push_str(BREAK);
        }
        body.push_str(
            r#"<w:tbl><w:tblPr><w:tblLayout w:type="fixed"/></w:tblPr>
          <w:tblGrid><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/></w:tblGrid><w:tr>"#,
        );
        for id in (2 * page + 1)..=shots.min(2 * page + 2) {
            let (w, h) = if id % 2 == 1 { (4, 2) } else { (2, 4) };
            let (cx, cy) = (w * 200_000, h * 200_000);
            files.add(&format!("word/media/p{id}.png"), png(w, h));
            links.push_str(&link(id, "image", &format!("media/p{id}.png")));
            body.push_str(&format!(r#"
              <w:tc><w:p><w:r><w:drawing><wp:inline>
                <wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="p{id}"/>
                <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
                <pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="p{id}"/><pic:cNvPicPr/></pic:nvPicPr>
                <pic:blipFill><a:blip r:embed="rId{id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>
                <pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
                <a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>
                </a:graphicData></a:graphic>
              </wp:inline></w:drawing></w:r></w:p></w:tc>"#));
        }
        body.push_str("</w:tr></w:tbl>");
    }
    files.add(
        WORD,
        format!(
            r#"<w:document
        xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
        xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
        xmlns:a="{A}" xmlns:r="{R}"><w:body>{body}</w:body></w:document>"#
        ),
    );
    files.add(WORD_RELS, relationships(&links));
    files.manifest(WORD);
    files
}

// (from_col, from_row, to_col, to_row), all zero-based, end exclusive.
pub type Slot = (u32, u32, u32, u32);
pub const GRID: [Slot; 4] = [(1, 1, 4, 5), (4, 1, 7, 5), (1, 5, 4, 9), (4, 5, 7, 9)];

pub fn excel(pages: &[&[Slot]], mode: &str) -> Corpus {
    let mut files = Corpus::default();
    let mut tabs = String::new();
    let mut book_links = String::new();
    for (i, slots) in pages.iter().enumerate() {
        let n = i + 1;
        tabs.push_str(&format!(
            r#"<sheet name="图&amp;片_{n:02}" sheetId="{n}" r:id="rId{n}"/>"#
        ));
        book_links.push_str(&link(n, "worksheet", &format!("worksheets/sheet{n}.xml")));
        files.add(
            &format!("xl/worksheets/sheet{n}.xml"),
            format!(
                r#"
            <worksheet xmlns="{S}" xmlns:r="{R}">
              <sheetData><row r="2"/><row r="10"/></sheetData><drawing r:id="rId1"/>
            </worksheet>"#
            ),
        );
        files.add(
            &format!("xl/worksheets/_rels/sheet{n}.xml.rels"),
            relationships(&link(1, "drawing", &format!("../drawings/drawing{n}.xml"))),
        );
        let mut anchors = String::new();
        let mut image_links = String::new();
        for (j, &(col, row, end_col, end_row)) in slots.iter().enumerate() {
            let id = j + 1;
            let path = format!("media/p{n}_{id}.png");
            files.add(&format!("xl/{path}"), png(4, 2));
            image_links.push_str(&link(id, "image", &format!("../{path}")));
            anchors.push_str(&format!(r#"
              <xdr:twoCellAnchor editAs="{mode}">
                <xdr:from><xdr:col>{col}</xdr:col><xdr:colOff>38100</xdr:colOff>
                  <xdr:row>{row}</xdr:row><xdr:rowOff>38100</xdr:rowOff></xdr:from>
                <xdr:to><xdr:col>{end_col}</xdr:col><xdr:colOff>0</xdr:colOff>
                  <xdr:row>{end_row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to>
                <xdr:pic><xdr:nvPicPr><xdr:cNvPr id="{id}" name="p{id}"/><xdr:cNvPicPr/></xdr:nvPicPr>
                  <xdr:blipFill><a:blip r:embed="rId{id}"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill>
                  <xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr>
                </xdr:pic><xdr:clientData/>
              </xdr:twoCellAnchor>"#));
        }
        files.add(&format!("xl/drawings/drawing{n}.xml"), format!(r#"
            <xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing"
              xmlns:r="{R}" xmlns:a="{A}">{anchors}</xdr:wsDr>"#));
        files.add(
            &format!("xl/drawings/_rels/drawing{n}.xml.rels"),
            relationships(&image_links),
        );
    }
    files.add(
        BOOK,
        format!(r#"<workbook xmlns="{S}" xmlns:r="{R}"><sheets>{tabs}</sheets></workbook>"#),
    );
    files.add("xl/_rels/workbook.xml.rels", relationships(&book_links));
    files.manifest(BOOK);
    files
}
