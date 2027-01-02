//! Recovery and removal checks at an asynchronous clear pin, on a hand-written library: a flop
//! `DFFR` with the clear `RESET_B`, whose recovery and removal tables are constants, so every
//! slack is a sum of the numbers below.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_timing::checks::EndKind;
use sc_timing::checks::flop::CheckLabel;
use sc_timing::{El, PathFilter, Rf, Scenario, Timer, TimingKnobs, WireKnobs};

use crate::common;

const SC: Scenario = Scenario(0);

const TECH: &str = "VERSION 5.7 ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\n\
    MANUFACTURINGGRID 0.005 ;\nSITE unit\n CLASS CORE ;\n SIZE 0.46 BY 2.72 ;\nEND unit\n\
    LAYER m1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.46 ;\n WIDTH 0.14 ;\nEND m1\n\
    END LIBRARY\n";

/// The macro `DFFR`: clock `CLK`, data `D`, active-low clear `RESET_B` and output `Q`.
fn lef() -> String {
    let pin = |name: &str, dir: &str, x: f64| {
        format!(
            " PIN {name}\n  DIRECTION {dir} ;\n  USE SIGNAL ;\n  PORT\n   LAYER m1 ;\n    \
             RECT {x} 0.1 {} 0.2 ;\n  END\n END {name}\n",
            x + 0.1
        )
    };
    format!(
        "VERSION 5.7 ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMACRO DFFR\n CLASS CORE ;\n \
         SIZE 1.84 BY 2.72 ;\n SITE unit ;\n{}{}{}{} END DFFR\nEND LIBRARY\n",
        pin("CLK", "INPUT", 0.1),
        pin("D", "INPUT", 0.5),
        pin("RESET_B", "INPUT", 0.9),
        pin("Q", "OUTPUT", 1.3)
    )
}

/// A constant 2 x 2 constraint table of value `v` ns on the related and constrained slew.
fn table(name: &str, v: f64) -> String {
    format!(
        "    {name} (c) {{ index_1 (\"0.0, 1.0\"); index_2 (\"0.0, 1.0\"); \
         values (\"{v}, {v}\", \"{v}, {v}\"); }}\n"
    )
}

/// A check arc against the rising edge of `CLK` with the constants `rise` and `fall` in ns.
fn timing(ty: &str, rise: f64, fall: f64) -> String {
    format!(
        "   timing () {{ related_pin : \"CLK\"; timing_type : {ty};\n{}{}   }}\n",
        table("rise_constraint", rise),
        table("fall_constraint", fall)
    )
}

/// The library: setup and hold of `D`, recovery and removal of `RESET_B` against the rising
/// edge of `CLK`, and the arcs to `Q`.
fn liberty() -> String {
    format!(
        "library (async) {{\n delay_model : table_lookup;\n time_unit : \"1ns\";\n \
         capacitive_load_unit (1, pf);\n voltage_unit : \"1V\";\n \
         lu_table_template (c) {{ variable_1 : related_pin_transition; \
         variable_2 : constrained_pin_transition; }}\n \
         lu_table_template (t) {{ variable_1 : total_output_net_capacitance; \
         index_1 (\"0.001, 0.01\"); }}\n \
         cell (DFFR) {{\n  area : 5.0;\n  \
         ff (IQ, IQN) {{ clocked_on : \"CLK\"; next_state : \"D\"; clear : \"!RESET_B\"; }}\n  \
         pin (CLK) {{ direction : input; clock : true; capacitance : 0.001; }}\n  \
         pin (D) {{ direction : input; capacitance : 0.001;\n{}{}  }}\n  \
         pin (RESET_B) {{ direction : input; capacitance : 0.001;\n{}{}  }}\n  \
         pin (Q) {{ direction : output; function : \"IQ\";\n   \
         timing () {{ related_pin : \"CLK\"; timing_type : rising_edge;\n    \
         cell_rise (t) {{ values (\"0.3, 0.4\"); }} cell_fall (t) {{ values (\"0.3, 0.4\"); }}\n    \
         rise_transition (t) {{ values (\"0.05, 0.06\"); }} \
         fall_transition (t) {{ values (\"0.05, 0.06\"); }}\n   }}\n   \
         timing () {{ related_pin : \"RESET_B\"; timing_type : clear; \
         timing_sense : positive_unate;\n    \
         cell_fall (t) {{ values (\"0.2, 0.3\"); }}\n    \
         fall_transition (t) {{ values (\"0.05, 0.06\"); }}\n   }}\n  }}\n }}\n}}\n",
        timing("setup_rising", 0.10, 0.12),
        timing("hold_rising", 0.01, 0.02),
        timing("recovery_rising", 0.30, 0.40),
        timing("removal_rising", 0.10, 0.20),
    )
}

fn libs() -> LibSet {
    let file = |name: &str, text: String| SourceFile {
        bytes: text.into_bytes(),
        path: name.to_owned(),
    };
    let inputs = LibInputs {
        liberty: file("async.lib", liberty()),
        tech_lef: file("tech.lef", TECH.to_owned()),
        cell_lefs: vec![file("dffr.lef", lef())],
    };
    let built = build(&inputs, "test").unwrap_or_else(|d| panic!("{d:?}"));
    let lib = LoadedLib {
        path: "async".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

/// Clock `clk` of 10 ns; `rst` arrives 1 ns (late) and 0.5 ns (early) after the clock edge, `d`
/// 2 ns and 0.2 ns, and the output has an output delay.
const SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
    set_input_delay -max 1 -clock clk [get_ports rst]\n\
    set_input_delay -min 0.5 -clock clk [get_ports rst]\n\
    set_input_delay -max 2 -clock clk [get_ports d]\n\
    set_input_delay -min 0.2 -clock clk [get_ports d]\n\
    set_output_delay 0.1 -clock clk [get_ports q]\n";

/// `clk`, `d` and `rst` drive one `DFFR`, whose output is the port `q`.
fn db() -> Db {
    let libs = libs();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut nets = std::collections::BTreeMap::new();
    for (i, (name, dir)) in [
        ("clk", PortDir::Input),
        ("d", PortDir::Input),
        ("rst", PortDir::Input),
        ("q", PortDir::Output),
    ]
    .into_iter()
    .enumerate()
    {
        let net = t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap();
        nets.insert(name, net);
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
        let pin = t.add_io_pin(p).unwrap();
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        let x = i32::try_from(i).unwrap() * 20_000;
        t.place_io_pin(pin, Point { x, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let inst = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "u",
            top,
            MasterRef::LibCell(libs.cell("DFFR").unwrap()),
        )
        .unwrap();
    for (pin, net) in [("CLK", "clk"), ("D", "d"), ("RESET_B", "rst"), ("Q", "q")] {
        let p = t.add_pin(inst, pin).unwrap();
        t.connect(p, Some(nets[net])).unwrap();
    }
    t.place(
        inst,
        Point {
            x: 5_000,
            y: 10_000,
        },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    t.add_constraints("t.sdc", "default", common::sdc(SDC, "t.sdc"))
        .unwrap();
    let _ = t.commit("design");
    db
}

fn timer(db: &Db) -> (Timer, Vec<craft_api::diag::Diagnostic>) {
    let k = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    };
    let (mut t, diags) = crate::from_db(db, &k, &WireKnobs::default(), &Job::new(None))
        .unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&Job::new(None)).unwrap();
    (t, diags)
}

fn close(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-6, "got {got}, want {want}");
}

#[test]
fn recovery_and_removal_are_timed_and_not_reported_as_untimed() {
    let (_, diags) = timer(&db());
    assert!(
        diags.iter().all(|d| d.code().as_str() != "TIM0304"),
        "{diags:?}"
    );
    // The clear arc to Q stays out of the graph by default.
    assert!(
        diags.iter().any(|d| d.code().as_str() == "TIM0110"),
        "{diags:?}"
    );
}

#[test]
fn the_slack_of_the_clear_pin_is_the_period_less_arrival_and_recovery() {
    let (mut t, _) = timer(&db());
    let rst = t.vertex("u/RESET_B").unwrap();
    let ep = t.endpoints().iter().find(|e| e.vertex == rst).unwrap();
    assert_eq!(ep.kind, EndKind::AsyncPin);
    // Recovery: 10 ns less the 1 ns arrival less 0.30 ns for a rising and 0.40 ns for a falling
    // deassertion edge.
    let late = t.slack(rst, SC, El::Late).unwrap().unwrap();
    close(late[Rf::Rise.idx()], 8700.0);
    close(late[Rf::Fall.idx()], 8600.0);
    // Removal: the 0.5 ns early arrival less 0.10 ns and 0.20 ns.
    let early = t.slack(rst, SC, El::Early).unwrap().unwrap();
    close(early[Rf::Rise.idx()], 400.0);
    close(early[Rf::Fall.idx()], 300.0);
}

#[test]
fn a_path_to_the_clear_pin_names_its_check_kind() {
    let (mut t, _) = timer(&db());
    let rst = t.vertex("u/RESET_B").unwrap();
    for (el, label, slack) in [
        (El::Late, CheckLabel::LibRecovery, 8600.0),
        (El::Early, CheckLabel::LibRemoval, 300.0),
    ] {
        let p = t
            .critical_paths(
                SC,
                1,
                &PathFilter {
                    clock: None,
                    endpoint: Some(rst),
                    through: None,
                    tag: None,
                    el,
                },
            )
            .unwrap()
            .remove(0);
        let c = p.capture.as_ref().unwrap();
        assert_eq!(c.kind, EndKind::AsyncPin);
        assert_eq!(c.capture.label, label);
        assert_eq!(c.name, "u");
        close(p.slack, slack);
    }
}

#[test]
fn the_data_pin_keeps_its_setup_and_hold_checks() {
    let (mut t, _) = timer(&db());
    let d = t.vertex("u/D").unwrap();
    let ep = t.endpoints().iter().find(|e| e.vertex == d).unwrap();
    assert_eq!(ep.kind, EndKind::FlopD);
    let late = t.slack(d, SC, El::Late).unwrap().unwrap();
    close(late[Rf::Rise.idx()], 10_000.0 - 2000.0 - 100.0);
    close(late[Rf::Fall.idx()], 10_000.0 - 2000.0 - 120.0);
    let early = t.slack(d, SC, El::Early).unwrap().unwrap();
    close(early[Rf::Rise.idx()], 200.0 - 10.0);
    close(early[Rf::Fall.idx()], 200.0 - 20.0);
}
