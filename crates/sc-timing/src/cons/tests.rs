//! Tests of constraint resolution: SDC text through `sc_io::sdc::read` into a small design.

#![allow(
    clippy::many_single_char_names,
    reason = "short names for ports and nets in resolution tests"
)]

use sc_api::diag::{Diagnostic, Location, Severity};
use sc_db::constraints::{Cmd, Constraint, Constraints, SrcSpan, Unit};
use sc_db::{LibSet, MasterRef, PortDir};
use sc_kernel::Job;

use super::{ClockCx, Resolved, Target, pin_kinds, resolve};
use crate::codes::{
    CLOCK_FILTER_DEFINES, CLOCK_NO_WAVEFORM, CLOCK_TWICE, CONSTRAINT_UNRESOLVED, DRIVE_NO_SLEW,
    DRIVING_CELL_UNKNOWN, DRIVING_PIN_UNCLEAR, GROUPS_ALLOW_PATHS, GROUPS_SINGLE, INVARIANT,
    KIND_UNSUPPORTED, LIBS_REQUIRED, LOAD_NOT_PIN, LOOKUP_BUDGET, NAME_AMBIGUOUS,
    OPTIONS_CONTRADICT, PORT_DIRECTION, PORT_NO_LOAD, PORT_NO_SLEW, QUERY_EMPTY, QUERY_FLAG,
    REGISTER_NO_LIB_CELL, UNIT_NAME, UNITS_CONFLICT, UNITS_FROM_LIBRARY, UNITS_UNKNOWN, WRONG_KIND,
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
        let n = t.add_net("n", sub).unwrap();
        let m = t.add_net("m", sub).unwrap();
        let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        let q = t.add_port(sub, "q", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        t.connect_port(q, Some(m)).unwrap();
        leaf(t, sub, "g", inv, &[("A", n), ("Y", m)]);
        let a = t.add_net("a", top).unwrap();
        let b = t.add_net("b", top).unwrap();
        let clkn = t.add_net("clkn", top).unwrap();
        let i = t.add_port(top, "i", None, PortDir::Input).unwrap();
        let clk = t.add_port(top, "clk", None, PortDir::Input).unwrap();
        let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
        t.connect_port(i, Some(a)).unwrap();
        t.connect_port(clk, Some(clkn)).unwrap();
        t.connect_port(o, Some(b)).unwrap();
        let u1 = t.add_inst("u1", top, MasterRef::Module(sub)).unwrap();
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
        [Location::Span { start, end, .. }] => &src[*start as usize..*end as usize],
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
    let sc_db::constraints::ObjSpec::Query(q) = &ports[0] else {
        panic!("not a query");
    };
    let Location::Span { start, end, .. } = d[0].locations[0] else {
        panic!("no span");
    };
    assert_eq!((start, end), (q.at.start, q.at.end));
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
fn stored_forms_the_timer_does_not_resolve_are_tim0227() {
    let fx = design();
    // A query form, a command, a library pin load and a transition at a through point.
    let cases = [
        (
            "set_input_delay 1 -clock clk [get_pins -filter {x} u1/g/Y]",
            "`-filter` in a query",
        ),
        (
            "set_input_delay 1 -clock clk [get_pins -leaf u1/g/Y]",
            "`-leaf` in a query",
        ),
        (
            "set_input_delay 1 -clock clk [get_nets -segments n]",
            "`-segments` in a query",
        ),
        (
            "set_input_delay 1 -clock clk [get_pins -of_objects u1/g/Y]",
            "`-of_objects` in a query",
        ),
        (
            "set_input_delay 1 -clock clk [get_ports \"i $x\"]",
            "a collection joined with names",
        ),
        (
            "set_sense -stop_propagation u1/g/Y",
            "`set_sense` is stored but",
        ),
        (
            "set_disable_clock_gating_check [get_cells u1/g]",
            "`set_disable_clock_gating_check` is stored but",
        ),
        (
            "set_load [load_of lib/cell/A] [get_ports o]",
            "`set_load` with `load_of` is stored but",
        ),
        (
            "set_false_path -fall_through [get_pins u1/g/Y] -to [get_ports o]",
            "a rising or falling `-through` point is stored but",
        ),
    ];
    for (cmd, msg) in cases {
        let text = format!("{U}{CLK}set x [get_ports i]\n{cmd}\n");
        let d = err(run(&fx, &text));
        assert_eq!(codes(&d), [CONSTRAINT_UNRESOLVED.as_str()], "{cmd}");
        assert!(d[0].message.contains(msg), "{cmd}: {}", d[0].message);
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
    assert_eq!(
        sources_of(&r),
        [vertex(&fx, "u1/g/A"), vertex(&fx, "u1/g/Y")]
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
    // Nets `a` and `u1/n` are one net, named after the lower ID, `u1/n`.
    for pat in ["u1/n", "a", "-hierarchical n", "{*/n}", "-hierarchical a"] {
        let text = format!("{U}set_load 1 [get_nets {pat}]\n");
        let d = err(run(&fx, &text));
        assert_eq!(codes(&d), [LOAD_NOT_PIN.as_str()], "{pat}");
        assert!(
            d[0].message.contains("net `u1/n`"),
            "{pat}: {}",
            d[0].message
        );
    }
    // All nets of the design once each, whatever the number of members.
    let d = err(run(&fx, &format!("{U}set_load 1 [get_nets *]\n")));
    let mut names: Vec<_> = d
        .iter()
        .map(|d| d.message.split('`').nth(1).unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["clkn", "u1/m", "u1/n"]);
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
    l.source_units = Some(sc_db::library::SourceUnits { time_ps, cap_ff });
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
        sc_db::library::DelayKind::Liberty,
        sc_db::library::Thresholds::default(),
        vec![master("AA", a_y(1.0), vec![])],
    );
    a.source_units = Some(sc_db::library::SourceUnits {
        time_ps: 1000.0,
        cap_ff: 1.0,
    });
    let mut b = a.clone();
    b.name = "libb".to_owned();
    b.masters[0].name = "BB".to_owned();
    b.source_units = Some(sc_db::library::SourceUnits {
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
        .filter(|x| x.dir == sc_db::constraints::IoDir::Output)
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
    assert!(d[0].message.contains("net `u1/m`"), "{}", d[0].message);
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
    use sc_db::constraints::{RiseFall, SetupHold, StartEnd};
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
        "clock `clk` is already defined (clock 0 of the file order)"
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
        let d = t.add_net("d", top).unwrap();
        let q = t.add_net("q", top).unwrap();
        let ck = t.add_net("ck", top).unwrap();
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
        .filter(|x| x.dir == sc_db::constraints::IoDir::Input)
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
        .filter(|x| x.dir == sc_db::constraints::IoDir::Output)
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
    struct Broke<'a>(&'a dyn crate::source::ObjectIndex, sc_api::diag::Code);
    impl crate::source::ObjectIndex for Broke<'_> {
        fn kinds(&self) -> crate::source::ObjKinds {
            self.0.kinds()
        }
        fn find(
            &self,
            _: crate::source::QueryKind,
            p: &sc_io::glob::Pattern,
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
        fn lib_cell(&self, c: u32) -> Option<sc_core::id::LibCellId> {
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
        let d = t.add_net("d", top).unwrap();
        let q = t.add_net("q", top).unwrap();
        let ck = t.add_net("ck", top).unwrap();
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
        p: &sc_io::glob::Pattern,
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
    fn lib_cell(&self, _: u32) -> Option<sc_core::id::LibCellId> {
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
        p: &sc_io::glob::Pattern,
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
    fn lib_cell(&self, c: u32) -> Option<sc_core::id::LibCellId> {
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
        p: &sc_io::glob::Pattern,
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
    fn lib_cell(&self, c: u32) -> Option<sc_core::id::LibCellId> {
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
                Some(b) => t.add_net_bit(name, Some(b), top).unwrap(),
                None => t.add_net(name, top).unwrap(),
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
            let n = t.add_net_bit(name, Some(bit), top).unwrap();
            let p = t.add_port(top, name, Some(bit), PortDir::Input).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        };
        port("a", 0);
        port("a[0]", 0);
        port("a[0]", 1);
        let n = t.add_net("clk", top).unwrap();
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
