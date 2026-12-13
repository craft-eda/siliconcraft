//! Tests of the waveform model of correlate mode through the timer, on the hand library of
//! `timer_tests`: the inverter has a waveform `t = 7 + 0.1 s + 4 c v` (ps, fF) for both edges
//! on the slew axis of the tables and a load axis that starts at `load_lo`; the flops have none.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "hand values in numeric tests"
)]

use sc_api::diag::Severity;
use sc_db::library::{DriverWaves, WaveSource};
use sc_db::{LibSet, PortDir, Snapshot};

use crate::delay::DelayMode::{Correlate, Estimate};
use crate::knobs::TimingKnobs;
use crate::timer::tests::{HEAD, SC, at, design_db_in, knobs, libs_edit, timer_with};
use crate::types::El;

fn wave_libs(load_lo: f64) -> LibSet {
    wave_libs_on(load_lo, &[("INV", usize::MAX)], 0.0)
}

/// The hand library with the waveform on the first `n` arcs of each master `(name, n)`. With
/// `bend` not 0 the waveform is curved in a way that depends on the input slew (the shape of the
/// driving point is then not the same for every input slew).
fn wave_libs_on(load_lo: f64, on: &[(&str, usize)], bend: f64) -> LibSet {
    wave_libs_slews(load_lo, on, bend, [0.0, 50.0, 200.0])
}

/// [`wave_libs_on`] on the slew axis `slews` of the waveform (the tables keep theirs).
fn wave_libs_slews(load_lo: f64, on: &[(&str, usize)], bend: f64, slews: [f64; 3]) -> LibSet {
    let loads = [load_lo, 5.0, 50.0];
    let levels = [0.1, 0.2, 0.3, 0.5, 0.65, 0.8, 0.9];
    let mut time = Vec::new();
    let mut current = Vec::new();
    for s in slews {
        for c in loads {
            for v in levels {
                time.push(7.0 + 0.1 * s + 4.0 * c * (v + bend * s * v * v));
                // i = C dv/dt of the time above, so the hold resistance of the tail is the one
                // the times imply.
                current.push(1.0 / (4.0 * (1.0 + 2.0 * bend * s * v)));
            }
        }
    }
    let w = DriverWaves {
        slew: slews.to_vec(),
        load: loads.to_vec(),
        levels: levels.to_vec(),
        time,
        current,
        reference: vec![0.0; slews.len()],
        swing: 1.0,
        source: WaveSource::Ccs,
    };
    libs_edit(|l| {
        for &(name, n) in on {
            let m = l.masters.iter_mut().find(|m| m.name == name).unwrap();
            for a in m.arcs.iter_mut().take(n) {
                let t = std::sync::Arc::make_mut(&mut a.tables);
                t.rise_wave = Some(w.clone());
                t.fall_wave = Some(w.clone());
            }
        }
    })
}

fn wave_loop(load_lo: f64) -> Snapshot {
    wave_loop_in(wave_libs(load_lo))
}

fn wave_loop_in(libs: LibSet) -> Snapshot {
    design_db_in(
        libs,
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_b"), ("Q", "n_a")],
            ),
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_c"), ("Q", "n_d")],
            ),
            ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    )
    .snapshot()
}

/// The timer of correlate mode with the waveform read off: the table rule at the effective
/// capacitance, the reference the waveform model is compared with.
fn table_rule(
    snap: &Snapshot,
    sdc: &str,
) -> Result<(crate::timer::Timer, Vec<sc_api::diag::Diagnostic>), sc_api::diag::Diagnostic> {
    let (mut t, d) = timer_with(snap, sdc, &knobs())?;
    t.wave = false;
    Ok((t, d))
}

/// An arc with a waveform is read through it (the output slew of the inverter is the time
/// between its 20 and 80 percent points), and the arcs with none (the flops) are timed as with
/// the table rule and counted in one note with their nets.
#[test]
fn the_waveform_model_reads_the_waveform_and_counts_the_arcs_without_one() {
    let snap = wave_loop(1.0);
    let (mut t, diags) = timer_with(&snap, HEAD, &knobs()).unwrap();
    // The inverter drives the 1.5 fF of a flop input.
    let v = at(&mut t, "u_inv1/Y");
    let s = t.slew(v, SC).unwrap()[El::Late.idx()];
    // A capacitor takes the slew of the tables, anchored; the delay is anchored the same way.
    let (mut c, _) = table_rule(&snap, HEAD).unwrap();
    let vc = at(&mut c, "u_inv1/Y");
    let table = c.slew(vc, SC).unwrap()[El::Late.idx()];
    assert_eq!(
        [s[0].to_bits(), s[1].to_bits()],
        [table[0].to_bits(), table[1].to_bits()]
    );
    assert!(s[0] != 4.0 * 1.5 * 0.6, "{s:?}");
    let notes = t.notes().unwrap().to_vec();
    let no_wave: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "TIM0430")
        .collect();
    assert_eq!(no_wave.len(), 1, "{notes:?}");
    assert_eq!(
        no_wave[0].message,
        "2 nets have a driver arc with no waveform for the edge and were timed with the \
         effective capacitance model; first: n_a, n_d"
    );
    assert!(notes.iter().all(|d| d.code().as_str() != "TIM0431"));
    assert!(diags.iter().all(|d| d.severity() != Severity::Error));
    // The same design with the waveform read off has the table slew at the inverter and none of the notes.
    let (_, diags) = table_rule(&snap, HEAD).unwrap();
    assert!(
        c.notes()
            .unwrap()
            .iter()
            .chain(&diags)
            .all(|d| !["TIM0430", "TIM0431", "TIM0432"].contains(&d.code().as_str()))
    );
}

/// A load below the first point of the load axis is read by the linear continuation of the first
/// cell and counted (`TIM0436`); the waveform of the hand library is affine in the load, so the
/// delay is the exact one, and the slew is the table's.
#[test]
fn a_load_below_the_waveform_axis_is_continued_and_counted() {
    let snap = wave_loop(2.0);
    let (mut t, _) = timer_with(&snap, HEAD, &knobs()).unwrap();
    let notes = t.notes().unwrap().to_vec();
    let off: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "TIM0436")
        .collect();
    assert_eq!(off.len(), 1, "{notes:?}");
    assert_eq!(
        off[0].message,
        "2 nets have a driver waveform read below the first load point of the library and \
         continued linearly; first: n_c, n_b"
    );
    assert!(
        notes
            .iter()
            .all(|d| !["TIM0431", "TIM0437", "TIM0438"].contains(&d.code().as_str())),
        "{notes:?}"
    );
    // A capacitor takes the slew of the tables whatever the continuation of the waveform.
    let v = at(&mut t, "u_inv1/Y");
    let s = t.slew(v, SC).unwrap()[El::Late.idx()];
    let (mut c, _) = table_rule(&snap, HEAD).unwrap();
    let vc = at(&mut c, "u_inv1/Y");
    let table = c.slew(vc, SC).unwrap()[El::Late.idx()];
    assert_eq!(
        [s[0].to_bits(), s[1].to_bits()],
        [table[0].to_bits(), table[1].to_bits()]
    );
}

/// An ideal clock gives the clock pin the slew 0, below the first point (10 ps) of the slew axis
/// of the waveform of the flop. The clock-to-output stage is timed with the waveform continued
/// linearly below the axis and counted (`TIM0439`), not with the effective capacitance model
/// (`TIM0431`); the hand waveform is affine in the slew, so the figures are the tables' own
/// (a capacitor is anchored to them) and equal those of the table rule.
#[test]
fn a_clock_to_output_stage_at_the_ideal_clock_slew_is_timed_with_the_waveform() {
    let libs = wave_libs_slews(
        1.0,
        &[("INV", usize::MAX), ("DFF", usize::MAX)],
        0.0,
        [10.0, 50.0, 200.0],
    );
    let snap = wave_loop_in(libs);
    let (mut t, diags) = timer_with(&snap, HEAD, &knobs()).unwrap();
    let notes = t.notes().unwrap().to_vec();
    assert!(diags.iter().all(|d| d.severity() != Severity::Error));
    assert!(
        notes
            .iter()
            .all(|d| !["TIM0430", "TIM0431", "TIM0435", "TIM0440", "TIM0441"]
                .contains(&d.code().as_str())),
        "{notes:?}"
    );
    let below: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "TIM0439")
        .collect();
    assert_eq!(below.len(), 1, "{notes:?}");
    assert_eq!(
        below[0].message,
        "2 nets have a driver waveform read below the first input slew point of the library \
         and continued linearly; first: n_a, n_d"
    );
    let (mut c, _) = table_rule(&snap, HEAD).unwrap();
    for pin in ["u_ff1/Q", "u_inv1/Y", "u_ff2/Q"] {
        let (v, vc) = (at(&mut t, pin), at(&mut c, pin));
        let (s, sc) = (
            t.slew(v, SC).unwrap()[El::Late.idx()],
            c.slew(vc, SC).unwrap()[El::Late.idx()],
        );
        assert_eq!(
            [s[0].to_bits(), s[1].to_bits()],
            [sc[0].to_bits(), sc[1].to_bits()],
            "{pin}"
        );
    }
    let (v, vc) = (at(&mut t, "u_ff2/D"), at(&mut c, "u_ff2/D"));
    assert_eq!(
        t.slack(v, SC, El::Late).unwrap(),
        c.slack(vc, SC, El::Late).unwrap()
    );
}

/// An input slew above the last point of the axis (22 ps and more against 10 ps, the slew at the
/// output of the flop) is continued above and counted (`TIM0440`).
#[test]
fn a_slew_above_the_waveform_axis_is_continued_and_counted() {
    let snap = wave_loop_in(wave_libs_slews(
        1.0,
        &[("INV", usize::MAX), ("DFF", usize::MAX)],
        0.0,
        [0.0, 5.0, 10.0],
    ));
    let sdc = HEAD;
    let (mut t, _) = timer_with(&snap, sdc, &knobs()).unwrap();
    let notes = t.notes().unwrap().to_vec();
    let above: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "TIM0440")
        .collect();
    assert_eq!(above.len(), 1, "{notes:?}");
    assert!(
        above[0]
            .message
            .starts_with("2 nets have a driver waveform read above")
    );
    assert!(
        notes
            .iter()
            .all(|d| !["TIM0431", "TIM0441"].contains(&d.code().as_str())),
        "{notes:?}"
    );
}

/// A continuation of the slew that is no waveform (times that fall with the level) is timed with
/// the effective capacitance model and counted (`TIM0441`), never used.
#[test]
fn a_slew_continuation_that_is_no_waveform_falls_back_and_is_counted() {
    let snap = wave_loop_in(wave_libs_slews(
        1.0,
        &[("INV", usize::MAX), ("DFF", usize::MAX)],
        -0.04,
        [0.0, 5.0, 10.0],
    ));
    let sdc = HEAD;
    let (mut t, _) = timer_with(&snap, sdc, &knobs()).unwrap();
    let notes = t.notes().unwrap().to_vec();
    let bad: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "TIM0441")
        .collect();
    assert_eq!(bad.len(), 1, "{notes:?}");
    assert!(
        bad[0].message.starts_with(
            "2 nets have a driver waveform whose continuation beyond the input slew points"
        ),
        "{notes:?}"
    );
}

/// The source notes of the arcs with no CCS waveform are given by the build when the waveform
/// model is selected, and by no other model.
#[test]
fn the_build_gives_the_source_notes_in_the_waveform_model_only() {
    let libs = libs_edit(|l| {
        let inv = l.masters.iter_mut().find(|m| m.name == "INV").unwrap();
        for a in &mut inv.arcs {
            let t = std::sync::Arc::make_mut(&mut a.tables);
            t.rise_wave_why = Some(sc_db::library::WaveAbsent::NoCcs);
            t.fall_wave_why = Some(sc_db::library::WaveAbsent::NoCcs);
        }
    });
    let snap = design_db_in(
        libs,
        &[
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            ("u_inv2", "INV", &[("A", "n_c"), ("Y", "n_d")]),
        ],
        &[("clk", PortDir::Input, "n_a")],
    )
    .snapshot();
    let (_, diags) = timer_with(&snap, HEAD, &knobs()).unwrap();
    let n: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "TIM0425")
        .collect();
    assert_eq!(n.len(), 1, "{diags:?}");
    assert!(
        n[0].message.starts_with(
            "2 arcs and output edges have no CCS current waveform in the library, so a fitted driver is used where the tables allow one (first: INV: A -> Y"
        ),
        "{}",
        n[0].message
    );
}

/// With estimate mode the fitted planes carry no waveform data: the timer gives no note of the
/// waves of the arcs.
#[test]
fn estimate_mode_reads_no_waveform_and_says_nothing() {
    let snap = wave_loop(1.0);
    let k = TimingKnobs {
        delay_calc: "estimate".to_owned(),
        ..knobs()
    };
    let (_, diags) = timer_with(&snap, HEAD, &k).unwrap();
    assert!(
        diags.iter().all(|d| d.code().as_str() != "TIM0425"),
        "{diags:?}"
    );
}

/// A stage calculation in correlate mode gives the sinks of a stage what the
/// timer gives them: the driving-point waveform of the driver arc through the pole of the sink,
/// not the ramp behind the driver resistance.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    reason = "a distance of a few hundred microns in database units; one case per edge"
)]
fn a_stage_calc_in_the_waveform_model_reads_the_shape_at_the_sinks() {
    use crate::delay::DelayMode;
    use crate::stage::{StageSink, StageWire};
    use crate::types::Rf;
    use crate::wire::ceff::arc_resistance;
    use crate::wire::shape_cache::arc_shape;
    use crate::wire::sink::{Drive, sink_ceff};
    use sc_core::geom::Point;

    let snap = wave_loop(1.0);
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let (t, _) = timer_with(&snap, HEAD, &k).unwrap();
    let libs = wave_libs(1.0);
    let (lib, _) = crate::delay::PackedLib::build(&libs).unwrap();
    let calc = crate::stage::StageCalc::new(
        &lib,
        t.wire_ctx.as_ref(),
        StageWire::Signal,
        DelayMode::Correlate,
    )
    .unwrap()
    .with_timer_rules(true, 8);
    let id = libs.cell("INV").unwrap();
    let out_pin =
        u16::try_from(lib.pins_of(id).iter().position(|p| p.name == "Y").unwrap()).unwrap();
    let dbu = t.wire_ctx.as_ref().unwrap().dbu_per_um;
    let sinks = [StageSink {
        at: Point {
            x: (300.0 * dbu) as i32,
            y: 0,
        },
        cap_ff: 1.5,
        pin: None,
    }];
    let at = Point { x: 0, y: 0 };
    let thr = lib.pins_of(id)[usize::from(out_pin)].thresholds;
    let rec = lib
        .arcs_of(id)
        .iter()
        .find(|a| a.to_pin == out_pin)
        .unwrap();
    // The input slews of the arc, by input edge: the shape of the sinks is the solve at the input
    // slew of the edge that gives the output edge, not at the slew of the output.
    let ins = [41.0, 29.0];
    let d = calc
        .driver_arc_detail(
            id,
            out_pin,
            sc_buffer::NO_DRIVER,
            at,
            &sinks,
            rec.from_pin,
            ins,
        )
        .unwrap();
    let tree = calc.stage_tree(at, &sinks).unwrap();
    let nw = tree.wire().unwrap();
    for rf in Rf::ALL {
        let i = rf.idx();
        let (pi, el) = (nw.pi[i], nw.elmore(rf)[0]);
        let slew = d.out_slew_ps[i];
        let in_rf = Rf::ALL
            .into_iter()
            .find(|e| crate::delay::out_edges(rec.sense, *e).contains(&rf))
            .unwrap();
        let (_, shape) = arc_shape(&lib, rec, &thr, rf, ins[in_rf.idx()], pi).unwrap();
        let (_, at_out) = arc_shape(&lib, rec, &thr, rf, slew, pi).unwrap();
        assert_ne!(shape, at_out, "{rf:?}: the two input slews give one shape");
        let want = sink_ceff(
            el,
            slew,
            || {
                Ok(Drive {
                    rd: 0.0,
                    pi,
                    shape: Some(shape),
                })
            },
            &thr,
            &thr,
            rf,
        );
        let rd = arc_resistance(
            &lib,
            rec,
            &thr,
            rf,
            slew,
            pi.total(),
            crate::delay::calc(DelayMode::Correlate),
        )
        .unwrap();
        let old = sink_ceff(
            el,
            slew,
            || {
                Ok(Drive {
                    rd,
                    pi,
                    shape: None,
                })
            },
            &thr,
            &thr,
            rf,
        );
        let got = d.sink[i][0];
        assert_eq!(got.delay_ps.to_bits(), want.delay.to_bits(), "{rf:?}");
        assert_eq!(got.slew_ps.to_bits(), want.slew.to_bits(), "{rf:?}");
        // The two rules differ here, so the test tells them apart.
        assert!(
            (old.delay - want.delay).abs() > 0.05,
            "{rf:?} {old:?} {want:?}"
        );
    }
}

/// With the waveform model and Steiner wires the sinks of a driver read the shape at the input
/// slews of its arcs. A move of the inverter in front of another changes the wire into it, and
/// `timing.check_full` agrees with a fresh timer after the sync.
#[test]
fn a_move_with_the_waveform_model_equals_a_fresh_timer() {
    use crate::timer::tests::{SC, at};
    use sc_core::geom::{Orient, Point};
    let mut db = design_db_in(
        wave_libs(1.0),
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_b"), ("Q", "n_a")],
            ),
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            ("u_inv3", "INV", &[("A", "n_c"), ("Y", "n_e")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_e"), ("Q", "n_d")],
            ),
            ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    );
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        check_full: true,
        ..knobs()
    };
    let mut cons = db.begin();
    cons.add_constraints("t.sdc", "default", crate::timer::tests::parse(HEAD).cmds)
        .unwrap();
    let _ = cons.commit("sdc");
    let job = sc_kernel::Job::new(None);
    let wk = crate::knobs::WireKnobs::default();
    let (mut t, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    t.update(&job).unwrap();
    let v = at(&mut t, "u_ff2/D");
    let before = t.slack(v, SC, El::Late).unwrap();
    let inv1 = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .map(sc_core::id::InstId::new)
            .find(|&i| db.name(*d.insts.name.get(i.raw())) == "u_inv1")
            .unwrap()
    };
    let mut x = db.begin();
    x.place(
        inv1,
        Point { x: 150_000, y: 0 },
        Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
    t.sync_db(&db, &job).unwrap();
    t.update(&job).unwrap();
    let v = at(&mut t, "u_ff2/D");
    let after = t.slack(v, SC, El::Late).unwrap();
    assert_ne!(before, after);
    let (mut f, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    let fv = at(&mut f, "u_ff2/D");
    assert_eq!(after, f.slack(fv, SC, El::Late).unwrap());
}

/// The sinks of a driver read the shape of its arc at the slew of the input pin of that arc (and the
/// edge that gives the output edge), not at the merged slew of the driver pin.
#[test]
fn the_timer_reads_the_shape_at_the_input_slew_of_the_arc() {
    use crate::graph::ArcKind;
    use crate::prop::fwd::drive_shape;
    use crate::types::Rf;
    use crate::wire::pi::Pi;
    use crate::wire::shape_cache::arc_shape;
    let snap = wave_loop(1.0);
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let (mut t, _) = timer_with(&snap, HEAD, &k).unwrap();
    let u = at(&mut t, "u_inv1/Y").0 as usize;
    let env = t.env();
    let g = env.graph;
    let a = g
        .fanin
        .row(u)
        .iter()
        .map(|a| a.0 as usize)
        .find(|&a| matches!(g.arcs.kind[a], ArcKind::Cell(_)))
        .unwrap();
    let ArcKind::Cell(m) = g.arcs.kind[a] else {
        unreachable!()
    };
    let rec = env.rec(m).unwrap();
    let thr = env.thresholds(u).unwrap();
    let w = g.arcs.from[a] as usize;
    let pi = Pi {
        c1: 3.0,
        r: 0.5,
        c2: 4.0,
    };
    // The inverter is negative unate: the output edge rise comes from the input edge fall.
    let ins = |_, _: usize, _: El, rf: Rf| if rf == Rf::Fall { 37.0 } else { 120.0 };
    let got = drive_shape(&env, u, El::Late, Rf::Rise, pi, &ins).unwrap();
    let at_input = arc_shape(env.lib, rec, thr, Rf::Rise, 37.0, pi).unwrap().1;
    assert_eq!(got, at_input);
    // Another input slew is another shape, and an input without a slew gives no shape.
    let other = drive_shape(&env, u, El::Late, Rf::Rise, pi, &|_, _, _, _| 90.0).unwrap();
    assert_ne!(other, got);
    let none = drive_shape(&env, u, El::Late, Rf::Rise, pi, &|_, x, _, _| {
        assert_eq!(x, w);
        f64::NAN
    });
    assert_eq!(none, Err(crate::wire::Fallback::WaveShape));
}

/// Moves the instance `name` to `x` database units on the row.
fn place_inst(db: &mut sc_db::Db, name: &str, x: i32) {
    let inst = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .map(sc_core::id::InstId::new)
            .find(|&i| db.name(*d.insts.name.get(i.raw())) == name)
            .unwrap()
    };
    let mut t = db.begin();
    t.place(
        inst,
        sc_core::geom::Point { x, y: 0 },
        sc_core::geom::Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = t.commit("place");
}

/// Gives the top port `name` an I/O pin at the left edge.
fn place_pin(db: &mut sc_db::Db, name: &str) {
    use sc_core::geom::{Orient, Point, Rect};
    let port = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.ports.len())
            .map(sc_core::id::PortId::new)
            .find(|&p| db.name(*d.ports.name.get(p.raw())) == name)
            .unwrap()
    };
    let mut x = db.begin();
    let pin = x.add_io_pin(port).unwrap();
    x.set_io_pin_shape(
        pin,
        None,
        Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
    )
    .unwrap();
    x.place_io_pin(
        pin,
        Point { x: 0, y: 1_000 },
        Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("pin");
}

/// A gate with a waveform on one of its two arcs, the other arc timed with the tables and set by
/// an input with the largest late and the smallest early slew: the arc with no waveform sets the
/// slew of the output pin on both sides, so a change of the slew at the input of the arc with the
/// waveform changes the shape of the sinks (the waveform is curved by a slew-dependent term) and
/// leaves the slew of the driver as it is. The sync moves the inverter in front of the gate. The
/// sinks of the gate are marked with its input: without that mark the wire delay behind the gate
/// is stale and the slack differs from a fresh timer.
#[test]
fn an_input_slew_that_leaves_the_merged_slew_still_moves_the_shape() {
    use crate::timer::tests::{SC, at};
    let mut db = design_db_in(
        wave_libs_on(1.0, &[("AND2", 1)], 0.004),
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q")],
            ),
            ("u_inv1", "INV", &[("A", "n_q"), ("Y", "n_ia")]),
            (
                "u_and",
                "AND2",
                &[("A", "n_ia"), ("B", "n_ib"), ("Y", "n_y")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_d")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("pb", PortDir::Input, "n_ib"),
        ],
    );
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        check_full: true,
        ..knobs()
    };
    // The second input has the largest late slew and the smallest early slew of the three
    // sources: the arc with no waveform sets the slew of the output on both sides.
    let sdc = format!(
        "{HEAD}set_input_delay 0 -clock clk [get_ports pb]\n\
         set_input_transition -max 190 [get_ports pb]\n\
         set_input_transition -min 3 [get_ports pb]\n"
    );
    let mut cons = db.begin();
    cons.add_constraints("t.sdc", "default", crate::timer::tests::parse(&sdc).cmds)
        .unwrap();
    let _ = cons.commit("sdc");
    place_pin(&mut db, "pb");
    let job = sc_kernel::Job::new(None);
    let wk = crate::knobs::WireKnobs::default();
    // The sink of the gate is far away, so that its wire is no bypass.
    place_inst(&mut db, "u_ff2", 150_000);
    let (mut t, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    t.update(&job).unwrap();
    let slews = |t: &mut crate::Timer| {
        let y = at(t, "u_and/Y");
        let a = at(t, "u_and/A");
        let d = at(t, "u_ff2/D");
        (
            t.slew(y, SC).unwrap(),
            t.slew(a, SC).unwrap(),
            t.slew(d, SC).unwrap(),
        )
    };
    let (y0, a0, _) = slews(&mut t);
    place_inst(&mut db, "u_inv1", 100_000);
    t.sync_db(&db, &job).unwrap();
    t.update(&job).unwrap();
    let (y1, a1, d1) = slews(&mut t);
    // The input slew of the arc with the waveform moved, the slew of the driver did not.
    assert_ne!(a0, a1);
    assert_eq!(
        y0.map(|r| r.map(f64::to_bits)),
        y1.map(|r| r.map(f64::to_bits))
    );
    let (mut f, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    f.update(&job).unwrap();
    assert_eq!(slews(&mut f), (y1, a1, d1));
    let (v, fv) = (at(&mut t, "u_ff2/D"), at(&mut f, "u_ff2/D"));
    for el in El::ALL {
        assert_eq!(
            t.slack(v, SC, el).unwrap(),
            f.slack(fv, SC, el).unwrap(),
            "{el:?}"
        );
    }
}

/// The hand library with a second inverter `INVB` whose delay and slew tables are three times
/// those of `INV`, and the gate `AND2` with the waveform on its first arc (`A`), curved by the
/// input slew (bend 0.004: with no bend the shape does not depend on the input slew at all).
fn libs_with_invb() -> LibSet {
    let mut s = wave_libs_on(1.0, &[("AND2", 1)], 0.004);
    let l = std::sync::Arc::make_mut(&mut s.libs[0].library);
    let mut m = l.masters.iter().find(|m| m.name == "INV").unwrap().clone();
    "INVB".clone_into(&mut m.name);
    for a in &mut m.arcs {
        let t = std::sync::Arc::make_mut(&mut a.tables);
        for tab in [
            &mut t.cell_rise,
            &mut t.cell_fall,
            &mut t.rise_transition,
            &mut t.fall_transition,
        ]
        .into_iter()
        .flatten()
        {
            tab.values.iter_mut().for_each(|v| *v *= 3.0);
        }
    }
    l.masters.push(m);
    l.masters.sort_by(|a, b| a.name.cmp(&b.name));
    s
}

/// The wire of the layout of the marking tests: a sink 150 um away, steiner wires.
fn marking_knobs() -> (TimingKnobs, crate::knobs::WireKnobs) {
    (
        TimingKnobs {
            wire: "steiner".to_owned(),
            check_full: false,
            ..knobs()
        },
        crate::knobs::WireKnobs {
            signal_r_kohm_per_um: 0.005,
            signal_c_ff_per_um: 0.2,
            ..crate::knobs::WireKnobs::default()
        },
    )
}

/// The cone of a resize marks the sinks of a gate behind a cell arc whose input slew moved
/// (`Timer::push_targets`): `u_inv1` takes `INVB`, the slew at the input `A` of the gate changes,
/// the input `B` (190 ps late, 3 ps early) holds the merged slew of the output of the gate, and the
/// shape its sink reads is that of the arc of `A`, which depends on the slew at `A`. The change
/// of the slack at the sink `D` is that of the commit, bit for bit. Without the marking the sink
/// takes the stored shape and the change differs (by 0.07 ps). Mutation: drop the
/// marking of the sinks in `push_targets`.
#[test]
fn the_cone_moves_the_sinks_behind_a_gate_whose_input_slew_moved_alone() {
    use crate::Move;
    use crate::para::Estimator;
    use crate::timer::tests::{SC, at};
    use sc_db::DesignPlacement;
    let mut db = design_db_in(
        libs_with_invb(),
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q")],
            ),
            ("u_driver", "INV", &[("A", "n_q"), ("Y", "n_ia")]),
            (
                "u_and",
                "AND2",
                &[("A", "n_ia"), ("B", "n_ib"), ("Y", "n_y")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_d")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("pb", PortDir::Input, "n_ib"),
        ],
    );
    let (k, wk) = marking_knobs();
    let sdc = format!(
        "{HEAD}set_input_delay 0 -clock clk [get_ports pb]\n\
         set_input_transition -max 190 [get_ports pb]\n\
         set_input_transition -min 3 [get_ports pb]\n"
    );
    let mut cons = db.begin();
    cons.add_constraints("t.sdc", "default", crate::timer::tests::parse(&sdc).cmds)
        .unwrap();
    let _ = cons.commit("sdc");
    place_pin(&mut db, "pb");
    place_inst(&mut db, "u_ff2", 150_000);
    let job = sc_kernel::Job::new(None);
    let snap = db.snapshot();
    let mut para = Estimator::new();
    let (mut t, _) = crate::Timer::from_db(
        &db,
        &DesignPlacement::of(db.id(), &snap),
        &mut para,
        &k,
        &wk,
        &job,
    )
    .unwrap();
    t.update(&job).unwrap();
    let d = at(&mut t, "u_ff2/D");
    let before = t.slack(d, SC, El::Late).unwrap().unwrap();
    let big_inv = snap.design.libs.as_ref().unwrap().cell("INVB").unwrap();
    let driver = (0..snap.design.insts.len())
        .map(sc_core::id::InstId::new)
        .find(|&i| db.name(*snap.design.insts.name.get(i.raw())) == "u_driver")
        .unwrap();
    let delta = t
        .evaluate(
            &Move::Resize {
                inst: driver,
                to: big_inv,
            },
            SC,
            u32::MAX,
            &DesignPlacement::of(db.id(), &snap),
            &mut para,
            &job,
        )
        .unwrap();
    let change = delta
        .endpoints
        .iter()
        .find(|(v, _)| *v == d)
        .expect("the cone reached the sink")
        .1;
    let mut x = db.begin();
    x.set_master(driver, sc_db::MasterRef::LibCell(big_inv))
        .unwrap();
    let _ = x.commit("resize");
    let snap = db.snapshot();
    t.sync(&db, &DesignPlacement::of(db.id(), &snap), &mut para, &job)
        .unwrap();
    t.update(&job).unwrap();
    let d = at(&mut t, "u_ff2/D");
    let after = t.slack(d, SC, El::Late).unwrap().unwrap();
    let committed = [after[0] - before[0], after[1] - before[1]];
    assert_ne!(committed, [0.0, 0.0]);
    assert_eq!(
        change.map(f64::to_bits),
        committed.map(f64::to_bits),
        "{change:?} against {committed:?}"
    );
}

/// The sweep of the untimed slews computes the sinks behind a gate whose untimed input got its
/// slew (`leads_of`): the input `A` of the gate has an input transition and no launch, the input
/// `B` is timed and holds the slew of the output, so the output of the gate keeps its slew and
/// only the marking leads on to its sink `D`, which reads the shape of the arc of `A`. The sweep
/// computes five pins, among them the sink. Mutation: mark the driver pin again in place of the
/// sinks in `leads_of`: the sink is not computed.
#[test]
fn the_untimed_sweep_computes_the_sinks_behind_a_gate_whose_input_slew_was_found() {
    use crate::timer::tests::at;
    let mut db = design_db_in(
        libs_with_invb(),
        &[
            (
                "u_and",
                "AND2",
                &[("A", "n_ia"), ("B", "n_ib"), ("Y", "n_y")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_y"), ("Q", "n_q")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("pa", PortDir::Input, "n_ia"),
            ("pb", PortDir::Input, "n_ib"),
        ],
    );
    let (k, wk) = marking_knobs();
    let sdc = format!(
        "{HEAD}set_input_delay 0 -clock clk [get_ports pb]\n\
         set_input_transition -max 190 [get_ports pb]\n\
         set_input_transition -min 3 [get_ports pb]\n\
         set_input_transition 20 [get_ports pa]\n"
    );
    let mut cons = db.begin();
    cons.add_constraints("t.sdc", "default", crate::timer::tests::parse(&sdc).cmds)
        .unwrap();
    let _ = cons.commit("sdc");
    place_pin(&mut db, "pa");
    place_pin(&mut db, "pb");
    place_inst(&mut db, "u_ff2", 150_000);
    let job = sc_kernel::Job::new(None);
    let (mut t, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    t.forward_ready(&job).unwrap();
    let (a, y, d) = (
        at(&mut t, "u_and/A").0 as usize,
        at(&mut t, "u_and/Y").0 as usize,
        at(&mut t, "u_ff2/D").0 as usize,
    );
    let vals = &t.sv[0].vals;
    let timed = |v: usize| {
        crate::types::Rf::ALL.map(|rf| vals.slew[crate::graph::Values::slew_ix(v, El::Late, rf)])
    };
    // The set-up: A has no timed slew, the output of the gate and the sink have.
    assert!(timed(a).iter().all(|x| x.is_nan()));
    assert!(timed(y).iter().all(|x| x.is_finite()));
    assert!(timed(d).iter().all(|x| x.is_finite()));
    let u = crate::prop::untimed::untimed_slews(&t.env(), vals, 1);
    assert!(u.slew[a].iter().all(|x| x.is_finite()));
    // The output keeps the slew of the timer: the arc of B holds it.
    assert_eq!(u.slew[y].map(f64::to_bits), timed(y).map(f64::to_bits));
    // Computed: two pins before A, A itself, the output (a lead of A) and the sink (the lead
    // behind the cell arc). The sink is named: without the marking of the sinks it is not computed.
    assert_eq!(u.computed.len(), 5, "{:?}", u.computed);
    let count = |v: usize| u.computed.iter().filter(|&&c| c as usize == v).count();
    assert_eq!(count(a), 1, "{:?}", u.computed);
    assert_eq!(count(y), 1, "the output is a lead of A: {:?}", u.computed);
    assert_eq!(
        count(d),
        1,
        "the sink behind the gate is a lead: {:?}",
        u.computed
    );
}

/// A flop whose clock is propagated through two inverters (the clock pin is deeper than the sinks
/// of the output) and whose output drives an inverter over a Steiner wire, with the waveform on
/// the inverters and the flops.
fn propagated_flop_db() -> sc_db::Db {
    design_db_in(
        wave_libs_on(1.0, &[("INV", usize::MAX), ("DFF", usize::MAX)], 0.0),
        &[
            ("u_ci1", "INV", &[("A", "n_clk"), ("Y", "n_k1")]),
            ("u_ci2", "INV", &[("A", "n_k1"), ("Y", "n_ck")]),
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_ck"), ("D", "n_b"), ("Q", "n_a")],
            ),
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_ck"), ("D", "n_c"), ("Q", "n_d")],
            ),
            ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    )
}

const PROPAGATED: &str = "set_propagated_clock [get_clocks clk]\n";

/// The sinks of a flop output read the shape of its clock-to-output arc at the slew the clock
/// pre-pass gives the clock pin, which is what the delay of the arc reads, not the stored slew of
/// the clock pin (the pin is above its sinks in the levels, a cut arc is no edge of the levels).
/// Moving the inverter behind the flop makes the incremental update read the pin where a full
/// update has not computed it yet.
#[test]
fn the_shape_behind_a_flop_reads_the_slew_of_the_propagated_clock() {
    use crate::timer::tests::{SC, at};
    use sc_core::geom::{Orient, Point};
    let mut db = propagated_flop_db();
    place_pin(&mut db, "clk");
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        check_full: true,
        ..knobs()
    };
    let mut cons = db.begin();
    cons.add_constraints(
        "t.sdc",
        "default",
        crate::timer::tests::parse(&format!("{HEAD}{PROPAGATED}")).cmds,
    )
    .unwrap();
    let _ = cons.commit("sdc");
    let job = sc_kernel::Job::new(None);
    let wk = crate::knobs::WireKnobs::default();
    let (mut t, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    t.update(&job).unwrap();
    let inv1 = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .map(sc_core::id::InstId::new)
            .find(|&i| db.name(*d.insts.name.get(i.raw())) == "u_inv1")
            .unwrap()
    };
    let v = at(&mut t, "u_ff2/D");
    let before = t.slack(v, SC, El::Late).unwrap();
    let mut x = db.begin();
    x.place(
        inv1,
        Point { x: 150_000, y: 0 },
        Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
    t.sync_db(&db, &job).unwrap();
    t.update(&job).unwrap();
    let v = at(&mut t, "u_ff2/D");
    let after = t.slack(v, SC, El::Late).unwrap();
    assert_ne!(before, after);
    let (mut f, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    let fv = at(&mut f, "u_ff2/D");
    assert_eq!(after, f.slack(fv, SC, El::Late).unwrap());
}

/// A latch behind two inverters (its data pin is above the sinks of its output in the levels) whose
/// output drives an inverter over a Steiner wire, with the waveform on the inverters and the latch.
/// `data` gives `din` an input delay on the latch clock, so that the latch has a seed; with none the
/// data pin has a slew and no arrival.
fn latch_shape_check(data: bool) {
    use crate::timer::tests::{SC, at};
    use sc_core::geom::{Orient, Point};
    let mut db = design_db_in(
        wave_libs_on(1.0, &[("INV", usize::MAX), ("LAT", usize::MAX)], 0.0),
        &[
            ("u_a", "INV", &[("A", "n_in"), ("Y", "n_1")]),
            ("u_b", "INV", &[("A", "n_1"), ("Y", "n_2")]),
            ("u_l", "LAT", &[("D", "n_2"), ("G", "n_clk"), ("Q", "n_q")]),
            ("u_s", "INV", &[("A", "n_q"), ("Y", "n_o")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_in"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    for p in ["clk", "din", "dout"] {
        place_pin(&mut db, p);
    }
    let delay = if data {
        "set_input_delay 400 -clock clk [get_ports din]\n"
    } else {
        ""
    };
    let sdc = format!(
        "{HEAD}{delay}set_input_transition 20 [get_ports din]\n\
         set_output_delay 100 -clock clk [get_ports dout]\n\
         set_load 4 [get_ports dout]\n"
    );
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        check_full: true,
        ..knobs()
    };
    let mut cons = db.begin();
    cons.add_constraints("t.sdc", "default", crate::timer::tests::parse(&sdc).cmds)
        .unwrap();
    let _ = cons.commit("sdc");
    let job = sc_kernel::Job::new(None);
    let wk = crate::knobs::WireKnobs::default();
    let (mut t, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    t.update(&job).unwrap();
    // The data pin is above the sinks of the output, and the latch has a seed or has none.
    let d = at(&mut t, "u_l/D");
    let s = at(&mut t, "u_s/A");
    assert!(t.graph().vlevel[d.0 as usize] > t.graph().vlevel[s.0 as usize]);
    assert_eq!(t.sv[0].seeds.contains_key(&d.0), data);
    let inv = {
        let snap = db.snapshot();
        let dd = &snap.design;
        (0..dd.insts.len())
            .map(sc_core::id::InstId::new)
            .find(|&i| db.name(*dd.insts.name.get(i.raw())) == "u_s")
            .unwrap()
    };
    let mut x = db.begin();
    x.place(
        inv,
        Point { x: 150_000, y: 0 },
        Orient::N,
        sc_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("move");
    // `check_full` compares the values with a fresh timer at the sync.
    t.sync_db(&db, &job).unwrap();
    t.update(&job).unwrap();
    let (mut f, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    let (v, fv) = (at(&mut t, "dout"), at(&mut f, "dout"));
    assert_eq!(
        t.slack(v, SC, El::Late).unwrap(),
        f.slack(fv, SC, El::Late).unwrap()
    );
}

/// The sinks of a latch output read the shape of its data-to-output arc at the slew held for the
/// round (the seed `borrow` reads), not at the stored slew of the data pin, which a full update
/// has not computed when it reaches the sinks.
#[test]
fn the_shape_behind_a_latch_reads_the_held_data_slew() {
    latch_shape_check(true);
}

/// A latch with no departure at its data pin has no seed and no data-to-output arc for the shape,
/// whatever slew its data pin has.
#[test]
fn the_shape_behind_a_latch_without_a_seed_reads_no_data_slew() {
    latch_shape_check(false);
}

/// The forward pass gives the same bits whatever the number of vertices of a level it computes at
/// once, with the waveform model and a propagated clock: the clock pin of a flop is in the level of
/// the sinks of its output, and the shape of those sinks reads the clock slew of the pre-pass, not
/// a slew of the level that is computed in the same piece or in another one.
#[test]
fn the_shape_behind_a_flop_does_not_depend_on_the_piece_size() {
    let mut db = design_db_in(
        wave_libs_on(1.0, &[("INV", usize::MAX), ("DFF", usize::MAX)], 0.0),
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_b"), ("Q", "n_a")],
            ),
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_c"), ("Q", "n_d")],
            ),
            ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    );
    place_pin(&mut db, "clk");
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let mut cons = db.begin();
    cons.add_constraints(
        "t.sdc",
        "default",
        crate::timer::tests::parse(&format!("{HEAD}{PROPAGATED}")).cmds,
    )
    .unwrap();
    let _ = cons.commit("sdc");
    let job = sc_kernel::Job::new(None);
    let wk = crate::knobs::WireKnobs::default();
    let (mut t, _) = crate::Timer::from_db_committed(&db, &k, &wk, &job).unwrap();
    t.update(&job).unwrap();
    let run = |piece: usize| {
        let mut vals = t.sv[0].vals.clone();
        let mut tags = crate::prop::tags::TagTable::new();
        let out = crate::prop::fwd::forward_in_pieces(
            &t.env(),
            &mut vals,
            &mut tags,
            t.grain,
            piece,
            &job,
        )
        .unwrap();
        let bits = |x: &[f64]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let delays: Vec<u64> = out
            .arc_delay
            .iter()
            .flat_map(|d| d.into_iter().flatten().flatten().map(f64::to_bits))
            .collect();
        (bits(&vals.slew), bits(&vals.arrival), delays)
    };
    let whole = run(usize::MAX);
    assert_eq!(run(1), whole);
    assert_eq!(run(2), whole);
}

/// A stage calculation reads the waveforms only in correlate mode, whatever the mode of the
/// timer it comes from: `cts.build` makes its timer in correlate mode and takes the stage
/// calculation of the delay mode of the flow, so a flow in estimate mode must get the rule of
/// an estimate-mode timer.
#[test]
fn a_stage_calculation_reads_the_waveform_only_in_correlate_mode() {
    let snap = wave_loop(1.0);
    let libs = snap.design.libs.as_deref().unwrap();
    let built_in = |mode: &str| {
        let k = TimingKnobs {
            delay_calc: mode.to_owned(),
            ..knobs()
        };
        let (t, _) = timer_with(&snap, HEAD, &k).unwrap();
        (t, k)
    };
    let (correlate, ck) = built_in("correlate");
    let (estimate, ek) = built_in("estimate");
    let wk = crate::knobs::WireKnobs::default();
    let cctx = crate::para::wire_ctx(libs, &ck, &wk).unwrap();
    let ectx = crate::para::wire_ctx(libs, &ek, &wk).unwrap();
    let wire = crate::stage::StageWire::Lumped;
    let reads = |t: &crate::timer::Timer, ctx, mode| {
        t.stage_calc_on(SC, wire, ctx, mode)
            .unwrap()
            .reads_waveform()
    };
    assert!(reads(&correlate, &cctx, Correlate));
    // The timer of the check, the mode of the flow.
    assert!(!reads(&correlate, &ectx, Estimate));
    assert!(!reads(&estimate, &ectx, Estimate));
    // And a timer of the flow's mode asked for correlate stages.
    assert!(reads(&estimate, &cctx, Correlate));
}

/// The rule of the drivers follows the delay mode and no knob: correlate reads the waveforms,
/// estimate reads the effective capacitance of the pi.
#[test]
fn the_delay_mode_alone_selects_the_waveform() {
    let snap = wave_loop(1.0);
    for (mode, wave) in [("correlate", true), ("estimate", false)] {
        let k = TimingKnobs {
            delay_calc: mode.to_owned(),
            wire: "steiner".to_owned(),
            ..knobs()
        };
        let (t, _) = timer_with(&snap, HEAD, &k).unwrap();
        assert_eq!(t.wave, wave, "{mode}");
        assert_eq!(t.env().rules().wave, wave, "{mode}");
        assert!(t.env().rules().ceff, "{mode}");
    }
}
