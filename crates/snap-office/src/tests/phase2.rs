use super::*;
use roxmltree::Document;
use serde_json::Value;

const WORD_MANIFEST: &str = "docProps/snapmatrix_word.json";
const EXCEL_MANIFEST: &str = "docProps/snapmatrix_excel.json";

#[test]
fn empty_word_template_and_initial_page_jump_do_not_add_a_cover() {
    let dir = tempdir().unwrap();
    let rule = word(dir.path());
    write_template(&rule.docx_path,&[
        ("[Content_Types].xml",br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#),
        ("word/document.xml",br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/><w:sectPr/></w:body></w:document>"#),
    ]);
    let before = fs::read(&rule.docx_path).unwrap();
    let receipt = PlacementPlan::new(OfficeTarget::Word(&rule), 97, 9)
        .unwrap()
        .insert(PNG, &meta())
        .unwrap();
    let output = read(&rule.docx_path, "word/document.xml");
    assert_eq!(output.matches("<w:tbl>").count(), 1);
    assert!(output.contains("SnapMatrix 3") && !output.contains("<w:br "));
    assert_eq!(fs::read(receipt.backup_path.unwrap()).unwrap(), before);
}

#[test]
fn compact_dispatch_retries_do_not_change_the_contiguous_offline_position() {
    let dir = tempdir().unwrap();
    let rule = word(dir.path());
    let target = OfficeTarget::Word(&rule);
    let first = dispatch_office_capture(target, PNG, &meta(), 45, 99).unwrap();
    let before = fs::read(&rule.docx_path).unwrap();
    let retry = dispatch_office_capture(target, PNG, &meta(), 45, 99).unwrap();
    assert_eq!(retry, first);
    assert_eq!(fs::read(&rule.docx_path).unwrap(), before);
    let OfficeInsertReport::Word(second) =
        dispatch_office_capture(target, PNG, &meta(), 45, 100).unwrap()
    else {
        panic!()
    };
    assert_eq!((second.total_images, second.slot_in_page_1based), (2, 2));
}

#[test]
fn unsigned_legacy_manifests_check_observable_geometry_before_migration() {
    let dir = tempdir().unwrap();
    let w = word(dir.path());
    let mut e = excel(dir.path());
    e.companion_writes.truncate(1);
    append_image_to_docx(&w, PNG, &meta(), 9).unwrap();
    append_image_to_xlsx(&e, PNG, &meta(), 9).unwrap();
    let mut changed_w = w.clone();
    changed_w.grid_rows_per_page = 1;
    let mut changed_e = e.clone();
    changed_e.start_cell.row = 10;
    for (target, changed, manifest, version) in [
        (
            OfficeTarget::Word(&w),
            OfficeTarget::Word(&changed_w),
            WORD_MANIFEST,
            1,
        ),
        (
            OfficeTarget::Excel(&e),
            OfficeTarget::Excel(&changed_e),
            EXCEL_MANIFEST,
            2,
        ),
    ] {
        let path = target.path();
        let mut data: Value = serde_json::from_str(&read(path, manifest)).unwrap();
        data.as_object_mut().unwrap().remove("layout_signature");
        data["shots"][0].as_object_mut().unwrap().remove("op_id");
        if version == 1 {
            data["version"] = 1.into();
            data.as_object_mut().unwrap().remove("template");
            data["parts"]
                .as_object_mut()
                .unwrap()
                .remove("word/media/snap_0001.png");
        }
        replace_part(path, manifest, &serde_json::to_vec(&data).unwrap());
        let before = fs::read(path).unwrap();
        let changed = PlacementPlan::new(changed, 11, 2).unwrap();
        assert!(changed
            .insert(PNG, &meta())
            .unwrap_err()
            .to_string()
            .contains("layout-version"));
        assert_eq!(fs::read(path).unwrap(), before);
        let next = PlacementPlan::resume(target, 11).unwrap();
        assert_eq!(next.logical_slot(), 1);
        next.advance(SlotAdvanceOp::SkipOneSlot)
            .unwrap()
            .insert(PNG, &meta())
            .unwrap();
        let upgraded: Value = serde_json::from_str(&read(path, manifest)).unwrap();
        assert_eq!(upgraded["version"], 3);
        assert!(upgraded["layout_signature"].is_object());
        assert_eq!(upgraded["shots"][0]["logical_slot"], 0);
        assert_eq!(upgraded["shots"][1]["logical_slot"], 2);
    }
}

#[cfg(windows)]
#[test]
fn live_path_selection_formula_undo_and_lost_reply_use_actual_worker() {
    let dir = Path::new(r"C:\Mock");
    let mut e = excel(dir);
    e.companion_writes.truncate(1);
    e.companion_writes[0].value_template = "{seq}".into();
    let mut w = word(dir);
    w.caption_template = None;
    for (target, script, fixture) in [
        (
            OfficeTarget::Excel(&e),
            build_excel_com_script(&e, dir, &meta(), 57, 0),
            include_str!("mock_hosts.ps1"),
        ),
        (
            OfficeTarget::Word(&w),
            build_word_com_script(&w, dir, &meta(), 57, 0),
            include_str!("mock_word.ps1"),
        ),
    ] {
        let data: Value = serde_json::from_str(script.lines().nth(2).unwrap()).unwrap();
        // Replace only the discovery boundary with local objects. Exercise the
        // real path selection, mutation, tag readback and worker reply parser.
        let begin = script.find("function Get-SnapApps").unwrap();
        let end = script.find("$wordTarget = $null").unwrap();
        let mut code = script;
        code.replace_range(begin..end, "function Get-SnapApps { $apps }\n$d | Add-Member NoteProperty reconcileOnly ([bool]$Uncertain)\n");
        assert!(!code.contains("GetActiveObject") && !code.contains("AccessibleObjectFromWindow"));
        let request = format!(
            "function Invoke-MockInsert {{ param([switch]$Uncertain)\n{code}\n}}\n{fixture}"
        );
        let reply = dual_router::worker::request(&request, &mut false).unwrap();
        let receipt = dual_router::live::receipt(target, &data, reply).unwrap();
        assert_eq!(
            (receipt.written_image_count, receipt.next_logical_slot),
            (1, 1)
        );
        assert!(receipt.replayed && !receipt.saved_on_disk);
        assert_eq!(receipt.route, OfficeRoute::LiveCom);
        assert_eq!(receipt.op_id, "sm-57-0");
    }
}

fn template(rule: &ExcelLayoutRule, content: &str) {
    let sheet = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{content}</worksheet>"#
    );
    write_template(&rule.xlsx_path, &[
        ("[Content_Types].xml", br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#),
        ("xl/workbook.xml", br#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Audit_01" sheetId="1" r:id="rId3"/></sheets></workbook>"#),
        ("xl/_rels/workbook.xml.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#),
        ("xl/worksheets/sheet1.xml",sheet.as_bytes()),
    ]);
}

#[test]
fn word_gap_survives_restart_and_keeps_independent_sequence() {
    let dir = tempdir().unwrap();
    let mut r = word(dir.path());
    r.caption_template = Some("case {seq:04d}".into());
    let target = OfficeTarget::Word(&r);
    let first = PlacementPlan::new(target, 41, 0).unwrap();
    let preview = first.precheck(&meta()).unwrap();
    assert!(!r.docx_path.exists());
    let one = first.insert(PNG, &meta()).unwrap();
    assert_eq!(preview, one.location);
    assert_eq!((one.written_image_count, one.next_logical_slot), (1, 1));
    let data: Value = serde_json::from_str(&read(&r.docx_path, WORD_MANIFEST)).unwrap();
    assert_eq!(data["version"], 2);
    assert!(data["shots"][0].get("logical_slot").is_none());
    let before = fs::read(&r.docx_path).unwrap();
    let third = PlacementPlan::resume(target, 72)
        .unwrap()
        .advance(SlotAdvanceOp::SkipOneSlot)
        .unwrap();
    assert_eq!((third.logical_slot(), third.seq()), (2, 72));
    assert_eq!(fs::read(&r.docx_path).unwrap(), before);
    let two = third.insert(PNG, &meta()).unwrap();
    assert_eq!(
        (
            two.written_image_count,
            two.logical_slot,
            two.next_logical_slot
        ),
        (2, 2, 3)
    );
    let fourth = PlacementPlan::resume(target, 73).unwrap();
    assert_eq!(fourth.logical_slot(), 3);
    let three = dispatch_planned_capture(&fourth, PNG, &meta()).unwrap();
    assert_eq!(
        (
            three.written_image_count,
            three.logical_slot,
            three.next_logical_slot
        ),
        (3, 3, 4)
    );
    assert!(three.saved_on_disk && !three.replayed);
    assert_eq!(three.route, OfficeRoute::OfflineOoxml);
    let InsertLocation::Word(pos) = three.location else {
        panic!()
    };
    assert_eq!((pos.page_1based, pos.slot_in_page_1based), (1, 4));
    let data: Value = serde_json::from_str(&read(&r.docx_path, WORD_MANIFEST)).unwrap();
    assert_eq!(data["version"], 3);
    assert_eq!(
        data["shots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["logical_slot"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [0, 2, 3]
    );
    let source = read(&r.docx_path, "word/document.xml");
    let doc = Document::parse(&source).unwrap();
    let cells = doc
        .descendants()
        .filter(|n| n.has_tag_name("tc"))
        .collect::<Vec<_>>();
    assert_eq!(cells.len(), 4);
    let captions = cells
        .iter()
        .map(|c| {
            c.descendants()
                .find(|n| n.has_tag_name("t"))
                .and_then(|n| n.text())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        captions,
        [
            Some("case 0041"),
            None,
            Some("case 0072"),
            Some("case 0073")
        ]
    );
    assert_eq!(
        cells
            .iter()
            .map(|c| c
                .descendants()
                .filter(|n| n.has_tag_name("drawing"))
                .count())
            .collect::<Vec<_>>(),
        [1, 0, 1, 1]
    );
    assert!(!source.contains("<w:br"));
    let next = PlacementPlan::resume(target, 1).unwrap();
    assert_eq!(next.logical_slot(), 4);
    let InsertLocation::Word(preview) = next.precheck(&meta()).unwrap() else {
        panic!()
    };
    assert_eq!((preview.page_1based, preview.slot_in_page_1based), (2, 1));
    let next = append_image_to_docx(&r, PNG, &meta(), 1).unwrap();
    assert_eq!(
        (
            next.page_1based,
            next.slot_in_page_1based,
            next.total_images
        ),
        (2, 1, 4)
    );
}

#[test]
fn force_from_page_start_never_emits_empty_physical_pages() {
    let dir = tempdir().unwrap();
    let r = word(dir.path());
    let target = OfficeTarget::Word(&r);
    let force = SlotAdvanceOp::ForceNextPageOrSheet;
    assert_eq!(force.apply(0, 4).unwrap(), 4);
    assert_eq!(force.apply(4, 4).unwrap(), 8);
    assert_eq!(SlotAdvanceOp::NextSlot.apply(0, 4).unwrap(), 1);
    assert!(force.apply(u32::MAX - 1, 4).is_err());
    assert!(force.apply(0, 0).is_err());
    PlacementPlan::new(target, 1, 0)
        .unwrap()
        .insert(PNG, &meta())
        .unwrap();
    let jump = PlacementPlan::resume(target, 2)
        .unwrap()
        .advance(force)
        .unwrap()
        .advance(force)
        .unwrap();
    assert_eq!(jump.logical_slot(), 8);
    jump.insert(PNG, &meta()).unwrap();
    let doc = read(&r.docx_path, "word/document.xml");
    assert_eq!(doc.matches("<w:tbl>").count(), 2);
    assert_eq!(doc.matches(r#"<w:br w:type="page"/>"#).count(), 1);
    assert!(doc.contains(r#"<w:tblCaption w:val="SnapMatrix 3"/>"#));
    assert!(!doc.contains("SnapMatrix 2"));
    assert!(doc.contains("snap_0002.png"));
}

#[test]
fn force_sheet_uses_quota_not_number_of_images() {
    let dir = tempdir().unwrap();
    let mut r = excel(dir.path());
    r.max_images_per_sheet = 8;
    let target = OfficeTarget::Excel(&r);
    PlacementPlan::new(target, 6, 0)
        .unwrap()
        .insert(PNG, &meta())
        .unwrap();
    let plan = PlacementPlan::resume(target, 90)
        .unwrap()
        .advance(SlotAdvanceOp::ForceNextPageOrSheet)
        .unwrap();
    let result = plan.insert(PNG, &meta()).unwrap();
    assert_eq!(
        (
            result.logical_slot,
            result.next_logical_slot,
            result.written_image_count
        ),
        (8, 9, 2)
    );
    let InsertLocation::Excel(pos) = result.location else {
        panic!()
    };
    assert_eq!(
        (
            pos.sheet_name.as_str(),
            pos.coord.to_a1().as_str(),
            pos.slot_in_sheet_1based
        ),
        ("Audit_02", "B2", 1)
    );
    let book = read(&r.xlsx_path, "xl/workbook.xml");
    let workbook = Document::parse(&book).unwrap();
    assert_eq!(
        workbook
            .descendants()
            .filter(|n| n.has_tag_name("sheet"))
            .map(|n| n.attribute("name").unwrap())
            .collect::<Vec<_>>(),
        ["Audit_01", "Audit_02"]
    );
    assert!(read(&r.xlsx_path,"xl/_rels/workbook.xml.rels").contains(r#"Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml""#));
    assert!(read(&r.xlsx_path, "xl/worksheets/_rels/sheet2.xml.rels")
        .contains("../drawings/drawing2.xml"));
    for sheet in 1..=2 {
        let source = read(&r.xlsx_path, &format!("xl/drawings/drawing{sheet}.xml"));
        let drawing = Document::parse(&source).unwrap();
        let mut starts = drawing.descendants().filter(|n| n.has_tag_name("from"));
        let from = starts.next().unwrap();
        assert!(starts.next().is_none());
        for key in ["col", "row"] {
            assert_eq!(
                from.children()
                    .find(|n| n.has_tag_name(key))
                    .unwrap()
                    .text(),
                Some("1")
            );
        }
    }
    assert!(read(&r.xlsx_path, "xl/drawings/_rels/drawing2.xml.rels")
        .contains("../media/snap_0002.png"));
    assert!(read(&r.xlsx_path, "xl/worksheets/sheet2.xml").contains("<t>90</t>"));
    assert_eq!(PlacementPlan::resume(target, 91).unwrap().logical_slot(), 9);
}

#[test]
fn template_formula_or_value_conflict_names_address_and_does_not_touch_file() {
    let dir = tempdir().unwrap();
    let r = excel(dir.path());
    for (row, address, value) in [
        (6, "B6", "<f>SUM(B2:B5)</f>"),
        (2, "B2", "<f>1+1</f><v>2</v>"),
        (2, "B2", "<v>0</v>"),
        (6, "B6", "<is><t>user</t></is>"),
    ] {
        template(
            &r,
            &format!(r#"<sheetData><row r="{row}"><c r="{address}">{value}</c></row></sheetData>"#),
        );
        let before = fs::read(&r.xlsx_path).unwrap();
        let plan = PlacementPlan::new(OfficeTarget::Excel(&r), 1, 0).unwrap();
        for err in [
            plan.precheck(&meta()).unwrap_err(),
            plan.insert(PNG, &meta()).unwrap_err(),
            append_image_to_xlsx(&r, PNG, &meta(), 1).unwrap_err(),
        ] {
            let text = err.to_string();
            assert!(text.contains(address), "{text}");
            if value.contains("<f>") {
                assert!(text.contains("formula"), "{text}");
            }
        }
        assert_eq!(fs::read(&r.xlsx_path).unwrap(), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn custom_dimensions_drive_fill_rect_and_first_backup_is_never_clobbered() {
    let dir = tempdir().unwrap();
    let r = excel(dir.path());
    template(
        &r,
        r#"<cols><col min="2" max="3" width="20" customWidth="1"/></cols><sheetData><row r="2" ht="30" customHeight="1"/><row r="6"><c r="B6" s="2"/></row></sheetData>"#,
    );
    let before = fs::read(&r.xlsx_path).unwrap();
    let old = dir.path().join("audit.xlsx.bak");
    fs::write(&old, b"prior backup").unwrap();
    let target = OfficeTarget::Excel(&r);
    let receipt = PlacementPlan::resume(target, 11)
        .unwrap()
        .insert(PNG, &meta())
        .unwrap();
    let backup = receipt.backup_path.unwrap();
    assert_eq!(fs::read(&backup).unwrap(), before);
    assert_eq!(fs::read(&old).unwrap(), b"prior backup");
    let source = read(&r.xlsx_path, "xl/drawings/drawing1.xml");
    let doc = Document::parse(&source).unwrap();
    let rect = doc
        .descendants()
        .find(|n| n.has_tag_name("fillRect"))
        .unwrap();
    let [l, t, right, b] =
        ["l", "t", "r", "b"].map(|k| rect.attribute(k).unwrap().parse::<f64>().unwrap() / 100000.);
    // Width = 140 + 140 + 64, height = 40 + 20 + 20 + 20 (96 DPI).
    let width = 340. * (1. - l - right);
    let height = 96. * (1. - t - b);
    assert!((width / height - 16. / 9.).abs() < 0.0001, "{source}");
    assert!((4. + 340. * (l - right)).abs() < 0.005);
    assert!((4. + 96. * (t - b)).abs() < 0.005);
    assert!(
        read(&r.xlsx_path, "xl/worksheets/sheet1.xml").contains(r#"r="B6" s="2" t="inlineStr""#)
    );
    let second = PlacementPlan::new(target, 12, 4)
        .unwrap()
        .insert(PNG, &meta())
        .unwrap();
    assert_eq!(second.backup_path, None);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn replay_checks_identity_payload_and_returns_current_cursor_without_rewriting() {
    let dir = tempdir().unwrap();
    let w = word(dir.path());
    let e = excel(dir.path());
    for target in [OfficeTarget::Word(&w), OfficeTarget::Excel(&e)] {
        let plan = PlacementPlan::new(target, 77, 2)
            .unwrap()
            .with_op_id("case-77")
            .unwrap();
        let first = plan.insert(PNG, &meta()).unwrap();
        let before = fs::read(target.path()).unwrap();
        let again = plan.insert(PNG, &meta()).unwrap();
        assert!(again.replayed && again.saved_on_disk);
        assert_eq!(again.location, first.location);
        assert_eq!(again.op_id, "case-77");
        assert_eq!(again.written_image_count, 1);
        assert_eq!(again.next_logical_slot, 3);
        assert!(plan.insert(TALL, &meta()).is_err());
        assert!(PlacementPlan::new(target, 77, 3)
            .unwrap()
            .with_op_id("case-77")
            .unwrap()
            .insert(PNG, &meta())
            .is_err());
        assert_eq!(fs::read(target.path()).unwrap(), before);
        PlacementPlan::new(target, 78, 4)
            .unwrap()
            .insert(PNG, &meta())
            .unwrap();
        let retry = plan.insert(PNG, &meta()).unwrap();
        assert_eq!(
            (
                retry.logical_slot,
                retry.written_image_count,
                retry.next_logical_slot
            ),
            (2, 2, 5)
        );
        assert!(retry.replayed);
        let part = match target {
            OfficeTarget::Word(_) => "word/document.xml",
            OfficeTarget::Excel(_) => "xl/drawings/drawing1.xml",
        };
        assert_eq!(
            read(target.path(), part)
                .matches("SnapMatrix:op=case-77:slot=2")
                .count(),
            1
        );
    }
}

#[test]
fn stale_plan_unknown_version_and_layout_changes_are_read_only() {
    let dir = tempdir().unwrap();
    let mut w = word(dir.path());
    let stale = PlacementPlan::new(OfficeTarget::Word(&w), 2, 1).unwrap();
    append_image_to_docx(&w, PNG, &meta(), 1).unwrap();
    assert!(stale
        .insert(PNG, &meta())
        .unwrap_err()
        .to_string()
        .contains("version"));
    let before = fs::read(&w.docx_path).unwrap();
    for change_grid in [true, false] {
        w.grid_cols_per_page = if change_grid { 3 } else { 2 };
        if !change_grid {
            w.page_margins_mm.2 = 11.;
        }
        let message = append_image_to_docx(&w, PNG, &meta(), 2)
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("layout-version mismatch") && message.contains("copy as new"),
            "{message}"
        );
    }
    assert_eq!(fs::read(&w.docx_path).unwrap(), before);
    let mut r = excel(dir.path());
    append_image_to_xlsx(&r, PNG, &meta(), 1).unwrap();
    let before = fs::read(&r.xlsx_path).unwrap();
    r.start_cell.row = 3;
    assert!(append_image_to_xlsx(&r, PNG, &meta(), 2)
        .unwrap_err()
        .to_string()
        .contains("layout-version"));
    r.start_cell.row = 1;
    r.step_policy = ExcelStepPolicy::Down { row_step: 5 };
    assert!(append_image_to_xlsx(&r, PNG, &meta(), 2)
        .unwrap_err()
        .to_string()
        .contains("layout-version"));
    assert_eq!(fs::read(&r.xlsx_path).unwrap(), before);
    let mut data: Value = serde_json::from_str(&read(&r.xlsx_path, EXCEL_MANIFEST)).unwrap();
    data["version"] = 4.into();
    replace_part(
        &r.xlsx_path,
        EXCEL_MANIFEST,
        &serde_json::to_vec(&data).unwrap(),
    );
    let future = fs::read(&r.xlsx_path).unwrap();
    assert!(append_image_to_xlsx(&r, PNG, &meta(), 2)
        .unwrap_err()
        .to_string()
        .contains("manifest version"));
    assert_eq!(fs::read(&r.xlsx_path).unwrap(), future);
}

#[test]
fn zero_steps_bounds_and_reserved_cells_are_rejected() {
    let dir = tempdir().unwrap();
    let mut e = excel(dir.path());
    for policy in [
        ExcelStepPolicy::Down { row_step: 0 },
        ExcelStepPolicy::Right { col_step: 0 },
        ExcelStepPolicy::Grid {
            grid_cols: 0,
            row_step: 1,
            col_step: 1,
        },
    ] {
        e.step_policy = policy;
        assert!(append_image_to_xlsx(&e, PNG, &meta(), 1).is_err());
    }
    e.step_policy = ExcelStepPolicy::Down { row_step: 3 };
    for start in ["XFD1", "A1048576"] {
        e.start_cell = CellCoord::parse_a1(start).unwrap();
        assert!(append_image_to_xlsx(&e, PNG, &meta(), 1).is_err());
    }
    assert!(!e.xlsx_path.exists());
    e.start_cell = CellCoord::parse_a1("B2").unwrap();
    e.companion_writes.clear();
    append_image_to_xlsx(&e, PNG, &meta(), 1).unwrap();
    let before = fs::read(&e.xlsx_path).unwrap();
    assert!(append_image_to_xlsx(&e, PNG, &meta(), 2)
        .unwrap_err()
        .to_string()
        .contains("overlaps image"));
    assert_eq!(fs::read(&e.xlsx_path).unwrap(), before);
    let mut r = excel(dir.path());
    r.xlsx_path = dir.path().join("other.xlsx");
    r.companion_writes[0].row_offset = 2;
    assert!(append_image_to_xlsx(&r, PNG, &meta(), 1)
        .unwrap_err()
        .to_string()
        .contains("B4"));
    r.companion_writes[0].row_offset = 5;
    let target = OfficeTarget::Excel(&r);
    PlacementPlan::new(target, 1, 0)
        .unwrap()
        .insert(PNG, &meta())
        .unwrap();
    assert!(PlacementPlan::new(target, 2, 2)
        .unwrap()
        .insert(PNG, &meta())
        .unwrap_err()
        .to_string()
        .contains("B7"));
    assert!(PlacementPlan::new(target, 2, 1)
        .unwrap()
        .precheck(&meta())
        .unwrap_err()
        .to_string()
        .contains("E2"));
}
