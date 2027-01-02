//! Tests of the scenarios of one timer: one graph, a packed library per corner and the values
//! of each scenario. A scenario equals a timer of its corner alone, bit for bit; the worst
//! over a check reads the scenarios of that check only.

#![allow(
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "bits of numbers are compared, short names in tests"
)]

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_db::{Db, LibSet, PortDir, ScenarioDef};
use craft_kernel::{Job, run_at};

use crate::codes::{
    CELL_NOT_IN_CORNER, CORNER_LAYOUT, CORNER_OPTION, IMPLICIT_SCENARIO_MODE, SCENARIO_MODES,
};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::timer::Timer;
use crate::timer::tests::{HEAD, IO, at, design_db_in, knobs, libs};
use crate::types::{El, Scenario};

/// The library of the tests with every table value times `k`, as the corner `name`.
fn scaled(name: &str, k: f64) -> LibSet {
    let mut s = libs();
    s.corner = name.to_owned();
    for l in &mut s.libs {
        let lib = Arc::make_mut(&mut l.library);
        for m in &mut lib.masters {
            for a in &mut m.arcs {
                let n = Arc::make_mut(&mut a.tables);
                for t in [
                    &mut n.cell_rise,
                    &mut n.cell_fall,
                    &mut n.rise_transition,
                    &mut n.fall_transition,
                    &mut n.rise_constraint,
                    &mut n.fall_constraint,
                ]
                .into_iter()
                .flatten()
                {
                    t.values.iter_mut().for_each(|v| *v *= k);
                }
            }
        }
    }
    s
}

/// [`scaled`] with one more cell, `ZINV`, an inverter that is slower by half (the cell a
/// resize goes to; its name sorts last, so no other cell moves).
fn scaled_z(name: &str, k: f64) -> LibSet {
    let mut s = scaled(name, k);
    let lib = Arc::make_mut(&mut s.libs[0].library);
    let mut z = lib
        .masters
        .iter()
        .find(|m| m.name == "INV")
        .unwrap()
        .clone();
    z.name = "ZINV".to_owned();
    for a in &mut z.arcs {
        let n = Arc::make_mut(&mut a.tables);
        for t in [
            &mut n.cell_rise,
            &mut n.cell_fall,
            &mut n.rise_transition,
            &mut n.fall_transition,
        ]
        .into_iter()
        .flatten()
        {
            t.values.iter_mut().for_each(|v| *v *= 1.5);
        }
    }
    lib.masters.push(z);
    s
}

/// `din -> ff1 -> inv -> ff2 -> dout` with the first corner `first`.
fn design(first: LibSet) -> Db {
    design_db_in(
        first,
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_q1b"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

fn sdc() -> String {
    format!("{HEAD}{IO}")
}

fn add_sdc(db: &mut Db, mode: &str) {
    let (cmds, _) = sc_io::sdc::read(sdc().as_bytes(), "t.sdc").unwrap();
    let mut t = db.begin();
    t.add_constraints("t.sdc", mode, cmds).unwrap();
    let _ = t.commit("sdc");
}

fn add_corner(db: &mut Db, name: &str, k: f64) {
    let mut t = db.begin();
    t.add_corner(name, name, scaled(name, k)).unwrap();
    let _ = t.commit("corner");
}

fn def(name: &str, corner: &str, setup: bool, hold: bool) -> ScenarioDef {
    ScenarioDef {
        name: name.into(),
        corner: corner.into(),
        mode: "default".into(),
        setup,
        hold,
    }
}

fn declare(db: &mut Db, defs: Vec<ScenarioDef>) {
    let mut t = db.begin();
    t.set_scenarios(defs).unwrap();
    let _ = t.commit("scenarios");
}

fn new_timer(db: &Db, k: &TimingKnobs) -> Result<Timer, Diagnostic> {
    Timer::from_db_committed(db, k, &WireKnobs::default(), &Job::new(None)).map(|(t, _)| t)
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// Every value array of the scenario in place, as bits.
fn values(t: &mut Timer, sc: u16) -> Vec<Vec<u64>> {
    t.with_scenario(sc, |t| {
        t.ensure()?;
        let v = &t.sv[t.cur].vals;
        let tag_lo: Vec<u64> = v.tag_lo.iter().map(|&x| u64::from(x)).collect();
        let tag_hi: Vec<u64> = v.tag_hi.iter().map(|&x| u64::from(x)).collect();
        let slots: Vec<u64> = v.tag_slots.iter().map(|x| u64::from(x.0)).collect();
        let arcs: Vec<u64> = t.sv[t.cur]
            .arc_delay
            .iter()
            .flat_map(|a| a.into_iter().flatten().flatten())
            .map(f64::to_bits)
            .collect();
        Ok(vec![
            bits(&v.arrival),
            bits(&v.required),
            bits(&v.slew),
            tag_lo,
            tag_hi,
            slots,
            arcs,
        ])
    })
    .unwrap()
}

fn k() -> TimingKnobs {
    knobs()
}

#[test]
fn one_scenario_equals_main() {
    // Main: no scenario declared, the timer of `Timer::with_source`.
    let mut implicit = design(scaled("tt", 1.0));
    add_sdc(&mut implicit, "default");
    let mut a = new_timer(&implicit, &k()).unwrap();
    assert_eq!(a.scenarios().len(), 1);
    // The same design with its one scenario declared.
    let mut declared = design(scaled("tt", 1.0));
    add_sdc(&mut declared, "default");
    declare(&mut declared, vec![def("only", "tt", true, true)]);
    let mut b = new_timer(&declared, &k()).unwrap();
    // The timer of `Timer::with_source`, which has no scenarios of a design at all.
    let (mut c, _) = crate::timer::tests::timer(&implicit.snapshot(), &sdc());
    let (va, vb) = (values(&mut a, 0), values(&mut b, 0));
    assert_eq!(values(&mut c, 0), va);
    assert!(
        va[0].iter().any(|&x| x != f64::NAN.to_bits()),
        "values were computed"
    );
    assert_eq!(va, vb);
    // Also the slacks.
    for el in El::ALL {
        let sa = a.endpoint_slacks(Scenario(0), el).unwrap();
        let sb = b.endpoint_slacks(Scenario(0), el).unwrap();
        assert_eq!(sa.len(), 3);
        assert_eq!(
            sa.iter().map(|x| (x.0, x.1.to_bits())).collect::<Vec<_>>(),
            sb.iter().map(|x| (x.0, x.1.to_bits())).collect::<Vec<_>>()
        );
    }
}

#[test]
fn each_scenario_equals_a_one_corner_timer() {
    // Scenario 0 is in the second corner, scenario 1 in the first.
    let mut multi = design(scaled("tt", 1.0));
    add_sdc(&mut multi, "default");
    add_corner(&mut multi, "ff", 0.5);
    declare(
        &mut multi,
        vec![def("fast", "ff", true, true), def("typ", "tt", true, true)],
    );
    let mut m = new_timer(&multi, &k()).unwrap();
    assert_eq!(m.scenarios().len(), 2);
    for (i, (corner, factor)) in [("ff", 0.5), ("tt", 1.0)].into_iter().enumerate() {
        let mut alone = design(scaled(corner, factor));
        add_sdc(&mut alone, "default");
        let mut t = new_timer(&alone, &k()).unwrap();
        let (got, want) = (values(&mut m, i as u16), values(&mut t, 0));
        assert_eq!(got, want, "scenario {i} ({corner})");
        for el in El::ALL {
            let s = m.endpoint_slacks(Scenario(i as u16), el).unwrap();
            let w = t.endpoint_slacks(Scenario(0), el).unwrap();
            assert_eq!(
                s.iter().map(|x| (x.0, x.1.to_bits())).collect::<Vec<_>>(),
                w.iter().map(|x| (x.0, x.1.to_bits())).collect::<Vec<_>>()
            );
        }
    }
    // The two corners differ, so the test can fail.
    assert_ne!(values(&mut m, 0), values(&mut m, 1));
}

#[test]
fn worst_is_the_minimum_over_the_check() {
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "default");
    add_corner(&mut db, "ff", 0.5);
    add_corner(&mut db, "ss", 2.0);
    // Scenario 0 is the slowest corner but covers hold only; scenario 1 is the fastest
    // corner and covers setup only.
    declare(
        &mut db,
        vec![
            def("ss_hold", "ss", false, true),
            def("ff_setup", "ff", true, false),
            def("tt_both", "tt", true, true),
        ],
    );
    let mut t = new_timer(&db, &k()).unwrap();
    let one = |t: &mut Timer, s: u16, el| {
        t.endpoint_slacks(Scenario(s), el)
            .unwrap()
            .into_iter()
            .map(|x| x.1)
            .collect::<Vec<f64>>()
    };
    for (el, side) in [(El::Late, [1_u16, 2]), (El::Early, [0_u16, 2])] {
        let worst: Vec<u64> = t
            .endpoint_slacks(Scenario::WORST, el)
            .unwrap()
            .into_iter()
            .map(|x| x.1.to_bits())
            .collect();
        let rows: Vec<Vec<f64>> = side.iter().map(|&s| one(&mut t, s, el)).collect();
        let want: Vec<u64> = (0..rows[0].len())
            .map(|i| {
                rows.iter()
                    .map(|r| r[i])
                    .fold(f64::INFINITY, f64::min)
                    .to_bits()
            })
            .collect();
        assert_eq!(worst, want, "{el:?}");
        // A scenario outside the side would change the answer.
        let other = u16::from(el != El::Late);
        let out = one(&mut t, other, el);
        let with: Vec<u64> = (0..out.len())
            .map(|i| out[i].min(f64::from_bits(want[i])).to_bits())
            .collect();
        assert_ne!(with, want, "{el:?}: the scenario outside the side is worse");
    }
    // The figures and the pin slacks read the same scenarios.
    let (wns, _) = t.wns_tns(Scenario::WORST, El::Late).unwrap();
    let min = one(&mut t, 1, El::Late)
        .into_iter()
        .chain(one(&mut t, 2, El::Late))
        .fold(f64::INFINITY, f64::min);
    assert_eq!(wns.unwrap().to_bits(), min.to_bits());
    let v = at(&mut t, "u_ff2/D");
    let w = t.slack(v, Scenario::WORST, El::Late).unwrap().unwrap();
    let a = t.slack(v, Scenario(1), El::Late).unwrap().unwrap();
    let b = t.slack(v, Scenario(2), El::Late).unwrap().unwrap();
    for rf in 0..2 {
        assert_eq!(w[rf].to_bits(), a[rf].min(b[rf]).to_bits());
    }
    // A time has no minimum over scenarios.
    let e = t.arrival(v, Scenario::WORST).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    let e = t.arrival(v, Scenario(3)).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
}

#[test]
fn sync_updates_every_scenario() {
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "default");
    add_corner(&mut db, "ff", 0.5);
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    let mut t = new_timer(&db, &k()).unwrap();
    // Read both scenarios before the edit, so there are values to go stale.
    let before = (observe(&mut t, 0), observe(&mut t, 1));
    // The flop `u_ff2` reads the output of `u_ff1` directly: a local edit of the topology.
    let q1 = crate::incr::edit::tests::net(&db, crate::incr::edit::tests::pin(&db, "u_ff1", "Q"));
    let ff2_d = crate::incr::edit::tests::pin(&db, "u_ff2", "D");
    let mut x = db.begin();
    x.connect(ff2_d, Some(q1)).unwrap();
    let _ = x.commit("rewire");
    let rebuilds = t.incr_stats().rebuilds;
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(
        t.incr_stats().rebuilds,
        rebuilds,
        "the edit is patched, not rebuilt"
    );
    let mut fresh = new_timer(&db, &k()).unwrap();
    for s in [1, 0] {
        let got = observe(&mut t, s);
        assert_eq!(got, observe(&mut fresh, s), "scenario {s}");
        assert_ne!(
            got,
            if s == 0 {
                before.0.clone()
            } else {
                before.1.clone()
            }
        );
    }
}

/// A patched resolution marks the endpoints of every scenario: a register that joins a `-to`
/// list and one that leaves it, with no edit of their data pins, are checked again in the
/// second scenario too.
#[test]
fn a_patched_resolution_marks_every_scenario() {
    use crate::cons::fault::{Fault, set};
    let run = |fault: Option<Fault>| -> Result<u64, String> {
        let mut db = design(scaled("tt", 1.0));
        add_sdc(&mut db, "default");
        crate::incr::edit::tests::add_sdc_rows(
            &mut db,
            "set_false_path -to [get_cells -of_objects \\
             [get_nets -of_objects [get_pins u_inv/A]]]\n",
            &[],
        );
        add_corner(&mut db, "ff", 0.5);
        declare(
            &mut db,
            vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
        );
        let k = TimingKnobs {
            check_full: true,
            ..k()
        };
        let mut t = new_timer(&db, &k).unwrap();
        observe(&mut t, 0);
        observe(&mut t, 1);
        let out =
            crate::incr::edit::tests::net(&db, crate::incr::edit::tests::pin(&db, "u_ff2", "Q"));
        let inv_a = crate::incr::edit::tests::pin(&db, "u_inv", "A");
        let mut x = db.begin();
        x.connect(inv_a, Some(out)).unwrap();
        let _ = x.commit("rewire");
        let _on = fault.map(set);
        t.sync_db(&db, &Job::new(None))
            .map_err(|e| format!("{} {}", e.code().as_str(), e.message))?;
        let s = t.incr_stats();
        let mut fresh = new_timer(&db, &k).unwrap();
        for sc in [0, 1] {
            assert_eq!(
                observe(&mut t, sc),
                observe(&mut fresh, sc),
                "scenario {sc}"
            );
        }
        Ok(s.resolution_patched)
    };
    assert_eq!(run(None).unwrap(), 1);
    let e = run(Some(Fault::PatchFirstScenarioOnly)).unwrap_err();
    assert!(e.starts_with("TIM060"), "{e}");
}

/// What a reader sees of scenario `s` at some pins, as bits: the slews, the slacks and the
/// endpoint slacks. The slot layout of an incremental update differs from a fresh one, so the
/// arrays are not compared here.
fn observe(t: &mut Timer, s: u16) -> Vec<u64> {
    let mut out = Vec::new();
    for name in ["u_ff1/Q", "u_ff2/D", "u_inv/A", "u_inv/Y", "u_ff2/Q"] {
        let v = at(t, name);
        out.extend(
            t.slew(v, Scenario(s))
                .unwrap()
                .iter()
                .flatten()
                .map(|x| x.to_bits()),
        );
        for el in El::ALL {
            if let Some(sl) = t.slack(v, Scenario(s), el).unwrap() {
                out.extend(sl.iter().map(|x| x.to_bits()));
            }
        }
    }
    for el in El::ALL {
        out.extend(
            t.endpoint_slacks(Scenario(s), el)
                .unwrap()
                .iter()
                .map(|x| x.1.to_bits()),
        );
    }
    out
}

#[test]
fn identical_at_1_and_8_threads() {
    let run = |threads| {
        craft_kernel::run_at(threads, || {
            let mut db = design(scaled("tt", 1.0));
            add_sdc(&mut db, "default");
            add_corner(&mut db, "ff", 0.5);
            add_corner(&mut db, "ss", 2.0);
            declare(
                &mut db,
                vec![
                    def("a", "ss", true, false),
                    def("b", "ff", false, true),
                    def("c", "tt", true, true),
                ],
            );
            let kn = TimingKnobs { grain: 1, ..k() };
            let mut t = new_timer(&db, &kn).unwrap();
            // One fused full run of every scenario, before any reader asks for one.
            t.update(&Job::new(None)).unwrap();
            assert_eq!(
                (t.sv[0].runs, t.sv[1].runs, t.sv[2].runs, t.full_runs),
                (1, 1, 1, 1),
                "one fused run"
            );
            let mut out: Vec<Vec<Vec<u64>>> = (0..3).map(|s| values(&mut t, s)).collect();
            assert_eq!(t.full_runs, 1, "the readers ran nothing more");
            let w = t.endpoint_slacks(Scenario::WORST, El::Late).unwrap();
            out.push(vec![w.iter().map(|x| x.1.to_bits()).collect()]);
            out
        })
        .unwrap()
    };
    assert_eq!(run(1), run(8));
}

fn code(r: Result<Timer, Diagnostic>) -> (String, String) {
    let Err(e) = r else {
        panic!("the timer was built")
    };
    (e.code().as_str().to_owned(), e.message)
}

#[test]
fn a_cell_a_corner_lacks_is_an_error() {
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "default");
    let mut ff = scaled("ff", 0.5);
    Arc::make_mut(&mut ff.libs[0].library)
        .masters
        .retain(|m| m.name != "INV");
    let mut x = db.begin();
    x.add_corner("ff", "ff", ff).unwrap();
    let _ = x.commit("corner");
    declare(&mut db, vec![def("fast", "ff", true, true)]);
    let (c, m) = code(new_timer(&db, &k()));
    assert_eq!(c, CELL_NOT_IN_CORNER.as_str());
    for part in ["u_inv", "INV", "ff"] {
        assert!(m.contains(part), "{part}: {m}");
    }
    // Declared for the first corner only, the missing cell is not used.
    declare(&mut db, vec![def("typ", "tt", true, true)]);
    new_timer(&db, &k()).unwrap();
}

/// `s` with the cell `INVB`, a copy of `INV` (the same shape: a resize between them is local).
fn with_twin(mut s: LibSet) -> LibSet {
    let lib = Arc::make_mut(&mut s.libs[0].library);
    let mut twin = lib
        .masters
        .iter()
        .find(|m| m.name == "INV")
        .unwrap()
        .clone();
    twin.name = "INVB".into();
    lib.masters.push(twin);
    lib.masters.sort_by(|a, b| a.name.cmp(&b.name));
    s
}

/// A resize in a sync to a cell that a corner of a scenario lacks is refused with `TIM0801`;
/// without a scenario in that corner the resize is patched.
#[test]
fn a_sync_to_a_cell_a_corner_lacks_is_an_error() {
    let mut db = design(with_twin(scaled("tt", 1.0)));
    add_sdc(&mut db, "default");
    let mut ff = with_twin(scaled("ff", 0.5));
    Arc::make_mut(&mut ff.libs[0].library)
        .masters
        .retain(|m| m.name != "INVB");
    let mut x = db.begin();
    x.add_corner("ff", "ff", ff).unwrap();
    let _ = x.commit("corner");
    let resize = |db: &mut Db| {
        let nu = db
            .snapshot()
            .design
            .libs
            .as_ref()
            .unwrap()
            .cell("INVB")
            .unwrap();
        let inst = crate::incr::edit::tests::inst(db, "u_inv");
        let mut x = db.begin();
        x.set_master(inst, craft_db::MasterRef::LibCell(nu))
            .unwrap();
        let _ = x.commit("resize");
    };
    // Both corners: the cell is missing in `ff`.
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    let mut t = new_timer(&db, &k()).unwrap();
    let _ = observe(&mut t, 1);
    resize(&mut db);
    let e = t.sync_db(&db, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), CELL_NOT_IN_CORNER.as_str());
    for part in ["u_inv", "INVB", "ff"] {
        assert!(e.message.contains(part), "{part}: {}", e.message);
    }
    // Only the first corner: patched, no rebuild.
    declare(&mut db, vec![def("typ", "tt", true, true)]);
    let mut t = new_timer(&db, &k()).unwrap();
    let _ = observe(&mut t, 0);
    let inv = db
        .snapshot()
        .design
        .libs
        .as_ref()
        .unwrap()
        .cell("INV")
        .unwrap();
    let inst = crate::incr::edit::tests::inst(&db, "u_inv");
    let mut x = db.begin();
    x.set_master(inst, craft_db::MasterRef::LibCell(inv))
        .unwrap();
    let _ = x.commit("back");
    t.sync_db(&db, &Job::new(None)).unwrap();
    resize(&mut db);
    let rebuilds = t.incr_stats().rebuilds;
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, rebuilds);
}

/// A corner whose cell has its pins and arcs in another order is packed by name: the scenario
/// equals a timer of that corner alone.
#[test]
fn another_order_of_pins_is_packed_by_name() {
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "default");
    let mut ff = scaled("ff", 0.5);
    let lib = Arc::make_mut(&mut ff.libs[0].library);
    let inv = lib.masters.iter_mut().find(|m| m.name == "INV").unwrap();
    inv.pins.swap(0, 1);
    for a in &mut inv.arcs {
        (a.from, a.to) = (a.to, a.from);
    }
    let mut x = db.begin();
    x.add_corner("ff", "ff", ff).unwrap();
    let _ = x.commit("corner");
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    let mut t = new_timer(&db, &k()).unwrap();
    // The same corner with the order of corner 0, alone.
    let mut plain = design(scaled("tt", 0.5));
    add_sdc(&mut plain, "default");
    let mut alone = new_timer(&plain, &k()).unwrap();
    assert_eq!(observe(&mut t, 1), observe(&mut alone, 0));
}

/// The database refuses a corner with other pins (`DB0208`); the packer still checks it.
#[test]
fn other_pins_in_a_corner_are_an_error() {
    let base = scaled("tt", 1.0);
    let mut ff = scaled("ff", 0.5);
    let lib = Arc::make_mut(&mut ff.libs[0].library);
    let inv = lib.masters.iter_mut().find(|m| m.name == "INV").unwrap();
    inv.pins[0].name = "AA".into();
    let corner = craft_db::Corner {
        name: "ff".into(),
        rc: "ff".into(),
        map: (0..base.cell_count())
            .map(|i| Some(craft_core::id::LibCellId::new(i)))
            .collect(),
        libs: Arc::new(ff),
    };
    let Err(e) = crate::delay::PackedLib::build_corner(&base, &corner, &Job::new(None)) else {
        panic!("packed")
    };
    assert_eq!(e.code().as_str(), CORNER_LAYOUT.as_str());
    assert!(
        e.message.contains("INV") && e.message.contains("pins") && e.message.contains("ff"),
        "{}",
        e.message
    );
}

#[test]
fn modes_need_a_declaration_and_one_timer_has_one_mode() {
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "func");
    add_sdc(&mut db, "scan");
    // Two modes and none is `default`: the implicit scenario has no mode.
    let (c, m) = code(new_timer(&db, &k()));
    assert_eq!(c, IMPLICIT_SCENARIO_MODE.as_str());
    assert!(m.contains("func") && m.contains("scan"), "{m}");
    // Scenarios in two modes are refused.
    let mut two = def("b", "tt", true, true);
    two.mode = "scan".into();
    let mut one = def("a", "tt", true, true);
    one.mode = "func".into();
    declare(&mut db, vec![one.clone(), two]);
    let (c, m) = code(new_timer(&db, &k()));
    assert_eq!(c, SCENARIO_MODES.as_str());
    assert!(m.contains("func") && m.contains("scan"), "{m}");
    // One mode of two: only the files of that mode are read.
    declare(&mut db, vec![one]);
    let mut t = new_timer(&db, &k()).unwrap();
    assert_eq!(t.scenarios().len(), 1);
    assert_eq!(t.endpoint_slacks(Scenario(0), El::Late).unwrap().len(), 3);
}

#[test]
fn options_made_from_one_library_are_refused_with_other_corners() {
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "default");
    add_corner(&mut db, "ff", 0.5);
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    for kn in [
        TimingKnobs {
            wire: "steiner".to_owned(),
            ..k()
        },
        TimingKnobs {
            delay_calc: "gain".to_owned(),
            ..k()
        },
    ] {
        let (c, m) = code(new_timer(&db, &kn));
        assert_eq!(c, CORNER_OPTION.as_str());
        assert!(m.contains("corner"), "{m}");
    }
}

/// The timer reads the stored parasitics of the RC corner of the first scenario only, so a
/// design with stored parasitics in an RC corner a scenario times is refused with a second
/// corner, whatever `timing.wire` says; stored parasitics of an RC corner no scenario times are
/// not read.
#[test]
fn stored_parasitics_are_refused_with_other_corners() {
    use craft_db::{RcNet, RcNode};
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "default");
    add_corner(&mut db, "ff", 0.5);
    let (net, pins) = {
        let snap = db.snapshot();
        let d = &snap.design;
        let net = (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| &*d.net_name(n) == "n_q1")
            .unwrap();
        (net, d.net_pins().row(net.index()).to_vec())
    };
    let rc = RcNet {
        nodes: pins
            .iter()
            .enumerate()
            .map(|(k, &p)| RcNode {
                pin: Some(p),
                at: craft_core::geom::Point {
                    x: i32::try_from(k).unwrap(),
                    y: 0,
                },
                layer: None,
            })
            .collect(),
        res: vec![(0, 1, 1.0)],
        gnd: vec![0.0; 2],
        couple: Vec::new(),
    };
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    // Nobody times the RC corner `ff` of the second corner's parasitics but the second scenario.
    let mut t = db.begin();
    t.set_parasitics("ff", vec![(net, rc)]).unwrap();
    let _ = t.commit("extract");
    let (c, m) = code(new_timer(&db, &k()));
    assert_eq!(c, CORNER_OPTION.as_str());
    assert!(
        m.contains("stored parasitics") && m.contains("corner"),
        "{m}"
    );
}

/// A database of two scenarios in the corners `tt` and `ff`, both with the cell `ZINV`.
fn two_scenarios() -> Db {
    let mut db = design(scaled_z("tt", 1.0));
    add_sdc(&mut db, "default");
    let mut t = db.begin();
    t.add_corner("ff", "ff", scaled_z("ff", 0.5)).unwrap();
    let _ = t.commit("corner");
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    db
}

/// The arc delays of scenario `s`, as bits, and what a reader sees of it.
fn seen(t: &mut Timer, s: u16) -> (Vec<u64>, Vec<u64>) {
    let obs = observe(t, s);
    t.with_scenario(s, |t| {
        t.ensure()?;
        Ok((
            t.sv[t.cur]
                .arc_delay
                .iter()
                .flat_map(|a| a.into_iter().flatten().flatten())
                .map(f64::to_bits)
                .collect(),
            obs,
        ))
    })
    .unwrap()
}

/// Resizes the inverter `u_inv` to `ZINV`.
fn resize_inv(db: &mut Db) {
    let to = db
        .snapshot()
        .design
        .libs
        .as_ref()
        .unwrap()
        .cell("ZINV")
        .unwrap();
    let u = crate::incr::edit::tests::inst(db, "u_inv");
    let mut x = db.begin();
    x.set_master(u, craft_db::MasterRef::LibCell(to)).unwrap();
    let _ = x.commit("resize");
}

#[test]
fn a_resize_is_patched_in_every_scenario() {
    let mut db = two_scenarios();
    let mut t = new_timer(&db, &k()).unwrap();
    let before = [seen(&mut t, 0), seen(&mut t, 1)];
    resize_inv(&mut db);
    let (rebuilds, renumbers, runs) = (
        t.incr_stats().rebuilds,
        t.incr_stats().renumbers,
        [t.sv[0].runs, t.sv[1].runs],
    );
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, rebuilds, "patched, not rebuilt");
    assert_eq!(t.incr_stats().renumbers, renumbers, "no renumbering");
    // Each scenario got its own frontier: the pins of the instance.
    for s in 0..2 {
        assert!(!t.sv[s].pending.fwd.is_empty(), "scenario {s} is marked");
    }
    let mut fresh = new_timer(&db, &k()).unwrap();
    for s in [1, 0] {
        let got = seen(&mut t, s);
        assert_eq!(got, seen(&mut fresh, s), "scenario {s}");
        assert_ne!(got, before[usize::from(s)], "scenario {s} moved");
    }
    assert_eq!(
        [t.sv[0].runs, t.sv[1].runs],
        runs,
        "no full run of any scenario"
    );
}

#[test]
fn locations_changed_marks_every_scenario() {
    let db = two_scenarios();
    let mut t = new_timer(&db, &k()).unwrap();
    let before = [seen(&mut t, 0), seen(&mut t, 1)];
    for s in 0..2 {
        assert!(t.sv[s].pending.fwd.is_empty());
    }
    t.locations_changed_db(&db).unwrap();
    for s in 0..2 {
        assert!(!t.sv[s].pending.fwd.is_empty(), "scenario {s} is marked");
        assert!(t.sv[s].pending.latches && t.sv[s].notes_stale);
    }
    let mut fresh = new_timer(&db, &k()).unwrap();
    for s in [1, 0] {
        let got = seen(&mut t, s);
        assert_eq!(got, seen(&mut fresh, s), "scenario {s}");
        // Two corners allow no wire model (`TIM0805`), so the load model reads no position and the
        // values stay: the test checks the marks and that the values equal a fresh timer's, not
        // that a moved cell changes a value.
        assert_eq!(got, before[usize::from(s)], "scenario {s}");
    }
}

#[test]
fn a_renumbering_edit_equals_fresh_for_every_scenario() {
    let mut db = two_scenarios();
    let kn = TimingKnobs {
        check_full: true,
        level_spare: 0.0,
        overflow_rebuild: 0.0001,
        ..k()
    };
    let mut t = new_timer(&db, &kn).unwrap();
    let before = [seen(&mut t, 0), seen(&mut t, 1)];
    // A new inverter `u_z` in front of `u_ff2/D`: new pins, no spare slot, so the sync
    // renumbers the graph in place.
    let to = db
        .snapshot()
        .design
        .libs
        .as_ref()
        .unwrap()
        .cell("ZINV")
        .unwrap();
    let d = crate::incr::edit::tests::pin(&db, "u_ff2", "D");
    let n = crate::incr::edit::tests::net(&db, d);
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let z = x
        .add_inst(
            craft_db::ROOT_SCOPE,
            "u_z",
            top,
            craft_db::MasterRef::LibCell(to),
        )
        .unwrap();
    let out = x.add_net(craft_db::ROOT_SCOPE, "u_z_y", top).unwrap();
    let a = x.add_pin(z, "A").unwrap();
    x.connect(a, Some(n)).unwrap();
    let y = x.add_pin(z, "Y").unwrap();
    x.connect(y, Some(out)).unwrap();
    x.connect(d, Some(out)).unwrap();
    x.place(
        z,
        craft_core::geom::Point { x: 15_000, y: 0 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("buffer");
    let (rebuilds, runs) = (t.incr_stats().rebuilds, [t.sv[0].runs, t.sv[1].runs]);
    t.sync_db(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.renumbers), (rebuilds, 1), "{s:?}");
    // Each scenario is read through its own reader after the sync; `timing.check_full` made the
    // sync compare the arrays of every scenario with a fresh run already.
    let mut fresh = new_timer(&db, &k()).unwrap();
    for s in [1, 0] {
        let got = seen(&mut t, s);
        let want = seen(&mut fresh, s);
        // The slot and arc layout of an update differs from a fresh build: what a reader sees
        // is compared, and `timing.check_full` compared the arrays of every scenario.
        assert_eq!(got.1, want.1, "scenario {s}");
        assert_ne!(got.1, before[usize::from(s)].1, "scenario {s} moved");
    }
    assert_eq!(
        [t.sv[0].runs, t.sv[1].runs],
        runs,
        "no full run of any scenario"
    );
}

#[test]
fn the_notes_of_every_scenario_reach_the_timer() {
    let mut db = design(scaled("tt", 1.0));
    // No I/O delays: the output has no capture clock, a note for each scenario.
    let (cmds, _) = sc_io::sdc::read(HEAD.as_bytes(), "t.sdc").unwrap();
    let mut x = db.begin();
    x.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = x.commit("sdc");
    add_corner(&mut db, "ff", 0.5);
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    let mut t = new_timer(&db, &k()).unwrap();
    let all: Vec<(String, String)> = t
        .notes()
        .unwrap()
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect();
    assert!(!t.sv[0].notes.is_empty(), "scenario 0 has notes");
    assert!(!t.sv[1].notes.is_empty(), "scenario 1 has notes");
    let (n0, n1) = (t.sv[0].notes.len(), t.sv[1].notes.len());
    assert_eq!(all.len(), n0 + n1, "{all:?}");
    // In scenario order, each message names its scenario.
    assert!(
        all[..n0].iter().all(|n| n.1.starts_with("scenario typ: ")),
        "{all:?}"
    );
    assert!(
        all[n0..].iter().all(|n| n.1.starts_with("scenario fast: ")),
        "{all:?}"
    );
    assert_eq!(all[n0].0, t.sv[1].notes[0].code().as_str());
    assert_eq!(
        all[n0].1,
        format!("scenario fast: {}", t.sv[1].notes[0].message)
    );
}

/// A view of one scenario of a timer whose other scenarios are still behind (a debug build
/// asserted on every scenario).
#[test]
fn a_view_of_one_scenario_ignores_the_others_pending_work() {
    use crate::drc::DrcNets;
    let db = two_scenarios();
    let mut t = new_timer(&db, &k()).unwrap();
    assert!(t.sv[1].stale, "scenario 1 is behind");
    let g = t.timing_ready(Scenario(0)).unwrap();
    assert!(g.sv[1].stale, "the view brought scenario 0 only");
    let _ = g.ready().drc().unwrap().design_rules(DrcNets::All);
}

#[test]
fn a_full_run_counts_for_each_scenario_it_ran() {
    let db = two_scenarios();
    let mut t = new_timer(&db, &k()).unwrap();
    t.update(&Job::new(None)).unwrap();
    assert_eq!((t.sv[0].runs, t.sv[1].runs, t.full_runs), (1, 1, 1));
    // One scenario alone goes stale: only it runs again.
    t.sv[1].stale = true;
    t.update(&Job::new(None)).unwrap();
    assert_eq!((t.sv[0].runs, t.sv[1].runs, t.full_runs), (1, 2, 2));
}

#[test]
fn incremental_updates_are_identical_at_1_and_8_threads() {
    let run = |threads| {
        craft_kernel::run_at(threads, || {
            let mut db = two_scenarios();
            let kn = TimingKnobs { grain: 1, ..k() };
            let mut t = new_timer(&db, &kn).unwrap();
            let mut out = vec![seen(&mut t, 0), seen(&mut t, 1)];
            resize_inv(&mut db);
            t.sync_db(&db, &Job::new(None)).unwrap();
            out.push(seen(&mut t, 1));
            out.push(seen(&mut t, 0));
            t.locations_changed_db(&db).unwrap();
            out.push(seen(&mut t, 1));
            out.push(seen(&mut t, 0));
            out
        })
        .unwrap()
    };
    assert_eq!(run(1), run(8));
}

/// The SDC of `design` with a clock of `period` ps and the usual port constraints.
fn add_tight_sdc(db: &mut Db, period: u32, extra: &str) {
    let text = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period {period} -waveform {{0 {}}} [get_ports clk]\n{IO}{extra}",
        period / 2
    );
    let (cmds, _) = sc_io::sdc::read(text.as_bytes(), "t.sdc").unwrap();
    let mut t = db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
}

fn add_corner_z(db: &mut Db, name: &str, k: f64) {
    let mut t = db.begin();
    t.add_corner(name, name, scaled_z(name, k)).unwrap();
    let _ = t.commit("corner");
}

/// Three scenarios: `ss_hold` (slow, hold only), `ff_setup` (fast, setup only), `tt_both`;
/// the clock is tight, so setup violates.
fn three_scenarios(period: u32) -> Db {
    let mut db = design(scaled_z("tt", 1.0));
    add_tight_sdc(&mut db, period, "");
    add_corner_z(&mut db, "ff", 0.5);
    add_corner_z(&mut db, "ss", 2.0);
    declare(
        &mut db,
        vec![
            def("ss_hold", "ss", false, true),
            def("ff_setup", "ff", true, false),
            def("tt_both", "tt", true, true),
        ],
    );
    db
}

/// The kept figures of scenario `s` for `el`, and the full scan of the endpoints it replaces.
fn figures(t: &mut Timer, sc: Scenario, el: El) -> (Option<u64>, u64, Vec<(usize, u64)>) {
    let (w, n) = t.wns_tns(sc, el).unwrap();
    let v = t
        .violating_endpoints(sc, el)
        .unwrap()
        .into_iter()
        .map(|(e, x)| (e, x.to_bits()))
        .collect();
    (w.map(f64::to_bits), n.to_bits(), v)
}

fn full_figures(t: &mut Timer, sc: Scenario, el: El) -> (Option<u64>, u64, Vec<(usize, u64)>) {
    let (w, n) = t.wns_tns_full(sc, el).unwrap();
    let v = t
        .violating_endpoints_full(sc, el)
        .unwrap()
        .into_iter()
        .map(|(e, x)| (e, x.to_bits()))
        .collect();
    (w.map(f64::to_bits), n.to_bits(), v)
}

#[test]
fn worst_figures_are_the_minimum_of_the_kept_figures() {
    let mut db = three_scenarios(60);
    let mut t = new_timer(&db, &k()).unwrap();
    let check = |t: &mut Timer, when: &str| {
        for el in El::ALL {
            let got = figures(t, Scenario::WORST, el);
            assert_eq!(got, full_figures(t, Scenario::WORST, el), "{when} {el:?}");
            let side: &[u16] = if el == El::Late { &[1, 2] } else { &[0, 2] };
            // The worst slack is the smallest of the scenarios of the side.
            let per: Vec<_> = side.iter().map(|&s| figures(t, Scenario(s), el)).collect();
            let min = per
                .iter()
                .filter_map(|p| p.0)
                .map(f64::from_bits)
                .fold(f64::INFINITY, f64::min);
            assert_eq!(f64::from_bits(got.0.unwrap()), min, "{when} {el:?}");
            // An endpoint violates when it does in one of them.
            let mut want: Vec<usize> = per.iter().flat_map(|p| p.2.iter().map(|x| x.0)).collect();
            want.sort_unstable();
            want.dedup();
            let mut have: Vec<usize> = got.2.iter().map(|x| x.0).collect();
            have.sort_unstable();
            assert_eq!(have, want, "{when} {el:?}");
        }
    };
    check(&mut t, "built");
    let late = figures(&mut t, Scenario::WORST, El::Late);
    assert!(!late.2.is_empty(), "the clock is tight: setup violates");
    // A scenario outside the side does not count: the fast setup-only scenario has the worst
    // hold slack of the three, so counting it would change the answer.
    let hold = figures(&mut t, Scenario::WORST, El::Early);
    let outside = figures(&mut t, Scenario(1), El::Early);
    assert!(
        f64::from_bits(outside.0.unwrap()) < f64::from_bits(hold.0.unwrap()),
        "the setup-only scenario is worse for hold"
    );
    // After an incremental sync the kept figures follow it.
    resize_inv(&mut db);
    t.sync_db(&db, &Job::new(None)).unwrap();
    check(&mut t, "synced");
    let mut fresh = new_timer(&db, &k()).unwrap();
    for el in El::ALL {
        assert_eq!(
            figures(&mut t, Scenario::WORST, el),
            figures(&mut fresh, Scenario::WORST, el),
            "{el:?}"
        );
    }
    assert_ne!(
        figures(&mut t, Scenario::WORST, El::Late),
        late,
        "the resize moved the figures"
    );
}

#[test]
fn evaluate_reads_the_scenario_asked() {
    let mut db = two_scenarios();
    let to = db
        .snapshot()
        .design
        .libs
        .as_ref()
        .unwrap()
        .cell("ZINV")
        .unwrap();
    let mv = crate::incr::cone::Move::Resize {
        inst: crate::incr::edit::tests::inst(&db, "u_inv"),
        to,
    };
    let mut t = new_timer(&db, &k()).unwrap();
    let job = Job::new(None);
    let d0 = t
        .evaluate_here_in(Scenario(0), &mv, u32::MAX, &job)
        .unwrap();
    let d1 = t
        .evaluate_here_in(Scenario(1), &mv, u32::MAX, &job)
        .unwrap();
    assert_ne!(d0, d1, "the corners give other changes");
    // Each is the answer of a timer of that corner alone.
    for (s, got, corner, factor) in [(0, &d0, "tt", 1.0), (1, &d1, "ff", 0.5)] {
        let mut alone = design(scaled_z(corner, factor));
        add_sdc(&mut alone, "default");
        let mut a = new_timer(&alone, &k()).unwrap();
        let want = a
            .evaluate_here_in(Scenario(0), &mv, u32::MAX, &job)
            .unwrap();
        assert_eq!(*got, want, "scenario {s}");
    }
    for bad in [Scenario::WORST, Scenario(2)] {
        let e = t.evaluate_here_in(bad, &mv, u32::MAX, &job).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0001");
    }
    // The comparison with the commit is made once for each scenario the move was evaluated
    // in (the two above), each against its own answer.
    resize_inv(&mut db);
    t.sync_db(&db, &job).unwrap();
    t.update(&job).unwrap();
    let stats = t.cone_stats();
    assert_eq!((stats.evaluated, stats.disagreed), (2, 0), "{stats:?}");
}

#[test]
fn drc_and_slews_read_the_scenario_asked() {
    use crate::drc::DrcNets;
    let mut db = design(scaled_z("tt", 1.0));
    add_tight_sdc(&mut db, 1000, "set_max_transition 1 [current_design]\n");
    add_corner_z(&mut db, "ff", 0.5);
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    let mut t = new_timer(&db, &k()).unwrap();
    let reps: Vec<_> = (0..2)
        .map(|s| t.drc_ready(Scenario(s)).unwrap().design_rules(DrcNets::All))
        .collect();
    assert!(!reps[0].records.is_empty(), "the limit is tight");
    assert_ne!(reps[0], reps[1], "the corners have other slews");
    for (s, corner, factor) in [(0, "tt", 1.0), (1, "ff", 0.5)] {
        let mut alone = design(scaled_z(corner, factor));
        add_tight_sdc(&mut alone, 1000, "set_max_transition 1 [current_design]\n");
        let mut a = new_timer(&alone, &k()).unwrap();
        let want = a.drc_ready(Scenario(0)).unwrap().design_rules(DrcNets::All);
        assert_eq!(reps[s], want, "scenario {s}");
    }
    for bad in [Scenario::WORST, Scenario(2)] {
        let e = t.drc_ready(bad).err().unwrap();
        assert_eq!(e.code().as_str(), "TIM0001");
    }
    // The slews of the ready view are those of the scenario.
    let v = at(&mut t, "u_ff2/D");
    t.forward_ready(&Job::new(None)).unwrap();
    for s in 0..2 {
        let want = t.slew(v, Scenario(s)).unwrap();
        let got = t.slew_ready(v, Scenario(s)).unwrap();
        assert_eq!(bits(&got.concat()), bits(&want.concat()), "scenario {s}");
    }
    assert_ne!(
        bits(&t.slew_ready(v, Scenario(0)).unwrap().concat()),
        bits(&t.slew_ready(v, Scenario(1)).unwrap().concat())
    );
    let e = t.slew_ready(v, Scenario::WORST).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
}

#[test]
fn clock_and_path_readers_take_a_scenario() {
    use crate::path::PathFilter;
    let db = two_scenarios();
    let mut t = new_timer(&db, &k()).unwrap();
    let job = Job::new(None);
    let f = PathFilter {
        clock: None,
        endpoint: None,
        through: None,
        tag: None,
        el: El::Late,
    };
    // A path names its scenario, which differs between the timers; the rest is compared.
    let unnamed = |mut v: Vec<crate::path::Path>| {
        for p in &mut v {
            p.scenario = None;
        }
        v
    };
    let paths: Vec<_> = (0..2)
        .map(|s| unnamed(t.critical_paths(Scenario(s), 3, &f).unwrap()))
        .collect();
    assert_ne!(paths[0], paths[1], "the corners time the paths differently");
    let named: Vec<_> = (0..2)
        .map(|s| {
            t.critical_paths(Scenario(s), 1, &f).unwrap()[0]
                .scenario
                .clone()
                .unwrap()
        })
        .collect();
    assert_eq!(
        named,
        [t.scenarios()[0].name.clone(), t.scenarios()[1].name.clone()]
    );
    for (s, corner, factor) in [(0, "tt", 1.0), (1, "ff", 0.5)] {
        let mut alone = design(scaled_z(corner, factor));
        add_sdc(&mut alone, "default");
        let mut a = new_timer(&alone, &k()).unwrap();
        assert_eq!(
            unnamed(a.critical_paths(Scenario(0), 3, &f).unwrap()),
            paths[s],
            "scenario {s}"
        );
        let one = &a.critical_paths(Scenario(0), 1, &f).unwrap()[0];
        let text = crate::report::text::path_text(one, &crate::report::ReportOpts::default());
        assert!(text.lines().any(|l| l == "Scenario: 0"), "{text}");
    }
    // The path text names the scenario with more than one scenario; with one it is `0`.
    for s in 0..2 {
        let p = &t.critical_paths(Scenario(s), 1, &f).unwrap()[0];
        let text = crate::report::text::path_text(p, &crate::report::ReportOpts::default());
        let want = format!("Scenario: {}", t.scenarios()[usize::from(s)].name);
        assert!(text.lines().any(|l| l == want), "{text}");
    }
    let lat: Vec<_> = (0..2)
        .map(|s| t.clock_latency(Scenario(s), &job).unwrap())
        .collect();
    assert_eq!(lat[0].len(), lat[1].len());
    for bad in [Scenario::WORST, Scenario(2)] {
        assert_eq!(
            t.critical_paths(bad, 3, &f).unwrap_err().code().as_str(),
            "TIM0001"
        );
        assert_eq!(
            t.clock_latency(bad, &job).unwrap_err().code().as_str(),
            "TIM0001"
        );
        assert_eq!(
            t.clock_skew(bad, &job).unwrap_err().code().as_str(),
            "TIM0001"
        );
        assert_eq!(
            t.timing_ready(bad).err().unwrap().code().as_str(),
            "TIM0001"
        );
    }
}

// ---- the cursor ----

/// A token carries its scenario; the cursor is the token's while it lives and is back at 0 when
/// it drops, on every path.
#[test]
fn the_cursor_is_back_at_rest_when_a_readiness_token_drops() {
    let db = two_scenarios();
    let mut t = new_timer(&db, &k()).unwrap();
    assert_eq!(t.cur, 0);
    {
        let g = t.drc_ready(Scenario(1)).unwrap();
        assert_eq!(g.ready().scenario(), Scenario(1));
        assert_eq!(g.cur, 1);
    }
    assert_eq!(t.cur, 0, "after the design-rule token");
    {
        let g = t.timing_ready(Scenario(1)).unwrap();
        let r = g.ready();
        assert_eq!(r.scenario(), Scenario(1));
        assert_eq!(r.drc().unwrap().scenario(), Scenario(1));
        assert_eq!(g.cur, 1);
    }
    assert_eq!(t.cur, 0, "after the timing view");
    // A reader after a token reads scenario 0 again.
    let v = crate::types::VertexId(0);
    let a = t.slew(v, Scenario(0)).unwrap();
    assert_eq!(a, t.slew_ready(v, Scenario(0)).unwrap());
}

/// A panic in a reader of a token or of a scenario read puts the cursor back.
#[test]
fn a_panic_leaves_the_cursor_at_rest() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let db = two_scenarios();
    let mut t = new_timer(&db, &k()).unwrap();
    let r = catch_unwind(AssertUnwindSafe(|| {
        let _g = t.drc_ready(Scenario(1)).unwrap();
        panic!("a reader failed");
    }));
    assert!(r.is_err());
    assert_eq!(t.cur, 0, "a panic with a token");
    let r = catch_unwind(AssertUnwindSafe(|| {
        let _ = t.at(1, |t| -> Result<(), Diagnostic> {
            assert_eq!(t.cur, 1);
            panic!("a pass failed")
        });
    }));
    assert!(r.is_err());
    assert_eq!(t.cur, 0, "a panic in a scenario read");
    // The timer still works.
    assert!(t.wns_tns(Scenario(1), El::Late).is_ok());
}

/// A design of a propagated clock through two inverters, in the corner `first`.
fn clock_design(first: LibSet) -> Db {
    let mut db = design_db_in(
        first,
        &[
            ("u_i1", "INV", &[("A", "n_clk"), ("Y", "n1")]),
            ("u_i2", "INV", &[("A", "n1"), ("Y", "n2")]),
            ("u_ff", "DFF", &[("CK", "n2"), ("D", "n_d"), ("Q", "n_o")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let sdc = format!("{HEAD}{IO}set_propagated_clock [get_clocks clk]\n");
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
    db
}

/// The clock network timer times the scenario asked, as a timer of its corner alone does.
#[test]
fn the_clock_network_timer_times_the_scenario_asked() {
    use crate::skew::ClockNetworkTimer;
    let (w, job) = (WireKnobs::default(), Job::new(None));
    let mut db = clock_design(scaled("tt", 1.0));
    let mut x = db.begin();
    x.add_corner("ff", "ff", scaled("ff", 0.5)).unwrap();
    let _ = x.commit("corner");
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    let (mut c, _) = ClockNetworkTimer::new(&db.snapshot(), &k(), &w, &job).unwrap();
    let got: Vec<String> = (0..2)
        .map(|s| format!("{:?}", c.latency(Scenario(s), &job).unwrap()))
        .collect();
    assert_ne!(got[0], got[1], "the corners time the clock differently");
    for (s, corner, factor) in [(0, "tt", 1.0), (1, "ff", 0.5)] {
        let alone = clock_design(scaled(corner, factor));
        let (mut a, _) = ClockNetworkTimer::new(&alone.snapshot(), &k(), &w, &job).unwrap();
        assert_eq!(
            format!("{:?}", a.latency(Scenario(0), &job).unwrap()),
            got[s],
            "scenario {s}"
        );
        let want = a.notes(Scenario(0)).unwrap();
        let have = c.notes(Scenario(s as u16)).unwrap();
        assert_eq!(
            have.iter().map(|d| d.message.clone()).collect::<Vec<_>>(),
            want.iter().map(|d| d.message.clone()).collect::<Vec<_>>()
        );
    }
    for bad in [Scenario::WORST, Scenario(2)] {
        assert_eq!(c.latency(bad, &job).unwrap_err().code().as_str(), "TIM0001");
        assert_eq!(c.notes(bad).unwrap_err().code().as_str(), "TIM0001");
    }
}

// ---- state-dependent arcs ----

/// `s` with two state-dependent arcs A to Y on `INV`: the arc `S0` and the arc `S1`, whose
/// tables are twice as large. They are listed in the order `S1`, `S0` when `swapped`.
fn with_when_arcs(mut s: LibSet, swapped: bool) -> LibSet {
    let lib = Arc::make_mut(&mut s.libs[0].library);
    let inv = lib.masters.iter_mut().find(|m| m.name == "INV").unwrap();
    assert_eq!(inv.arcs.len(), 1, "the cell has one arc");
    let mut s0 = inv.arcs[0].clone();
    s0.when = Some("S0".into());
    let mut s1 = s0.clone();
    s1.when = Some("S1".into());
    let n = Arc::make_mut(&mut s1.tables);
    for t in [
        &mut n.cell_rise,
        &mut n.cell_fall,
        &mut n.rise_transition,
        &mut n.fall_transition,
    ]
    .into_iter()
    .flatten()
    {
        t.values.iter_mut().for_each(|v| *v *= 2.0);
    }
    inv.arcs = if swapped { vec![s1, s0] } else { vec![s0, s1] };
    s
}

fn corner_of(base: &LibSet, libs: LibSet, name: &str) -> craft_db::Corner {
    craft_db::Corner {
        name: name.into(),
        rc: name.into(),
        map: (0..base.cell_count())
            .map(|i| Some(craft_core::id::LibCellId::new(i)))
            .collect(),
        libs: Arc::new(libs),
    }
}

/// A corner that lists two state-dependent arcs between the same pins in another order gets
/// each arc the tables of its own condition: the packed library equals that of the corner in
/// the order of corner 0, and a scenario of it equals a timer of that corner alone.
#[test]
fn state_dependent_arcs_in_another_order_get_their_own_tables() {
    use crate::delay::PackedLib;
    let base = with_when_arcs(scaled("tt", 1.0), false);
    let job = Job::new(None);
    let swapped = PackedLib::build_corner(
        &base,
        &corner_of(&base, with_when_arcs(scaled("ff", 0.5), true), "ff"),
        &job,
    )
    .unwrap()
    .0;
    let plain = PackedLib::build_corner(
        &base,
        &corner_of(&base, with_when_arcs(scaled("ff", 0.5), false), "ff"),
        &job,
    )
    .unwrap()
    .0;
    let inv = &plain.cells[plain
        .cells
        .iter()
        .position(|c| !c.arcs.is_empty() && plain.arcs[c.arcs.start as usize].when)
        .unwrap()];
    let (a0, a1) = (
        &plain.arcs[inv.arcs.start as usize],
        &plain.arcs[inv.arcs.start as usize + 1],
    );
    assert_ne!(a0.delay, a1.delay, "the two conditions have other tables");
    assert_eq!(swapped, plain, "each arc has the tables of its condition");
    // A timer: the scenario equals the corner alone, in the order of corner 0.
    let mut db = design(with_when_arcs(scaled("tt", 1.0), false));
    add_sdc(&mut db, "default");
    let mut x = db.begin();
    x.add_corner("ff", "ff", with_when_arcs(scaled("ff", 0.5), true))
        .unwrap();
    let _ = x.commit("corner");
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    let mut t = new_timer(&db, &k()).unwrap();
    let mut alone_db = design(with_when_arcs(scaled("tt", 0.5), false));
    add_sdc(&mut alone_db, "default");
    let mut alone = new_timer(&alone_db, &k()).unwrap();
    assert_eq!(observe(&mut t, 1), observe(&mut alone, 0));
}

// ---- a move to a cell a corner lacks ----

/// A database of two scenarios whose second corner lacks the cell `ZINV`.
fn zinv_only_in_the_first_corner() -> Db {
    let mut db = design(scaled_z("tt", 1.0));
    add_sdc(&mut db, "default");
    let mut x = db.begin();
    x.add_corner("ff", "ff", with_twin(scaled("ff", 0.5)))
        .unwrap();
    let _ = x.commit("corner");
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    db
}

/// `Timer::evaluate` of a resize to a cell that a corner lacks is refused up front in every
/// scenario, with a code of its own, and the timer stays usable. A cell every corner has is
/// evaluated as before.
#[test]
fn evaluate_refuses_a_cell_a_corner_lacks() {
    use crate::codes::MOVE_CELL_NOT_IN_CORNER;
    use crate::incr::cone::Move;
    let mut db = zinv_only_in_the_first_corner();
    // The corner `ff` has `INVB`, the first corner has `ZINV` only: the library of the design is
    // the first corner's, so `INVB` is in the map of `ff` only when the first corner has it too.
    let libs = db.snapshot().design.libs.clone().unwrap();
    let zinv = libs.cell("ZINV").unwrap();
    let inst = crate::incr::edit::tests::inst(&db, "u_inv");
    let mut t = new_timer(&db, &k()).unwrap();
    let mv = Move::Resize { inst, to: zinv };
    for s in [0, 1] {
        let e = t
            .evaluate_here_in(Scenario(s), &mv, 1000, &Job::new(None))
            .unwrap_err();
        assert_eq!(
            e.code().as_str(),
            MOVE_CELL_NOT_IN_CORNER.as_str(),
            "scenario {s}"
        );
        for part in ["ZINV", "ff", "fast", "resize"] {
            assert!(e.message.contains(part), "{part}: {}", e.message);
        }
    }
    assert_eq!(t.cur, 0);
    // Nothing was evaluated, so nothing is kept for a commit.
    assert!(t.last_eval.is_empty());
    // A cell every corner has is evaluated.
    let inv = libs.cell("INV").unwrap();
    let ok = Move::Resize { inst, to: inv };
    assert!(
        t.evaluate_here_in(Scenario(1), &ok, 1000, &Job::new(None))
            .is_ok()
    );
    drop(db.begin());
}

/// Two scenarios of the clock design, the values of both read, then the clock inverter resized
/// and its sync done.
fn clock_edit_in_two_scenarios() -> (Db, Timer, u64) {
    let mut db = clock_design(scaled_z("tt", 1.0));
    let mut x = db.begin();
    x.add_corner("ff", "ff", scaled_z("ff", 0.5)).unwrap();
    let _ = x.commit("corner");
    declare(
        &mut db,
        vec![def("typ", "tt", true, true), def("fast", "ff", true, true)],
    );
    let mut t = new_timer(&db, &k()).unwrap();
    let _ = values(&mut t, 1);
    let _ = values(&mut t, 0);
    let to = db
        .snapshot()
        .design
        .libs
        .as_ref()
        .unwrap()
        .cell("ZINV")
        .unwrap();
    let inst = crate::incr::edit::tests::inst(&db, "u_i1");
    let mut x = db.begin();
    x.set_master(inst, craft_db::MasterRef::LibCell(to))
        .unwrap();
    let _ = x.commit("clock inverter");
    let before = t.incr_stats().clock_updates;
    t.sync_db(&db, &Job::new(None)).unwrap();
    (db, t, before)
}

/// A sync that edits a net of the clock in two scenarios counts one clock update, as for one,
/// refreshes the clock times of both (no scenario is stale), and each reads what a fresh timer
/// reads.
#[test]
fn a_clock_update_counts_once_for_every_scenario() {
    let (db, mut t, before) = clock_edit_in_two_scenarios();
    assert!(!t.sv[0].stale && !t.sv[1].stale, "a scenario is stale");
    assert_eq!(t.incr_stats().clock_updates - before, 1);
    assert_eq!(t.incr_stats().clock_refreshes, 2);
    let mut f = new_timer(&db, &k()).unwrap();
    for s in [0, 1] {
        assert_eq!(values(&mut t, s), values(&mut f, s), "scenario {s}");
    }
}

/// Several edits of the clock with no value read between them cost one pre-pass for each
/// scenario, not one for each edit and scenario: after the first refresh the scenarios go
/// stale, and the read runs one full update. The values equal a fresh timer's.
#[test]
fn clock_edits_with_no_read_between_them_pay_one_pre_pass_for_each_scenario() {
    let (mut db, mut t, _) = clock_edit_in_two_scenarios();
    assert_eq!(t.incr_stats().clock_refreshes, 2);
    for (inst, cell) in [("u_i2", "ZINV"), ("u_i2", "INV"), ("u_i1", "INV")] {
        let to = db
            .snapshot()
            .design
            .libs
            .as_ref()
            .unwrap()
            .cell(cell)
            .unwrap();
        let i = crate::incr::edit::tests::inst(&db, inst);
        let mut x = db.begin();
        x.set_master(i, craft_db::MasterRef::LibCell(to)).unwrap();
        let _ = x.commit("resize");
        t.sync_db(&db, &Job::new(None)).unwrap();
    }
    assert_eq!(t.incr_stats().clock_refreshes, 2, "a pre-pass ran again");
    assert!(t.sv[0].stale && t.sv[1].stale);
    let mut f = new_timer(&db, &k()).unwrap();
    for s in [0, 1] {
        assert_eq!(values(&mut t, s), values(&mut f, s), "scenario {s}");
    }
}

/// With the marks made in the first scenario only (a hook), the second one reads other values
/// than a fresh timer.
#[test]
fn a_clock_refresh_marks_every_scenario() {
    let _on = crate::cons::fault::set(crate::cons::fault::Fault::ClockFirstScenarioOnly);
    let (db, mut t, _) = clock_edit_in_two_scenarios();
    let mut f = new_timer(&db, &k()).unwrap();
    assert_eq!(values(&mut t, 0), values(&mut f, 0));
    assert_ne!(values(&mut t, 1), values(&mut f, 1));
}

// ---- latches in lockstep ----

/// The two-phase latch pipeline in the corner `first`, with its constraints.
fn latch_pipeline(first: LibSet) -> Db {
    use crate::checks::latch::tests::{PIPELINE, PIPELINE_PORTS, pipeline_sdc};
    let mut db = design_db_in(first, PIPELINE, PIPELINE_PORTS);
    let (cmds, _) = sc_io::sdc::read(pipeline_sdc().as_bytes(), "t.sdc").unwrap();
    let mut x = db.begin();
    x.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = x.commit("sdc");
    db
}

/// What a scenario holds after a full run: values and arc delays, the latch rounds, the notes
/// and the setup worst slack.
type Held = (Vec<Vec<u64>>, u32, Vec<(String, String)>, Option<u64>);

fn held(t: &mut Timer, s: u16) -> Held {
    let v = values(t, s);
    let rounds = t.sv[usize::from(s)].latch_rounds;
    let notes = t.sv[usize::from(s)]
        .notes
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect();
    let wns = t
        .wns_tns(Scenario(s), El::Late)
        .unwrap()
        .0
        .map(f64::to_bits);
    (v, rounds, notes, wns)
}

/// The latch rounds of a full run go in lockstep over the scenarios; a scenario that settled
/// leaves the rounds. Two corners that need other round counts give each scenario what a timer
/// of its corner alone gives: values, arc delays, rounds, notes and figures, at 1 and 8
/// threads and in either order of the scenarios.
#[test]
fn latch_rounds_in_lockstep_equal_each_corner_alone() {
    let corners = [("tt", 1.0), ("ff", 0.5), ("ss", 2.0)];
    // The corners need other round counts, or the test proves nothing about the lockstep.
    let rounds: Vec<u32> = corners
        .iter()
        .map(|&(n, f)| {
            let mut alone = new_timer(&latch_pipeline(scaled(n, f)), &k()).unwrap();
            alone.latch_rounds(crate::types::Scenario(0)).unwrap()
        })
        .collect();
    assert_ne!(
        rounds[0], rounds[1],
        "tt and ff need other rounds: {rounds:?}"
    );
    for order in [[0_usize, 1, 2], [1, 0, 2], [2, 1, 0]] {
        let mut at_threads: Vec<Vec<Held>> = Vec::new();
        for threads in [1, 8] {
            let out = run_at(threads, || {
                let mut out = Vec::new();
                let first = corners[order[0]];
                let mut db = latch_pipeline(scaled(first.0, first.1));
                for &i in &order[1..] {
                    add_corner(&mut db, corners[i].0, corners[i].1);
                }
                declare(
                    &mut db,
                    order
                        .iter()
                        .map(|&i| def(corners[i].0, corners[i].0, true, true))
                        .collect(),
                );
                let kn = TimingKnobs { grain: 1, ..k() };
                let mut t = new_timer(&db, &kn).unwrap();
                // One fused full run of every scenario: the rounds go in lockstep.
                t.update(&Job::new(None)).unwrap();
                assert_eq!(t.full_runs, 1, "one fused run");
                for (s, &i) in order.iter().enumerate() {
                    let got = held(&mut t, s as u16);
                    let mut alone =
                        new_timer(&latch_pipeline(scaled(corners[i].0, corners[i].1)), &kn)
                            .unwrap();
                    let want = held(&mut alone, 0);
                    assert_eq!(got.1, rounds[i], "{order:?} scenario {s}: rounds");
                    assert_eq!(
                        t.latch_rounds(Scenario(s as u16)).unwrap(),
                        rounds[i],
                        "{order:?} scenario {s}: the reader names its scenario"
                    );
                    assert_eq!(got, want, "{order:?} at {threads} threads, scenario {s}");
                    out.push(got);
                }
                out
            })
            .unwrap();
            at_threads.push(out);
        }
        assert_eq!(
            at_threads[0], at_threads[1],
            "{order:?}: 1 thread equals 8 threads"
        );
    }
}

// ---- readers name their scenario ----

/// Every reader of one scenario takes the scenario: `WORST` and a scenario the timer does not
/// have are refused, and the values read are those of the scenario named.
#[test]
fn readers_name_their_scenario() {
    use crate::stage::StageWire;
    let db = two_scenarios();
    let mut t = new_timer(&db, &k()).unwrap();
    let v = at(&mut t, "u_ff2/D");
    let inv = db
        .snapshot()
        .design
        .libs
        .clone()
        .unwrap()
        .cell("INV")
        .unwrap();
    let c = |e: Diagnostic| e.code().as_str().to_owned();
    for bad in [Scenario::WORST, Scenario(2)] {
        assert_eq!(c(t.latch_rounds(bad).unwrap_err()), "TIM0001", "{bad:?}");
        assert_eq!(c(t.tags(bad).err().unwrap()), "TIM0001", "{bad:?}");
        assert_eq!(c(t.values(bad).err().unwrap()), "TIM0001", "{bad:?}");
        assert_eq!(c(t.sinks_load_ff(bad, &[v.0]).unwrap_err()), "TIM0001");
        assert_eq!(c(t.driven_load(bad, v).unwrap_err()), "TIM0001");
        assert_eq!(
            c(t.stage_calc(bad, StageWire::Lumped).err().unwrap()),
            "TIM0001"
        );
        assert_eq!(t.pin_cap_ff(bad, inv, 0), None, "{bad:?}");
        assert_eq!(t.buffer_timing(bad, inv), None, "{bad:?}");
    }
    assert!(t.pin_cap_ff(Scenario(1), inv, 0).is_some());
    // The values are those of the scenario named, each equal to a timer of its corner alone.
    for (s, corner, factor) in [(0_u16, "tt", 1.0), (1, "ff", 0.5)] {
        let mut alone_db = design(scaled_z(corner, factor));
        add_sdc(&mut alone_db, "default");
        let mut alone = new_timer(&alone_db, &k()).unwrap();
        let want = alone.values(Scenario(0)).unwrap().arrival.clone();
        let got = t.values(Scenario(s)).unwrap().arrival.clone();
        assert_eq!(bits(&got), bits(&want), "scenario {s}");
        assert_eq!(
            t.tags(Scenario(s)).unwrap().len(),
            alone.tags(Scenario(0)).unwrap().len()
        );
    }
    let a0 = t.values(Scenario(0)).unwrap().arrival.clone();
    let a1 = t.values(Scenario(1)).unwrap().arrival.clone();
    assert_ne!(bits(&a0), bits(&a1), "the corners have other arrivals");
    assert_eq!(t.cur, 0);
}

// ---- the last items of the review ----

/// A scenario whose corner the design does not have is a fault of the timer, not a scenario to
/// skip: the move is refused with `TIM0001`.
#[test]
fn a_scenario_whose_corner_is_gone_is_an_invariant_error() {
    use crate::incr::cone::Move;
    let db = zinv_only_in_the_first_corner();
    let libs = db.snapshot().design.libs.clone().unwrap();
    let inst = crate::incr::edit::tests::inst(&db, "u_inv");
    let mut t = new_timer(&db, &k()).unwrap();
    t.scenarios[1].corner = "gone".into();
    let mv = Move::Resize {
        inst,
        to: libs.cell("ZINV").unwrap(),
    };
    let e = t
        .evaluate_here_in(Scenario(0), &mv, 1000, &Job::new(None))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert!(e.message.contains("gone"), "{}", e.message);
}

/// `with_when_arcs` with the conditions written as `a` and `b`.
fn with_when_text(s: LibSet, swapped: bool, a: &str, b: &str) -> LibSet {
    let mut s = with_when_arcs(s, swapped);
    let lib = Arc::make_mut(&mut s.libs[0].library);
    let inv = lib.masters.iter_mut().find(|m| m.name == "INV").unwrap();
    for arc in &mut inv.arcs {
        let w = if arc.when.as_deref() == Some("S0") {
            a
        } else {
            b
        };
        arc.when = Some(w.into());
    }
    s
}

/// The same `when` condition written with other spaces is the same arc; another condition is
/// another arc.
#[test]
fn a_when_condition_matches_up_to_spaces() {
    use crate::delay::PackedLib;
    let job = Job::new(None);
    let base = with_when_text(scaled("tt", 1.0), false, "S0&!S1", "S1&!S0");
    let pack = |spaced: bool, swapped: bool| {
        let (a, b) = if spaced {
            ("S0 & !S1", " S1  &!S0 ")
        } else {
            ("S0&!S1", "S1&!S0")
        };
        let libs = with_when_text(scaled("ff", 0.5), swapped, a, b);
        PackedLib::build_corner(&base, &corner_of(&base, libs, "ff"), &job)
    };
    let plain = pack(false, false).unwrap().0;
    assert_eq!(pack(true, false).unwrap().0, plain);
    assert_eq!(pack(true, true).unwrap().0, plain);
    // A space can be the AND of the condition: it does not match no space.
    let base = with_when_text(scaled("tt", 1.0), false, "S0 S1", "S1 S0");
    let libs = with_when_text(scaled("ff", 0.5), false, "S0S1", "S1S0");
    let e = PackedLib::build_corner(&base, &corner_of(&base, libs, "ff"), &job).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0804");
}

/// What `Timer::named_objects` says about `extra`, constraints added after the timer was built.
fn named(extra: &str) -> Result<Vec<crate::cons::named::NamedBy>, crate::cons::named::Unresolved> {
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "default");
    let t = new_timer(&db, &k()).unwrap();
    let (cmds, _) = sc_io::sdc::read(extra.as_bytes(), "x.sdc").unwrap();
    let mut x = db.begin();
    x.add_constraints("x.sdc", "default", cmds).unwrap();
    let _ = x.commit("extra");
    t.named_objects(&db.snapshot())
}

#[test]
fn a_query_that_finds_nothing_or_cannot_be_read_is_unresolved() {
    // A query that matches nothing is an error, as in the timer.
    let e = named("set_false_path -through [get_pins nothing*/Y]\n").unwrap_err();
    assert_eq!(e.command, "set_false_path");
    assert!(e.message.contains("TIM0201"), "{}", e.message);
    // So is a query with a flag the timer does not read.
    let e = named("set_false_path -through [get_pins -regexp {u_.*/Y}]\n").unwrap_err();
    assert!(e.message.contains("TIM0202"), "{}", e.message);
}

#[test]
fn a_bare_name_may_find_nothing_of_a_kind_and_a_port_query_names_no_buffer() {
    // A bare name is read once for each kind: it finds the pin and not the cell or the net.
    let v = named("set_false_path -through u_inv/Y\n").unwrap();
    assert_eq!((v.len(), v[0].pins.len(), v[0].cells.len()), (1, 1, 0));
    // A query of ports gives the wrong kind for each of the three kinds, which is no error.
    assert_eq!(
        named("set_false_path -through [get_ports din]\n")
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn a_clock_filter_finds_the_register_outputs_through_the_clocks_of_the_timer() {
    // `all_registers -clock clk` needs the clocks the timer resolved: the nets of the register
    // outputs are `n_q1` (the flop and the inverter) and `n_o` (the second flop).
    let v = named(
        "set_false_path -through [get_cells -of_objects \
         [get_nets -of_objects [all_registers -clock clk -output_pins]]]\n",
    )
    .unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].cells.len(), 3, "{v:?}");
}

/// The values of a timer made on a design with `pack` (when `Some`) or without.
fn packed_values(db: &Db, pack: Option<&Arc<crate::SharedPack>>) -> Vec<Vec<u64>> {
    let job = Job::new(None);
    let snap = db.snapshot();
    let (mut t, _) = match pack {
        Some(p) => Timer::new_packed(&snap, &k(), &WireKnobs::default(), p, &job).unwrap(),
        None => Timer::new(&snap, &k(), &WireKnobs::default(), &job).unwrap(),
    };
    values(&mut t, 0)
}

/// A pack of another library set, or for a first scenario in a corner other than 0, is not used:
/// the timer packs for itself and has the values it has without a pack. The control is that the
/// wrong pack would give other values.
#[test]
fn a_pack_of_another_set_or_corner_is_not_used() {
    let job = Job::new(None);
    // Another set: the design is on `tt`, the pack is of the same corner with slower tables.
    let mut db = design(scaled("tt", 1.0));
    add_sdc(&mut db, "default");
    // The identity of a set is the digest of its files, so the slower set has another one.
    let mut slower = scaled("tt", 2.0);
    slower.libs.iter_mut().for_each(|l| l.digest[0] ^= 1);
    let slow = Arc::new(crate::SharedPack::new(&slower, &job).unwrap());
    let own = packed_values(&db, None);
    assert_eq!(packed_values(&db, Some(&slow)), own);
    let mut other = design(scaled("tt", 2.0));
    add_sdc(&mut other, "default");
    assert_ne!(packed_values(&other, None), own, "the control differs");
    // The pack of the design's own set is used, with the same values.
    let same = Arc::new(crate::SharedPack::new(&scaled("tt", 1.0), &job).unwrap());
    assert_eq!(packed_values(&db, Some(&same)), own);
    // The first scenario in corner 1: the pack of corner 0 must not serve it.
    let mut two = design(scaled("tt", 1.0));
    add_sdc(&mut two, "default");
    add_corner(&mut two, "ff", 0.5);
    declare(&mut two, vec![def("fast", "ff", true, true)]);
    let base = Arc::new(crate::SharedPack::new(&scaled("tt", 1.0), &job).unwrap());
    let want = packed_values(&two, None);
    assert_eq!(packed_values(&two, Some(&base)), want);
    assert_ne!(want, own, "the corners differ, so a wrong pack shows");
}
