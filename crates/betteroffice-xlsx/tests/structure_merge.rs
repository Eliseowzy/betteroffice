use betteroffice_xlsx::{
    CalculationOptions, CellRef, Error, Sheet, SheetId, Workbook, WorkbookModel,
    structure_merge::{
        Axis::{Column, Row},
        Change::{Delete, Input, Insert, RenameSheet},
        Reason, Replica, StateVector,
    },
};
use proptest::prelude::*;

const DATA: SheetId = SheetId(0);
const SUMMARY: SheetId = SheetId(1);
const OPTIONS: CalculationOptions = CalculationOptions {
    now_serial: Some(45200.0),
};

fn source() -> Vec<u8> {
    let model = WorkbookModel {
        sheets: vec![Sheet::new("Data"), Sheet::new("Summary")],
        ..Default::default()
    };
    let bytes = ooxml_opc::rezip_parts(&xlsx_parse::serialize_workbook(&model).unwrap()).unwrap();
    let mut wb = Workbook::open(&bytes).unwrap();
    wb.edit_cell(DATA, cell("B5"), "50", OPTIONS).unwrap();
    wb.edit_cell(DATA, cell("C5"), "=B5*2", OPTIONS).unwrap();
    wb.save().unwrap()
}

fn cell(a1: &str) -> CellRef {
    CellRef::parse_a1(a1).unwrap()
}
fn input(w: &mut Replica, sheet: SheetId, a1: &str, value: &str) {
    w.edit(
        sheet,
        Input {
            at: cell(a1),
            input: value.into(),
        },
    )
    .unwrap();
}
fn value(w: &Replica, a1: &str) -> String {
    w.workbook().cell(DATA, cell(a1)).unwrap().input
}
fn full(w: &Replica) -> Vec<u8> {
    w.update_since(&StateVector::default()).unwrap()
}

#[test]
fn three_replicas_map_formulas_and_duplicates_across_both_axes() {
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    let mut c = Replica::open(&bytes, 3, OPTIONS).unwrap();
    let stable = a.target(DATA, cell("B5")).unwrap();
    a.edit(
        DATA,
        Insert {
            axis: Row,
            at: 2,
            count: 3,
        },
    )
    .unwrap();
    b.edit(
        DATA,
        Insert {
            axis: Column,
            at: 1,
            count: 2,
        },
    )
    .unwrap();
    input(&mut b, DATA, "D5", "777");
    input(&mut c, SUMMARY, "A2", "=Data!$B$5+1");
    a.edit(
        DATA,
        RenameSheet {
            name: "Sales".into(),
        },
    )
    .unwrap();
    let updates = [full(&a), full(&b), full(&c)];
    for (peer, order) in [
        (&mut a, [2, 1, 1]),
        (&mut b, [0, 2, 0]),
        (&mut c, [1, 0, 1]),
    ] {
        for i in order {
            peer.receive(&updates[i]).unwrap();
        }
        assert_eq!(peer.target(DATA, cell("D8")).unwrap(), stable);
        assert_eq!(value(peer, "D8"), "777");
        assert_eq!(value(peer, "E8"), "=D8*2");
        let reopened = Workbook::open(&peer.workbook().save().unwrap()).unwrap();
        assert_eq!(
            reopened.cell(SUMMARY, cell("A2")).unwrap().input,
            "=Sales!$D$8+1"
        );
        assert!(peer.conflicts().is_empty());
    }
    assert_eq!(full(&a), full(&b));
    assert_eq!(full(&a), full(&c));
}

#[test]
fn delete_does_not_swallow_concurrent_insert_or_lose_concurrent_input() {
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    let removed = a
        .edit(
            DATA,
            Delete {
                axis: Row,
                at: 3,
                count: 3,
            },
        )
        .unwrap();
    b.edit(
        DATA,
        Insert {
            axis: Row,
            at: 4,
            count: 1,
        },
    )
    .unwrap();
    input(&mut b, DATA, "B5", "new");
    input(&mut b, DATA, "B6", "draft");
    let original = b.target(DATA, cell("B6")).unwrap();
    b.receive(&full(&a)).unwrap();
    a.receive(&full(&b)).unwrap();
    assert_eq!(value(&a, "B4"), "new");
    assert_eq!(value(&b, "B4"), "new");
    assert_eq!(a.conflicts(), b.conflicts());
    assert_eq!(a.conflicts().len(), 1);
    assert_eq!(a.conflicts()[0].target, original);
    assert_eq!(a.conflicts()[0].reason, Reason::Deleted(removed));
    assert_eq!(a.conflicts()[0].input, "draft");
}

#[test]
fn delayed_predecessor_and_competing_writes_survive_restart() {
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    a.edit(
        DATA,
        Insert {
            axis: Row,
            at: 1,
            count: 1,
        },
    )
    .unwrap();
    let first = full(&a);
    let first_vector = a.state_vector().clone();
    input(&mut a, DATA, "B6", "A");
    let second = a.update_since(&first_vector).unwrap();
    b.receive(&second).unwrap();
    assert_eq!(b.state_vector(), &StateVector::default());
    input(&mut b, DATA, "B5", "B");
    let mut restored = Replica::open(&bytes, 2, OPTIONS).unwrap();
    restored.receive(&full(&b)).unwrap();
    restored.receive(&first).unwrap();
    a.receive(&full(&restored)).unwrap();
    assert_eq!(a.conflicts(), restored.conflicts());
    assert_eq!(a.conflicts()[0].input, "B");
    assert_eq!(value(&restored, "B6"), "A");
    input(&mut restored, DATA, "B6", "resolved");
    a.receive(&restored.update_since(a.state_vector()).unwrap())
        .unwrap();
    assert_eq!(value(&a, "B6"), "resolved");
    assert!(a.conflicts().is_empty());
}

#[test]
fn invalid_edits_and_actor_collisions_cannot_mutate_the_previous_projection() {
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 1, OPTIONS).unwrap();
    input(&mut a, DATA, "B5", "A");
    input(&mut b, DATA, "B5", "B");
    let before = full(&a);
    assert!(matches!(
        a.receive(&full(&b)),
        Err(Error::ClientIdConflict(1))
    ));
    assert!(
        a.edit(
            DATA,
            Delete {
                axis: Column,
                at: u32::MAX,
                count: 1
            }
        )
        .is_err()
    );
    assert!(a.receive(b"bad").is_err());
    let other = Replica::open(&b.workbook().save().unwrap(), 3, OPTIONS).unwrap();
    assert!(a.receive(&full(&other)).is_err());
    assert_eq!(full(&a), before);
    assert_eq!(value(&a, "B5"), "A");
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: std::env::var("PROPTEST_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(32),
        rng_seed: proptest::test_runner::RngSeed::Fixed(std::env::var("PROPTEST_RNG_SEED").ok().and_then(|n| n.parse().ok()).unwrap_or(0x51_e7)),
        ..ProptestConfig::default()
    })]
    #[test]
    fn overlapping_deletes_preserve_only_unobserved_inserts(
        a in 0u32..8, b in 0u32..8, at in 0u32..12, count in 1u32..4
    ) {
        let bytes=source();
        let mut left=Replica::open(&bytes,10,OPTIONS).unwrap();
        let mut right=Replica::open(&bytes,20,OPTIONS).unwrap();
        let mut writer=Replica::open(&bytes,30,OPTIONS).unwrap();
        left.edit(DATA,Delete{axis:Row,at:a,count:3}).unwrap();
        right.edit(DATA,Delete{axis:Row,at:b,count:3}).unwrap();
        writer.edit(DATA,Insert{axis:Row,at,count}).unwrap();
        let inserted=writer.target(DATA,CellRef::new(at,0)).unwrap();
        let l=full(&left);
        let r=full(&right);
        let w=full(&writer);
        left.receive(&w).unwrap();
        left.receive(&r).unwrap();
        right.receive(&l).unwrap();
        right.receive(&w).unwrap();
        let rank=(0..at).filter(|n| !(a..a+3).contains(n) && !(b..b+3).contains(n)).count() as u32;
        prop_assert_eq!(left.target(DATA,CellRef::new(rank,0)).unwrap(),inserted);
        prop_assert_eq!(right.target(DATA,CellRef::new(rank,0)).unwrap(),inserted);
        prop_assert_eq!(full(&left),full(&right));
    }
}

#[test]
fn concurrent_batches_keep_order_and_identity_when_followup_edits_arrive() {
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    for (peer, letters) in [(&mut a, ["a", "b"]), (&mut b, ["c", "d"])] {
        peer.edit(
            DATA,
            Insert {
                axis: Row,
                at: 2,
                count: 2,
            },
        )
        .unwrap();
        input(peer, DATA, "A3", letters[0]);
        input(peer, DATA, "A4", letters[1]);
    }
    a.receive(&full(&b)).unwrap();
    b.receive(&full(&a)).unwrap();
    for peer in [&a, &b] {
        assert_eq!(
            ["A3", "A4", "A5", "A6"].map(|a| value(peer, a)),
            ["a", "b", "c", "d"]
        );
    }
    let target = b.target(DATA, cell("A5")).unwrap();
    input(&mut b, DATA, "A5", "follow");
    a.edit(
        DATA,
        Delete {
            axis: Row,
            at: 1,
            count: 3,
        },
    )
    .unwrap();
    a.receive(&b.update_since(a.state_vector()).unwrap())
        .unwrap();
    assert_eq!(value(&a, "A2"), "follow");
    assert_eq!(a.target(DATA, cell("A2")).unwrap(), target);
}

#[test]
fn deletion_of_formula_target_rewrites_references_instead_of_reusing_the_next_cell() {
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    a.edit(
        DATA,
        Delete {
            axis: Row,
            at: 4,
            count: 1,
        },
    )
    .unwrap();
    input(&mut b, DATA, "A1", "=B5");
    input(&mut b, DATA, "B6", "next");
    a.receive(&full(&b)).unwrap();
    assert_eq!(value(&a, "B5"), "next");
    assert_eq!(value(&a, "A1"), "=#REF!");
}

#[test]
fn replay_preserves_branch_bases_and_rejects_unknown_prefixes() {
    use betteroffice_xlsx::structure_merge::Branch;
    let bytes = source();
    let mut replica = Replica::open(&bytes, 9, OPTIONS).unwrap();
    let edit = |at: &str, input: &str| {
        (
            DATA,
            Input {
                at: cell(at),
                input: input.into(),
            },
        )
    };
    let branches = vec![
        Branch {
            actor: 1,
            observed: 0,
            edits: vec![(
                DATA,
                Insert {
                    axis: Row,
                    at: 2,
                    count: 2,
                },
            )],
        },
        Branch {
            actor: 2,
            observed: 0,
            edits: vec![edit("B5", "42"), edit("C5", "=B5+3")],
        },
        Branch {
            actor: 1,
            observed: 2,
            edits: vec![edit("D7", "=C7")],
        },
    ];
    assert!(
        replica
            .replay(vec![Branch {
                actor: 8,
                observed: 1,
                edits: vec![edit("A1", "lost")]
            }])
            .is_err()
    );
    replica.replay(branches).unwrap();
    assert_eq!(value(&replica, "B7"), "42");
    assert_eq!(value(&replica, "C7"), "=B7+3");
    assert_eq!(value(&replica, "D7"), "=C7");
    let mut other = Replica::open(&bytes, 5, OPTIONS).unwrap();
    other.receive(&full(&replica)).unwrap();
    assert_eq!(value(&other, "B7"), "42");
}

#[test]
fn same_name_inserts_follow_author_coordinates_and_move_with_formulas() {
    use betteroffice_xlsx::structure_merge::Change::{AddSheet, MoveSheet};
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    for (peer, value) in [(&mut a, "101"), (&mut b, "202")] {
        peer.edit(
            DATA,
            AddSheet {
                name: "Sales".into(),
            },
        )
        .unwrap();
        input(peer, DATA, "B3", value);
    }
    let key = b.target(DATA, cell("B3")).unwrap();
    input(&mut b, SheetId(2), "A1", "=Sales!B3");
    a.edit(DATA, MoveSheet { to: 2 }).unwrap();
    let right = full(&b);
    b.receive(&full(&a)).unwrap();
    a.receive(&right).unwrap();
    for w in [&a, &b] {
        let slot = (0..4)
            .map(SheetId)
            .find(|s| w.target(*s, cell("B3")).unwrap() == key)
            .unwrap();
        let reopened = Workbook::open(&w.workbook().save().unwrap()).unwrap();
        assert_eq!(reopened.cell(slot, cell("B3")).unwrap().input, "202");
        let sum = reopened
            .model()
            .sheets
            .iter()
            .position(|s| s.name == "Summary")
            .unwrap();
        assert_eq!(
            reopened
                .cell(SheetId(sum as u32), cell("A1"))
                .unwrap()
                .input,
            "='Sales (2)'!B3"
        );
    }
    assert_eq!(full(&a), full(&b));
}

#[test]
fn sheet_deletion_retains_concurrent_input_and_rewrites_formula() {
    use betteroffice_xlsx::structure_merge::Change::DeleteSheet;
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    a.edit(DATA, DeleteSheet).unwrap();
    input(&mut b, DATA, "B5", "900");
    input(&mut b, SUMMARY, "A1", "=Data!B5");
    a.receive(&full(&b)).unwrap();
    b.receive(&full(&a)).unwrap();
    for w in [&a, &b] {
        assert_eq!(w.workbook().sheet_count(), 1);
        assert_eq!(w.conflicts()[0].input, "900");
        assert!(value(w, "A1").contains("#REF!"));
    }
}

#[test]
fn chart_move_and_title_merge_on_the_original_frame() {
    use betteroffice_xlsx::structure_merge::Change::{Chart, MoveChart};
    let bytes = include_bytes!("../../../packages/xlsx/test-fixtures/charts.xlsx");
    let mut a = Replica::open(bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(bytes, 2, OPTIONS).unwrap();
    let frame = a.workbook().model().sheets[0].charts[0].frame_id();
    a.edit(
        DATA,
        MoveChart {
            frame: frame.clone(),
            dx: 100,
            dy: 55,
        },
    )
    .unwrap();
    let anchor = a.workbook().model().sheets[0].charts[0].anchor;
    b.edit(
        DATA,
        Chart {
            frame,
            edit: betteroffice_xlsx::ChartEdit::SetChartTitle {
                title: Some("Sales".into()),
            },
        },
    )
    .unwrap();
    b.receive(&full(&a)).unwrap();
    a.receive(&full(&b)).unwrap();
    for w in [&a, &b] {
        let saved = Workbook::open(&w.workbook().save().unwrap()).unwrap();
        assert_eq!(saved.model().sheets[0].charts[0].anchor, anchor);
        assert_eq!(
            saved.charts(DATA).unwrap()[0].title.as_deref(),
            Some("Sales")
        );
    }
}

#[test]
fn undo_uses_the_actor_and_refuses_to_drop_a_dependent_edit() {
    use betteroffice_xlsx::structure_merge::Change::Undo;
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    let insert = Insert {
        axis: Row,
        at: 2,
        count: 1,
    };
    a.edit(DATA, insert.clone()).unwrap();
    input(&mut b, DATA, "B5", "990");
    a.receive(&full(&b)).unwrap();
    a.edit(DATA, Undo { sequence: 1 }).unwrap();
    assert_eq!(value(&a, "B5"), "990");
    let op = a.edit(DATA, insert).unwrap();
    b.receive(&full(&a)).unwrap();
    input(&mut b, DATA, "B3", "protected");
    a.receive(&full(&b)).unwrap();
    assert!(
        a.edit(
            DATA,
            Undo {
                sequence: op.sequence
            }
        )
        .is_err()
    );
    assert!(a.edit(DATA, Undo { sequence: 0 }).is_err());
    assert_eq!(value(&a, "B3"), "protected");
}

#[test]
fn checkpoints_only_compact_a_settled_frontier_and_fence_old_updates() {
    use betteroffice_xlsx::structure_merge::Checkpoint;
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    input(&mut a, DATA, "B3", "draft");
    let update = full(&a);
    assert!(a.checkpoint(&[b.state_vector().clone()]).is_err());
    b.receive(&update).unwrap();
    let point = a
        .checkpoint(&[a.state_vector().clone(), b.state_vector().clone()])
        .unwrap();
    let mut data = serde_json::to_value(&point).unwrap();
    let mut compact: Replica = serde_json::from_value::<Checkpoint>(data.clone())
        .unwrap()
        .open(3)
        .unwrap();
    assert_eq!(compact.state_vector(), &StateVector::default());
    assert!(compact.receive(&update).is_err());
    assert_eq!(
        compact.workbook().cell(DATA, cell("B3")).unwrap().input,
        "draft"
    );
    data["bytes"][0] = serde_json::json!(0);
    assert!(
        serde_json::from_value::<Checkpoint>(data)
            .unwrap()
            .open(3)
            .is_err()
    );
}

#[test]
fn concurrent_last_sheet_deletes_do_not_remove_the_survivor_on_later_insert() {
    use betteroffice_xlsx::structure_merge::Change::{AddSheet, DeleteSheet};
    let bytes = source();
    let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
    let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
    a.edit(DATA, DeleteSheet).unwrap();
    b.edit(SUMMARY, DeleteSheet).unwrap();
    a.receive(&full(&b)).unwrap();
    b.receive(&full(&a)).unwrap();
    assert_eq!(a.sheet_key(DATA).unwrap(), b.sheet_key(DATA).unwrap());
    assert_eq!(a.conflicts()[0].reason, Reason::LastSheet);
    a.edit(
        DATA,
        AddSheet {
            name: "Later".into(),
        },
    )
    .unwrap();
    assert_eq!(a.workbook().sheet_count(), 2);
}

#[test]
fn late_writes_resolve_against_the_pre_undo_grid() {
    use betteroffice_xlsx::structure_merge::Change::Undo;
    let bytes = source();
    for inserted in [true, false] {
        let mut a = Replica::open(&bytes, 1, OPTIONS).unwrap();
        let mut b = Replica::open(&bytes, 2, OPTIONS).unwrap();
        let op = if inserted {
            Insert {
                axis: Row,
                at: 2,
                count: 1,
            }
        } else {
            Delete {
                axis: Row,
                at: 2,
                count: 1,
            }
        };
        a.edit(DATA, op).unwrap();
        b.receive(&full(&a)).unwrap();
        a.edit(DATA, Undo { sequence: 1 }).unwrap();
        input(&mut a, DATA, "A3", "post");
        input(&mut b, DATA, "B3", "before");
        input(&mut b, DATA, if inserted { "B6" } else { "B4" }, "mapped");
        let left = full(&a);
        a.receive(&full(&b)).unwrap();
        b.receive(&left).unwrap();
        for w in [&a, &b] {
            assert_eq!(value(w, "B5"), "mapped");
            assert_eq!(value(w, "A3"), "post");
            if inserted {
                assert_eq!(w.conflicts()[0].input, "before");
            } else {
                assert_eq!(value(w, "B4"), "before");
                assert!(w.conflicts().is_empty());
            }
        }
    }
}

#[test]
fn rename_frees_the_original_name_before_a_subsequent_insertion() {
    use betteroffice_xlsx::structure_merge::Change::AddSheet;
    let mut a = Replica::open(&source(), 1, OPTIONS).unwrap();
    a.edit(
        DATA,
        RenameSheet {
            name: "Renamed".into(),
        },
    )
    .unwrap();
    a.edit(
        DATA,
        AddSheet {
            name: "Data".into(),
        },
    )
    .unwrap();
    assert_eq!(a.workbook().model().sheets[0].name, "Data");
    assert_eq!(a.workbook().model().sheets[1].name, "Renamed");
}

#[test]
fn series_name_and_values_merge_independently_after_reopening() {
    use betteroffice_xlsx::{ChartEdit, ChartSeriesName, structure_merge::Change};
    let bytes = include_bytes!("../../../packages/xlsx/test-fixtures/charts.xlsx");
    let mut a = Replica::open(bytes, 10, OPTIONS).unwrap();
    let mut b = Replica::open(bytes, 20, OPTIONS).unwrap();
    let frame = a.workbook().model().sheets[0].charts[0].frame_id();
    let series = |name, values| Change::Chart {
        frame: frame.clone(),
        edit: ChartEdit::SetSeries {
            series: 0,
            name,
            categories: None,
            values,
        },
    };
    a.edit(
        DATA,
        series(Some(ChartSeriesName::Literal { text: "Net".into() }), None),
    )
    .unwrap();
    b.edit(DATA, series(None, Some("Charts!$C$2:$C$5".into())))
        .unwrap();
    let left = full(&a);
    let right = full(&b);
    a.receive(&right).unwrap();
    b.receive(&left).unwrap();
    for peer in [&a, &b] {
        assert!(peer.conflicts().is_empty());
        let reopened = Workbook::open(&peer.workbook().save().unwrap()).unwrap();
        let charts = reopened.charts(DATA).unwrap();
        let item = &charts[0].series[0];
        assert_eq!(item.name.as_deref(), Some("Net"));
        assert_eq!(item.value_ref.as_deref(), Some("Charts!$C$2:$C$5"));
    }
}
