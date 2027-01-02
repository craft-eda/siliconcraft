//! Semantic, ownership and allocation checks for the shared graph prefix.
use super::*;
use crate::source::{CellModel, PinKind, SrcCell, SrcPinRec, TimingSource};
use crate::source::{build::SourceBuildPlan, input_build::InputBuildPlan, netlist::NetlistSource};
use crate::testdb::{Fixture, leaf};
use craft_db::{PortDir, Snapshot};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

thread_local! {
    static FAIL_AT: Cell<Option<usize>> = const { Cell::new(None) };
    static CANCEL_AT: RefCell<Option<(&'static str,usize,Job)>> = const { RefCell::new(None) };
}
pub(super) fn fail_reserve(_: &'static str) -> bool {
    FAIL_AT.with(|v| match v.get() {
        Some(0) => {
            v.set(None);
            true
        }
        Some(n) => {
            v.set(Some(n - 1));
            false
        }
        None => false,
    })
}
pub(super) fn cancel_at(stage: &'static str) {
    CANCEL_AT.with(|v| {
        if let Some((target, left, job)) = &mut *v.borrow_mut()
            && *target == stage
            && *left > 0
        {
            *left -= 1;
            if *left == 0 {
                job.cancel();
            }
        }
    });
}
struct Hooks;
impl Drop for Hooks {
    fn drop(&mut self) {
        FAIL_AT.with(|v| v.set(None));
        CANCEL_AT.with(|v| *v.borrow_mut() = None);
    }
}
fn pin(id: u32, cell: Option<u32>, lib_pin: Option<u16>) -> SrcPinRec {
    SrcPinRec {
        id: SrcPin(id),
        kind: PinKind::CellIn,
        cell,
        lib_pin,
    }
}
fn synthetic() -> GraphInput {
    GraphInput {
        pins: vec![
            pin(2, Some(0), Some(1)),
            pin(7, None, None),
            pin(9, Some(0), Some(0)),
        ],
        cells: vec![SrcCell {
            model: CellModel::Arcs(Vec::new()),
        }],
        nets: Vec::new(),
    }
}
fn expected(input: &GraphInput) -> GraphIndex {
    let src: Vec<SrcPin> = input.pins.iter().map(|p| p.id).collect();
    let mut pos_of = vec![NONE; src.last().map_or(0, |p| p.0 as usize + 1)];
    for (i, p) in src.iter().enumerate() {
        pos_of[p.0 as usize] = u32::try_from(i).unwrap();
    }
    let cell_pairs = input
        .pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.cell?, (p.lib_pin?, u32::try_from(i).unwrap()))))
        .collect();
    GraphIndex {
        src,
        pos_of,
        cell_pairs,
    }
}
fn assert_arrays(actual: &GraphIndex, expected: &GraphIndex) {
    assert_eq!(actual.src, expected.src);
    assert_eq!(actual.pos_of, expected.pos_of);
    assert_eq!(actual.cell_pairs, expected.cell_pairs);
}
fn assert_diag(failure: &BuildFailure, code: &str, text: &str) {
    let BuildFailure::Diagnostic(d) = failure else {
        panic!("expected diagnostic: {failure:?}");
    };
    assert_eq!(d.code().as_str(), code);
    assert_eq!(d.message, text);
}
fn sparse(dead: usize, live: usize, ports_only: bool) -> Snapshot {
    let mut fx = Fixture::new();
    let top = fx.top;
    let cell = fx.cell("INV");
    fx.edit(|tx| {
        let net = tx.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
        for i in 0..dead {
            let inst = leaf(tx, top, &format!("dead{i}"), cell, &[("A", net)]);
            tx.delete_inst(inst).unwrap();
        }
        if !ports_only {
            for i in 0..live {
                leaf(tx, top, &format!("live{i}"), cell, &[("A", net)]);
            }
            let inst = tx
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    "disconnected",
                    top,
                    craft_db::MasterRef::LibCell(cell),
                )
                .unwrap();
            tx.add_pin(inst, "Y").unwrap();
        }
        for i in 0..2 {
            let port = tx
                .add_port(top, &format!("port{i}"), None, PortDir::Output)
                .unwrap();
            tx.connect_port(port, Some(net)).unwrap();
        }
    });
    fx.snap()
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "hand-counted hierarchy uses its pin and net labels"
)]
fn hierarchy_preserves_leaf_ids_holes_and_ports_after_raw_pin_base() {
    let mut fx = Fixture::new();
    let top = fx.top;
    let cell = fx.cell("INV");
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let n = t.add_net(craft_db::ROOT_SCOPE, "n", sub).unwrap();
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
        let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        let q = t.add_port(sub, "q", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        t.connect_port(q, Some(m)).unwrap();
        leaf(t, sub, "g", cell, &[("A", n), ("Y", m)]);
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
        let b = t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap();
        let i = t.add_port(top, "i", None, PortDir::Input).unwrap();
        let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
        t.connect_port(i, Some(a)).unwrap();
        t.connect_port(o, Some(b)).unwrap();
        let inst = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "u",
                top,
                craft_db::MasterRef::Module(sub),
            )
            .unwrap();
        for (name, net) in [("p", a), ("q", b)] {
            let p = t.add_pin(inst, name).unwrap();
            t.connect(p, Some(net)).unwrap();
        }
    });
    let snap = fx.snap();
    let upstream = Job::default();
    let source = SourceBuildPlan::inspect(&snap, &upstream)
        .unwrap()
        .materialize(&upstream, |_| Ok::<_, ()>(()))
        .unwrap();
    let pair = InputBuildPlan::inspect(&source, &upstream)
        .unwrap()
        .materialize(&upstream, |_| Ok::<_, ()>(()))
        .unwrap();
    let job = Job::new(Some(0));
    let owner = GraphIndexPlan::inspect(&pair, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let index = owner.outcome.as_ref().unwrap();
    assert_eq!(index.src, [SrcPin(0), SrcPin(1), SrcPin(6), SrcPin(7)]);
    assert_eq!(index.pos_of, [0, 1, NONE, NONE, NONE, NONE, 2, 3]);
    assert_eq!(index.cell_pairs, [(0, (0, 0)), (0, (1, 1))]);
    assert_arrays(index, &expected(pair.graph_input().unwrap()));
    assert_eq!(job.progress().done, 0);
}

#[test]
fn empty_pair_has_zero_array_backing_and_only_error_allowance() {
    let fx = Fixture::new();
    let snap = fx.snap();
    let upstream = Job::default();
    let source = SourceBuildPlan::inspect(&snap, &upstream)
        .unwrap()
        .materialize(&upstream, |_| Ok::<_, ()>(()))
        .unwrap();
    let pair = InputBuildPlan::inspect(&source, &upstream)
        .unwrap()
        .materialize(&upstream, |_| Ok::<_, ()>(()))
        .unwrap();
    let job = Job::new(Some(0));
    let b = GraphIndexPlan::inspect(&pair, &job).unwrap().bounds();
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let owner = GraphIndexPlan::inspect(&pair, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let index = owner.outcome.as_ref().unwrap();
        assert_eq!(index.src, [] as [SrcPin; 0]);
        assert_eq!(index.pos_of, [] as [u32; 0]);
        assert_eq!(index.cell_pairs, [] as [CellPair; 0]);
        assert_eq!(owner.retained_bytes(), 0);
        drop(owner);
    });
    assert_eq!((b.source_ids, b.positions, b.cell_pairs), (0, 0, 0));
    assert_eq!(b.peak, b.error_text);
    assert_eq!(b.error_text, PIN_RANGE.len());
    assert!(seen.valid);
    assert_eq!((seen.peak_bytes, seen.live_bytes), (0, 0));
    assert_eq!(job.progress().done, 0);
}

#[test]
fn prior_packed_and_source_failures_are_the_same_borrowed_diagnostic_without_admission() {
    for packing in [false, true] {
        let mut fx = Fixture::new();
        let top = fx.top;
        let cell = fx.cell("INV");
        fx.edit(|tx| {
            let n = tx.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
            leaf(tx, top, "bad", cell, &[("missing", n)]);
        });
        let mut snap = fx.snap();
        if packing {
            let libs = Arc::make_mut(snap.design.libs.as_mut().unwrap());
            Arc::make_mut(
                &mut Arc::make_mut(&mut libs.libs[0].library).masters[0].arcs[0].tables,
            )
            .rise_transition = None;
        }
        let upstream = Job::default();
        let source = SourceBuildPlan::inspect(&snap, &upstream)
            .unwrap()
            .materialize(&upstream, |_| Ok::<_, ()>(()))
            .unwrap();
        let pair = InputBuildPlan::inspect(&source, &upstream)
            .unwrap()
            .materialize(&upstream, |_| Ok::<_, ()>(()))
            .unwrap();
        let expected = match pair.outcome().unwrap_err() {
            InputFailureRef::Diagnostic(d) => {
                assert!(!packing);
                assert_eq!(d.code().as_str(), "TIM0106");
                assert_eq!(d.message, "pin `bad/missing` is not a pin of cell `INV`");
                d
            }
            InputFailureRef::Packed(crate::delay::PackedFailureRef::Diagnostic(d)) => {
                assert!(packing);
                d
            }
            e => panic!("unexpected failure {e:?}"),
        };
        let job = Job::new(Some(0));
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let Err(err) = GraphIndexPlan::inspect(&pair, &job) else {
                panic!("prior failure accepted");
            };
            let actual = match err {
                GraphIndexPlanError::Input(
                    InputFailureRef::Diagnostic(d)
                    | InputFailureRef::Packed(crate::delay::PackedFailureRef::Diagnostic(d)),
                ) => d,
                e => panic!("failure changed {e:?}"),
            };
            assert!(std::ptr::eq(actual, expected));
        });
        assert!(seen.valid);
        assert_eq!((seen.peak_bytes, seen.live_bytes), (0, 0));
        assert_eq!(job.progress().done, 0);
    }
}

#[test]
fn late_error_overlaps_all_three_arrays_and_callback_cancel_uses_charged_text() {
    let mut input = synthetic();
    input.pins[2].cell = Some(31);
    for callback_cancel in [false, true] {
        let job = Job::new(Some(0));
        let plan = GraphIndexPlan::inspect_input(&input, &job).unwrap();
        let b = plan.bounds();
        let held = Cell::new(0);
        let pair_live = Cell::new(true);
        let mut retained = 0;
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let owner = plan
                .materialize(&job, |n| {
                    held.set(n);
                    if callback_cancel {
                        job.cancel();
                    }
                    Ok::<_, ()>(Credit {
                        held: &held,
                        pair: &pair_live,
                    })
                })
                .unwrap();
            let expected = if callback_cancel {
                CANCELLED
            } else {
                "pin 9 names cell 31, which does not exist"
            };
            assert_diag(
                owner.outcome.as_ref().unwrap_err(),
                if callback_cancel {
                    "KRN0003"
                } else {
                    "TIM0001"
                },
                expected,
            );
            retained = owner.retained_bytes();
            assert_eq!(retained, expected.len());
            assert_eq!(craft_alloc_probe::current_live_bytes(), Some(retained));
            drop(owner);
        });
        assert!(seen.valid);
        assert_eq!(seen.live_bytes, 0);
        assert!(seen.peak_bytes <= b.peak);
        let arrays = if callback_cancel {
            0
        } else {
            b.source_ids + b.positions + b.cell_pairs
        };
        assert_eq!(seen.peak_bytes, arrays + retained);
        eprintln!(
            "index late callback_cancel={callback_cancel}: bound={} peak={} retained={retained}",
            b.peak, seen.peak_bytes
        );
        assert_eq!(held.get(), 0);
        assert_eq!(job.progress().done, 0);
    }
}

#[test]
fn duplicate_library_pin_and_missing_net_pin_stay_after_the_prefix() {
    let mut toy = crate::testdb::Toy::default();
    let cell = toy.cell(Vec::new());
    let first = toy.add_pin("first", PinKind::CellIn, Some((cell, 0)));
    toy.add_pin("second", PinKind::CellIn, Some((cell, 0)));
    toy.add_net("bad", Some(first), &[SrcPin(99)]);
    let job = Job::default();
    legacy_index(&toy.input, &job).unwrap();
    let e = super::super::Graph::build(&toy.input, &crate::delay::PackedLib::default(), &job, &toy)
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert_eq!(e.message, "cell 0 has two pins with the same number");
    assert_eq!(job.progress().done, 0);
    toy.input.pins[1].lib_pin = Some(1);
    legacy_index(&toy.input, &job).unwrap();
    let e = super::super::Graph::build(&toy.input, &crate::delay::PackedLib::default(), &job, &toy)
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert_eq!(e.message, "a net names source pin 99, which has no record");
    assert_eq!(job.progress().done, 2);
}

#[test]
fn sparse_real_pairs_match_every_old_prefix_element_without_charging_work() {
    for (dead, live, ports_only) in [
        (0, 0, true),
        (0, 3, false),
        (4096, 1, false),
        (3, 113, false),
    ] {
        let snap = sparse(dead, live, ports_only);
        let upstream = Job::default();
        let source = SourceBuildPlan::inspect(&snap, &upstream)
            .unwrap()
            .materialize(&upstream, |_| Ok::<_, ()>(()))
            .unwrap();
        let pair = InputBuildPlan::inspect(&source, &upstream)
            .unwrap()
            .materialize(&upstream, |_| Ok::<_, ()>(()))
            .unwrap();
        let input = pair.graph_input().unwrap();
        let packed = crate::delay::PackedLib::build(snap.design.libs.as_deref().unwrap())
            .unwrap()
            .0;
        let old = NetlistSource::new(&snap)
            .unwrap()
            .input(&packed, &Job::default())
            .unwrap();
        assert_eq!(*input, old);
        for budget in [None, Some(0)] {
            let job = Job::new(budget);
            job.set_total(91);
            let before = job.progress();
            let plan = GraphIndexPlan::inspect(&pair, &job).unwrap();
            let bounds = plan.bounds();
            let owner = plan
                .materialize(&job, |n| {
                    assert_eq!(n, bounds.peak);
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert!(owner.outcome().is_ok());
            assert_arrays(owner.outcome.as_ref().unwrap(), &expected(&old));
            assert_arrays(&legacy_index(&old, &job).unwrap(), &expected(&old));
            assert_arrays(&parallel_index(&old, &job).unwrap(), &expected(&old));
            assert_eq!(job.progress(), before);
            assert_eq!(bounds.source_ids, input.pins.len() * size_of::<SrcPin>());
            assert_eq!(
                bounds.positions,
                input
                    .pins
                    .last()
                    .map_or(0, |p| (p.id.0 as usize + 1) * size_of::<u32>())
            );
            assert_eq!(
                bounds.cell_pairs,
                input
                    .pins
                    .iter()
                    .filter(|p| p.cell.is_some() && p.lib_pin.is_some())
                    .count()
                    * size_of::<CellPair>()
            );
        }
    }
}

#[test]
fn source_order_precedes_allocation_and_bad_cells_and_first_bad_cell_wins() {
    for second in [2, 1] {
        let mut input = synthetic();
        input.pins[1].id = SrcPin(second);
        input.pins[2].cell = Some(99);
        let job = Job::new(Some(0));
        let plan = GraphIndexPlan::inspect_input(&input, &job).unwrap();
        let b = plan.bounds();
        let owner = plan.materialize(&job, |_| Ok::<_, ()>(())).unwrap();
        assert_diag(
            owner.outcome.as_ref().unwrap_err(),
            "TIM0001",
            &format!("source pins are not in ascending order: 2 then {second}"),
        );
        assert_eq!(
            owner.retained_bytes(),
            owner.outcome.as_ref().unwrap_err().message_capacity()
        );
        assert!(owner.retained_bytes() <= b.error_text);
        assert_eq!(
            parallel_index(&input, &job).unwrap_err(),
            legacy_index(&input, &job).unwrap_err()
        );
        let legacy = legacy_index(&input, &job).unwrap_err();
        assert_eq!(
            legacy.message,
            format!("source pins are not in ascending order: 2 then {second}")
        );
        assert_eq!(job.progress().done, 0);
    }
    let mut input = synthetic();
    input.pins[1].cell = Some(31);
    input.pins[1].lib_pin = Some(4);
    input.pins[2].cell = Some(99);
    let job = Job::default();
    let owner = GraphIndexPlan::inspect_input(&input, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    assert_diag(
        owner.outcome.as_ref().unwrap_err(),
        "TIM0001",
        "pin 7 names cell 31, which does not exist",
    );
    assert_eq!(
        parallel_index(&input, &job).unwrap_err().message,
        "pin 7 names cell 31, which does not exist"
    );
}
impl BuildFailure {
    fn message_capacity(&self) -> usize {
        match self {
            Self::Diagnostic(d) => d.message.capacity(),
            Self::Storage(_) => 0,
        }
    }
}

#[test]
fn mixed_membership_and_pair_order_are_unchanged() {
    let mut input = synthetic();
    input.pins[0].cell = Some(99);
    input.pins[0].lib_pin = None;
    input.pins[1].lib_pin = Some(1);
    let job = Job::new(Some(0));
    let owner = GraphIndexPlan::inspect_input(&input, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let index = owner.outcome.as_ref().unwrap();
    assert_eq!(index.src, [SrcPin(2), SrcPin(7), SrcPin(9)]);
    assert_eq!(
        index.pos_of,
        [NONE, NONE, 0, NONE, NONE, NONE, NONE, 1, NONE, 2]
    );
    assert_eq!(index.cell_pairs, [(0, (0, 2))]);
    assert_eq!(job.progress().done, 0);
}

struct Credit<'a> {
    held: &'a Cell<usize>,
    pair: &'a Cell<bool>,
}
struct PairCredit<'a>(&'a Cell<bool>);
impl Drop for PairCredit<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}
impl Drop for Credit<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert!(self.pair.get());
            assert_eq!(
                craft_alloc_probe::current_live_bytes(),
                Some(0),
                "prefix payload outlived credit"
            );
        }
        self.held.set(0);
    }
}
#[test]
fn whole_prefix_peak_and_retained_backing_keep_the_pair_credit_alive() {
    for (dead, live, ports_only) in [
        (0, 0, true),
        (0, 3, false),
        (4096, 1, false),
        (3, 113, false),
    ] {
        let snap = sparse(dead, live, ports_only);
        let upstream = Job::default();
        let source = SourceBuildPlan::inspect(&snap, &upstream)
            .unwrap()
            .materialize(&upstream, |_| Ok::<_, ()>(()))
            .unwrap();
        let pair_live = Cell::new(true);
        let pair = InputBuildPlan::inspect(&source, &upstream)
            .unwrap()
            .materialize(&upstream, |_| Ok::<_, ()>(PairCredit(&pair_live)))
            .unwrap();
        let job = Job::new(Some(0));
        let held = Cell::new(0);
        let (bounds, inspection) = craft_alloc_probe::measure_peak(|| {
            GraphIndexPlan::inspect(&pair, &job).unwrap().bounds()
        });
        assert!(inspection.valid);
        assert_eq!((inspection.peak_bytes, inspection.live_bytes), (0, 0));
        let mut retained = 0;
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let owner = GraphIndexPlan::inspect(&pair, &job)
                .unwrap()
                .materialize(&job, |n| {
                    held.set(n);
                    Ok::<_, ()>(Credit {
                        held: &held,
                        pair: &pair_live,
                    })
                })
                .unwrap();
            owner.outcome().unwrap();
            retained = owner.retained_bytes();
            assert_eq!(craft_alloc_probe::current_live_bytes(), Some(retained));
            assert_eq!(held.get(), bounds.peak);
            assert!(retained <= bounds.retained);
            drop(owner);
            assert_eq!(held.get(), 0);
        });
        assert!(seen.valid);
        assert_eq!(seen.live_bytes, 0);
        assert!(seen.peak_bytes <= bounds.peak);
        assert_eq!(seen.peak_bytes, retained);
        eprintln!(
            "index dead={dead} live={live} ports={ports_only}: source={} positions={} pairs={} error={} bound={} peak={} retained={retained}",
            bounds.source_ids,
            bounds.positions,
            bounds.cell_pairs,
            bounds.error_text,
            bounds.peak,
            seen.peak_bytes
        );
        drop(pair);
        assert!(!pair_live.get());
        assert_eq!(job.progress().done, 0);
    }
}

#[test]
fn late_cancellation_and_each_reservation_failure_destroy_partial_payload_before_guard() {
    let input = synthetic();
    for stage in [
        "graph.source_order",
        "graph.source_pin",
        "graph.position",
        "graph.cell_pair",
    ] {
        for fail in [None, Some(0), Some(1), Some(2), Some(3)] {
            let _hooks = Hooks;
            let job = Job::new(Some(0));
            job.set_total(73);
            let plan = GraphIndexPlan::inspect_input(&input, &job).unwrap();
            let bounds = plan.bounds();
            let held = Cell::new(0);
            let pair_live = Cell::new(true);
            CANCEL_AT.with(|v| *v.borrow_mut() = Some((stage, 2, job.clone())));
            FAIL_AT.with(|v| v.set(fail));
            let ((), seen) = craft_alloc_probe::measure_peak(|| {
                let owner = plan
                    .materialize(&job, |n| {
                        held.set(n);
                        Ok::<_, ()>(Credit {
                            held: &held,
                            pair: &pair_live,
                        })
                    })
                    .unwrap();
                let failure = owner.outcome.as_ref().unwrap_err();
                match failure {
                    BuildFailure::Diagnostic(_) => assert_diag(failure, "KRN0003", CANCELLED),
                    BuildFailure::Storage(GraphIndexStorageError::Allocation(site)) => {
                        assert!(
                            ["source_ids", "positions", "cell_pairs", "message"].contains(site)
                        );
                    }
                    e @ BuildFailure::Storage(_) => panic!("unexpected failure {e:?}"),
                }
                assert_eq!(
                    craft_alloc_probe::current_live_bytes(),
                    Some(owner.retained_bytes())
                );
                drop(owner);
            });
            assert!(seen.valid);
            assert_eq!(seen.live_bytes, 0);
            assert!(seen.peak_bytes <= bounds.peak);
            assert_eq!(held.get(), 0);
            assert_eq!((job.progress().done, job.progress().total), (0, 73));
        }
    }
}

#[test]
fn all_three_array_reservations_and_late_semantic_message_can_refuse() {
    for bad in [false, true] {
        let mut input = synthetic();
        if bad {
            input.pins[2].cell = Some(31);
        }
        let sites = if bad {
            &["source_ids", "positions", "cell_pairs", "message"][..]
        } else {
            &["source_ids", "positions", "cell_pairs"][..]
        };
        for (at, site) in sites.iter().enumerate() {
            let _hooks = Hooks;
            let job = Job::new(Some(0));
            let plan = GraphIndexPlan::inspect_input(&input, &job).unwrap();
            let bounds = plan.bounds();
            let held = Cell::new(0);
            let pair_live = Cell::new(true);
            FAIL_AT.with(|v| v.set(Some(at)));
            let ((), seen) = craft_alloc_probe::measure_peak(|| {
                let owner = plan
                    .materialize(&job, |n| {
                        held.set(n);
                        Ok::<_, ()>(Credit {
                            held: &held,
                            pair: &pair_live,
                        })
                    })
                    .unwrap();
                assert!(
                    matches!(owner.outcome(),Err(GraphIndexFailureRef::Storage(GraphIndexStorageError::Allocation(s))) if s==*site)
                );
                assert_eq!(owner.retained_bytes(), 0);
                drop(owner);
            });
            assert!(seen.valid);
            assert_eq!(seen.live_bytes, 0);
            assert!(seen.peak_bytes <= bounds.peak);
            assert_eq!(held.get(), 0);
        }
    }
}

#[test]
fn undercounted_pair_extent_and_position_writes_refuse_before_growth() {
    let input = synthetic();
    let job = Job::default();
    let mut plan = GraphIndexPlan::inspect_input(&input, &job).unwrap();
    plan.bounds.counts.pairs = 1;
    let owner = plan.materialize(&job, |_| Ok::<_, ()>(())).unwrap();
    assert!(matches!(
        owner.outcome(),
        Err(GraphIndexFailureRef::Storage(
            GraphIndexStorageError::Capacity("cell_pairs")
        ))
    ));
    let b = GraphIndexPlan::inspect_input(&input, &job)
        .unwrap()
        .bounds();
    let a = Allocation { bounds: Some(b) };
    let mut v = vec![SrcPin(1)];
    assert!(matches!(
        a.push(&mut v, SrcPin(2), "source_ids"),
        Err(BuildFailure::Storage(GraphIndexStorageError::Capacity(
            "source_ids"
        )))
    ));
    assert_eq!(v, [SrcPin(1)]);
    assert!(matches!(
        a.room(usize::MAX, 1, usize::MAX, "positions"),
        Err(BuildFailure::Storage(GraphIndexStorageError::Capacity(
            "positions"
        )))
    ));
}

fn isolated_ledger_term(site: &'static str) {
    let input = synthetic();
    let job = Job::default();
    let b = GraphIndexPlan::inspect_input(&input, &job)
        .unwrap()
        .bounds();
    let a = Allocation { bounds: Some(b) };
    let ((), seen) = craft_alloc_probe::measure_peak(|| match site {
        "source_ids" => drop(a.vector::<SrcPin>(b.counts.pins, site).unwrap()),
        "positions" => drop(a.vector::<u32>(b.counts.positions, site).unwrap()),
        "cell_pairs" => drop(a.vector::<CellPair>(b.counts.pairs, site).unwrap()),
        _ => {
            let err = a.failure(INVARIANT, format_args!("{}", CellMessage(SrcPin(9), 0)));
            assert_diag(&err, "TIM0001", "pin 9 names cell 0, which does not exist");
            drop(err);
        }
    });
    let bound = match site {
        "source_ids" => b.source_ids,
        "positions" => b.positions,
        "cell_pairs" => b.cell_pairs,
        _ => b.error_text,
    };
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert!(seen.peak_bytes <= bound, "{site}: {seen:?} bound={bound}");
}
#[test]
fn source_ids_ledger_covers_exact_request() {
    isolated_ledger_term("source_ids");
}
#[test]
fn positions_ledger_covers_exact_request() {
    isolated_ledger_term("positions");
}
#[test]
fn cell_pairs_ledger_covers_exact_request() {
    isolated_ledger_term("cell_pairs");
}
#[test]
fn error_text_ledger_covers_final_message() {
    isolated_ledger_term("message");
}

#[test]
fn first_contributing_bad_cell_is_checked_in_source_order() {
    let mut input = synthetic();
    input.pins[1].cell = Some(31);
    input.pins[1].lib_pin = Some(4);
    input.pins[2].cell = Some(99);
    let job = Job::default();
    let owner = GraphIndexPlan::inspect_input(&input, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    assert_diag(
        owner.outcome.as_ref().unwrap_err(),
        "TIM0001",
        "pin 7 names cell 31, which does not exist",
    );
}

#[test]
fn checked_count_and_position_errors_keep_fixed_storage_and_exact_legacy_text() {
    assert!(matches!(
        add(usize::MAX, 1),
        Err(GraphIndexPlanError::Overflow)
    ));
    assert_eq!(add(usize::MAX - 1, 1).unwrap(), usize::MAX);
    let input = synthetic();
    let job = Job::default();
    let b = GraphIndexPlan::inspect_input(&input, &job)
        .unwrap()
        .bounds();
    let a = Allocation { bounds: Some(b) };
    assert_eq!(a.pin_position(u32::MAX as usize).unwrap(), u32::MAX);
    assert_diag(
        &a.pin_position(u32::MAX as usize + 1).unwrap_err(),
        "TIM0001",
        PIN_RANGE,
    );
}

#[test]
fn checkpoint_order_and_exact_interior_visits_match_legacy_without_entering_csr() {
    let input = synthetic();
    for admitted in [false, true] {
        let job = Job::new(Some(0));
        let b = GraphIndexPlan::inspect_input(&input, &job)
            .unwrap()
            .bounds();
        for stage in [
            "graph.source_order",
            "graph.source_pin",
            "graph.position",
            "graph.cell_pair",
        ] {
            let job = Job::new(Some(0));
            let _trace = crate::build::tests::trace(stage, 2, &job);
            let a = Allocation {
                bounds: admitted.then_some(b),
            };
            let e = build_index(&input, &job, &a).unwrap_err();
            assert_diag(&e, "KRN0003", CANCELLED);
            let BuildFailure::Diagnostic(d) = e else {
                panic!("expected cancellation")
            };
            crate::build::tests::stopped(&d, stage, 2);
            let visits = crate::build::tests::visits();
            let expected: Vec<&str> = [
                ("graph.source_order", 2),
                ("graph.source_pin", 3),
                ("graph.position", 3),
                ("graph.cell_pair", 3),
            ]
            .into_iter()
            .take_while(|(name, _)| *name != stage)
            .flat_map(|(name, count)| std::iter::repeat_n(name, count))
            .chain(std::iter::repeat_n(stage, 2))
            .collect();
            assert_eq!(visits, expected);
            assert_eq!(job.progress().done, 0);
        }
    }
}
