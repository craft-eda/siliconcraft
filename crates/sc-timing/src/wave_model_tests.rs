//! Tests of `timing.net_model = waveform` through the timer, on the hand library of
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
    let slews = [0.0, 50.0, 200.0];
    let loads = [load_lo, 5.0, 50.0];
    let levels = [0.1, 0.2, 0.3, 0.5, 0.65, 0.8, 0.9];
    let mut time = Vec::new();
    let mut current = Vec::new();
    for s in slews {
        for c in loads {
            for v in levels {
                time.push(7.0 + 0.1 * s + 4.0 * c * (v + bend * s * v * v));
                current.push(1.0);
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
    design_db_in(
        wave_libs(load_lo),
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

fn model(m: &str) -> TimingKnobs {
    TimingKnobs {
        net_model: m.to_owned(),
        ..knobs()
    }
}

/// An arc with a waveform is read through it (the output slew of the inverter is the time
/// between its 20 and 80 percent points), and the arcs with none (the flops) are timed as with
/// `ceff` and counted in one note with their nets.
#[test]
fn the_waveform_model_reads_the_waveform_and_counts_the_arcs_without_one() {
    let snap = wave_loop(1.0);
    let (mut t, diags) = timer_with(&snap, HEAD, &model("waveform")).unwrap();
    // The inverter drives the 1.5 fF of a flop input.
    let v = at(&mut t, "u_inv1/Y");
    let s = t.slew(v, SC).unwrap()[El::Late.idx()];
    // A capacitor takes the slew of the tables, anchored; the delay is anchored the same way.
    let (mut c, _) = timer_with(&snap, HEAD, &model("ceff")).unwrap();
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
    // The same design with `ceff` has the table slew at the inverter and none of the notes.
    let (_, diags) = timer_with(&snap, HEAD, &model("ceff")).unwrap();
    assert!(
        c.notes()
            .unwrap()
            .iter()
            .chain(&diags)
            .all(|d| !["TIM0430", "TIM0431", "TIM0432", "TIM0433"].contains(&d.code().as_str()))
    );
}

/// A load below the first point of the load axis is read by the linear continuation of the first
/// cell and counted (`TIM0436`); the waveform of the hand library is affine in the load, so the
/// delay is the exact one, and the slew is the table's.
#[test]
fn a_load_below_the_waveform_axis_is_continued_and_counted() {
    let snap = wave_loop(2.0);
    let (mut t, _) = timer_with(&snap, HEAD, &model("waveform")).unwrap();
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
    let (mut c, _) = timer_with(&snap, HEAD, &model("ceff")).unwrap();
    let vc = at(&mut c, "u_inv1/Y");
    let table = c.slew(vc, SC).unwrap()[El::Late.idx()];
    assert_eq!(
        [s[0].to_bits(), s[1].to_bits()],
        [table[0].to_bits(), table[1].to_bits()]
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
    let (_, diags) = timer_with(&snap, HEAD, &model("waveform")).unwrap();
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
    let (_, diags) = timer_with(&snap, HEAD, &model("ceff")).unwrap();
    assert!(diags.iter().all(|d| d.code().as_str() != "TIM0425"));
}

/// The waveform model reads the tables of correlate mode; with another delay mode the drivers
/// are timed as with `ceff` and the build says so.
#[test]
fn the_waveform_model_with_estimate_mode_says_it_is_not_used() {
    let snap = wave_loop(1.0);
    let k = TimingKnobs {
        delay_calc: "estimate".to_owned(),
        ..model("waveform")
    };
    let (_, diags) = timer_with(&snap, HEAD, &k).unwrap();
    let n: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "TIM0433")
        .collect();
    assert_eq!(n.len(), 1, "{diags:?}");
    assert_eq!(
        n[0].message,
        "timing.net_model = waveform needs timing.delay_calc = correlate, not estimate: the \
         drivers are timed with the effective capacitance model"
    );
}

/// A stage calculation with `timing.net_model = waveform` gives the sinks of a stage what the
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
        ..model("waveform")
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
    .with_net_model(true, true, 8);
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
        ..model("waveform")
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
        ..model("waveform")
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
    let ins = |_: usize, _: El, rf: Rf| if rf == Rf::Fall { 37.0 } else { 120.0 };
    let got = drive_shape(&env, u, El::Late, Rf::Rise, pi, &ins).unwrap();
    let at_input = arc_shape(env.lib, rec, thr, Rf::Rise, 37.0, pi).unwrap().1;
    assert_eq!(got, at_input);
    // Another input slew is another shape, and an input without a slew gives no shape.
    let other = drive_shape(&env, u, El::Late, Rf::Rise, pi, &|_, _, _| 90.0).unwrap();
    assert_ne!(other, got);
    let none = drive_shape(&env, u, El::Late, Rf::Rise, pi, &|x, _, _| {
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
        ..model("waveform")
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
