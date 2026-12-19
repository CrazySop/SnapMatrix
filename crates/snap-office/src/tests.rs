use snap_types::{
    AnchorMode, CaptureMode, CapturedFrameMeta, CellCoord, CompanionCellRule, ConflictPolicy,
    ExcelStepPolicy, OfficeRoutePolicy, PageOrientation,
};
use std::path::Path;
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
