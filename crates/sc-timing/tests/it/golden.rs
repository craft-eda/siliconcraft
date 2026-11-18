//! Needs `SC_SKY130_HD`.
//!
//! - `regression_pin_small_design` pins the endpoint slacks of `testdata/small.v` with
//!   `testdata/small.sdc`, bit for bit. **The values were recorded from the timer itself**, so
//!   the test says that nothing changed, not that the numbers are right. A change of any of them
//!   is a change of the timer's numbers: check that it is meant, then take the new values from
//!   the failure message. Correctness is checked against hand formulas in `src/timer_tests.rs`
//!   and by `an_endpoint_slack_by_hand_from_table_values` below.
#![allow(clippy::unwrap_used, reason = "test code")]

use crate::common;

use std::fmt::Write as _;

use sc_db::{Db, PortDir};
use sc_kernel::Job;
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};

const SC: Scenario = Scenario(0);

/// The endpoint name and the bits of the slack by `[setup rise, setup fall, hold rise, hold
/// fall]`, in the order of `Timer::endpoints`.
const GOLDEN: &[(&str, [u64; 4])] = &[
    (
        "u_f3/D",
        [
            0x407e_7f00_8bef_acda,
            0x407b_506d_3e13_d1ea,
            0x4078_3623_884c_fcfe,
            0x4079_87be_e77d_03b6,
        ],
    ),
    (
        "u_f1/D",
        [
            0x4084_31bb_e7ce_d5a7,
            0x4082_9c35_537e_7307,
            0x406d_7e12_d504_78d6,
            0x4070_a5e8_8d0f_eb98,
        ],
    ),
    (
        "u_f2/D",
        [
            0xc05c_8189_999c_c650,
            0xc05f_d095_d107_bfe8,
            0x4078_ded0_ab3f_580f,
            0x4079_09f8_9e06_86b8,
        ],
    ),
    (
        "y",
        [
            0x406e_7656_c8cc_bf3c,
            0x4070_4157_959c_79fe,
            0x4084_9a38_00c3_b902,
            0x4083_f9d8_9464_597e,
        ],
    ),
    (
        "z",
        [
            0x406b_634e_9d20_ae68,
            0x406d_fe6f_391a_52d8,
            0x4086_d72c_58b7_d466,
            0x4086_3064_31b9_6b4a,
        ],
    ),
];

fn load() -> sc_db::Snapshot {
    let dir = std::path::Path::new(crate::manifest_dir()).join("testdata");
    let v = std::fs::read(dir.join("small.v")).unwrap();
    let sdc = std::fs::read_to_string(dir.join("small.sdc")).unwrap();
    let (netlist, _) = sc_io::verilog::read::read(&v, "small.v").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
    t.add_constraints("small.sdc", "default", common::sdc(&sdc, "small.sdc"))
        .unwrap();
    let _ = t.commit("small");
    // The ports are those of the Verilog.
    let snap = db.snapshot();
    assert!((0..snap.design.ports.len()).any(|i| *snap.design.ports.dir.get(i) == PortDir::Output));
    snap
}

#[test]
fn regression_pin_small_design() {
    let snap = load();
    let (mut t, _) = Timer::new(
        &snap,
        &TimingKnobs::default(),
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    let mut got: Vec<(String, [u64; 4])> = Vec::new();
    let eps: Vec<_> = t.endpoints().iter().map(|e| e.vertex).collect();
    for v in eps {
        let late = t.slack(v, SC, El::Late).unwrap().unwrap();
        let early = t.slack(v, SC, El::Early).unwrap().unwrap();
        got.push((
            t.name(v),
            [
                late[0].to_bits(),
                late[1].to_bits(),
                early[0].to_bits(),
                early[1].to_bits(),
            ],
        ));
    }
    let mut text = String::new();
    for (n, b) in &got {
        writeln!(
            text,
            "    (\"{n}\", [{:#x}, {:#x}, {:#x}, {:#x}]),",
            b[0], b[1], b[2], b[3]
        )
        .unwrap();
    }
    let want: Vec<(String, [u64; 4])> = GOLDEN.iter().map(|(n, b)| ((*n).to_owned(), *b)).collect();
    assert!(got == want, "the slacks are now:\n{text}");
}

/// One sky130 inverter between an input and an output port, in correlate mode, with the input
/// slew and the output load on grid points of the delay tables. The expected slack is computed
/// here from the stored table values, not by the timer:
///
/// - the input rises or falls at 0 with an input delay of 0 and the slew `s`;
/// - a rising output follows a falling input: `arrival = cell_rise[s][c]`, and a falling output
///   `cell_fall[s][c]`, with `c` the load of the output port;
/// - the clock period is 1000 and the output delay 100, so the required time is 900 and
///   `slack = 900 - arrival`.
#[test]
fn an_endpoint_slack_by_hand_from_table_values() {
    use sc_db::library::TableVar;
    let libs = common::sky130();
    let id = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
    let arc = libs
        .master(id)
        .arcs
        .iter()
        .find(|a| a.kind == sc_db::library::ArcKind::Combinational)
        .unwrap();
    // The value of table `t` at slew `s` and load `c`, read from its axes and values.
    let at = |t: &sc_db::library::Table, s: f64, c: f64| {
        let (axis_s, axis_c) = if t.var_1 == Some(TableVar::InputSlewPs) {
            (&t.index_1, &t.index_2)
        } else {
            (&t.index_2, &t.index_1)
        };
        let i = axis_s
            .iter()
            .position(|&x| x.to_bits() == s.to_bits())
            .unwrap();
        let j = axis_c
            .iter()
            .position(|&x| x.to_bits() == c.to_bits())
            .unwrap();
        if t.var_1 == Some(TableVar::InputSlewPs) {
            t.values[i * t.index_2.len() + j]
        } else {
            t.values[j * t.index_2.len() + i]
        }
    };
    let rise = arc.tables.cell_rise.as_ref().unwrap();
    let fall = arc.tables.cell_fall.as_ref().unwrap();
    let (slews, loads) = if rise.var_1 == Some(TableVar::InputSlewPs) {
        (&rise.index_1, &rise.index_2)
    } else {
        (&rise.index_2, &rise.index_1)
    };
    let (s, c) = (slews[2], loads[3]);
    let want_rise = 900.0 - at(rise, s, c);
    let want_fall = 900.0 - at(fall, s, c);

    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let (na, ny) = (t.add_net("na", top).unwrap(), t.add_net("ny", top).unwrap());
    for (name, dir, net) in [("a", PortDir::Input, na), ("y", PortDir::Output, ny)] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    let inst = t.add_inst("u", top, sc_db::MasterRef::LibCell(id)).unwrap();
    for (pin, net) in [("A", na), ("Y", ny)] {
        let p = t.add_pin(inst, pin).unwrap();
        t.connect(p, Some(net)).unwrap();
    }
    let sdc = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 1000 -waveform {{0 500}}\n\
         set_input_delay 0 -clock clk [get_ports a]\n\
         set_input_transition {s:?} [get_ports a]\n\
         set_output_delay 100 -clock clk [get_ports y]\n\
         set_load {c:?} [get_ports y]\n"
    );
    t.add_constraints("h.sdc", "default", common::sdc(&sdc, "h.sdc"))
        .unwrap();
    let _ = t.commit("hand");
    let knobs = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        ..TimingKnobs::default()
    };
    let (mut timer, _) = Timer::new(
        &db.snapshot(),
        &knobs,
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    let y = timer.vertex("y").unwrap();
    let got = timer.slack(y, SC, El::Late).unwrap().unwrap();
    assert_eq!(got[0].to_bits(), want_rise.to_bits(), "{got:?} {want_rise}");
    assert_eq!(got[1].to_bits(), want_fall.to_bits(), "{got:?} {want_fall}");
}

/// The arrival at an input port with `set_driving_cell` in estimate mode, as the timer computes
/// it now: the driving cell's estimate at the port load minus its estimate at load 0, and the
/// estimate at load 0 is the fit at the lowest sampled gain `gain_lo` (the gain is clamped to
/// the fit range, so a zero load is not evaluated at zero), and both queries count in
/// `TIM0303`.
#[test]
fn estimate_drive_cell_zero_load_is_the_lowest_sampled_gain() {
    use sc_timing::Rf;
    use sc_timing::delay::{DelayMode, PackedLib, calc};
    let libs = common::sky130();
    let (packed, _) = PackedLib::build(libs).unwrap();
    let buf = libs.cell("sky130_fd_sc_hd__buf_2").unwrap();
    let rec = packed
        .arcs_of(buf)
        .iter()
        .find(|a| a.kind == sc_db::library::ArcKind::Combinational)
        .unwrap();
    let fit = packed.fit_of(rec).unwrap().rise.as_ref().unwrap();
    let est = calc(DelayMode::Estimate);
    let (slew, load) = (50.0, 5.0);
    let at = |c: f64| est.arc(&packed, rec, slew, c, Rf::Rise).unwrap();
    let zero = at(0.0);
    let lowest = at(fit.gain_lo * rec.from_cap_ff);
    assert!(fit.gain_lo > 0.0);
    assert!(zero.clamped, "a zero load lies below the fit range");
    assert_eq!(zero.delay.to_bits(), lowest.delay.to_bits());
    let want = 100.0 + (at(load).delay - zero.delay);

    // A feedthrough: input `a` to output `y` on one net, whose only load is `set_load` on `y`.
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let n = t.add_net("n", top).unwrap();
    for (name, dir) in [("a", PortDir::Input), ("y", PortDir::Output)] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    }
    let sdc = format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 1000 -waveform {{0 500}}\n\
         set_input_delay 100 -clock clk [get_ports a]\n\
         set_driving_cell -lib_cell sky130_fd_sc_hd__buf_2 -input_transition_rise {slew:?} \
         -input_transition_fall {slew:?} [get_ports a]\n\
         set_output_delay 100 -clock clk [get_ports y]\n\
         set_load {load:?} [get_ports y]\n"
    );
    t.add_constraints("d.sdc", "default", common::sdc(&sdc, "d.sdc"))
        .unwrap();
    let _ = t.commit("drive");
    let knobs = TimingKnobs {
        delay_calc: "estimate".to_owned(),
        ..TimingKnobs::default()
    };
    let (mut timer, _) = Timer::new(
        &db.snapshot(),
        &knobs,
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    let a = timer.vertex("a").unwrap();
    let arr = timer.arrival(a, SC).unwrap();
    let got = arr[0].1[El::Late.idx()][Rf::Rise.idx()];
    assert_eq!(got.to_bits(), want.to_bits(), "{got} {want}");
    // Both queries of the driving cell count in `TIM0303`: per output edge the one at the load
    // and the one at load 0, once for late and once for early.
    let per_edge: u32 = Rf::ALL
        .iter()
        .map(|&rf| {
            let q = |c: f64| u32::from(est.arc(&packed, rec, slew, c, rf).unwrap().clamped);
            q(load) + q(0.0)
        })
        .sum();
    assert!(per_edge >= 2, "both zero-load queries are clamped");
    let notes = timer.notes().unwrap();
    let n = notes
        .iter()
        .find(|d| d.code().as_str() == "TIM0303")
        .expect("TIM0303");
    assert!(
        n.message.starts_with(&format!(
            "{} delay queries lay outside the fit range",
            2 * per_edge
        )),
        "{}",
        n.message
    );
}
