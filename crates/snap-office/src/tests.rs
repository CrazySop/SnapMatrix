use snap_types::{
    AnchorMode, CaptureMode, CapturedFrameMeta, CellCoord, CompanionCellRule, ConflictPolicy,
    ExcelStepPolicy, OfficeRoutePolicy, PageOrientation,
};
use std::path::Path;
mod phase2;
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 16, 0, 0, 0, 9, 8, 2, 0,
    0, 0, 180, 72, 59, 101, 0, 0, 0, 20, 73, 68, 65, 84, 120, 156, 99, 208, 45, 222, 66, 18, 98,
    24, 213, 48, 40, 52, 0, 0, 122, 5, 191, 65, 115, 221, 110, 249, 0, 0, 0, 0, 73, 69, 78, 68,
    174, 66, 96, 130,
];
const TALL: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 9, 0, 0, 0, 16, 8, 2, 0,
    0, 0, 75, 42, 194, 20, 0, 0, 0, 19, 73, 68, 65, 84, 120, 156, 99, 208, 45, 222, 130, 11, 49,
    140, 202, 13, 122, 57, 0, 23, 153, 191, 65, 236, 120, 66, 61, 0, 0, 0, 0, 73, 69, 78, 68, 174,
    66, 96, 130,
];
const MODE: CaptureMode = CaptureMode::ActiveWindowShadowless;

fn meta() -> CapturedFrameMeta {
    CapturedFrameMeta {
        width_px: 16,
        height_px: 9,
        dpi_x: 144,
        dpi_y: 144,
        window_title: "图 & <A> \"B\"".into(),
        timestamp_hms: "12:34:56".into(),
        date_ymd: "2026-12-19".into(),
    }
}

fn naming(dir: &Path) -> FileNamingRule {
    FileNamingRule {
        target_dir: dir.into(),
        project_prefix: "Audit".into(),
        pattern: "{proj}_{seq:04d}.png".into(),
        seq_start: 1,
        seq_padding: 3,
        conflict: ConflictPolicy::AutoIncrement,
    }
}

fn word(dir: &Path) -> WordLayoutRule {
    WordLayoutRule {
        docx_path: dir.join("audit.docx"),
        grid_rows_per_page: 2,
        grid_cols_per_page: 2,
        orientation: PageOrientation::PortraitA4,
        page_margins_mm: (10., 10., 10., 10.),
        cell_padding_mm: 2.,
        caption_template: Some("{seq} {win} {date} {time} {WxH}".into()),
        route_policy: OfficeRoutePolicy::AutoDualProbeRot,
    }
}

fn excel(dir: &Path) -> ExcelLayoutRule {
    ExcelLayoutRule {
        xlsx_path: dir.join("audit.xlsx"),
        sheet_name_template: "Audit_{sheet_seq:02d}".into(),
        max_images_per_sheet: 4,
        start_cell: CellCoord { row: 1, col: 1 },
        step_policy: ExcelStepPolicy::Grid {
            grid_cols: 2,
            row_step: 5,
            col_step: 4,
        },
        cell_span: (4, 3),
        inner_margin_px: 4,
        anchor_mode: AnchorMode::TwoCellMoveAndSize,
        companion_writes: vec![
            CompanionCellRule {
                row_offset: 4,
                col_offset: 0,
                value_template: "{date} {time} {WxH}".into(),
            },
            CompanionCellRule {
                row_offset: 0,
                col_offset: 3,
                value_template: "{win}".into(),
            },
            CompanionCellRule {
                row_offset: 0,
                col_offset: -1,
                value_template: "{seq}".into(),
            },
        ],
        route_policy: OfficeRoutePolicy::AutoDualProbeRot,
    }
}

use super::*;
use snap_types::OutputProfile;
use std::fs::{self, File};
use std::io::{Read, Write};
use tempfile::tempdir;
use zip::{ZipArchive, ZipWriter};

fn read(path: &Path, part: &str) -> String {
    let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
    let mut text = String::new();
    zip.by_name(part)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

fn check_media(path: &Path, dir: &str, n: usize) {
    let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
    assert_eq!(zip.file_names().filter(|s| s.starts_with(dir)).count(), n);
    for i in 1..=n {
        let mut image = vec![];
        zip.by_name(&format!("{dir}snap_{i:04}.png"))
            .unwrap()
            .read_to_end(&mut image)
            .unwrap();
        assert_eq!(image, if i == 2 { TALL } else { PNG });
    }
}

#[test]
fn naming_tokens_are_safe_and_not_recursive() {
    let mut rule = naming(Path::new("."));
    rule.pattern = "{proj}_{date}_{time}_{seq}_{seq:04d}_{win:4}_{mode}_{WxH}.png".into();
    let mut m = meta();
    m.window_title = "★/AB?CD".into();
    m.timestamp_hms = "12:34:56.321".into();
    assert_eq!(
        expand_filename(&rule, &m, MODE, 9),
        "Audit_20261219_123456_009_0009_★_AB_ActiveWindowShadowless_16x9.png"
    );
    rule.pattern = "{win}.png".into();
    m.window_title = "{seq}".into();
    assert_eq!(expand_filename(&rule, &m, MODE, 9), "{seq}.png");
}

#[test]
fn reserved_names_and_trailing_dots_are_guarded() {
    let mut rule = naming(Path::new("."));
    for base in [
        "CON", "con", "Prn", "aux", "Nul", "cOm1", "COM9", "Lpt1", "LPT9",
    ] {
        rule.pattern = format!("{base}.raw.png. . ");
        assert_eq!(
            expand_filename(&rule, &meta(), MODE, 1),
            format!("_{base}.raw.png")
        );
    }
    rule.pattern = "COM10... ".into();
    assert_eq!(expand_filename(&rule, &meta(), MODE, 1), "COM10");
    rule.pattern = r"..\..\NUL:bad.png".into();
    assert_eq!(
        Path::new(&expand_filename(&rule, &meta(), MODE, 1))
            .components()
            .count(),
        1
    );
}

#[test]
fn continuation_ignores_unrelated_numbers_and_directories() {
    let dir = tempdir().unwrap();
    let mut rule = naming(dir.path());
    rule.pattern = "{proj}_{date:YYYYMMDD}_{time:HHmmss}_{seq:04d}_{win}_{WxH}.png".into();
    assert_eq!(discover_next_sequence(&rule), 1);
    let m = meta();
    for seq in [1, 10, 9, 10004] {
        write_capture(&rule, PNG, &m, MODE, seq).unwrap();
    }
    fs::create_dir(dir.path().join(expand_filename(&rule, &m, MODE, 99998))).unwrap();
    fs::write(
        dir.path().join("Other_20261219_123456_99999_XXX_16x9.png"),
        PNG,
    )
    .unwrap();
    assert_eq!(discover_next_sequence(&rule), 10005);
    assert!(expand_filename(&rule, &m, MODE, 9) < expand_filename(&rule, &m, MODE, 10));
}

#[test]
fn conflict_policies_preserve_or_replace_atomically() {
    let dir = tempdir().unwrap();
    let mut r = naming(dir.path());
    let first = write_capture(&r, b"old", &meta(), MODE, 1).unwrap();
    let second = write_capture(&r, b"other", &meta(), MODE, 1).unwrap();
    assert_eq!(second.seq, 2);
    assert_eq!(fs::read(&first.path).unwrap(), b"old");
    r.conflict = ConflictPolicy::TimestampSuffix;
    let third = write_capture(&r, b"third", &meta(), MODE, 1).unwrap();
    let fourth = write_capture(&r, b"fourth", &meta(), MODE, 1).unwrap();
    assert!(third.path.ends_with("Audit_0001_20261219_123456.png"));
    assert_ne!(third.path, fourth.path);
    assert_eq!(discover_next_sequence(&r), 3);
    r.conflict = ConflictPolicy::OverwriteTarget;
    assert_eq!(write_capture(&r, b"new", &meta(), MODE, 1).unwrap(), first);
    assert_eq!(fs::read(first.path).unwrap(), b"new");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
}

#[test]
fn constant_template_can_increment_and_restart() {
    let dir = tempdir().unwrap();
    let mut r = naming(dir.path());
    r.pattern = "test.png".into();
    write_capture(&r, PNG, &meta(), MODE, 1).unwrap();
    let report = write_capture(&r, TALL, &meta(), MODE, 1).unwrap();
    assert!(report.path.ends_with("test_002.png"));
    assert_eq!(discover_next_sequence(&r), 3);
    let resumed = write_capture(&r, PNG, &meta(), MODE, discover_next_sequence(&r)).unwrap();
    assert!(resumed.path.ends_with("test_003.png"));
}

#[test]
fn desktop_word_uses_a_local_manifest_and_does_not_double_count_vertical_padding() {
    let dir = tempdir().unwrap();
    let r = word(dir.path());
    append_image_to_docx(&r, PNG, &meta(), 1).unwrap();
    let rels = read(&r.docx_path, "_rels/.rels");
    assert!(rels.contains(r#"Type="https://schemas.snapmatrix.example/relationships/manifest" Target="docProps/snapmatrix_word.json""#));
    assert!(!rels.contains("TargetMode=\"External\""));
    let doc = read(&r.docx_path, "word/document.xml");
    assert!(doc.contains(r#"<w:top w:w="0" w:type="dxa"/>"#));
    assert!(doc.contains(r#"<w:bottom w:w="0" w:type="dxa"/>"#));
    assert!(doc.contains(r#"<w:left w:w="113" w:type="dxa"/>"#));
}

#[test]
fn word_incremental_nine_shots_with_exact_contain_and_breaks() {
    let dir = tempdir().unwrap();
    let r = word(dir.path());
    for i in 1..=9 {
        let mut m = meta();
        let png = if i == 2 {
            m.width_px = 9;
            m.height_px = 16;
            TALL
        } else {
            PNG
        };
        let report = append_image_to_docx(&r, png, &m, i).unwrap();
        assert_eq!(report.page_1based, (i - 1) / 4 + 1);
        assert_eq!(report.slot_in_page_1based, (i - 1) % 4 + 1);
        let doc = read(&r.docx_path, "word/document.xml");
        let pages = i.div_ceil(4) as usize;
        assert_eq!(doc.matches("<w:tbl>").count(), pages);
        assert_eq!(
            doc.matches(r#"<w:tblLayout w:type="fixed"/>"#).count(),
            pages
        );
        assert_eq!(doc.matches(r#"<w:br w:type="page"/>"#).count(), pages - 1);
        assert_eq!(doc.matches("<w:tc>").count(), 4 * pages);
        assert_eq!(doc.matches("<wp:extent ").count(), i as usize);
    }
    let doc = read(&r.docx_path, "word/document.xml");
    for prefix in ["wp:extent", "a:ext"] {
        // 91 mm available width, or 128.5 mm available height for portrait.
        assert_eq!(
            doc.matches(&format!(r#"<{prefix} cx="3276000" cy="1842750"/>"#))
                .count(),
            8
        );
        assert_eq!(
            doc.matches(&format!(r#"<{prefix} cx="2602125" cy="4626000"/>"#))
                .count(),
            1
        );
    }
    assert!(doc.contains("2 图 &amp; &lt;A&gt; &quot;B&quot; 2026-12-19 12:34:56 9x16"));
    assert_eq!(doc.matches("w:hRule=\"exact\"").count(), 6);
    assert_eq!(doc.matches("<w:gridCol ").count(), 6);
    assert!(read(&r.docx_path, "word/_rels/document.xml.rels").contains("media/snap_0009.png"));
    assert!(read(&r.docx_path, "docProps/snapmatrix_word.json").contains("\"seq\":9"));
    check_media(&r.docx_path, "word/media/", 9);
}

#[test]
fn landscape_asymmetric_margins_and_no_caption() {
    let dir = tempdir().unwrap();
    let mut r = word(dir.path());
    r.orientation = PageOrientation::LandscapeA4;
    r.page_margins_mm = (10., 11., 12., 13.);
    r.caption_template = None;
    let report = append_image_to_docx(&r, PNG, &meta(), 42).unwrap();
    assert_eq!(report.cx_emu, 4_770_000);
    let doc = read(&r.docx_path, "word/document.xml");
    assert!(doc.contains(r#"w:w="16838" w:h="11906" w:orient="landscape""#));
    assert!(doc.contains(r#"w:top="567" w:right="624" w:bottom="680" w:left="737""#));
    assert!(!doc.contains("<w:t "));
}

#[test]
fn invalid_layout_does_not_replace_prior_word_file() {
    let dir = tempdir().unwrap();
    let mut r = word(dir.path());
    append_image_to_docx(&r, PNG, &meta(), 1).unwrap();
    let before = fs::read(&r.docx_path).unwrap();
    r.cell_padding_mm = 100.;
    assert!(append_image_to_docx(&r, PNG, &meta(), 2).is_err());
    assert_eq!(before, fs::read(&r.docx_path).unwrap());
}

#[test]
fn excel_incremental_grid_ten_shots_three_sheets() {
    let dir = tempdir().unwrap();
    let r = excel(dir.path());
    for i in 1..=10 {
        let mut m = meta();
        let png = if i == 2 {
            m.width_px = 9;
            m.height_px = 16;
            TALL
        } else {
            PNG
        };
        let report = append_image_to_xlsx(&r, png, &m, i).unwrap();
        assert_eq!(report.total_images, i);
        assert_eq!(report.sheet_1based, (i - 1) / 4 + 1);
        assert_eq!(
            report.coord.to_a1(),
            ["B2", "F2", "B7", "F7"][(i as usize - 1) % 4]
        );
    }
    let book = read(&r.xlsx_path, "xl/workbook.xml");
    assert_eq!(book.matches("<sheet ").count(), 3);
    for sheet in 1..=3 {
        assert!(book.contains(&format!("Audit_{sheet:02}")));
        let drawing = read(&r.xlsx_path, &format!("xl/drawings/drawing{sheet}.xml"));
        assert_eq!(
            drawing
                .matches(r#"<xdr:twoCellAnchor editAs="twoCell">"#)
                .count(),
            if sheet == 3 { 2 } else { 4 }
        );
        assert!(drawing.contains("<xdr:from><xdr:col>1</xdr:col><xdr:colOff>38100</xdr:colOff><xdr:row>1</xdr:row><xdr:rowOff>38100</xdr:rowOff></xdr:from>"));
        assert!(drawing.contains("<xdr:to><xdr:col>4</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>5</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to>"));
        assert!(!drawing.contains("Off>-"));
        let rels = read(
            &r.xlsx_path,
            &format!("xl/worksheets/_rels/sheet{sheet}.xml.rels"),
        );
        assert!(rels.contains(&format!("../drawings/drawing{sheet}.xml")));
    }
    assert!(read(&r.xlsx_path, "xl/drawings/_rels/drawing3.xml.rels")
        .contains("../media/snap_0010.png"));
    assert!(read(&r.xlsx_path, "docProps/snapmatrix_excel.json").contains("\"seq\":10"));
    check_media(&r.xlsx_path, "xl/media/", 10);
}

#[test]
fn companions_sorted_deduplicated_and_escaped() {
    let dir = tempdir().unwrap();
    let mut r = excel(dir.path());
    r.companion_writes.push(CompanionCellRule {
        row_offset: -2,
        col_offset: 0,
        value_template: "skipped".into(),
    });
    for i in 1..=2 {
        append_image_to_xlsx(&r, PNG, &meta(), i).unwrap();
    }
    let sheet = read(&r.xlsx_path, "xl/worksheets/sheet1.xml");
    assert!(!sheet.contains("skipped"));
    assert!(sheet.contains(r#"<c r="A2" t="inlineStr"><is><t>1</t></is></c>"#));
    assert!(sheet.contains("图 &amp; &lt;A&gt; &quot;B&quot;"));
    // E2 is both the first picture's title and the second picture's sequence.
    assert_eq!(sheet.matches(r#"<c r="E2""#).count(), 1);
    assert!(sheet.contains(r#"<c r="E2" t="inlineStr"><is><t>2</t>"#));
    let refs = sheet
        .split("<c r=\"")
        .skip(1)
        .map(|s| s.split('"').next().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(refs, ["A2", "E2", "I2", "B6", "F6"]);
}

#[test]
fn excel_one_cell_down_and_right() {
    for (step, expected) in [
        (ExcelStepPolicy::Down { row_step: 12 }, "B14"),
        (ExcelStepPolicy::Right { col_step: 25 }, "AA2"),
    ] {
        let dir = tempdir().unwrap();
        let mut r = excel(dir.path());
        r.step_policy = step;
        r.anchor_mode = AnchorMode::OneCellMoveOnly;
        append_image_to_xlsx(&r, PNG, &meta(), 20).unwrap();
        let second = append_image_to_xlsx(&r, PNG, &meta(), 25).unwrap();
        assert_eq!(second.coord.to_a1(), expected);
        assert_eq!(
            read(&r.xlsx_path, "xl/drawings/drawing1.xml")
                .matches(r#"editAs="oneCell""#)
                .count(),
            2
        );
    }
}

#[test]
fn sheet_names_remain_unique_after_sanitizing_and_truncating() {
    let mut r = excel(Path::new("."));
    r.sheet_name_template = r"'a\b/?*:[]_{sheet_seq}'".into();
    assert_eq!(sheet_name(&r, 3), "a_b_______3");
    r.sheet_name_template = format!("{}_{{sheet_seq:02d}}", "截图😀".repeat(12));
    for i in [1, 2, 99, 100] {
        let name = sheet_name(&r, i);
        assert!(name.encode_utf16().count() <= 31);
        assert!(name.ends_with(&format!("_{i:02}")));
    }
}

#[test]
fn invalid_excel_step_fails_without_losing_media() {
    let dir = tempdir().unwrap();
    let mut r = excel(dir.path());
    r.step_policy = ExcelStepPolicy::Down { row_step: u32::MAX };
    append_image_to_xlsx(&r, PNG, &meta(), 1).unwrap();
    let before = fs::read(&r.xlsx_path).unwrap();
    assert!(append_image_to_xlsx(&r, PNG, &meta(), 2).is_err());
    assert_eq!(before, fs::read(&r.xlsx_path).unwrap());
}

#[test]
fn unrelated_documents_are_never_overwritten() {
    let dir = tempdir().unwrap();
    let r = word(dir.path());
    fs::write(&r.docx_path, b"unrelated document").unwrap();
    assert!(append_image_to_docx(&r, PNG, &meta(), 1).is_err());
    assert_eq!(fs::read(&r.docx_path).unwrap(), b"unrelated document");
}

#[test]
fn manual_xml_edit_blocks_offline_rebuild() {
    let dir = tempdir().unwrap();
    let r = excel(dir.path());
    append_image_to_xlsx(&r, PNG, &meta(), 1).unwrap();
    let original = fs::read(&r.xlsx_path).unwrap();
    let mut src = ZipArchive::new(std::io::Cursor::new(original)).unwrap();
    let mut dest = ZipWriter::new(File::create(&r.xlsx_path).unwrap());
    for i in 0..src.len() {
        let mut entry = src.by_index(i).unwrap();
        if entry.name() == "xl/worksheets/sheet1.xml" {
            let mut xml = String::new();
            entry.read_to_string(&mut xml).unwrap();
            dest.start_file(entry.name(), zip::write::FileOptions::default())
                .unwrap();
            dest.write_all(xml.replace(">1</t>", ">manual edit</t>").as_bytes())
                .unwrap();
        } else {
            dest.raw_copy_file(entry).unwrap();
        }
    }
    drop(dest.finish().unwrap());
    let edited = fs::read(&r.xlsx_path).unwrap();
    assert!(append_image_to_xlsx(&r, PNG, &meta(), 2).is_err());
    assert_eq!(edited, fs::read(&r.xlsx_path).unwrap());
}

#[test]
fn cursor_after_restart_uses_independent_counts_and_sequence() {
    let dir = tempdir().unwrap();
    let w = word(dir.path());
    let e = excel(dir.path());
    for i in 40..44 {
        append_image_to_docx(&w, PNG, &meta(), i).unwrap();
    }
    append_image_to_xlsx(&e, PNG, &meta(), 40).unwrap();
    let p = OutputProfile {
        profile_id: "test".into(),
        hotkey: String::new(),
        mode: MODE,
        copy_to_clipboard: false,
        file_sink: None,
        word_sink: Some(w),
        excel_sink: Some(e),
    };
    let cursor = discover_cursor(&p).unwrap();
    assert_eq!(cursor.next_seq, 44);
    assert_eq!(
        (cursor.word_page_1based, cursor.word_slot_in_page_1based),
        (2, 1)
    );
    assert_eq!(cursor.excel_sheet_name, "Audit_01");
    assert_eq!(cursor.excel_cell_a1, "F2");
    let cursor = cursor_snapshot(&p, 100, 3, 8).unwrap();
    assert_eq!(cursor.excel_sheet_name, "Audit_03");
    assert_eq!(cursor.excel_cell_a1, "B2");
}

#[test]
fn every_policy_selects_the_expected_route() {
    for locked in [false, true] {
        assert_eq!(
            select_route(OfficeRoutePolicy::OfflineOoxmlOnly, locked),
            OfficeRoute::OfflineOoxml
        );
        assert_eq!(
            select_route(OfficeRoutePolicy::LiveComOnly, locked),
            OfficeRoute::LiveCom
        );
        assert_eq!(
            select_route(OfficeRoutePolicy::AutoDualProbeRot, locked),
            if locked {
                OfficeRoute::LiveCom
            } else {
                OfficeRoute::OfflineOoxml
            }
        );
    }
}

#[test]
fn unlocked_dispatch_creates_and_appends_without_touching_live_office() {
    let dir = tempdir().unwrap();
    let w = word(dir.path());
    let e = excel(dir.path());
    assert!(!is_file_locked(&w.docx_path));
    assert!(!w.docx_path.exists());
    for n in 1..=2 {
        let OfficeInsertReport::Word(wr) =
            dispatch_office_capture(OfficeTarget::Word(&w), PNG, &meta(), n, 99).unwrap()
        else {
            panic!()
        };
        let OfficeInsertReport::Excel(er) =
            dispatch_office_capture(OfficeTarget::Excel(&e), PNG, &meta(), n, 99).unwrap()
        else {
            panic!()
        };
        assert_eq!(wr.total_images, n);
        assert_eq!(er.total_images, n);
    }
}

#[cfg(windows)]
#[test]
fn windows_exclusive_probe_detects_a_real_handle_without_truncation() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempdir().unwrap();
    let mut w = word(dir.path());
    w.route_policy = OfficeRoutePolicy::OfflineOoxmlOnly;
    fs::write(&w.docx_path, b"held").unwrap();
    let held = File::options()
        .read(true)
        .share_mode(1)
        .open(&w.docx_path)
        .unwrap();
    assert!(is_file_locked(&w.docx_path));
    assert!(dispatch_office_capture(OfficeTarget::Word(&w), PNG, &meta(), 1, 0).is_err());
    drop(held);
    assert!(!is_file_locked(&w.docx_path));
    assert_eq!(fs::read(&w.docx_path).unwrap(), b"held");
}

#[test]
fn live_scripts_scope_by_path_and_keep_metadata_as_data() {
    let mut m = meta();
    m.window_title = "a' $(exit 9)\n'@\nthrow 'unexpected'".into();
    let png = Path::new("O'Brien.png");
    let ws = build_word_com_script(&word(Path::new(".")), png, &m, 3, 2);
    let xs = build_excel_com_script(&excel(Path::new(".")), png, &m, 8, 7);
    for s in [&ws, &xs] {
        assert!(s.contains("::GetActiveObject("));
        assert!(s.contains("FullName -ieq"));
        assert_eq!(s.matches("\n'@\n").count(), 1);
        assert!(!s.contains(".Save(") && !s.contains(".Quit(") && !s.contains(".Close("));
        let data: serde_json::Value = serde_json::from_str(s.lines().nth(2).unwrap()).unwrap();
        assert_eq!(data["title"], m.window_title);
    }
    assert!(ws.contains("InlineShapes.AddPicture"));
    assert!(ws.contains("\"row\":2"));
    assert!(xs.contains("Shapes.AddPicture") && xs.contains(".Placement = 1"));
    assert!(xs.contains("\"sheet\":\"Audit_02\""));
    assert!(xs.contains("\"row\":7") && xs.contains("\"col\":6"));
}

#[test]
fn excel_fill_rect_centers_the_visible_image_without_moving_the_anchor() {
    let dir = tempdir().unwrap();
    let r = excel(dir.path());
    let cases = [
        (1200, 200, (0, 27193, 2128, 32456)),
        (200, 1000, (45106, 0, 47234, 5263)),
        (16, 9, (14894, 0, 17021, 5263)),
    ];
    for (i, (w, h, expected)) in cases.into_iter().enumerate() {
        let mut m = meta();
        m.width_px = w;
        m.height_px = h;
        let rect = compute_excel_aspect_fill_rect(r.cell_span, r.inner_margin_px, w, h).unwrap();
        assert_eq!(rect, expected);
        append_image_to_xlsx(&r, PNG, &m, i as u32 + 1).unwrap();
        let drawing = read(&r.xlsx_path, "xl/drawings/drawing1.xml");
        let (l, t, right, b) = rect;
        assert!(drawing.contains(&format!(
            r#"<a:stretch><a:fillRect l="{l}" t="{t}" r="{right}" b="{b}"/></a:stretch>"#
        )));
        // Reconstruct pixel edges from the actual anchor. Each inset is rounded
        // to the nearest 1/100000, so opposite edges can differ by one unit.
        let (aw, ah) = (188., 76.);
        let left = 4. + aw * f64::from(l) / 100_000.;
        let top = 4. + ah * f64::from(t) / 100_000.;
        let right = aw * f64::from(right) / 100_000.;
        let bottom = ah * f64::from(b) / 100_000.;
        assert!((left - right).abs() <= aw / 100_000.);
        assert!((top - bottom).abs() <= ah / 100_000.);
        let ratio = (192. - left - right) / (80. - top - bottom);
        assert!((ratio * f64::from(h) / f64::from(w) - 1.).abs() <= 0.0025);
    }
}

#[test]
fn excel_rejects_empty_image_or_margins_and_handles_large_dimensions() {
    for (span, pad, w, h) in [
        ((0, 2), 0, 1, 1),
        ((1, 2), 10, 1, 1),
        ((5, 1), 33, 1, 1),
        ((1, 1), 0, 0, 1),
        ((1, 1), 0, 1, 0),
    ] {
        assert!(matches!(
            compute_excel_aspect_fill_rect(span, pad, w, h),
            Err(snap_types::SnapError::OfficeWriteFailed(_))
        ));
    }
    assert!(compute_excel_aspect_fill_rect((u16::MAX, u16::MAX), 255, u32::MAX, u32::MAX).is_ok());
    let dir = tempdir().unwrap();
    let mut r = excel(dir.path());
    append_image_to_xlsx(&r, PNG, &meta(), 1).unwrap();
    let original = fs::read(&r.xlsx_path).unwrap();
    r.inner_margin_px = 40;
    assert!(append_image_to_xlsx(&r, PNG, &meta(), 2).is_err());
    assert_eq!(fs::read(&r.xlsx_path).unwrap(), original);
}

#[test]
fn live_scripts_support_wps_custom_undo_and_proportional_placement() {
    let dir = Path::new(".");
    let ws = build_word_com_script(&word(dir), dir, &meta(), 101, 0);
    let xs = build_excel_com_script(&excel(dir), dir, &meta(), 102, 0);
    assert!(ws.contains("'Word.Application', 'Kwps.Application', 'Wps.Application'"));
    assert!(ws.contains(r#""seq":101"#));
    assert!(ws.contains("-not $undo.IsRecordingCustomRecord"));
    assert!(ws.find("StartCustomRecord").unwrap() < ws.find("Tables.Add").unwrap());
    assert!(ws.find("InsertAfter").unwrap() < ws.find("EndCustomRecord").unwrap());
    assert!(ws.contains("finally {") && ws.contains("if ($undoStarted)"));
    assert!(xs.contains("'Excel.Application', 'Ket.Application', 'Et.Application'"));
    for piece in [
        r#""seq":102"#,
        r#""imgW":16"#,
        r#""imgH":9"#,
        "$scale = [Math]::Min($availW / [double]$d.imgW, $availH / [double]$d.imgH)",
        "$picLeft = $area.Left + ($area.Width - $picW) / 2.0",
        "$picTop = $area.Top + ($area.Height - $picH) / 2.0",
        "AddPicture($d.png, 0, -1, $picLeft, $picTop, $picW, $picH)",
        "$pic.LockAspectRatio = -1",
    ] {
        assert!(xs.contains(piece), "missing {piece}");
    }
}

#[cfg(windows)]
#[test]
fn live_worker_reuses_one_shell_and_recovers_from_a_closed_pipe() {
    use crate::dual_router::worker::execute;

    execute("$global:probe = '日本語'; $localOnly = 1; Write-Output 23").unwrap();
    let failure = execute("throw $global:probe").unwrap_err();
    assert!(failure.to_string().contains("日本語"), "{failure}");
    execute("if ($global:probe -ne '日本語' -or $localOnly) { throw 'scope' }").unwrap();
    // Parse both scripts in Windows PowerShell, without connecting to any Office instance.
    let dir = Path::new(".");
    for code in [
        build_word_com_script(&word(dir), dir, &meta(), 1, 0),
        build_excel_com_script(&excel(dir), dir, &meta(), 1, 0),
    ] {
        execute(&format!(
            "[ScriptBlock]::Create('{}')",
            code.replace('\'', "''")
        ))
        .unwrap();
    }
    // Exercise the actual placement math and the failure path inside the undo
    // block with local objects only. Never attach to an existing Office session.
    let xs = build_excel_com_script(&excel(dir), dir, &meta(), 1, 0);
    let math = &xs[xs.find("$pad =").unwrap()..xs.find("$pic =").unwrap()];
    execute(&format!(
        r#"
$d = @{{ margin = 4; imgW = 16; imgH = 9 }}
$area = @{{ Width = 144; Height = 60; Left = 12; Top = 13 }}
{math}
if ($picLeft -ne 36 -or $picTop -ne 16 -or $picW -ne 96 -or $picH -ne 54) {{ throw 'placement' }}
"#
    ))
    .unwrap();
    let ws = build_word_com_script(&word(dir), dir, &meta(), 1, 1);
    let undo = &ws[ws.find("$undo = $null").unwrap()..];
    execute(&format!(r#"
$d = @{{ seq = 23; slot = 1 }}
$table = $null
$record = [PSCustomObject]@{{ IsRecordingCustomRecord = $false; Started = ''; Ended = 0 }}
$record | Add-Member ScriptMethod StartCustomRecord {{ param($label) $this.Started = $label }}
$record | Add-Member ScriptMethod EndCustomRecord {{ $this.Ended++ }}
$app = @{{ UndoRecord = $record }}
try {{ {undo} }} catch {{ if ($_.Exception.Message -notlike 'Missing SnapMatrix page*') {{ throw }} }}
if ($record.Started -ne 'SnapMatrix #23' -or $record.Ended -ne 1) {{ throw 'undo' }}
"#)).unwrap();
    // Only our first, marked child exits. The one retry must reach a new shell.
    execute("if ($global:probe) { [Environment]::Exit(0) }").unwrap();
    execute("if ($global:probe) { throw 'failed to restart' }").unwrap();
}

fn write_template(path: &Path, files: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    for &(name, data) in files {
        zip.start_file(name, zip::write::FileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

fn replace_part(path: &Path, part: &str, content: &[u8]) {
    let mut src = ZipArchive::new(std::io::Cursor::new(fs::read(path).unwrap())).unwrap();
    let mut dest = ZipWriter::new(File::create(path).unwrap());
    for i in 0..src.len() {
        let entry = src.by_index(i).unwrap();
        if entry.name() == part {
            dest.start_file(part, zip::write::FileOptions::default())
                .unwrap();
            dest.write_all(content).unwrap();
        } else {
            dest.raw_copy_file(entry).unwrap();
        }
    }
    dest.finish().unwrap();
}

fn check_template_parts(path: &Path, manifest: &str) {
    use std::collections::BTreeSet;
    let data: serde_json::Value = serde_json::from_str(&read(path, manifest)).unwrap();
    let parts = data["parts"].as_object().unwrap();
    let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
    assert_eq!(zip.len(), parts.len() + 1);
    assert_eq!(zip.len(), zip.file_names().count());
    for (name, crc) in parts {
        let mut entry = zip.by_name(name).unwrap();
        assert_eq!(*crc, entry.crc32());
        if name.ends_with(".xml") || name.ends_with(".rels") {
            let mut xml = String::new();
            entry.read_to_string(&mut xml).unwrap();
            let doc = roxmltree::Document::parse(&xml).unwrap();
            let mut keys = BTreeSet::new();
            for node in doc.root_element().children().filter(|n| n.is_element()) {
                let key = match node.tag_name().name() {
                    "Relationship" => "Id",
                    "Default" => "Extension",
                    "Override" => "PartName",
                    _ => continue,
                };
                let value = node.attribute(key).unwrap();
                assert!(
                    keys.insert((key, value)),
                    "duplicate {key}={value} in {name}"
                );
            }
        }
    }
}

#[test]
fn adopts_word_cover_styles_and_header_once_across_two_grid_pages() {
    let dir = tempdir().unwrap();
    let rule = word(dir.path());
    let path = &rule.docx_path;
    let cover = r#"<w:p><w:pPr><w:pStyle w:val="Cover"/></w:pPr><w:r><w:t>検査報告書 &amp; 証跡</w:t></w:r></w:p>"#;
    let section = r#"<w:sectPr><w:headerReference w:type="default" r:id="rIdSnap1"/><w:pgSz w:w="11906" w:h="16838"/></w:sectPr>"#;
    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:custom="urn:example"><w:body>{cover}{section}</w:body></w:document>"#
    );
    let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:styleId="Cover"><w:name w:val="Cover heading"/><w:rPr><w:b/></w:rPr></w:style></w:styles>"#;
    let header = r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>Audit</w:t></w:r></w:p></w:hdr>"#;
    let core = r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#;
    write_template(path, &[
        ("[Content_Types].xml", br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
            <Default Extension="xml" ContentType="application/xml"/>
            <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
            <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
            <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
            <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
            <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
        </Types>"#),
        ("_rels/.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
            <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
        </Relationships>"#),
        ("word/_rels/document.xml.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
            <Relationship Id="rIdSnap1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
        </Relationships>"#),
        ("word/document.xml", document.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
        ("word/header1.xml", header.as_bytes()),
        ("docProps/core.xml", core.as_bytes()),
    ]);
    let before = fs::read(path).unwrap();
    assert_eq!(
        package::progress(path, package::Format::Word).unwrap(),
        (0, 0)
    );
    assert_eq!(before, fs::read(path).unwrap());
    for i in 1..=5 {
        let result = append_image_to_docx(&rule, PNG, &meta(), i).unwrap();
        assert_eq!(result.page_1based, (i - 1) / 4 + 1);
        assert_eq!(result.total_images, i);
    }
    assert_eq!(
        package::progress(path, package::Format::Word).unwrap(),
        (5, 5)
    );
    let doc = read(path, "word/document.xml");
    let page_break = r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#;
    assert!(doc.contains(&format!("{cover}{page_break}<w:tbl>")));
    assert_eq!(doc.matches(cover).count(), 1);
    assert_eq!(doc.matches(page_break).count(), 2);
    assert_eq!(doc.matches("<w:tbl>").count(), 2);
    assert_eq!(doc.matches("<w:drawing>").count(), 5);
    assert!(doc.contains(section) && doc.contains(r#"xmlns:custom="urn:example""#));
    assert_eq!(read(path, "word/styles.xml"), styles);
    assert_eq!(read(path, "word/header1.xml"), header);
    assert_eq!(read(path, "docProps/core.xml"), core);
    assert!(read(path, "_rels/.rels").contains(r#"Target="docProps/core.xml""#));
    let rels = read(path, "word/_rels/document.xml.rels");
    assert!(rels.contains(r#"Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles""#));
    for i in 1..=5 {
        let id = if i == 1 {
            "rIdSnap1_1".to_owned()
        } else {
            format!("rIdSnap{i}")
        };
        assert!(doc.contains(&format!(r#"r:embed="{id}""#)));
        assert!(rels.contains(&format!(r#"Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/snap_{i:04}.png""#)));
    }
    assert!(read(path, "[Content_Types].xml").contains("/word/header1.xml"));
    check_template_parts(path, "docProps/snapmatrix_word.json");

    replace_part(
        path,
        "word/styles.xml",
        styles.replace("Cover heading", "Changed").as_bytes(),
    );
    let edited = fs::read(path).unwrap();
    assert!(append_image_to_docx(&rule, PNG, &meta(), 6).is_err());
    assert_eq!(fs::read(path).unwrap(), edited);
}

#[test]
fn adopts_excel_summary_shared_headers_and_existing_drawing_across_rollover() {
    let dir = tempdir().unwrap();
    let rule = excel(dir.path());
    let path = &rule.xlsx_path;
    let summary = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>5</v></c></row></sheetData></worksheet>"#;
    let strings = r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="6" uniqueCount="6"><si><t>No.</t></si><si><t>Date</t></si><si><t>Title</t></si><si><t>Size</t></si><si><t>Note</t></si><si><t>集計</t></si></sst>"#;
    let header = r#"<row r="1" ht="24" customHeight="1"><c r="A1" t="s" s="0"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="s"><v>2</v></c><c r="D1" t="s"><v>3</v></c><c r="E1" t="s"><v>4</v></c></row>"#;
    let cols = r#"<cols><col min="1" max="5" width="14" customWidth="1"/></cols>"#;
    let audit = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><dimension ref="A1:E2"/>{cols}<sheetData>{header}<row r="2" spans="3:5"><c r="C2"><f>1+1</f><v>2</v></c><c r="E2" s="0"/></row></sheetData><drawing r:id="rId1"/></worksheet>"#
    );
    let logo = r#"<xdr:oneCellAnchor><xdr:from><xdr:col>8</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>0</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:ext cx="85725" cy="152400"/><xdr:pic><xdr:nvPicPr><xdr:cNvPr id="1" name="Logo"/><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="rId1"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic><xdr:clientData/></xdr:oneCellAnchor>"#;
    let drawing = format!(
        r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{logo}</xdr:wsDr>"#
    );
    let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><name val="Arial"/></font></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills><borders count="1"><border/></borders><cellXfs count="1"><xf fontId="0" fillId="0" borderId="0" numFmtId="0"/></cellXfs></styleSheet>"#;
    write_template(path, &[
        ("[Content_Types].xml", br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
            <Default Extension="xml" ContentType="application/xml"/>
            <Default Extension="png" ContentType="image/png"/>
            <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
            <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
            <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
            <Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
            <Override PartName="/xl/drawings/drawing2.xml" ContentType="application/vnd.openxmlformats-officedocument.drawing+xml"/>
            <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
            <Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>
        </Types>"#),
        ("_rels/.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#),
        ("xl/workbook.xml", br#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Summary" sheetId="1" r:id="rId1"/><sheet name="Audit_01" sheetId="9" r:id="rId2"/></sheets><calcPr calcId="124519"/></workbook>"#),
        ("xl/_rels/workbook.xml.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
            <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
            <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="/xl/worksheets/sheet2.xml"/>
            <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
            <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
        </Relationships>"#),
        ("xl/worksheets/sheet1.xml", summary.as_bytes()),
        ("xl/worksheets/sheet2.xml", audit.as_bytes()),
        ("xl/worksheets/_rels/sheet2.xml.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing" Target="../drawings/drawing2.xml"/></Relationships>"#),
        ("xl/drawings/drawing2.xml", drawing.as_bytes()),
        ("xl/drawings/_rels/drawing2.xml.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/snap_0001.png"/></Relationships>"#),
        ("xl/media/snap_0001.png", TALL),
        ("xl/styles.xml", styles.as_bytes()),
        ("xl/sharedStrings.xml", strings.as_bytes()),
    ]);
    assert_eq!(
        package::progress(path, package::Format::Excel).unwrap(),
        (0, 0)
    );
    for i in 1..=6 {
        let result = append_image_to_xlsx(&rule, PNG, &meta(), i).unwrap();
        assert_eq!(result.sheet_1based, (i - 1) / 4 + 1);
    }
    assert_eq!(
        package::progress(path, package::Format::Excel).unwrap(),
        (6, 6)
    );
    assert_eq!(read(path, "xl/sharedStrings.xml"), strings);
    assert_eq!(read(path, "xl/styles.xml"), styles);
    assert_eq!(read(path, "xl/worksheets/sheet1.xml"), summary);
    let book = read(path, "xl/workbook.xml");
    assert!(book.contains(r#"<sheet name="Summary" sheetId="1" r:id="rId1"/><sheet name="Audit_01" sheetId="9" r:id="rId2"/><sheet name="Audit_02" sheetId="10" r:id="rId2_1"/>"#));
    assert!(book.contains(r#"<calcPr calcId="124519"/>"#));
    let sheet = read(path, "xl/worksheets/sheet2.xml");
    assert!(sheet.contains(header) && sheet.contains(cols));
    assert!(sheet.contains(r#"<dimension ref="A1:I11"/>"#));
    assert!(sheet.contains(r#"<c r="C2"><f>1+1</f><v>2</v></c>"#));
    assert!(sheet.contains(r#"<c r="E2" s="0" t="inlineStr"><is><t>2</t>"#));
    assert_eq!(sheet.matches("<drawing ").count(), 1);
    let doc = roxmltree::Document::parse(&sheet).unwrap();
    let coords: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("c"))
        .map(|n| {
            let c = CellCoord::parse_a1(n.attribute("r").unwrap()).unwrap();
            (c.row, c.col)
        })
        .collect();
    assert!(coords.windows(2).all(|pair| pair[0] < pair[1]));
    let first = read(path, "xl/drawings/drawing2.xml");
    let second = read(path, "xl/drawings/drawing3.xml");
    assert_eq!(first.matches(logo).count(), 1);
    assert_eq!(first.matches("<xdr:twoCellAnchor ").count(), 4);
    assert_eq!(first.matches(r#"<xdr:cNvPr id="1""#).count(), 1);
    assert!(first.contains(r#"r:embed="rId1_1""#));
    assert_eq!(second.matches("<xdr:twoCellAnchor ").count(), 2);
    assert!(read(path, "xl/worksheets/sheet3.xml").contains(r#"<t>5</t>"#));
    assert!(read(path, "xl/worksheets/_rels/sheet3.xml.rels").contains("../drawings/drawing3.xml"));
    assert!(read(path, "xl/_rels/workbook.xml.rels").contains("worksheets/sheet3.xml"));
    assert!(read(path, "[Content_Types].xml").contains("/xl/sharedStrings.xml"));
    check_template_parts(path, "docProps/snapmatrix_excel.json");

    let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
    let mut image = Vec::new();
    zip.by_name("xl/media/snap_0001.png")
        .unwrap()
        .read_to_end(&mut image)
        .unwrap();
    assert_eq!(image, TALL);
    assert_eq!(
        zip.file_names()
            .filter(|n| n.starts_with("xl/media/"))
            .count(),
        7
    );
    drop(zip);
    replace_part(path, "xl/media/snap_0001.png", PNG);
    let edited = fs::read(path).unwrap();
    assert!(append_image_to_xlsx(&rule, PNG, &meta(), 7).is_err());
    assert_eq!(fs::read(path).unwrap(), edited);
}

#[test]
fn missing_or_malformed_office_parts_are_not_adopted() {
    let dir = tempdir().unwrap();
    let w = word(dir.path());
    let e = excel(dir.path());
    let types: &[u8] =
        br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#;
    let word_xml: &[u8] = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#;
    for entries in [
        vec![("word/document.xml", word_xml)],
        vec![("[Content_Types].xml", types)],
        vec![
            ("[Content_Types].xml", types),
            ("word/document.xml", b"<unrelated/>"),
            ("xl/workbook.xml", word_xml),
        ],
        vec![
            ("[Content_Types].xml", types),
            ("word/document.xml", word_xml),
            ("docProps/snapmatrix_word.json", b"{}"),
        ],
    ] {
        write_template(&w.docx_path, &entries);
        let before = fs::read(&w.docx_path).unwrap();
        fs::write(&e.xlsx_path, &before).unwrap();
        assert!(package::progress(&w.docx_path, package::Format::Word).is_err());
        assert!(package::progress(&e.xlsx_path, package::Format::Excel).is_err());
        assert!(matches!(
            append_image_to_docx(&w, PNG, &meta(), 1),
            Err(snap_types::SnapError::OfficeWriteFailed(_))
        ));
        assert!(matches!(
            append_image_to_xlsx(&e, PNG, &meta(), 1),
            Err(snap_types::SnapError::OfficeWriteFailed(_))
        ));
        assert_eq!(fs::read(&w.docx_path).unwrap(), before);
        assert_eq!(fs::read(&e.xlsx_path).unwrap(), before);
    }
}

#[test]
fn legacy_manifest_upgrades_and_then_protects_screenshot_bytes() {
    let dir = tempdir().unwrap();
    let rule = word(dir.path());
    let path = &rule.docx_path;
    let manifest = "docProps/snapmatrix_word.json";
    append_image_to_docx(&rule, PNG, &meta(), 41).unwrap();
    let mut data: serde_json::Value = serde_json::from_str(&read(path, manifest)).unwrap();
    data["version"] = 1.into();
    data.as_object_mut().unwrap().remove("template");
    data["parts"]
        .as_object_mut()
        .unwrap()
        .remove("word/media/snap_0001.png");
    replace_part(path, manifest, &serde_json::to_vec(&data).unwrap());
    assert_eq!(
        package::progress(path, package::Format::Word).unwrap(),
        (1, 41)
    );
    append_image_to_docx(&rule, PNG, &meta(), 42).unwrap();
    check_template_parts(path, manifest);
    assert_eq!(
        read(path, "word/document.xml")
            .matches("<w:drawing>")
            .count(),
        2
    );
    replace_part(path, "word/media/snap_0001.png", TALL);
    let before = fs::read(path).unwrap();
    assert!(package::progress(path, package::Format::Word).is_err());
    assert!(append_image_to_docx(&rule, PNG, &meta(), 43).is_err());
    assert_eq!(before, fs::read(path).unwrap());
}

#[test]
fn narrow_template_limits_the_word_grid_without_an_extra_cover_page() {
    let dir = tempdir().unwrap();
    let rule = word(dir.path());
    let path = &rule.docx_path;
    let section = r#"<w:sectPr><w:pgSz w:w="10000" w:h="12000"/><w:pgMar w:top="1000" w:right="1000" w:bottom="1000" w:left="1000" w:header="300" w:footer="300" w:gutter="200"/></w:sectPr>"#;
    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{section}</w:body></w:document>"#
    );
    write_template(path, &[
        ("[Content_Types].xml", br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#),
        ("word/document.xml", document.as_bytes()),
    ]);
    let report = append_image_to_docx(&rule, PNG, &meta(), 1).unwrap();
    let doc = read(path, "word/document.xml");
    assert!(doc.contains(section));
    assert!(!doc.contains(r#"<w:br w:type="page"/>"#));
    assert!(doc.contains(r#"<w:tblW w:w="7800" w:type="dxa"/>"#));
    assert!(doc.contains(r#"<w:trHeight w:val="4999" w:hRule="exact"/>"#));
    assert_eq!(report.cx_emu, (3900 - 2 * 113) * 635);
}
