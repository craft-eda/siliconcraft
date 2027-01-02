//! Tests of the design-rule check on the hand library of `timer_tests`: an inverter has an
//! input capacitance of 2 fF. Limits are set through the library (`libs_edit`) and the SDC.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "hand values and short names in numeric tests"
)]

use craft_api::diag::Diagnostic;
use craft_db::library::Library;
use craft_db::{LibSet, PortDir, Snapshot};
use craft_kernel::Job;

use crate::codes::{
    DRC_CAPACITANCE, DRC_CLOCK_SKIPPED, DRC_FANOUT, DRC_IDEAL_SKIPPED, DRC_NO_FANOUT_LIMIT,
    DRC_TRANSITION,
};
use crate::cons::DrcClass;
use crate::drc::{DrcNets, DrcRecord, DrcReport, LimitSource};
use crate::knobs::WireKnobs;
use crate::source::netlist::NetlistSource;
use crate::timer::Timer;
use crate::timer::tests::{HEAD, SC, design_db_in, knobs, libs_edit, parse, reg_to_reg};
use crate::types::{El, Rf};

const IO: &str = "set_input_delay 100 -clock clk [get_ports din]\n\
                  set_input_transition 20 [get_ports din]\n";

type Inst = (String, &'static str, Vec<(String, String)>);

fn inv(name: &str, a: &str, y: &str) -> Inst {
    (
        name.to_owned(),
        "INV",
        vec![
            ("A".to_owned(), a.to_owned()),
            ("Y".to_owned(), y.to_owned()),
        ],
    )
}

fn snap_of(libs: LibSet, insts: &[Inst]) -> Snapshot {
    let pins: Vec<Vec<(&str, &str)>> = insts
        .iter()
        .map(|(_, _, p)| p.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect())
        .collect();
    let list: Vec<_> = insts
        .iter()
        .zip(&pins)
        .map(|((n, c, _), p)| (n.as_str(), *c, p.as_slice()))
        .collect();
    design_db_in(
        libs,
        &list,
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
        ],
    )
    .snapshot()
}

/// `din -> g0 -> n1 -> k inverters s0..`.
fn fanout(libs: LibSet, k: usize) -> Snapshot {
    let mut v = vec![inv("g0", "n0", "n1")];
    for i in 0..k {
        v.push(inv(&format!("s{i}"), "n1", &format!("o{i}")));
    }
    snap_of(libs, &v)
}

fn timer_of(snap: &Snapshot, sdc: &str) -> Timer {
    Timer::with_source(
        Box::new(NetlistSource::new(snap).unwrap()),
        &craft_db::DesignPlacement::new(snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}{IO}{sdc}")),
        &knobs(),
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .unwrap()
    .0
}

fn check(snap: &Snapshot, sdc: &str) -> (Timer, DrcReport) {
    let mut t = timer_of(snap, sdc);
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    (t, r)
}

fn limit_pins(f: impl FnOnce(&mut Library)) -> LibSet {
    libs_edit(f)
}

fn inv_pin<'a>(l: &'a mut Library, pin: &str) -> &'a mut craft_db::library::MasterPin {
    l.masters
        .iter_mut()
        .find(|m| m.name == "INV")
        .unwrap()
        .pins
        .iter_mut()
        .find(|p| p.name == pin)
        .unwrap()
}

fn names(t: &Timer, r: &[&DrcRecord]) -> Vec<String> {
    r.iter().map(|x| t.name(x.vertex)).collect()
}

fn of(r: &DrcReport, c: DrcClass) -> Vec<&DrcRecord> {
    r.of(c).collect()
}

fn slew_of(t: &mut Timer, pin: &str, rf: Rf) -> f64 {
    let v = t.vertex(pin).unwrap();
    t.slew(v, SC).unwrap()[1][rf.idx()]
}

fn diag(d: &[Diagnostic], code: &craft_api::diag::Code) -> Diagnostic {
    let hits: Vec<_> = d
        .iter()
        .filter(|d| d.code().as_str() == code.as_str())
        .collect();
    assert_eq!(hits.len(), 1, "{code:?} in {d:#?}");
    hits[0].clone()
}

#[test]
fn a_design_without_limits_has_no_violation_and_one_fanout_note() {
    let snap = fanout(libs_edit(|_| {}), 3);
    let (t, r) = check(&snap, "");
    assert!(r.records.is_empty(), "{:?}", r.records);
    assert_eq!(r.checked, [0, 0, 0]);
    // The driver pins: din, g0/Y and three inverter outputs; the clock port drives the clock
    // network, which `nets = all` leaves out.
    assert_eq!(r.no_fanout_limit, 5);
    assert_eq!(r.clock_nets, 1);
    let d = t.drc_diagnostics(&r);
    assert_eq!(d.len(), 2, "{d:?}");
    let note = diag(&d, &DRC_NO_FANOUT_LIMIT);
    assert!(note.message.contains("5 driver pins have no fanout limit"));
    let note = diag(&d, &DRC_CLOCK_SKIPPED);
    assert!(
        note.message
            .starts_with("1 nets of the ideal clock network"),
        "{}",
        note.message
    );
}

#[test]
fn a_liberty_pin_limit_is_checked_at_every_pin_that_has_it() {
    let snap = fanout(
        limit_pins(|l| inv_pin(l, "A").max_transition_ps = Some(1.0)),
        2,
    );
    let (mut t, r) = check(&snap, "");
    let tr = of(&r, DrcClass::Transition);
    // g0/A, s0/A and s1/A have the limit; the pin Y has none.
    assert_eq!(r.checked[0], 3);
    assert_eq!(names(&t, &tr), ["g0/A", "s0/A", "s1/A"]);
    for x in &tr {
        assert_eq!(x.limit, 1.0);
        assert_eq!(x.source, LimitSource::LibertyPin);
        assert!(x.value > 1.0);
        let pin = t.name(x.vertex);
        assert_eq!(x.value, slew_of(&mut t, &pin, x.edge.unwrap()));
    }
    let d = t.drc_diagnostics(&r);
    let m = diag(&d, &DRC_TRANSITION).message;
    assert!(m.contains("3 pins above their transition limit"), "{m}");
    assert!(m.contains("limit 1 ps (liberty_pin)"), "{m}");
}

#[test]
fn the_library_default_applies_to_every_cell_pin_and_a_pin_limit_beats_it() {
    let libs = limit_pins(|l| {
        l.design_rules.max_transition_ps = Some(1.0);
        inv_pin(l, "A").max_transition_ps = Some(1.0e6);
    });
    let snap = fanout(libs, 1);
    let (t, r) = check(&snap, "");
    let tr = of(&r, DrcClass::Transition);
    // Only the output pins break the default; the input pins have their own loose limit.
    assert_eq!(names(&t, &tr), ["g0/Y", "s0/Y"]);
    assert!(tr.iter().all(|x| x.source == LimitSource::LibertyDefault));
}

#[test]
fn the_tighter_of_sdc_and_liberty_wins() {
    let snap_for = |lib_limit: f64| {
        fanout(
            limit_pins(move |l| inv_pin(l, "A").max_transition_ps = Some(lib_limit)),
            1,
        )
    };
    // SDC 5 ps against Liberty 1000 ps: SDC. The output pin has only the SDC limit.
    let (t, r) = check(&snap_for(1000.0), "set_max_transition 5 [current_design]\n");
    let tr = of(&r, DrcClass::Transition);
    assert!(!tr.is_empty());
    assert!(
        tr.iter()
            .all(|x| x.limit == 5.0 && x.source == LimitSource::SdcDesign)
    );
    assert!(names(&t, &tr).contains(&"g0/Y".to_owned()));
    // SDC 1000 ps against Liberty 5 ps: Liberty on the input pins; no violation on the outputs.
    let (t, r) = check(&snap_for(5.0), "set_max_transition 1000 [current_design]\n");
    let tr = of(&r, DrcClass::Transition);
    assert!(!tr.is_empty());
    assert!(
        tr.iter()
            .all(|x| x.limit == 5.0 && x.source == LimitSource::LibertyPin)
    );
    assert!(names(&t, &tr).iter().all(|n| n.ends_with("/A")));
    // Equal limits: the SDC source stays.
    let (_, r) = check(&snap_for(5.0), "set_max_transition 5 [current_design]\n");
    assert!(
        of(&r, DrcClass::Transition)
            .iter()
            .any(|x| x.source == LimitSource::SdcDesign)
    );
}

#[test]
fn a_pin_limit_beats_the_design_limit_when_tighter_and_names_its_source() {
    let snap = fanout(libs_edit(|_| {}), 1);
    let (t, r) = check(
        &snap,
        "set_max_transition 1000 [current_design]\nset_max_transition 2 [get_pins s0/A]\n",
    );
    let tr = of(&r, DrcClass::Transition);
    assert_eq!(names(&t, &tr), ["s0/A"]);
    assert_eq!(tr[0].source, LimitSource::SdcPin);
    assert_eq!(tr[0].limit, 2.0);
}

#[test]
fn rise_and_fall_limits_apply_to_their_edge() {
    let snap = fanout(libs_edit(|_| {}), 1);
    let (_, r) = check(&snap, "set_max_transition -rise 1 [current_design]\n");
    let tr = of(&r, DrcClass::Transition);
    assert!(!tr.is_empty());
    assert!(tr.iter().all(|x| x.edge == Some(Rf::Rise)));
    let (_, r) = check(&snap, "set_max_transition -fall 1 [current_design]\n");
    let tr = of(&r, DrcClass::Transition);
    assert!(!tr.is_empty());
    assert!(tr.iter().all(|x| x.edge == Some(Rf::Fall)));
}

#[test]
fn the_worst_edge_of_a_pin_is_reported_once() {
    let snap = fanout(libs_edit(|_| {}), 1);
    let (mut t, r) = check(&snap, "set_max_transition 1 [get_pins s0/A]\n");
    let tr = of(&r, DrcClass::Transition);
    assert_eq!(tr.len(), 1);
    let rise = slew_of(&mut t, "s0/A", Rf::Rise);
    let fall = slew_of(&mut t, "s0/A", Rf::Fall);
    assert_eq!(tr[0].value, rise.max(fall));
}

#[test]
fn capacitance_is_the_load_of_the_driver_against_the_tighter_limit() {
    let libs = limit_pins(|l| inv_pin(l, "Y").max_cap_ff = Some(5.0));
    let snap = fanout(libs, 4);
    // g0/Y drives 4 inverters, 8 fF; each sink inverter drives nothing.
    let (t, r) = check(&snap, "");
    let c = of(&r, DrcClass::Capacitance);
    assert_eq!(names(&t, &c), ["g0/Y"]);
    assert_eq!(
        (c[0].value, c[0].limit, c[0].source),
        (8.0, 5.0, LimitSource::LibertyPin)
    );
    assert_eq!(r.checked[1], 5);
    let (t, r) = check(&snap, "set_max_capacitance 3 [get_pins g0/Y]\n");
    let c = of(&r, DrcClass::Capacitance);
    assert_eq!(
        (c[0].value, c[0].limit, c[0].source),
        (8.0, 3.0, LimitSource::SdcPin)
    );
    let d = t.drc_diagnostics(&r);
    let m = diag(&d, &DRC_CAPACITANCE).message;
    assert!(m.contains("1 nets above their capacitance limit"), "{m}");
    assert!(m.contains("`g0/Y` value 8 fF, limit 3 fF (sdc_pin)"), "{m}");
}

#[test]
fn the_library_default_capacitance_applies_to_outputs_only() {
    let libs = limit_pins(|l| l.design_rules.max_cap_ff = Some(1.0));
    let snap = fanout(libs, 1);
    let (t, r) = check(&snap, "");
    let c = of(&r, DrcClass::Capacitance);
    // g0/Y drives 2 fF; s0/Y drives nothing; din (a port, no library pin) has no limit.
    assert_eq!(names(&t, &c), ["g0/Y"]);
    assert_eq!(c[0].source, LimitSource::LibertyDefault);
}

#[test]
fn fanout_limit_from_sdc_else_liberty_default_else_a_note() {
    let snap = fanout(libs_edit(|_| {}), 3);
    let (t, r) = check(&snap, "set_max_fanout 2 [get_pins g0/Y]\n");
    let f = of(&r, DrcClass::Fanout);
    assert_eq!(names(&t, &f), ["g0/Y"]);
    assert_eq!(
        (f[0].value, f[0].limit, f[0].source),
        (3.0, 2.0, LimitSource::SdcPin)
    );
    assert_eq!(r.checked[2], 1);
    let d = t.drc_diagnostics(&r);
    let m = diag(&d, &DRC_FANOUT).message;
    assert!(m.contains("`g0/Y` value 3, limit 2 (sdc_pin)"), "{m}");
    assert!(
        diag(&d, &DRC_NO_FANOUT_LIMIT)
            .message
            .contains("4 driver pins")
    );

    // The library default, with a fanout load of 2 for each input pin.
    let libs = limit_pins(|l| {
        l.design_rules.max_fanout = Some(4.0);
        l.design_rules.fanout_load = Some(2.0);
    });
    let (t, r) = check(&fanout(libs, 3), "");
    let f = of(&r, DrcClass::Fanout);
    assert_eq!(names(&t, &f), ["g0/Y"]);
    assert_eq!(
        (f[0].value, f[0].limit, f[0].source),
        (6.0, 4.0, LimitSource::LibertyDefault)
    );
    // Only the input port, which has no library pin, is left without a limit.
    assert_eq!(r.no_fanout_limit, 1);

    // The fanout load of the pin wins over the library's, the SDC limit over the default.
    let libs = limit_pins(|l| {
        l.design_rules.max_fanout = Some(100.0);
        inv_pin(l, "A").fanout_load = Some(3.0);
    });
    let (_, r) = check(&fanout(libs, 2), "set_max_fanout 5 [current_design]\n");
    let f = of(&r, DrcClass::Fanout);
    assert_eq!(
        (f[0].value, f[0].limit, f[0].source),
        (6.0, 5.0, LimitSource::SdcDesign)
    );
}

#[test]
fn the_fanout_fallback_applies_only_where_no_other_limit_does() {
    let run = |libs: LibSet, sdc: &str| {
        let mut t = timer_of(&fanout(libs, 3), sdc);
        t.set_fanout_fallback(Some(2.0));
        t.drc_ready(crate::types::Scenario(0))
            .unwrap()
            .design_rules(DrcNets::All)
    };
    // No other limit: every driver with a fanout load (g0/Y, three s*/Y and the port) gets the
    // fallback and is counted; only g0/Y is over it.
    let r = run(libs_edit(|_| {}), "");
    assert_eq!(r.fallback_fanout_limits, r.checked[2]);
    assert_eq!(r.fallback_fanout_limits, 5);
    let f = of(&r, DrcClass::Fanout);
    assert_eq!(
        (f[0].value, f[0].limit, f[0].source),
        (3.0, 2.0, LimitSource::Fallback)
    );
    // An SDC limit wins over the fallback: no violation and nothing counted.
    let r = run(libs_edit(|_| {}), "set_max_fanout 5 [current_design]\n");
    assert_eq!(r.fallback_fanout_limits, 0);
    assert!(of(&r, DrcClass::Fanout).is_empty());
    // So does the Liberty default.
    let libs = limit_pins(|l| l.design_rules.max_fanout = Some(10.0));
    let r = run(libs, "");
    // Only the input port has no library pin, so it alone takes the fallback.
    assert_eq!(r.fallback_fanout_limits, 1);
    assert!(of(&r, DrcClass::Fanout).is_empty());
}

#[test]
fn an_ideal_net_is_skipped_and_counted() {
    let snap = fanout(libs_edit(|_| {}), 2);
    let sdc = "set_max_transition 1 [current_design]\n\
               set_max_capacitance 1 [current_design]\n\
               set_max_fanout 1 [current_design]\n";
    let (t, r) = check(&snap, sdc);
    assert!(r.records.iter().any(|x| t.name(x.vertex) == "g0/Y"));
    assert_eq!(r.ideal_nets, 0);
    let ideal = format!("{sdc}set_ideal_network -no_propagate [get_pins g0/Y]\n");
    let (t, r) = check(&snap, &ideal);
    assert_eq!(r.ideal_nets, 1);
    let hit: Vec<String> = r.records.iter().map(|x| t.name(x.vertex)).collect();
    assert!(
        !hit.iter()
            .any(|n| matches!(n.as_str(), "g0/Y" | "s0/A" | "s1/A")),
        "{hit:?}"
    );
    assert!(hit.iter().any(|n| n == "s0/Y"), "{hit:?}");
    let d = t.drc_diagnostics(&r);
    assert!(
        diag(&d, &DRC_IDEAL_SKIPPED)
            .message
            .starts_with("1 nets of ideal networks")
    );
}

#[test]
fn a_clock_limit_covers_the_clock_path_or_the_data_path() {
    let snap = reg_to_reg("DFF");
    let base = "set_input_delay 0 -clock clk [get_ports din]\n";
    let limit = "set_max_capacitance -clock_path 1 [get_clocks clk]\n";
    let mut t = timer_of(&snap, &format!("{base}{limit}"));
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::Clock);
    let c = of(&r, DrcClass::Capacitance);
    assert_eq!(names(&t, &c), ["clk"]);
    assert_eq!(c[0].source, LimitSource::SdcClock);
    assert_eq!(c[0].limit, 1.0);
    // The same limit on the data path: the nets that data launched by the clock drives.
    let mut t = timer_of(
        &snap,
        &format!("{base}set_max_capacitance -data_path 1 [get_clocks clk]\n"),
    );
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let c = of(&r, DrcClass::Capacitance);
    let n = names(&t, &c);
    assert!(!n.contains(&"clk".to_owned()), "{n:?}");
    assert!(n.contains(&"u_ff1/Q".to_owned()), "{n:?}");
    assert!(c.iter().all(|x| x.source == LimitSource::SdcClock));
    // Without either option the limit is for both.
    let mut t = timer_of(
        &snap,
        &format!("{base}set_max_capacitance 1 [get_clocks clk]\n"),
    );
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let n = names(&t, &of(&r, DrcClass::Capacitance));
    assert!(
        n.contains(&"u_ff1/Q".to_owned()) && !n.contains(&"clk".to_owned()),
        "{n:?}"
    );
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::Clock);
    assert_eq!(names(&t, &of(&r, DrcClass::Capacitance)), ["clk"]);
}

#[test]
fn clock_nets_only_leaves_the_data_nets_out() {
    let snap = reg_to_reg("DFF");
    let sdc =
        "set_input_delay 0 -clock clk [get_ports din]\nset_max_capacitance 1 [current_design]\n";
    let mut t = timer_of(&snap, sdc);
    let all = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let clk = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::Clock);
    assert!(all.records.len() > 1);
    assert!(!names(&t, &all.records.iter().collect::<Vec<_>>()).contains(&"clk".to_owned()));
    assert_eq!(all.clock_nets, 1);
    assert_eq!(names(&t, &clk.records.iter().collect::<Vec<_>>()), ["clk"]);
}

#[test]
fn records_are_in_net_order_and_do_not_depend_on_the_grain() {
    let snap = fanout(libs_edit(|_| {}), 5);
    let sdc = "set_max_transition 1 [current_design]\nset_max_capacitance 1 [current_design]\nset_max_fanout 1 [current_design]\n";
    let (_, a) = check(&snap, sdc);
    let nets: Vec<u32> = a.records.iter().map(|r| r.net).collect();
    assert!(nets.windows(2).all(|w| w[0] <= w[1]), "{nets:?}");
    for grain in [1_usize, 7, 4096] {
        let k = crate::knobs::TimingKnobs {
            grain: grain.try_into().unwrap(),
            ..knobs()
        };
        let mut t = Timer::with_source(
            Box::new(NetlistSource::new(&snap).unwrap()),
            &craft_db::DesignPlacement::new(&snap),
            &mut crate::para::Estimator::new(),
            snap.design.libs.as_deref().unwrap(),
            &parse(&format!("{HEAD}{IO}{sdc}")),
            &k,
            &WireKnobs::default(),
            None,
            &Job::new(None),
        )
        .unwrap()
        .0;
        assert_eq!(
            t.drc_ready(crate::types::Scenario(0))
                .unwrap()
                .design_rules(DrcNets::All),
            a,
            "grain {grain}"
        );
    }
}

#[test]
fn a_port_limit_is_checked_at_the_port() {
    let snap = fanout(libs_edit(|_| {}), 1);
    let (t, r) = check(&snap, "set_max_transition 1 [get_ports din]\n");
    let tr = of(&r, DrcClass::Transition);
    assert_eq!(names(&t, &tr), ["din"]);
    assert_eq!(tr[0].value, 20.0);
}

#[test]
fn limits_leave_the_resolution_in_ps_and_ff() {
    let snap = fanout(libs_edit(|_| {}), 1);
    let sdc = "set_units -time ns -capacitance pF\n\
               set_max_transition 0.005 -fall [current_design]\n\
               set_max_capacitance 0.003 [get_pins g0/Y]\n\
               set_max_fanout 7 [get_pins g0/Y]\n";
    let t = Timer::with_source(
        Box::new(NetlistSource::new(&snap).unwrap()),
        &craft_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!(
            "create_clock -name clk -period 1 [get_ports clk]\n{sdc}"
        )),
        &knobs(),
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .unwrap()
    .0;
    let l = &t.resolved().drc;
    assert_eq!(l.len(), 3);
    assert_eq!(
        (l[0].class, l[0].value, l[0].rf),
        (DrcClass::Transition, 5.0, [false, true])
    );
    assert_eq!((l[1].class, l[1].value), (DrcClass::Capacitance, 3.0));
    assert_eq!((l[2].class, l[2].value), (DrcClass::Fanout, 7.0));
}

#[test]
fn a_limit_on_an_object_that_does_not_exist_is_tim0201() {
    let snap = fanout(libs_edit(|_| {}), 1);
    let r = Timer::with_source(
        Box::new(NetlistSource::new(&snap).unwrap()),
        &craft_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}set_max_fanout 3 [get_pins nope/Y]\n")),
        &knobs(),
        &WireKnobs::default(),
        None,
        &Job::new(None),
    );
    let e = r.err().expect("the pin does not exist");
    assert_eq!(e.code().as_str(), "TIM0201");
    assert!(
        e.message.contains("set_max_fanout object list"),
        "{}",
        e.message
    );
}

#[test]
fn the_report_is_bit_identical_at_1_8_16_threads() {
    let snap = fanout(libs_edit(|_| {}), 40);
    let sdc = "set_max_transition 1 [current_design]\nset_max_capacitance 20 [current_design]\n\
               set_max_fanout 8 [current_design]\n";
    // With an input delay on `din`, and without one (the slews of the check's own sweep).
    for io in [IO, DRIVE] {
        let run = |threads: usize, grain: i64| {
            let k = crate::knobs::TimingKnobs { grain, ..knobs() };
            craft_kernel::run_at(threads, || {
                let mut t = Timer::with_source(
                    Box::new(NetlistSource::new(&snap).unwrap()),
                    &craft_db::DesignPlacement::new(&snap),
                    &mut crate::para::Estimator::new(),
                    snap.design.libs.as_deref().unwrap(),
                    &parse(&format!("{HEAD}{io}{sdc}")),
                    &k,
                    &WireKnobs::default(),
                    None,
                    &Job::new(None),
                )
                .unwrap()
                .0;
                t.drc_ready(crate::types::Scenario(0))
                    .unwrap()
                    .design_rules(DrcNets::All)
            })
            .unwrap()
        };
        let one = run(1, 1);
        assert!(one.records.len() > 40, "{}", one.records.len());
        for threads in [8, 16] {
            assert_eq!(run(threads, 1), one, "{threads} threads");
            assert_eq!(run(threads, 1024), one, "{threads} threads, wide grain");
        }
    }
}

#[test]
fn a_limit_on_a_sink_is_a_limit_on_the_load_of_its_driver() {
    let snap = fanout(libs_edit(|_| {}), 3);
    // The pin s1/A is a sink of g0/Y: the net puts 6 fF on its driver, against 5 fF.
    let (t, r) = check(
        &snap,
        "set_max_capacitance 5 [get_pins s1/A]\nset_max_fanout 2 [get_pins s1/A]\n",
    );
    let c = of(&r, DrcClass::Capacitance);
    assert_eq!(names(&t, &c), ["g0/Y"]);
    assert_eq!(
        (c[0].value, c[0].limit, c[0].source),
        (6.0, 5.0, LimitSource::SdcPin)
    );
    let f = of(&r, DrcClass::Fanout);
    assert_eq!(names(&t, &f), ["g0/Y"]);
    assert_eq!((f[0].value, f[0].limit), (3.0, 2.0));
    // A transition limit stays on the sink.
    let (t, r) = check(&snap, "set_max_transition 1 [get_pins s1/A]\n");
    assert_eq!(names(&t, &of(&r, DrcClass::Transition)), ["s1/A"]);
}

#[test]
fn a_bare_design_name_is_the_design_after_current_design() {
    let snap = fanout(libs_edit(|_| {}), 1);
    let (_, r) = check(&snap, "current_design top\nset_max_transition 1 top\n");
    assert!(of(&r, DrcClass::Transition).len() > 2);
    assert!(
        of(&r, DrcClass::Transition)
            .iter()
            .all(|x| x.source == LimitSource::SdcDesign)
    );
    // Without `current_design` the name is no object.
    let r = Timer::with_source(
        Box::new(NetlistSource::new(&snap).unwrap()),
        &craft_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}set_max_transition 1 top\n")),
        &knobs(),
        &WireKnobs::default(),
        None,
        &Job::new(None),
    );
    assert_eq!(r.err().expect("no object").code().as_str(), "TIM0201");
}

#[test]
fn sinks_without_a_fanout_load_count_one_and_are_noted() {
    let snap = fanout(libs_edit(|_| {}), 3);
    let (t, r) = check(&snap, "set_max_fanout 2 [get_pins g0/Y]\n");
    // The hand library gives no `fanout_load`: three sinks count 1 each.
    assert_eq!(r.assumed_fanout_loads, 3);
    let d = t.drc_diagnostics(&r);
    let m = diag(&d, &crate::codes::DRC_ASSUMED_FANOUT_LOAD).message;
    assert!(m.starts_with("3 sink terminals"), "{m}");
    // With the library's `default_fanout_load` nothing is assumed.
    let libs = limit_pins(|l| l.design_rules.fanout_load = Some(1.0));
    let (_, r) = check(&fanout(libs, 3), "set_max_fanout 2 [get_pins g0/Y]\n");
    assert_eq!(r.assumed_fanout_loads, 0);
}

#[test]
fn a_pin_no_launch_reaches_is_checked_with_the_slew_of_its_source() {
    // `din` has no input delay: no launch starts there, but its input transition (0, the
    // default of `TIM0209`) is a slew source for the check.
    let snap = fanout(libs_edit(|_| {}), 2);
    let mut t = Timer::with_source(
        Box::new(NetlistSource::new(&snap).unwrap()),
        &craft_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}set_max_transition 1 [current_design]\n")),
        &knobs(),
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .unwrap()
    .0;
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    // din, g0/A, g0/Y, s0/A, s1/A, s0/Y and s1/Y.
    assert_eq!(r.checked[0], 7);
    assert_eq!(r.no_slew, 0);
    assert_eq!(r.untimed_slew, 7);
    let d = t.drc_diagnostics(&r);
    assert!(
        d.iter()
            .all(|x| x.code().as_str() != crate::codes::DRC_NO_SLEW.as_str())
    );
    let m = diag(&d, &crate::codes::DRC_UNTIMED_SLEW).message;
    assert!(
        m.starts_with("7 pins are checked with a slew that a source no launch reaches"),
        "{m}"
    );
}

#[test]
fn net_limits_are_the_limits_design_rules_reports() {
    // Liberty limits on the pins, an SDC cap limit on the driver pin and a transition limit on
    // one sink pin, tighter than the Liberty one.
    let libs = limit_pins(|l| {
        inv_pin(l, "Y").max_cap_ff = Some(5.0);
        inv_pin(l, "A").max_transition_ps = Some(900.0);
        l.design_rules.max_fanout = Some(4.0);
    });
    let snap = fanout(libs, 3);
    let sdc = "set_max_capacitance 3 [get_pins g0/Y]\nset_max_transition 7 [get_pins s1/A]\n";
    let mut t = timer_of(&snap, sdc);
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let ix = t.drc_index();
    let dv = t.vertex("g0/Y").unwrap();
    let n = (0..t.graph.nets.driver.len())
        .find(|&n| t.graph.nets.driver[n] == dv.0)
        .unwrap();
    let nl = t.net_limits(&ix, u32::try_from(n).unwrap()).unwrap();
    // The driver's limits are the ones the records name.
    let cap = of(&r, DrcClass::Capacitance)[0];
    assert_eq!(nl.cap, Some((cap.limit, cap.source)));
    assert_eq!(nl.cap, Some((3.0, LimitSource::SdcPin)));
    assert_eq!(nl.fanout, Some((4.0, LimitSource::LibertyDefault)));
    // The SDC limit on the driver pin does not apply to a new driver; the Liberty one does.
    assert_eq!(nl.generic.cap, None);
    let i = t.info[dv.0 as usize];
    let dl = t.driver_limits(&nl, i.cell.unwrap(), i.pin);
    assert_eq!(dl.max_cap, Some(5.0));
    assert_eq!(dl.max_fanout, Some(4.0));
    // The stage transition limit is the minimum over the sinks of the stage.
    let src = |p: &str| {
        nl.sinks
            .iter()
            .find(|s| t.name(s.vertex) == p)
            .unwrap()
            .src_pin
    };
    assert_eq!(nl.max_transition([src("s0/A"), src("s2/A")]), Some(900.0));
    assert_eq!(nl.max_transition([src("s0/A"), src("s1/A")]), Some(7.0));
    // Every record agrees with the per-vertex resolution.
    for x in of(&r, DrcClass::Transition) {
        let s = nl.sinks.iter().find(|s| s.vertex == x.vertex).unwrap();
        assert_eq!(
            s.transition[x.edge.unwrap().idx()],
            Some((x.limit, x.source))
        );
    }
}

/// A timer on `snap` with the SDC `HEAD` plus `sdc` (no input delay on `din`).
fn timer_raw(snap: &Snapshot, sdc: &str) -> Timer {
    Timer::with_source(
        Box::new(NetlistSource::new(snap).unwrap()),
        &craft_db::DesignPlacement::new(snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}{sdc}")),
        &knobs(),
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .unwrap()
    .0
}

const DRIVE: &str = "set_driving_cell -lib_cell INV -input_transition_rise 20 \
                     -input_transition_fall 30 [get_ports din]\n";

#[test]
fn a_port_without_an_input_delay_is_a_slew_source_for_the_check() {
    // `din` has a driving cell and no input delay: no launch reaches the fanout, but the
    // driving cell gives `din` a slew and the nets and cells behind it pass it on.
    let snap = fanout(libs_edit(|_| {}), 3);
    let lim = "set_max_transition 1 [current_design]\n";
    let mut t = timer_raw(&snap, &format!("{DRIVE}{lim}"));
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    assert_eq!(r.no_slew, 0);
    let tr = of(&r, DrcClass::Transition);
    let pins = [
        "din", "g0/A", "g0/Y", "s0/A", "s1/A", "s2/A", "s0/Y", "s1/Y", "s2/Y",
    ];
    let mut got = names(&t, &tr);
    got.sort();
    let mut want: Vec<String> = pins.iter().map(|p| (*p).to_owned()).collect();
    want.sort();
    assert_eq!(got, want);
    // The values are the slews the same design has with an input delay on `din`.
    let mut timed = timer_raw(
        &snap,
        &format!("set_input_delay 100 -clock clk [get_ports din]\n{DRIVE}{lim}"),
    );
    for x in &tr {
        let pin = t.name(x.vertex);
        let s = slew_of(&mut timed, &pin, x.edge.unwrap());
        assert!(s.is_finite(), "{pin}");
        assert_eq!(x.value.to_bits(), s.to_bits(), "{pin}");
    }
    // The timer itself still has no slew there: the check computes it beside the timer.
    assert!(slew_of(&mut t, "g0/Y", Rf::Rise).is_nan());
}

/// A timed input (`din`, input delay) and an untimed one (`rst`, a slow driving cell, no input
/// delay) meet at an `AND2`. The check gives `rst` and `u_and/B` their slew, but the timer's
/// values (arrivals, required times, slews, arc delays) stay those of a timer that never ran
/// the check, and the output of the gate keeps the slew of its timed input.
#[test]
fn the_check_leaves_the_timing_of_the_design_unchanged() {
    let snap = design_db_in(
        libs_edit(|_| {}),
        &[
            ("u_and", "AND2", &[("A", "n0"), ("B", "nr"), ("Y", "n1")]),
            ("u_inv", "INV", &[("A", "n1"), ("Y", "n2")]),
            ("u_ff", "DFF", &[("D", "n2"), ("CK", "n_clk"), ("Q", "nq")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
            ("rst", PortDir::Input, "nr"),
            ("dout", PortDir::Output, "nq"),
        ],
    )
    .snapshot();
    let sdc = "set_input_delay 100 -clock clk [get_ports din]\n\
               set_input_transition 20 [get_ports din]\n\
               set_driving_cell -lib_cell INV -input_transition_rise 400 \
               -input_transition_fall 400 [get_ports rst]\n\
               set_output_delay 50 -clock clk [get_ports dout]\n\
               set_max_transition 0.5 [current_design]\n";
    let mut t = timer_raw(&snap, sdc);
    let mut f = timer_raw(&snap, sdc);
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    t.update(&Job::new(None)).unwrap();
    f.update(&Job::new(None)).unwrap();
    let bits = |x: &[f64]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&t.sv[0].vals.arrival), bits(&f.sv[0].vals.arrival));
    assert_eq!(bits(&t.sv[0].vals.required), bits(&f.sv[0].vals.required));
    assert_eq!(bits(&t.sv[0].vals.slew), bits(&f.sv[0].vals.slew));
    let delays = |x: &Timer| {
        x.sv[0]
            .arc_delay
            .iter()
            .flat_map(|d| d.into_iter().flatten().flatten())
            .map(f64::to_bits)
            .collect::<Vec<_>>()
    };
    assert_eq!(delays(&t), delays(&f));
    assert_eq!(
        t.wns_tns(SC, crate::types::El::Late).unwrap(),
        f.wns_tns(SC, crate::types::El::Late).unwrap()
    );
    // The untimed pins are checked; the gate output with the timed slew of `u_and/A`.
    let tr = of(&r, DrcClass::Transition);
    let at = |p: &str| {
        tr.iter()
            .find(|x| t.name(x.vertex) == p)
            .copied()
            .unwrap_or_else(|| panic!("no record at {p}"))
    };
    assert!(at("rst").value > 0.0);
    assert!(at("u_and/B").value > 0.0);
    // At the gate output the slow untimed input sets the slew the check reads, above the
    // timer's own slew there, which the timed input alone sets.
    let y = at("u_and/Y");
    let timed_y = slew_of(&mut f, "u_and/Y", y.edge.unwrap());
    assert!(timed_y.is_finite());
    assert!(y.value > timed_y, "{} against {timed_y}", y.value);
    assert!(slew_of(&mut f, "u_and/B", Rf::Rise).is_nan());
    assert_eq!(r.no_slew, 0);
}

#[test]
fn a_pin_with_no_slew_source_is_still_counted() {
    // `u0/A` is on a net with no driver: `u0` and what it drives have no slew source.
    let snap = snap_of(
        libs_edit(|_| {}),
        &[
            inv("u0", "nx", "ny"),
            inv("u1", "ny", "nz"),
            inv("g0", "n0", "n1"),
        ],
    );
    let mut t = timer_raw(&snap, "set_max_transition 1 [current_design]\n");
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    // u0/Y, u1/A and u1/Y; `nx` has no driver and is not checked.
    assert_eq!(r.no_slew, 3);
    let d = t.drc_diagnostics(&r);
    let m = diag(&d, &crate::codes::DRC_NO_SLEW).message;
    assert!(
        m.starts_with("3 pins with a transition limit have no slew (no source reaches them"),
        "{m}"
    );
    // The fanout of `din` is checked: din, g0/A and g0/Y; only g0/Y is above 1 ps.
    assert_eq!(r.checked[0], 3);
    let tr = of(&r, DrcClass::Transition);
    assert_eq!(names(&t, &tr), ["g0/Y"]);
}

/// `din` drives three inverters (6 fF) through the driving cell `INV`, whose `Y` allows 5 fF
/// and a slew of 1 ps. The port net is checked against the driving cell's pin.
#[test]
fn an_input_port_is_checked_against_the_limits_of_its_driving_cell() {
    let libs = limit_pins(|l| {
        inv_pin(l, "Y").max_cap_ff = Some(5.0);
        inv_pin(l, "Y").max_transition_ps = Some(1.0);
    });
    let snap = snap_of(
        libs,
        &[
            inv("s0", "n0", "o0"),
            inv("s1", "n0", "o1"),
            inv("s2", "n0", "o2"),
        ],
    );
    let mut t = timer_raw(&snap, DRIVE);
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let c = of(&r, DrcClass::Capacitance);
    assert_eq!(names(&t, &c), ["din"]);
    assert_eq!(
        (c[0].value, c[0].limit, c[0].source),
        (6.0, 5.0, LimitSource::DrivingCellPin(Rf::Rise))
    );
    let tr: Vec<_> = of(&r, DrcClass::Transition)
        .into_iter()
        .filter(|x| t.name(x.vertex) == "din")
        .collect();
    assert_eq!(tr.len(), 1);
    assert_eq!(
        (tr[0].limit, tr[0].source),
        (1.0, LimitSource::DrivingCellPin(tr[0].edge.unwrap()))
    );
    let d = t.drc_diagnostics(&r);
    let m = diag(&d, &DRC_CAPACITANCE).message;
    assert!(
        m.contains("worst: `din` value 6 fF, limit 5 fF (driving_cell_pin, driving cell `INV`)"),
        "{m}"
    );
    // Without a driving cell the port has no limit of a cell.
    let mut t = timer_raw(&snap, "set_input_transition 20 [get_ports din]\n");
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    assert!(of(&r, DrcClass::Capacitance).is_empty());
    assert!(
        of(&r, DrcClass::Transition)
            .iter()
            .all(|x| t.name(x.vertex) != "din")
    );
    // A tighter SDC limit on the port wins over the driving cell.
    let mut t = timer_raw(
        &snap,
        &format!("{DRIVE}set_max_capacitance 4 [get_ports din]\n"),
    );
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let c = of(&r, DrcClass::Capacitance);
    assert_eq!((c[0].limit, c[0].source), (4.0, LimitSource::SdcPin));
}

/// A register whose clock pin no clock reaches: `tck` has no `create_clock`, and an inverter
/// puts the clock pin above the output in the levels, so the output takes its slew from the
/// clock-to-output arc in a second sweep.
#[test]
fn a_register_without_a_clock_is_a_slew_source_for_the_check() {
    let snap = design_db_in(
        libs_edit(|_| {}),
        &[
            ("u_b", "INV", &[("A", "nt"), ("Y", "nt2")]),
            ("u_ff", "DFF", &[("D", "n0"), ("CK", "nt2"), ("Q", "nq")]),
            ("u_q", "INV", &[("A", "nq"), ("Y", "nq2")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
            ("tck", PortDir::Input, "nt"),
            ("dout", PortDir::Output, "nq2"),
        ],
    )
    .snapshot();
    let mut t = timer_raw(
        &snap,
        "set_input_transition 20 [get_ports tck]\nset_max_transition 0.5 [current_design]\n",
    );
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    assert_eq!(r.no_slew, 0);
    let tr = of(&r, DrcClass::Transition);
    for p in ["u_ff/Q", "u_q/A", "u_q/Y", "dout"] {
        let x = tr
            .iter()
            .find(|x| t.name(x.vertex) == p)
            .unwrap_or_else(|| panic!("no record at {p}"));
        assert!(x.value.is_finite() && x.value > 0.5, "{p}: {}", x.value);
    }
    // The timer gives the register output no slew.
    assert!(slew_of(&mut t, "u_ff/Q", Rf::Rise).is_nan());
}

/// One edge of `din` has an input delay and the other not: the check takes the timed edge
/// from the timer and the other from the driving cell, and both equal the slews of a timer
/// with an input delay on both edges. With the Steiner wire model the nets give their sink
/// slews, which the check takes from the same wire.
#[test]
fn an_edge_without_an_input_delay_and_a_wire_give_the_slews_of_the_timer() {
    // `din -> g0 -> s0..s2`, the cells 10 um apart and the pin of `din` 10 um left of `g0`.
    let mut db = design_db_in(
        libs_edit(|_| {}),
        &[
            ("g0", "INV", &[("A", "n0"), ("Y", "n1")]),
            ("s0", "INV", &[("A", "n1"), ("Y", "o0")]),
            ("s1", "INV", &[("A", "n1"), ("Y", "o1")]),
            ("s2", "INV", &[("A", "n1"), ("Y", "o2")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
        ],
    );
    {
        use craft_core::geom::{Orient, Point, Rect};
        let mut t = db.begin();
        // `din` is the second port made.
        let pin = t.add_io_pin(craft_core::id::PortId::new(1)).unwrap();
        let o = Point { x: 0, y: 0 };
        t.set_io_pin_shape(pin, None, Rect::new(o, o)).unwrap();
        t.place_io_pin(
            pin,
            Point { x: -10_000, y: 0 },
            Orient::N,
            craft_db::PlaceStatus::Placed,
        )
        .unwrap();
        let _ = t.commit("io pin");
    }
    let snap = db.snapshot();
    let lim = "set_max_transition 1 [current_design]\n";
    for wire in ["none", "steiner"] {
        let k = crate::knobs::TimingKnobs {
            wire: wire.to_owned(),
            ..knobs()
        };
        let make = |sdc: &str| {
            Timer::with_source(
                Box::new(NetlistSource::new(&snap).unwrap()),
                &craft_db::DesignPlacement::new(&snap),
                &mut crate::para::Estimator::new(),
                snap.design.libs.as_deref().unwrap(),
                &parse(&format!("{HEAD}{DRIVE}{lim}{sdc}")),
                &k,
                &WireKnobs::default(),
                None,
                &Job::new(None),
            )
            .unwrap()
            .0
        };
        let mut t = make("set_input_delay 100 -rise -clock clk [get_ports din]\n");
        let mut both = make("set_input_delay 100 -clock clk [get_ports din]\n");
        let r = t
            .drc_ready(crate::types::Scenario(0))
            .unwrap()
            .design_rules(DrcNets::All);
        assert_eq!(r.no_slew, 0, "{wire}");
        assert_eq!(r.checked[0], 9, "{wire}");
        let tr = of(&r, DrcClass::Transition);
        assert_eq!(tr.len(), 9, "{wire}");
        for x in &tr {
            let pin = t.name(x.vertex);
            let s = slew_of(&mut both, &pin, x.edge.unwrap());
            assert_eq!(x.value.to_bits(), s.to_bits(), "{wire} {pin}");
        }
        // The timer has the rise edge at `din` and not the fall edge.
        assert!(slew_of(&mut t, "din", Rf::Rise).is_finite());
        assert!(slew_of(&mut t, "din", Rf::Fall).is_nan());
    }
}

/// Registers with a clock pin that has a slew in the timer but no clock: a port with an input
/// delay and no `create_clock`, and a ripple chain where the output of a clocked register
/// drives the clock pin of the next one (no generated clock). The timer starts no launch at
/// them, so their outputs have no slew there; the check takes the clock-to-output arc.
#[test]
fn a_clock_pin_with_a_data_slew_is_a_slew_source_for_the_check() {
    let snap = design_db_in(
        libs_edit(|_| {}),
        &[
            ("u_a", "DFF", &[("D", "n0"), ("CK", "nt"), ("Q", "qa")]),
            ("u_r1", "DFF", &[("D", "n0"), ("CK", "n_clk"), ("Q", "q1")]),
            ("u_r2", "DFF", &[("D", "n0"), ("CK", "q1"), ("Q", "q2")]),
            ("u_r3", "DFF", &[("D", "n0"), ("CK", "q2"), ("Q", "q3")]),
            ("u_o", "INV", &[("A", "q3"), ("Y", "no")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
            ("tck", PortDir::Input, "nt"),
            ("dout", PortDir::Output, "no"),
            ("aout", PortDir::Output, "qa"),
        ],
    )
    .snapshot();
    let mut t = timer_raw(
        &snap,
        "set_input_delay 100 -clock clk [get_ports {din tck}]\n\
         set_input_transition 20 [get_ports {din tck}]\n\
         set_max_transition 0.5 [current_design]\n",
    );
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    assert_eq!(r.no_slew, 0);
    let tr = of(&r, DrcClass::Transition);
    for p in ["u_a/Q", "u_r2/Q", "u_r3/CK", "u_r3/Q", "u_o/Y"] {
        assert!(tr.iter().any(|x| t.name(x.vertex) == p), "no record at {p}");
    }
    assert!(slew_of(&mut t, "u_a/Q", Rf::Rise).is_nan());
    assert!(slew_of(&mut t, "u_r3/Q", Rf::Rise).is_nan());
    assert!(slew_of(&mut t, "u_r2/CK", Rf::Rise).is_finite());
}

/// A ring of two latches through inverters, enabled from a port with no clock: the data-to-output
/// arcs carry the slews of the check around the ring, sweep after sweep.
fn latch_ring() -> Snapshot {
    design_db_in(
        libs_edit(|_| {}),
        &[
            ("l1", "LAT", &[("D", "d1"), ("G", "ne"), ("Q", "q1")]),
            ("i1", "INV", &[("A", "q1"), ("Y", "d2")]),
            ("l2", "LAT", &[("D", "d2"), ("G", "ne"), ("Q", "q2")]),
            ("i2", "INV", &[("A", "q2"), ("Y", "d1")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("en", PortDir::Input, "ne"),
        ],
    )
    .snapshot()
}

#[test]
fn a_ring_of_latches_without_a_clock_settles() {
    let snap = latch_ring();
    let mut t = timer_raw(
        &snap,
        "set_input_transition 50 [get_ports en]\nset_max_transition 0.5 [current_design]\n",
    );
    let r = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    assert_eq!((r.no_slew, r.untimed_unsettled), (0, 0));
    let tr = of(&r, DrcClass::Transition);
    let at = |p: &str| tr.iter().find(|x| t.name(x.vertex) == p).unwrap().value;
    // Both latches see the same enable and the same ring.
    assert_eq!(at("l1/Q").to_bits(), at("l2/Q").to_bits());
    assert_eq!(at("l1/D").to_bits(), at("l2/D").to_bits());
    assert!(slew_of(&mut t, "l1/Q", Rf::Rise).is_nan());
}

/// The sweeps stop at their limit: with one sweep the register output behind an inverter on
/// its clock (it needs a second sweep) is still to compute, and the check says so (`TIM0720`).
#[test]
fn sweeps_that_stop_at_their_limit_are_reported() {
    let snap = design_db_in(
        libs_edit(|_| {}),
        &[
            ("u_b", "INV", &[("A", "nt"), ("Y", "nt2")]),
            ("u_ff", "DFF", &[("D", "n0"), ("CK", "nt2"), ("Q", "nq")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
            ("tck", PortDir::Input, "nt"),
        ],
    )
    .snapshot();
    let mut t = timer_raw(&snap, "set_input_transition 20 [get_ports tck]\n");
    t.forward_ready(&Job::new(None)).unwrap();
    let q = t.vertex("u_ff/Q").unwrap().0 as usize;
    let one = crate::prop::untimed::untimed_slews_within(&t.env(), &t.sv[0].vals, 1, 1);
    assert_eq!(one.unsettled, 1);
    assert!(one.slew[q][0].is_nan());
    let all = crate::prop::untimed::untimed_slews(&t.env(), &t.sv[0].vals, 1);
    assert_eq!(all.unsettled, 0);
    assert!(all.slew[q][0].is_finite());
    let rep = DrcReport {
        untimed_unsettled: 1,
        ..DrcReport::default()
    };
    let m = diag(&t.drc_diagnostics(&rep), &crate::codes::DRC_UNSETTLED).message;
    assert!(
        m.starts_with("the slews of the design-rule check did not settle: 1 pins"),
        "{m}"
    );
}

/// `Timer::untimed_slews_ready` gives the slews of the check for a reader outside the crate: a
/// pin on an input with no input delay has none in the timer and one here, a clocked register
/// output behind it too, and the scenario is checked.
#[test]
fn untimed_slews_ready_fills_the_pins_the_timer_has_no_slew_at() {
    let snap = design_db_in(
        libs_edit(|_| {}),
        &[
            ("u_b", "INV", &[("A", "nt"), ("Y", "nt2")]),
            ("u_ff", "DFF", &[("D", "n0"), ("CK", "nt2"), ("Q", "nq")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
            ("tck", PortDir::Input, "nt"),
        ],
    )
    .snapshot();
    let mut t = timer_raw(&snap, "set_input_transition 20 [get_ports tck]\n");
    t.forward_ready(&Job::new(None)).unwrap();
    let u = t.untimed_slews_ready(SC).unwrap();
    assert_eq!(u.unsettled, 0);
    for pin in ["u_b/A", "u_b/Y", "u_ff/Q"] {
        let v = t.vertex(pin).unwrap();
        let timed = t.slew_ready(v, SC).unwrap()[El::Late.idx()];
        assert!(timed[0].is_nan() && timed[1].is_nan(), "{pin} {timed:?}");
        let got = u.slew[v.0 as usize];
        assert!(
            got.iter().all(|x| x.is_finite() && *x > 0.0),
            "{pin} {got:?}"
        );
    }
    // The input transition of the port is the slew at the sink pin.
    let a = t.vertex("u_b/A").unwrap();
    assert!(
        (u.slew[a.0 as usize][0] - 20.0).abs() < 1.0,
        "{:?}",
        u.slew[a.0 as usize]
    );
    for sc in [crate::types::Scenario(7), crate::types::Scenario::WORST] {
        assert!(t.untimed_slews_ready(sc).is_err());
    }
}

/// The check of some nets reads the pins with no timer slew from their cone only: the slews it
/// finds equal those of the sweeps of the design, and a transition violation behind an input
/// with no input delay is on the nets of the subset. Mutation: let `LocalSlews::slew` return the
/// timer's slew for a pin with none, and the pins are NaN and the violation is gone.
#[test]
fn the_check_of_some_nets_finds_the_slews_of_untimed_pins_from_their_cone() {
    let snap = design_db_in(
        libs_edit(|_| {}),
        &[
            ("u_b", "INV", &[("A", "nt"), ("Y", "nt2")]),
            ("u_ff", "DFF", &[("D", "n0"), ("CK", "nt2"), ("Q", "nq")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
            ("tck", PortDir::Input, "nt"),
        ],
    )
    .snapshot();
    let sdc =
        "set_input_transition 20 [get_ports tck]\nset_max_transition 0.001 [current_design]\n";
    let mut t = timer_raw(&snap, sdc);
    let g = t.drc_ready(SC).unwrap();
    let full = g.design_rules(DrcNets::All);
    let tr: Vec<_> = full
        .records
        .iter()
        .filter(|r| r.class == DrcClass::Transition && r.edge.is_some())
        .collect();
    assert!(!tr.is_empty(), "the fixture has transition violations");
    let all = crate::prop::untimed::untimed_slews(&g.env(), &g.sv[0].vals, 1);
    let env = g.env();
    let local = crate::prop::untimed::LocalSlews::new(&env, &g.sv[0].vals);
    for pin in ["u_b/A", "u_b/Y", "u_ff/Q"] {
        let v = g.vertex(pin).unwrap().0 as usize;
        let (a, b) = (
            all.slew[v].map(f64::to_bits),
            local.slew(v).map(f64::to_bits),
        );
        assert_eq!(a, b, "{pin}");
    }
    let nets: Vec<u32> = (0..u32::try_from(g.graph.nets.driver.len()).unwrap()).collect();
    let part = g.design_rules_of(&nets);
    let key = |r: &DrcRecord| (r.net, r.class, r.edge, r.value.to_bits(), r.limit.to_bits());
    let want: Vec<_> = full.records.iter().map(key).collect();
    let got: Vec<_> = part.records.iter().map(key).collect();
    assert_eq!(got, want);
    // One pin read costs its cone, not the design.
    let one = crate::prop::untimed::LocalSlews::new(&env, &g.sv[0].vals);
    let _ = one.slew(g.vertex("u_b/Y").unwrap().0 as usize);
    assert!(one.evaluated() <= 3, "{}", one.evaluated());
}

/// A pin that no source and no enabled fan-in arc feeds (the input of a cell on a net with no
/// driver) is no start of the sweeps and stays NaN. With no sweep allowed, `unsettled` counts
/// the start pins, so a floating inverter adds its output pin (an enabled arc ends there) and
/// not its input. Mutation: let `fed` say yes for every pin, and the input is counted too.
#[test]
fn a_pin_with_no_source_and_no_arc_is_not_a_start_and_stays_nan() {
    let build = |floating: bool| {
        type CellDef<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);
        let mut cells: Vec<CellDef> = vec![
            ("u_b", "INV", &[("A", "nt"), ("Y", "nt2")]),
            ("u_ff", "DFF", &[("D", "n0"), ("CK", "nt2"), ("Q", "nq")]),
        ];
        if floating {
            cells.push(("u_fl", "INV", &[("A", "nfl"), ("Y", "nfl2")]));
        }
        design_db_in(
            libs_edit(|_| {}),
            &cells,
            &[
                ("clk", PortDir::Input, "n_clk"),
                ("din", PortDir::Input, "n0"),
                ("tck", PortDir::Input, "nt"),
            ],
        )
        .snapshot()
    };
    let starts = |snap: &Snapshot| {
        let mut t = timer_raw(snap, "set_input_transition 20 [get_ports tck]\n");
        t.forward_ready(&Job::new(None)).unwrap();
        crate::prop::untimed::untimed_slews_within(&t.env(), &t.sv[0].vals, 1, 0).unsettled
    };
    let (without, with) = (starts(&build(false)), starts(&build(true)));
    assert_eq!(with - without, 1, "{without} {with}");
    // After the sweeps the floating inverter has no slew at either pin: nothing feeds it.
    let snap = build(true);
    let mut t = timer_raw(&snap, "set_input_transition 20 [get_ports tck]\n");
    t.forward_ready(&Job::new(None)).unwrap();
    let u = t.untimed_slews_ready(SC).unwrap();
    for pin in ["u_fl/A", "u_fl/Y"] {
        let v = t.vertex(pin).unwrap();
        assert!(u.slew[v.0 as usize].iter().all(|x| x.is_nan()), "{pin}");
    }
    let b = t.vertex("u_b/A").unwrap();
    assert!(u.slew[b.0 as usize].iter().all(|x| x.is_finite()));
}

/// The sweeps over cut arcs (a ripple chain of registers and a ring of latches without a clock)
/// give the same report at 1, 8 and 16 threads and two grains.
#[test]
fn the_untimed_sweeps_are_bit_identical_at_1_8_16_threads() {
    let mut insts: Vec<Inst> = Vec::new();
    let pins = |p: &[(&str, &str)]| -> Vec<(String, String)> {
        p.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    };
    // A ripple chain of 12 registers clocked from `din` (no clock), each output also driving 3
    // inverters, and the latch ring of `latch_ring` enabled by the last output.
    let mut ck = "n0".to_owned();
    for i in 0..12 {
        let q = format!("q{i}");
        insts.push((
            format!("r{i}"),
            "DFF",
            pins(&[("D", "n0"), ("CK", &ck), ("Q", &q)]),
        ));
        for k in 0..3 {
            insts.push((
                format!("s{i}_{k}"),
                "INV",
                pins(&[("A", &q), ("Y", &format!("o{i}_{k}"))]),
            ));
        }
        ck = q;
    }
    for (l, d, q, i, y) in [
        ("l1", "d1", "p1", "i1", "d2"),
        ("l2", "d2", "p2", "i2", "d1"),
    ] {
        insts.push((l.to_owned(), "LAT", pins(&[("D", d), ("G", &ck), ("Q", q)])));
        insts.push((i.to_owned(), "INV", pins(&[("A", q), ("Y", y)])));
    }
    let snap = snap_of(libs_edit(|_| {}), &insts);
    let run = |threads: usize, grain: i64| {
        let k = crate::knobs::TimingKnobs { grain, ..knobs() };
        craft_kernel::run_at(threads, || {
            let mut t = Timer::with_source(
                Box::new(NetlistSource::new(&snap).unwrap()),
                &craft_db::DesignPlacement::new(&snap),
                &mut crate::para::Estimator::new(),
                snap.design.libs.as_deref().unwrap(),
                &parse(&format!(
                    "{HEAD}set_input_transition 20 [get_ports din]\n\
                     set_max_transition 0.5 [current_design]\n"
                )),
                &k,
                &WireKnobs::default(),
                None,
                &Job::new(None),
            )
            .unwrap()
            .0;
            t.drc_ready(crate::types::Scenario(0))
                .unwrap()
                .design_rules(DrcNets::All)
        })
        .unwrap()
    };
    let one = run(1, 1);
    assert_eq!((one.no_slew, one.untimed_unsettled), (0, 0));
    assert!(one.untimed_slew > 50, "{}", one.untimed_slew);
    for threads in [8, 16] {
        assert_eq!(run(threads, 1), one, "{threads} threads");
        assert_eq!(run(threads, 1024), one, "{threads} threads, wide grain");
    }
}

/// The stage estimate of an input port is the drive the check gives the port: with a driving
/// cell its arc at the input slew of the constraints and the load of the stage, with
/// `set_input_transition` that slew whatever the load, and with neither no slew (0).
#[test]
fn the_stage_estimate_of_an_input_port_is_the_slew_the_check_gives_it() {
    let insts: Vec<Inst> = (0..4)
        .map(|i| inv(&format!("s{i}"), "n0", &format!("o{i}")))
        .collect();
    let snap = snap_of(libs_edit(|_| {}), &insts);
    let din = (0..snap.design.ports.len())
        .find(|&i| {
            craft_core::names::NameLookup::name(&snap.design, *snap.design.ports.name.get(i))
                == "din"
        })
        .map(craft_core::id::PortId::new)
        .unwrap();
    let est = |sdc: &str, sinks: usize| {
        let mut t = timer_raw(
            &snap,
            &format!("{sdc}set_max_transition 0.000001 [current_design]\n"),
        );
        let r = t
            .drc_ready(crate::types::Scenario(0))
            .unwrap()
            .design_rules(DrcNets::All);
        let rec = of(&r, DrcClass::Transition)
            .into_iter()
            .find(|x| t.name(x.vertex) == "din")
            .map(|x| x.value);
        let n = (0..t.net_count())
            .find(|&n| t.net_driver(n).is_some_and(|v| t.name(v) == "din"))
            .unwrap();
        let ns = t
            .net_stage(n, &craft_db::DesignPlacement::new(&snap))
            .unwrap();
        assert_eq!(ns.sink_ports, vec![None; 4]);
        let e = t
            .port_stage_estimate(
                crate::types::Scenario(0),
                din,
                ns.at.unwrap_or_default(),
                &ns.sinks[..sinks],
                true,
            )
            .unwrap()
            .unwrap();
        (rec, e)
    };
    // A driving cell: the worst edge of the check at the port, and less with fewer sinks.
    let (check, all) = est(DRIVE, 4);
    assert_eq!(all.worst_slew_ps.to_bits(), check.unwrap().to_bits());
    assert_eq!(all.load_ff, 8.0);
    assert!(all.delay_ps > 0.0);
    let (_, one) = est(DRIVE, 1);
    assert!(one.worst_slew_ps < all.worst_slew_ps, "{one:?} {all:?}");
    // An input transition: the slew of the worse edge, whatever the load, and no delay.
    let tr = "set_input_transition -rise 20 [get_ports din]\n\
              set_input_transition -fall 30 [get_ports din]\n";
    let (check, all) = est(tr, 4);
    assert_eq!(check, Some(30.0));
    assert_eq!((all.worst_slew_ps, all.delay_ps), (30.0, 0.0));
    assert_eq!(est(tr, 1).1.worst_slew_ps, 30.0);
    // Neither: no slew of the port, so nothing above the limit there either.
    let (check, none) = est("", 4);
    assert_eq!(check, None);
    assert_eq!((none.worst_slew_ps, none.load_ff), (0.0, 8.0));
}

/// The old redirect: a loop over every net of the graph. The reference of the differential test.
fn redirect_by_nets(t: &Timer) -> std::collections::BTreeMap<u32, Vec<(u64, u32)>> {
    let ix = t.drc_index();
    let g = &t.graph;
    let mut out: std::collections::BTreeMap<u32, Vec<(u64, u32)>> =
        std::collections::BTreeMap::default();
    for n in 0..g.nets.driver.len() {
        let d = g.nets.driver[n];
        if d == crate::graph::NONE {
            continue;
        }
        for &s in g.nets.sinks.row(n) {
            for l in ix.pin.get(&crate::types::VertexId(s)).into_iter().flatten() {
                if l.class != DrcClass::Transition {
                    out.entry(d).or_default().push((l.value.to_bits(), s));
                }
            }
        }
    }
    out
}

#[test]
fn the_limit_of_a_sink_pin_goes_to_the_driver_as_the_net_walk_gave_it() {
    let snap = fanout(libs_edit(|_| {}), 4);
    let sdc = "set_max_capacitance 3 [get_pins s1/A]\n\
               set_max_fanout 2 [get_pins s2/A]\n\
               set_max_transition 5 [get_pins s3/A]\n\
               set_max_capacitance 4 [get_pins g0/Y]\n";
    let t = timer_of(&snap, sdc);
    let ix = t.drc_index();
    let want = redirect_by_nets(&t);
    let g0y = t.vertex("g0/Y").unwrap();
    // Two moved limits (cap on s1/A, fanout on s2/A); the transition limit stays on its pin.
    assert_eq!(want.len(), 1);
    assert_eq!(ix.sinks.len(), 1);
    let got: Vec<(u64, u32)> = ix.sinks[&g0y]
        .iter()
        .map(|l| (l.value.to_bits(), 0))
        .collect();
    let mut a: Vec<u64> = got.iter().map(|x| x.0).collect();
    let mut b: Vec<u64> = want[&g0y.0].iter().map(|x| x.0).collect();
    a.sort_unstable();
    b.sort_unstable();
    assert_eq!(a, b);
    assert_eq!(a, [2.0f64.to_bits(), 3.0f64.to_bits()]);
}

/// The index costs the pins that have a limit, whatever the size of the design.
#[test]
fn the_index_visits_the_limited_pins_not_the_nets() {
    let sdc = "set_max_capacitance 3 [get_pins s1/A]\n\
               set_max_fanout 2 [get_pins s0/A]\n";
    let small = timer_of(&fanout(libs_edit(|_| {}), 4), sdc);
    let large = timer_of(&fanout(libs_edit(|_| {}), 200), sdc);
    assert!(large.graph.nets.driver.len() > 100 + small.graph.nets.driver.len());
    assert_eq!(small.drc_index().visited(), 2);
    assert_eq!(large.drc_index().visited(), 2);
    // No pin limits: nothing visited.
    assert_eq!(
        timer_of(&fanout(libs_edit(|_| {}), 200), "")
            .drc_index()
            .visited(),
        0
    );
}

/// The check of some nets only gives the violations of the full check that lie on those nets,
/// with the same values, and nothing for a net without a violation.
#[test]
fn the_check_of_some_nets_is_the_full_check_filtered_to_them() {
    let snap = fanout(libs_edit(|_| {}), 3);
    let sdc = "set_max_capacitance 0.001 [current_design]\nset_max_fanout 1 [current_design]\n";
    let mut t = timer_of(&snap, sdc);
    let g = t.drc_ready(crate::types::Scenario(0)).unwrap();
    let full = g.design_rules(DrcNets::All);
    assert!(
        full.records.len() >= 2,
        "the fixture has violations on more than one net: {:?}",
        full.records
    );
    let key = |r: &DrcRecord| (r.net, r.class, r.value.to_bits(), r.limit.to_bits());
    let nets: Vec<u32> = (0..6).collect();
    let mut seen = 0;
    for subset in [vec![nets[0]], nets.clone(), nets[2..5].to_vec(), Vec::new()] {
        let part = g.design_rules_of(&subset);
        let want: Vec<_> = full
            .records
            .iter()
            .filter(|r| subset.contains(&r.net))
            .map(key)
            .collect();
        let got: Vec<_> = part.records.iter().map(key).collect();
        assert_eq!(got, want, "nets {subset:?}");
        seen += want.len();
    }
    assert!(seen >= 2, "the subsets hold violations");
}

#[test]
fn pin_transition_limit_matches_sink_min_transition_with_margin() {
    let snap = fanout(libs_edit(|_| {}), 2);
    let mut t = timer_of(&snap, "set_max_transition 100 [get_pins s0/A]");
    let s0 = t.vertex("s0/A").unwrap();
    let base = {
        let g = t.drc_ready(crate::types::Scenario(0)).unwrap();
        let ix = g.drc_index();
        g.pin_transition_limit(&ix, s0).unwrap()
    };
    assert!((base - 100.0).abs() < 1e-9);
    t.set_limit_margin(crate::drc::LimitMargin::of_percent(20.0, 0.0));
    let g = t.drc_ready(crate::types::Scenario(0)).unwrap();
    let ix = g.drc_index();
    let margined = g.pin_transition_limit(&ix, s0).unwrap();
    assert!((margined - 80.0).abs() < 1e-9);
    let net = g.vertex_net(s0).unwrap();
    let nl = g.net_limits(&ix, net).unwrap();
    let sink = nl.sinks.iter().find(|s| s.vertex == s0).unwrap();
    assert_eq!(sink.min_transition(), Some(margined));
}
