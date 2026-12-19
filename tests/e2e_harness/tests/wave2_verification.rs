//! Wave 2 exercises real package files and a real loopback listener, without
//! desktop contents, a clipboard, an installed Office client or a web browser.
use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::thread;
use std::time::Duration;

use e2e_harness::audit_xlsx_bytes;
use roxmltree::Document;
use serde_json::{json, Value};
use snap_capture::{encode_png_bytes, ImageEncodeOptions, RgbaFrame};
use snap_office::append_image_to_xlsx;
use snap_tray::{
    default_industrial_config, execute_capture_shot_with_options, studio_server::StudioServer,
    CursorController, OutputProfile, SnapMatrixConfig,
};
use snap_types::{CapturedFrameMeta, OfficeRoutePolicy};
use tempfile::tempdir;
use zip::{write::FileOptions, ZipArchive, ZipWriter};

type Parts = BTreeMap<String, Vec<u8>>;

fn unpack(bytes: &[u8]) -> Parts {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index(i).unwrap();
            let mut payload = Vec::new();
            entry.read_to_end(&mut payload).unwrap();
            (entry.name().to_owned(), payload)
        })
        .collect()
}

fn pack(parts: &Parts) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in parts {
        zip.start_file(name, FileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn xml<'a>(parts: &'a Parts, name: &str) -> Document<'a> {
    Document::parse(std::str::from_utf8(&parts[name]).unwrap()).unwrap()
}

fn combined(dir: &Path) -> OutputProfile {
    let config = default_industrial_config(dir);
    let mut profile = config.profile("word").unwrap();
    profile.word_sink.as_mut().unwrap().route_policy = OfficeRoutePolicy::OfflineOoxmlOnly;
    let mut rule = config.profile("excel").unwrap().excel_sink.unwrap();
    rule.route_policy = OfficeRoutePolicy::OfflineOoxmlOnly;
    rule.sheet_name_template = "Audit_{sheet_seq:02d}".into();
    rule.cell_span = (4, 3);
    rule.inner_margin_px = 4;
    profile.excel_sink = Some(rule);
    profile
}

#[test]
fn ultra_wide_and_tall_excel_pictures_retain_their_ratios() {
    let dir = tempdir().unwrap();
    let rule = combined(dir.path()).excel_sink.unwrap();
    for (seq, width, height) in [(1, 1200, 200), (2, 240, 1200)] {
        let frame = RgbaFrame::new(
            width,
            height,
            96,
            96,
            [16, 90, 127, 255].repeat((width * height) as usize),
        )
        .unwrap();
        let meta = CapturedFrameMeta {
            width_px: width,
            height_px: height,
            dpi_x: 96,
            dpi_y: 96,
            window_title: "Aspect".into(),
            timestamp_hms: "00:00:00".into(),
            date_ymd: "2026-01-01".into(),
        };
        append_image_to_xlsx(&rule, &encode_png_bytes(&frame).unwrap(), &meta, seq).unwrap();
    }
    let bytes = fs::read(&rule.xlsx_path).unwrap();
    let summary = audit_xlsx_bytes(&bytes, &rule, 2).unwrap();
    assert_eq!(summary.anchors, 2);
    assert!(summary.max_aspect_error > 0.0 && summary.max_aspect_error <= 0.005);
    // Break the second picture only, without changing its PNG, span or relationship.
    let mut parts = unpack(&bytes);
    let drawing = "xl/drawings/drawing1.xml";
    let mut text = String::from_utf8(parts[drawing].clone()).unwrap();
    let start = text.rfind("<a:fillRect ").unwrap();
    let end = start + text[start..].find("/>").unwrap() + 2;
    text.replace_range(start..end, r#"<a:fillRect t="0" r="100"/>"#);
    parts.insert(drawing.into(), text.into_bytes());
    let err = audit_xlsx_bytes(&pack(&parts), &rule, 2).unwrap_err();
    assert_eq!(err.part, drawing);
    assert!(err.reason.contains("shot 1: aspect ratio"));
}

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

fn template(main: &str, files: &[(&str, &str, String)]) -> Parts {
    let mut parts = Parts::new();
    let mut types = String::from(
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
    );
    parts.insert("_rels/.rels".into(), format!(r#"<Relationships xmlns="{REL}"><Relationship Id="rId1" Type="{R}/officeDocument" Target="{main}"/></Relationships>"#).into_bytes());
    for (name, kind, text) in files {
        if !kind.is_empty() {
            types.push_str(&format!(r#"<Override PartName="/{name}" ContentType="application/vnd.openxmlformats-officedocument.{kind}+xml"/>"#));
        }
        parts.insert((*name).into(), text.as_bytes().to_vec());
    }
    types.push_str("</Types>");
    parts.insert("[Content_Types].xml".into(), types.into_bytes());
    parts
}

fn assert_images(parts: &Parts, source: &str, relationships: &str, dir: &str, shots: &[Vec<u8>]) {
    let doc = xml(parts, source);
    let rels = xml(parts, relationships);
    let refs: Vec<_> = doc
        .descendants()
        .filter_map(|n| n.attribute((R, "embed")))
        .collect();
    assert_eq!(refs.len(), shots.len());
    for (rid, expected) in refs.into_iter().zip(shots) {
        let rel = rels
            .descendants()
            .find(|n| n.attribute("Id") == Some(rid))
            .unwrap();
        assert_eq!(rel.attribute("Type").unwrap(), format!("{R}/image"));
        let target = rel.attribute("Target").unwrap().trim_start_matches("../");
        assert!(target.starts_with("media/"));
        assert_eq!(&parts[&format!("{dir}/{target}")], expected);
    }
}

#[test]
fn existing_enterprise_templates_retain_their_content_and_six_linked_images() {
    let dir = tempdir().unwrap();
    let profile = combined(dir.path());
    let doc_path = &profile.word_sink.as_ref().unwrap().docx_path;
    let book_path = &profile.excel_sink.as_ref().unwrap().xlsx_path;
    let cover = r#"<w:p><w:pPr><w:pStyle w:val="Cover"/></w:pPr><w:r><w:t>Release verification dossier</w:t></w:r></w:p>"#;
    let word = template(
        "word/document.xml",
        &[
            (
                "word/document.xml",
                "wordprocessingml.document.main",
                format!(
                    r#"<w:document xmlns:w="{W}"><w:body>{cover}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:body></w:document>"#
                ),
            ),
            (
                "word/styles.xml",
                "wordprocessingml.styles",
                format!(
                    r#"<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:styleId="Cover"><w:name w:val="Cover title"/><w:rPr><w:b/><w:sz w:val="42"/></w:rPr></w:style></w:styles>"#
                ),
            ),
            (
                "word/_rels/document.xml.rels",
                "",
                format!(
                    r#"<Relationships xmlns="{REL}"><Relationship Id="style" Type="{R}/styles" Target="styles.xml"/></Relationships>"#
                ),
            ),
        ],
    );
    let headers = r#"<row r="1"><c r="A1" t="s"><v>1</v></c><c r="B1" t="s"><v>2</v></c></row>"#;
    let excel = template(
        "xl/workbook.xml",
        &[
            (
                "xl/workbook.xml",
                "spreadsheetml.sheet.main",
                format!(
                    r#"<workbook xmlns="{S}" xmlns:r="{R}"><sheets><sheet name="Summary" sheetId="1" r:id="s1"/><sheet name="Audit_01" sheetId="2" r:id="s2"/></sheets></workbook>"#
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                "",
                format!(
                    r#"<Relationships xmlns="{REL}"><Relationship Id="s1" Type="{R}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="s2" Type="{R}/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="strings" Type="{R}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
                ),
            ),
            (
                "xl/sharedStrings.xml",
                "spreadsheetml.sharedStrings",
                format!(
                    r#"<sst xmlns="{S}" count="3" uniqueCount="3"><si><t>Quarterly audit</t></si><si><t>Test ID</t></si><si><t>Evidence</t></si></sst>"#
                ),
            ),
            (
                "xl/worksheets/sheet1.xml",
                "spreadsheetml.worksheet",
                format!(
                    r#"<worksheet xmlns="{S}"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData></worksheet>"#
                ),
            ),
            (
                "xl/worksheets/sheet2.xml",
                "spreadsheetml.worksheet",
                format!(r#"<worksheet xmlns="{S}"><sheetData>{headers}</sheetData></worksheet>"#),
            ),
        ],
    );
    fs::write(doc_path, pack(&word)).unwrap();
    fs::write(book_path, pack(&excel)).unwrap();
    let mut cursor = CursorController::default();
    let mut images = Vec::new();
    for i in 1..=6 {
        let shot = execute_capture_shot_with_options(
            &profile,
            &mut cursor,
            None,
            Some((120 + i, 80)),
            "Audit",
            false,
            ImageEncodeOptions::default(),
            false,
        )
        .unwrap();
        images.push(fs::read(shot.saved_file.unwrap()).unwrap());
    }
    assert_eq!(
        (cursor.next_seq, cursor.word_index, cursor.excel_index),
        (7, 6, 6)
    );
    let doc = unpack(&fs::read(doc_path).unwrap());
    let book = unpack(&fs::read(book_path).unwrap());
    assert_eq!(doc["word/styles.xml"], word["word/styles.xml"]);
    let body = std::str::from_utf8(&doc["word/document.xml"]).unwrap();
    assert_eq!(body.matches(cover).count(), 1);
    assert!(body.find(cover).unwrap() < body.find("<w:tbl>").unwrap());
    assert!(xml(&doc, "word/_rels/document.xml.rels")
        .descendants()
        .any(|n| n.attribute("Target") == Some("styles.xml")));
    for name in ["xl/worksheets/sheet1.xml", "xl/sharedStrings.xml"] {
        assert_eq!(book[name], excel[name]);
    }
    let workbook = xml(&book, "xl/workbook.xml");
    let tabs: Vec<_> = workbook
        .descendants()
        .filter(|n| n.has_tag_name((S, "sheet")))
        .map(|n| {
            (
                n.attribute("name").unwrap(),
                n.attribute((R, "id")).unwrap(),
            )
        })
        .collect();
    assert_eq!(tabs, [("Summary", "s1"), ("Audit_01", "s2")]);
    let rels = xml(&book, "xl/_rels/workbook.xml.rels");
    for (id, target) in [
        ("s1", "worksheets/sheet1.xml"),
        ("s2", "worksheets/sheet2.xml"),
        ("strings", "sharedStrings.xml"),
    ] {
        assert!(rels
            .descendants()
            .any(|n| n.attribute("Id") == Some(id) && n.attribute("Target") == Some(target)));
    }
    let sheet = "xl/worksheets/sheet2.xml";
    assert_eq!(
        std::str::from_utf8(&book[sheet])
            .unwrap()
            .matches(headers)
            .count(),
        1
    );
    let sheet_doc = xml(&book, sheet);
    let drawing_id = sheet_doc
        .descendants()
        .find(|n| n.has_tag_name((S, "drawing")))
        .unwrap()
        .attribute((R, "id"))
        .unwrap();
    assert!(xml(&book, "xl/worksheets/_rels/sheet2.xml.rels")
        .descendants()
        .any(|n| n.attribute("Id") == Some(drawing_id)
            && n.attribute("Target") == Some("../drawings/drawing1.xml")));
    assert_images(
        &doc,
        "word/document.xml",
        "word/_rels/document.xml.rels",
        "word",
        &images,
    );
    assert_images(
        &book,
        "xl/drawings/drawing1.xml",
        "xl/drawings/_rels/drawing1.xml.rels",
        "xl",
        &images,
    );
}

#[test]
fn opaque_gradient_shrinks_to_1200_by_800_rgb_in_both_packages() {
    let dir = tempdir().unwrap();
    let profile = combined(dir.path());
    let mut raw = profile.clone();
    raw.word_sink = None;
    raw.excel_sink = None;
    let capture = |p: &OutputProfile, opts| {
        execute_capture_shot_with_options(
            p,
            &mut CursorController::default(),
            None,
            Some((2400, 1600)),
            "Gradient",
            false,
            opts,
            false,
        )
        .unwrap()
    };
    let original = capture(
        &raw,
        ImageEncodeOptions {
            strip_opaque_alpha_rgb24: false,
            max_long_edge_px: None,
        },
    );
    let baseline = fs::read(original.saved_file.unwrap()).unwrap();
    assert_eq!(&baseline[24..26], &[8, 6]);
    let shot = capture(
        &profile,
        ImageEncodeOptions {
            strip_opaque_alpha_rgb24: true,
            max_long_edge_px: Some(1200),
        },
    );
    assert_eq!((shot.meta.width_px, shot.meta.height_px), (1200, 800));
    let saved = fs::read(shot.saved_file.unwrap()).unwrap();
    let doc = unpack(&fs::read(profile.word_sink.unwrap().docx_path).unwrap());
    let book = unpack(&fs::read(profile.excel_sink.unwrap().xlsx_path).unwrap());
    for png in [
        &doc["word/media/snap_0001.png"],
        &book["xl/media/snap_0001.png"],
    ] {
        assert_eq!(png, &saved);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[24..26], &[8, 2]);
        let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
        assert_eq!((reader.info().width, reader.info().height), (1200, 800));
        reader.finish().unwrap();
        assert!(
            png.len() * 2 < baseline.len(),
            "RGB {} vs RGBA {}",
            png.len(),
            baseline.len()
        );
    }
}

fn http(
    addr: SocketAddr,
    method: &str,
    route: &str,
    token: Option<&str>,
    body: &str,
    expected: u16,
) -> String {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let auth = token.map_or(String::new(), |t| format!("X-SnapMatrix-Token: {t}\r\n"));
    write!(stream,"{method} {route} HTTP/1.1\r\nHost: {addr}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.starts_with(&format!("HTTP/1.1 {expected} ")),
        "{headers}"
    );
    assert!(headers.contains("Cache-Control: no-store"));
    assert!(headers.contains(&format!("Content-Length: {}", body.len())));
    if route.starts_with("/?") && expected == 200 {
        assert!(headers.contains("text/html; charset=utf-8"));
    }
    body.into()
}

#[test]
fn loopback_studio_authenticates_and_persists_only_valid_edits() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let cursor = dir.path().join("cursor.json");
    let config = default_industrial_config(dir.path());
    config.save(&path).unwrap();
    let server = StudioServer::bind(&path, Some(&cursor), 0).unwrap();
    let addr = server.local_addr().unwrap();
    assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
    let token = server.token().to_owned();
    assert_eq!(token.len(), 32);
    let worker = thread::spawn(move || server.serve().unwrap());
    let api = |method, route, body: &str, code| -> Value {
        serde_json::from_str(&http(addr, method, route, Some(&token), body, code)).unwrap()
    };
    let page = http(addr, "GET", &format!("/?token={token}"), None, "", 200);
    assert!(page.contains(&format!(r#""apiToken":"{token}""#)));
    assert!(!page.contains("/*STUDIO_DATA*/"));
    http(addr, "GET", "/?token=bad", None, "", 403);
    http(addr, "GET", "/api/state", None, "", 403);
    let state = api("GET", "/api/state", "", 200);
    assert_eq!(state["config"], json!(config));
    assert_eq!(state["cursor"]["next_seq"], 1);
    let mut edits = state["config"].clone();
    let profiles = &mut edits["profiles"];
    profiles[2]["word_sink"]["grid_rows_per_page"] = json!(3);
    profiles[2]["word_sink"]["grid_cols_per_page"] = json!(2);
    profiles[3]["excel_sink"]["max_images_per_sheet"] = json!(12);
    let body = edits.to_string();
    http(addr, "POST", "/api/config", None, &body, 403);
    assert_eq!(SnapMatrixConfig::load(&path).unwrap(), config);
    let reply = api("POST", "/api/config", &body, 200);
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["config"], edits);
    assert_eq!(reply["previews"][3]["cells"].as_array().unwrap().len(), 12);
    assert_eq!(json!(SnapMatrixConfig::load(&path).unwrap()), edits);
    let checkpoint = fs::read(&path).unwrap();
    for (key, value) in [
        ("/profiles/1/hotkey", json!("shift+Control+w")),
        ("/profiles/3/excel_sink/start_cell", json!("A0")),
        ("/profiles/3/excel_sink/cell_span", json!([4, 0])),
        ("/profiles/2/word_sink/grid_rows_per_page", json!(0)),
        ("/image_optimization/max_long_edge_px", json!(0)),
    ] {
        let mut bad = edits.clone();
        *bad.pointer_mut(key).unwrap() = value;
        let error = api("POST", "/api/config", &bad.to_string(), 400);
        assert_eq!(error["ok"], false);
        assert!(error["error"].is_string());
        assert_eq!(fs::read(&path).unwrap(), checkpoint);
    }
    assert_eq!(api("POST", "/api/config", "{", 400)["ok"], false);
    for (action, word, excel) in [
        ("skip-word", 1, 0),
        ("next-page", 6, 0),
        ("skip-excel", 6, 1),
        ("next-sheet", 6, 12),
        ("reset", 0, 0),
    ] {
        let result = api(
            "POST",
            "/api/cursor",
            &json!({"action":action}).to_string(),
            200,
        );
        let saved = CursorController::load(&cursor).unwrap();
        assert_eq!((saved.word_index, saved.excel_index), (word, excel));
        assert_eq!(result["cursor"], json!(saved));
        assert_eq!(result["badge"], api("GET", "/api/state", "", 200)["badge"]);
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    http(addr, "POST", "/api/shutdown", Some("invalid"), "{}", 403);
    assert_eq!(api("POST", "/api/shutdown", "{}", 200)["ok"], true);
    worker.join().unwrap();
}
