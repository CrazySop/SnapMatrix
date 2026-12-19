//! Exercise production encoders, sinks and dispatch against isolated files on disk.
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

use e2e_harness::{audit_docx_bytes, audit_xlsx_bytes, lint_excel_rule_overlap};
use roxmltree::Document;
use snap_capture::{encode_png_bytes, RgbaFrame};
use snap_office::{append_image_to_docx, append_image_to_xlsx, write_capture, OfficeInsertReport};
use snap_tray::{default_industrial_config, execute_capture_shot, CursorController};
use snap_types::{
    AnchorMode, CaptureMode, CapturedFrameMeta, CellCoord, CompanionCellRule, ConflictPolicy,
    ExcelLayoutRule, ExcelStepPolicy, FileNamingRule, OfficeRoutePolicy, PageOrientation,
    WordLayoutRule,
};
use tempfile::tempdir;
use zip::ZipArchive;

fn shot(width: u32, height: u32, seq: u32) -> (Vec<u8>, CapturedFrameMeta) {
    let color = [seq as u8, (seq >> 8) as u8, 120, 255];
    let frame = RgbaFrame::new(
        width,
        height,
        96,
        96,
        color.repeat((width * height) as usize),
    )
    .unwrap();
    let meta = CapturedFrameMeta {
        width_px: width,
        height_px: height,
        dpi_x: frame.dpi_x,
        dpi_y: frame.dpi_y,
        window_title: format!("截图 & <{seq}>"),
        timestamp_hms: format!("12:{:02}:{:02}", seq / 60, seq % 60),
        date_ymd: "2026-01-01".into(),
    };
    (encode_png_bytes(&frame).unwrap(), meta)
}

fn part(package: &[u8], name: &str) -> Vec<u8> {
    let mut zip = ZipArchive::new(Cursor::new(package)).unwrap();
    let mut bytes = Vec::new();
    zip.by_name(name).unwrap().read_to_end(&mut bytes).unwrap();
    bytes
}

fn word_rule(dir: &Path) -> WordLayoutRule {
    WordLayoutRule {
        docx_path: dir.join("report.docx"),
        grid_rows_per_page: 2,
        grid_cols_per_page: 2,
        orientation: PageOrientation::PortraitA4,
        page_margins_mm: (15., 15., 15., 15.),
        cell_padding_mm: 2.,
        caption_template: Some("#{seq} {win}".into()),
        route_policy: OfficeRoutePolicy::OfflineOoxmlOnly,
    }
}

fn excel_rule(dir: &Path) -> ExcelLayoutRule {
    ExcelLayoutRule {
        xlsx_path: dir.join("ledger.xlsx"),
        sheet_name_template: "截图".into(),
        max_images_per_sheet: 4,
        start_cell: CellCoord::parse_a1("B2").unwrap(),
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
                row_offset: 0,
                col_offset: -1,
                value_template: "#{seq}".into(),
            },
            CompanionCellRule {
                row_offset: 4,
                col_offset: 0,
                value_template: "{time}".into(),
            },
        ],
        route_policy: OfficeRoutePolicy::OfflineOoxmlOnly,
    }
}

#[test]
fn incremental_word_2x2_preserves_aspect_and_breaks_between_pages() {
    let dir = tempdir().unwrap();
    let rule = word_rule(dir.path());
    let sizes = [(1920, 1080), (920, 680), (1680, 760), (1080, 1440)];
    let mut captions = Vec::new();
    for seq in 1..=9 {
        let (w, h) = sizes[(seq as usize - 1) % sizes.len()];
        let (png, meta) = shot(w, h, seq);
        let report = append_image_to_docx(&rule, &png, &meta, seq).unwrap();
        assert_eq!(report.total_images, seq);
        captions.push(format!("#{seq} {}", meta.window_title));
    }
    let bytes = fs::read(&rule.docx_path).unwrap();
    let summary = audit_docx_bytes(&bytes, 9, 2, 2).unwrap();
    assert_eq!(summary.drawings, 9);
    assert_eq!(summary.tables, 3);
    assert_eq!(summary.page_breaks, 2);
    assert!(summary.max_aspect_error <= 0.0025);
    let xml = String::from_utf8(part(&bytes, "word/document.xml")).unwrap();
    let doc = Document::parse(&xml).unwrap();
    let texts: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("t"))
        .map(|n| n.text().unwrap())
        .collect();
    assert_eq!(texts, captions);
}

#[test]
fn excel_grid_rolls_over_and_sorts_companion_cells_without_overlap() {
    let dir = tempdir().unwrap();
    let rule = excel_rule(dir.path());
    assert!(lint_excel_rule_overlap(&rule).is_empty());
    for seq in 1..=11 {
        let (png, meta) = shot(96, 54, seq);
        let report = append_image_to_xlsx(&rule, &png, &meta, seq).unwrap();
        assert_eq!(report.total_images, seq);
    }
    let bytes = fs::read(&rule.xlsx_path).unwrap();
    let summary = audit_xlsx_bytes(&bytes, &rule, 11).unwrap();
    assert_eq!(summary.sheet_names, ["截图_01", "截图_02", "截图_03"]);
    assert_eq!(summary.anchors, 11);
    assert_eq!(summary.anchors_per_sheet, [4, 4, 3]);

    // The second image writes E2 after the first wrote B6. Verify actual
    // row and column order as well as the expanded values on all three sheets.
    for (i, &count) in summary.anchors_per_sheet.iter().enumerate() {
        let path = format!("xl/worksheets/sheet{}.xml", i + 1);
        let xml = String::from_utf8(part(&bytes, &path)).unwrap();
        let worksheet = Document::parse(&xml).unwrap();
        let data = worksheet
            .descendants()
            .find(|n| n.has_tag_name("sheetData"))
            .unwrap();
        let cells: Vec<_> = data
            .descendants()
            .filter(|n| n.has_tag_name("c"))
            .map(|n| {
                let text = n.descendants().find(|t| t.has_tag_name("t")).unwrap();
                (n.attribute("r").unwrap(), text.text().unwrap().to_owned())
            })
            .collect();
        let first = i * 4 + 1;
        let mut expected = vec![
            ("A2", format!("#{first}")),
            ("E2", format!("#{}", first + 1)),
            ("B6", format!("12:00:{first:02}")),
            ("F6", format!("12:00:{:02}", first + 1)),
            ("A7", format!("#{}", first + 2)),
        ];
        if count == 4 {
            expected.push(("E7", format!("#{}", first + 3)));
        }
        expected.push(("B11", format!("12:00:{:02}", first + 2)));
        if count == 4 {
            expected.push(("F11", format!("12:00:{:02}", first + 3)));
        }
        assert_eq!(cells, expected);
    }
}

#[test]
fn actual_sheet_names_preserve_suffixes_at_utf16_boundaries() {
    let (png, meta) = shot(8, 4, 1);
    for (template, expected) in [
        (
            "'A\\B/C?D*E:F[G]\t{sheet_seq}'".into(),
            "A_B_C_D_E_F_G__1".into(),
        ),
        ("\u{1f}[]".into(), "Sheet_01".into()),
        (
            format!("{}😀_{{sheet_seq:02d}}", "界".repeat(26)),
            format!("{}😀_01", "界".repeat(26)),
        ),
        (
            format!("{}😀_{{sheet_seq:02d}}", "界".repeat(27)),
            format!("{}_01", "界".repeat(27)),
        ),
    ] {
        let dir = tempdir().unwrap();
        let rule = ExcelLayoutRule {
            sheet_name_template: template,
            ..excel_rule(dir.path())
        };
        append_image_to_xlsx(&rule, &png, &meta, 1).unwrap();
        let bytes = fs::read(&rule.xlsx_path).unwrap();
        let summary = audit_xlsx_bytes(&bytes, &rule, 1).unwrap();
        assert_eq!(summary.sheet_names, [expected]);
    }
}

#[test]
fn five_hundred_physical_pngs_sort_by_sequence_despite_hostile_titles() {
    let dir = tempdir().unwrap();
    let rule = FileNamingRule {
        target_dir: dir.path().to_owned(),
        project_prefix: "QA".into(),
        pattern: "{proj}_{seq}_{win:32}.png".into(),
        seq_start: 1,
        seq_padding: 4,
        conflict: ConflictPolicy::AutoIncrement,
    };
    let titles = [
        "订单/結算:異常*弹窗?\"<>|",
        "CON",
        "NUL.png",
        "AUX",
        "PRN",
        "COM1",
        "lpt9.txt",
        r"..\..\..\a/b",
        "\t\r\n\0\u{1f}",
        "𠀀・画面 #★ {seq}",
        &"截图😀".repeat(100),
    ];
    let mut chronological = Vec::new();
    for seq in 1..=500 {
        let (png, mut meta) = shot(16, 9, seq);
        meta.window_title = titles[(seq as usize - 1) % titles.len()].into();
        let report =
            write_capture(&rule, &png, &meta, CaptureMode::ActiveWindowShadowless, seq).unwrap();
        assert_eq!(report.seq, seq);
        let name = report.path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            name,
            format!(
                "QA_{seq:04}_{}.png",
                FileNamingRule::sanitize_token(&meta.window_title, 32)
            )
        );
        chronological.push((name.to_owned(), png));
    }
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| {
            let file = e.unwrap();
            assert!(file.file_type().unwrap().is_file());
            file.file_name().into_string().unwrap()
        })
        .collect();
    assert_eq!(names.len(), 500);
    names.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    for (actual, (expected, png)) in names.iter().zip(chronological) {
        assert_eq!(*actual, expected);
        assert_eq!(fs::read(dir.path().join(actual)).unwrap(), png);
    }
}

#[test]
fn combined_shots_share_the_png_and_advance_both_office_cursors() {
    let dir = tempdir().unwrap();
    let mut profile = default_industrial_config(dir.path())
        .profile("word")
        .unwrap();
    profile.copy_to_clipboard = true;
    profile.word_sink = Some(WordLayoutRule {
        grid_cols_per_page: 1,
        ..word_rule(dir.path())
    });
    profile.excel_sink = Some(ExcelLayoutRule {
        max_images_per_sheet: 3,
        step_policy: ExcelStepPolicy::Down { row_step: 5 },
        ..excel_rule(dir.path())
    });
    let mut cursor = CursorController::default();
    let mut saved = Vec::new();
    for seq in 1..=5 {
        let result = execute_capture_shot(
            &profile,
            &mut cursor,
            None,
            Some((96 + seq, 54)),
            "結合テスト",
            false,
        )
        .unwrap();
        assert_eq!(result.seq, seq);
        assert!(!result.clipboard_written);
        assert!(
            matches!(result.word_report, Some(OfficeInsertReport::Word(r)) if r.total_images == seq)
        );
        assert!(
            matches!(result.excel_report, Some(OfficeInsertReport::Excel(r)) if r.total_images == seq)
        );
        let file = result.saved_file.unwrap();
        assert_eq!(file, dir.path().join(format!("word_{seq:04}.png")));
        saved.push(fs::read(file).unwrap());
        assert_eq!(
            (cursor.next_seq, cursor.word_index, cursor.excel_index),
            (seq + 1, seq, seq)
        );
        assert_eq!(result.snapshot, cursor.snapshot_for_profile(&profile));
        if seq == 5 {
            assert_eq!(
                result.pill_badge,
                "DOCX P.03 [2/2] | XLSX 截图_02 -> B12 [3/3]"
            );
        }
    }
    let word = profile.word_sink.unwrap();
    let excel = profile.excel_sink.unwrap();
    let docx = fs::read(word.docx_path).unwrap();
    let xlsx = fs::read(&excel.xlsx_path).unwrap();
    let doc = audit_docx_bytes(&docx, 5, 2, 1).unwrap();
    assert_eq!((doc.drawings, doc.tables, doc.page_breaks), (5, 3, 2));
    let book = audit_xlsx_bytes(&xlsx, &excel, 5).unwrap();
    assert_eq!(book.anchors_per_sheet, [3, 2]);
    for (i, png) in saved.into_iter().enumerate() {
        let path = format!("media/snap_{:04}.png", i + 1);
        assert_eq!(part(&docx, &format!("word/{path}")), png);
        assert_eq!(part(&xlsx, &format!("xl/{path}")), png);
    }
}

#[test]
fn conflict_and_partial_failure_keep_only_committed_positions() {
    let dir = tempdir().unwrap();
    let mut profile = default_industrial_config(dir.path())
        .profile("word")
        .unwrap();
    profile.word_sink = Some(word_rule(dir.path()));
    let mut cursor = CursorController::default();
    let first =
        execute_capture_shot(&profile, &mut cursor, None, Some((20, 10)), "A", false).unwrap();
    assert_eq!(first.seq, 1);
    assert_eq!(cursor.excel_index, 0);

    // Simulate a stale session and an unrelated workbook the writer must preserve.
    cursor = CursorController::default();
    let excel = excel_rule(dir.path());
    fs::write(&excel.xlsx_path, b"unrelated").unwrap();
    profile.excel_sink = Some(excel.clone());
    let error =
        execute_capture_shot(&profile, &mut cursor, None, Some((20, 10)), "B", false).unwrap_err();
    assert!(matches!(error, snap_types::SnapError::OfficeWriteFailed(_)));
    assert_eq!(fs::read(&excel.xlsx_path).unwrap(), b"unrelated");
    assert!(dir.path().join("word_0002.png").is_file());
    let docx = fs::read(profile.word_sink.unwrap().docx_path).unwrap();
    let xml = String::from_utf8(part(&docx, "word/document.xml")).unwrap();
    assert!(xml.contains("#2 B"));
    assert_eq!(
        (cursor.next_seq, cursor.word_index, cursor.excel_index),
        (3, 2, 0)
    );
}
