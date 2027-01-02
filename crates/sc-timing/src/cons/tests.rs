//! Tests of constraint resolution: SDC text through `sc_io::sdc::read` into a small design.

#![allow(
    clippy::many_single_char_names,
    reason = "short names for ports and nets in resolution tests"
)]

use craft_api::diag::{Diagnostic, Location, Severity};
use craft_db::constraints::{Cmd, Constraint, Constraints, MinMax, SenseKind, SrcSpan, Unit};
use craft_db::{LibSet, MasterRef, PortDir};
use craft_kernel::Job;

use super::{
    ClockCx, ClockSources, InputNets, IssueKind, Resolved, SenseRec, Target, clock_sources,
    lookup_budget, pin_kinds, resolve,
};
use crate::codes::{
    CLOCK_FILTER_DEFINES, CLOCK_NO_WAVEFORM, CLOCK_TWICE, CONNECTIVITY_REQUIRED,
    CONSTRAINT_UNRESOLVED, DECLARED_MISSING_DROPPED, DECLARED_MISSING_DROPPED_NO_TIMING,
    DECLARED_MISSING_DROPS, DECLARED_MISSING_POINTS, DECLARED_MISSING_SOURCES, DRIVE_NO_SLEW,
    DRIVING_CELL_UNKNOWN, DRIVING_PIN_UNCLEAR, EXC_THROUGH_EDGES, FILTER_ATTRIBUTE, FILTER_DEPTH,
    FILTER_SYNTAX, GATING_CHECK_NONE, GROUPS_ALLOW_PATHS, GROUPS_SINGLE, INVARIANT,
    KIND_UNSUPPORTED, LIB_PIN_UNKNOWN, LIBS_REQUIRED, LOAD_NOT_PIN, LOAD_OF_OUTSIDE_LOAD,
    LOOKUP_BUDGET, NAME_AMBIGUOUS, NAME_READ_AS_PATTERN, OPTIONS_CONTRADICT, PIN_CONSTANT,
    PIN_LATE, PIN_NOT_KEPT, PORT_DIRECTION, PORT_NO_LOAD, PORT_NO_SLEW, QUERY_DECLARED_MISSING,
    QUERY_EMPTY, QUERY_FLAG, REGISTER_NO_LIB_CELL, UNIT_NAME, UNITS_CONFLICT, UNITS_FROM_LIBRARY,
    UNITS_UNKNOWN, WRONG_KIND,
};
use crate::delay::testlib::{a_y, library, master, set};
use crate::graph::Graph;
use crate::source::netlist::NetlistSource;
use crate::source::{ObjRef, TimingSource};
use crate::testdb::{Fixture, leaf, libs, packed};
use crate::types::{ClockId, El, Rf, VertexId};

/// Units of 1 ps and 1 fF, so that numbers read as they are written.
const U: &str = "set_units -time ps -capacitance fF\n";

/// `top` with the input ports `i` (net `a`) and `clk` (net `clkn`), the output port `o` (net
/// `b`) and an instance `u1` of the module `sub` with an inverter `g` from `a` to `b`.
fn design() -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let n = t.add_net(craft_db::ROOT_SCOPE, "n", sub).unwrap();
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
        let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        let q = t.add_port(sub, "q", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        t.connect_port(q, Some(m)).unwrap();
        leaf(t, sub, "g", inv, &[("A", n), ("Y", m)]);
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
        let b = t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap();
        let clkn = t.add_net(craft_db::ROOT_SCOPE, "clkn", top).unwrap();
        let i = t.add_port(top, "i", None, PortDir::Input).unwrap();
        let clk = t.add_port(top, "clk", None, PortDir::Input).unwrap();
        let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
        t.connect_port(i, Some(a)).unwrap();
        t.connect_port(clk, Some(clkn)).unwrap();
        t.connect_port(o, Some(b)).unwrap();
        let u1 = t
            .add_inst(craft_db::ROOT_SCOPE, "u1", top, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("p", a), ("q", b)] {
            let pin = t.add_pin(u1, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    });
    fx
}

/// The constraints of the files, as `Txn::add_constraints` would store them.
fn parse(files: &[(&str, &str)]) -> Constraints {
    let mut c = Constraints::default();
    for (i, (name, text)) in files.iter().enumerate() {
        let (cmds, _) = sc_io::sdc::read(text.as_bytes(), name)
            .unwrap_or_else(|d| panic!("{name} does not read: {d:?}"));
        c.files.push((*name).to_owned());
        for mut k in cmds {
            k.file = u32::try_from(i).unwrap();
            c.cmds.push(k);
        }
    }
    c
}

/// What the clock network pass needs, for tests that call `resolve` themselves.
fn clk_of<'a>(src: &'a NetlistSource, kinds: &'a [crate::source::PinKind]) -> ClockCx<'a> {
    ClockCx {
        names: src.names(),
        kinds,
        topo: None,
    }
}

type Out = Result<(Resolved, Vec<Diagnostic>), Vec<Diagnostic>>;

fn run_with(fx: &Fixture, cons: &Constraints, libs: Option<&LibSet>) -> Out {
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: Some(&input),
    };
    resolve(cons, src.objects(), &g, &lib, libs, clk)
}

/// Resolves SDC `text` in the library set of the design.
fn run(fx: &Fixture, text: &str) -> Out {
    let libs = fx.snap().design.libs.clone();
    run_with(fx, &parse(&[("t.sdc", text)]), libs.as_deref())
}

fn ok(out: Out) -> (Resolved, Vec<Diagnostic>) {
    out.unwrap_or_else(|d| panic!("resolution failed: {d:#?}"))
}

fn err(out: Out) -> Vec<Diagnostic> {
    match out {
        Ok((_, d)) => panic!("resolution passed with {d:#?}"),
        // The notes that ride along with the errors are checked where they matter.
        Err(d) => d
            .into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect(),
    }
}

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

fn only(d: &[Diagnostic], code: &str) -> Diagnostic {
    let hits: Vec<_> = d.iter().filter(|d| d.code().as_str() == code).collect();
    assert_eq!(hits.len(), 1, "{code} in {d:#?}");
    hits[0].clone()
}

/// The vertex of the pin or port named `name`.
fn vertex(fx: &Fixture, name: &str) -> VertexId {
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let pin = g
        .vertex_src
        .iter()
        .copied()
        .find(|&p| src.names().pin(p) == name)
        .unwrap_or_else(|| panic!("no pin {name}"));
    VertexId(g.vertex(pin).unwrap())
}

fn span_text<'a>(src: &'a str, d: &Diagnostic) -> &'a str {
    match &d.locations[..] {
        [Location::Span { start, end, .. }] => {
            &src[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)]
        }
        other => panic!("expected one span, got {other:?}"),
    }
}

const CLK: &str = "create_clock -name clk -period 10 -waveform {0 5} [get_ports clk]\n";

#[test]
fn query_resolving_to_nothing_is_tim0201() {
    let fx = design();
    let text = format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports nope]\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
    // The span is the query of the file.
    let (cmds, _) = sc_io::sdc::read(text.as_bytes(), "t.sdc").unwrap();
    let Cmd::SetIoDelay { ports, .. } = &cmds[2].cmd else {
        panic!("not an I/O delay: {:?}", cmds[2].cmd);
    };
    let craft_db::constraints::ObjSpec::Query(q) = &ports[0] else {
        panic!("not a query");
    };
    let Location::Span { start, end, .. } = d[0].locations[0] else {
        panic!("no span");
    };
    assert_eq!((start, end), (q.at.start.into(), q.at.end.into()));
    assert!(span_text(&text, &d[0]).contains("get_ports nope"));
    assert!(d[0].message.contains("`nope`"), "{}", d[0].message);
}

#[test]
fn bare_name_that_is_nothing_is_tim0201() {
    let fx = design();
    let text = format!("{U}{CLK}set_input_delay 1 -clock nope i\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
    assert_eq!(span_text(&text, &d[0]), "nope");
}

#[test]
fn every_pattern_of_a_query_must_match() {
    let fx = design();
    let text = format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports {{i nope}}]\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
    assert!(d[0].message.contains("`nope`"), "{}", d[0].message);
}

#[test]
fn regexp_is_tim0202() {
    let fx = design();
    for flag in ["-regexp", "-nocase"] {
        let text = format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports {flag} {{i}}]\n");
        let d = err(run(&fx, &text));
        assert_eq!(codes(&d), [QUERY_FLAG.as_str()], "{flag}");
        assert!(d[0].message.contains(flag), "{}", d[0].message);
        assert!(span_text(&text, &d[0]).contains("get_ports"));
    }
}

#[test]
fn bare_name_port_and_clock_is_tim0204() {
    let fx = design();
    // `clk` is the port and the clock.
    let text = format!("{U}{CLK}set_clock_uncertainty 1 clk\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [NAME_AMBIGUOUS.as_str()]);
    assert!(
        d[0].message.contains("both a clock and a port"),
        "{}",
        d[0].message
    );
    assert_eq!(span_text(&text, &d[0]), "clk");
    // The queries say which is meant.
    let text = format!("{U}{CLK}set_clock_uncertainty 1 [get_clocks clk]\n");
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(r.uncertainty.simple.len(), 1);
    assert_eq!(r.uncertainty.simple[0].target, Target::Clock(ClockId(0)));
    let text = format!("{U}{CLK}set_clock_uncertainty 1 [get_ports clk]\n");
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(
        r.uncertainty.simple[0].target,
        Target::Pin(vertex(&fx, "clk"))
    );
}

fn sources_of(r: &Resolved) -> Vec<VertexId> {
    r.clocks[0].sources.clone()
}

#[test]
fn star_matches_across_levels_as_text() {
    let fx = design();
    // `u1*` is plain text against the flat name `u1/g/A`: it spans the levels.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins u1*]\n"),
    ));
    // It also matches the pins `u1/p` and `u1/q` of the instance `u1`, which are the nets `a`
    // and `b`. The clock enters at the pins across the border of the instance: the sink inside
    // for the input pin (`u1/g/A`, not the port `i` that drives the net) and the sink outside
    // for the output pin (the port `o`, not the pin `u1/g/Y` that drives it, which the pattern
    // names itself).
    assert_eq!(
        sources_of(&r),
        [
            vertex(&fx, "o"),
            vertex(&fx, "u1/g/A"),
            vertex(&fx, "u1/g/Y")
        ]
    );
    // A pattern that is not a prefix of the flat name matches nothing, however it would read
    // level by level.
    let text = format!("{U}create_clock -name c -period 10 [get_pins g/*]\n");
    assert_eq!(codes(&err(run(&fx, &text))), [QUERY_EMPTY.as_str()]);
    // `?` is one character, and it does not stop at `/` either.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins u1?g?A]\n"),
    ));
    assert_eq!(sources_of(&r), [vertex(&fx, "u1/g/A")]);
}

#[test]
fn hierarchical_flag_matches_any_level() {
    let fx = design();
    // Without the flag `A` is the full name, which no pin has.
    let text = format!("{U}create_clock -name c -period 10 [get_pins A]\n");
    assert_eq!(codes(&err(run(&fx, &text))), [QUERY_EMPTY.as_str()]);
    // With it, the last level of `u1/g/A` is `A`.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins -hierarchical A]\n"),
    ));
    assert_eq!(sources_of(&r), [vertex(&fx, "u1/g/A")]);
    // The pattern is matched against the last level only: `u1*` is not a last level.
    let text = format!("{U}create_clock -name c -period 10 [get_pins -hierarchical u1*]\n");
    assert_eq!(codes(&err(run(&fx, &text))), [QUERY_EMPTY.as_str()]);
    // A wildcard works on the last level.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins -hierarchical ?]\n"),
    ));
    assert_eq!(
        sources_of(&r),
        [vertex(&fx, "u1/g/A"), vertex(&fx, "u1/g/Y")]
    );
}

#[test]
fn a_joined_net_is_found_by_any_member_name_and_reported_once() {
    let fx = design();
    // Nets `a` and `u1/n` are one net, named after the shallowest member, `a`, whichever
    // member the pattern names.
    for pat in ["u1/n", "a", "-hierarchical n", "{*/n}", "-hierarchical a"] {
        let text = format!("{U}set_load 1 [get_nets {pat}]\n");
        let d = err(run(&fx, &text));
        assert_eq!(codes(&d), [LOAD_NOT_PIN.as_str()], "{pat}");
        assert!(d[0].message.contains("net `a`"), "{pat}: {}", d[0].message);
    }
    // All nets of the design once each, whatever the number of members.
    let d = err(run(&fx, &format!("{U}set_load 1 [get_nets *]\n")));
    let mut names: Vec<_> = d
        .iter()
        .map(|d| d.message.split('`').nth(1).unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["a", "b", "clkn"]);
}

#[test]
fn virtual_clock_has_no_sources() {
    let fx = design();
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name v -period 4 -waveform {{1 3}}\n"),
    ));
    assert_eq!(r.clocks.len(), 1);
    assert_eq!(r.clocks[0].name, "v");
    assert_eq!(r.clocks[0].sources, Vec::<VertexId>::new());
    assert_eq!(r.clock_sources, []);
    assert_eq!(r.clocks[0].period.to_bits(), 4.0_f64.to_bits());
    assert_eq!(r.clocks[0].edges, [1.0, 3.0]);
}

#[test]
fn real_clock_has_sources_and_ids_follow_command_order() {
    let fx = design();
    let text = format!(
        "{U}create_clock -name b -period 4 -waveform {{0 2}} [get_ports clk]\n\
         create_clock -name a -period 8 -waveform {{0 4}} -add [get_ports clk]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    let clk = vertex(&fx, "clk");
    assert_eq!(r.clocks[0].name, "b");
    assert_eq!(r.clocks[1].name, "a");
    assert_eq!(r.clock_sources, [(clk, ClockId(0)), (clk, ClockId(1))]);
}

#[test]
fn clock_twice_is_tim0214() {
    let fx = design();
    let text = format!("{U}{CLK}create_clock -name clk -period 20 -waveform {{0 10}}\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [CLOCK_TWICE.as_str()]);
    assert!(d[0].message.contains("`clk`"));
    // A second clock on the same source without -add.
    let text =
        format!("{U}{CLK}create_clock -name other -period 20 -waveform {{0 10}} [get_ports clk]\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [CLOCK_TWICE.as_str()]);
    assert!(d[0].message.contains("`other`") && d[0].message.contains("`clk`"));
}

#[test]
fn clock_without_waveform_gets_half_period_with_a_note() {
    let fx = design();
    let (r, d) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_ports clk]\n"),
    ));
    assert_eq!(r.clocks[0].edges, [0.0, 5.0]);
    let n = only(&d, CLOCK_NO_WAVEFORM.as_str());
    assert_eq!(n.severity(), Severity::Note);
    assert!(n.message.contains("`c`"));
}

#[test]
fn set_units_ns_converts_to_ps() {
    let fx = design();
    let text = "set_units -time ns -capacitance pF\n\
                create_clock -name clk -period 2 -waveform {0.5 1.5} [get_ports clk]\n\
                set_input_delay 0.25 -clock clk [get_ports i]\n\
                set_load 0.5 [get_ports o]\n";
    let (r, d) = ok(run(&fx, text));
    assert!(!codes(&d).contains(&UNITS_FROM_LIBRARY.as_str()), "{d:?}");
    assert_eq!(r.clocks[0].period.to_bits(), 2000.0_f64.to_bits());
    assert_eq!(r.clocks[0].edges, [500.0, 1500.0]);
    assert!(
        r.io_delays
            .iter()
            .all(|x| x.value.to_bits() == 250.0_f64.to_bits())
    );
    assert_eq!(r.io_delays.len(), 4);
    assert_eq!(r.out_load, [(vertex(&fx, "o"), [500.0, 500.0])]);
}

#[test]
fn units_apply_to_the_file_they_are_in() {
    let fx = design();
    let a =
        "set_units -time ns -capacitance pF\ncreate_clock -name a -period 1 -waveform {0 0.5}\n";
    let b =
        "set_units -time ps -capacitance fF\ncreate_clock -name b -period 1 -waveform {0 0.5}\n";
    let cons = parse(&[("a.sdc", a), ("b.sdc", b)]);
    let libs = fx.snap().design.libs.clone();
    let (r, _) = ok(run_with(&fx, &cons, libs.as_deref()));
    assert_eq!(r.clocks[0].period.to_bits(), 1000.0_f64.to_bits());
    assert_eq!(r.clocks[1].period.to_bits(), 1.0_f64.to_bits());
}

/// The test libraries with the given source units.
fn libs_with_units(time_ps: f64, cap_ff: f64) -> LibSet {
    let mut l = (*libs().libs[0].library).clone();
    l.source_units = Some(craft_db::library::SourceUnits { time_ps, cap_ff });
    set(vec![l])
}

#[test]
fn missing_units_take_library_units_tim0207() {
    let fx = design();
    let text = "create_clock -name clk -period 3 -waveform {0 1} [get_ports clk]\n\
                set_load 2 [get_ports o]\n";
    let libs = libs_with_units(1000.0, 1000.0);
    let (r, d) = ok(run_with(&fx, &parse(&[("t.sdc", text)]), Some(&libs)));
    assert_eq!(r.clocks[0].period.to_bits(), 3000.0_f64.to_bits());
    assert_eq!(r.out_load[0].1, [2000.0, 2000.0]);
    // One note per quantity and file, naming the file and the unit.
    let notes: Vec<_> = d
        .iter()
        .filter(|d| d.code().as_str() == UNITS_FROM_LIBRARY.as_str())
        .collect();
    assert_eq!(notes.len(), 2, "{d:#?}");
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(notes[0].message.contains("`t.sdc`") && notes[0].message.contains("time"));
    assert!(notes[0].message.contains("1000 ps"), "{}", notes[0].message);
    assert!(notes[1].message.contains("capacitance") && notes[1].message.contains("1000 fF"));
}

#[test]
fn libraries_disagree_on_units_is_tim0212() {
    let fx = design();
    let mut a = library(
        "liba",
        craft_db::library::DelayKind::Liberty,
        craft_db::library::Thresholds::default(),
        vec![master("AA", a_y(1.0), vec![])],
    );
    a.source_units = Some(craft_db::library::SourceUnits {
        time_ps: 1000.0,
        cap_ff: 1.0,
    });
    let mut b = a.clone();
    b.name = "libb".to_owned();
    b.masters[0].name = "BB".to_owned();
    b.source_units = Some(craft_db::library::SourceUnits {
        time_ps: 1.0,
        cap_ff: 1.0,
    });
    let libs = set(vec![a, b]);
    let text = "create_clock -name clk -period 3 [get_ports clk]\n";
    let d = err(run_with(&fx, &parse(&[("t.sdc", text)]), Some(&libs)));
    assert_eq!(codes(&d), [UNITS_UNKNOWN.as_str()]);
    let m = &d[0].message;
    assert!(m.contains("`liba`") && m.contains("`libb`"), "{m}");
    assert!(m.contains("1000 ps") && m.contains("1 ps"), "{m}");
    // The capacitance agrees, so a file that gives its time units resolves.
    let text = "set_units -time ps\ncreate_clock -name clk -period 3 -waveform {0 1} [get_ports clk]\n\
                set_load 2 [get_ports o]\n";
    let (r, _) = ok(run_with(&fx, &parse(&[("t.sdc", text)]), Some(&libs)));
    assert_eq!(r.out_load[0].1, [2.0, 2.0]);
}

#[test]
fn no_library_with_units_is_tim0212() {
    let fx = design();
    // The test libraries record no units.
    let text = "create_clock -name clk -period 3 [get_ports clk]\n";
    let d = err(run(&fx, text));
    assert_eq!(codes(&d), [UNITS_UNKNOWN.as_str()]);
    assert!(
        d[0].message.contains("no library records"),
        "{}",
        d[0].message
    );
    assert!(d[0].message.contains("`t.sdc`"));
    // No library set at all.
    let d = err(run_with(&fx, &parse(&[("t.sdc", text)]), None));
    assert_eq!(codes(&d), [UNITS_UNKNOWN.as_str()]);
}

#[test]
fn unknown_unit_name_is_tim0213() {
    let fx = design();
    let mut cons = Constraints::default();
    cons.files.push("t.sdc".to_owned());
    cons.cmds.push(Constraint {
        file: 0,
        at: SrcSpan { start: 0, end: 20 },
        cmd: Cmd::SetUnits {
            time: Some(Unit {
                multiplier: 1.0,
                unit: "fortnight".to_owned(),
            }),
            capacitance: None,
            resistance: None,
            voltage: None,
            current: None,
            power: None,
        },
    });
    let d = err(run_with(&fx, &cons, None));
    assert_eq!(codes(&d), [UNIT_NAME.as_str()]);
    assert!(d[0].message.contains("fortnight"));
}

fn delays(r: &Resolved) -> Vec<(El, Rf, u32, bool, f64)> {
    r.io_delays
        .iter()
        .map(|x| (x.el, x.rf, x.clock.0, x.clock_fall, x.value))
        .collect()
}

const TWO_CLOCKS: &str = "create_clock -name c0 -period 10 -waveform {0 5} [get_ports clk]\n\
                          create_clock -name c1 -period 20 -waveform {0 10}\n";

#[test]
fn input_delay_without_add_replaces() {
    let fx = design();
    let text = format!(
        "{U}{TWO_CLOCKS}set_input_delay 1 -clock c0 [get_ports i]\n\
         set_input_delay 2 -clock c1 -max -rise [get_ports i]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    // The second command replaces the late rise delay of c0 only; the other three stay.
    assert_eq!(
        delays(&r),
        [
            (El::Early, Rf::Rise, 0, false, 1.0),
            (El::Early, Rf::Fall, 0, false, 1.0),
            (El::Late, Rf::Rise, 1, false, 2.0),
            (El::Late, Rf::Fall, 0, false, 1.0),
        ]
    );
    assert!(r.io_delays.iter().all(|x| x.port == vertex(&fx, "i")));
}

#[test]
fn add_delay_keeps_both() {
    let fx = design();
    let text = format!(
        "{U}{TWO_CLOCKS}set_input_delay 1 -clock c0 [get_ports i]\n\
         set_input_delay 2 -clock c1 -max -rise -add_delay [get_ports i]\n\
         set_input_delay 3 -clock c0 -clock_fall -max -rise -add_delay [get_ports i]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(
        delays(&r),
        [
            (El::Early, Rf::Rise, 0, false, 1.0),
            (El::Early, Rf::Fall, 0, false, 1.0),
            (El::Late, Rf::Rise, 0, false, 1.0),
            (El::Late, Rf::Rise, 0, true, 3.0),
            (El::Late, Rf::Rise, 1, false, 2.0),
            (El::Late, Rf::Fall, 0, false, 1.0),
        ]
    );
    // The same clock and edge with -add_delay replaces that delay.
    let text = format!(
        "{U}{TWO_CLOCKS}set_input_delay 1 -clock c0 -max -rise [get_ports i]\n\
         set_input_delay 5 -clock c0 -max -rise -add_delay [get_ports i]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(delays(&r), [(El::Late, Rf::Rise, 0, false, 5.0)]);
}

#[test]
fn output_delay_is_kept_apart_from_input_delay() {
    let fx = design();
    let text = format!(
        "{U}{TWO_CLOCKS}set_output_delay 4 -clock c0 [get_ports o]\n\
         set_input_delay 1 -clock c0 [get_ports i]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(r.io_delays.len(), 8);
    let out: Vec<_> = r
        .io_delays
        .iter()
        .filter(|x| x.dir == craft_db::constraints::IoDir::Output)
        .collect();
    assert_eq!(out.len(), 4);
    assert!(
        out.iter()
            .all(|x| x.port == vertex(&fx, "o") && x.value.to_bits() == 4.0_f64.to_bits())
    );
}

#[test]
fn io_delay_on_the_wrong_direction_is_tim0220() {
    let fx = design();
    let text = format!("{U}{TWO_CLOCKS}set_input_delay 1 -clock c0 [get_ports o]\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [PORT_DIRECTION.as_str()]);
    assert!(d[0].message.contains("`o`") && d[0].message.contains("output port"));
}

#[test]
fn wrong_kind_is_tim0216() {
    let fx = design();
    let text = format!("{U}{TWO_CLOCKS}set_input_delay 1 -clock c0 [get_cells u1/g]\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [WRONG_KIND.as_str()]);
    assert!(d[0].message.contains("cells"), "{}", d[0].message);
}

#[test]
fn driving_cell_unknown_is_tim0205() {
    let fx = design();
    for (cmd, what) in [
        (
            "set_driving_cell -lib_cell NOPE [get_ports i]",
            "no library cell `NOPE`",
        ),
        (
            "set_driving_cell -lib_cell BUF -pin Z [get_ports i]",
            "no pin `Z`",
        ),
        (
            "set_driving_cell -lib_cell BUF -from_pin Y -pin Y [get_ports i]",
            "no arc from `Y` to `Y`",
        ),
        (
            "set_driving_cell -lib_cell BUF -library other [get_ports i]",
            "not in `other`",
        ),
    ] {
        let d = err(run(&fx, &format!("{U}{cmd}\n")));
        assert_eq!(codes(&d), [DRIVING_CELL_UNKNOWN.as_str()], "{cmd}");
        assert!(d[0].message.contains(what), "{cmd}: {}", d[0].message);
    }
    // No libraries at all.
    let d = err(run_with(
        &fx,
        &parse(&[(
            "t.sdc",
            &format!("{U}set_driving_cell -lib_cell BUF [get_ports i]\n"),
        )]),
        None,
    ));
    assert_eq!(codes(&d), [DRIVING_CELL_UNKNOWN.as_str()]);
}

#[test]
fn driving_cell_pin_not_determined_is_tim0218() {
    let fx = design();
    // The latch has arcs to Q from D and G.
    let d = err(run(
        &fx,
        &format!("{U}set_driving_cell -lib_cell LAT [get_ports i]\n"),
    ));
    assert_eq!(codes(&d), [DRIVING_PIN_UNCLEAR.as_str()]);
    assert!(d[0].message.contains("D, G"), "{}", d[0].message);
}

#[test]
fn driving_cell_without_an_arc_is_tim0205() {
    let fx = design();
    // The pad has the one output `Y` and no arc to it.
    let d = err(run(
        &fx,
        &format!("{U}set_driving_cell -lib_cell PAD [get_ports i]\n"),
    ));
    assert_eq!(codes(&d), [DRIVING_CELL_UNKNOWN.as_str()]);
    assert!(d[0].message.contains("no arc to `Y`"), "{}", d[0].message);
}

#[test]
fn driving_cell_wins_over_input_transition_on_the_same_port() {
    let fx = design();
    let i = vertex(&fx, "i");
    let drive = "set_driving_cell -lib_cell BUF -input_transition_rise 1 -input_transition_fall 1 -max -rise [get_ports i]\n";
    let slew = "set_input_transition 9 [get_ports i]\n";
    // Either order: the late rise edge comes from the cell, the other three from the slew.
    for text in [format!("{U}{slew}{drive}"), format!("{U}{drive}{slew}")] {
        let (r, _) = ok(run(&fx, &text));
        assert_eq!(r.port_drive.len(), 1);
        assert_eq!(
            (r.port_drive[0].rf, r.port_drive[0].el),
            (Rf::Rise, El::Late)
        );
        let of_i: Vec<_> = r
            .port_slew
            .iter()
            .filter(|s| s.port == i)
            .map(|s| (s.rf, s.el, s.value))
            .collect();
        assert_eq!(
            of_i,
            [
                (Rf::Rise, El::Early, 9.0),
                (Rf::Fall, El::Early, 9.0),
                (Rf::Fall, El::Late, 9.0),
            ]
        );
    }
}

#[test]
fn driving_cell_resolves_the_arc_and_notes_the_missing_slew() {
    let fx = design();
    let text =
        format!("{U}set_driving_cell -lib_cell BUF -input_transition_rise 12 [get_ports i]\n");
    let (r, d) = ok(run(&fx, &text));
    let buf = fx.cell("BUF");
    let i = vertex(&fx, "i");
    assert_eq!(r.port_drive.len(), 4);
    for p in &r.port_drive {
        assert_eq!(p.port, i);
        assert_eq!(p.cell, buf);
        // BUF has pins A and Y.
        assert_eq!((p.from_pin, p.to_pin), (0, 1));
        assert_eq!(p.in_slew, [12.0, 0.0]);
    }
    let n = only(&d, DRIVE_NO_SLEW.as_str());
    assert_eq!(n.severity(), Severity::Note);
    assert!(n.message.contains("for fall"), "{}", n.message);
    // The port with a driving cell has no default slew; the clock port has.
    assert!(r.port_slew.iter().all(|s| s.port == vertex(&fx, "clk")));
}

#[test]
fn no_input_transition_is_zero_with_tim0209() {
    let fx = design();
    let (r, d) = ok(run(
        &fx,
        &format!("{U}set_input_transition 7 -max -rise [get_ports i]\n"),
    ));
    // `i` has the late rise slew; its other three and all four of `clk` are 0.
    let of = |name: &str| -> Vec<(Rf, El, f64)> {
        let v = vertex(&fx, name);
        r.port_slew
            .iter()
            .filter(|s| s.port == v)
            .map(|s| (s.rf, s.el, s.value))
            .collect()
    };
    assert_eq!(
        of("i"),
        [
            (Rf::Rise, El::Early, 0.0),
            (Rf::Rise, El::Late, 7.0),
            (Rf::Fall, El::Early, 0.0),
            (Rf::Fall, El::Late, 0.0),
        ]
    );
    assert_eq!(of("clk").len(), 4);
    let n = only(&d, PORT_NO_SLEW.as_str());
    assert_eq!(n.severity(), Severity::Note);
    assert!(n.message.starts_with("2 input ports"), "{}", n.message);
    assert!(n.message.contains("clk") && n.message.contains('i'));
}

#[test]
fn constrained_inputs_have_no_tim0209() {
    let fx = design();
    let (_, d) = ok(run(
        &fx,
        &format!("{U}set_input_transition 7 [get_ports {{i clk}}]\n"),
    ));
    assert!(!codes(&d).contains(&PORT_NO_SLEW.as_str()), "{d:?}");
}

#[test]
fn output_without_load_is_zero_with_tim0210() {
    let fx = design();
    let (r, d) = ok(run(&fx, ""));
    assert_eq!(r.out_load, [(vertex(&fx, "o"), [0.0, 0.0])]);
    let n = only(&d, PORT_NO_LOAD.as_str());
    assert_eq!(n.severity(), Severity::Note);
    assert!(n.message.starts_with("1 output ports"), "{}", n.message);
    // A load on the minimum only leaves the maximum unset.
    let (r, d) = ok(run(&fx, &format!("{U}set_load 3 -min [get_ports o]\n")));
    assert_eq!(r.out_load[0].1, [3.0, 0.0]);
    assert!(codes(&d).contains(&PORT_NO_LOAD.as_str()));
    // A load for both: no note, and a later command replaces the value.
    let (r, d) = ok(run(
        &fx,
        &format!("{U}set_load 3 [get_ports o]\nset_load 4 -pin_load [get_ports o]\n"),
    ));
    assert_eq!(r.out_load[0].1, [4.0, 4.0]);
    assert!(!codes(&d).contains(&PORT_NO_LOAD.as_str()), "{d:?}");
}

#[test]
fn set_load_on_net_is_tim0211() {
    let fx = design();
    let text = format!("{U}set_load 3 [get_nets u1/m]\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [LOAD_NOT_PIN.as_str()]);
    assert!(d[0].message.contains("net `b`"), "{}", d[0].message);
    assert_eq!(span_text(&text, &d[0]), "set_load 3 [get_nets u1/m]");
    // The wire of a port is the wire model's.
    let d = err(run(
        &fx,
        &format!("{U}set_load 3 -wire_load [get_ports o]\n"),
    ));
    assert_eq!(codes(&d), [LOAD_NOT_PIN.as_str()]);
    assert!(d[0].message.contains("port `o`"), "{}", d[0].message);
    // A total or pin load on a port is fine.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_load 3 -pin_load [get_ports o]\n"),
    ));
    assert_eq!(r.out_load[0].1, [3.0, 3.0]);
}

#[test]
fn bare_name_port_is_read_before_net() {
    let fx = design();
    // `o` is a port, and no net is called `o`; `b` is a net and no port.
    let (r, _) = ok(run(&fx, &format!("{U}set_load 3 o\n")));
    assert_eq!(r.out_load[0].1, [3.0, 3.0]);
    let d = err(run(&fx, &format!("{U}set_load 3 b\n")));
    assert_eq!(codes(&d), [LOAD_NOT_PIN.as_str()]);
}

#[test]
fn latency_and_uncertainty_resolve_to_ps() {
    let fx = design();
    let text = "set_units -time ns -capacitance fF\n\
                create_clock -name c0 -period 10 -waveform {0 5} [get_ports clk]\n\
                create_clock -name c1 -period 10 -waveform {0 5}\n\
                set_clock_latency 0.5 -source -rise -late [get_clocks c0]\n\
                set_clock_uncertainty 0.1 -setup [get_clocks c0]\n\
                set_clock_uncertainty 0.2 -from [get_clocks c0] -to [get_clocks c1]\n";
    let (r, _) = ok(run(&fx, text));
    assert_eq!(r.latency.len(), 1);
    let l = &r.latency[0];
    assert_eq!(
        (l.target, l.source, l.rf, l.el, l.value.to_bits()),
        (
            Target::Clock(ClockId(0)),
            true,
            Rf::Rise,
            El::Late,
            500.0_f64.to_bits()
        )
    );
    assert_eq!(r.uncertainty.simple.len(), 1);
    assert_eq!(r.uncertainty.simple[0].value.to_bits(), 100.0_f64.to_bits());
    assert_eq!(r.uncertainty.pairs.len(), 1);
    let p = &r.uncertainty.pairs[0];
    assert_eq!(
        (p.from, p.to, p.value.to_bits()),
        (ClockId(0), ClockId(1), 200.0_f64.to_bits())
    );
}

#[test]
fn contradicting_latency_options_are_tim0219() {
    let fx = design();
    let text = format!("{U}{CLK}set_clock_latency 1 -min -late [get_clocks clk]\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [OPTIONS_CONTRADICT.as_str()]);
}

/// The three exception commands resolve to one record per check, with their lists as
/// vertices and clocks and their order among the exception commands.
#[test]
fn exceptions_resolve_to_records() {
    use super::{ExcKind, PointSet};
    use craft_db::constraints::{RiseFall, SetupHold, StartEnd};
    let fx = design();
    let text = format!(
        "{U}{CLK}set_false_path -from [get_ports i] -to [get_ports o]\n\
         set_multicycle_path 2 -setup -through [get_pins u1/g/Y] -to o\n\
         set_max_delay 3 -rise_to [get_ports o] -from [get_clocks clk]\n\
         set_multicycle_path 1 -hold -end -to [get_ports o]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    let (i, o, y) = (vertex(&fx, "i"), vertex(&fx, "o"), vertex(&fx, "u1/g/Y"));
    let pins = |v: VertexId| PointSet {
        pins: vec![v],
        ..PointSet::default()
    };
    let x = &r.exceptions;
    assert_eq!(x.len(), 5);
    assert_eq!(
        x.iter().map(|e| (e.check, e.order)).collect::<Vec<_>>(),
        [
            (SetupHold::Setup, 0),
            (SetupHold::Hold, 0),
            (SetupHold::Setup, 1),
            (SetupHold::Setup, 2),
            (SetupHold::Hold, 3)
        ]
    );
    assert_eq!(x[0].kind, ExcKind::False);
    assert_eq!(
        (&x[0].from.pins, &x[0].to.pins),
        (&pins(i).pins, &pins(o).pins)
    );
    assert_eq!(x[0].through.len(), 0);
    // The setup multicycle counts capture cycles by default; `-hold -end` capture cycles too.
    assert_eq!(
        x[2].kind,
        ExcKind::Multicycle {
            mult: 2,
            reference: StartEnd::End
        }
    );
    assert_eq!(x[2].through.len(), 1);
    assert_eq!(x[2].through[0].pins, pins(y).pins);
    assert_eq!(
        x[2].through[0].objects,
        [("pin `u1/g/Y`".to_owned(), vec![y])]
    );
    assert_eq!(x[2].to.pins, pins(o).pins);
    assert_eq!(x[3].kind, ExcKind::MaxDelay(3.0));
    assert_eq!(x[3].rf, RiseFall::Rise);
    assert_eq!(x[3].from.clocks, [ClockId(0)]);
    assert_eq!(
        x[4].kind,
        ExcKind::Multicycle {
            mult: 1,
            reference: StartEnd::End
        }
    );
    // A hold multicycle without `-end` counts launch cycles.
    let text = format!("{U}{CLK}set_multicycle_path 1 -hold -to [get_ports o]\n");
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(
        r.exceptions[0].kind,
        ExcKind::Multicycle {
            mult: 1,
            reference: StartEnd::Start
        }
    );
}

/// A `-through` takes no clock and a `-from` no net: `TIM0216`.
#[test]
fn exception_lists_take_their_kinds() {
    let fx = design();
    for cmd in [
        "set_false_path -through [get_clocks clk]",
        "set_false_path -from [get_nets a]",
    ] {
        let text = format!("{U}{CLK}{cmd}\n");
        let d = err(run(&fx, &text));
        assert_eq!(codes(&d), [WRONG_KIND.as_str()], "{cmd}");
    }
}

/// A generated clock is a clock on its pins with its derivation; the period and the edges wait
/// for the clock network pass.
#[test]
fn generated_clock_resolves_its_pins_source_and_master() {
    let fx = design();
    let text = format!(
        "{U}{CLK}create_generated_clock -name g -source [get_ports clk] -master_clock clk \
         -divide_by 2 -invert [get_pins u1/g/Y]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(r.clocks.len(), 2);
    let g = &r.clocks[1];
    assert_eq!(g.name, "g");
    assert_eq!(g.sources, [vertex(&fx, "u1/g/Y")]);
    assert!(g.period.is_nan() && g.edges.is_empty());
    let spec = g.generated.as_ref().unwrap();
    assert_eq!(spec.source, [vertex(&fx, "clk")]);
    assert_eq!(spec.candidates, [ClockId(0)]);
    assert_eq!(spec.master, None);
    assert_eq!(
        (
            spec.divide_by,
            spec.multiply_by,
            spec.edges.clone(),
            spec.invert
        ),
        (Some(2), None, None, true)
    );
    // Its pins are clock sources like those of `create_clock`.
    assert_eq!(
        r.clock_sources,
        [
            (vertex(&fx, "clk"), ClockId(0)),
            (vertex(&fx, "u1/g/Y"), ClockId(1))
        ]
    );
}

/// A generated clock on a pin that has a clock needs `-add`, and its name must be new.
#[test]
fn generated_clock_twice_is_tim0214() {
    let fx = design();
    let text = format!(
        "{U}{CLK}create_generated_clock -name g -source [get_ports clk] -divide_by 2 \
         [get_ports clk]\n"
    );
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [CLOCK_TWICE.as_str()]);
    assert_eq!(
        d[0].message,
        "clock `g` is on a source that clock `clk` is on, and has no `-add`"
    );
    let text = format!(
        "{U}{CLK}create_generated_clock -name clk -source [get_ports clk] -divide_by 2 -add \
         [get_pins u1/g/Y]\n"
    );
    let d = err(run(&fx, &text));
    assert_eq!(
        d[0].message,
        "clock `clk` is already defined (clock 0 of the file order); the timer does not replace a \
         clock, so remove one of the two commands or read them in two modes"
    );
    // With `-add` and a new name it is a second clock on the pin.
    let text = format!(
        "{U}{CLK}create_generated_clock -name g -source [get_ports clk] -divide_by 2 -add \
         [get_ports clk]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(r.clocks.len(), 2);
}

/// Each `-group` is a list of clocks; the groups of one command are kept in order.
#[test]
fn clock_groups_resolve_to_clock_lists() {
    let fx = design();
    let text = format!(
        "{U}{CLK}create_clock -name v -period 7\n\
         create_clock -name w -period 9\n\
         set_clock_groups -name cdc -asynchronous -group {{clk w}} -group [get_clocks v]\n\
         set_clock_groups -physically_exclusive -group v -group w\n"
    );
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(r.groups.len(), 2);
    assert_eq!(
        r.groups[0].groups,
        [vec![ClockId(0), ClockId(2)], vec![ClockId(1)]]
    );
    assert_eq!(r.groups[1].groups, [vec![ClockId(1)], vec![ClockId(2)]]);
}

/// `-allow_paths` and a single group are refused with the span of the command.
#[test]
fn allow_paths_is_tim0273_and_one_group_is_tim0272() {
    let fx = design();
    let text = format!(
        "{U}{CLK}create_clock -name v -period 7\n\
         set_clock_groups -asynchronous -allow_paths -group clk -group v\n"
    );
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [GROUPS_ALLOW_PATHS.as_str()]);
    assert_eq!(
        d[0].message,
        "`set_clock_groups -allow_paths` is not supported: the timing spec gives clocks in \
         different groups no paths"
    );
    assert_eq!(
        span_text(&text, &d[0]).split_whitespace().next(),
        Some("set_clock_groups")
    );
    let text = format!("{U}{CLK}set_clock_groups -logically_exclusive -group clk\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [GROUPS_SINGLE.as_str()]);
    assert_eq!(
        d[0].message,
        "`set_clock_groups` has 1 group; the timer reads two or more groups, between which no \
         path is timed, and has no source for one"
    );
    // A group that names no clock is `TIM0201`, never an empty group.
    let text = format!("{U}{CLK}set_clock_groups -asynchronous -group clk -group nope\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
}

#[test]
fn all_registers_with_flags_resolves_through_the_sequential_record() {
    let mut fx = design();
    let dff = fx.cell("DFF");
    let top = fx.top;
    fx.edit(|t| {
        let d = t.add_net(craft_db::ROOT_SCOPE, "d", top).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", top).unwrap();
        let ck = t.add_net(craft_db::ROOT_SCOPE, "ck", top).unwrap();
        leaf(t, top, "r_reg", dff, &[("D", d), ("CK", ck), ("Q", q)]);
    });
    for (flag, pin) in [
        ("-clock_pins", "r_reg/CK"),
        ("-data_pins", "r_reg/D"),
        ("-output_pins", "r_reg/Q"),
    ] {
        let (r, _) = ok(run(
            &fx,
            &format!("{U}create_clock -name c -period 10 [all_registers {flag}]\n"),
        ));
        assert_eq!(sources_of(&r), [vertex(&fx, pin)], "{flag}");
    }
    // The cells are not a clock source.
    let d = err(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [all_registers]\n"),
    ));
    assert_eq!(codes(&d), [WRONG_KIND.as_str()]);
    // A clock filter in the definition of a clock, and a clock that reaches no register.
    let d = err(run(
        &fx,
        &format!(
            "{U}{CLK}create_clock -name c2 -period 10 [all_registers -clock clk -clock_pins]\n"
        ),
    ));
    assert_eq!(codes(&d), [CLOCK_FILTER_DEFINES.as_str()]);
    let d = err(run(
        &fx,
        &format!("{U}{CLK}set_false_path -from [all_registers -clock clk -clock_pins]\n"),
    ));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
    assert!(
        d[0].message
            .contains("`all_registers -clock clk -clock_pins`"),
        "{}",
        d[0].message
    );
}

#[test]
fn all_inputs_and_outputs_follow_the_port_direction() {
    let fx = design();
    let (r, _) = ok(run(
        &fx,
        &format!(
            "{U}{TWO_CLOCKS}set_input_delay 1 -clock c0 [all_inputs]\nset_output_delay 2 -clock c0 [all_outputs]\n"
        ),
    ));
    let ports_in: std::collections::BTreeSet<_> = r
        .io_delays
        .iter()
        .filter(|x| x.dir == craft_db::constraints::IoDir::Input)
        .map(|x| x.port)
        .collect();
    assert_eq!(ports_in.into_iter().collect::<Vec<_>>(), {
        let mut v = vec![vertex(&fx, "i"), vertex(&fx, "clk")];
        v.sort();
        v
    });
    let out: Vec<_> = r
        .io_delays
        .iter()
        .filter(|x| x.dir == craft_db::constraints::IoDir::Output)
        .map(|x| x.port)
        .collect();
    assert!(out.iter().all(|&p| p == vertex(&fx, "o")) && out.len() == 4);
}

#[test]
#[allow(
    clippy::items_after_statements,
    reason = "the stub source is used by this test only"
)]
fn a_spent_lookup_budget_is_tim0107_with_the_query_span() {
    let fx = design();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let text = format!("{U}create_clock -name c -period 10 [get_pins u1*]\n");
    let cons = parse(&[("t.sdc", &text)]);
    // A source that answers every lookup with the error of code `.1`.
    struct Broke<'a>(&'a dyn crate::source::ObjectIndex, craft_api::diag::Code);
    impl crate::source::ObjectIndex for Broke<'_> {
        fn kinds(&self) -> crate::source::ObjKinds {
            self.0.kinds()
        }
        fn find(
            &self,
            _: crate::source::QueryKind,
            p: &craft_text::glob::Pattern,
            _: &mut u64,
        ) -> Result<Vec<ObjRef>, Diagnostic> {
            Err(Diagnostic::new(
                self.1.clone(),
                format!(
                    "matching the pattern `{}` took more steps than the budget of the lookup allows",
                    p.as_str()
                ),
            ))
        }
        fn name(&self, o: ObjRef) -> String {
            self.0.name(o)
        }
        fn all_names(&self, o: ObjRef) -> Vec<String> {
            self.0.all_names(o)
        }
        fn port_kind(&self, p: crate::source::SrcPin) -> Option<crate::source::PinKind> {
            self.0.port_kind(p)
        }
        fn lib_cell(&self, c: u32) -> Option<craft_core::id::LibCellId> {
            self.0.lib_cell(c)
        }
    }
    let broke = Broke(src.objects(), LOOKUP_BUDGET);
    let d = resolve(
        &cons,
        &broke,
        &g,
        &lib,
        None,
        clk_of(&src, &pin_kinds(&input, &g)),
    )
    .unwrap_err();
    let hit = only(&d, LOOKUP_BUDGET.as_str());
    assert_eq!(span_text(&text, &hit), "[get_pins u1*]");
    assert!(hit.message.contains("`u1*`"));
    // Any other error of the source is kept as it is, never reported as a spent budget.
    let broke = Broke(src.objects(), INVARIANT);
    let d = resolve(
        &cons,
        &broke,
        &g,
        &lib,
        None,
        clk_of(&src, &pin_kinds(&input, &g)),
    )
    .unwrap_err();
    let hit = only(&d, INVARIANT.as_str());
    assert!(hit.message.contains("`u1*`"));
    assert!(
        !d.iter()
            .any(|x| x.code().as_str() == LOOKUP_BUDGET.as_str())
    );
}

/// `design()` with a flop `r_reg` added to the top module.
fn with_flop() -> Fixture {
    let mut fx = design();
    let dff = fx.cell("DFF");
    let top = fx.top;
    fx.edit(|t| {
        let d = t.add_net(craft_db::ROOT_SCOPE, "d", top).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", top).unwrap();
        let ck = t.add_net(craft_db::ROOT_SCOPE, "ck", top).unwrap();
        leaf(t, top, "r_reg", dff, &[("D", d), ("CK", ck), ("Q", q)]);
    });
    fx
}

#[test]
fn register_pins_without_a_library_set_are_tim0221() {
    let fx = with_flop();
    let text = format!("{U}create_clock -name c -period 10 [all_registers -clock_pins]\n");
    let d = err(run_with(&fx, &parse(&[("t.sdc", &text)]), None));
    assert_eq!(codes(&d), [LIBS_REQUIRED.as_str()]);
    assert!(d[0].message.contains("all_registers"), "{}", d[0].message);
    assert_eq!(span_text(&text, &d[0]), "[all_registers -clock_pins]");
    // The cells need no library set.
    let text = format!("{U}set_load 1 [all_registers]\n");
    let d = err(run_with(&fx, &parse(&[("t.sdc", &text)]), None));
    assert_eq!(codes(&d), [WRONG_KIND.as_str()]);
}

/// A source whose cells have no library cell.
struct NoLibCell<'a>(&'a dyn crate::source::ObjectIndex);

impl crate::source::ObjectIndex for NoLibCell<'_> {
    fn kinds(&self) -> crate::source::ObjKinds {
        self.0.kinds()
    }
    fn find(
        &self,
        kind: crate::source::QueryKind,
        p: &craft_text::glob::Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic> {
        self.0.find(kind, p, budget)
    }
    fn name(&self, o: ObjRef) -> String {
        self.0.name(o)
    }
    fn all_names(&self, o: ObjRef) -> Vec<String> {
        self.0.all_names(o)
    }
    fn port_kind(&self, p: crate::source::SrcPin) -> Option<crate::source::PinKind> {
        self.0.port_kind(p)
    }
    fn lib_cell(&self, _: u32) -> Option<craft_core::id::LibCellId> {
        None
    }
}

/// A source that answers every kind but registers.
struct NoRegisters<'a>(&'a dyn crate::source::ObjectIndex);

impl crate::source::ObjectIndex for NoRegisters<'_> {
    fn kinds(&self) -> crate::source::ObjKinds {
        use crate::source::QueryKind as K;
        let all = self.0.kinds();
        [K::Port, K::Pin, K::Cell, K::Net]
            .into_iter()
            .filter(|&k| all.contains(k))
            .fold(
                crate::source::ObjKinds::none(),
                crate::source::ObjKinds::with,
            )
    }
    fn find(
        &self,
        kind: crate::source::QueryKind,
        p: &craft_text::glob::Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic> {
        self.0.find(kind, p, budget)
    }
    fn name(&self, o: ObjRef) -> String {
        self.0.name(o)
    }
    fn all_names(&self, o: ObjRef) -> Vec<String> {
        self.0.all_names(o)
    }
    fn port_kind(&self, p: crate::source::SrcPin) -> Option<crate::source::PinKind> {
        self.0.port_kind(p)
    }
    fn lib_cell(&self, c: u32) -> Option<craft_core::id::LibCellId> {
        self.0.lib_cell(c)
    }
}

#[test]
fn all_registers_on_a_source_without_registers_is_tim0217() {
    let fx = with_flop();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let text = format!("{U}set_false_path -to [all_registers]\n");
    let cons = parse(&[("t.sdc", &text)]);
    let libs = snap.design.libs.clone();
    let run = |idx: &dyn crate::source::ObjectIndex| {
        resolve(
            &cons,
            idx,
            &g,
            &lib,
            libs.as_deref(),
            clk_of(&src, &pin_kinds(&input, &g)),
        )
    };
    // The same file resolves against a source that answers registers.
    assert!(run(src.objects()).is_ok());
    let d = run(&NoRegisters(src.objects())).unwrap_err();
    let d: Vec<_> = d
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert_eq!(codes(&d), [KIND_UNSUPPORTED.as_str()]);
    assert!(
        d[0].message.ends_with(": the timing source names no cells"),
        "{}",
        d[0].message
    );
    assert_eq!(span_text(&text, &d[0]), "[all_registers]");
}

#[test]
fn register_without_a_library_cell_is_tim0222() {
    let fx = with_flop();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let text = format!("{U}create_clock -name c -period 10 [all_registers -data_pins]\n");
    let cons = parse(&[("t.sdc", &text)]);
    let libs = snap.design.libs.clone();
    let d = resolve(
        &cons,
        &NoLibCell(src.objects()),
        &g,
        &lib,
        libs.as_deref(),
        clk_of(&src, &pin_kinds(&input, &g)),
    )
    .unwrap_err();
    let d: Vec<_> = d
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert_eq!(codes(&d), [REGISTER_NO_LIB_CELL.as_str()]);
    assert!(d[0].message.contains("`r_reg`"), "{}", d[0].message);
    // The cells form with a clock filter reads the pins of the cell too.
    let text = format!(
        "{U}create_clock -name c -period 10 [get_pins r_reg/CK]\n\
         set_false_path -to [all_registers -clock c]\n"
    );
    let cons = parse(&[("t.sdc", &text)]);
    let d = resolve(
        &cons,
        &NoLibCell(src.objects()),
        &g,
        &lib,
        libs.as_deref(),
        clk_of(&src, &pin_kinds(&input, &g)),
    )
    .unwrap_err();
    let d: Vec<_> = d
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert_eq!(codes(&d), [REGISTER_NO_LIB_CELL.as_str()]);
    assert!(d[0].message.contains("`r_reg`"), "{}", d[0].message);
}

#[test]
fn conflicting_set_units_in_one_file_is_tim0223() {
    let fx = design();
    let text = "set_units -time ns\nset_units -time ps\n\
                create_clock -name c -period 2 -waveform {0 1}\n";
    let d = err(run(&fx, text));
    assert_eq!(codes(&d), [UNITS_CONFLICT.as_str()]);
    let m = &d[0].message;
    assert!(
        m.contains("`t.sdc`") && m.contains("1000 ps") && m.contains("then as 1 ps"),
        "{m}"
    );
    assert_eq!(span_text(text, &d[0]), "set_units -time ps");
    // The same unit twice is fine, and the other quantity is independent.
    let text = "set_units -time ns\nset_units -time ns -capacitance pF\n\
                create_clock -name c -period 2 -waveform {0 1}\n";
    let (r, _) = ok(run(&fx, text));
    assert_eq!(r.clocks[0].period.to_bits(), 2000.0_f64.to_bits());
    // Another file may use other units.
    let cons = parse(&[
        (
            "a.sdc",
            "set_units -time ns\ncreate_clock -name a -period 1 -waveform {0 0.5}\n",
        ),
        (
            "b.sdc",
            "set_units -time ps\ncreate_clock -name b -period 1 -waveform {0 0.5}\n",
        ),
    ]);
    ok(run_with(&fx, &cons, None));
}

#[test]
fn io_delay_without_a_clock_in_the_model_is_an_invariant_break() {
    let fx = design();
    let mut cons = parse(&[(
        "t.sdc",
        &format!("{U}{CLK}set_input_delay 1 -clock clk i\n"),
    )]);
    for k in &mut cons.cmds {
        if let Cmd::SetIoDelay { clock, .. } = &mut k.cmd {
            *clock = None;
        }
    }
    let d = err(run_with(&fx, &cons, None));
    assert_eq!(codes(&d), [INVARIANT.as_str()]);
    assert!(d[0].message.contains("set_input_delay") && d[0].message.contains("SDC0010"));
}

#[test]
fn resolution_is_deterministic() {
    let fx = design();
    let text = format!(
        "{U}{TWO_CLOCKS}set_input_delay 1 -clock c0 [all_inputs]\nset_input_transition 2 [all_inputs]\nset_load 3 [all_outputs]\n"
    );
    let a = ok(run(&fx, &text)).0;
    let b = ok(run(&fx, &text)).0;
    assert_eq!(a, b);
}

/// A source that also names `ghost`, a pin that is not in the graph.
struct Ghost<'a>(&'a dyn crate::source::ObjectIndex);

const GHOST: crate::source::SrcPin = crate::source::SrcPin(1_000_000);

impl crate::source::ObjectIndex for Ghost<'_> {
    fn kinds(&self) -> crate::source::ObjKinds {
        self.0.kinds()
    }
    fn find(
        &self,
        kind: crate::source::QueryKind,
        p: &craft_text::glob::Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic> {
        if kind == crate::source::QueryKind::Pin && p.as_str() == "ghost" {
            return Ok(vec![ObjRef::Pin(GHOST)]);
        }
        self.0.find(kind, p, budget)
    }
    fn name(&self, o: ObjRef) -> String {
        if o == ObjRef::Pin(GHOST) {
            return "ghost".to_owned();
        }
        self.0.name(o)
    }
    fn all_names(&self, o: ObjRef) -> Vec<String> {
        self.0.all_names(o)
    }
    fn port_kind(&self, p: crate::source::SrcPin) -> Option<crate::source::PinKind> {
        self.0.port_kind(p)
    }
    fn lib_cell(&self, c: u32) -> Option<craft_core::id::LibCellId> {
        self.0.lib_cell(c)
    }
}

/// A list of only a pin that is not in the graph matches nothing, never every path: the
/// warning `TIM0254` names the pin and the exception is left out.
#[test]
fn a_list_of_pins_off_the_graph_matches_nothing() {
    let fx = design();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let libs = snap.design.libs.clone();
    for cmd in [
        "set_false_path -from [get_pins ghost]",
        "set_false_path -to [get_pins ghost]",
        "set_false_path -through [get_pins ghost]",
    ] {
        let text = format!("{U}{CLK}{cmd}\n");
        let cons = parse(&[("t.sdc", &text)]);
        let (r, d) = resolve(
            &cons,
            &Ghost(src.objects()),
            &g,
            &lib,
            libs.as_deref(),
            clk_of(&src, &pin_kinds(&input, &g)),
        )
        .unwrap();
        let hit = only(&d, "TIM0254");
        assert_eq!(hit.severity(), Severity::Warning);
        assert!(hit.message.contains("`ghost`"), "{}", hit.message);
        assert_eq!(span_text(&text, &hit), cmd);
        assert_eq!(r.exceptions.len(), 0, "{cmd}");
    }
}

/// `top` with the input ports `clk` and `data[0]`, `data[1]`, the scalar `d` and the vector
/// `\\a[0] ` (an escaped name with a bracket) bit 0, the output port `o`.
fn bus_design() -> Fixture {
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        let mut port = |name: &str, bit: Option<i32>, dir: PortDir| {
            let n = match bit {
                Some(b) => t
                    .add_net_bit(craft_db::ROOT_SCOPE, name, Some(b), top)
                    .unwrap(),
                None => t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap(),
            };
            let p = t.add_port(top, name, bit, dir).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        };
        port("clk", None, PortDir::Input);
        port("data", Some(0), PortDir::Input);
        port("data", Some(1), PortDir::Input);
        port("d", None, PortDir::Input);
        port("o", None, PortDir::Output);
    });
    fx
}

#[test]
fn a_vector_name_gives_one_delay_per_bit() {
    let fx = bus_design();
    let by_vector = ok(run(
        &fx,
        &format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports data]\n"),
    ))
    .0;
    let by_bits = ok(run(
        &fx,
        &format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports {{data[*]}}]\n"),
    ))
    .0;
    // Four entries (early and late, rise and fall) for each of the two bits.
    assert_eq!(by_vector.io_delays.len(), 8);
    let ports: Vec<VertexId> = by_vector.io_delays.iter().map(|x| x.port).collect();
    assert!(ports.contains(&vertex(&fx, "data[0]")));
    assert!(ports.contains(&vertex(&fx, "data[1]")));
    assert_eq!(delays(&by_vector), delays(&by_bits));
    assert_eq!(
        by_vector
            .io_delays
            .iter()
            .map(|x| x.port)
            .collect::<Vec<_>>(),
        by_bits.io_delays.iter().map(|x| x.port).collect::<Vec<_>>()
    );
    // `-hierarchical` finds the bits by the vector name too (the last level of a top level
    // name is the name).
    let hier = ok(run(
        &fx,
        &format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports -hierarchical data]\n"),
    ))
    .0;
    assert_eq!(delays(&hier), delays(&by_vector));
}

#[test]
fn a_bit_name_a_scalar_and_a_prefix_resolve_as_before() {
    let fx = bus_design();
    let one = ok(run(
        &fx,
        &format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports {{data[1]}}]\n"),
    ))
    .0;
    assert_eq!(one.io_delays.len(), 4);
    assert!(
        one.io_delays
            .iter()
            .all(|x| x.port == vertex(&fx, "data[1]"))
    );
    // The scalar `d` is only itself, though `d` is a prefix of `data`.
    let scalar = ok(run(
        &fx,
        &format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports d]\n"),
    ))
    .0;
    assert!(scalar.io_delays.iter().all(|x| x.port == vertex(&fx, "d")));
    assert_eq!(scalar.io_delays.len(), 4);
    // A name that is neither a bit, a vector nor a scalar finds nothing.
    for name in ["dat", "data[2]", "data_"] {
        let text = format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports {{{name}}}]\n");
        assert_eq!(
            codes(&err(run(&fx, &text))),
            [QUERY_EMPTY.as_str()],
            "{name}"
        );
    }
}

#[test]
fn an_escaped_vector_name_with_a_bracket_does_not_name_bit_zero_of_another_vector() {
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        let mut port = |name: &str, bit: i32| {
            let n = t
                .add_net_bit(craft_db::ROOT_SCOPE, name, Some(bit), top)
                .unwrap();
            let p = t.add_port(top, name, Some(bit), PortDir::Input).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        };
        port("a", 0);
        port("a[0]", 0);
        port("a[0]", 1);
        let n = t.add_net(craft_db::ROOT_SCOPE, "clk", top).unwrap();
        let p = t.add_port(top, "clk", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    });
    // `a[0]` is bit 0 of `a` and nothing else; the escaped vector is found by its bits.
    let r = ok(run(
        &fx,
        &format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports {{a[0]}}]\n"),
    ))
    .0;
    assert_eq!(r.io_delays.len(), 4);
    assert!(r.io_delays.iter().all(|x| x.port == vertex(&fx, "a[0]")));
    let r = ok(run(
        &fx,
        &format!("{U}{CLK}set_input_delay 1 -clock clk [get_ports {{a[0][*]}}]\n"),
    ))
    .0;
    assert_eq!(r.io_delays.len(), 8);
}

/// Constraints that give every port the value it needs.
const PORTS: &str = "set_input_transition 1 [all_inputs]\nset_load 1 [all_outputs]\n";

/// The vertices a `set_propagated_clock` of `query` gets, and the notes of the resolution.
fn pins_of(fx: &Fixture, query: &str) -> Result<(Vec<VertexId>, Vec<Diagnostic>), Vec<Diagnostic>> {
    let (r, d) = run(fx, &format!("{U}{PORTS}set_propagated_clock {query}\n"))?;
    let v = r
        .propagated
        .iter()
        .filter_map(|t| match t {
            crate::cons::Target::Pin(v) => Some(*v),
            crate::cons::Target::Clock(_) => None,
        })
        .collect();
    Ok((v, d))
}

#[test]
fn of_objects_leads_from_nets_cells_and_pins_to_pins() {
    let fx = design();
    let (a, y) = (vertex(&fx, "u1/g/A"), vertex(&fx, "u1/g/Y"));
    // The cell pins on a net: the port `i` on net `a` is not a pin.
    let (v, _) = pins_of(&fx, "[get_pins -of_objects [get_nets a]]").unwrap();
    assert_eq!(v, [a]);
    // The nets are found by the names of every member: `u1/m` is net `b` too.
    let (v, _) = pins_of(&fx, "[get_pins -of_objects [get_nets u1/m]]").unwrap();
    assert_eq!(v, [y]);
    // The pins of a cell, given by its name.
    let (v, _) = pins_of(&fx, "[get_pins -of_objects u1/g]").unwrap();
    assert_eq!(v, [a, y]);
    // The pins on the net of a pin, from the leaf pins and through the segments of the net.
    let q = "[get_pins -leaf -filter {@pin_direction == out} -of_objects \
             [get_nets -segments -of_objects [get_pins u1/g/A]]]";
    let err = pins_of(&fx, q).unwrap_err();
    // Net `a` has the input pin only: nothing is left.
    assert_eq!(codes(&err), [QUERY_EMPTY.as_str()]);
    let q = q.replace("u1/g/A", "u1/g/Y");
    let (v, _) = pins_of(&fx, &q).unwrap();
    assert_eq!(v, [y]);
    let q = q.replace("== out", "== in").replace("u1/g/Y", "u1/g/A");
    let (v, _) = pins_of(&fx, &q).unwrap();
    assert_eq!(v, [a]);
}

#[test]
fn of_objects_leads_to_cells_and_nets_and_a_pattern_narrows_it() {
    let fx = design();
    let gate = |q: &str| {
        let (_, d) = run(
            &fx,
            &format!("{U}{PORTS}set_disable_clock_gating_check {q}\n"),
        )?;
        Ok::<_, Vec<Diagnostic>>(only(&d, GATING_CHECK_NONE.as_str()).message)
    };
    // The cell of a pin, and the cells of a net.
    let m = gate("[get_cells -of_objects [get_pins u1/g/A]]").unwrap();
    assert!(m.contains("names 1 objects"), "{m}");
    let m = gate("[get_cells -of_objects [get_nets a]]").unwrap();
    assert!(m.contains("names 1 objects"), "{m}");
    // A pattern keeps the cells whose names match.
    let e = gate("[get_cells -of_objects [get_nets a] nothing*]").unwrap_err();
    assert_eq!(codes(&err(Err(e))), [QUERY_EMPTY.as_str()]);
    // The nets of a pin are one net, whatever the names of its members.
    let (v, _) = pins_of(
        &fx,
        "[get_pins -of_objects [get_nets -of_objects [get_pins u1/g/A]]]",
    )
    .unwrap();
    assert_eq!(v, [vertex(&fx, "u1/g/A")]);
}

#[test]
fn filter_reads_direction_sequential_names_and_globs() {
    let fx = design();
    let y = vertex(&fx, "u1/g/Y");
    let (v, _) = pins_of(
        &fx,
        "[get_pins -hierarchical -filter {full_name =~ u1/g/Y}]",
    )
    .unwrap();
    assert_eq!(v, [y]);
    let (v, _) = pins_of(
        &fx,
        "[get_pins -hierarchical -filter {name == Y || name == A}]",
    )
    .unwrap();
    assert_eq!(v.len(), 2);
    let (v, _) = pins_of(
        &fx,
        "[get_pins -hierarchical -filter {@pin_direction != in && name != A}]",
    )
    .unwrap();
    assert_eq!(v, [y]);
    // The design has no register: the flag is false for every cell.
    let e = run(
        &fx,
        &format!("{U}set_disable_clock_gating_check [get_cells -filter {{@is_sequential}}]\n"),
    );
    assert_eq!(codes(&err(e)), [QUERY_EMPTY.as_str()]);
    let (_, d) = run(
        &fx,
        &format!("{U}set_disable_clock_gating_check [get_cells -filter {{!@is_sequential}}]\n"),
    )
    .unwrap();
    assert!(
        only(&d, GATING_CHECK_NONE.as_str())
            .message
            .contains("names 1 objects")
    );
}

#[test]
fn a_filter_that_cannot_be_read_has_a_code_for_its_kind_of_fault() {
    let fx = design();
    for (filter, code, msg) in [
        (
            "@bogus == 1",
            FILTER_ATTRIBUTE,
            "the attribute `bogus` is not read",
        ),
        ("@pin_direction ==", FILTER_SYNTAX, "has no value"),
        (
            "(@pin_direction == in",
            FILTER_SYNTAX,
            "a parenthesis is not closed",
        ),
        ("@pin_direction = in", FILTER_SYNTAX, "is not an operator"),
        ("", FILTER_SYNTAX, "the expression is empty"),
    ] {
        let q = format!("{U}set_propagated_clock [get_pins -hierarchical -filter {{{filter}}}]\n");
        let d = err(run(&fx, &q));
        assert_eq!(codes(&d), [code.as_str()], "{filter}");
        assert!(d[0].message.contains(msg), "{filter}: {}", d[0].message);
    }
    // Nesting is bounded: a filter of 100 parentheses and one of 100 operands.
    let deep = format!("{}name == Y{}", "(".repeat(100), ")".repeat(100));
    let chain = vec!["name == Y"; 100].join(" and ");
    for filter in [deep, chain] {
        let q = format!("{U}set_propagated_clock [get_pins -hierarchical -filter {{{filter}}}]\n");
        let d = err(run(&fx, &q));
        assert_eq!(codes(&d), [FILTER_DEPTH.as_str()]);
        assert!(
            d[0].message.contains("more than 64 levels"),
            "{}",
            d[0].message
        );
    }
    // A filter just inside the bound reads.
    let ok_deep = format!("{}name == Y{}", "(".repeat(60), ")".repeat(60));
    assert!(
        pins_of(
            &fx,
            &format!("[get_pins -hierarchical -filter {{{ok_deep}}}]")
        )
        .is_ok()
    );
    // An attribute of the wrong kind of object.
    let q =
        format!("{U}set_disable_clock_gating_check [get_cells -filter {{@pin_direction == in}}]\n");
    let d = err(run(&fx, &q));
    assert_eq!(codes(&d), [FILTER_ATTRIBUTE.as_str()]);
    assert!(
        d[0].message.contains("an attribute of pins"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_collection_joined_with_names_is_both() {
    let fx = design();
    // The reader makes the names of the word patterns and its collections objects.
    let text = format!(
        "{U}{PORTS}set x [get_pins u1/g/Y]\nset_propagated_clock [get_pins \"u1/g/A $x\"]\n"
    );
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(
        r.propagated,
        [
            Target::Pin(vertex(&fx, "u1/g/A")),
            Target::Pin(vertex(&fx, "u1/g/Y"))
        ]
    );
}

#[test]
fn objects_a_row_of_the_flow_declares_missing_are_notes() {
    let fx = design();
    let a = vertex(&fx, "u1/g/A");
    let rows = |pattern: &str| {
        let mut c = parse(&[(
            "t.sdc",
            &format!(
                "{U}{PORTS}set_propagated_clock [get_pins {{u1/g/A u1/g/pad/SR}}]\nset_false_path -through [get_pins u1/g/pad/OE]\n"
            ),
        )]);
        if !pattern.is_empty() {
            c.cmds.push(craft_db::constraints::Constraint {
                file: 0,
                at: craft_db::constraints::SrcSpan { start: 0, end: 0 },
                cmd: craft_db::constraints::Cmd::KnownMissing {
                    pattern: pattern.to_owned(),
                    reason: "pin inside the pad macro".to_owned(),
                },
            });
        }
        let libs = fx.snap().design.libs.clone();
        run_with(&fx, &c, libs.as_deref())
    };
    // Without a row both missing pins are errors, one for each command, in order.
    let e = err(rows(""));
    assert_eq!(codes(&e), [QUERY_EMPTY.as_str(), QUERY_EMPTY.as_str()]);
    assert!(e[0].message.contains("u1/g/pad/SR") && e[1].message.contains("u1/g/pad/OE"));
    // A row for one of them: the other stays an error.
    let e = rows("u1/g/pad/S?");
    let d = e.unwrap_err();
    assert_eq!(
        codes(
            &d.iter()
                .filter(|d| d.severity() == Severity::Error)
                .cloned()
                .collect::<Vec<_>>()
        ),
        [QUERY_EMPTY.as_str()]
    );
    let note = only(&d, QUERY_DECLARED_MISSING.as_str());
    assert!(note.message.contains("`u1/g/pad/SR`"), "{}", note.message);
    assert!(
        note.message.contains("the row `u1/g/pad/S?`"),
        "{}",
        note.message
    );
    assert!(
        note.message.contains("pin inside the pad macro"),
        "{}",
        note.message
    );
    // A row for both: the notes are all there is. The pin that is there stays, and the command
    // with nothing left is not applied.
    let (r, d) = ok(rows("u1/g/pad/*"));
    // The notes of the objects, a warning for the list of the first command that keeps `u1/g/A`
    // and one for the false path that is dropped as a whole.
    assert_eq!(
        codes(&d),
        [
            QUERY_DECLARED_MISSING.as_str(),
            DECLARED_MISSING_POINTS.as_str(),
            QUERY_DECLARED_MISSING.as_str(),
            DECLARED_MISSING_DROPPED.as_str()
        ]
    );
    assert_eq!(r.propagated, [crate::cons::Target::Pin(a)]);
    // The false path has no object left and is left out: dropping it is pessimistic.
    assert_eq!(r.exceptions.len(), 0);
}

/// The result of `text` with the row `pattern` of the flow.
fn with_row(fx: &Fixture, text: &str, pattern: &str) -> Out {
    let mut c = parse(&[("t.sdc", &format!("{U}{PORTS}{text}"))]);
    c.cmds.push(craft_db::constraints::Constraint {
        file: 0,
        at: craft_db::constraints::SrcSpan { start: 0, end: 0 },
        cmd: craft_db::constraints::Cmd::KnownMissing {
            pattern: pattern.to_owned(),
            reason: "inside the pad".to_owned(),
        },
    });
    let libs = fx.snap().design.libs.clone();
    run_with(fx, &c, libs.as_deref())
}

#[test]
fn a_row_of_the_flow_matches_the_whole_name_and_a_star_stays_in_a_level() {
    let fx = design();
    let cmd = "set_false_path -through [get_pins u1/g/pad/SR]\n";
    // `*` does not cross a `/`, so a row that is short of levels leaves the name an error
    // (`TIM0201`): it cannot hide the typo of a pin that exists.
    for row in ["u1/*", "*pad/*", "u1/g/pad", "g/pad/*", "u1/g/pad/S"] {
        let d = err(with_row(&fx, cmd, row));
        assert_eq!(codes(&d), [QUERY_EMPTY.as_str()], "{row}");
    }
    // A row with a star for each level it names matches.
    for row in ["u1/*/pad/*", "u1/g/pad/S?", "*/g/pad/SR", "u1/g/pad/SR"] {
        let (_, d) = ok(with_row(&fx, cmd, row));
        let n = only(&d, QUERY_DECLARED_MISSING.as_str());
        assert!(n.message.contains(&format!("the row `{row}`")), "{row}");
    }
}

#[test]
fn a_command_that_must_stay_and_loses_all_its_objects_to_a_row_is_an_error() {
    let fx = design();
    // A clock definition, a delay, a latency and a load are not made less pessimistic by
    // dropping them.
    for (cmd, what) in [
        (
            "create_clock -name c -period 10 [get_pins u1/g/pad/SR]\n",
            "create_clock source list",
        ),
        (
            "set_propagated_clock [get_pins u1/g/pad/SR]\n",
            "set_propagated_clock object list",
        ),
        (
            "set_clock_latency 1 [get_pins u1/g/pad/SR]\n",
            "set_clock_latency object list",
        ),
        (
            "set_max_delay 100 -through [get_pins u1/g/pad/SR]\n",
            "set_max_delay -through",
        ),
        (
            "set_multicycle_path 2 -setup -through [get_pins u1/g/pad/SR]\n",
            "set_multicycle_path -through",
        ),
        (
            "set_ideal_network [get_pins u1/g/pad/SR]\n",
            "set_ideal_network",
        ),
    ] {
        let all = with_row(&fx, cmd, "u1/g/pad/*").unwrap_err();
        let d: Vec<Diagnostic> = all
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .cloned()
            .collect();
        assert_eq!(codes(&d), [DECLARED_MISSING_DROPS.as_str()], "{cmd}");
        let e = only(&d, DECLARED_MISSING_DROPS.as_str());
        assert!(e.message.contains(what), "{cmd}: {}", e.message);
        assert!(
            e.message.contains("`u1/g/pad/SR` by the row `u1/g/pad/*`"),
            "{cmd}: {}",
            e.message
        );
        // The note of the object is there, and no `TIM0201`.
        only(&all, QUERY_DECLARED_MISSING.as_str());
        assert!(
            !all.iter()
                .any(|d| d.code().as_str() == QUERY_EMPTY.as_str()),
            "{cmd}"
        );
    }
    // The commands that only add pessimism are left out with a note.
    for cmd in [
        "set_false_path -through [get_pins u1/g/pad/SR]\n",
        "set_multicycle_path 2 -hold -through [get_pins u1/g/pad/SR]\n",
        "set_sense -stop_propagation [get_pins u1/g/pad/SR]\n",
        "set_disable_clock_gating_check [get_pins u1/g/pad/SR]\n",
    ] {
        let (_, d) = ok(with_row(&fx, cmd, "u1/g/pad/*"));
        assert_eq!(
            codes(&d),
            [
                QUERY_DECLARED_MISSING.as_str(),
                DECLARED_MISSING_DROPPED.as_str()
            ],
            "{cmd}"
        );
        assert_eq!(d[1].severity(), Severity::Warning);
    }
}

/// `set_dont_touch` changes no timing, so a row of the flow that declares all its objects missing
/// drops it with its own warning (`TIM0244`), not `TIM0232` and not the pessimism warning; with
/// some objects left it stays and loses only the missing ones.
#[test]
fn a_dont_touch_whose_objects_are_all_declared_missing_is_dropped_without_a_timing_claim() {
    let fx = design();
    let cmd = "set_dont_touch [get_cells u1/gone*]\n";
    let (r, d) = ok(with_row(&fx, cmd, "u1/gone*"));
    assert_eq!(r.dont_touch.len(), 0);
    let w = only(&d, DECLARED_MISSING_DROPPED_NO_TIMING.as_str());
    assert_eq!(w.severity(), Severity::Warning);
    assert!(
        w.message.contains("`u1/gone*` by the row `u1/gone*`")
            && w.message.contains("changes no timing")
            && !w.message.contains("more paths"),
        "{}",
        w.message
    );
    assert!(
        !codes(&d).contains(&DECLARED_MISSING_DROPPED.as_str())
            && !codes(&d).contains(&DECLARED_MISSING_DROPS.as_str()),
        "{d:?}"
    );
    // A cell that exists keeps the command, which then marks only that cell.
    let (r, d) = ok(with_row(
        &fx,
        "set_dont_touch [get_cells {u1/g u1/gone}]\n",
        "u1/gone",
    ));
    assert_eq!(r.dont_touch.len(), 1, "{d:?}");
    assert!(
        codes(&d).contains(&DECLARED_MISSING_POINTS.as_str()),
        "{d:?}"
    );
}

/// An exception keeps every clause. A clause that loses all its objects to a row drops the
/// exception: without its `-through` the false path would cover every path from `i` to `o`.
#[test]
fn a_clause_that_loses_all_its_objects_drops_the_exception_and_never_widens_it() {
    let fx = design();
    let cmd =
        "set_false_path -from [get_ports i] -through [get_pins u1/g/pad/SR] -to [get_ports o]\n";
    let (r, d) = ok(with_row(&fx, cmd, "u1/g/pad/*"));
    assert_eq!(r.exceptions.len(), 0);
    let w = only(&d, DECLARED_MISSING_DROPPED.as_str());
    assert_eq!(w.severity(), Severity::Warning);
    assert!(
        w.message.contains("`u1/g/pad/SR` by the row `u1/g/pad/*`")
            && w.message.contains("set_false_path -through"),
        "{}",
        w.message
    );
    // The same with a clause that is not missing: the exception stands, with all three.
    let (r, _) = ok(with_row(
        &fx,
        "set_false_path -from [get_ports i] -through [get_pins u1/g/A] -to [get_ports o]\n",
        "u1/g/pad/*",
    ));
    let e = &r.exceptions[0];
    assert_eq!(
        (e.from.is_empty(), e.through.len(), e.to.is_empty()),
        (false, 1, false)
    );
    // A clause that keeps an object is narrower, with a warning that names the object.
    let (r, d) = ok(with_row(
        &fx,
        "set_false_path -from [get_ports i] -through [get_pins {u1/g/A u1/g/pad/SR}] -to [get_ports o]\n",
        "u1/g/pad/*",
    ));
    assert_eq!(r.exceptions[0].through[0].pins, [vertex(&fx, "u1/g/A")]);
    let w = only(&d, DECLARED_MISSING_POINTS.as_str());
    assert!(w.message.contains("`u1/g/pad/SR`"), "{}", w.message);
    // The kinds that are not pessimistic to drop are an error, with every clause.
    let all = with_row(
        &fx,
        "set_max_delay 100 -from [get_ports i] -through [get_pins u1/g/pad/SR] -to [get_ports o]\n",
        "u1/g/pad/*",
    )
    .unwrap_err();
    assert!(
        all.iter()
            .any(|d| d.code().as_str() == DECLARED_MISSING_DROPS.as_str()),
        "{all:?}"
    );
}

#[test]
fn a_maximum_delay_that_loses_some_points_to_a_row_is_a_warning() {
    let fx = design();
    let (r, d) = ok(with_row(
        &fx,
        "set_max_delay 100 -from [get_ports {i nope}]\n",
        "nope",
    ));
    assert_eq!(r.exceptions.len(), 1);
    let w = only(&d, DECLARED_MISSING_POINTS.as_str());
    assert!(
        w.message.contains("`nope` by the row `nope`"),
        "{}",
        w.message
    );
    assert_eq!(w.severity(), Severity::Warning);
}

#[test]
fn a_clock_that_loses_some_of_its_sources_to_a_row_is_a_warning() {
    let fx = design();
    let (r, d) = ok(with_row(
        &fx,
        "create_clock -name c -period 10 [get_pins {u1/g/A u1/g/pad/SR}]\n",
        "u1/g/pad/*",
    ));
    assert_eq!(sources_of(&r), [vertex(&fx, "u1/g/A")]);
    let w = only(&d, DECLARED_MISSING_SOURCES.as_str());
    assert!(
        w.message.contains("`u1/g/pad/SR` by the row `u1/g/pad/*`"),
        "{}",
        w.message
    );
    assert_eq!(w.severity(), Severity::Warning);
}

/// `top` with the input `i`, an inverter `a` from `i` to the net `n`, which feeds an inverter
/// `b` (to the output `o1`) and the pin `in` of the instance `u_x`; inside `u_x` the inverter
/// `c` drives the pin `out`, which is on the net of the output `o2`.
fn crossing() -> Fixture {
    crossing_with(false)
}

/// [`crossing`], and with `reader` an inverter `d` inside `u_x` that reads the net of `out`.
fn crossing_with(reader: bool) -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
        let y = t.add_net(craft_db::ROOT_SCOPE, "y", sub).unwrap();
        let pin = t.add_port(sub, "in", None, PortDir::Input).unwrap();
        let pout = t.add_port(sub, "out", None, PortDir::Output).unwrap();
        t.connect_port(pin, Some(m)).unwrap();
        t.connect_port(pout, Some(y)).unwrap();
        leaf(t, sub, "c", inv, &[("A", m), ("Y", y)]);
        if reader {
            let z = t.add_net(craft_db::ROOT_SCOPE, "z", sub).unwrap();
            leaf(t, sub, "d", inv, &[("A", y), ("Y", z)]);
        }
        let nets: Vec<_> = ["a", "n", "b", "c2"]
            .iter()
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
            .collect();
        let (a, n, b, c2) = (nets[0], nets[1], nets[2], nets[3]);
        for (name, dir, net) in [
            ("i", PortDir::Input, a),
            ("o1", PortDir::Output, b),
            ("o2", PortDir::Output, c2),
        ] {
            let p = t.add_port(top, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, top, "ga", inv, &[("A", a), ("Y", n)]);
        leaf(t, top, "gb", inv, &[("A", n), ("Y", b)]);
        let ux = t
            .add_inst(craft_db::ROOT_SCOPE, "u_x", top, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("in", n), ("out", c2)] {
            let pin = t.add_pin(ux, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    });
    fx
}

/// [`crossing`] after `design.flatten`: the module instance and its pins are gone.
fn crossing_flat() -> Fixture {
    let mut fx = crossing();
    fx.edit(|t| {
        craft_db::flatten::flatten(t).unwrap();
    });
    fx
}

/// The boundary pins of a flattened design resolve through the record of the hierarchy to what
/// they resolved to before: through a pin, a clock at a pin and the net of a pin.
#[test]
fn the_boundary_pins_of_a_flattened_design_give_the_same_timing() {
    for (what, fx) in [("hierarchical", crossing()), ("flattened", crossing_flat())] {
        let through = |text: &str| {
            let (r, _) = ok(run(&fx, &format!("{U}{text}")));
            r.exceptions[0].through[0].pins.clone()
        };
        // Into the instance: the sink inside; out of it: the sink outside.
        assert_eq!(
            through("set_false_path -through [get_pins u_x/in]\n"),
            [vertex(&fx, "u_x/c/A")],
            "{what}"
        );
        assert_eq!(
            through("set_false_path -through [get_pins u_x/out]\n"),
            [vertex(&fx, "o2")],
            "{what}"
        );
        // A clock at the pins enters across the border.
        for (pin, sink) in [("u_x/in", "u_x/c/A"), ("u_x/out", "o2")] {
            let (r, _) = ok(run(
                &fx,
                &format!("{U}create_clock -name c -period 10 [get_pins {pin}]\n"),
            ));
            assert_eq!(sources_of(&r), [vertex(&fx, sink)], "{what} {pin}");
        }
        // The net of a pin is the net on both sides of the border.
        let pins = through("set_false_path -through [get_nets -of_objects [get_pins u_x/in]]\n");
        for p in ["ga/Y", "gb/A", "u_x/c/A"] {
            assert!(pins.contains(&vertex(&fx, p)), "{what} {p} in {pins:?}");
        }
        // A name that matches nothing is the same error.
        let d = err(run(
            &fx,
            &format!("{U}set_false_path -through [get_pins u_x/nothing]\n"),
        ));
        assert!(
            d.iter().any(|d| d.code().as_str() == "TIM0201"),
            "{what}: {d:?}"
        );
    }
}

/// [`crossing`] with the inverter inside a module `leaf2` that `sub` instantiates as `s2` in its
/// scope `a`, then `design.flatten`: `u_x` is a scope with a border, `u_x/a` a dissolved scope
/// inside it, and `u_x/a/s2` a scope with a border again.
fn crossing_nested_flat() -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let leaf2 = t.add_module("leaf2");
        let (li, lo) = (
            t.add_net(craft_db::ROOT_SCOPE, "li", leaf2).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "lo", leaf2).unwrap(),
        );
        let p = t.add_port(leaf2, "in", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(li)).unwrap();
        let p = t.add_port(leaf2, "out", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(lo)).unwrap();
        leaf(t, leaf2, "c", inv, &[("A", li), ("Y", lo)]);
        let sub = t.add_module("sub");
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
        let y = t.add_net(craft_db::ROOT_SCOPE, "y", sub).unwrap();
        let p = t.add_port(sub, "in", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(m)).unwrap();
        let p = t.add_port(sub, "out", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(y)).unwrap();
        let a = t
            .add_scope(
                craft_core::id::ScopeId::ROOT,
                sub,
                "a",
                &craft_db::ScopeInfo {
                    module: "sub",
                    def: "sub",
                    state: craft_core::scope::ScopeState::Dissolved,
                    before_cells: 0,
                    seq: 0,
                },
            )
            .unwrap();
        let s2 = t.add_inst(a, "s2", sub, MasterRef::Module(leaf2)).unwrap();
        for (port, net) in [("in", m), ("out", y)] {
            let pin = t.add_pin(s2, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let nets: Vec<_> = ["a", "n", "b", "c2"]
            .iter()
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
            .collect();
        let (a, n, b, c2) = (nets[0], nets[1], nets[2], nets[3]);
        for (name, dir, net) in [
            ("i", PortDir::Input, a),
            ("o1", PortDir::Output, b),
            ("o2", PortDir::Output, c2),
        ] {
            let p = t.add_port(top, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, top, "ga", inv, &[("A", a), ("Y", n)]);
        leaf(t, top, "gb", inv, &[("A", n), ("Y", b)]);
        let ux = t
            .add_inst(craft_db::ROOT_SCOPE, "u_x", top, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("in", n), ("out", c2)] {
            let pin = t.add_pin(ux, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        craft_db::flatten::flatten(t).unwrap();
    });
    fx
}

/// The pins of a scope that lies below a dissolved scope are found: their nets are named in the
/// nearest kept scope above, not in the dissolved one that has no rows.
#[test]
fn the_boundary_pins_below_a_dissolved_scope_are_found() {
    let fx = crossing_nested_flat();
    let through = |text: &str| {
        let (r, _) = ok(run(&fx, &format!("{U}{text}")));
        r.exceptions[0].through[0].pins.clone()
    };
    assert_eq!(
        through("set_false_path -through [get_pins u_x/a/s2/in]\n"),
        [vertex(&fx, "u_x/a/s2/c/A")]
    );
    assert_eq!(
        through("set_false_path -through [get_pins u_x/a/s2/out]\n"),
        [vertex(&fx, "o2")]
    );
}

/// `top` with the input `i`, which the instance `u_x` of `sub` inverts onto the two output
/// ports `p` and `q` of `sub` (one net `y` inside), each read by an inverter of `top`: `gp` to
/// the output `op` and `gq` to the output `oq`.
fn two_ports_one_net() -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
        let y = t.add_net(craft_db::ROOT_SCOPE, "y", sub).unwrap();
        let pin = t.add_port(sub, "in", None, PortDir::Input).unwrap();
        t.connect_port(pin, Some(m)).unwrap();
        for name in ["p", "q"] {
            let port = t.add_port(sub, name, None, PortDir::Output).unwrap();
            t.connect_port(port, Some(y)).unwrap();
        }
        leaf(t, sub, "c", inv, &[("A", m), ("Y", y)]);
        let nets: Vec<_> = ["a", "np", "nq", "bp", "bq"]
            .iter()
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
            .collect();
        let (a, np, nq, bp, bq) = (nets[0], nets[1], nets[2], nets[3], nets[4]);
        for (name, dir, net) in [
            ("i", PortDir::Input, a),
            ("op", PortDir::Output, bp),
            ("oq", PortDir::Output, bq),
        ] {
            let p = t.add_port(top, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, top, "gp", inv, &[("A", np), ("Y", bp)]);
        leaf(t, top, "gq", inv, &[("A", nq), ("Y", bq)]);
        let ux = t
            .add_inst(craft_db::ROOT_SCOPE, "u_x", top, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("in", a), ("p", np), ("q", nq)] {
            let pin = t.add_pin(ux, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    });
    fx
}

/// Two ports of a scope on one net: the far side of the pin of one of them is what is behind
/// that pin, not what is behind the other (the joined flat net has both). The same in the
/// hierarchy that stays and in the flattened netlist with its record.
#[test]
fn the_far_side_of_a_pin_is_what_was_behind_it_and_not_the_net_it_joined() {
    let flat = {
        let mut fx = two_ports_one_net();
        fx.edit(|t| {
            craft_db::flatten::flatten(t).unwrap();
        });
        fx
    };
    for (what, fx) in [("hierarchical", two_ports_one_net()), ("flattened", flat)] {
        let through = |pin: &str| {
            let (r, _) = ok(run(
                &fx,
                &format!("{U}set_false_path -through [get_pins {pin}]\n"),
            ));
            r.exceptions[0].through[0].pins.clone()
        };
        assert_eq!(through("u_x/p"), [vertex(&fx, "gp/A")], "{what}");
        assert_eq!(through("u_x/q"), [vertex(&fx, "gq/A")], "{what}");
        for (pin, sink) in [("u_x/p", "gp/A"), ("u_x/q", "gq/A")] {
            let (r, _) = ok(run(
                &fx,
                &format!("{U}create_clock -name c -period 10 [get_pins {pin}]\n"),
            ));
            assert_eq!(sources_of(&r), [vertex(&fx, sink)], "{what} {pin}");
        }
    }
}

/// [`two_ports_one_net`] flattened.
fn two_ports_flat() -> Fixture {
    let mut fx = two_ports_one_net();
    fx.edit(|t| {
        craft_db::flatten::flatten(t).unwrap();
    });
    fx
}

use craft_core::names::NameLookup as _;

fn inst_named(d: &craft_db::Design, name: &str) -> craft_core::id::InstId {
    (0..d.insts.len())
        .map(craft_core::id::InstId::new)
        .find(|&i| *d.insts.alive.get(i.raw()) && d.inst_name(i) == name)
        .unwrap()
}

/// A sink that a pass put behind a repeater is reached by the input of the repeater, and a sink
/// that is gone makes the pin stale: an error that names the pin and the sink, not a far side
/// read off the net.
#[test]
fn a_pin_whose_sink_moved_behind_a_cell_reads_the_input_of_the_cell_and_a_gone_sink_is_stale() {
    let mut fx = two_ports_flat();
    let inv = fx.cell("INV");
    // The flat net holds `np` and `nq` (the scope joins them). `gb` is put on it and `gq`
    // moves behind it.
    fx.edit(|t| {
        let top = t.design().top.unwrap();
        let d = t.design().clone();
        let np = (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| d.net_name(n) == "np")
            .unwrap();
        let w = t.add_net(craft_db::ROOT_SCOPE, "w", top).unwrap();
        leaf(t, top, "gb", inv, &[("A", np), ("Y", w)]);
        let gq = inst_named(&d, "gq");
        let a = d
            .pins_of(gq)
            .into_iter()
            .find(|&p| d.name(*d.pins.port.get(p.raw())) == "A")
            .unwrap();
        t.connect(a, Some(w)).unwrap();
    });
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins u_x/q]\n"),
    ));
    assert_eq!(r.exceptions[0].through[0].pins, [vertex(&fx, "gb/A")]);
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins u_x/p]\n"),
    ));
    assert_eq!(r.exceptions[0].through[0].pins, [vertex(&fx, "gp/A")]);
    // `gq` goes: its pin `u_x/q` is stale, `u_x/p` is not.
    fx.edit(|t| {
        let gq = inst_named(t.design(), "gq");
        t.delete_inst(gq).unwrap();
    });
    let d = err(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins u_x/q]\n"),
    ));
    let stale = d.iter().find(|d| d.code().as_str() == "TIM0245").unwrap();
    assert!(
        stale.message.contains("hierarchy pin `u_x/q` is stale")
            && stale.message.contains("the sink pin `gq/A` is gone"),
        "{}",
        stale.message
    );
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins u_x/p]\n"),
    ));
    assert_eq!(r.exceptions[0].through[0].pins, [vertex(&fx, "gp/A")]);
}

/// A repeater that serves a sink that was not behind the pin must not stand for the sinks that
/// were: the far side would hold both. The pin is stale.
#[test]
fn a_repeater_that_serves_a_sink_of_another_pin_makes_the_pin_stale() {
    let mut fx = two_ports_flat();
    let inv = fx.cell("INV");
    // `gb` drives both `gp/A` and `gq/A`.
    fx.edit(|t| {
        let top = t.design().top.unwrap();
        let d = t.design().clone();
        let np = (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| d.net_name(n) == "np")
            .unwrap();
        let w = t.add_net(craft_db::ROOT_SCOPE, "w", top).unwrap();
        leaf(t, top, "gb", inv, &[("A", np), ("Y", w)]);
        for g in ["gp", "gq"] {
            let a = d
                .pins_of(inst_named(&d, g))
                .into_iter()
                .find(|&p| d.name(*d.pins.port.get(p.raw())) == "A")
                .unwrap();
            t.connect(a, Some(w)).unwrap();
        }
    });
    for pin in ["u_x/p", "u_x/q"] {
        let d = err(run(
            &fx,
            &format!("{U}set_false_path -through [get_pins {pin}]\n"),
        ));
        assert!(
            d.iter().any(|d| d.code().as_str() == "TIM0245"
                && d.message
                    .contains("also serves a sink that was not behind the pin")),
            "{pin}: {d:?}"
        );
    }
}

/// [`two_ports_flat`] with the cell `gb` in front of `gp`: `np` to `gb/A`, `gb/Y` on `w`, which
/// `gp/A` is on. The record of the flatten lists `gb/A` behind `u_x/p`.
fn buffered_port_flat() -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
        let y = t.add_net(craft_db::ROOT_SCOPE, "y", sub).unwrap();
        let pin = t.add_port(sub, "in", None, PortDir::Input).unwrap();
        t.connect_port(pin, Some(m)).unwrap();
        for name in ["p", "q"] {
            let port = t.add_port(sub, name, None, PortDir::Output).unwrap();
            t.connect_port(port, Some(y)).unwrap();
        }
        leaf(t, sub, "c", inv, &[("A", m), ("Y", y)]);
        let nets: Vec<_> = ["a", "np", "nq", "bp", "bq", "w"]
            .iter()
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
            .collect();
        let (a, np, nq, bp, bq, w) = (nets[0], nets[1], nets[2], nets[3], nets[4], nets[5]);
        for (name, dir, net) in [
            ("i", PortDir::Input, a),
            ("op", PortDir::Output, bp),
            ("oq", PortDir::Output, bq),
        ] {
            let p = t.add_port(top, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, top, "gb", inv, &[("A", np), ("Y", w)]);
        leaf(t, top, "gp", inv, &[("A", w), ("Y", bp)]);
        leaf(t, top, "gq", inv, &[("A", nq), ("Y", bq)]);
        let ux = t
            .add_inst(craft_db::ROOT_SCOPE, "u_x", top, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("in", a), ("p", np), ("q", nq)] {
            let pin = t.add_pin(ux, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    });
    fx.edit(|t| {
        craft_db::flatten::flatten(t).unwrap();
    });
    fx
}

/// A listed sink that a pass removes (`remove_buffers`: the sinks of the cell move to the net
/// of its input) is no stale pin: the sinks that took its place are the far side. The pin of
/// the other port is as before.
#[test]
fn a_listed_sink_that_a_removal_takes_out_is_replaced_by_the_sinks_that_took_its_place() {
    let mut fx = buffered_port_flat();
    let through = |fx: &Fixture, pin: &str| {
        let (r, _) = ok(run(
            fx,
            &format!("{U}set_false_path -through [get_pins {pin}]\n"),
        ));
        r.exceptions[0].through[0].pins.clone()
    };
    assert_eq!(through(&fx, "u_x/p"), [vertex(&fx, "gb/A")]);
    fx.edit(|t| {
        let d = t.design().clone();
        let gb = inst_named(&d, "gb");
        let gp = inst_named(&d, "gp");
        let np = (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| d.net_name(n) == "np")
            .unwrap();
        let a = d
            .pins_of(gp)
            .into_iter()
            .find(|&p| d.name(*d.pins.port.get(p.raw())) == "A")
            .unwrap();
        t.connect(a, Some(np)).unwrap();
        t.delete_inst(gb).unwrap();
    });
    assert_eq!(through(&fx, "u_x/p"), [vertex(&fx, "gp/A")]);
    assert_eq!(through(&fx, "u_x/q"), [vertex(&fx, "gq/A")]);
}

/// A listed sink that is gone with nothing in its place stays stale: the removal left no
/// sink on its net that no pin lists.
#[test]
fn a_listed_sink_that_is_gone_with_no_sink_in_its_place_is_stale() {
    let mut fx = buffered_port_flat();
    fx.edit(|t| {
        let gb = inst_named(t.design(), "gb");
        t.delete_inst(gb).unwrap();
    });
    let d = err(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins u_x/p]\n"),
    ));
    let stale = d.iter().find(|d| d.code().as_str() == "TIM0245").unwrap();
    assert!(
        stale.message.contains("hierarchy pin `u_x/p` is stale")
            && stale.message.contains("the sink pin `gb/A` is gone"),
        "{}",
        stale.message
    );
}

/// A block `sub` that stays a module, below `outer` as the instance `u_o` of the top: the pin
/// `u_o/in` leads to the inverter `u_o/blk/c`.
fn kept_block() -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
        let y = t.add_net(craft_db::ROOT_SCOPE, "y", sub).unwrap();
        for (n, d, net) in [("in", PortDir::Input, m), ("out", PortDir::Output, y)] {
            let p = t.add_port(sub, n, None, d).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, sub, "c", inv, &[("A", m), ("Y", y)]);
        let outer = t.add_module("outer");
        let (oi, oo) = (
            t.add_net(craft_db::ROOT_SCOPE, "oi", outer).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "oo", outer).unwrap(),
        );
        for (n, d, net) in [("in", PortDir::Input, oi), ("out", PortDir::Output, oo)] {
            let p = t.add_port(outer, n, None, d).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let b = t
            .add_inst(craft_db::ROOT_SCOPE, "blk", outer, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("in", oi), ("out", oo)] {
            let pin = t.add_pin(b, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let (a, z) = (
            t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "z", top).unwrap(),
        );
        for (n, d, net) in [("i", PortDir::Input, a), ("o", PortDir::Output, z)] {
            let p = t.add_port(top, n, None, d).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let u = t
            .add_inst(craft_db::ROOT_SCOPE, "u_o", top, MasterRef::Module(outer))
            .unwrap();
        for (port, net) in [("in", a), ("out", z)] {
            let pin = t.add_pin(u, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        craft_db::flatten::set_block(t, "sub").unwrap();
        craft_db::flatten::flatten(t).unwrap();
    });
    fx
}

/// A sink that is a pin of a block that stays a module is what is below that pin.
#[test]
fn a_sink_that_is_a_pin_of_a_kept_block_reads_the_pins_below_it() {
    let fx = kept_block();
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins u_o/in]\n"),
    ));
    assert_eq!(
        r.exceptions[0].through[0].pins,
        [vertex(&fx, "u_o/blk/c/A")]
    );
}

/// [`crossing`] after the inline of flat synthesis: `u_x` is a scope of the record with no
/// border (state dissolved), as the stage `map` writes it, and the netlist has no pin of it.
fn crossing_dissolved() -> Fixture {
    crossing_dissolved_at(None)
}

/// [`crossing_dissolved`] whose record says that the stage `lower` saw `files` constraint files
/// when it chose the pins to keep.
fn crossing_dissolved_at(files: Option<u32>) -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        // The flat design of `crossing` with its scope `u_x` dissolved by the inline: the cell `c`
        // lies in it, and no pin of it is left.
        let ux = t
            .add_scope(
                craft_core::id::ScopeId::ROOT,
                top,
                "u_x",
                &craft_db::ScopeInfo {
                    module: "sub",
                    def: "sub",
                    state: craft_core::scope::ScopeState::Dissolved,
                    before_cells: 0,
                    seq: 0,
                },
            )
            .unwrap();
        let nets: Vec<_> = ["a", "n", "b", "c2"]
            .iter()
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
            .collect();
        let (a, n, b, c2) = (nets[0], nets[1], nets[2], nets[3]);
        for (name, dir, net) in [
            ("i", PortDir::Input, a),
            ("o1", PortDir::Output, b),
            ("o2", PortDir::Output, c2),
        ] {
            let p = t.add_port(top, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, top, "ga", inv, &[("A", a), ("Y", n)]);
        leaf(t, top, "gb", inv, &[("A", n), ("Y", b)]);
        let c = t.add_inst(ux, "c", top, MasterRef::LibCell(inv)).unwrap();
        for (port, net) in [("A", n), ("Y", c2)] {
            let pin = t.add_pin(c, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let rec = craft_db::HierRecord::default().with_rooted(true);
        let rec = files.map_or(rec.clone(), |n| rec.with_pin_files(n));
        t.set_extension(std::sync::Arc::new(rec)).unwrap();
    });
    fx
}

/// A constraint file stored after the stage `lower` that names a pin of a dissolved scope has a
/// code of its own, and says which file; a file stored before it, or a record that holds no look
/// of `lower`, gives `TIM0241` and never says "after".
#[test]
fn a_pin_named_by_a_file_stored_after_lower_has_its_own_error() {
    let clock = format!("{U}create_clock -name c -period 10 [get_pins u_x/out]\n");
    let two = |fx: &Fixture, text: &str| {
        run_with(
            fx,
            &parse(&[("early.sdc", U), ("late.sdc", text)]),
            fx.snap().design.libs.clone().as_deref(),
        )
    };
    let body = clock.as_str();
    // `lower` saw one file: the second one is late, the first is not.
    let fx = crossing_dissolved_at(Some(1));
    let d = err(two(&fx, body));
    assert_eq!(codes(&d), [PIN_LATE.as_str()], "{d:?}");
    assert!(
        d[0].message.contains("`u_x/out`")
            && d[0].message.contains("`late.sdc`")
            && d[0].message.contains("stored after the stage `lower`"),
        "{}",
        d[0].message
    );
    // `lower` saw no file: even the first one is late.
    let d = err(run(&crossing_dissolved_at(Some(0)), &clock));
    assert_eq!(codes(&d), [PIN_LATE.as_str()], "{d:?}");
    let d = err(run(&fx, &clock));
    assert_eq!(
        codes(&d),
        [PIN_NOT_KEPT.as_str()],
        "the first file is early: {d:?}"
    );
    // `lower` saw both files, or none was recorded: the pin was not kept for another reason.
    for files in [Some(2), None] {
        let fx = crossing_dissolved_at(files);
        let d = err(two(&fx, body));
        assert_eq!(codes(&d), [PIN_NOT_KEPT.as_str()], "{files:?}: {d:?}");
        assert!(
            !d[0].message.contains("after the stage"),
            "{}",
            d[0].message
        );
    }
}

/// The timer reads the files of one mode, and `lower` counted the files of every mode: a file is
/// late by its stored index, not by its index inside the mode.
#[test]
fn a_late_file_of_a_mode_is_late_by_its_stored_index() {
    let clock = format!("{U}create_clock -name c -period 10 [get_pins u_x/out]\n");
    let cmds = |text: &str, name: &str| sc_io::sdc::read(text.as_bytes(), name).unwrap().0;
    // `lower` saw `seen` files; the pin is named by the second file of the mode `a`, which is
    // the third stored one.
    let code = |seen: u32| {
        let mut fx = crossing_dissolved_at(Some(seen));
        fx.edit(|t| {
            for (name, mode, text) in [
                ("a0.sdc", "a", U),
                ("b0.sdc", "b", U),
                ("a1.sdc", "a", clock.as_str()),
            ] {
                t.add_constraints(name, mode, cmds(text, name)).unwrap();
            }
        });
        let k = crate::knobs::TimingKnobs::default();
        let w = crate::knobs::WireKnobs::default();
        let job = Job::new(None);
        // A timer of the scenarios of the mode, and one of the mode in the first corner.
        let d = crate::timer::Timer::new_in_mode(&fx.snap(), "a", &k, &w, &job)
            .err()
            .unwrap();
        let clocks = crate::skew::ClockNetworkTimer::new_in_mode(&fx.snap(), "a", &k, &w, &job)
            .err()
            .unwrap();
        assert_eq!(clocks.code(), d.code());
        (d.code().as_str().to_owned(), d.message.clone())
    };
    let (late, message) = code(2);
    assert_eq!(late, PIN_LATE.as_str(), "{message}");
    assert!(message.contains("`a1.sdc`"), "{message}");
    let (early, message) = code(3);
    assert_eq!(early, PIN_NOT_KEPT.as_str(), "{message}");
}

/// A constraint on a pin of a scope that synthesis dissolved is told so, not that the name
/// matches nothing; a name that matches nothing in any scope, a cell query in the same scope
/// and the same pin of a flattened netlist (whose border is recorded) are unchanged.
#[test]
fn a_pin_of_a_dissolved_scope_has_its_own_error() {
    let fx = crossing_dissolved();
    let clock_at = |pin: &str| format!("{U}create_clock -name c -period 10 [get_pins {pin}]\n");
    for pin in ["u_x/out", "u_x/ou?"] {
        let d = err(run(&fx, &clock_at(pin)));
        assert_eq!(codes(&d), [PIN_NOT_KEPT.as_str()], "{pin}: {d:?}");
        assert!(
            d[0].message.contains(&format!("`{pin}`"))
                && d[0].message.contains("scope `u_x`")
                && d[0].message.contains("was not kept"),
            "{}",
            d[0].message
        );
    }
    // A bare name in a `-through` list reads as a pin too.
    let d = err(run(&fx, &format!("{U}set_false_path -through u_x/out\n")));
    assert_eq!(codes(&d), [PIN_NOT_KEPT.as_str()], "{d:?}");
    // A scope the record does not know, a wildcard before the scope and a cell query are the
    // old error.
    for text in [
        clock_at("u_y/out"),
        clock_at("u*/out"),
        clock_at("u_x/zz*/A"),
        format!("{U}set_false_path -through [get_cells u_x/nothing]\n"),
    ] {
        let d = err(run(&fx, &text));
        assert_eq!(codes(&d), [QUERY_EMPTY.as_str()], "{text}: {d:?}");
    }
    // The flattened design keeps the border in its record: the pin resolves, and a name that is
    // not a pin of it is still the old error.
    let flat = crossing_flat();
    let (r, _) = ok(run(&flat, &clock_at("u_x/out")));
    assert_eq!(sources_of(&r), [vertex(&flat, "o2")]);
    let d = err(run(&flat, &clock_at("u_x/nothing")));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()], "{d:?}");
}

/// [`crossing`] as flat synthesis leaves it when the constraints named the pins `in` and `out` of
/// `u_x`: the scope is dissolved, the cells are flat, and a buffer stands where each pin was
/// (`u_x/in$pin`, `u_x/out$pin`), with a row of the record. The nets the buffers drive are named
/// like the pins (`u_x/in`, `u_x/out`), as the nets of a flat netlist are, so a bare name finds
/// the pin and the net, which are one object. With `tied` the net that drives the buffer of `in`
/// is a constant.
fn crossing_buffered(tied: bool) -> Fixture {
    let mut fx = Fixture::new();
    let (inv, buf) = (fx.cell("INV"), fx.cell("BUF"));
    let top = fx.top;
    fx.edit(|t| {
        let ux = t
            .add_scope(
                craft_core::id::ScopeId::ROOT,
                top,
                "u_x",
                &craft_db::ScopeInfo {
                    module: "sub",
                    def: "sub",
                    state: craft_core::scope::ScopeState::Dissolved,
                    before_cells: 0,
                    seq: 0,
                },
            )
            .unwrap();
        let nets: Vec<_> = [
            (craft_core::id::ScopeId::ROOT, "a"),
            (craft_core::id::ScopeId::ROOT, "n"),
            (ux, "in"),
            (craft_core::id::ScopeId::ROOT, "y"),
            (craft_core::id::ScopeId::ROOT, "b"),
            (ux, "out"),
        ]
        .iter()
        .map(|&(s, n)| t.add_net(s, n, top).unwrap())
        .collect();
        let (a, n, nm, y, b, c2) = (nets[0], nets[1], nets[2], nets[3], nets[4], nets[5]);
        for (name, dir, net) in [
            ("i", PortDir::Input, a),
            ("o1", PortDir::Output, b),
            ("o2", PortDir::Output, c2),
        ] {
            let p = t.add_port(top, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, top, "ga", inv, &[("A", a), ("Y", n)]);
        leaf(t, top, "gb", inv, &[("A", n), ("Y", b)]);
        leaf(t, top, "u_x/in$pin", buf, &[("A", n), ("Y", nm)]);
        leaf(t, top, "u_x/c", inv, &[("A", nm), ("Y", y)]);
        leaf(t, top, "u_x/out$pin", buf, &[("A", y), ("Y", c2)]);
        if tied {
            t.set_net_constant(n, Some(true)).unwrap();
        }
        let rows = [("in", false, "u_x/in$pin"), ("out", true, "u_x/out$pin")].map(
            |(port, output, cell)| craft_db::hierarchy::NewBuffer {
                scope: 1,
                port,
                bit: None,
                output,
                cell,
            },
        );
        t.set_extension(std::sync::Arc::new(
            craft_db::HierRecord::default()
                .with_rooted(true)
                .with_buffers(&rows),
        ))
        .unwrap();
    });
    fx
}

/// The pin of a dissolved scope that a boundary buffer keeps is the output pin of the buffer, by
/// the same patterns as any other pin: its name, a wildcard, `-hierarchical` and a bare name. A
/// pin of the scope that no buffer keeps stays `TIM0241`.
#[test]
fn a_kept_pin_of_a_dissolved_scope_is_the_output_pin_of_its_buffer() {
    let fx = crossing_buffered(false);
    let through = |text: &str| {
        let (r, _) = ok(run(&fx, &format!("{U}{text}")));
        r.exceptions[0].through[0].pins.clone()
    };
    let out = vertex(&fx, "u_x/out$pin/Y");
    let inp = vertex(&fx, "u_x/in$pin/Y");
    assert_eq!(
        through("set_false_path -through [get_pins u_x/out]\n"),
        [out]
    );
    assert_eq!(
        through("set_false_path -through [get_pins u_x/in]\n"),
        [inp]
    );
    assert_eq!(through("set_false_path -through u_x/out\n"), [out]);
    assert_eq!(
        through("set_false_path -through [get_pins u_x/ou?]\n"),
        [out]
    );
    assert_eq!(
        through("set_false_path -through [get_pins -hierarchical out]\n"),
        [out]
    );
    let mut both = through("set_false_path -through [get_pins u_x/*]\n");
    both.sort_unstable();
    assert!(both.contains(&out) && both.contains(&inp), "{both:?}");
    // A clock at the pin starts at the buffer output, which the loads inside the scope read.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins u_x/in]\n"),
    ));
    assert_eq!(sources_of(&r), [inp]);
    // The buffer is a pin of the netlist as well, by its cell name.
    assert_eq!(
        through("set_false_path -through [get_pins {u_x/out$pin/Y}]\n"),
        [out]
    );
    // A pin of the scope that no buffer keeps is told apart from a name that matches nothing.
    let d = err(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins u_x/other]\n"),
    ));
    assert_eq!(codes(&d), [PIN_NOT_KEPT.as_str()], "{d:?}");
    assert!(d[0].message.contains("was not kept"), "{}", d[0].message);
}

/// A kept pin that a constant drives is a warning of its own and the constraint on it is dropped:
/// a command whose list loses every object is not applied, one that loses some keeps the rest.
#[test]
fn a_kept_pin_driven_by_a_constant_is_a_warning_and_the_constraint_is_dropped() {
    let fx = crossing_buffered(true);
    let (r, d) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins u_x/in]\n"),
    ));
    assert_eq!(r.clocks.len(), 0);
    let w = only(&d, PIN_CONSTANT.as_str());
    assert_eq!(w.severity(), Severity::Warning);
    assert!(
        w.message.contains("`u_x/in$pin/Y`") && w.message.contains("driven by a constant"),
        "{}",
        w.message
    );
    // A through list that keeps one pin keeps the exception on that pin.
    let (r, d) = ok(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins {{u_x/in u_x/out}}]\n"),
    ));
    only(&d, PIN_CONSTANT.as_str());
    assert_eq!(
        r.exceptions[0].through[0].pins,
        [vertex(&fx, "u_x/out$pin/Y")]
    );
    // A bare name is dropped the same way, and no error follows.
    let (r, d) = ok(run(&fx, &format!("{U}set_false_path -through u_x/in\n")));
    assert_eq!(r.exceptions.len(), 0);
    only(&d, PIN_CONSTANT.as_str());
    // The pin of the same design that a signal drives is not dropped.
    let (r, d) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins u_x/out]\n"),
    ));
    assert_eq!(sources_of(&r), [vertex(&fx, "u_x/out$pin/Y")]);
    assert!(!codes(&d).contains(&PIN_CONSTANT.as_str()), "{d:?}");
}

#[test]
fn through_lists_and_edges_of_different_number_are_an_error() {
    let fx = crossing();
    let mut c = parse(&[(
        "t.sdc",
        &format!("{U}set_false_path -through [get_pins ga/Y] -through [get_pins gb/Y]\n"),
    )]);
    let libs = fx.snap().design.libs.clone();
    // As read, the two lists have two edges.
    ok(run_with(&fx, &c, libs.as_deref()));
    let Cmd::SetFalsePath { path, .. } = &mut c.cmds[1].cmd else {
        panic!("{:?}", c.cmds);
    };
    path.through_rf.pop();
    let d = err(run_with(&fx, &c, libs.as_deref()));
    assert_eq!(codes(&d), [EXC_THROUGH_EDGES.as_str()]);
    assert!(
        d[0].message
            .contains("2 `-through` lists and 1 `-through` edges"),
        "{}",
        d[0].message
    );
}

/// `sub` passes `in` to `out` on one net and has an inverter `c` reading it; in `top` the inverter
/// `ga` drives the net `n` (pin `in`), which feeds the inverter `gd` (to `o2`); the pin `out` is
/// on the net `nb` that feeds `gb` (to `o1`). One flat net: driven outside, with `c/A` inside and
/// `gd/A`, `gb/A` outside.
fn feed_through() -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
        let z = t.add_net(craft_db::ROOT_SCOPE, "z", sub).unwrap();
        let pin = t.add_port(sub, "in", None, PortDir::Input).unwrap();
        let pout = t.add_port(sub, "out", None, PortDir::Output).unwrap();
        t.connect_port(pin, Some(m)).unwrap();
        t.connect_port(pout, Some(m)).unwrap();
        leaf(t, sub, "c", inv, &[("A", m), ("Y", z)]);
        let nets: Vec<_> = ["a", "n", "nb", "b2", "o2n"]
            .iter()
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
            .collect();
        for (name, dir, net) in [
            ("i", PortDir::Input, nets[0]),
            ("o1", PortDir::Output, nets[3]),
            ("o2", PortDir::Output, nets[4]),
        ] {
            let p = t.add_port(top, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, top, "ga", inv, &[("A", nets[0]), ("Y", nets[1])]);
        leaf(t, top, "gd", inv, &[("A", nets[1]), ("Y", nets[4])]);
        leaf(t, top, "gb", inv, &[("A", nets[2]), ("Y", nets[3])]);
        let ux = t
            .add_inst(craft_db::ROOT_SCOPE, "u_x", top, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("in", nets[1]), ("out", nets[2])] {
            let pin = t.add_pin(ux, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    });
    fx
}

#[test]
fn a_through_pin_of_a_feed_through_is_the_pins_across_its_border_by_the_direction_of_its_port() {
    let fx = feed_through();
    let through = |pin: &str| {
        let (r, _) = ok(run(
            &fx,
            &format!("{U}set_false_path -through [get_pins {pin}]\n"),
        ));
        let mut v = r.exceptions[0].through[0].pins.clone();
        v.sort_unstable();
        v
    };
    let sorted = |names: &[&str]| {
        let mut v: Vec<_> = names.iter().map(|n| vertex(&fx, n)).collect();
        v.sort_unstable();
        v
    };
    // The input pin leads inside, to what its port reaches without leaving by another port
    // (the port `out` is on the same net inside, and it is not left by). The output pin leads
    // to the net of the pin in the parent: `gb/A`. `gd/A` is on the net before `u_x/in`, and no
    // path to it passes `u_x/out`.
    assert_eq!(through("u_x/in"), sorted(&["u_x/c/A"]));
    assert_eq!(through("u_x/out"), sorted(&["gb/A"]));
}

/// `u` has two inputs, `in1` and `in2`, on the same net of the parent, and inside the inverter
/// `c1` is on `in1` and `c2` on `in2`.
#[test]
fn two_pins_of_one_instance_on_one_net_lead_to_their_own_sinks() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let (m1, m2) = (
            t.add_net(craft_db::ROOT_SCOPE, "m1", sub).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "m2", sub).unwrap(),
        );
        let (z1, z2) = (
            t.add_net(craft_db::ROOT_SCOPE, "z1", sub).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "z2", sub).unwrap(),
        );
        for (name, net) in [("in1", m1), ("in2", m2)] {
            let p = t.add_port(sub, name, None, PortDir::Input).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, sub, "c1", inv, &[("A", m1), ("Y", z1)]);
        leaf(t, sub, "c2", inv, &[("A", m2), ("Y", z2)]);
        let n = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
        let p = t.add_port(top, "i", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let u = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(sub))
            .unwrap();
        for port in ["in1", "in2"] {
            let pin = t.add_pin(u, port).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
    });
    for (pin, sink) in [("u/in1", "u/c1/A"), ("u/in2", "u/c2/A")] {
        let (r, _) = ok(run(
            &fx,
            &format!("{U}set_false_path -through [get_pins {pin}]\n"),
        ));
        assert_eq!(
            r.exceptions[0].through[0].pins,
            [vertex(&fx, sink)],
            "{pin}"
        );
    }
}

/// The output `out` of `u` is on a parent net that its input `in2` is on too: a path through
/// `u/out` goes back into `u` and to `c2` inside, and on to `gb`.
#[test]
fn an_output_looped_back_into_its_instance_reaches_what_is_inside_by_the_other_pin() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let ids: Vec<_> = ["m", "y", "m2", "z"]
            .iter()
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, sub).unwrap())
            .collect();
        for (name, dir, net) in [
            ("in", PortDir::Input, ids[0]),
            ("out", PortDir::Output, ids[1]),
            ("in2", PortDir::Input, ids[2]),
        ] {
            let p = t.add_port(sub, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, sub, "c1", inv, &[("A", ids[0]), ("Y", ids[1])]);
        leaf(t, sub, "c2", inv, &[("A", ids[2]), ("Y", ids[3])]);
        let (a, lp, b) = (
            t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "lp", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap(),
        );
        let p = t.add_port(top, "i", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(a)).unwrap();
        let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
        t.connect_port(o, Some(b)).unwrap();
        leaf(t, top, "gb", inv, &[("A", lp), ("Y", b)]);
        let u = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("in", a), ("out", lp), ("in2", lp)] {
            let pin = t.add_pin(u, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    });
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_false_path -through [get_pins u/out]\n"),
    ));
    let mut want = vec![vertex(&fx, "gb/A"), vertex(&fx, "u/c2/A")];
    want.sort_unstable();
    let mut got = r.exceptions[0].through[0].pins.clone();
    got.sort_unstable();
    assert_eq!(got, want);
}

/// As `crossing`, and the inverter `d` inside `u_x` also reads the net the pin `out` is on.
#[test]
fn a_clock_at_an_output_hierarchy_pin_reaches_the_sinks_outside_only() {
    let fx = crossing_with(true);
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins u_x/out]\n"),
    ));
    // Not the driver `u_x/c/Y`, not the sink `u_x/d/A` that shares its net inside.
    assert_eq!(sources_of(&r), [vertex(&fx, "o2")]);
}

#[test]
fn a_query_inside_a_through_list_reads_a_hierarchy_pin_as_its_net() {
    let fx = crossing();
    // `get_nets -of_objects u_x/in` is the net `n`, and through it is the driver and the sinks.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_false_path -through [get_nets -of_objects [get_pins u_x/in]]\n"),
    ));
    let pins = &r.exceptions[0].through[0].pins;
    for p in ["ga/Y", "gb/A", "u_x/c/A"] {
        assert!(pins.contains(&vertex(&fx, p)), "{p} in {pins:?}");
    }
}

#[test]
fn a_through_hierarchy_pin_is_the_pins_across_its_border() {
    let fx = crossing();
    let through = |pin: &str| {
        let (r, _) = ok(run(
            &fx,
            &format!("{U}set_false_path -through [get_pins {pin}]\n"),
        ));
        r.exceptions[0].through[0].pins.clone()
    };
    // The net `n` is driven by `ga/Y` outside the instance and feeds `gb/A` outside and
    // `u_x/c/A` inside: through `u_x/in` is the sink inside, not the driver, not `gb/A`, so
    // the path `ga` to `gb` is not a path through the pin.
    assert_eq!(through("u_x/in"), [vertex(&fx, "u_x/c/A")]);
    // The net `c2` is driven inside: through `u_x/out` is the sink outside, the port `o2`.
    assert_eq!(through("u_x/out"), [vertex(&fx, "o2")]);
    // A clock defined at the pin enters across the border too.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins u_x/in]\n"),
    ));
    assert_eq!(sources_of(&r), [vertex(&fx, "u_x/c/A")]);
    let (r, _) = ok(run(
        &fx,
        &format!("{U}create_clock -name c -period 10 [get_pins u_x/out]\n"),
    ));
    assert_eq!(sources_of(&r), [vertex(&fx, "o2")]);
    // A command that takes a pin otherwise gets the driver of the net.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_sense -stop_propagation [get_pins u_x/in]\n"),
    ));
    assert_eq!(
        r.sense.iter().map(|s| s.vertex).collect::<Vec<_>>(),
        [vertex(&fx, "ga/Y")]
    );
}

#[test]
fn load_of_is_the_capacitance_of_the_library_pin() {
    let fx = design();
    let o = vertex(&fx, "o");
    let libs = crate::testdb::libs();
    let lib = packed();
    let inv = libs.cell("INV").unwrap();
    let cap = lib.pin_cap_ff(inv, 0, Rf::Rise);
    assert!(cap > 0.0);
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_load [load_of lib/INV/A] [get_ports o]\n"),
    ));
    assert_eq!(r.out_load, [(o, [cap, cap])]);
    // Not a library pin, a pin the cell does not have, and another library.
    for (pin, msg) in [
        ("lib/INV/Z", "cell `INV` has no pin `Z`"),
        ("lib/NOPE/A", "no library cell `NOPE`"),
        (
            "other/INV/A",
            "cell `INV` is in library `lib`, not in `other`",
        ),
    ] {
        let d = err(run(
            &fx,
            &format!("{U}set_load [load_of {pin}] [get_ports o]\n"),
        ));
        assert_eq!(codes(&d), [LIB_PIN_UNKNOWN.as_str()], "{pin}");
        assert!(d[0].message.contains(msg), "{pin}: {}", d[0].message);
    }
    // The value is a value of `set_load` only.
    let d = err(run(
        &fx,
        &format!("{U}set_propagated_clock [load_of lib/INV/A]\n"),
    ));
    assert_eq!(codes(&d), [LOAD_OF_OUTSIDE_LOAD.as_str()]);
    assert!(d[0].message.contains("`set_load` only"), "{}", d[0].message);
}

#[test]
fn load_of_reads_the_library_the_command_names() {
    // A second library of the set with a cell of the same name and larger pin capacitances,
    // as another corner would have.
    let mut set = crate::testdb::libs();
    let mut big = (*set.libs[0].library).clone();
    big.name = "big".to_owned();
    for m in &mut big.masters {
        for p in &mut m.pins {
            p.cap_ff *= 4.0;
            p.rise_cap_ff = p.rise_cap_ff.map(|c| c * 4.0);
            p.fall_cap_ff = p.fall_cap_ff.map(|c| c * 4.0);
        }
    }
    set.libs.push(craft_db::LoadedLib {
        path: "big.sclib".to_owned(),
        digest: [7; 32],
        library: std::sync::Arc::new(big),
    });
    let lib = crate::delay::PackedLib::build(&set).unwrap().0;
    let id = |l: &str| set.cell_in(l, "INV").unwrap();
    assert_ne!(id("lib"), id("big"));
    let cap = |l: &str| lib.pin_cap_ff(id(l), 0, Rf::Rise);
    assert!(cap("big") > cap("lib"));
    let get = |pin: &str| super::io::lib_pin_cap(Some(&set), &lib, pin, MinMax::Max);
    // Each library gives its own pin, not the first cell of that name.
    assert_eq!(get("lib/INV/A").unwrap(), cap("lib"));
    assert_eq!(get("big/INV/A").unwrap(), cap("big"));
    // `TIM0229` only when the library named lacks the pin.
    let e = get("big/INV/Z").unwrap_err();
    assert!(e.contains("cell `INV` has no pin `Z`"), "{e}");
    let e = get("gone/INV/A").unwrap_err();
    assert!(
        e.contains("no library cell `INV`") || e.contains("not in `gone`"),
        "{e}"
    );
}

#[test]
fn set_sense_is_resolved_to_pins_and_clocks() {
    let fx = design();
    let (a, y) = (vertex(&fx, "u1/g/A"), vertex(&fx, "u1/g/Y"));
    let (r, d) = ok(run(
        &fx,
        &format!(
            "{U}{CLK}set_sense -stop_propagation -clocks clk [get_pins u1/g/A]\nset_clock_sense -negative u1/g/Y\n"
        ),
    ));
    assert!(d.iter().all(|d| d.severity() == Severity::Note), "{d:?}");
    assert_eq!(
        r.sense,
        [
            SenseRec {
                vertex: a,
                kind: SenseKind::Stop,
                clocks: vec![ClockId(0)]
            },
            SenseRec {
                vertex: y,
                kind: SenseKind::Negative,
                clocks: vec![]
            },
        ]
    );
    // A name with wildcards is the pattern of the pins, with a note.
    let (r, d) = ok(run(
        &fx,
        &format!("{U}set_sense -stop_propagation u1/g/*\n"),
    ));
    assert_eq!(
        r.sense
            .iter()
            .map(|s| (s.vertex, s.kind))
            .collect::<Vec<_>>(),
        [(a, SenseKind::Stop), (y, SenseKind::Stop)]
    );
    let note = only(&d, NAME_READ_AS_PATTERN.as_str());
    assert!(note.message.contains("`u1/g/*`"), "{}", note.message);
    // What the timer does not apply.
    for (cmd, msg) in [
        (
            "set_sense -type data -positive u1/g/A",
            "`set_sense -type data`",
        ),
        (
            "set_sense -stop_propagation -clock_leaf u1/g/A",
            "`set_sense -clock_leaf`",
        ),
    ] {
        let d = err(run(&fx, &format!("{U}{cmd}\n")));
        assert_eq!(codes(&d), [CONSTRAINT_UNRESOLVED.as_str()], "{cmd}");
        assert!(d[0].message.contains(msg), "{cmd}: {}", d[0].message);
    }
    // A pin that is not there is an error like any other.
    let d = err(run(&fx, &format!("{U}set_sense -positive u1/g/Z\n")));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
}

#[test]
fn disabling_the_gating_check_names_the_objects_and_changes_nothing() {
    let fx = design();
    let (_, d) = ok(run(
        &fx,
        &format!("{U}set_disable_clock_gating_check [get_pins u1/g/*]\n"),
    ));
    let note = only(&d, GATING_CHECK_NONE.as_str());
    assert!(note.message.contains("names 2 objects"), "{}", note.message);
    assert!(
        note.message.contains("no clock gating checks"),
        "{}",
        note.message
    );
    let d = err(run(
        &fx,
        &format!("{U}set_disable_clock_gating_check [get_cells nothing]\n"),
    ));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
}

#[test]
fn dont_touch_resolves_cells_and_nets_in_command_order() {
    use crate::cons::{Touch, TouchRec};
    let fx = design();
    let (r, d) = ok(run(
        &fx,
        &format!(
            "{U}set_dont_touch [get_cells u1/g]\nset_dont_touch [get_nets a] true\n\
             set_dont_touch [get_cells u1/g] false\n"
        ),
    ));
    let _ = d;
    let [c1, n1, c2] = &r.dont_touch[..] else {
        panic!("{:?}", r.dont_touch);
    };
    assert!(matches!(c1.object, Touch::Cell(_)) && c1.value);
    assert!(matches!(n1.object, Touch::Net(_)) && n1.value);
    assert_eq!(
        *c2,
        TouchRec {
            value: false,
            ..*c1
        }
    );
    // A name that is no cell and no net is an error like any other.
    let d = err(run(
        &fx,
        &format!("{U}set_dont_touch [get_cells nothing]\n"),
    ));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
}

/// The resolution reads the net on the input of a boundary buffer (a constant on it drops the
/// pin): the net is in the log, so an edit that touches it builds the resolution again, whether
/// or not the constants of the design force that.
#[test]
fn the_net_on_the_input_of_a_boundary_buffer_is_in_the_log() {
    let fx = crossing_buffered(false);
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: Some(&input),
    };
    let log = |text: &str| {
        let (_, _, l) = crate::cons::resolve_logged(
            &parse(&[("t.sdc", text)]),
            src.objects(),
            &g,
            &lib,
            None,
            clk,
        )
        .unwrap();
        l
    };
    // A pin of a leaf cell reads no net: nothing of it is a net in the log.
    let l = log(&format!("{U}set_false_path -through [get_pins ga/A]\n"));
    assert_eq!(l.nets().count(), 0);
    // The kept pin reads the net on its buffer's input (`n`), once.
    let l = log(&format!("{U}set_false_path -through [get_pins u_x/in]\n"));
    assert_eq!(l.nets().count(), 1, "{:?}", l.nets().collect::<Vec<_>>());
}

#[test]
fn a_query_that_read_the_connectivity_is_in_the_log() {
    let fx = design();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let log = |text: &str, topo: bool| {
        let clk = ClockCx {
            names: src.names(),
            kinds: &kinds,
            topo: topo.then_some(&input),
        };
        crate::cons::resolve_logged(
            &parse(&[("t.sdc", text)]),
            src.objects(),
            &g,
            &lib,
            None,
            clk,
        )
    };
    let (_, _, l) = log(
        &format!("{U}set_propagated_clock [get_pins u1/g/A]\n"),
        true,
    )
    .unwrap();
    assert_eq!(l.nets().count(), 0);
    let (_, _, l) = log(
        &format!("{U}set_propagated_clock [get_pins -of_objects [get_nets a]]\n"),
        true,
    )
    .unwrap();
    // The net the query read, and the pins of it are the objects the query returns.
    assert!(l.nets().count() > 0);
    // Without the connectivity such a query is `TIM0227`, and nothing is guessed.
    let d = log(
        &format!("{U}set_propagated_clock [get_pins -of_objects [get_nets a]]\n"),
        false,
    )
    .unwrap_err();
    let d: Vec<_> = d
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert_eq!(codes(&d), [CONNECTIVITY_REQUIRED.as_str()]);
    assert!(
        d[0].message.contains("needs the connectivity"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_hierarchy_pin_is_its_net_and_a_command_that_takes_pins_gets_the_driver() {
    let fx = design();
    let (i, a, y) = (
        vertex(&fx, "i"),
        vertex(&fx, "u1/g/A"),
        vertex(&fx, "u1/g/Y"),
    );
    // `u1/p` is the port of the instance that net `a` is on, `u1/q` the one on net `b`.
    let (v, _) = pins_of(&fx, "[get_pins u1/p]").unwrap();
    assert_eq!(v, [i]);
    let (v, _) = pins_of(&fx, "[get_pins u1/q]").unwrap();
    assert_eq!(v, [y]);
    let (v, _) = pins_of(&fx, "u1/q").unwrap();
    assert_eq!(v, [y]);
    // A sense at the pin is a sense at the pin that drives its net.
    let (r, _) = ok(run(
        &fx,
        &format!("{U}set_sense -stop_propagation [get_pins u1/q]\n"),
    ));
    assert_eq!(r.sense.iter().map(|s| s.vertex).collect::<Vec<_>>(), [y]);
    // A query with a filter reads leaf pins only.
    let (v, _) = pins_of(&fx, "[get_pins -hierarchical -filter {name == A}]").unwrap();
    assert_eq!(v, [a]);
    // A pin that is no pin of an instance is still `TIM0201`.
    let e = pins_of(&fx, "[get_pins u1/zz]").unwrap_err();
    assert_eq!(codes(&e), [QUERY_EMPTY.as_str()]);
    // Without the connectivity a pin command cannot take the driver.
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: None,
    };
    let c = parse(&[(
        "t.sdc",
        &format!("{U}set_propagated_clock [get_pins u1/p]\n"),
    )]);
    let d = resolve(&c, src.objects(), &g, &lib, None, clk).unwrap_err();
    let d: Vec<_> = d
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert_eq!(codes(&d), [CONNECTIVITY_REQUIRED.as_str()]);
    assert!(
        d[0].message
            .contains("a hierarchy pin needs the connectivity"),
        "{}",
        d[0].message
    );
}

#[test]
fn the_pin_of_a_bit_of_a_vector_port_of_an_instance_is_named_with_its_bit() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let sub = t.add_module("sub");
        let n = t.add_net(craft_db::ROOT_SCOPE, "n", sub).unwrap();
        let m = t
            .add_net_bit(craft_db::ROOT_SCOPE, "q", Some(1), sub)
            .unwrap();
        let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        let q = t.add_port(sub, "q", Some(1), PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        t.connect_port(q, Some(m)).unwrap();
        leaf(t, sub, "g", inv, &[("A", n), ("Y", m)]);
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
        let b = t
            .add_net_bit(craft_db::ROOT_SCOPE, "b", Some(1), top)
            .unwrap();
        let i = t.add_port(top, "i", None, PortDir::Input).unwrap();
        let o = t.add_port(top, "o", Some(1), PortDir::Output).unwrap();
        t.connect_port(i, Some(a)).unwrap();
        t.connect_port(o, Some(b)).unwrap();
        let u1 = t
            .add_inst(craft_db::ROOT_SCOPE, "u1", top, MasterRef::Module(sub))
            .unwrap();
        let pin = t.add_pin(u1, "p").unwrap();
        t.connect(pin, Some(a)).unwrap();
        let pin = t.add_pin_bit(u1, "q", Some(1)).unwrap();
        t.connect(pin, Some(b)).unwrap();
    });
    let y = vertex(&fx, "u1/g/Y");
    let (v, _) = pins_of(&fx, "[get_pins {u1/q[1]}]").unwrap();
    assert_eq!(v, [y]);
    // The same name is a net and a pin of the instance: one object, not an ambiguity.
    let (v, _) = pins_of(&fx, "[get_pins -of_objects {u1/q[1]}]").unwrap();
    assert_eq!(v, [y]);
    // The name of the vector alone is not the name of a pin.
    let e = pins_of(&fx, "[get_pins u1/q]").unwrap_err();
    assert_eq!(codes(&e), [QUERY_EMPTY.as_str()]);
}

#[test]
fn a_bare_name_with_wildcards_is_a_pattern_of_every_kind_that_matches() {
    let fx = design();
    // `i*` matches the port `i` only; `u1/g*` the cell and its pins' names are not matched.
    let text = format!("{U}{CLK}set_false_path -from i* -to o\n");
    let (r, d) = ok(run(&fx, &text));
    assert_eq!(r.exceptions.len(), 2);
    let note = only(&d, NAME_READ_AS_PATTERN.as_str());
    assert!(
        note.message
            .contains("`i*` has wildcards and is read as a pattern"),
        "{}",
        note.message
    );
    // A pattern that matches a port and a cell names both, and no `TIM0204`.
    let text = format!("{U}{CLK}set_false_path -from [get_clocks clk] -through u1* -to o\n");
    let (r, _) = ok(run(&fx, &text));
    assert_eq!(r.exceptions[0].through.len(), 1);
    // A pattern that matches nothing is `TIM0201` like any other.
    let text = format!("{U}{CLK}set_false_path -from nothing* -to o\n");
    let d = err(run(&fx, &text));
    assert_eq!(codes(&d), [QUERY_EMPTY.as_str()]);
    // A name without wildcards is read as written, and no note is given.
    let text = format!("{U}{CLK}set_false_path -from i -to o\n");
    let (_, d) = ok(run(&fx, &text));
    assert!(
        d.iter()
            .all(|d| d.code().as_str() != NAME_READ_AS_PATTERN.as_str()),
        "{d:?}"
    );
}

#[test]
fn and_and_or_are_the_words_of_the_filter_operators() {
    let fx = design();
    let y = vertex(&fx, "u1/g/Y");
    let q = |f: &str| pins_of(&fx, &format!("[get_pins -hierarchical -filter {{{f}}}]"));
    let (v, _) = q("@pin_direction == out and name == Y").unwrap();
    assert_eq!(v, [y]);
    let (v, _) = q("name == Y or name == A").unwrap();
    assert_eq!(v.len(), 2);
    // A word that is not an operator is a value or an attribute, not a silent `&&`.
    let e = q("name == Y android name == A").unwrap_err();
    assert_eq!(codes(&e), [FILTER_SYNTAX.as_str()]);
    // A filter is shown in the message of a query that finds nothing.
    let e = q("name == Nothing").unwrap_err();
    assert!(
        e[0].message.contains("get_pins -filter {name == Nothing}"),
        "{}",
        e[0].message
    );
}

#[test]
fn flat_generate_cell_pin_resolves_and_round_trips_sdc() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
        let b = t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap();
        let clkn = t.add_net(craft_db::ROOT_SCOPE, "clkn", top).unwrap();
        let i = t.add_port(top, "i", None, PortDir::Input).unwrap();
        let clk = t.add_port(top, "clk", None, PortDir::Input).unwrap();
        let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
        t.connect_port(i, Some(a)).unwrap();
        t.connect_port(clk, Some(clkn)).unwrap();
        t.connect_port(o, Some(b)).unwrap();
        leaf(t, top, "g[0].u/x", inv, &[("A", a), ("Y", b)]);
    });
    let pin_a = vertex(&fx, "g[0].u/x/A");
    let text = format!("{U}{CLK}set_false_path -through [get_pins {{g[0].u/x/A}}]\n");
    let cons1 = parse(&[("t.sdc", &text)]);
    let libs = fx.snap().design.libs.clone();
    let (r1, _) = ok(run_with(&fx, &cons1, libs.as_deref()));
    assert_eq!(r1.exceptions.len(), 2);
    for e in &r1.exceptions {
        assert_eq!(e.through[0].pins, [pin_a]);
    }

    // SDC write -> read -> resolve round trip keeps the exact flat generate pin.
    let written = sc_io::sdc::write(&cons1).unwrap();
    let cons2 = parse(&[("roundtrip.sdc", &written.text)]);
    let (r2, _) = ok(run_with(&fx, &cons2, libs.as_deref()));
    assert_eq!(r2.exceptions.len(), 2);
    for e in &r2.exceptions {
        assert_eq!(e.through[0].pins, [pin_a]);
    }

    // -of_objects on the flat generate cell and -hierarchical leaf matching agree.
    let (of_cell, _) = pins_of(&fx, "[get_pins -of_objects [get_cells {g[0].u/x}]]").unwrap();
    assert!(of_cell.contains(&pin_a), "{of_cell:?}");
    let (by_leaf, _) = pins_of(&fx, "[get_pins -hierarchical -filter {name == A}]").unwrap();
    assert_eq!(by_leaf, [pin_a]);
}

/// The pins that the stored commands can name, taken from the text before any netlist exists:
/// each pin query and each bare name with a separator, and the shapes that cannot be bounded
/// are counted, not listed.
#[test]
fn the_pin_patterns_of_the_commands_are_listed_and_the_unbounded_shapes_counted() {
    let cons = parse(&[(
        "a.sdc",
        "create_clock -name clk -period 10 [get_ports clk]\n\
         set_false_path -through [get_pins u0/y]\n\
         set_false_path -through [get_pins u2/q*]\n\
         set_false_path -through [get_pins -hierarchical clk_o]\n\
         set_false_path -through [get_pins -hierarchical u3/q]\n\
         set_false_path -through [get_pins -regexp {x.*}]\n\
         set_false_path -through [get_pins -of_objects [get_cells u0]]\n\
         set_false_path -through u1/q\n\
         set_false_path -through u4/y*\n\
         set_false_path -to [get_ports o]\n",
    )]);
    let found = super::pin_patterns(&cons);
    assert_eq!(
        found.patterns,
        ["*/clk_o", "clk_o", "u0/y", "u1/q", "u2/q*", "u3/q", "u4/y*"],
        "{found:?}"
    );
    assert_eq!(found.skipped, 2, "{found:?}");
}

/// The log of the lookups of the SDC `text` on `design()` (with the connectivity).
fn log_of(text: &str) -> super::QueryLog {
    let fx = design();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: Some(&input),
    };
    let (_, _, l) = crate::cons::resolve_logged(
        &parse(&[("t.sdc", text)]),
        src.objects(),
        &g,
        &lib,
        None,
        clk,
    )
    .unwrap();
    l
}

/// An object an edit adds, as a lookup of `kind` sees it.
fn added(kind: crate::source::QueryKind, names: &[&str]) -> super::log::EditObject {
    super::log::EditObject {
        kind,
        hier: false,
        obj: Some(ObjRef::Cell(99)),
        names: names.iter().map(|n| (*n).to_owned()).collect(),
        pin: None,
        register: false,
    }
}

/// An object that has several names (a net joined from several nets) is found by each of
/// them, not by the first only.
#[test]
fn an_object_with_several_names_is_found_by_each_of_them() {
    let l = log_of(&format!("{U}set_false_path -through [get_nets b]\n"));
    let mut seen = 0;
    let net = added(crate::source::QueryKind::Net, &["x", "b"]);
    assert!(l.names_hit(&net, &mut seen));
    assert_eq!(seen, 2);
    let _on = super::fault::set(super::fault::Fault::FirstNameOnly);
    assert!(!l.names_hit(&net, &mut seen));
}

/// The set of registers that `@is_sequential` reads is no lookup of the log: the flag is read
/// on the new object, so a register no pattern names is no hit.
#[test]
fn the_set_of_registers_is_not_a_lookup_of_the_log() {
    let text =
        format!("{U}set_disable_clock_gating_check [get_cells -filter {{!@is_sequential}}]\n");
    let mut seen = 0;
    let reg = added(crate::source::QueryKind::Register, &["r1"]);
    assert!(!log_of(&text).names_hit(&reg, &mut seen));
    let _on = super::fault::set(super::fault::Fault::SeqSetLogged);
    assert!(log_of(&text).names_hit(&reg, &mut seen));
}

/// The guard of a lookup is the filter of its own query: a cell the pattern finds that the
/// filter keeps is a hit, one the filter drops is not, and a lookup that found nothing has
/// no guard.
#[test]
fn a_lookup_has_the_filter_of_its_query_as_its_guard() {
    use crate::source::QueryKind::Cell;
    let l = log_of(&format!(
        "{U}set_disable_clock_gating_check [get_cells -filter {{full_name =~ u1/g*}} u1/*]\n"
    ));
    let mut seen = 0;
    assert!(l.names_hit(&added(Cell, &["u1/gx"]), &mut seen));
    assert!(!l.names_hit(&added(Cell, &["u1/hx"]), &mut seen));
    assert!(!l.names_hit(&added(Cell, &["u2/gx"]), &mut seen));
    assert_eq!(l.guards(), 1);
    // `u2/*` finds nothing: no guard, every name it matches is a hit.
    let rows = |pattern: &str| {
        let mut c = parse(&[(
            "t.sdc",
            &format!(
                "{U}set_disable_clock_gating_check [get_cells -filter {{@is_sequential}} u2/*]\nset_disable_clock_gating_check [get_cells u1/g]\n"
            ),
        )]);
        c.cmds.push(craft_db::constraints::Constraint {
            file: 0,
            at: craft_db::constraints::SrcSpan { start: 0, end: 0 },
            cmd: craft_db::constraints::Cmd::KnownMissing {
                pattern: pattern.to_owned(),
                reason: "test".to_owned(),
            },
        });
        c
    };
    let fx = design();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: Some(&input),
    };
    let (_, _, l) =
        crate::cons::resolve_logged(&rows("u2/*"), src.objects(), &g, &lib, None, clk).unwrap();
    assert!(l.names_hit(&added(Cell, &["u2/x"]), &mut seen));
    let _on = super::fault::set(super::fault::Fault::EmptyGuarded);
    let (_, _, l) =
        crate::cons::resolve_logged(&rows("u2/*"), src.objects(), &g, &lib, None, clk).unwrap();
    assert!(!l.names_hit(&added(Cell, &["u2/x"]), &mut seen));
}

/// The pin of a boundary buffer is an anchor of the log when a lookup reads the net on the input
/// of the buffer (`boundary_input_net`), and so is the net it drives when a bare name reads the
/// net of the output (`boundary_output_net`).
#[test]
fn the_pin_of_a_boundary_buffer_is_an_anchor_of_the_log() {
    let fx = crossing_buffered(false);
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: Some(&input),
    };
    let mut budget = u64::MAX;
    let out = src
        .objects()
        .find(
            crate::source::QueryKind::Pin,
            &craft_text::glob::Pattern::parse("u_x/out$pin/Y"),
            &mut budget,
        )
        .unwrap();
    assert_eq!(out.len(), 1, "{out:?}");
    let ObjRef::Pin(pin) = out[0] else {
        panic!("not a pin: {out:?}")
    };
    let log = |text: &str| {
        let (_, _, l) = crate::cons::resolve_logged(
            &parse(&[("t.sdc", &format!("{U}{text}\n"))]),
            src.objects(),
            &g,
            &lib,
            None,
            clk,
        )
        .unwrap();
        l
    };
    // A lookup of the pin reads the net on the input of its buffer.
    let text = "set_false_path -through [get_pins u_x/out]";
    assert!(log(text).anchors_hit(&[], &[ObjRef::Pin(pin)]));
    {
        let _on = super::fault::set(super::fault::Fault::BoundaryInputAnchorDropped);
        assert!(!log(text).anchors_hit(&[], &[ObjRef::Pin(pin)]));
    }
    // A bare name finds the pin and the net, which are one object.
    let l = log("set_false_path -through u_x/out");
    assert!(l.anchors_hit(&[], &[ObjRef::Pin(pin)]));
    assert!(l.nets().count() > 0);
}

/// The names of the sinks that a recorded hierarchy pin lists are looked up when its far side is
/// read: an object an edit adds or removes by one of them changes the answer.
#[test]
fn the_sinks_a_recorded_pin_lists_are_names_of_the_log() {
    use crate::source::QueryKind::Pin;
    let fx = two_ports_flat();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: Some(&input),
    };
    let log = || {
        let (_, _, l) = crate::cons::resolve_logged(
            &parse(&[(
                "t.sdc",
                &format!("{U}set_false_path -through [get_pins u_x/q]\n"),
            )]),
            src.objects(),
            &g,
            &lib,
            None,
            clk,
        )
        .unwrap();
        l
    };
    let mut seen = 0;
    assert!(log().names_hit(&added(Pin, &["gq/A"]), &mut seen));
    assert!(!log().names_hit(&added(Pin, &["gz/A"]), &mut seen));
    let _on = super::fault::set(super::fault::Fault::FarNamesUnlogged);
    assert!(!log().names_hit(&added(Pin, &["gq/A"]), &mut seen));
}

// Object specifications: replay, budget and chunks.

/// `design()` with `n` inverters `c0..c{n-1}` in a chain in the top module.
fn big(n: usize) -> Fixture {
    let mut fx = design();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let nets: Vec<_> = (0..=n)
            .map(|i| {
                t.add_net(craft_db::ROOT_SCOPE, &format!("w{i}"), top)
                    .unwrap()
            })
            .collect();
        for i in 0..n {
            leaf(
                t,
                top,
                &format!("c{i}"),
                inv,
                &[("A", nets[i]), ("Y", nets[i + 1])],
            );
        }
    });
    fx
}

/// An index that charges `cost` steps for every lookup the source answers, so that a test can
/// spend the budget of a resolution with a few lookups.
struct Costly<'a>(&'a dyn crate::source::ObjectIndex, Charge);

/// What a lookup of [`Costly`] charges.
#[derive(Clone, Copy)]
enum Charge {
    /// This many steps for every lookup.
    Steps(u64),
    /// The lookup leaves this many steps, whatever was left.
    Leave(u64),
}

impl crate::source::ObjectIndex for Costly<'_> {
    fn kinds(&self) -> crate::source::ObjKinds {
        self.0.kinds()
    }
    fn find(
        &self,
        kind: crate::source::QueryKind,
        p: &craft_text::glob::Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic> {
        let cost = match self.1 {
            Charge::Leave(left) => {
                let found = self.0.find(kind, p, budget)?;
                *budget = (*budget).min(left);
                return Ok(found);
            }
            Charge::Steps(cost) => cost,
        };
        let Some(left) = budget.checked_sub(cost) else {
            return Err(Diagnostic::new(
                LOOKUP_BUDGET,
                format!("matching the pattern `{}` took more steps", p.as_str()),
            ));
        };
        *budget = left;
        self.0.find(kind, p, budget)
    }
    fn hier_pins(
        &self,
        p: &craft_text::glob::Pattern,
        b: &mut u64,
    ) -> Result<Vec<crate::source::HierPin>, Diagnostic> {
        self.0.hier_pins(p, b)
    }
    fn hier_far(&self, h: &crate::source::HierPin) -> Result<crate::source::Far, String> {
        self.0.hier_far(h)
    }
    fn name(&self, o: ObjRef) -> String {
        self.0.name(o)
    }
    fn all_names(&self, o: ObjRef) -> Vec<String> {
        self.0.all_names(o)
    }
    fn port_kind(&self, p: crate::source::SrcPin) -> Option<crate::source::PinKind> {
        self.0.port_kind(p)
    }
    fn lib_cell(&self, c: u32) -> Option<craft_core::id::LibCellId> {
        self.0.lib_cell(c)
    }
}

/// The resolution with its log of the SDC `text` on `fx`, through an index that charges `cost`
/// steps a lookup when it is given.
fn run_logged(
    fx: &Fixture,
    text: &str,
    cost: Option<Charge>,
) -> Result<(Resolved, Vec<Diagnostic>, super::QueryLog), Vec<Diagnostic>> {
    run_logged_cons(fx, &parse(&[("t.sdc", text)]), cost)
}

/// [`run_logged`] for constraints that are built.
fn run_logged_cons(
    fx: &Fixture,
    cons: &Constraints,
    cost: Option<Charge>,
) -> Result<(Resolved, Vec<Diagnostic>, super::QueryLog), Vec<Diagnostic>> {
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: Some(&input),
    };
    match cost {
        Some(c) => {
            crate::cons::resolve_logged(cons, &Costly(src.objects(), c), &g, &lib, None, clk)
        }
        None => crate::cons::resolve_logged(cons, src.objects(), &g, &lib, None, clk),
    }
}

/// A specification that an earlier command of the walk evaluated is replayed: its objects,
/// the hierarchy pin numbers, the notes and the log are those of an evaluation. The reference
/// is the same constraints with the repeats written so that no two specifications are equal
/// (a `*` after a pattern adds no object here).
#[test]
fn a_replayed_specification_equals_its_evaluation() {
    let fx = design();
    // `*` after the pattern adds no object here, and makes the text of the specification another.
    let line = |star: &str| {
        format!(
            "set_false_path -through [get_cells -hierarchical -filter {{full_name =~ u1*{star}}}]\n\
             set_false_path -through [get_pins u1/p{star}]\n\
             set_false_path -through [get_pins u1/q{star}]\n"
        )
    };
    let same = format!("{U}{}{}{}", line(""), line(""), line(""));
    let apart = format!("{U}{}{}{}", line(""), line("*"), line("**"));
    let replayed = super::query::REPLAYED.load(std::sync::atomic::Ordering::Relaxed);
    let (r, d, log) = run_logged(&fx, &same, None).unwrap();
    // Two repeats of each of three specifications.
    assert_eq!(
        super::query::REPLAYED.load(std::sync::atomic::Ordering::Relaxed),
        replayed + 6
    );
    let (want, dw, _) = run_logged(&fx, &apart, None).unwrap();
    assert_eq!(r.exceptions.len(), 18);
    assert_eq!(
        d.iter()
            .map(|x| (x.code().as_str().to_owned(), x.message.clone()))
            .collect::<Vec<_>>(),
        dw.iter()
            .map(|x| (x.code().as_str().to_owned(), x.message.clone()))
            .collect::<Vec<_>>()
    );
    // The hierarchy pins are numbered as they are interned: the repeats take the same ones.
    let through = |r: &Resolved| {
        r.exceptions
            .iter()
            .map(|e| {
                e.through
                    .iter()
                    .map(|p| (p.pins.clone(), p.cells.clone(), p.cell_pins.clone()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(through(&r), through(&want));
    // The log is that of the first evaluation, as if each repeat had written it again.
    let (_, _, once) = run_logged(&fx, &format!("{U}{}", line("")), None).unwrap();
    assert_eq!(format!("{log:?}"), format!("{once:?}"));
}

/// A replay costs what evaluating the specification costs then: the lookups are in the memo,
/// one step each. The budget runs out at the command it runs out at without replay.
#[test]
fn a_replay_charges_the_steps_of_an_evaluation_and_the_budget_ends_at_the_same_command() {
    let fx = design();
    let text = format!(
        "{U}set_false_path -through [get_nets a]\n\
         set_false_path -through [get_nets a]\n\
         set_false_path -through [get_nets b]\n\
         set_false_path -through [get_nets clkn]\n"
    );
    // A lookup costs half of the budget: the third distinct one runs it out.
    let half = super::LOOKUP_STEPS / 2;
    let fail = |fx: &Fixture| {
        let d = run_logged(fx, &text, Some(Charge::Steps(half))).unwrap_err();
        // Every command after the first that runs out is an error as well.
        let hit = d
            .iter()
            .find(|x| x.code().as_str() == LOOKUP_BUDGET.as_str())
            .unwrap();
        span_text(&text, hit).to_owned()
    };
    assert_eq!(fail(&fx), "[get_nets clkn]");
    // The replay charged the first evaluation's steps: the budget ends a command early.
    let _on = super::fault::set(super::fault::Fault::ReplayColdCost);
    assert_eq!(fail(&fx), "[get_nets b]");
}

/// A filter over a long list is judged in chunks: the same objects, notes and log at any
/// thread count, and those a serial judgment keeps.
#[test]
fn a_filter_over_a_long_list_is_judged_in_chunks_with_the_result_of_a_serial_one() {
    let fx = big(9_000);
    let text = format!("{U}set_false_path -through [get_cells -filter {{full_name =~ c1*}}]\n");
    let before = super::rel::CHUNKED.load(std::sync::atomic::Ordering::Relaxed);
    let (r1, d1, l1) = craft_kernel::run_at(1, || run_logged(&fx, &text, None))
        .unwrap()
        .unwrap();
    for threads in [8, 16] {
        let (r, d, l) = craft_kernel::run_at(threads, || run_logged(&fx, &text, None))
            .unwrap()
            .unwrap();
        assert_eq!(r.first_difference(&r1), None, "{threads} threads");
        assert_eq!(format!("{d:?}"), format!("{d1:?}"));
        assert_eq!(format!("{l:?}"), format!("{l1:?}"), "{threads} threads");
    }
    // One filter judged in chunks in each of the three runs.
    assert_eq!(
        super::rel::CHUNKED.load(std::sync::atomic::Ordering::Relaxed),
        before + 3
    );
    // c1, c10..c19, c100..c199 and c1000..c1999.
    assert_eq!(r1.exceptions[0].through[0].cells.len(), 1111);
}

/// A filter whose steps pass the budget is the error of the serial loop, at the filter, though
/// the chunks judged every object.
#[test]
fn a_filter_that_spends_the_budget_is_tim0107_at_the_filter_not_a_chunked_answer() {
    let fx = big(9_000);
    let text = format!("{U}set_false_path -through [get_cells -filter {{full_name =~ c1*}}]\n");
    // The lookup of `*` leaves 500 steps: far too few for 9000 names.
    let d = run_logged(&fx, &text, Some(Charge::Leave(500))).unwrap_err();
    let hit = only(&d, LOOKUP_BUDGET.as_str());
    assert!(
        hit.message.contains("`full_name =~ c1*`"),
        "{}",
        hit.message
    );
    assert_eq!(
        span_text(&text, &hit),
        "[get_cells -filter {full_name =~ c1*}]"
    );
    // Chunks that judge with no budget and then ignore it keep their answer and the
    // resolution passes.
    let _on = super::fault::set(super::fault::Fault::ChunksIgnoreBudget);
    let d = run_logged(&fx, &text, Some(Charge::Leave(500))).unwrap_err();
    let first = d
        .iter()
        .find(|x| x.code().as_str() == LOOKUP_BUDGET.as_str())
        .unwrap();
    assert!(first.message.contains("`c1/A`"), "{}", first.message);
}

/// The chunks of a filter share the budget: a filter that runs out of steps stops the chunks
/// after about the objects the budget pays for, not after the whole list, and the error is the
/// one of the serial loop at the same place.
#[test]
fn the_chunks_of_a_filter_over_its_budget_stop_early_and_leave_the_error_where_it_was() {
    let fx = big(9_000);
    let text = format!("{U}set_false_path -through [get_cells -filter {{full_name =~ c1*}}]\n");
    let judged = || super::rel::JUDGED.load(std::sync::atomic::Ordering::Relaxed);
    let before = judged();
    let d = craft_kernel::run_at(1, || run_logged(&fx, &text, Some(Charge::Leave(500))))
        .unwrap()
        .unwrap_err();
    let hit = only(&d, LOOKUP_BUDGET.as_str());
    assert_eq!(
        span_text(&text, &hit),
        "[get_cells -filter {full_name =~ c1*}]"
    );
    let first = hit.message.clone();
    let chunked = judged() - before;
    assert!(
        chunked > 0 && chunked < 1_000,
        "the chunks judged {chunked} of 9000 objects"
    );
    // With no shared budget every chunk judges its whole range before the serial loop reports.
    let _on = super::fault::set(super::fault::Fault::ChunksUnbounded);
    let before = judged();
    let d = craft_kernel::run_at(1, || run_logged(&fx, &text, Some(Charge::Leave(500))))
        .unwrap()
        .unwrap_err();
    assert_eq!(only(&d, LOOKUP_BUDGET.as_str()).message, first);
    assert!(judged() - before >= 9_000, "{}", judged() - before);
}

/// The constraints of `text` with the row `pattern` of the flow, when there is one.
fn cons_with_row(text: &str, row: Option<&str>) -> Constraints {
    let mut c = parse(&[("t.sdc", text)]);
    if let Some(pattern) = row {
        c.cmds.push(craft_db::constraints::Constraint {
            file: 0,
            at: craft_db::constraints::SrcSpan { start: 0, end: 0 },
            cmd: craft_db::constraints::Cmd::KnownMissing {
                pattern: pattern.to_owned(),
                reason: "inside the pad".to_owned(),
            },
        });
    }
    c
}

/// The index of the cell `name` of `fx` in the source.
fn cell_index(fx: &Fixture, name: &str) -> u32 {
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let mut budget = u64::MAX;
    let found = src
        .objects()
        .find(
            crate::source::QueryKind::Cell,
            &craft_text::glob::Pattern::parse(name),
            &mut budget,
        )
        .unwrap();
    match found[..] {
        [ObjRef::Cell(c)] => c,
        _ => panic!("{name} is not one cell"),
    }
}

/// The log of the resolution of `cons`, with every specification evaluated (`NoSpecMemo`) and
/// with the replay of equal ones: the two logs are one.
fn same_log_with_and_without_replay(fx: &Fixture, cons: &Constraints) -> super::QueryLog {
    let reference = {
        let _on = super::fault::set(super::fault::Fault::NoSpecMemo);
        run_logged_cons(fx, cons, None).unwrap()
    };
    let replayed = super::query::REPLAYED.load(std::sync::atomic::Ordering::Relaxed);
    let (r, d, log) = run_logged_cons(fx, cons, None).unwrap();
    assert!(super::query::REPLAYED.load(std::sync::atomic::Ordering::Relaxed) > replayed);
    assert_eq!(r.first_difference(&reference.0), None);
    assert_eq!(format!("{d:?}"), format!("{:?}", reference.1));
    assert_eq!(format!("{log:?}"), format!("{:?}", reference.2));
    log
}

/// A filtered query that is repeated after one that joins a filtered query of its own leaves the
/// log an evaluation leaves: a replay of a filtered specification writes down the groups of
/// objects that wait for a filter as the first scope of an evaluation does.
#[test]
fn a_replayed_filtered_specification_writes_the_log_of_an_evaluation() {
    let fx = with_flop();
    let seq = "-filter {@is_sequential}";
    let gate = cell_index(&fx, "u1/g");
    // A filtered query that joins the filtered query of the first command: the fresh inner
    // query writes down the pattern lookups of the outer one in full, the replay must too.
    // (The same command both times: the key holds the kinds the command takes.)
    let one = format!("set_disable_clock_gating_check [get_cells {seq} r*]\n");
    let text = format!(
        "{U}{one}set_disable_clock_gating_check [get_cells {seq} * [get_cells {seq} r*]]\n"
    );
    let cons = cons_with_row(&text, None);
    let log = same_log_with_and_without_replay(&fx, &cons);
    assert!(log.lists(ObjRef::Cell(gate)));
    let _on = super::fault::set(super::fault::Fault::ReplayNoSettle);
    let (_, _, log) = run_logged_cons(&fx, &cons, None).unwrap();
    assert!(!log.lists(ObjRef::Cell(gate)));
}

/// A query that fails after its lookups made groups of objects to wait for a filter writes
/// them down in full; the filter of a later query that keeps one of them does not decide which
/// of them stay. The leftover is old: the groups waited for the next filtered scope or the end
/// of the walk.
#[test]
fn a_failed_query_leaves_no_group_waiting_for_the_filter_of_another() {
    let fx = with_flop();
    let seq = "-filter {@is_sequential}";
    let gate = cell_index(&fx, "u1/g");
    let text = format!(
        "{U}set_false_path -through [get_cells {seq} * [get_cells x]]\n\
         set_false_path -through [get_cells {seq} -of_objects [get_cells r_reg]]\n"
    );
    let cons = cons_with_row(&text, Some("x"));
    let (_, _, log) = run_logged_cons(&fx, &cons, None).unwrap();
    assert!(log.lists(ObjRef::Cell(gate)));
    // Removing the cell takes it out of a lookup that returned it: the resolution is built again.
    let _on = super::fault::set(super::fault::Fault::PendingLeftOnReturn);
    let (_, _, log) = run_logged_cons(&fx, &cons, None).unwrap();
    assert!(!log.lists(ObjRef::Cell(gate)));
}

/// A specification that came with a note, a row of the flow or a dropped pin is evaluated each
/// time: its notes come with every command that has it.
#[test]
fn a_specification_with_notes_is_evaluated_each_time() {
    use crate::codes::DECLARED_MISSING_POINTS;
    let fx = design();
    let line = "set_false_path -through [get_pins {u1/g/A u1/g/pad/SR}]\n";
    let cons = cons_with_row(&format!("{U}{PORTS}{line}{line}"), Some("u1/g/pad/*"));
    let libs = fx.snap().design.libs.clone();
    let count = |out: Out, code: &str| {
        let (_, d) = ok(out);
        d.iter().filter(|x| x.code().as_str() == code).count()
    };
    let notes = |out: Out| count(out, QUERY_DECLARED_MISSING.as_str());
    assert_eq!(notes(run_with(&fx, &cons, libs.as_deref())), 2);
    assert_eq!(
        count(
            run_with(&fx, &cons, libs.as_deref()),
            DECLARED_MISSING_POINTS.as_str()
        ),
        2
    );
    {
        let _on = super::fault::set(super::fault::Fault::ReplayNoisy);
        assert_eq!(notes(run_with(&fx, &cons, libs.as_deref())), 1);
    }
    // A kept pin that a constant drives: the warning comes with each command.
    let fx = crossing_buffered(true);
    let line = "set_false_path -through [get_pins {u_x/in u_x/out}]\n";
    let cons = cons_with_row(&format!("{U}{line}{line}"), None);
    let libs = fx.snap().design.libs.clone();
    assert_eq!(
        count(run_with(&fx, &cons, libs.as_deref()), PIN_CONSTANT.as_str()),
        2
    );
    let _on = super::fault::set(super::fault::Fault::ReplayNoisy);
    assert_eq!(
        count(run_with(&fx, &cons, libs.as_deref()), PIN_CONSTANT.as_str()),
        1
    );
}

/// A replay that the budget that is left cannot pay is evaluated, and the evaluation is what
/// runs out: the error is at the command of the repeat.
#[test]
fn a_replay_that_the_budget_cannot_pay_is_evaluated_and_runs_out_at_its_command() {
    let fx = design();
    let text =
        format!("{U}set_false_path -through [get_nets a]\nset_false_path -through [get_nets a]\n");
    // The first lookup leaves no step: the repeat costs one.
    let d = run_logged(&fx, &text, Some(Charge::Leave(0))).unwrap_err();
    let hit = d
        .iter()
        .find(|x| x.code().as_str() == LOOKUP_BUDGET.as_str())
        .unwrap();
    assert_eq!(span_text(&text, hit), "[get_nets a]");
    assert_eq!(hit.locations.len(), 1);
    let second = text.rfind("[get_nets a]").unwrap();
    assert!(
        matches!(&hit.locations[0], craft_api::diag::Location::Span { start, .. } if craft_api::diag::text_index(*start) == second),
        "{hit:?}"
    );
    // A replay made without the steps passes.
    let _on = super::fault::set(super::fault::Fault::ReplayUnpaid);
    assert!(run_logged(&fx, &text, Some(Charge::Leave(0))).is_ok());
}

/// The `direction` attribute of a supply or other pin of a cell is the direction its library
/// gives it.
#[test]
fn a_supply_pin_has_its_library_direction() {
    use crate::source::PinKind;
    use craft_db::library::PinDirection as D;
    let of = |d| super::topo::direction(PinKind::CellOther(d));
    assert_eq!(
        (of(D::Input), of(D::Output), of(D::Inout)),
        ("in", "out", "inout")
    );
}

// The clock sources without a graph (`clock_sources`) against the sources of the resolution.

/// A clock definition as the tests compare it: name, generated, the names of its pins sorted.
type Def = (String, bool, Vec<String>);

/// What the entry finds in `cons`, and what the resolution gives, as [`Def`]s; the two are
/// asserted equal here, and so is the entry over the graph against the entry over the input.
fn defs_both(fx: &Fixture, cons: &Constraints) -> (Vec<Def>, ClockSources) {
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let (g, _) = Graph::build(&input, &lib, &Job::new(None), src.names()).unwrap();
    let kinds = pin_kinds(&input, &g);
    let libs = snap.design.libs.clone();
    let view = InputNets::new(&input, &lib);
    let budget = lookup_budget(g.vertices());
    let entry = clock_sources(
        cons,
        src.objects(),
        &view,
        Some(&input),
        &lib,
        libs.as_deref(),
        budget,
    );
    let on_graph = clock_sources(
        cons,
        src.objects(),
        &g,
        Some(&input),
        &lib,
        libs.as_deref(),
        budget,
    );
    assert_eq!(
        entry.defs, on_graph.defs,
        "the view and the graph give the same objects"
    );
    let name_of = |o: &ObjRef| match o {
        ObjRef::Port(p) | ObjRef::Pin(p) => src.names().pin(*p),
        other => panic!("a clock source is a port or a pin, not {other:?}"),
    };
    let found: Vec<Def> = entry
        .defs
        .iter()
        .map(|d| {
            let mut names: Vec<String> = d.objects.iter().map(name_of).collect();
            names.sort();
            (d.name.clone(), d.generated, names)
        })
        .collect();
    let clk = ClockCx {
        names: src.names(),
        kinds: &kinds,
        topo: Some(&input),
    };
    let (r, _) = resolve(cons, src.objects(), &g, &lib, libs.as_deref(), clk)
        .unwrap_or_else(|d| panic!("resolution failed: {d:#?}"));
    let resolved: Vec<Def> = r
        .clocks
        .iter()
        .map(|c| {
            let mut names: Vec<String> = c
                .sources
                .iter()
                .map(|v| src.names().pin(g.vertex_src[v.0 as usize]))
                .collect();
            names.sort();
            (c.name.clone(), c.generated.is_some(), names)
        })
        .collect();
    assert_eq!(found, resolved, "the entry and Resolved::clocks[*].sources");
    (found, entry)
}

fn def(name: &str, generated: bool, pins: &[&str]) -> Def {
    (
        name.to_owned(),
        generated,
        pins.iter().map(|p| (*p).to_owned()).collect(),
    )
}

fn cons_of(text: &str) -> Constraints {
    parse(&[("t.sdc", &format!("{U}{text}"))])
}

#[test]
fn clock_sources_of_ports_and_a_generated_clock_with_invert() {
    let fx = design();
    let cons = cons_of(&format!(
        "{CLK}create_generated_clock -name g -source [get_ports clk] -master_clock clk \
         -divide_by 2 -invert [get_pins u1/g/Y]\n"
    ));
    let (defs, e) = defs_both(&fx, &cons);
    // The target of the generated clock, never its `-source` port `clk`.
    assert_eq!(
        defs,
        [def("clk", false, &["clk"]), def("g", true, &["u1/g/Y"])]
    );
    assert!(e.issues.is_empty(), "{:?}", e.issues);
    assert_ne!(
        e.defs[0].at, e.defs[1].at,
        "each definition has its own place"
    );
}

#[test]
fn clock_sources_are_ports_only_for_port_queries() {
    use super::clock_sources_are_ports as ports;
    let yes = |t: &str| ports(&cons_of(t));
    assert!(yes(""));
    assert!(yes("create_clock -name v -period 10\n"));
    assert!(yes("create_clock -name c -period 10 [get_ports clk]\n"));
    assert!(yes("create_clock -name c -period 10 [get_ports {a b}]\n"));
    assert!(yes(
        "create_clock -name c -period 10 [get_ports clk]\ncreate_generated_clock -name g -source [get_pins u1/g/Y] -divide_by 2 [get_ports o]\n"
    ));
    assert!(!yes("create_clock -name c -period 10 [get_pins u1/g/Y]\n"));
    assert!(!yes("create_clock -name c -period 10 clk\n"));
    assert!(!yes(
        "create_clock -name c -period 10 [get_ports clk]\ncreate_clock -name d -period 10 [get_pins u1/g/Y]\n"
    ));
    // The `-source` pin of a generated clock is no source; its target is.
    assert!(!yes(
        "create_generated_clock -name g -source [get_ports clk] -divide_by 2 [get_pins u1/g/Y]\n"
    ));
}

#[test]
fn clock_sources_of_a_one_bit_vector_port() {
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        let n = t
            .add_net_bit(craft_db::ROOT_SCOPE, "clk_i", Some(0), top)
            .unwrap();
        let p = t.add_port(top, "clk_i", Some(0), PortDir::Input).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    });
    let (defs, e) = defs_both(
        &fx,
        &cons_of("create_clock -name c -period 10 [get_ports clk_i]\n"),
    );
    assert_eq!(defs, [def("c", false, &["clk_i[0]"])]);
    assert!(e.issues.is_empty(), "{:?}", e.issues);
}

#[test]
fn clock_sources_of_a_boundary_buffer_and_a_hierarchy_pin() {
    let fx = crossing_buffered(false);
    let (defs, _) = defs_both(
        &fx,
        &cons_of("create_clock -name c -period 10 [get_pins u_x/in]\n"),
    );
    assert_eq!(defs, [def("c", false, &["u_x/in$pin/Y"])]);
    // A hierarchy pin that stays one: the sinks of its net across the border.
    let fx = crossing_with(true);
    let (defs, _) = defs_both(
        &fx,
        &cons_of("create_clock -name c -period 10 [get_pins u_x/out]\n"),
    );
    assert_eq!(defs, [def("c", false, &["o2"])]);
}

#[test]
fn clock_sources_of_a_pin_of_a_cell_with_no_arcs() {
    let mut fx = Fixture::new();
    let pad = fx.cell("PAD");
    let top = fx.top;
    fx.edit(|t| {
        let (io, y) = (
            t.add_net(craft_db::ROOT_SCOPE, "io", top).unwrap(),
            t.add_net(craft_db::ROOT_SCOPE, "y", top).unwrap(),
        );
        for (n, d, net) in [("io", PortDir::Inout, io), ("y", PortDir::Output, y)] {
            let p = t.add_port(top, n, None, d).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        leaf(t, top, "pd", pad, &[("IO", io), ("Y", y)]);
    });
    let (defs, _) = defs_both(
        &fx,
        &cons_of("create_clock -name c -period 10 [get_pins pd/Y]\n"),
    );
    assert_eq!(defs, [def("c", false, &["pd/Y"])]);
}

#[test]
fn clock_sources_of_a_pin_of_a_kept_block() {
    let fx = kept_block();
    let (defs, _) = defs_both(
        &fx,
        &cons_of("create_clock -name c -period 10 [get_pins u_o/in]\n"),
    );
    assert_eq!(defs, [def("c", false, &["u_o/blk/c/A"])]);
}

#[test]
fn clock_sources_of_two_modes_differ_by_their_files() {
    let fx = design();
    let (a, _) = defs_both(
        &fx,
        &cons_of("create_clock -name ca -period 10 [get_ports clk]\n"),
    );
    let (b, _) = defs_both(
        &fx,
        &cons_of("create_clock -name cb -period 5 [get_ports i]\n"),
    );
    assert_eq!(a, [def("ca", false, &["clk"])]);
    assert_eq!(b, [def("cb", false, &["i"])]);
}

#[test]
fn clock_sources_on_a_constant_kept_pin_are_tim0242_and_no_definition() {
    let fx = crossing_buffered(true);
    let (defs, e) = defs_both(
        &fx,
        &cons_of("create_clock -name c -period 10 [get_pins u_x/in]\n"),
    );
    assert!(defs.is_empty(), "{defs:?}");
    assert_eq!(e.issues.len(), 1, "{:?}", e.issues);
    assert_eq!(e.issues[0].kind, IssueKind::ConstantPin);
    assert_eq!(e.issues[0].diag.code().as_str(), PIN_CONSTANT.as_str());
}

#[test]
fn clock_sources_never_read_the_source_or_master_of_a_generated_clock() {
    // `-source` names nothing and `-master_clock` names no clock: the entry records the target
    // only and gives no issue (the timer's resolution still checks both).
    let fx = design();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let view = InputNets::new(&input, &lib);
    let cons = cons_of(
        "create_generated_clock -name g -source [get_pins nothing/Y] -master_clock nope \
         -divide_by 2 [get_pins u1/g/Y]\n",
    );
    let e = clock_sources(
        &cons,
        src.objects(),
        &view,
        Some(&input),
        &lib,
        None,
        lookup_budget(input.pins.len()),
    );
    assert!(e.issues.is_empty(), "{:?}", e.issues);
    let [d] = e.defs.as_slice() else {
        panic!("one definition: {:?}", e.defs)
    };
    assert!(d.generated);
    let names: Vec<_> = d
        .objects
        .iter()
        .map(|o| match o {
            ObjRef::Pin(p) | ObjRef::Port(p) => src.names().pin(*p),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(names, ["u1/g/Y"]);
    // A target that names nothing is the issue.
    let cons = cons_of(
        "create_generated_clock -name g -source [get_ports clk] -divide_by 2 [get_pins nothing/Y]\n",
    );
    let e = clock_sources(
        &cons,
        src.objects(),
        &view,
        Some(&input),
        &lib,
        None,
        lookup_budget(input.pins.len()),
    );
    assert_eq!(e.defs, []);
    assert_eq!(e.issues.len(), 1, "{:?}", e.issues);
    assert_eq!(e.issues[0].kind, IssueKind::Empty);
}

#[test]
fn clock_sources_issues_are_typed() {
    let fx = design();
    let snap = fx.snap();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = packed();
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let view = InputNets::new(&input, &lib);
    let run = |text: &str, topo: Option<&crate::source::GraphInput>, budget: u64| {
        clock_sources(
            &cons_of(text),
            src.objects(),
            &view,
            topo,
            &lib,
            None,
            budget,
        )
    };
    let big = lookup_budget(input.pins.len());
    let kind = |text: &str, topo, budget| {
        let e = run(text, topo, budget);
        assert!(e.defs.is_empty(), "{:?}", e.defs);
        e.issues.iter().map(|i| i.kind).collect::<Vec<_>>()
    };
    assert_eq!(
        kind(
            "create_clock -period 10 [get_ports nothing]\n",
            Some(&input),
            big
        ),
        [IssueKind::Empty]
    );
    assert_eq!(
        kind(
            "create_clock -period 10 [get_cells u1/g]\n",
            Some(&input),
            big
        ),
        [IssueKind::WrongKind]
    );
    assert_eq!(
        kind(
            "create_clock -period 10 [get_pins -of_objects [get_cells u1/g]]\n",
            None,
            big
        ),
        [IssueKind::NeedsConnectivity]
    );
    assert_eq!(
        kind("create_clock -period 10 [get_ports c*]\n", Some(&input), 0),
        [IssueKind::Budget]
    );
}

#[test]
fn clock_sources_keep_the_hierarchy_pin_with_its_row_and_sinks() {
    // An input pin of an instance of a kept block: the sink inside, and the pin itself.
    let fx = kept_block();
    let (defs, e) = defs_both(
        &fx,
        &cons_of("create_clock -name c -period 10 [get_pins u_o/in]\n"),
    );
    assert_eq!(defs, [def("c", false, &["u_o/blk/c/A"])]);
    let [h] = e.defs[0].hier.as_slice() else {
        panic!("one hierarchy pin: {:?}", e.defs[0].hier);
    };
    assert_eq!(h.pin.name, "u_o/in");
    assert_eq!(h.pin.dir, crate::source::HierDir::Input);
    // The flatten of the block removed the pin: the record of the hierarchy has its row.
    assert_eq!(h.pin.pin, u32::MAX);
    assert_ne!(
        h.pin.record,
        u32::MAX,
        "the row in the record of the hierarchy"
    );
    let objs: Vec<_> = e.defs[0]
        .objects
        .iter()
        .map(|o| match o {
            ObjRef::Port(p) | ObjRef::Pin(p) => *p,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(h.sinks, objs);
    // An output pin: the sinks are outside the instance.
    let fx = crossing_with(true);
    let (_, e) = defs_both(
        &fx,
        &cons_of("create_clock -name c -period 10 [get_pins u_x/out]\n"),
    );
    let [h] = e.defs[0].hier.as_slice() else {
        panic!("one hierarchy pin: {:?}", e.defs[0].hier);
    };
    assert_eq!(
        (h.pin.name.as_str(), h.pin.dir),
        ("u_x/out", crate::source::HierDir::Output)
    );
    assert_eq!(h.sinks.len(), 1);
    assert_ne!(h.pin.pin, u32::MAX, "the row of the pin of the instance");
    // A port is no hierarchy pin.
    let fx = design();
    let (_, e) = defs_both(&fx, &cons_of(CLK));
    assert_eq!(e.defs[0].hier, []);
}
