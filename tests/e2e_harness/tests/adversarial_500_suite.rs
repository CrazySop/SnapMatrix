mod corpus;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use corpus::{excel, word, BOOK, BREAK, GRID, WORD, WORD_RELS};
use e2e_harness::{audit_docx_bytes, audit_xlsx_bytes, lint_excel_rule_overlap, AuditFailure};
use snap_types::{
    AnchorMode, CellCoord, ConflictPolicy, ExcelLayoutRule, ExcelStepPolicy, FileNamingRule,
    OfficeRoutePolicy,
};

const DRAWING: &str = "xl/drawings/drawing1.xml";
const DRAWING_RELS: &str = "xl/drawings/_rels/drawing1.xml.rels";
const SHEET: &str = "xl/worksheets/sheet1.xml";

#[test]
fn hostile_titles_preserve_byte_sort_order_for_500_shots() {
    let rule = FileNamingRule {
        target_dir: PathBuf::from("C:/Captures"),
        project_prefix: "ERP".into(),
        pattern: "{proj}_{seq}_{title}.png".into(),
        seq_start: 1,
        seq_padding: 4,
        conflict: ConflictPolicy::AutoIncrement,
    };
    let titles = [
        "../../etc/passwd",
        "CON",
        "NUL.png",
        "ERP/订单:结算*异常?<script>&\"|.exe",
        "𠀀𠀁测试",
        " \t\r\n\u{0000}\u{001f}\u{007f}",
        r"..\..\AUX. ",
        "COM1",
        "lpt9.txt",
        " . ",
        "",
        &"A".repeat(400),
        &"𠀀".repeat(400),
    ];
    let mut captured = Vec::new();
    for offset in 0..500 {
        let title = titles[offset % titles.len()];
        let seq = rule.seq_start + offset as u32;
        let number = rule.format_seq(seq);
        assert_eq!(number, format!("{seq:04}"));

        // Exercise the shared sanitizer, including its Unicode scalar truncation.
        // The fixed prefix and sequence keep device names out of the basename.
        let token = FileNamingRule::sanitize_token(title, 100);
        assert!(!token.is_empty() && token.chars().count() <= 100);
        assert!(!token.chars().any(char::is_whitespace));
        if title == "𠀀𠀁测试" {
            assert_eq!(token, title);
        }
        let name = rule
            .pattern
            .replace("{proj}", &rule.project_prefix)
            .replace("{seq}", &number)
            .replace("{title}", &token);
        assert_eq!(Path::new(&name).components().count(), 1);
        assert!(!name
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c)));
        assert!(!name.ends_with([' ', '.']) && name.ends_with(".png"));
        assert!(name.encode_utf16().count() <= 255);
        assert!(
            rule.target_dir
                .join(&name)
                .as_os_str()
                .to_string_lossy()
                .encode_utf16()
                .count()
                < 260
        );
        let base = name
            .split('.')
            .next()
            .unwrap()
            .trim_end()
            .to_ascii_uppercase();
        assert!(!matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL"));
        assert!(!(1..=9).any(|i| base == format!("COM{i}") || base == format!("LPT{i}")));
        captured.push(name);
    }
    assert_eq!(captured.iter().collect::<HashSet<_>>().len(), 500);
    let mut sorted: Vec<_> = captured.iter().rev().collect();
    sorted.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    assert!(sorted.into_iter().eq(&captured));
}

fn rule() -> ExcelLayoutRule {
    ExcelLayoutRule {
        xlsx_path: "audit.xlsx".into(),
        sheet_name_template: "图&片_{sheet_seq:02d}".into(),
        max_images_per_sheet: 4,
        start_cell: CellCoord { row: 1, col: 1 },
        step_policy: ExcelStepPolicy::Grid {
            grid_cols: 2,
            row_step: 4,
            col_step: 3,
        },
        cell_span: (4, 3),
        inner_margin_px: 4,
        anchor_mode: AnchorMode::TwoCellMoveAndSize,
        companion_writes: Vec::new(),
        route_policy: OfficeRoutePolicy::OfflineOoxmlOnly,
    }
}

fn rejects<T: std::fmt::Debug>(result: Result<T, AuditFailure>, part: &str, reason: &str) {
    let err = result.unwrap_err();
    assert_eq!(err.part, part, "{err}");
    assert!(err.reason.contains(reason), "{err}, expected {reason:?}");
}

#[test]
fn docx_zero_full_partial_and_multiple_pages() {
    for (shots, tables, breaks) in [(0, 0, 0), (1, 1, 0), (2, 1, 0), (3, 2, 1), (5, 3, 2)] {
        let summary = audit_docx_bytes(&word(shots).zip(), shots, 1, 2).unwrap();
        assert_eq!(
            (summary.drawings, summary.tables, summary.page_breaks),
            (shots, tables, breaks)
        );
        assert_eq!(summary.max_aspect_error, 0.0);
    }
    let two = word(2).zip();
    rejects(audit_docx_bytes(&two, 3, 1, 2), WORD, "expected 3 drawings");
    rejects(audit_docx_bytes(&two, 2, 1, 1), WORD, "missing page break");
}

#[test]
fn docx_each_required_part_must_exist_and_parse() {
    let valid = word(2);
    for part in ["[Content_Types].xml", "_rels/.rels", WORD, WORD_RELS] {
        let mut broken = valid.clone();
        broken.0.remove(part).unwrap();
        assert_eq!(
            audit_docx_bytes(&broken.zip(), 2, 1, 2).unwrap_err().part,
            part
        );
        broken.0.insert(part.into(), b"<root><bad></root>".to_vec());
        assert_eq!(
            audit_docx_bytes(&broken.zip(), 2, 1, 2).unwrap_err().part,
            part
        );
    }
    rejects(audit_docx_bytes(b"invalid archive", 0, 1, 1), "ZIP", "");
}

#[test]
fn docx_aspect_ratio_is_inclusive_and_uses_each_blips_own_ihdr() {
    let valid = word(2);
    for cx in [798000, 802000] {
        let exact = valid.replace(WORD, r#"cx="800000""#, &format!("cx=\"{cx}\""));
        let summary = audit_docx_bytes(&exact.zip(), 2, 1, 2).unwrap();
        assert_eq!(summary.max_aspect_error, 0.0025);
    }
    for cx in [797999, 802001] {
        let stretched = valid.replace(WORD, r#"cx="800000""#, &format!("cx=\"{cx}\""));
        rejects(
            audit_docx_bytes(&stretched.zip(), 2, 1, 2),
            WORD,
            "aspect ratio",
        );
    }
    let wrong_png = valid.replace(WORD, r#"r:embed="rId2""#, r#"r:embed="rId1""#);
    rejects(
        audit_docx_bytes(&wrong_png.zip(), 2, 1, 2),
        WORD,
        "drawing 2: aspect ratio",
    );
    let zero = valid.replace(WORD, r#"cy="400000""#, r#"cy="0""#);
    rejects(audit_docx_bytes(&zero.zip(), 2, 1, 2), WORD, "invalid cy");
}

#[test]
fn docx_rejects_bad_layout_and_misplaced_or_extra_breaks() {
    let valid = word(3);
    let at_end = format!("{BREAK}</w:body>");
    for (before, after, reason) in [
        (r#"w:type="fixed""#, r#"w:type="autofit""#, "must be fixed"),
        (r#"<w:tblLayout w:type="fixed"/>"#, "", "tblLayout"),
        ("</w:body>", &at_end, "misplaced page break"),
        (BREAK, "", "missing page break"),
        ("<wp:extent", "<a:extent", "wp:extent"),
        ("<w:drawing>", "<w:drawing><w:drawing/>", "nested drawing"),
    ] {
        let broken = valid.replace(WORD, before, after);
        rejects(audit_docx_bytes(&broken.zip(), 3, 1, 2), WORD, reason);
    }
    let moved =
        valid
            .replace(WORD, BREAK, "")
            .replace(WORD, "<w:body>", &format!("<w:body>{BREAK}"));
    rejects(
        audit_docx_bytes(&moved.zip(), 3, 1, 2),
        WORD,
        "misplaced page break",
    );
}

#[test]
fn docx_rejects_dangling_duplicate_external_and_misdirected_relationships() {
    let valid = word(2);
    for (part, before, after, failure_part, reason) in [
        (WORD, "rId2", "rId99", WORD_RELS, "rId99"),
        (WORD_RELS, "rId2", "rId1", WORD_RELS, "duplicate"),
        (
            WORD_RELS,
            "Target=",
            r#"TargetMode="External" Target="#,
            WORD_RELS,
            "internal image",
        ),
        (
            WORD_RELS,
            "media/p1.png",
            "media/missing.png",
            "word/media/missing.png",
            "",
        ),
        (
            WORD_RELS,
            "media/p1.png",
            "../xl/media/p1.png",
            "xl/media/p1.png",
            "word/media/",
        ),
        (
            WORD_RELS,
            "media/p1.png",
            "../../word/media/p1.png",
            WORD_RELS,
            "invalid target",
        ),
        (
            WORD,
            "</w:body>",
            r#"<a:blip r:embed="rId9"/></w:body>"#,
            WORD,
            "outside a shot",
        ),
    ] {
        let broken = valid.replace(part, before, after);
        rejects(
            audit_docx_bytes(&broken.zip(), 2, 1, 2),
            failure_part,
            reason,
        );
    }
}

#[test]
fn both_formats_reject_invalid_pngs_including_the_last_signature_byte() {
    for len in [0, 8, 33, usize::MAX] {
        let mut docx = word(2);
        let mut xlsx = excel(&[&GRID], "twoCell");
        let word_png = "word/media/p2.png";
        let excel_png = "xl/media/p1_4.png";
        for (file, path) in [(&mut docx, word_png), (&mut xlsx, excel_png)] {
            let bytes = file.0.get_mut(path).unwrap();
            if len == usize::MAX {
                bytes[7] ^= 1;
            } else {
                bytes.truncate(len);
            }
        }
        rejects(audit_docx_bytes(&docx.zip(), 2, 1, 2), word_png, "");
        rejects(audit_xlsx_bytes(&xlsx.zip(), &rule(), 4), excel_png, "");
    }
}

#[test]
fn xlsx_grid_touching_edges_empty_sheet_set_and_k_plus_one() {
    let empty = audit_xlsx_bytes(&excel(&[], "twoCell").zip(), &rule(), 0).unwrap();
    assert!(empty.sheet_names.is_empty() && empty.anchors == 0);
    let full = excel(&[&GRID], "twoCell");
    let first = audit_xlsx_bytes(&full.zip(), &rule(), 4).unwrap();
    assert_eq!(first.anchors_per_sheet, [4]);
    let five = excel(&[&GRID, &GRID[..1]], "twoCell");
    let summary = audit_xlsx_bytes(&five.zip(), &rule(), 5).unwrap();
    assert_eq!(summary.sheet_names, ["图&片_01", "图&片_02"]);
    assert_eq!(summary.anchors_per_sheet, [4, 1]);
    assert_eq!(summary.anchors, 5);
    // Relationship targets may be absolute package paths.
    let absolute = five.replace(DRAWING_RELS, "../media/", "/xl/media/");
    assert_eq!(
        audit_xlsx_bytes(&absolute.zip(), &rule(), 5).unwrap(),
        summary
    );
}

#[test]
fn xlsx_down_right_and_move_only() {
    let mut settings = rule();
    settings.anchor_mode = AnchorMode::OneCellMoveOnly;
    for (step, second) in [
        (ExcelStepPolicy::Down { row_step: 6 }, (1, 7, 4, 11)),
        (ExcelStepPolicy::Right { col_step: 5 }, (6, 1, 9, 5)),
    ] {
        settings.step_policy = step;
        let zip = excel(&[&[GRID[0], second]], "oneCell").zip();
        assert_eq!(audit_xlsx_bytes(&zip, &settings, 2).unwrap().anchors, 2);
        rejects(
            audit_xlsx_bytes(&zip, &rule(), 2),
            DRAWING,
            "editAs=twoCell",
        );
    }
}

#[test]
fn xlsx_rejects_wrong_sheet_count_name_distribution_and_reuse() {
    let four = excel(&[&GRID], "twoCell");
    rejects(
        audit_xlsx_bytes(&four.zip(), &rule(), 5),
        BOOK,
        "expected 2 sheets",
    );
    let early = excel(&[&GRID[..3], &GRID[..2]], "twoCell");
    rejects(
        audit_xlsx_bytes(&early.zip(), &rule(), 5),
        DRAWING,
        "expected 4 anchors, found 3",
    );
    let five = excel(&[&GRID, &GRID[..1]], "twoCell");
    let wrong_name = five.replace(BOOK, "片_02", "片_2");
    rejects(
        audit_xlsx_bytes(&wrong_name.zip(), &rule(), 5),
        BOOK,
        "unique name",
    );
    let reused = five.replace("xl/_rels/workbook.xml.rels", "sheet2.xml", "sheet1.xml");
    rejects(
        audit_xlsx_bytes(&reused.zip(), &rule(), 5),
        BOOK,
        "reused worksheet",
    );
    let reused = five.replace(
        "xl/worksheets/_rels/sheet2.xml.rels",
        "drawing2.xml",
        "drawing1.xml",
    );
    rejects(
        audit_xlsx_bytes(&reused.zip(), &rule(), 5),
        "xl/worksheets/sheet2.xml",
        "reused drawing",
    );
    let mut extra = five.clone();
    extra
        .0
        .insert("xl/drawings/drawing99.xml".into(), b"<bad/>".to_vec());
    rejects(audit_xlsx_bytes(&extra.zip(), &rule(), 5), BOOK, "orphaned");
}

#[test]
fn xlsx_rejects_bad_rows_including_duplicates_and_errors_on_later_sheets() {
    let five = excel(&[&GRID, &GRID[..1]], "twoCell");
    for (part, row, reason) in [
        (SHEET, r#"r="1""#, "strictly ascending"),
        ("xl/worksheets/sheet2.xml", r#"r="2""#, "strictly ascending"),
        (SHEET, "", "invalid row"),
        (SHEET, r#"r="X""#, "invalid row"),
    ] {
        let broken = five.replace(part, r#"r="10""#, row);
        rejects(audit_xlsx_bytes(&broken.zip(), &rule(), 5), part, reason);
    }
}

#[test]
fn xlsx_rejects_inexact_markers_overlaps_and_unsupported_anchors() {
    let valid = excel(&[&GRID], "twoCell");
    for (before, after, reason) in [
        (">1</xdr:col>", ">0</xdr:col>", "shot 0: expected"),
        (">1</xdr:row>", ">2</xdr:row>", "shot 0: expected"),
        (">4</xdr:col>", ">3</xdr:col>", "shot 0: expected"),
        (">5</xdr:row>", ">6</xdr:row>", "shot 0: expected"),
        (
            ">1</xdr:col>",
            ">1<!--split-->2</xdr:col>",
            "shot 0: expected",
        ),
        ("<xdr:col>1</xdr:col>", "", "one col"),
        (
            "<xdr:from><xdr:col>4",
            "<xdr:from><xdr:col>3",
            "shots 0 and 1 overlap",
        ),
    ] {
        let broken = valid.replace(DRAWING, before, after);
        rejects(audit_xlsx_bytes(&broken.zip(), &rule(), 4), DRAWING, reason);
    }
    let wrong_anchor = valid
        .replace(DRAWING, "<xdr:twoCellAnchor", "<xdr:oneCellAnchor")
        .replace(DRAWING, "</xdr:twoCellAnchor>", "</xdr:oneCellAnchor>");
    rejects(
        audit_xlsx_bytes(&wrong_anchor.zip(), &rule(), 4),
        DRAWING,
        "expected twoCellAnchor",
    );
    let mut invalid = rule();
    invalid.start_cell.row = u32::MAX;
    rejects(
        audit_xlsx_bytes(&valid.zip(), &invalid, 4),
        BOOK,
        "exceeds Excel grid",
    );
}

#[test]
fn xlsx_rejects_broken_image_links_and_orphan_embeds() {
    let valid = excel(&[&GRID], "twoCell");
    for (part, before, after, target, reason) in [
        (DRAWING, "rId4", "rId404", DRAWING_RELS, "rId404"),
        (
            DRAWING_RELS,
            "p1_2.png",
            "lost.png",
            "xl/media/lost.png",
            "",
        ),
        (
            DRAWING_RELS,
            "../media/",
            "../../word/media/",
            "word/media/p1_1.png",
            "xl/media/",
        ),
        (
            DRAWING,
            "</xdr:wsDr>",
            r#"<a:blip r:embed="rId9"/></xdr:wsDr>"#,
            DRAWING,
            "outside a shot",
        ),
    ] {
        let broken = valid.replace(part, before, after);
        rejects(audit_xlsx_bytes(&broken.zip(), &rule(), 4), target, reason);
    }
}

#[test]
fn static_lint_matches_explicit_pairwise_intersection_and_supplies_witnesses() {
    let mut settings = rule();
    for k in 1..=9 {
        settings.max_images_per_sheet = k;
        for policy in [
            ExcelStepPolicy::Down { row_step: 0 },
            ExcelStepPolicy::Down { row_step: 4 },
            ExcelStepPolicy::Right { col_step: 2 },
            ExcelStepPolicy::Right { col_step: 3 },
            ExcelStepPolicy::Grid {
                grid_cols: 3,
                row_step: 3,
                col_step: 3,
            },
            ExcelStepPolicy::Grid {
                grid_cols: 2,
                row_step: 1,
                col_step: 1,
            },
            ExcelStepPolicy::Grid {
                grid_cols: 0,
                row_step: 4,
                col_step: 0,
            },
        ] {
            settings.step_policy = policy;
            let overlap = |i, j| {
                let a = settings.resolve_slot(i).1;
                let b = settings.resolve_slot(j).1;
                (
                    4u32.saturating_sub(a.row.abs_diff(b.row)),
                    3u32.saturating_sub(a.col.abs_diff(b.col)),
                )
            };
            let collision = (0..k).any(|i| {
                (i + 1..k).any(|j| {
                    let (rows, cols) = overlap(i, j);
                    rows > 0 && cols > 0
                })
            });
            let warnings = lint_excel_rule_overlap(&settings);
            assert_eq!(!warnings.is_empty(), collision, "{policy:?}, K={k}");
            for w in warnings {
                assert!(w.first_slot < w.second_slot && w.second_slot < k);
                assert!(w.overlapping_rows > 0 && w.overlapping_cols > 0);
                assert_eq!(
                    overlap(w.first_slot, w.second_slot),
                    (w.overlapping_rows, w.overlapping_cols)
                );
            }
        }
    }
}
