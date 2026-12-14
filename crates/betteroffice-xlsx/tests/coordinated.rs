use betteroffice_xlsx::{
    CalculationOptions, CellRef, Error, Op, Sheet, SheetId, Workbook, WorkbookModel,
};

const DATA: SheetId = SheetId(0);
const CALC: CalculationOptions = CalculationOptions { now_serial: None };

fn source() -> Vec<u8> {
    let model = WorkbookModel {
        sheets: vec![Sheet::new("Data")],
        ..Default::default()
    };
    ooxml_opc::rezip_parts(&xlsx_parse::serialize_workbook(&model).unwrap()).unwrap()
}

fn cell(a1: &str) -> CellRef {
    CellRef::parse_a1(a1).unwrap()
}

fn insert() -> Op {
    Op::InsertRows {
        sheet: DATA,
        at: 1,
        count: 1,
    }
}

#[test]
fn old_updates_cannot_land_on_shifted_cells() {
    let bytes = source();
    let mut host = Workbook::open_collaborative(&bytes, 1).unwrap();
    let mut peer = Workbook::open_collaborative(&bytes, 2).unwrap();
    let old = host.collaboration_epoch().unwrap().to_owned();
    let stale = host.version();
    peer.edit_cell(DATA, cell("B3"), "500", CALC).unwrap();
    peer.edit_cell(DATA, cell("C3"), "=B3*2", CALC).unwrap();
    let update = peer.encode_diff_v1(&host.encode_state_vector_v1()).unwrap();
    host.apply_epoch_update_v1(&old, &update, CALC).unwrap();
    assert_ne!(host.version(), stale);
    assert!(
        host.restructure_collaborative(&stale, vec![insert()], CALC)
            .is_err()
    );
    let next = host
        .restructure_collaborative(&host.version(), vec![insert()], CALC)
        .unwrap();
    let epoch = host.collaboration_epoch().unwrap().to_owned();
    assert_ne!(old, epoch);
    assert!(matches!(
        host.apply_epoch_update_v1(&old, &update, CALC),
        Err(Error::CollaborativeStructureChanged)
    ));
    assert_eq!(host.cell(DATA, cell("B3")).unwrap().input, "");
    let mut fresh = Workbook::open_collaborative(&next, 2).unwrap();
    assert_eq!(fresh.cell(DATA, cell("C4")).unwrap().input, "=B4*2");
    assert_eq!(fresh.cell(DATA, cell("B4")).unwrap().input, "500");
    fresh.edit_cell(DATA, cell("B4"), "600", CALC).unwrap();
    host.apply_epoch_update_v1(
        &epoch,
        &fresh
            .encode_diff_v1(&host.encode_state_vector_v1())
            .unwrap(),
        CALC,
    )
    .unwrap();
    let saved = Workbook::open(&host.save().unwrap()).unwrap();
    assert_eq!(saved.cell(DATA, cell("B4")).unwrap().input, "600");
}

#[test]
fn refused_batch_leaves_room_and_edits_intact() {
    let mut host = Workbook::open_collaborative(&source(), 1).unwrap();
    host.edit_cell(DATA, cell("B3"), "42", CALC).unwrap();
    let before = host.save().unwrap();
    let version = host.version();
    let epoch = host.collaboration_epoch().unwrap().to_owned();
    assert!(
        host.restructure_collaborative(
            &version,
            vec![insert(), Op::RemoveSheet { index: 0 }],
            CALC
        )
        .is_err()
    );
    assert_eq!(host.version(), version);
    assert_eq!(host.collaboration_epoch().unwrap(), epoch);
    assert_eq!(host.save().unwrap(), before);
}

#[test]
fn coordinated_sheet_changes_and_column_edits_round_trip() {
    let mut host = Workbook::open_collaborative(&source(), 1).unwrap();
    host.edit_cell(DATA, cell("B3"), "42", CALC).unwrap();
    let ops = vec![
        Op::InsertCols {
            sheet: DATA,
            at: 0,
            count: 2,
        },
        Op::DeleteCols {
            sheet: DATA,
            at: 0,
            count: 1,
        },
        Op::DeleteRows {
            sheet: DATA,
            at: 0,
            count: 1,
        },
        Op::RenameSheet {
            sheet: DATA,
            name: "Sales".into(),
        },
        Op::AddSheet {
            index: 0,
            name: "Other".into(),
        },
        Op::MoveSheet { from: 0, to: 1 },
        Op::RemoveSheet { index: 1 },
    ];
    for op in ops {
        host.restructure_collaborative(&host.version(), vec![op], CALC)
            .unwrap();
    }
    assert_eq!(host.sheet_entries()[0].name, "Sales");
    assert_eq!(host.cell(DATA, cell("C2")).unwrap().input, "42");
}

#[test]
fn chart_title_survives_reopening_the_new_room() {
    use betteroffice_xlsx::{ChartEdit, ChartMutation};
    let source = include_bytes!("../../../packages/xlsx/test-fixtures/charts.xlsx");
    let mut host = Workbook::open_collaborative(source, 1).unwrap();
    let edit = ChartMutation {
        sheet: DATA,
        chart: 0,
        edit: ChartEdit::SetChartTitle {
            title: Some("Revenue".into()),
        },
    };
    let next = host
        .edit_charts_coordinated(&host.version(), vec![edit], CALC)
        .unwrap();
    let peer = Workbook::open_collaborative(&next, 2).unwrap();
    assert_eq!(
        peer.charts(DATA).unwrap()[0].title.as_deref(),
        Some("Revenue")
    );
}

#[test]
fn missing_predecessor_blocks_rebuild_until_delivered() {
    let bytes = source();
    let mut peer = Workbook::open_collaborative(&bytes, 2).unwrap();
    let mut host = Workbook::open_collaborative(&bytes, 1).unwrap();
    let epoch = host.collaboration_epoch().unwrap().to_owned();
    peer.edit_cell(DATA, cell("B3"), "10", CALC).unwrap();
    let first = peer.encode_diff_v1(&host.encode_state_vector_v1()).unwrap();
    let before = peer.encode_state_vector_v1();
    peer.edit_cell(DATA, cell("B3"), "20", CALC).unwrap();
    let second = peer.encode_diff_v1(&before).unwrap();
    host.apply_epoch_update_v1(&epoch, &second, CALC).unwrap();
    assert!(matches!(
        host.restructure_collaborative(&host.version(), vec![insert()], CALC),
        Err(Error::CollaborativeState(_))
    ));
    host.apply_epoch_update_v1(&epoch, &first, CALC).unwrap();
    host.restructure_collaborative(&host.version(), vec![insert()], CALC)
        .unwrap();
    assert_eq!(host.cell(DATA, cell("B4")).unwrap().input, "20");
}

use betteroffice_xlsx::{CoordinatedChange, CoordinationError, StructureBarrier};
use std::time::Duration;
const NOW: Duration = Duration::ZERO;

fn prepare(barrier: &mut StructureBarrier, book: &Workbook, id: &str) {
    barrier
        .prepare(
            book,
            id,
            &book.version(),
            [1, 2],
            CoordinatedChange::Structure(vec![insert()]),
            NOW,
        )
        .unwrap();
}

#[test]
fn barrier_persists_before_publish_and_handles_retries() {
    let mut book = Workbook::open_collaborative(&source(), 3).unwrap();
    let epoch = book.collaboration_epoch().unwrap().to_owned();
    book.adopt_peer_version("11111111111111111111111111111111-0")
        .unwrap();
    assert_eq!(book.collaboration_epoch().unwrap(), epoch);
    book.edit_cell(DATA, cell("B3"), "77", CALC).unwrap();
    let mut b = StructureBarrier::default();
    prepare(&mut b, &book, "a");
    assert!(matches!(
        b.commit(&mut book, "a", NOW, CALC, |_| unreachable!()),
        Err(CoordinationError::WaitingForPeers)
    ));
    for p in [1, 2] {
        b.acknowledge("a", p, NOW).unwrap();
    }
    assert!(
        b.commit(&mut book, "a", NOW, CALC, |_| Err(Error::Package(
            "disk full".into()
        )))
        .is_err()
    );
    assert_eq!(book.collaboration_epoch().unwrap(), epoch);
    prepare(&mut b, &book, "b");
    for p in [2, 1] {
        b.acknowledge("b", p, NOW).unwrap();
    }
    b.commit(&mut book, "b", NOW, CALC, |commit| {
        let (before, ..) = Workbook::restore_recovery_checkpoint(&commit.previous_checkpoint)?;
        assert_eq!(before.cell(DATA, cell("B3"))?.input, "77");
        assert_eq!(
            Workbook::open(&commit.baseline)?
                .cell(DATA, cell("B4"))?
                .input,
            "77"
        );
        Ok(())
    })
    .unwrap();
    b.commit(&mut book, "b", NOW, CALC, |_| unreachable!())
        .unwrap();
    assert_eq!(book.cell(DATA, cell("B4")).unwrap().input, "77");
    assert_ne!(book.collaboration_epoch().unwrap(), epoch);
}

#[test]
fn barrier_cancellation_timeout_and_concurrent_edit() {
    let mut book = Workbook::open_collaborative(&source(), 3).unwrap();
    let mut b = StructureBarrier::default();
    prepare(&mut b, &book, "a");
    assert!(!b.cancel("other"));
    assert!(b.cancel("a"));
    prepare(&mut b, &book, "b");
    assert!(matches!(
        b.acknowledge("b", 1, Duration::from_secs(10)),
        Err(CoordinationError::TimedOut)
    ));
    prepare(&mut b, &book, "c");
    for p in [1, 2] {
        b.acknowledge("c", p, NOW).unwrap();
    }
    book.edit_cell(DATA, cell("B3"), "42", CALC).unwrap();
    assert!(matches!(
        b.commit(&mut book, "c", NOW, CALC, |_| unreachable!()),
        Err(CoordinationError::Stale)
    ));
    assert_eq!(book.cell(DATA, cell("B3")).unwrap().input, "42");
}

#[test]
fn workspace_objects_survive_reordering_recovery_and_rollback() {
    for source in [
        &include_bytes!("../../../packages/xlsx/test-fixtures/charts.xlsx")[..],
        &include_bytes!("../../../packages/xlsx/test-fixtures/defined-names.xlsx")[..],
    ] {
        let (mut book, mut barrier) = StructureBarrier::open_room(source, 1, None).unwrap();
        let original = barrier.object_keys(&book).unwrap();
        let (other, other_barrier) = StructureBarrier::open_room(source, 2, None).unwrap();
        assert_eq!(original, other_barrier.object_keys(&other).unwrap());
        assert!(barrier.object_keys(&other).is_err());
        let end = book.sheet_count();
        let ops = vec![
            Op::AddSheet {
                index: end,
                name: "Extra".into(),
            },
            Op::MoveSheet { from: end, to: 0 },
            Op::RenameSheet {
                sheet: SheetId(1),
                name: "Renamed".into(),
            },
        ];
        barrier
            .prepare(
                &book,
                "move",
                &book.version(),
                [],
                CoordinatedChange::Structure(ops),
                NOW,
            )
            .unwrap();
        let mut durable = None;
        barrier
            .commit(&mut book, "move", NOW, CALC, |commit| {
                let (previous, room) = StructureBarrier::restore_room(
                    &commit.previous_checkpoint,
                    &commit.previous_identity,
                )?;
                assert_eq!(room.object_keys(&previous)?, original);
                durable = Some((commit.baseline.clone(), commit.identity.clone()));
                Ok(())
            })
            .unwrap();
        let next = barrier.object_keys(&book).unwrap();
        assert_eq!(&next.sheets[1..], original.sheets);
        assert_eq!(&next.charts[1..], original.charts);
        assert_eq!(next.tables, original.tables);
        assert_eq!(next.names, original.names);
        let (baseline, mut sidecar) = durable.unwrap();
        let (peer, room) = StructureBarrier::open_room(&baseline, 3, Some(&sidecar)).unwrap();
        assert_eq!(room.object_keys(&peer).unwrap(), next);
        assert!(StructureBarrier::open_room(source, 4, Some(&sidecar)).is_err());
        sidecar[0] ^= 1;
        assert!(StructureBarrier::open_room(&baseline, 4, Some(&sidecar)).is_err());
    }
}
