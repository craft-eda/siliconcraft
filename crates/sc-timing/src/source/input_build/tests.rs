//! Owning paired-constructor tests, with private array inspection.
use super::super::build::SourceBuildPlan;
use super::*;
use crate::source::{TimingSource, netlist::NetlistSource};
use crate::testdb::leaf;
use craft_db::Snapshot;
use craft_db::library::PinDirection;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

thread_local! {
    static FAIL_AT: Cell<Option<usize>> = const { Cell::new(None) };
    static CHECK_CANCEL: RefCell<Option<(&'static str,usize,Job)>> = const { RefCell::new(None) };
    static FAIL_SITE: Cell<Option<&'static str>> = const { Cell::new(None) };
}
pub(super) fn cancel_at(stage: &'static str) {
    CHECK_CANCEL.with(|value| {
        if let Some((target, left, job)) = &mut *value.borrow_mut()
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
        CHECK_CANCEL.with(|v| *v.borrow_mut() = None);
        FAIL_SITE.with(|v| v.set(None));
        crate::delay::inject_packed_reserve_failure(None);
    }
}
pub(super) fn fail_reserve(site: &'static str) -> bool {
    if FAIL_SITE.with(|v| v.get() == Some(site)) {
        return true;
    }
    FAIL_AT.with(|remaining| match remaining.get() {
        Some(0) => {
            remaining.set(None);
            true
        }
        Some(n) => {
            remaining.set(Some(n - 1));
            false
        }
        None => false,
    })
}

/// A net with a long name and a bit at the edge of the range, and a net after it.
fn late_nets(
    t: &mut craft_db::Txn,
    top: craft_core::id::ModuleId,
) -> (craft_core::id::NetId, craft_core::id::NetId) {
    let root = craft_db::ROOT_SCOPE;
    let first = t
        .add_net_bit(root, &"长网".repeat(256), Some(-2_147_483_647), top)
        .unwrap();
    (first, t.add_net(root, "later", top).unwrap())
}

#[test]
fn late_missing_internal_and_driver_messages_preserve_first_error_and_full_text() {
    for internal in [false, true] {
        let mut snap = fanout(113, 9, true, 29, true);
        let last = snap.design.pins.len() - 1;
        if internal {
            let libs = Arc::make_mut(snap.design.libs.as_mut().unwrap());
            let master = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
            let mut pin = master.pins[0].clone();
            pin.name = "缺".repeat(1024);
            pin.direction = PinDirection::Internal;
            master.pins.push(pin);
        }
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        compare(&prepared, &snap);
        let pair = InputBuildPlan::inspect(&prepared, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Err(InputFailureRef::Diagnostic(e)) = pair.outcome() else {
            panic!("expected late pin failure");
        };
        assert_eq!(e.code().as_str(), "TIM0106");
        assert_eq!(
            e.message,
            format!(
                "pin `{}/{}` {} of cell `C0000`",
                "错误".repeat(512),
                "缺".repeat(1024),
                if internal {
                    "is an internal pin"
                } else {
                    "is not a pin"
                }
            )
        );
        assert_eq!(job.progress().done, 0);
        assert_eq!(last, 125);
    }
    for count in [2, 3] {
        let mut fx = crate::testdb::Fixture::new();
        let top = fx.top;
        let cell = fx.cell("INV");
        fx.edit(|t| {
            let (first, second) = late_nets(t, top);
            for n in [first, second] {
                for i in 0..count {
                    leaf(
                        t,
                        top,
                        &format!(
                            "{i}_{}",
                            if n == first {
                                "一".repeat(128)
                            } else {
                                "later".to_owned()
                            }
                        ),
                        cell,
                        &[("Y", n)],
                    );
                }
            }
        });
        let snap = fx.snap();
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        compare(&prepared, &snap);
        let pair = InputBuildPlan::inspect(&prepared, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Err(InputFailureRef::Diagnostic(e)) = pair.outcome() else {
            panic!("expected multiple drivers");
        };
        assert_eq!(e.code().as_str(), "TIM0104");
        assert_eq!(
            e.message,
            format!(
                "net `{}[-2147483647]` has more than one driver: `0_{}/Y` and `1_{}/Y`{}",
                "长网".repeat(256),
                "一".repeat(128),
                "一".repeat(128),
                if count == 3 {
                    " (3 drivers in all)"
                } else {
                    ""
                }
            )
        );
        assert_eq!(job.progress().done, 2 * count);
    }
}

#[test]
fn packing_failure_keeps_priority_over_late_source_errors() {
    use crate::delay::testlib::*;
    use craft_db::library::{Nldm, Sense};
    let mut snap = fanout(7, 4, true, 7, true);
    let libs = Arc::make_mut(snap.design.libs.as_mut().unwrap());
    let master = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
    master.arcs.push(arc(
        Sense::Positive,
        None,
        Nldm {
            cell_rise: Some(constant(1.0)),
            ..Nldm::default()
        },
        None,
    ));
    let expected = crate::delay::PackedLib::build(libs).unwrap_err();
    let job = Job::new(Some(0));
    let prepared = SourceBuildPlan::inspect(&snap, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let pair = InputBuildPlan::inspect(&prepared, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let Err(InputFailureRef::Packed(PackedFailureRef::Diagnostic(e))) = pair.outcome() else {
        panic!("packing failure lost priority");
    };
    assert_eq!(*e, expected);
    assert_eq!(e.code().as_str(), "TIM0305");
    assert!(pair.input.is_none());
    assert_eq!(job.progress().done, 0);
}

#[test]
fn cancelled_after_outer_admission_retains_only_fallible_charged_text() {
    let snap = fanout(1, 0, true, 1, false);
    let source_job = Job::default();
    let prepared = SourceBuildPlan::inspect(&snap, &source_job)
        .unwrap()
        .materialize(&source_job, |_| Ok::<_, ()>(()))
        .unwrap();
    for fail_text in [false, true] {
        let _hooks = Hooks;
        if fail_text {
            FAIL_SITE.with(|v| v.set(Some("message")));
        }
        let job = Job::default();
        let source_live = Cell::new(true);
        let held = Cell::new(0);
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let pair = InputBuildPlan::inspect(&prepared, &job)
                .unwrap()
                .materialize(&job, |n| {
                    held.set(n);
                    job.cancel();
                    Ok::<_, ()>(Credit {
                        held: &held,
                        source: &source_live,
                    })
                })
                .unwrap();
            if fail_text {
                assert!(matches!(
                    pair.outcome(),
                    Err(InputFailureRef::Storage(InputStorageError::Allocation(
                        "message"
                    )))
                ));
            } else {
                let Err(InputFailureRef::Diagnostic(e)) = pair.outcome() else {
                    panic!("missing cancellation");
                };
                assert_eq!(e.code().as_str(), "KRN0003");
                assert_eq!(e.message, CANCELLED);
            }
            drop(pair);
        });
        assert!(seen.valid);
        assert_eq!(seen.live_bytes, 0);
        assert_eq!(seen.peak_bytes, if fail_text { 0 } else { CANCELLED.len() });
    }
}

#[test]
fn budget_and_interior_cancel_message_reservations_can_fail_without_diagnostics() {
    for budget in [true, false] {
        let snap = fanout(7, 4, true, 7, false);
        let job = Job::new(if budget { Some(0) } else { None });
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let _hooks = Hooks;
        FAIL_SITE.with(|v| v.set(Some("message")));
        if !budget {
            CHECK_CANCEL.with(|v| *v.borrow_mut() = Some(("source.input.lookup", 1, job.clone())));
        }
        let source_live = Cell::new(true);
        let held = Cell::new(0);
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let pair = InputBuildPlan::inspect(&prepared, &job)
                .unwrap()
                .materialize(&job, |n| {
                    held.set(n);
                    Ok::<_, ()>(Credit {
                        held: &held,
                        source: &source_live,
                    })
                })
                .unwrap();
            assert!(matches!(
                pair.outcome(),
                Err(InputFailureRef::Storage(InputStorageError::Allocation(
                    "message"
                )))
            ));
            assert_eq!(job.progress().done, if budget { 14 } else { 0 });
            drop(pair);
        });
        assert!(seen.valid);
        assert_eq!(seen.live_bytes, 0);
    }
}

fn isolated_term(kind: usize) {
    let snap = fanout(7, 4, true, 7, true);
    let job = Job::default();
    let prepared = SourceBuildPlan::inspect(&snap, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let plan = InputBuildPlan::inspect(&prepared, &job).unwrap();
    let b = plan.bounds();
    let a = Allocation { bounds: Some(b) };
    let term = [
        b.sinks,
        b.nets,
        b.weak,
        b.pin_maps,
        b.error_text,
        b.master_maps,
    ][kind];
    let ((), seen) = craft_alloc_probe::measure_peak(|| match kind {
        0 => drop(a.vector::<SrcPin>(b.counts.pins, "sinks").ok().unwrap()),
        1 => drop(a.vector::<SrcNet>(b.counts.nets, "nets").ok().unwrap()),
        2 => drop(
            a.vector::<(usize, SrcPin)>(b.counts.pins, "weak")
                .ok()
                .unwrap(),
        ),
        3 => {
            // The outer table's bytes are observed separately; only inner tables
            // are live inside this window, using fixed stack slots for the masters.
            let mut maps: [Option<PinMap<'_>>; 7] = std::array::from_fn(|_| None);
            let libs = snap.design.libs.as_deref().unwrap();
            for (slot, master) in maps.iter_mut().zip(&libs.libs[0].library.masters) {
                let mut map = PinMap::new();
                a.map(&mut map, master.pins.len(), "pin_maps").ok().unwrap();
                for (i, pin) in master.pins.iter().enumerate() {
                    map.insert(
                        pin.name.as_str(),
                        (u16::try_from(i).unwrap(), PinKind::of_master(pin)),
                    );
                }
                *slot = Some(map);
            }
            drop(maps);
        }
        4 => {
            let p = SrcPin(snap.design.pins.len() - 1);
            let failure = a.failure(
                PIN_NOT_IN_CELL,
                format_args!(
                    "{}",
                    PinMessage {
                        pin: plan.source.pin(p),
                        why: "is not a pin",
                        master: "C0000"
                    }
                ),
            );
            let BuildFailure::Diagnostic(d) = failure else {
                panic!("error text not charged");
            };
            assert_eq!(d.code().as_str(), "TIM0106");
            drop(d);
        }
        _ => {
            let mut map = MasterMap::new();
            a.map(&mut map, b.counts.masters, "master_maps")
                .ok()
                .unwrap();
            drop(map);
        }
    });
    assert!(seen.valid, "kind={kind} {seen:?}");
    assert_eq!(seen.live_bytes, 0);
    assert!(seen.peak_bytes > 0);
    assert!(seen.peak_bytes <= term, "kind={kind} {seen:?} term={term}");
}
#[test]
fn isolated_sinks_ledger_covers_requests() {
    isolated_term(0);
}
#[test]
fn isolated_net_headers_ledger_covers_requests() {
    isolated_term(1);
}
#[test]
fn isolated_weak_ledger_covers_requests() {
    isolated_term(2);
}
#[test]
fn isolated_inner_maps_ledger_covers_requests() {
    isolated_term(3);
}
#[test]
fn isolated_error_text_ledger_covers_requests() {
    isolated_term(4);
}
#[test]
fn isolated_master_maps_ledger_covers_requests() {
    isolated_term(5);
}

#[test]
fn library_pin_indices_outside_u16_are_filtered_before_name_lookup() {
    let mut snap = fanout(1, 0, true, 1, false);
    let libs = Arc::make_mut(snap.design.libs.as_mut().unwrap());
    let master = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
    let mut padding = master.pins[0].clone();
    padding.name = "padding".to_owned();
    master.pins = vec![padding; 65536];
    let mut late = master.pins[0].clone();
    late.name = "A".to_owned();
    master.pins.push(late);
    master.arcs.clear();
    let job = Job::default();
    let prepared = SourceBuildPlan::inspect(&snap, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    compare(&prepared, &snap);
    let pair = InputBuildPlan::inspect(&prepared, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let Err(InputFailureRef::Diagnostic(d)) = pair.outcome() else {
        panic!("u16 filtering changed");
    };
    assert_eq!(d.code().as_str(), "TIM0106");
    assert_eq!(d.message, "pin `leaf_0/A` is not a pin of cell `C0000`");
    assert_eq!(job.progress().done, 0);
}

#[test]
fn underestimated_map_and_fanout_capacity_refuse_before_any_growth() {
    let snap = fanout(7, 4, true, 7, false);
    let job = Job::default();
    let prepared = SourceBuildPlan::inspect(&snap, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let plan = InputBuildPlan::inspect(&prepared, &job).unwrap();
    let a = Allocation {
        bounds: Some(plan.bounds()),
    };
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let mut sinks = a.vector::<SrcPin>(1, "sinks").ok().unwrap();
        a.push(&mut sinks, SrcPin(0), "sinks").ok().unwrap();
        assert!(matches!(
            a.push(&mut sinks, SrcPin(1), "sinks"),
            Err(BuildFailure::Storage(InputStorageError::Capacity("sinks")))
        ));
        assert_eq!(sinks.capacity(), 1);
        let mut bounds = plan.bounds();
        bounds.counts.masters = 1;
        let result = input_walk(
            plan.source,
            &job,
            &Allocation {
                bounds: Some(bounds),
            },
        );
        assert!(matches!(
            result,
            Err(BuildFailure::Storage(InputStorageError::Capacity(
                "master_maps"
            )))
        ));
        drop(sinks);
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
}

#[test]
fn both_payloads_and_failure_text_drop_before_credit_during_unwind() {
    struct UnwindCredit<'a>(&'a Cell<Option<usize>>);
    impl Drop for UnwindCredit<'_> {
        fn drop(&mut self) {
            self.0.set(craft_alloc_probe::current_live_bytes());
        }
    }
    for bad in [false, true] {
        let baseline = Cell::new(None);
        let snap = fanout(7, 4, true, 7, bad);
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        for admitted in [false, true] {
            let live = Cell::new(None);
            let payload: Box<dyn std::any::Any + Send> = Box::new(1u8);
            let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                craft_alloc_probe::measure_peak(|| {
                    let guard = UnwindCredit(&live);
                    if admitted {
                        let pair = InputBuildPlan::inspect(&prepared, &job)
                            .unwrap()
                            .materialize(&job, |_| Ok::<_, ()>(guard))
                            .unwrap();
                        assert_eq!(pair.outcome().is_err(), bad);
                        std::hint::black_box(&pair);
                        std::panic::resume_unwind(payload);
                    }
                    std::hint::black_box(&guard);
                    std::panic::resume_unwind(payload);
                });
            }));
            assert!(unwind.is_err());
            assert!(live.get().is_some());
            if admitted {
                assert_eq!(
                    live.get(),
                    baseline.get(),
                    "paired payload survived credit during unwind"
                );
            } else {
                baseline.set(live.get());
            }
        }
    }
}

#[test]
fn hierarchy_matches_complete_legacy_input_and_work() {
    for inner_first in [false, true] {
        let (fx, _) = crate::source::netlist_tests::hierarchy(inner_first);
        let snap = fx.snap();
        let job = Job::default();
        let prepared = super::super::build::SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let pair = InputBuildPlan::inspect(&prepared, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        pair.outcome().unwrap();
        let packed = pair.packed.as_ref().unwrap().outcome().unwrap().0;
        let old_job = Job::default();
        let legacy = NetlistSource::new(&snap)
            .unwrap()
            .input(packed, &old_job)
            .unwrap();
        let Some(Ok(input)) = &pair.input else {
            panic!("paired input failed")
        };
        assert_eq!(*input, legacy);
        assert_eq!(job.progress().done, old_job.progress().done);
        assert_eq!(job.progress().done, 6);
        assert_eq!(
            input.pins.iter().map(|p| p.id.0).collect::<Vec<_>>(),
            [0, 1, 6, 7]
        );
        assert!(pair.retained_bytes() <= pair.bounds().retained);
    }
}

fn fanout(width: usize, weak: usize, strong: bool, masters: usize, bad: bool) -> Snapshot {
    use crate::delay::testlib::*;
    use craft_db::library::{DelayKind, Thresholds};
    let mut cells = Vec::new();
    for i in 0..masters.max(1) {
        cells.push(master(
            &format!("C{i:04}"),
            vec![
                pin("A", PinDirection::Input, 1.0, None, None),
                pin("IO", PinDirection::Inout, 1.0, None, None),
                pin("Y", PinDirection::Output, 0.0, None, None),
            ],
            vec![arc(
                craft_db::library::Sense::Positive,
                None,
                nldm(constant(3.0), constant(4.0)),
                None,
            )],
        ));
    }
    let libs = set(vec![library(
        "input",
        DelayKind::Liberty,
        Thresholds::default(),
        cells,
    )]);
    let mut db = craft_db::Db::new();
    let mut tx = db.begin();
    tx.set_libs(libs).unwrap();
    let top = tx.add_module("top");
    tx.set_top(Some(top)).unwrap();
    let net = tx.add_net(craft_db::ROOT_SCOPE, "fanout", top).unwrap();
    let other = tx.add_net(craft_db::ROOT_SCOPE, "other", top).unwrap();
    for i in 0..width {
        let name = format!("leaf_{i}");
        let cell = LibCellId::new(u32::try_from(i % masters.max(1)).unwrap());
        leaf(&mut tx, top, &name, cell, &[("A", net)]);
    }
    for i in 0..weak {
        leaf(
            &mut tx,
            top,
            &format!("weak_{i}"),
            LibCellId::new(0),
            &[("IO", net)],
        );
    }
    if strong {
        leaf(&mut tx, top, "driver", LibCellId::new(0), &[("Y", net)]);
    }
    let p = tx
        .add_port(top, "weak_port", Some(i32::MIN + 1), PortDir::Inout)
        .unwrap();
    tx.connect_port(p, Some(net)).unwrap();
    let p = tx.add_port(top, "out", None, PortDir::Output).unwrap();
    tx.connect_port(p, Some(other)).unwrap();
    let disconnected = tx
        .add_inst(
            craft_db::ROOT_SCOPE,
            "disconnected",
            top,
            MasterRef::LibCell(LibCellId::new(0)),
        )
        .unwrap();
    tx.add_pin(disconnected, "A").unwrap();
    let dead = leaf(&mut tx, top, "dead", LibCellId::new(0), &[("A", net)]);
    tx.delete_inst(dead).unwrap();
    if bad {
        let late = tx
            .add_inst(
                craft_db::ROOT_SCOPE,
                &"错误".repeat(512),
                top,
                MasterRef::LibCell(LibCellId::new(0)),
            )
            .unwrap();
        tx.add_pin(late, &"缺".repeat(1024)).unwrap();
    }
    let _ = tx.commit("paired fixture");
    db.snapshot()
}

fn compare(prepared: &PreparedNetlist<'_, ()>, snap: &Snapshot) {
    let legacy_packed =
        crate::delay::PackedLib::build(snap.design.libs.as_deref().unwrap()).unwrap();
    let old_job = Job::default();
    let expected = NetlistSource::new(snap)
        .unwrap()
        .input(&legacy_packed.0, &old_job);
    let job = Job::default();
    let pair = InputBuildPlan::inspect(prepared, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let (actual, notes) = pair.packed.as_ref().unwrap().outcome().unwrap();
    assert_eq!(*actual, legacy_packed.0);
    assert_eq!(notes, legacy_packed.1);
    assert!(
        actual
            .data
            .iter()
            .zip(&legacy_packed.0.data)
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    match (&pair.input, expected) {
        (Some(Ok(actual)), Ok(expected)) => assert_eq!(*actual, expected),
        (Some(Err(BuildFailure::Diagnostic(actual))), Err(expected)) => {
            assert_eq!(*actual, expected);
        }
        _ => panic!("legacy and paired input differ"),
    }
    assert_eq!(job.progress(), old_job.progress());
}

#[test]
fn full_vectors_preserve_dead_gaps_disconnected_fanout_many_unused_and_weak_rules() {
    for (width, weak, strong, masters) in [
        (0, 0, false, 1),
        (3, 4, false, 7),
        (57, 9, true, 113),
        (897, 113, true, 29),
    ] {
        let snap = fanout(width, weak, strong, masters, false);
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        compare(&prepared, &snap);
        let pair = InputBuildPlan::inspect(&prepared, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Some(Ok(input)) = &pair.input else {
            panic!("input failed");
        };
        let net = &input.nets[0];
        // A strong driver, else the weak port (a port drives before a weak pin of a cell does).
        let driver = if strong {
            width + weak
        } else {
            snap.design.pins.len() as usize
        };
        assert_eq!(net.driver, Some(SrcPin(u32::try_from(driver).unwrap())));
        assert_eq!(net.sinks.len(), width + weak + usize::from(strong));
        assert!(net.sinks.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(input.cells.len(), width + weak + usize::from(strong) + 1);
        assert_eq!(job.progress().done, u64::from(snap.design.pins.len()) + 2);
    }
}

#[test]
fn equal_supplied_digests_and_counts_never_rebind_the_exact_source_library() {
    let snap = fanout(1, 0, true, 1, false);
    let libs = snap.design.libs.as_deref().unwrap();
    let mut other = libs.clone();
    let altered = Arc::make_mut(&mut other.libs[0].library);
    altered.masters[0].name = "DIFFERENT".to_owned();
    altered.masters[0].pins[0].direction = PinDirection::Inout;
    altered.masters[0].pins[0].cap_ff = 91.0;
    Arc::make_mut(&mut altered.masters[0].arcs[0].tables)
        .cell_rise
        .as_mut()
        .unwrap()
        .values[0] = 93.0;
    assert_eq!(*libs, other);
    assert_eq!(libs.cell_count(), other.cell_count());
    let unrelated = crate::delay::PackedLib::build(&other).unwrap().0;
    let source = NetlistSource::new(&snap).unwrap();
    // Legacy checks only counts and therefore still accepts this unrelated object.
    source.input(&unrelated, &Job::default()).unwrap();
    let job = Job::default();
    let prepared = SourceBuildPlan::inspect(&snap, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let strong = Arc::strong_count(snap.design.libs.as_ref().unwrap());
    let pair = InputBuildPlan::inspect(&prepared, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    assert_eq!(
        Arc::strong_count(snap.design.libs.as_ref().unwrap()),
        strong
    );
    let (actual, _) = pair.packed.as_ref().unwrap().outcome().unwrap();
    assert_eq!(actual.cells[0].name, "C0000");
    assert_ne!(*actual, unrelated);
    let Some(Ok(input)) = &pair.input else {
        panic!("input failed");
    };
    assert_eq!(input.pins[0].kind, PinKind::CellIn);
    assert_eq!(input.pins[0].lib_pin, Some(0));
    assert_eq!(actual.pins[0].cap_ff, [1.0, 1.0]);
    assert_eq!(actual.data[0].to_bits(), 3.0f64.to_bits());
    compare(&prepared, &snap);
}

#[test]
fn duplicate_library_pin_names_keep_the_first_entry() {
    let mut snap = fanout(1, 0, true, 1, false);
    let libs = Arc::make_mut(snap.design.libs.as_mut().unwrap());
    let master = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
    let mut duplicate = master.pins[0].clone();
    duplicate.direction = PinDirection::Internal;
    master.pins.insert(1, duplicate);
    let job = Job::default();
    let prepared = SourceBuildPlan::inspect(&snap, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    compare(&prepared, &snap);
    let pair = InputBuildPlan::inspect(&prepared, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let Some(Ok(input)) = &pair.input else {
        panic!("input failed");
    };
    assert_eq!(input.pins[0].lib_pin, Some(0));
    assert_eq!(input.pins[0].kind, PinKind::CellIn);
    assert_eq!(input.pins[1].lib_pin, Some(3));
}

/// A supply pin that a netlist connects is neither a driver nor a load (`PinRole::Unknown`)
/// in the admitted build (`input_walk`, through `InputBuildPlan`); the same pin as a signal
/// inout is a pin of the net. The parallel build is the next test.
#[test]
fn a_connected_supply_pin_is_on_no_net_as_driver_or_load() {
    for supply in [true, false] {
        let mut snap = fanout(1, 0, true, 1, false);
        set_pin_use(&mut snap, supply);
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let pair = InputBuildPlan::inspect(&prepared, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Some(Ok(input)) = &pair.input else {
            panic!("input failed");
        };
        check_supply_pin(input, supply);
    }
}

/// The same in the production build, `NetlistSource::input` (`parallel_input`), whose sinks
/// filter is its own code.
#[test]
fn a_connected_supply_pin_is_on_no_net_in_the_parallel_build() {
    for supply in [true, false] {
        let mut snap = fanout(1, 0, true, 1, false);
        set_pin_use(&mut snap, supply);
        let packed = crate::delay::PackedLib::build(snap.design.libs.as_deref().unwrap()).unwrap();
        let input = NetlistSource::new(&snap)
            .unwrap()
            .input(&packed.0, &Job::default())
            .unwrap();
        check_supply_pin(&input, supply);
    }
}

/// The first pin of the first master is an inout, a supply pin when `supply`.
fn set_pin_use(snap: &mut Snapshot, supply: bool) {
    let libs = Arc::make_mut(snap.design.libs.as_mut().unwrap());
    let pin = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0].pins[0];
    pin.direction = PinDirection::Inout;
    pin.use_ = if supply {
        craft_db::library::PinUse::Power
    } else {
        craft_db::library::PinUse::Signal
    };
}

/// A supply pin is `CellOther` with its library direction and on no net; a signal inout is a
/// `CellInOut` on its net.
fn check_supply_pin(input: &GraphInput, supply: bool) {
    let id = input.pins[0].id;
    let on_net = input
        .nets
        .iter()
        .any(|n| n.driver == Some(id) || n.sinks.contains(&id));
    let want = if supply {
        PinKind::CellOther(PinDirection::Inout)
    } else {
        PinKind::CellInOut
    };
    assert_eq!(input.pins[0].kind, want, "supply {supply}");
    assert_eq!(on_net, !supply, "supply {supply}");
}

#[test]
fn joined_constants_keep_the_first_raw_net_and_hierarchy_numbering() {
    for inner_first in [false, true] {
        let (mut fx, _) = crate::source::netlist_tests::hierarchy(inner_first);
        fx.edit(|t| {
            t.set_net_constant(NetId::new(0), Some(true)).unwrap();
            t.set_net_constant(NetId::new(2), Some(false)).unwrap();
        });
        let snap = fx.snap();
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        compare(&prepared, &snap);
        let pair = InputBuildPlan::inspect(&prepared, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Some(Ok(input)) = &pair.input else {
            panic!("input failed");
        };
        assert_eq!(input.nets[0].constant, Some(true));
    }
}

#[test]
fn borrowed_prior_failure_is_identical_and_inspection_allocates_nothing() {
    for missing in [false, true] {
        let mut snap = fanout(1, 0, false, 1, false);
        if missing {
            snap.design.libs = None;
        } else {
            snap.design.top = None;
        }
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Err(SourceFailureRef::Diagnostic(expected)) = prepared.outcome() else {
            panic!("expected source error");
        };
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let Err(InputPlanError::Source(SourceFailureRef::Diagnostic(actual))) =
                InputBuildPlan::inspect(&prepared, &job)
            else {
                panic!("expected borrowed source error");
            };
            assert!(std::ptr::eq(actual, expected));
            assert_eq!(
                actual.code().as_str(),
                if missing { "TIM0108" } else { "TIM0102" }
            );
            assert_eq!(
                actual.message,
                if missing {
                    "the design has 2 instances of library cells and no library set"
                } else {
                    "the design has no top module"
                }
            );
        });
        assert!(seen.valid);
        assert_eq!(seen.peak_bytes, 0);
        assert_eq!(seen.live_bytes, 0);
    }
}

struct SourceCredit<'a>(&'a Cell<bool>);
impl Drop for SourceCredit<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}
struct Credit<'a> {
    held: &'a Cell<usize>,
    source: &'a Cell<bool>,
}
impl Drop for Credit<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert!(self.source.get(), "prepared source credit released early");
            assert_eq!(
                craft_alloc_probe::current_live_bytes(),
                Some(0),
                "paired payload outlived outer credit"
            );
        }
        self.held.set(0);
    }
}

#[test]
fn combined_peak_and_retained_measurements_keep_source_credit_live() {
    for (width, weak, strong, masters, bad) in [
        (0, 0, false, 1, false),
        (3, 4, false, 7, false),
        (57, 9, true, 113, false),
        (897, 113, true, 29, false),
        (113, 9, true, 29, true),
    ] {
        let snap = fanout(width, weak, strong, masters, bad);
        let job = Job::default();
        let source_live = Cell::new(true);
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(SourceCredit(&source_live)))
            .unwrap();
        let (bounds, inspection) = craft_alloc_probe::measure_peak(|| {
            InputBuildPlan::inspect(&prepared, &job).unwrap().bounds()
        });
        assert!(inspection.valid);
        assert_eq!(inspection.peak_bytes, 0);
        let held = Cell::new(0);
        let mut retained = 0;
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let pair = InputBuildPlan::inspect(&prepared, &job)
                .unwrap()
                .materialize(&job, |n| {
                    assert!(source_live.get());
                    assert_eq!(n, bounds.peak);
                    held.set(n);
                    Ok::<_, ()>(Credit {
                        held: &held,
                        source: &source_live,
                    })
                })
                .unwrap();
            assert_eq!(held.get(), bounds.peak);
            retained = pair.retained_bytes();
            assert!(retained <= bounds.retained);
            assert_eq!(craft_alloc_probe::current_live_bytes(), Some(retained));
            assert_eq!(pair.outcome().is_ok(), !bad);
            drop(pair);
            assert_eq!(held.get(), 0);
            assert!(source_live.get());
        });
        assert!(seen.valid, "{seen:?}");
        assert_eq!(seen.live_bytes, 0);
        assert!(seen.peak_bytes <= bounds.peak, "{seen:?} {bounds:?}");
        eprintln!(
            "input width={width} weak={weak} strong={strong} masters={masters} bad={bad}: bound={} measured={} retained={retained}",
            bounds.peak, seen.peak_bytes
        );
        drop(prepared);
        assert!(!source_live.get());
    }
}

#[test]
fn every_fresh_input_and_packed_reservation_failure_drops_before_outer_credit() {
    for bad in [false, true] {
        let snap = fanout(7, 4, true, 7, bad);
        let job = Job::default();
        let source_live = Cell::new(true);
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(SourceCredit(&source_live)))
            .unwrap();
        for packed_failure in [false, true] {
            let mut sites = Vec::new();
            for at in 0..1000 {
                let _hooks = Hooks;
                if packed_failure {
                    crate::delay::inject_packed_reserve_failure(Some(at));
                } else {
                    FAIL_AT.with(|v| v.set(Some(at)));
                }
                let held = Cell::new(0);
                let mut failed = None;
                let ((), seen) = craft_alloc_probe::measure_peak(|| {
                    let pair = InputBuildPlan::inspect(&prepared, &job)
                        .unwrap()
                        .materialize(&job, |n| {
                            held.set(n);
                            Ok::<_, ()>(Credit {
                                held: &held,
                                source: &source_live,
                            })
                        })
                        .unwrap();
                    failed = match pair.outcome() {
                        Err(InputFailureRef::Storage(InputStorageError::Allocation(site))) => {
                            Some(site)
                        }
                        Err(InputFailureRef::Packed(PackedFailureRef::Storage(
                            crate::delay::PackedStorageError::Allocation(site),
                        ))) => Some(site),
                        Ok(()) | Err(InputFailureRef::Diagnostic(_)) => None,
                        e => panic!("unexpected failure {e:?}"),
                    };
                    drop(pair);
                });
                assert!(seen.valid, "at={at} packed={packed_failure} {seen:?}");
                assert_eq!(seen.live_bytes, 0);
                assert_eq!(held.get(), 0);
                let Some(site) = failed else {
                    break;
                };
                sites.push(site);
            }
            if packed_failure {
                assert!(
                    sites.contains(&"cells")
                        && sites.contains(&"pins")
                        && sites.contains(&"table_map")
                        && sites.contains(&"fit_map")
                        && sites.contains(&"name")
                        && sites.contains(&"notes"),
                    "{sites:?}"
                );
            } else {
                for site in [
                    "nets",
                    "sink_counts",
                    "sinks",
                    "weak",
                    "second",
                    "drivers",
                    "pins",
                    "master_maps",
                    "pin_maps",
                ] {
                    assert!(sites.contains(&site), "{site}: {sites:?}");
                }
                assert_eq!(sites.iter().filter(|&&s| s == "sinks").count(), 2);
                assert_eq!(sites.iter().filter(|&&s| s == "pin_maps").count(), 7);
                assert!(sites.contains(&if bad { "message" } else { "touched" }));
                if !bad {
                    assert!(sites.contains(&"cells"));
                }
            }
            eprintln!("input reserve sites bad={bad} packed={packed_failure}: {sites:?}");
        }
    }
}

#[test]
fn original_budget_charges_and_interior_cancel_boundaries_keep_exact_errors() {
    for budget in [0, 14] {
        let snap = fanout(7, 4, true, 7, false);
        let job = Job::new(Some(budget));
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let pair = InputBuildPlan::inspect(&prepared, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Err(InputFailureRef::Diagnostic(e)) = pair.outcome() else {
            panic!("expected budget diagnostic");
        };
        assert_eq!(e.code().as_str(), "KRN0002");
        assert_eq!(e.message, BUDGET);
        assert_eq!(job.progress().done, if budget == 0 { 14 } else { 16 });
        assert_eq!(Job::default().progress().done, 0);
    }
    for stage in [
        "source.input.lookup",
        "source.input.library_pin",
        "source.input.weak",
        "source.input.sort.before",
        "source.input.sort.after",
        "source.input.cell",
    ] {
        let snap = fanout(7, 4, true, 7, false);
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let _hooks = Hooks;
        CHECK_CANCEL.with(|v| *v.borrow_mut() = Some((stage, 1, job.clone())));
        let source_live = Cell::new(true);
        let held = Cell::new(0);
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let pair = InputBuildPlan::inspect(&prepared, &job)
                .unwrap()
                .materialize(&job, |n| {
                    held.set(n);
                    Ok::<_, ()>(Credit {
                        held: &held,
                        source: &source_live,
                    })
                })
                .unwrap();
            let Err(InputFailureRef::Diagnostic(e)) = pair.outcome() else {
                panic!("expected cancellation at {stage}");
            };
            assert_eq!(e.code().as_str(), "KRN0003");
            assert_eq!(e.message, CANCELLED);
            assert_eq!(
                job.progress().done,
                if matches!(stage, "source.input.lookup" | "source.input.library_pin") {
                    0
                } else {
                    14
                }
            );
            drop(pair);
        });
        assert!(seen.valid, "{stage} {seen:?}");
        assert_eq!(seen.live_bytes, 0);
    }
}

#[test]
fn admitted_checks_stop_at_the_exact_original_interior_visit() {
    use crate::build::tests::{stopped, trace};
    for stage in [
        "source.input.lookup",
        "source.input.library_pin",
        "source.input.weak",
        "source.input.sort.before",
        "source.input.sort.after",
    ] {
        let snap = fanout(7, 4, true, 7, false);
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        // This allocating trace is deliberately outside allocation-measurement windows.
        let _trace = trace(stage, 2, &job);
        let pair = InputBuildPlan::inspect(&prepared, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Err(InputFailureRef::Diagnostic(e)) = pair.outcome() else {
            panic!("interior cancellation missing");
        };
        stopped(e, stage, 2);
        assert_eq!(
            job.progress().done,
            if matches!(stage, "source.input.lookup" | "source.input.library_pin") {
                0
            } else {
                14
            }
        );
    }
}

#[test]
fn packed_error_message_and_all_notes_remain_under_the_outer_guard() {
    use crate::delay::testlib::*;
    use craft_db::library::{ArcKind, Nldm, Sense};
    for malformed in [false, true] {
        let mut snap = fanout(7, 4, true, 7, false);
        let libs = Arc::make_mut(snap.design.libs.as_mut().unwrap());
        let master = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
        if malformed {
            master.arcs.push(arc(
                Sense::Positive,
                None,
                Nldm {
                    cell_rise: Some(constant(1.0)),
                    ..Nldm::default()
                },
                None,
            ));
        } else {
            for kind in [
                ArcKind::RecoveryRising,
                ArcKind::RecoveryFalling,
                ArcKind::RemovalRising,
                ArcKind::RemovalFalling,
                ArcKind::NonSeqSetupRising,
                ArcKind::NonSeqHoldRising,
                ArcKind::MinPulseWidth,
            ] {
                let mut a = arc(Sense::Positive, None, Nldm::default(), None);
                a.kind = kind;
                master.arcs.push(a);
            }
        }
        let expected = crate::delay::PackedLib::build(libs);
        let job = Job::default();
        let source_live = Cell::new(true);
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(SourceCredit(&source_live)))
            .unwrap();
        let mut sites = Vec::new();
        for at in 0..1000 {
            let _hooks = Hooks;
            crate::delay::inject_packed_reserve_failure(Some(at));
            let held = Cell::new(0);
            let mut failed = None;
            let ((), seen) = craft_alloc_probe::measure_peak(|| {
                let pair = InputBuildPlan::inspect(&prepared, &job)
                    .unwrap()
                    .materialize(&job, |n| {
                        held.set(n);
                        Ok::<_, ()>(Credit {
                            held: &held,
                            source: &source_live,
                        })
                    })
                    .unwrap();
                match (pair.outcome(), &expected) {
                    (
                        Err(InputFailureRef::Packed(PackedFailureRef::Storage(
                            crate::delay::PackedStorageError::Allocation(site),
                        ))),
                        _,
                    ) => failed = Some(site),
                    (
                        Err(InputFailureRef::Packed(PackedFailureRef::Diagnostic(actual))),
                        Err(expected),
                    ) => {
                        assert_eq!(actual, expected);
                        assert!(pair.input.is_none());
                    }
                    (Ok(()), Ok((packed, notes))) => {
                        let (actual, actual_notes) =
                            pair.packed.as_ref().unwrap().outcome().unwrap();
                        assert_eq!(actual, packed);
                        assert_eq!(actual_notes, notes);
                        assert_eq!(notes.len(), 3);
                    }
                    (e, _) => panic!("unexpected packed result {e:?}"),
                }
                assert_eq!(
                    craft_alloc_probe::current_live_bytes(),
                    Some(pair.retained_bytes())
                );
                drop(pair);
            });
            assert!(seen.valid, "malformed={malformed} at={at} {seen:?}");
            assert_eq!(seen.live_bytes, 0);
            let Some(site) = failed else {
                break;
            };
            sites.push(site);
        }
        assert!(
            sites.contains(&"message"),
            "no packed message reservation was injected"
        );
    }
}

#[test]
fn legacy_external_packed_count_mismatch_keeps_code_text_and_cancel_priority() {
    let snap = fanout(1, 0, true, 7, false);
    let source = NetlistSource::new(&snap).unwrap();
    let packed = crate::delay::PackedLib::default();
    let job = Job::default();
    let e = source.input(&packed, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert_eq!(
        e.message,
        "the packed library has 0 cells but the design's library set has 7"
    );
    assert_eq!(job.progress().done, 0);
    job.cancel();
    let e = source.input(&packed, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003");
    assert_eq!(e.message, CANCELLED);
}
