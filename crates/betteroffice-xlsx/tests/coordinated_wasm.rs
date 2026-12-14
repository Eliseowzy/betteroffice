use betteroffice_xlsx::{CalculationOptions, CellRef, Op, SheetId, Workbook};
#[test]
#[ignore = "requires Bun and generated XLSX WASM"]
fn coordinated_wasm_roundtrip() {
    let dir = std::env::temp_dir().join(format!("betteroffice-peer-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut h = Workbook::open_collaborative(
        include_bytes!("../../../packages/xlsx/test-fixtures/sample.xlsx"),
        1,
    )
    .unwrap();
    for i in 0..2 {
        std::fs::write(dir.join("vector"), h.encode_state_vector_v1()).unwrap();
        assert!(
            std::process::Command::new("bun")
                .current_dir(&dir)
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../packages/xlsx/scripts/coordinated-peer.ts"
                ))
                .env("NEXT", i.to_string())
                .status()
                .unwrap()
                .success()
        );
        let epoch = h.collaboration_epoch().unwrap().to_owned();
        h.apply_epoch_update_v1(
            &epoch,
            &std::fs::read(dir.join("update")).unwrap(),
            CalculationOptions::default(),
        )
        .unwrap();
        if i == 0 {
            let bytes = h
                .restructure_collaborative(
                    &h.version(),
                    vec![Op::InsertRows {
                        sheet: SheetId(0),
                        at: 1,
                        count: 1,
                    }],
                    CalculationOptions::default(),
                )
                .unwrap();
            std::fs::write(dir.join("next.xlsx"), bytes).unwrap();
        }
    }
    assert_eq!(
        h.cell(SheetId(0), CellRef::parse_a1("B4").unwrap())
            .unwrap()
            .input,
        "After"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires Bun and generated XLSX WASM"]
fn offline_structure_wasm_roundtrip() {
    use betteroffice_xlsx::structure_merge::{Axis, Change, Replica};
    let dir = std::env::temp_dir().join(format!("betteroffice-offline-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = include_bytes!("../../../packages/xlsx/test-fixtures/sample.xlsx");
    let mut host = Replica::open(source, 1, CalculationOptions::default()).unwrap();
    host.edit(
        SheetId(0),
        Change::Insert {
            axis: Axis::Row,
            at: 2,
            count: 2,
        },
    )
    .unwrap();
    host.edit(
        SheetId(0),
        Change::Input {
            at: CellRef::parse_a1("C7").unwrap(),
            input: "=B7".into(),
        },
    )
    .unwrap();
    std::fs::write(
        dir.join("native"),
        host.update_since(&Default::default()).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.join("native-vector"),
        serde_json::to_vec(host.state_vector()).unwrap(),
    )
    .unwrap();
    assert!(
        std::process::Command::new("bun")
            .current_dir(&dir)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../packages/xlsx/scripts/offline-peer.ts"
            ))
            .status()
            .unwrap()
            .success()
    );
    let delta = std::fs::read(dir.join("delta")).unwrap();
    host.receive(&delta).unwrap();
    host.receive(&delta).unwrap();
    assert!(host.conflicts().is_empty());
    let wasm = Workbook::open(&std::fs::read(dir.join("wasm.xlsx")).unwrap()).unwrap();
    for (addr, expected) in [("D7", "Offline"), ("E7", "=D7")] {
        let at = CellRef::parse_a1(addr).unwrap();
        for book in [host.workbook(), &wasm] {
            assert_eq!(
                book.cell(SheetId(1), CellRef::new(0, 0)).unwrap().input,
                "Forecast value"
            );
            assert_eq!(book.cell(SheetId(0), at).unwrap().input, expected);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
