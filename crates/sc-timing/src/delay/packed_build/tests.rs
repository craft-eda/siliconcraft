use super::*;
use crate::delay::testlib::*;
use craft_db::library::{DelayKind, Master, Sense, Table, TableVar, Thresholds};
use std::cell::Cell;
use std::sync::Arc;

#[global_allocator]
static ALLOC: craft_alloc_probe::Counting = craft_alloc_probe::Counting::new();

thread_local! {
    static FAIL: Cell<Option<usize>> = const { Cell::new(None) };
}
pub(super) fn inject_reserve_failure(at: Option<usize>) {
    FAIL.with(|value| value.set(at));
}
pub(super) fn fail_reserve() -> bool {
    FAIL.with(|value| match value.get() {
        Some(0) => {
            value.set(None);
            true
        }
        Some(n) => {
            value.set(Some(n - 1));
            false
        }
        None => false,
    })
}

#[test]
fn checked_arithmetic_and_formatting_reject_overflow() {
    assert_eq!(add(usize::MAX, 1), Err(PackedPlanError::Overflow));
    assert_eq!(
        fresh_vec_layout::<f64>(usize::MAX),
        Err(AccountingError::Overflow)
    );
    assert_eq!(formatted_len(format_args!("{} {}", "λ", 123)), Ok(6));
}

fn fixture(arcs: usize, shared: bool, elements: u32, notes: bool) -> LibSet {
    let t = Table {
        var_1: Some(TableVar::InputSlewPs),
        var_2: None,
        index_1: (1..=elements).map(f64::from).collect(),
        index_2: vec![],
        values: (0..elements)
            .map(|n| if n == 0 { -0.0 } else { f64::from(n) })
            .collect(),
    };
    let tables = Arc::new(nldm(t.clone(), t));
    let fit = fitted(fit(-0.0, 1.0, 2.0, 1.0, 4.0), -0.0, 1.0);
    let mut result = Vec::new();
    for i in 0..arcs {
        let mut a = arc(
            Sense::Positive,
            None,
            Nldm::default(),
            Some(Arc::clone(&fit)),
        );
        a.tables = if shared {
            Arc::clone(&tables)
        } else {
            Arc::new((*tables).clone())
        };
        if notes {
            a.kind = UNTIMED[i % UNTIMED.len()];
        }
        result.push(a);
    }
    let mut pins = a_y(1.0);
    pins[0].name = "λ".repeat(1000);
    pins[1].name = "output".repeat(200);
    unchecked(vec![
        master(&"master".repeat(300), pins, result),
        master("unused", a_y(0.0), vec![]),
    ])
}

fn unchecked(masters: Vec<Master>) -> LibSet {
    set_unchecked(vec![library(
        "test",
        DelayKind::Liberty,
        Thresholds::default(),
        masters,
    )])
}

fn compare_bits(actual: &PackedLib, expected: &PackedLib) {
    assert_eq!(actual, expected);
    assert!(
        actual
            .data
            .iter()
            .zip(&expected.data)
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    for (a, b) in actual.pins.iter().zip(&expected.pins) {
        let values = |pin: &PinRec| {
            pin.cap_ff
                .into_iter()
                .chain(pin.thresholds.input)
                .chain(pin.thresholds.output)
                .chain(pin.thresholds.slew_lower)
                .chain(pin.thresholds.slew_upper)
                .chain([pin.thresholds.derate])
        };
        assert!(
            values(a)
                .zip(values(b))
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }
    for (a, b) in actual.arcs.iter().zip(&expected.arcs) {
        assert_eq!(a.from_cap_ff.to_bits(), b.from_cap_ff.to_bits());
        assert_eq!(a.unit_ps.map(f64::to_bits), b.unit_ps.map(f64::to_bits));
    }
    for (a, b) in actual.fits.iter().zip(&expected.fits) {
        for (a, b) in [&a.rise, &a.fall].into_iter().zip([&b.rise, &b.fall]) {
            if let (Some(a), Some(b)) = (a, b) {
                assert_eq!(
                    [
                        a.a_ps,
                        a.b_ps,
                        a.c,
                        a.e_ps,
                        a.rms_ps,
                        a.max_ps,
                        a.slew_lo_ps,
                        a.slew_hi_ps,
                        a.gain_lo,
                        a.gain_hi
                    ]
                    .map(f64::to_bits),
                    [
                        b.a_ps,
                        b.b_ps,
                        b.c,
                        b.e_ps,
                        b.rms_ps,
                        b.max_ps,
                        b.slew_lo_ps,
                        b.slew_hi_ps,
                        b.gain_lo,
                        b.gain_hi
                    ]
                    .map(f64::to_bits)
                );
            }
        }
        for (a, b) in [&a.rise_slew, &a.fall_slew]
            .into_iter()
            .zip([&b.rise_slew, &b.fall_slew])
        {
            if let (Some(a), Some(b)) = (a, b) {
                assert_eq!(
                    [a.f_ps, a.g_ps, a.rms_ps].map(f64::to_bits),
                    [b.f_ps, b.g_ps, b.rms_ps].map(f64::to_bits)
                );
            }
        }
    }
}

fn verify(libs: &LibSet) -> (PackedBuildBounds, usize, usize) {
    let job = Job::default();
    let expected = PackedLib::build(libs);
    let mut retained = 0;
    let mut bounds = None;
    let ((), inspection) = craft_alloc_probe::measure_peak(|| {
        bounds = Some(PackedBuildPlan::inspect(libs, &job).unwrap().bounds());
    });
    assert!(inspection.valid);
    assert_eq!(inspection.peak_bytes, 0);
    let bounds = bounds.unwrap();
    let ((), observed) = craft_alloc_probe::measure_peak(|| {
        let admitted = PackedBuildPlan::inspect(libs, &job)
            .unwrap()
            .materialize(&job, |_| Ok::<_, ()>(()))
            .unwrap();
        retained = admitted.retained_bytes();
        assert!(retained <= bounds.retained);
        match (&expected, admitted.outcome()) {
            (Ok((p, n)), Ok((actual, notes))) => {
                assert!(
                    actual.gain.is_none(),
                    "admitted packing does not construct a gain timer"
                );
                compare_bits(actual, p);
                assert_eq!(notes, n);
            }
            (Err(expected), Err(PackedFailureRef::Diagnostic(actual))) => {
                assert_eq!(actual, expected);
            }
            _ => panic!("admitted and legacy outcomes differ"),
        }
        drop(admitted);
    });
    assert!(observed.valid, "{observed:?}");
    assert_eq!(observed.live_bytes, 0);
    assert!(
        observed.peak_bytes <= bounds.peak,
        "{observed:?} {bounds:?}"
    );
    (bounds, retained, observed.peak_bytes)
}

#[test]
fn complete_materialization_covers_unused_unicode_large_shared_and_distinct_tables() {
    verify(&LibSet {
        corner: String::new(),
        libs: vec![],
    });
    for (arcs, shared, elements, notes) in [
        (3, true, 1, true),
        (29, false, 3, false),
        (57, false, 1, false),
        (113, true, 1, false),
        (1, false, 4096, false),
    ] {
        let libs = fixture(arcs, shared, elements, notes);
        let (bounds, retained, peak) = verify(&libs);
        eprintln!(
            "arcs={arcs} shared={shared} elements={elements} notes={notes} peak_bound={} measured={peak} retained={retained}",
            bounds.peak
        );
    }
}

#[test]
fn shared_tables_keep_exact_ranges_and_equal_distinct_tables_do_not_merge() {
    let t = table(
        TableVar::InputSlewPs,
        &[1.0, 2.0],
        TableVar::LoadFf,
        &[3.0, 4.0],
        &[1.0, 2.0, 3.0, 4.0],
    );
    let shared = Arc::new(Nldm {
        cell_rise: Some(t.clone()),
        rise_transition: Some(constant(1.0)),
        cell_fall: Some(t),
        fall_transition: Some(constant(2.0)),
        ..Nldm::default()
    });
    let mut first = arc(Sense::Positive, None, Nldm::default(), None);
    first.tables = Arc::clone(&shared);
    let mut second = first.clone();
    second.tables = Arc::new((*shared).clone());
    let third = first.clone();
    let libs = unchecked(vec![master("C", a_y(1.0), vec![first, second, third])]);
    let job = Job::default();
    let admitted = PackedBuildPlan::inspect(&libs, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    let (packed, _) = admitted.outcome().unwrap();
    assert_eq!(packed.data.len(), 36);
    assert_eq!(packed.arcs[0].delay, packed.arcs[2].delay);
    assert_ne!(packed.arcs[0].delay, packed.arcs[1].delay);
    assert_eq!(packed.arcs[0].delay[0].as_ref().unwrap().i1, 0..2);
    assert_eq!(packed.arcs[0].delay[0].as_ref().unwrap().i2, 2..4);
    assert_eq!(packed.arcs[0].delay[0].as_ref().unwrap().v, 4);
    verify(&libs);
}

#[test]
fn late_error_is_charged_and_every_reserve_failure_is_fixed() {
    let mut libs = fixture(29, false, 1, true);
    let master = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
    let last = Arc::make_mut(&mut master.arcs.last_mut().unwrap().tables);
    last.cell_rise.as_mut().unwrap().var_1 = Some(TableVar::ConstrainedSlewPs);
    verify(&libs);
    let sites = [
        "cells",
        "pins",
        "arcs",
        "fits",
        "data",
        "table_map",
        "fit_map",
        "name",
        "message",
        "notes",
    ];
    let covered = Cell::new(0u16);
    for (libs, late) in [(libs, true), (fixture(3, false, 1, true), false)] {
        let job = Job::default();
        let used = Cell::new(0);
        let mut attempts = 0;
        loop {
            FAIL.with(|f| f.set(Some(attempts)));
            let (finished, seen) = craft_alloc_probe::measure_peak(|| {
                let admitted = PackedBuildPlan::inspect(&libs, &job)
                    .unwrap()
                    .materialize(&job, |n| {
                        used.set(n);
                        Ok::<_, ()>(Credit(&used))
                    })
                    .unwrap();
                assert_eq!(used.get(), admitted.bounds().peak);
                let finished = match admitted.outcome() {
                    Err(PackedFailureRef::Storage(PackedStorageError::Allocation(site))) => {
                        let i = sites.iter().position(|name| *name == site).unwrap();
                        covered.set(covered.get() | (1 << i));
                        false
                    }
                    Err(PackedFailureRef::Diagnostic(d)) if late => {
                        assert_eq!(d.code().as_str(), "TIM0306");
                        true
                    }
                    Ok((_, notes)) if !late => {
                        assert_eq!(notes.len(), 3);
                        true
                    }
                    _ => panic!("wrong injected failure outcome"),
                };
                drop(admitted);
                assert_eq!(used.get(), 0);
                finished
            });
            assert!(seen.valid, "reserve{attempts}: {seen:?}");
            assert_eq!(seen.live_bytes, 0);
            if finished {
                break;
            }
            attempts += 1;
            assert!(attempts < 100);
        }
        FAIL.with(|f| f.set(None));
        if late {
            assert_eq!(attempts, 10);
        }
    }
    assert_eq!(covered.get(), (1 << sites.len()) - 1);
}

#[test]
fn retained_output_owns_no_library_arc_and_survives_input_drop() {
    let libs = fixture(8, true, 1, false);
    let job = Job::default();
    let before = Arc::strong_count(&libs.libs[0].library);
    let plan = PackedBuildPlan::inspect(&libs, &job).unwrap();
    assert_eq!(Arc::strong_count(&libs.libs[0].library), before);
    let admitted = plan.materialize(&job, |_| Ok::<_, ()>(())).unwrap();
    assert_eq!(Arc::strong_count(&libs.libs[0].library), before);
    let weak = Arc::downgrade(&libs.libs[0].library);
    drop(libs);
    assert!(weak.upgrade().is_none());
    assert_eq!(admitted.outcome().unwrap().0.cells.len(), 2);
    assert_eq!(admitted.outcome().unwrap().0.arcs.len(), 8);
}

#[test]
fn bounded_writes_refuse_before_growth_and_fits_have_no_owned_backing() {
    assert!(!std::mem::needs_drop::<FittedDelay>());
    assert!(!std::mem::needs_drop::<Packed>());
    let libs = fixture(1, true, 1, false);
    let job = Job::default();
    let mut bounds = PackedBuildPlan::inspect(&libs, &job).unwrap().bounds();
    bounds.counts.pins = 0;
    let result = PackedLib::build_bounded(&libs, &job, bounds);
    assert!(matches!(
        result,
        Err(BuildFailure::Storage(PackedStorageError::Capacity("pins")))
    ));
    let fitted = fitted(fit(1.0, 2.0, 3.0, 1.0, 5.0), 1.0, 2.0);
    // Exhaustive destructuring makes adding a new owned fit field a compile error.
    let FittedDelay {
        rise,
        fall,
        rise_slew,
        fall_slew,
    } = &*fitted;
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let _fit = std::hint::black_box(FittedDelay {
            rise: rise.clone(),
            fall: fall.clone(),
            rise_slew: rise_slew.clone(),
            fall_slew: fall_slew.clone(),
        });
    });
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
}

struct Credit<'a>(&'a Cell<usize>);
impl Drop for Credit<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert_eq!(
                craft_alloc_probe::current_live_bytes(),
                Some(0),
                "payload outlived credit"
            );
        }
        self.0.set(0);
    }
}

#[test]
fn charged_success_notes_and_failure_drop_before_credit_including_unwind() {
    struct UnwindCredit<'a> {
        used: &'a Cell<usize>,
        live: &'a Cell<Option<usize>>,
    }
    impl Drop for UnwindCredit<'_> {
        fn drop(&mut self) {
            self.live.set(craft_alloc_probe::current_live_bytes());
            self.used.set(0);
        }
    }
    for malformed in [false, true] {
        let mut libs = fixture(3, true, 1, true);
        if malformed {
            Arc::make_mut(
                &mut Arc::make_mut(&mut libs.libs[0].library).masters[0].arcs[0].tables,
            )
            .cell_rise
            .as_mut()
            .unwrap()
            .values[0] = f64::NAN;
        }
        let job = Job::default();
        let plan = PackedBuildPlan::inspect(&libs, &job).unwrap();
        let bounds = plan.bounds();
        let used = Cell::new(0);
        let ((), seen) = craft_alloc_probe::measure_peak(|| {
            let admitted = plan
                .materialize(&job, |n| {
                    used.set(n);
                    Ok::<_, ()>(Credit(&used))
                })
                .unwrap();
            match admitted.outcome() {
                Ok((_, notes)) => assert_eq!(notes.len(), 3),
                Err(PackedFailureRef::Diagnostic(d)) => assert_eq!(d.code().as_str(), "TIM0001"),
                _ => panic!("unexpected outcome"),
            }
            assert_eq!(used.get(), bounds.peak);
            drop(admitted);
            assert_eq!(used.get(), 0);
        });
        assert!(seen.valid);
        assert_eq!(seen.live_bytes, 0);
    }
    // The unwinder itself can allocate. Measure the same unwind without payload
    // first; compare observed storage rather than assuming a runtime byte count.
    let baseline = Cell::new(None);
    for packed in [false, true] {
        let libs = fixture(3, true, 1, true);
        let job = Job::default();
        let used = Cell::new(0);
        let live = Cell::new(None);
        let payload: Box<dyn std::any::Any + Send> = Box::new(1u8);
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            craft_alloc_probe::measure_peak(|| {
                let guard = UnwindCredit {
                    used: &used,
                    live: &live,
                };
                if packed {
                    let admitted = PackedBuildPlan::inspect(&libs, &job)
                        .unwrap()
                        .materialize(&job, |n| {
                            used.set(n);
                            Ok::<_, ()>(guard)
                        })
                        .unwrap();
                    assert_eq!(admitted.outcome().unwrap().1.len(), 3);
                    std::hint::black_box(&admitted);
                    std::panic::resume_unwind(payload);
                }
                std::hint::black_box(&guard);
                std::panic::resume_unwind(payload);
            });
        }));
        assert!(unwind.is_err());
        assert_eq!(used.get(), 0);
        assert!(live.get().is_some());
        if packed {
            assert_eq!(
                live.get(),
                baseline.get(),
                "packed payload outlived credit during unwind"
            );
        } else {
            baseline.set(live.get());
        }
    }
}

#[test]
fn all_three_notes_and_usable_and_unusable_fit_bounds_match() {
    for usable in [false, true] {
        let mut libs = fixture(3, false, 1, true);
        if !usable {
            Arc::make_mut(&mut libs.libs[0].library).masters[0].pins[0].cap_ff = 0.0;
        }
        verify(&libs);
        let (packed, notes) = PackedLib::build(&libs).unwrap();
        assert_eq!(notes.len(), 3);
        assert_eq!(packed.fits.len(), usize::from(usable));
        assert!(notes.iter().all(|n| n.code().as_str() == "TIM0304"));
    }
}

#[test]
fn every_table_error_template_matches_full_legacy_diagnostic() {
    for case in 0..9 {
        let mut libs = fixture(1, false, 2, false);
        let tables =
            Arc::make_mut(&mut Arc::make_mut(&mut libs.libs[0].library).masters[0].arcs[0].tables);
        let t = tables.cell_rise.as_mut().unwrap();
        match case {
            0 => t.index_1[0] = f64::INFINITY,
            1 => t.index_1.swap(0, 1),
            2 => t.values[1] = f64::NAN,
            3 => t.var_2 = Some(TableVar::LoadFf),
            4 => t.var_1 = None,
            5 => t.values.push(1.0),
            6 => t.var_1 = Some(TableVar::ConstrainedSlewPs),
            7 => tables.rise_transition = None,
            _ => {
                t.var_2 = Some(TableVar::LoadFf);
                t.index_2 = vec![2.0, 1.0];
            }
        }
        verify(&libs);
    }
}

#[test]
fn the_existing_twenty_two_value_shared_fixture_keeps_offsets() {
    let shared = Arc::new(nldm(
        table(
            TableVar::InputSlewPs,
            &[10.0, 20.0],
            TableVar::LoadFf,
            &[1.0, 2.0],
            &[1.0, 2.0, 3.0, 4.0],
        ),
        constant(1.0),
    ));
    let mut a0 = arc(Sense::Positive, None, Nldm::default(), None);
    a0.tables = shared;
    let mut a1 = arc(
        Sense::Negative,
        None,
        nldm(constant(9.0), constant(1.0)),
        None,
    );
    a1.kind = craft_db::library::ArcKind::RisingEdge;
    let mut a2 = a0.clone();
    a2.kind = craft_db::library::ArcKind::HoldRising;
    let libs = one(vec![master("S", a_y(1.0), vec![a0, a1, a2])]);
    verify(&libs);
    let job = Job::default();
    let admitted = PackedBuildPlan::inspect(&libs, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    assert_eq!(admitted.outcome().unwrap().0.data.len(), 22);
    assert_eq!(
        admitted.outcome().unwrap().0.arcs[0].delay,
        admitted.outcome().unwrap().0.arcs[2].delay
    );
}

#[test]
fn cancellation_checks_preserve_exact_interior_stop_and_work() {
    use crate::build::tests::{stopped, trace};
    let libs = fixture(1, true, 128, false);
    let job = Job::default();
    let plan = PackedBuildPlan::inspect(&libs, &job).unwrap();
    let _trace = trace("packed.value", 73, &job);
    let admitted = plan.materialize(&job, |_| Ok::<_, ()>(())).unwrap();
    let Err(PackedFailureRef::Diagnostic(d)) = admitted.outcome() else {
        panic!("missing cancellation");
    };
    stopped(d, "packed.value", 73);
    assert_eq!(job.progress().done, 0);
}

#[test]
fn cancelled_after_admission_uses_fallible_message_storage() {
    let libs = fixture(1, true, 1, false);
    let job = Job::default();
    let plan = PackedBuildPlan::inspect(&libs, &job).unwrap();
    let used = Cell::new(0);
    FAIL.with(|f| f.set(Some(0)));
    let ((), seen) = craft_alloc_probe::measure_peak(|| {
        let admitted = plan
            .materialize(&job, |n| {
                job.cancel();
                used.set(n);
                Ok::<_, ()>(Credit(&used))
            })
            .unwrap();
        assert!(matches!(
            admitted.outcome(),
            Err(PackedFailureRef::Storage(PackedStorageError::Allocation(
                "message"
            )))
        ));
        assert_eq!(used.get(), admitted.bounds().peak);
        drop(admitted);
    });
    FAIL.with(|f| f.set(None));
    assert!(seen.valid);
    assert_eq!(seen.peak_bytes, 0);
    assert_eq!(used.get(), 0);
}

fn isolated_term_fixture() -> (LibSet, PackedBuildBounds) {
    let mut libs = fixture(1, false, 1, false);
    let job = Job::default();
    let m = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
    Arc::make_mut(&mut m.arcs[0].tables)
        .cell_rise
        .as_mut()
        .unwrap()
        .var_1 = Some(TableVar::ConstrainedSlewPs);
    let bounds = PackedBuildPlan::inspect(&libs, &job).unwrap().bounds();
    assert_eq!(
        bounds.peak,
        bounds.arrays
            + bounds.names
            + bounds.table_map
            + bounds.fit_map
            + bounds.notes
            + bounds.error_text
    );
    (libs, bounds)
}

#[test]
fn name_term_covers_isolated_copy_with_no_other_slack() {
    let (libs, bounds) = isolated_term_fixture();
    let allocation = Allocation {
        bounds: Some(bounds),
    };
    let source = &libs.libs[0].library.masters[0].name;
    let ((), names) =
        craft_alloc_probe::measure_peak(|| drop(allocation.name(source).ok().unwrap()));
    assert!(names.valid);
    assert_eq!(names.peak_bytes, source.len());
    assert!(names.peak_bytes <= bounds.names);
}

#[test]
fn table_map_term_covers_isolated_reserve_with_no_other_slack() {
    let (_, bounds) = isolated_term_fixture();
    let allocation = Allocation {
        bounds: Some(bounds),
    };
    let ((), maps) = craft_alloc_probe::measure_peak(|| {
        let mut map = HashMap::<*const Nldm, Packed>::new();
        allocation
            .map(&mut map, bounds.counts.arcs, "table_map")
            .ok()
            .unwrap();
        drop(map);
    });
    assert!(maps.valid);
    assert!(maps.peak_bytes > 0);
    assert!(maps.peak_bytes <= bounds.table_map);
}

#[test]
fn error_term_covers_isolated_message_with_no_other_slack() {
    let (libs, bounds) = isolated_term_fixture();
    let allocation = Allocation {
        bounds: Some(bounds),
    };
    let expected = PackedLib::build(&libs).unwrap_err();
    let ((), errors) = craft_alloc_probe::measure_peak(|| {
        let actual = allocation.failure(
            expected.code().clone(),
            format_args!("{}", expected.message),
        );
        let BuildFailure::Diagnostic(actual) = actual else {
            panic!("error term did not cover diagnostic");
        };
        assert_eq!(actual, expected);
        drop(actual);
    });
    assert!(errors.valid);
    assert_eq!(errors.peak_bytes, expected.message.len());
    assert!(errors.peak_bytes <= bounds.error_text);
}

#[test]
fn the_bounded_build_has_room_for_the_waveforms() {
    use craft_db::library::{DriverWaves, WaveSource};
    let t = Table {
        var_1: Some(TableVar::InputSlewPs),
        var_2: Some(TableVar::LoadFf),
        index_1: vec![1.0, 2.0],
        index_2: vec![1.0, 2.0],
        values: vec![1.0, 2.0, 3.0, 4.0],
    };
    let wave = |t0: f64| DriverWaves {
        slew: vec![10.0, 20.0],
        load: vec![1.0, 2.0, 4.0],
        levels: vec![0.2, 0.5, 0.8],
        time: (0..18).map(|i| t0 + f64::from(i)).collect(),
        current: (0..18).map(|i| 1.0 + f64::from(i)).collect(),
        reference: vec![0.0, 1.0],
        swing: 0.7,
        source: WaveSource::Ccs,
    };
    let mut n = nldm(t.clone(), t);
    n.rise_wave = Some(wave(1.0));
    n.fall_wave = Some(wave(2.0));
    let libs = unchecked(vec![master(
        "INV",
        a_y(1.0),
        vec![arc(Sense::Negative, None, n, None)],
    )]);
    let job = Job::default();
    let admitted = PackedBuildPlan::inspect(&libs, &job)
        .unwrap()
        .materialize(&job, |_| Ok::<_, ()>(()))
        .unwrap();
    // The bound counted the waveforms: the build did not run out of room for them.
    let (packed, _) = admitted.outcome().unwrap();
    let one = 2 + 3 + 3 + 2 + 18 + 18;
    assert_eq!(packed.data.len(), 32 + 2 * one);
    assert!(packed.arcs[0].wave.iter().all(Option::is_some));
}
