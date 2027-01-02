//! The SDC writer: written text reads back to the same commands.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_sdc as sdc;
use sc_sdc::{
    ClockSel, Cmd, Constraint, Constraints, IoDir, MinMax, ObjSpec, PathSpec, RiseFall, SrcSpan,
};

const ZERO_SPAN: SrcSpan = SrcSpan { start: 0, end: 0 };

fn strip_obj(o: &mut ObjSpec) {
    match o {
        ObjSpec::Query(q) => {
            q.at = ZERO_SPAN;
            strip_objs(&mut q.of_objects);
            strip_objs(&mut q.objects);
        }
        ObjSpec::Name { at, .. } => *at = ZERO_SPAN,
    }
}

fn strip_objs(list: &mut [ObjSpec]) {
    list.iter_mut().for_each(strip_obj);
}

fn strip_path(p: &mut PathSpec) {
    strip_objs(&mut p.from);
    strip_objs(&mut p.to);
    for t in &mut p.through {
        strip_objs(t);
    }
}

fn strip_sel(s: Option<&mut ClockSel>) {
    if let Some(s) = s {
        strip_objs(&mut s.clocks);
    }
}

/// The constraints without spans and file indices.
fn plain(cmds: &[Constraint]) -> Vec<Constraint> {
    let mut out = cmds.to_vec();
    for c in &mut out {
        c.file = 0;
        c.at = ZERO_SPAN;
        match &mut c.cmd {
            Cmd::CurrentDesign { .. } | Cmd::SetUnits { .. } | Cmd::KnownMissing { .. } => {}
            Cmd::CreateClock { sources, .. } => strip_objs(sources),
            Cmd::CreateGeneratedClock {
                source,
                master,
                targets,
                ..
            } => {
                strip_objs(source);
                if let Some(m) = master {
                    strip_obj(m);
                }
                strip_objs(targets);
            }
            Cmd::SetClockLatency {
                clocks, objects, ..
            } => {
                strip_objs(clocks);
                strip_objs(objects);
            }
            Cmd::SetClockUncertainty {
                from, to, objects, ..
            } => {
                strip_sel(from.as_mut());
                strip_sel(to.as_mut());
                strip_objs(objects);
            }
            Cmd::SetClockGroups { groups, .. } => {
                for g in groups {
                    strip_objs(g);
                }
            }
            Cmd::SetIoDelay {
                clock,
                reference_pin,
                ports,
                ..
            } => {
                if let Some(o) = clock {
                    strip_obj(o);
                }
                if let Some(o) = reference_pin {
                    strip_obj(o);
                }
                strip_objs(ports);
            }
            Cmd::SetDrivingCell { ports, .. } | Cmd::SetInputTransition { ports, .. } => {
                strip_objs(ports);
            }
            Cmd::SetLoad { objects, .. }
            | Cmd::SetLoadOf { objects, .. }
            | Cmd::SetCaseAnalysis { objects, .. }
            | Cmd::SetIdealNetwork { objects, .. }
            | Cmd::SetPropagatedClock { objects }
            | Cmd::SetMaxTransition { objects, .. }
            | Cmd::SetMaxCapacitance { objects, .. }
            | Cmd::SetMaxFanout { objects, .. }
            | Cmd::SetDisableClockGatingCheck { objects }
            | Cmd::SetDontTouch { objects, .. } => strip_objs(objects),
            Cmd::SetClockTransition { clocks, .. } => strip_objs(clocks),
            Cmd::SetIoLatency { clock, .. } => strip_obj(clock),
            Cmd::SetFalsePath { path, .. }
            | Cmd::SetMulticyclePath { path, .. }
            | Cmd::SetMaxDelay { path, .. } => strip_path(path),
            Cmd::SetSense { clocks, pins, .. } => {
                strip_objs(clocks);
                strip_objs(pins);
            }
        }
    }
    out
}

fn read(src: &str) -> Vec<Constraint> {
    sdc::read(src.as_bytes(), "t.sdc").unwrap().0
}

fn model(cmds: Vec<Constraint>) -> Constraints {
    Constraints {
        files: vec!["t.sdc".into()],
        file_modes: vec!["default".into()],
        cmds,
    }
}

fn write(cmds: Vec<Constraint>) -> String {
    sdc::write(&model(cmds)).unwrap().text
}

#[test]
fn every_command_and_option_reads_back() {
    let a = read(craft_testdata::EXAMPLE_SDC);
    let text = write(a.clone());
    assert_eq!(plain(&a), plain(&read(&text)), "{text}");
    for name in sdc::WRITTEN {
        assert!(
            text.lines().any(|l| l.starts_with(name)),
            "`{name}` is not written"
        );
    }
}

#[test]
fn repository_files_read_back() {
    let root = format!("{}/../..", super::manifest_dir());
    let mut read_ok = 0;
    for f in [
        "crates/sc-timing/testdata/small.sdc",
        "crates/sc-app/help/data/flat.sdc",
        "crates/sc-app/help/data/sel_reg.sdc",
    ] {
        let src = std::fs::read(format!("{root}/{f}")).unwrap();
        // A file that needs flow variables is not read here.
        let Ok((a, _)) = sdc::read(&src, f) else {
            continue;
        };
        read_ok += 1;
        let text = write(a.clone());
        assert_eq!(plain(&a), plain(&read(&text)), "{f}");
    }
    assert!(read_ok >= 2);
}

#[test]
fn clock_groups_driving_cells_and_tcl_variables_read_back() {
    let path = format!(
        "{}/tests/data/clocks_and_drivers.sdc",
        super::manifest_dir()
    );
    let src = std::fs::read(&path).unwrap();
    let (a, _) = sdc::read(&src, &path).unwrap();
    let text = write(a.clone());
    assert_eq!(plain(&a), plain(&read(&text)), "{text}");
    for want in [
        "set_clock_groups -asynchronous",
        "set_driving_cell",
        "-lib_cell buf_2",
        "[get_ports {src_data_i[*] src_valid_i}]",
        "-period 2.4",
    ] {
        assert!(text.contains(want), "`{want}` is not written:\n{text}");
    }
}

#[test]
fn names_and_queries_in_one_list_read_back() {
    let src = "set_false_path -from [list [get_ports {a}] [get_ports {b[3] c}]] -to \"[get_pins u/D] x\"\n\
               set_max_delay 1 -from [get_ports -regexp -nocase {a.* b}]";
    let a = read(src);
    let text = write(a.clone());
    assert_eq!(plain(&a), plain(&read(&text)), "{text}");
    assert!(text.contains("[list [get_ports {a}]"), "{text}");
}

#[test]
fn bus_bits_are_braced() {
    let a = read("set_load 0.1 [get_ports {d[0] d[1]}]");
    let text = write(a.clone());
    assert!(text.contains("[get_ports {d[0] d[1]}]"), "{text}");
    assert_eq!(plain(&a), plain(&read(&text)));
}

#[test]
fn values_are_exact() {
    let a = read(
        "create_clock -name c -period 3.3333333333333335 [get_ports c]\nset_load 1e-15 [get_ports q]",
    );
    let text = write(a.clone());
    assert!(text.contains("-period 3.3333333333333335"), "{text}");
    assert_eq!(plain(&a), plain(&read(&text)));
}

fn one(cmd: Cmd) -> Constraints {
    model(vec![Constraint {
        file: 0,
        at: SrcSpan { start: 0, end: 0 },
        cmd,
    }])
}

fn name(t: &str) -> ObjSpec {
    ObjSpec::Name {
        text: t.into(),
        at: SrcSpan { start: 0, end: 0 },
    }
}

fn codes(c: &Constraints) -> Vec<String> {
    sdc::write(c)
        .unwrap_err()
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

#[test]
fn what_cannot_be_written_is_an_error_with_its_code() {
    let c = one(Cmd::SetPropagatedClock {
        objects: vec![name("a\\b")],
    });
    assert_eq!(codes(&c), ["SDC0030"]);
    let c = one(Cmd::SetPropagatedClock {
        objects: vec![name("-x")],
    });
    assert_eq!(codes(&c), ["SDC0030"]);
    let c = one(Cmd::SetMaxFanout {
        value: f64::NAN,
        objects: vec![name("a")],
    });
    assert_eq!(codes(&c), ["SDC0031"]);
    let c = one(Cmd::SetIoDelay {
        dir: IoDir::Input,
        value: 1.0,
        clock: None,
        clock_fall: false,
        add_delay: false,
        source_latency_included: false,
        network_latency_included: false,
        reference_pin: None,
        rf: RiseFall::Both,
        mm: MinMax::Both,
        ports: vec![name("a")],
    });
    assert_eq!(codes(&c), ["SDC0032"]);
}

#[test]
fn settings_without_an_sdc_command_are_left_out_with_a_diagnostic() {
    let mut c = one(Cmd::SetIoLatency {
        value: 0.1,
        clock: name("clk"),
    });
    let mut second = c.cmds[0].clone();
    second.cmd = Cmd::KnownMissing {
        pattern: "x*".into(),
        reason: "r".into(),
    };
    c.cmds.push(second);
    let w = sdc::write(&c).unwrap();
    assert_eq!(w.text, "set sdc_version 2.2\n");
    let codes: Vec<&str> = w.diags.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["SDC0028", "SDC0029"]);
}

#[test]
fn clock_transition_round_trips_with_its_edge_and_side() {
    let src = "set_clock_transition 0.2 [get_clocks c]\nset_clock_transition -rise -min 0.1 [get_clocks c]\nset_clock_transition -fall -max 0.3 [get_clocks {c d}]";
    let a = read(src);
    assert_eq!(a.len(), 3);
    let text = write(a.clone());
    assert!(
        text.contains("set_clock_transition -rise -min 0.1"),
        "{text}"
    );
    assert!(
        text.contains("set_clock_transition -fall -max 0.3"),
        "{text}"
    );
    assert_eq!(plain(&a), plain(&read(&text)));
}

#[test]
fn dont_touch_round_trips_with_its_value() {
    let a = read("set_dont_touch [get_cells u1] true\nset_dont_touch [get_nets n1] false");
    let text = write(a.clone());
    assert!(
        text.contains("set_dont_touch [get_cells {u1}] true"),
        "{text}"
    );
    assert!(
        text.contains("set_dont_touch [get_nets {n1}] false"),
        "{text}"
    );
    assert_eq!(plain(&a), plain(&read(&text)));
}
