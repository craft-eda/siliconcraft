//! Tests of the design-rule check on the hand library of `timer_tests`: an inverter has an
//! input capacitance of 2 fF. Limits are set through the library (`libs_edit`) and the SDC.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "hand values and short names in numeric tests"
)]

use sc_api::diag::Diagnostic;
use sc_db::library::Library;
use sc_db::{LibSet, PortDir, Snapshot};
use sc_kernel::Job;

use crate::codes::{
    DRC_CAPACITANCE, DRC_CLOCK_SKIPPED, DRC_FANOUT, DRC_IDEAL_SKIPPED, DRC_NO_FANOUT_LIMIT,
    DRC_TRANSITION,
};
use crate::cons::DrcClass;
use crate::drc::{DrcNets, DrcRecord, DrcReport, LimitSource};
use crate::knobs::{HfnKnobs, WireKnobs};
use crate::source::netlist::NetlistSource;
use crate::timer::Timer;
use crate::timer::tests::{HEAD, SC, design_db_in, knobs, libs_edit, parse, reg_to_reg};
use crate::types::Rf;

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

fn timer_of(snap: &Snapshot, sdc: &str, h: &HfnKnobs) -> Timer {
    Timer::with_source(
        Box::new(NetlistSource::new(snap).unwrap()),
        &sc_db::DesignPlacement::new(snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}{IO}{sdc}")),
        &knobs(),
        &WireKnobs::default(),
        h,
        &Job::new(None),
    )
    .unwrap()
    .0
}

fn off() -> HfnKnobs {
    HfnKnobs {
        threshold: 1000,
        pin_cap: 0.0,
        mode: "off".to_owned(),
    }
}

fn check(snap: &Snapshot, sdc: &str) -> (Timer, DrcReport) {
    let mut t = timer_of(snap, sdc, &off());
    let r = t.design_rules(DrcNets::All).unwrap();
    (t, r)
}

fn limit_pins(f: impl FnOnce(&mut Library)) -> LibSet {
    libs_edit(f)
}

fn inv_pin<'a>(l: &'a mut Library, pin: &str) -> &'a mut sc_db::library::MasterPin {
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

fn diag(d: &[Diagnostic], code: &sc_api::diag::Code) -> Diagnostic {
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
    let mut t = timer_of(&snap, &format!("{base}{limit}"), &off());
    let r = t.design_rules(DrcNets::Clock).unwrap();
    let c = of(&r, DrcClass::Capacitance);
    assert_eq!(names(&t, &c), ["clk"]);
    assert_eq!(c[0].source, LimitSource::SdcClock);
    assert_eq!(c[0].limit, 1.0);
    // The same limit on the data path: the nets that data launched by the clock drives.
    let mut t = timer_of(
        &snap,
        &format!("{base}set_max_capacitance -data_path 1 [get_clocks clk]\n"),
        &off(),
    );
    let r = t.design_rules(DrcNets::All).unwrap();
    let c = of(&r, DrcClass::Capacitance);
    let n = names(&t, &c);
    assert!(!n.contains(&"clk".to_owned()), "{n:?}");
    assert!(n.contains(&"u_ff1/Q".to_owned()), "{n:?}");
    assert!(c.iter().all(|x| x.source == LimitSource::SdcClock));
    // Without either option the limit is for both.
    let mut t = timer_of(
        &snap,
        &format!("{base}set_max_capacitance 1 [get_clocks clk]\n"),
        &off(),
    );
    let r = t.design_rules(DrcNets::All).unwrap();
    let n = names(&t, &of(&r, DrcClass::Capacitance));
    assert!(
        n.contains(&"u_ff1/Q".to_owned()) && !n.contains(&"clk".to_owned()),
        "{n:?}"
    );
    let r = t.design_rules(DrcNets::Clock).unwrap();
    assert_eq!(names(&t, &of(&r, DrcClass::Capacitance)), ["clk"]);
}

#[test]
fn clock_nets_only_leaves_the_data_nets_out() {
    let snap = reg_to_reg("DFF");
    let sdc =
        "set_input_delay 0 -clock clk [get_ports din]\nset_max_capacitance 1 [current_design]\n";
    let mut t = timer_of(&snap, sdc, &off());
    let all = t.design_rules(DrcNets::All).unwrap();
    let clk = t.design_rules(DrcNets::Clock).unwrap();
    assert!(all.records.len() > 1);
    assert!(!names(&t, &all.records.iter().collect::<Vec<_>>()).contains(&"clk".to_owned()));
    assert_eq!(all.clock_nets, 1);
    assert_eq!(names(&t, &clk.records.iter().collect::<Vec<_>>()), ["clk"]);
}

#[test]
fn a_capped_net_is_checked_with_its_real_load() {
    let snap = fanout(libs_edit(|_| {}), 6);
    let sdc = "set_max_capacitance 10 [current_design]\n";
    let cap = HfnKnobs {
        threshold: 4,
        pin_cap: 1.0,
        mode: "cap".to_owned(),
    };
    // A timer with the cap on refuses; the command builds it with the cap off, where the
    // net has its real load of 12 fF and not the 4 fF of the cap.
    let mut t = timer_of(&snap, sdc, &cap);
    assert_eq!(
        t.design_rules(DrcNets::All).unwrap_err().code().as_str(),
        "TIM0717"
    );
    // The same report as with the cap off.
    let (_, r_off) = check(&snap, sdc);
    assert_eq!(r_off.records.len(), 1);
    assert_eq!(r_off.records[0].value, 12.0);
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
            &sc_db::DesignPlacement::new(&snap),
            &mut crate::para::Estimator::new(),
            snap.design.libs.as_deref().unwrap(),
            &parse(&format!("{HEAD}{IO}{sdc}")),
            &k,
            &WireKnobs::default(),
            &off(),
            &Job::new(None),
        )
        .unwrap()
        .0;
        assert_eq!(t.design_rules(DrcNets::All).unwrap(), a, "grain {grain}");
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
        &sc_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!(
            "create_clock -name clk -period 1 [get_ports clk]\n{sdc}"
        )),
        &knobs(),
        &WireKnobs::default(),
        &off(),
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
        &sc_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}set_max_fanout 3 [get_pins nope/Y]\n")),
        &knobs(),
        &WireKnobs::default(),
        &off(),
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
    let run = |threads: usize, grain: i64| {
        let k = crate::knobs::TimingKnobs { grain, ..knobs() };
        sc_kernel::run_at(threads, || {
            let mut t = Timer::with_source(
                Box::new(NetlistSource::new(&snap).unwrap()),
                &sc_db::DesignPlacement::new(&snap),
                &mut crate::para::Estimator::new(),
                snap.design.libs.as_deref().unwrap(),
                &parse(&format!("{HEAD}{IO}{sdc}")),
                &k,
                &WireKnobs::default(),
                &off(),
                &Job::new(None),
            )
            .unwrap()
            .0;
            t.design_rules(DrcNets::All).unwrap()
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
        &sc_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}set_max_transition 1 top\n")),
        &knobs(),
        &WireKnobs::default(),
        &off(),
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
fn a_pin_no_launch_reaches_has_no_slew_and_is_counted() {
    // `din` has no input delay: nothing starts a slew there or behind it.
    let snap = fanout(libs_edit(|_| {}), 2);
    let mut t = Timer::with_source(
        Box::new(NetlistSource::new(&snap).unwrap()),
        &sc_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(&format!("{HEAD}set_max_transition 1 [current_design]\n")),
        &knobs(),
        &WireKnobs::default(),
        &off(),
        &Job::new(None),
    )
    .unwrap()
    .0;
    let r = t.design_rules(DrcNets::All).unwrap();
    assert!(of(&r, DrcClass::Transition).is_empty());
    assert_eq!(r.checked[0], 0);
    assert!(r.no_slew >= 6, "{}", r.no_slew);
    let d = t.drc_diagnostics(&r);
    let m = diag(&d, &crate::codes::DRC_NO_SLEW).message;
    assert!(
        m.starts_with(&format!("{} pins with a transition limit", r.no_slew)),
        "{m}"
    );
}

#[test]
fn a_timer_with_the_cap_on_is_refused() {
    let snap = fanout(libs_edit(|_| {}), 6);
    let cap = HfnKnobs {
        threshold: 4,
        pin_cap: 1.0,
        mode: "cap".to_owned(),
    };
    let mut t = timer_of(&snap, "", &cap);
    let e = t.design_rules(DrcNets::All).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0717");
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
    let mut t = timer_of(&snap, sdc, &off());
    let r = t.design_rules(DrcNets::All).unwrap();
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
