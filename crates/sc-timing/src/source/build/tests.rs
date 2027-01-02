//! Owning tests can inspect prepared arrays without exposing a source API.
use super::*;
use craft_db::hier::module_prefixes_with_storage;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

thread_local! {
    static FAIL_AT: Cell<Option<usize>> = const { Cell::new(None) };
    static CANCEL_ON: RefCell<Option<(&'static str,Job)>> = const { RefCell::new(None) };
}
pub(super) fn fail_reserve(site: &'static str) -> bool {
    CANCEL_ON.with(|value| {
        if let Some((target, job)) = &*value.borrow()
            && *target == site
        {
            job.cancel();
        }
    });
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

struct Credit<'a>(&'a Cell<usize>);
impl Drop for Credit<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert_eq!(
                craft_alloc_probe::current_live_bytes(),
                Some(0),
                "source payload outlived credit"
            );
        }
        self.0.set(0);
    }
}

fn snapshot(depth: usize, width: usize, port_count: usize, dead: usize, shared: bool) -> Snapshot {
    let mut fx = crate::testdb::Fixture::new();
    let cell = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let mut parent = top;
        for i in 0..depth {
            let sub = t.add_module(&format!("module_{i}"));
            t.add_inst(
                craft_db::ROOT_SCOPE,
                &format!("层級_{}_{i}", "long".repeat(32)),
                parent,
                MasterRef::Module(sub),
            )
            .unwrap();
            parent = sub;
        }
        let first_net = t.add_net(craft_db::ROOT_SCOPE, "root", parent).unwrap();
        for i in 0..width {
            crate::testdb::leaf(t, parent, &format!("leaf_{i}"), cell, &[("A", first_net)]);
        }
        for i in 0..port_count {
            let p = t
                .add_port(parent, &format!("p_{i}"), None, craft_db::PortDir::Input)
                .unwrap();
            t.connect_port(p, Some(first_net)).unwrap();
        }
        let unused = t.add_module("unused");
        for i in 0..dead {
            let inst = t
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("unused_{i}"),
                    unused,
                    MasterRef::LibCell(cell),
                )
                .unwrap();
            t.add_pin(inst, "A").unwrap();
            if i % 2 == 0 {
                t.delete_inst(inst).unwrap();
            }
            let p = t
                .add_port(
                    unused,
                    &format!("unused_{i}"),
                    None,
                    craft_db::PortDir::Output,
                )
                .unwrap();
            if i % 2 == 0 {
                t.delete_port(p).unwrap();
            }
            t.add_net(craft_db::ROOT_SCOPE, &format!("unused_{i}"), unused)
                .unwrap();
        }
        if shared {
            t.add_inst(
                craft_db::ROOT_SCOPE,
                "again",
                parent,
                MasterRef::Module(parent),
            )
            .unwrap();
            t.add_inst(
                craft_db::ROOT_SCOPE,
                "third",
                parent,
                MasterRef::Module(parent),
            )
            .unwrap();
        }
    });
    fx.snap()
}

#[test]
fn prepared_fields_equal_the_shared_legacy_materializer() {
    let mut db = craft_db::Db::new();
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let sub = tx.add_module("sub");
    tx.set_top(Some(top)).unwrap();
    tx.add_inst(craft_db::ROOT_SCOPE, "child", top, MasterRef::Module(sub))
        .unwrap();
    let _ = tx.commit("source");
    let snapshot = db.snapshot();
    let legacy = super::super::netlist::NetlistSource::new(&snapshot).unwrap();
    let prepared = SourceBuildPlan::inspect(&snapshot, &Job::default())
        .unwrap()
        .materialize(&Job::default(), |_| Ok::<_, ()>(()))
        .unwrap();
    let Ok(flat) = &prepared.outcome else {
        panic!("prepared source failed")
    };
    assert_eq!(*flat, legacy.flat);
    assert_eq!(
        flat.prefix,
        [Some(String::new()), Some("child/".to_owned())]
    );
    assert!(prepared.retained_bytes() <= prepared.bounds().retained);
}

#[test]
fn every_flat_field_preserves_hierarchy_gaps_leaf_ports_and_first_placed_io() {
    use craft_core::geom::{Orient, Point};
    use craft_db::PlaceStatus;
    for inner_first in [false, true] {
        let (mut fx, sub) = super::super::netlist_tests::hierarchy(inner_first);
        let top = fx.top;
        let cell = fx.cell("INV");
        fx.edit(|t| {
            let unused = t.add_module("unused");
            let dead = crate::testdb::leaf(t, sub, "dead", cell, &[]);
            t.delete_inst(dead).unwrap();
            crate::testdb::leaf(t, unused, "unreached", cell, &[]);
            let p = t
                .add_port(top, "extra", None, craft_db::PortDir::Input)
                .unwrap();
            let first = t.add_io_pin(p).unwrap();
            let placed = t.add_io_pin(p).unwrap();
            let last = t.add_io_pin(p).unwrap();
            t.place_io_pin(placed, Point { x: 1, y: 2 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
            t.place_io_pin(last, Point { x: 3, y: 4 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
            assert!(first.raw() < placed.raw());
        });
        let snap = fx.snap();
        let legacy = super::super::netlist::NetlistSource::new(&snap).unwrap();
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Ok(flat) = &prepared.outcome else {
            panic!("prepared source failed")
        };
        assert_eq!(*flat, legacy.flat);
        assert_eq!(
            flat.prefix,
            [Some(String::new()), Some("u1/".to_owned()), None]
        );
        assert_eq!(flat.cell_inst, [0]);
        assert_eq!(flat.inst_cell, [0, NONE, NONE, NONE]);
        assert_eq!(flat.net_root, [0, 1]);
        assert_eq!(flat.flat_net, [0, 1, 0, 1]);
        assert_eq!(flat.ports, [2, 3, 4]);
        assert_eq!(flat.port_io, [NONE, NONE, NONE, NONE, 1]);
        assert_eq!(flat.pin_base, 4);
        assert_eq!(job.progress().done, 0);
    }
}

#[test]
fn admitted_errors_preserve_complete_legacy_diagnostics() {
    let mut no_library = snapshot(1, 2, 0, 0, false);
    no_library.design.libs = None;
    let (mut shared, sub) = super::super::netlist_tests::hierarchy(false);
    shared.edit(|t| {
        t.add_inst(craft_db::ROOT_SCOPE, "again", sub, MasterRef::Module(sub))
            .unwrap();
        t.add_inst(craft_db::ROOT_SCOPE, "third", sub, MasterRef::Module(sub))
            .unwrap();
    });
    let cases = [
        (
            craft_db::Db::new().snapshot(),
            "TIM0102",
            "the design has no top module".to_owned(),
        ),
        (
            no_library,
            "TIM0108",
            "the design has 2 instances of library cells and no library set".to_owned(),
        ),
        (
            shared.snap(),
            "DB0225",
            "module `sub` is instantiated more than once (2 more, such as `u1/again`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first".to_owned(),
        ),
    ];
    for (snap, code, message) in cases {
        let legacy = super::super::netlist::NetlistSource::new(&snap)
            .err()
            .unwrap();
        let job = Job::default();
        let prepared = SourceBuildPlan::inspect(&snap, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        let Err(SourceFailureRef::Diagnostic(d)) = prepared.outcome() else {
            panic!("expected engine error")
        };
        assert_eq!(*d, legacy);
        assert_eq!(d.code().as_str(), code);
        assert_eq!(d.message, message);
        assert_eq!(d.locations, []);
    }
}

#[test]
fn inspection_and_real_constructor_peaks_fit_the_named_ledger() {
    for (depth, width, ports, dead, shared) in [
        (24, 2, 1, 0, false),
        (1, 700, 113, 0, false),
        (2, 2, 29, 120, false),
        (24, 2, 15, 0, true),
    ] {
        let snap = snapshot(depth, width, ports, dead, shared);
        let job = Job::default();
        let (plan, inspection) =
            craft_alloc_probe::measure_peak(|| SourceBuildPlan::inspect(&snap, &job).unwrap());
        assert!(inspection.valid);
        assert_eq!(inspection.peak_bytes, 0);
        assert_eq!(inspection.live_bytes, 0);
        let bounds = plan.bounds();
        let used = Cell::new(0);
        let mut capacities = [0; 7];
        let mut prefix_bytes = 0;
        let mut retained = 0;
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let prepared = plan
                .materialize(&job, |n| {
                    used.set(n);
                    Ok::<_, ()>(Credit(&used))
                })
                .unwrap();
            assert_eq!(used.get(), bounds.peak);
            assert!(prepared.retained_bytes() <= bounds.retained);
            assert_eq!(prepared.outcome().is_err(), shared);
            retained = prepared.retained_bytes();
            if let Ok(flat) = &prepared.outcome {
                assert!(flat.within(bounds));
                capacities = [
                    flat.prefix.capacity(),
                    flat.cell_inst.capacity(),
                    flat.inst_cell.capacity(),
                    flat.net_root.capacity(),
                    flat.flat_net.capacity(),
                    flat.ports.capacity(),
                    flat.port_io.capacity(),
                ];
                prefix_bytes = flat.prefix.iter().flatten().map(String::capacity).sum();
            }
            drop(prepared);
            assert_eq!(used.get(), 0);
        });
        assert!(seen.valid, "{seen:?}");
        assert_eq!(seen.live_bytes, 0);
        assert!(seen.peak_bytes <= bounds.peak, "{seen:?} {bounds:?}");
        eprintln!(
            "source fixture depth={depth} width={width} ports={ports} dead={dead} shared={shared}: rows M={} I={} N={} P={} pins={} io={} H={} peak={} bound={} retained={} retained_bound={} capacities={capacities:?} prefix_bytes={prefix_bytes}",
            bounds.counts.modules,
            bounds.counts.instances,
            bounds.counts.nets,
            bounds.counts.ports,
            snap.design.pins.len(),
            snap.design.io_pins.len(),
            bounds.counts.path,
            seen.peak_bytes,
            bounds.peak,
            retained,
            bounds.retained
        );
    }
}

#[test]
fn every_fresh_reservation_failure_drops_partial_payload_before_credit() {
    for shared in [false, true] {
        let snap = snapshot(3, 2, 8, 2, shared);
        let job = Job::default();
        let used = Cell::new(0);
        let mut sites = std::collections::BTreeSet::new();
        let mut finished = false;
        for event in 0..100 {
            FAIL_AT.with(|f| f.set(Some(event)));
            let (site, seen) = craft_alloc_probe::measure_peak(|| {
                let prepared = SourceBuildPlan::inspect(&snap, &job)
                    .unwrap()
                    .materialize(&job, |n| {
                        used.set(n);
                        Ok::<_, ()>(Credit(&used))
                    })
                    .unwrap();
                let site = match prepared.outcome() {
                    Err(SourceFailureRef::Storage(SourceStorageError::Allocation(site))) => {
                        Some(site)
                    }
                    Err(SourceFailureRef::Storage(other)) => panic!("wrong failure: {other:?}"),
                    _ => None,
                };
                drop(prepared);
                assert_eq!(used.get(), 0);
                site
            });
            FAIL_AT.with(|f| f.set(None));
            assert!(seen.valid);
            assert_eq!(seen.live_bytes, 0);
            if let Some(site) = site {
                sites.insert(site);
            } else {
                finished = true;
                break;
            }
        }
        assert!(finished);
        if shared {
            assert!(sites.contains("message"));
            assert!(sites.contains("hierarchy.shared_instance"));
            assert!(sites.contains("hierarchy.shared_module"));
        } else {
            for site in [
                "hierarchy.prefix",
                "hierarchy.adjacency",
                "hierarchy.child_counts",
                "hierarchy.children",
                "hierarchy.stack",
                "hierarchy.base",
                "hierarchy.prefix_text",
                "hierarchy.parents",
                "hierarchy.boundary_map",
                "source.inst_cell",
                "source.cell_inst",
                "source.class_index",
                "source.flat_net",
                "source.net_root",
                "source.ports",
                "source.port_io",
            ] {
                assert!(sites.contains(site), "missing {site}");
            }
        }
    }
}

#[test]
fn interior_hierarchy_parent_and_late_source_cancellation_keep_exact_diagnostics() {
    use crate::build::tests::{stopped, trace, visits};
    for (stage, at) in [
        ("source.hierarchy", 17),
        ("source.join", 9),
        ("source.io", 2),
    ] {
        let (mut fx, _) = super::super::netlist_tests::hierarchy(false);
        let top = fx.top;
        fx.edit(|t| {
            let p = t
                .add_port(top, "io", None, craft_db::PortDir::Input)
                .unwrap();
            t.add_io_pin(p).unwrap();
            t.add_io_pin(p).unwrap();
        });
        let snap = fx.snap();
        let job = Job::default();
        let plan = SourceBuildPlan::inspect(&snap, &job).unwrap();
        let _trace = trace(stage, at, &job);
        let prepared = plan.materialize(&job, |_| Ok::<_, ()>(())).unwrap();
        let Err(SourceFailureRef::Diagnostic(d)) = prepared.outcome() else {
            panic!("cancellation missed {stage}: {:?}", visits())
        };
        stopped(d, stage, at);
        assert_eq!(job.progress().done, 0);
    }
}

#[test]
fn clone_free_operation_trace_never_enters_the_legacy_clone_stage() {
    use crate::build::tests::{trace, visits};
    let snap = snapshot(2, 2, 1, 0, false);
    let job = Job::default();
    let _trace = trace("never", 1, &job);
    let prepared = SourceBuildPlan::inspect(&snap, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    prepared.outcome().unwrap();
    let seen = visits();
    assert!(seen.contains(&"source.borrow"));
    assert!(!seen.contains(&"source.clone.after"));
}

#[test]
fn original_library_and_constraint_arcs_stay_borrowed() {
    let mut snap = snapshot(2, 2, 1, 0, false);
    let job = Job::default();
    snap.design
        .extensions
        .insert("source.test", Arc::new(TestExtension));
    let constraints = Arc::make_mut(&mut snap.design.constraints);
    constraints.files.push("source.sdc".to_owned());
    constraints.file_modes.push("default".to_owned());
    constraints.cmds.push(craft_db::constraints::Constraint {
        file: 0,
        at: craft_db::constraints::SrcSpan { start: 0, end: 18 },
        cmd: craft_db::constraints::Cmd::CurrentDesign {
            name: "top".to_owned(),
        },
    });
    let libs = snap.design.libs.as_ref().unwrap();
    let extension = &snap.design.extensions["source.test"];
    let before = (
        Arc::strong_count(libs),
        Arc::strong_count(&snap.design.constraints),
        Arc::strong_count(extension),
    );
    let plan = SourceBuildPlan::inspect(&snap, &job).unwrap();
    assert_eq!(
        (
            Arc::strong_count(libs),
            Arc::strong_count(&snap.design.constraints),
            Arc::strong_count(extension)
        ),
        before
    );
    let prepared = plan.materialize(&job, |_| Ok::<_, ()>(())).unwrap();
    prepared.outcome().unwrap();
    assert_eq!(
        (
            Arc::strong_count(libs),
            Arc::strong_count(&snap.design.constraints),
            Arc::strong_count(extension)
        ),
        before
    );
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let copied = snap.design.clone();
        assert_eq!(Arc::strong_count(extension), before.2 + 1);
        std::hint::black_box(&copied);
        drop(copied);
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert!(seen.peak_bytes > 0, "extension map clone was not measured");
    eprintln!(
        "legacy extension-bearing Design clone requested {} bytes",
        seen.peak_bytes
    );
    assert_eq!(Arc::strong_count(extension), before.2);
}

#[derive(Debug)]
struct TestExtension;
static EXTENSION: craft_db::ext::ExtensionDef = craft_db::ext::ExtensionDef {
    name: "source.test",
    about: "Source admission fixture.",
    sections: &[],
    load: |_| Ok(Arc::new(TestExtension)),
};
impl craft_db::ext::Extension for TestExtension {
    fn def(&self) -> &'static craft_db::ext::ExtensionDef {
        &EXTENSION
    }
    fn sections(
        &self,
    ) -> Result<
        Vec<craft_db::checkpoint::sections::RawSection<'_>>,
        craft_db::checkpoint::CheckpointError,
    > {
        Ok(Vec::new())
    }
    fn content_eq(&self, other: &dyn craft_db::ext::Extension) -> bool {
        other.downcast_ref::<Self>().is_some()
    }
    fn retag(
        &self,
        _: craft_core::id::DpRegionId,
        _: Option<craft_core::id::DpRegionId>,
    ) -> Option<Arc<dyn craft_db::ext::Extension>> {
        None
    }
    fn dp_region_modules(&self, _: craft_core::id::DpRegionId) -> Vec<u32> {
        Vec::new()
    }
    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[test]
fn isolated_prefix_backing_is_charged_without_other_ledger_slack() {
    let snap = snapshot(1, 0, 0, 0, false);
    let job = Job::default();
    let bounds = SourceBuildPlan::inspect(&snap, &job).unwrap().bounds();
    let allocation = Allocation {
        bounds: Some(bounds),
    };
    let text = "x".repeat(bounds.counts.path);
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        drop(
            allocation
                .text(&[&text], "hierarchy.prefix_text")
                .ok()
                .unwrap(),
        );
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert_eq!(seen.peak_bytes, text.len());
    assert!(seen.peak_bytes <= bounds.prefix_text / bounds.counts.modules);
}

#[test]
fn isolated_adjacency_backing_is_charged_without_other_ledger_slack() {
    let snap = snapshot(1, 20, 0, 0, false);
    let bounds = SourceBuildPlan::inspect(&snap, &Job::default())
        .unwrap()
        .bounds();
    let allocation = Allocation {
        bounds: Some(bounds),
    };
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        drop(
            allocation
                .vector::<u32>(bounds.counts.instances, "hierarchy.children")
                .ok()
                .unwrap(),
        );
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert!(seen.peak_bytes > 0);
    assert!(seen.peak_bytes <= bounds.adjacency_backing);
}

#[test]
fn isolated_boundary_control_storage_is_charged_without_other_ledger_slack() {
    let snap = snapshot(0, 0, 3, 0, false);
    let bounds = SourceBuildPlan::inspect(&snap, &Job::default())
        .unwrap()
        .bounds();
    let allocation = Allocation {
        bounds: Some(bounds),
    };
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let mut map = HashMap::new();
        allocation.boundary_map(&mut map, 3).ok().unwrap();
        for i in 0..3 {
            map.insert((ModuleId::new(0), i, 0), i);
        }
        drop(map);
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert!(seen.peak_bytes > 0);
    assert!(seen.peak_bytes <= bounds.boundary_map);
}

#[test]
fn isolated_shared_and_final_error_overlap_is_charged_without_other_slack() {
    let snap = snapshot(1, 0, 0, 0, false);
    let bounds = SourceBuildPlan::inspect(&snap, &Job::default())
        .unwrap()
        .bounds();
    let allocation = Allocation {
        bounds: Some(bounds),
    };
    let instance = "i".repeat(bounds.counts.path);
    let module = "m".repeat(bounds.counts.module_name);
    let expected = shared_message_len(&instance, &module, u32::MAX).unwrap();
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let inst = allocation
            .text(&[&instance], "hierarchy.shared_instance")
            .ok()
            .unwrap();
        let name = allocation
            .text(&[&module], "hierarchy.shared_module")
            .ok()
            .unwrap();
        let failure = allocation.failure(
            craft_db::error::DB0225,
            format_args!(
                "{}",
                craft_db::hier::SharedText {
                    inst: &inst,
                    module: &name,
                    count: u32::MAX
                }
            ),
        );
        let BuildFailure::Diagnostic(d) = failure else {
            panic!("shared error not admitted")
        };
        assert_eq!(d.message.len(), expected);
        std::hint::black_box((&inst, &name, &d));
        drop(d);
        drop(name);
        drop(inst);
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert_eq!(seen.peak_bytes, instance.len() + module.len() + expected);
    assert!(seen.peak_bytes <= bounds.shared_text + bounds.error_text);
}

#[test]
fn prepared_payload_and_error_drop_before_credit_during_unwind() {
    struct UnwindCredit<'a>(&'a Cell<Option<usize>>);
    impl Drop for UnwindCredit<'_> {
        fn drop(&mut self) {
            self.0.set(craft_alloc_probe::current_live_bytes());
        }
    }
    for shared in [false, true] {
        let baseline = Cell::new(None);
        for prepared in [false, true] {
            let snap = snapshot(3, 2, 3, 0, shared);
            let job = Job::default();
            let live = Cell::new(None);
            let payload: Box<dyn std::any::Any + Send> = Box::new(1u8);
            let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                craft_alloc_probe::measure_peak(|| {
                    let guard = UnwindCredit(&live);
                    if prepared {
                        let value = SourceBuildPlan::inspect(&snap, &job)
                            .unwrap()
                            .materialize(&job, |_| Ok::<_, ()>(guard))
                            .unwrap();
                        assert_eq!(value.outcome().is_err(), shared);
                        std::hint::black_box(&value);
                        std::panic::resume_unwind(payload);
                    }
                    std::hint::black_box(&guard);
                    std::panic::resume_unwind(payload);
                });
            }));
            assert!(unwind.is_err());
            assert!(live.get().is_some());
            if prepared {
                assert_eq!(
                    live.get(),
                    baseline.get(),
                    "prepared payload outlived credit"
                );
            } else {
                baseline.set(live.get());
            }
        }
    }
}

#[test]
fn planned_capacity_failure_precedes_any_string_growth() {
    let snap = snapshot(1, 0, 0, 0, false);
    let mut bounds = SourceBuildPlan::inspect(&snap, &Job::default())
        .unwrap()
        .bounds();
    bounds.counts.path = 2;
    let allocation = Allocation {
        bounds: Some(bounds),
    };
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        assert!(matches!(
            allocation.text(&["abc"], "hierarchy.prefix_text"),
            Err(BuildFailure::Storage(SourceStorageError::Capacity(
                "hierarchy.prefix_text"
            )))
        ));
    });
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(seen.live_bytes, 0);
    let mut text = String::with_capacity(2);
    assert!(
        BoundedWriter {
            text: &mut text,
            limit: 2
        }
        .write_str("abc")
        .is_err()
    );
    assert_eq!(text.len(), 0);
    assert_eq!(text.capacity(), 2);
}

#[test]
fn measured_late_cancellation_retains_error_credit_through_destruction() {
    let (mut fx, _) = super::super::netlist_tests::hierarchy(false);
    let top = fx.top;
    fx.edit(|t| {
        let p = t
            .add_port(top, "extra", None, craft_db::PortDir::Input)
            .unwrap();
        t.add_io_pin(p).unwrap();
    });
    let snap = fx.snap();
    let job = Job::default();
    let plan = SourceBuildPlan::inspect(&snap, &job).unwrap();
    let bounds = plan.bounds();
    let used = Cell::new(0);
    CANCEL_ON.with(|value| *value.borrow_mut() = Some(("source.port_io", job.clone())));
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let prepared = plan
            .materialize(&job, |n| {
                used.set(n);
                Ok::<_, ()>(Credit(&used))
            })
            .unwrap();
        let Err(SourceFailureRef::Diagnostic(d)) = prepared.outcome() else {
            panic!("late cancellation missed")
        };
        assert_eq!(d.code().as_str(), "KRN0003");
        assert_eq!(d.message, "job cancelled");
        assert_eq!(used.get(), bounds.peak);
        drop(prepared);
        assert_eq!(used.get(), 0);
    });
    CANCEL_ON.with(|value| *value.borrow_mut() = None);
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert!(seen.peak_bytes <= bounds.peak);
}

#[test]
fn underreserved_nested_adjacency_fails_before_automatic_growth() {
    struct Underreserve(Allocation);
    impl HierarchyStorage<BuildFailure> for Underreserve {
        fn vector<T>(&self, n: usize, site: &'static str) -> Result<Vec<T>, BuildFailure> {
            self.0.vector(
                if site == "hierarchy.children" {
                    n.saturating_sub(1)
                } else {
                    n
                },
                site,
            )
        }
        fn text(&self, parts: &[&str], site: &'static str) -> Result<String, BuildFailure> {
            self.0.text(parts, site)
        }
        fn boundary_map(
            &self,
            map: &mut HashMap<(ModuleId, u32, i32), u32>,
            n: usize,
        ) -> Result<(), BuildFailure> {
            self.0.boundary_map(map, n)
        }
        fn room(
            &self,
            len: usize,
            additional: usize,
            limit: usize,
            site: &'static str,
        ) -> Result<(), BuildFailure> {
            self.0.room(len, additional, limit, site)
        }
    }
    let snap = snapshot(1, 3, 0, 0, false);
    let bounds = SourceBuildPlan::inspect(&snap, &Job::default())
        .unwrap()
        .bounds();
    let policy = Underreserve(Allocation {
        bounds: Some(bounds),
    });
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let outcome = module_prefixes_with_storage(&snap.design, || Ok(()), &policy);
        assert!(matches!(
            outcome,
            Err(PrefixError::Check(BuildFailure::Storage(
                SourceStorageError::Capacity("hierarchy.children")
            )))
        ));
    });
    assert!(seen.valid);
    assert_eq!(seen.live_bytes, 0);
    assert!(seen.peak_bytes <= bounds.peak);
}

#[test]
fn checked_source_arithmetic_and_error_templates_refuse_overflow() {
    assert_eq!(add(usize::MAX, 1), Err(SourcePlanError::Overflow));
    assert_eq!(
        fresh_vec_layout::<u32>(usize::MAX),
        Err(AccountingError::Overflow)
    );
    assert_eq!(
        SourcePlanError::from(AccountingError::UnsupportedLayout),
        SourcePlanError::UnsupportedLayout
    );
    assert_eq!(formatted_len(format_args!("{} {}", "λ", 123)), Ok(6));
    assert_eq!(shared_message_len("u","s",1).unwrap(),"module `s` is instantiated more than once (1 more, such as `u`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first".len());
}
