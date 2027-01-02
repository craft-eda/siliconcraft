//! The power of instances: hand cases of the three parts, the rules for the library data that
//! has several readings, the groups and the threads.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, NetId};
use craft_db::Snapshot;
use craft_db::library::{
    FnVar, Function, InternalPowerArc, LeakageState, Library, PinDirection, Table, TableVar,
};
use craft_kernel::{Job, run_at};
use sc_power::codes::{
    CONDITION_TOO_LARGE, NO_LEAKAGE, NO_LIBERTY, NO_RELATED_PIN, NO_SLEW, NO_VOLTAGE,
    STATE_VARIABLE, UNCONNECTED_PIN,
};
use sc_power::{
    Activity, ActivitySource, Group, InstPower, PowerKnobs, PowerReport, analyse, propagate,
};
use sc_timing::{Scenario, Timer};

use crate::common::{self, design_on, net, timer};

/// A clock of 0.1 ns: the user densities of these tests (a few toggles per ns) are changes
/// of at most 0.5 per period, below the bound of the change density.
const SDC: &str = "create_clock -name clk -period 0.1 [get_ports clk]\n";

const SC: Scenario = Scenario(0);

fn close(a: f64, b: f64) {
    assert!(
        (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0),
        "{a} != {b}"
    );
}

/// The compiled sky130 library, changed by `edit`.
fn lib_with(edit: &dyn Fn(&mut Library)) -> craft_db::LibSet {
    let mut lib = (*common::sky130().libs[0].library).clone();
    edit(&mut lib);
    let loaded = craft_db::LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: std::sync::Arc::new(lib),
    };
    craft_db::LibSet::from_libraries("tt", vec![loaded]).unwrap()
}

fn pin_ix(lib: &Library, cell: &str, pin: &str) -> u16 {
    let m = lib.masters.iter().find(|m| m.name == cell).unwrap();
    u16::try_from(m.pins.iter().position(|p| p.name == pin).unwrap()).unwrap()
}

fn master<'a>(lib: &'a mut Library, cell: &str) -> &'a mut craft_db::library::Master {
    lib.masters.iter_mut().find(|m| m.name == cell).unwrap()
}

/// A table of one value.
fn constant(v: f64) -> Table {
    Table {
        var_1: None,
        index_1: vec![],
        var_2: None,
        index_2: vec![],
        values: vec![v],
    }
}

/// The plane `e0 + 0.02 * slew + 1.5 * load` (times `k`) on slews 0 and 1000 ps and loads 0
/// and 100 fF, in fJ.
fn plane(k: f64) -> Table {
    Table {
        var_1: Some(TableVar::InputSlewPs),
        index_1: vec![0.0, 1000.0],
        var_2: Some(TableVar::LoadFf),
        index_2: vec![0.0, 100.0],
        values: vec![10.0 * k, 160.0 * k, 30.0 * k, 180.0 * k],
    }
}

fn arc(related: Vec<u16>, rise: Option<Table>, fall: Option<Table>) -> InternalPowerArc {
    InternalPowerArc {
        related,
        when: None,
        pg_pin: None,
        rise,
        fall,
    }
}

/// A leakage group on the supply pin `pg_pin`.
fn ls(when: Function, value_nw: f64, pg_pin: Option<u16>) -> LeakageState {
    LeakageState {
        when,
        value_nw,
        pg_pin,
    }
}

/// Power of a design: the report and the notes, with user activities by net name
/// `(name, density, probability)`.
fn run_power(
    snap: &Snapshot,
    user: &[(&str, f64, f64)],
) -> Result<(PowerReport, Vec<Diagnostic>, Timer), Diagnostic> {
    let mut t = timer(snap);
    let user: BTreeMap<NetId, Activity> = user
        .iter()
        .map(|&(n, density, prob)| {
            (
                net(snap, n),
                Activity {
                    density,
                    prob,
                    source: ActivitySource::User,
                },
            )
        })
        .collect();
    let job = Job::new(None);
    let (acts, _) = propagate(&t, snap, &PowerKnobs::default(), &user, &job)?;
    let (rep, notes) = analyse(&mut t, SC, snap, &acts, &job)?;
    Ok((rep, notes, t))
}

fn inst(snap: &Snapshot, name: &str) -> InstId {
    let d = &snap.design;
    InstId::new(
        (0..d.insts.len())
            .find(|&i| &*d.inst_name(i) == name)
            .unwrap_or_else(|| panic!("no instance {name}")),
    )
}

fn of(rep: &PowerReport, id: InstId) -> InstPower {
    rep.per_inst.iter().find(|p| p.0 == id).unwrap().1
}

/// Slews exist only where a data path is timed, so the input has a delay.
const SDC_INV: &str = "create_clock -name clk -period 0.1 [get_ports clk]\n\
    set_input_delay 0 -clock clk [get_ports a]\n\
    set_input_transition -rise 0.2 [get_ports a]\n\
    set_input_transition -fall 0.4 [get_ports a]\nset_load 0.02 [get_ports y]\n";

/// The clock and a delay on the inputs a and b.
const SDC_AB: &str = "create_clock -name clk -period 0.1 [get_ports clk]\n\
    set_input_delay 0 -clock clk [get_ports {a b}]\n";

const INV: &str = "module top(input clk, input a, output y);\n\
    sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y));\nendmodule\n";

/// The inverter with the planar tables of the tests (and its leakage and input power cleared).
fn inv_lib(arcs: impl Fn(u16) -> Vec<InternalPowerArc>) -> craft_db::LibSet {
    lib_with(&|lib| {
        let a = pin_ix(lib, "sky130_fd_sc_hd__inv_1", "A");
        let y = pin_ix(lib, "sky130_fd_sc_hd__inv_1", "Y");
        let m = master(lib, "sky130_fd_sc_hd__inv_1");
        m.leakage_nw = Some(7.5);
        m.leakage_states.clear();
        m.pins[usize::from(a)].internal.clear();
        m.pins[usize::from(y)].internal = arcs(a);
    })
}

/// One inverter, a known slew (200 ps), a known load and a known density: the three parts by
/// hand. The energy of an output edge is the table at the slew of the input edge that causes it
/// (the inverter is negative unate) and the load; the pin density is shared by the edges, so the
/// power is the density times the mean energy. 1 fJ at 1 per ns is 1 uW, 1000 nW.
#[test]
fn inverter_hand_case() {
    let libs = inv_lib(|a| vec![arc(vec![a], Some(plane(1.0)), Some(plane(2.0)))]);
    let snap = design_on(&libs, INV, SDC_INV);
    let (rep, notes, mut t) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    let u = of(&rep, inst(&snap, "u"));
    // The timer's slew and load, which the power reads.
    let v = t.vertex("u/A").unwrap();
    let slew = t.slew(v, SC).unwrap()[1];
    close(slew[0], 200.0);
    close(slew[1], 400.0);
    let load = t
        .driven_load(SC, t.vertex("u/Y").unwrap())
        .unwrap()
        .unwrap();
    // The port load of 20 fF; the wire estimate of one two-pin net adds nothing to a port.
    assert!((20.0..21.0).contains(&load), "{load}");
    // The inverter is negative unate: a rising output follows a falling input (slew 400), a
    // falling output a rising input (slew 200). Rise energy 10 + 0.02 s + 1.5 L, fall twice that.
    let e_rise = 10.0 + 0.02 * 400.0 + 1.5 * load;
    let e_fall = 2.0 * (10.0 + 0.02 * 200.0 + 1.5 * load);
    close(u.internal_nw, 2.0 * (e_rise + e_fall) / 2.0 * 1000.0);
    // At a load of exactly 20 fF the energies are 48 and 88 fJ: 2 per ns times 68 fJ.
    close(e_rise + e_fall - 4.5 * (load - 20.0), 48.0 + 88.0);
    // 0.5 C V^2 D with V = 1.8 V.
    close(u.switching_nw, 0.5 * load * 1.8 * 1.8 * 2.0 * 1000.0);
    close(u.leakage_nw, 7.5);
    // The values by hand at a load of exactly 20 fF: 2 per ns times 68 fJ is 136000 nW, and
    // 0.5 * 20 fF * 3.24 V^2 * 2 per ns is 64800 nW. The load of the run is within 1 fF of
    // that, which moves the internal power by at most 2 * 4.5 / 2 * 1000 nW and the switching
    // power by 5 percent.
    assert!(
        (135_999.0..145_100.0).contains(&u.internal_nw),
        "{}",
        u.internal_nw
    );
    assert!(
        (64_799.0..68_040.0).contains(&u.switching_nw),
        "{}",
        u.switching_nw
    );
}

/// Three states of a two-input cell, `A and B`, `not A and not B` and the rest: each takes its
/// probability from the activities of the inputs (independent). The first group that holds wins
/// where groups overlap; the rest takes the cell value, or 0 with a note.
#[test]
fn leakage_when_states_and_rest() {
    const NAND: &str = "module top(input clk, input a, input b, output y);\n\
        sky130_fd_sc_hd__nand2_1 u (.A(a), .B(b), .Y(y));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__nand2_1";
    let states = |lib: &Library, which: u8| -> Vec<LeakageState> {
        let (a, b) = (
            FnVar::Pin(pin_ix(lib, cell, "A")),
            FnVar::Pin(pin_ix(lib, cell, "B")),
        );
        let f = |bits| Function::TruthTable {
            vars: vec![a, b],
            bits,
        };
        match which {
            0 => vec![ls(f(0b1000), 100.0, None), ls(f(0b0001), 50.0, None)],
            _ => vec![
                ls(
                    Function::TruthTable {
                        vars: vec![a],
                        bits: 0b10,
                    },
                    7.0,
                    None,
                ),
                ls(f(0b1000), 100.0, None),
            ],
        }
    };
    let leak = |rest: Option<f64>, which: u8| {
        let libs = lib_with(&|lib| {
            let s = states(lib, which);
            let m = master(lib, cell);
            m.leakage_nw = rest;
            m.leakage_states = s;
        });
        let snap = design_on(&libs, NAND, SDC_AB);
        let (rep, notes, _) = run_power(&snap, &[("a", 0.0, 0.8), ("b", 0.0, 0.5)]).unwrap();
        (of(&rep, inst(&snap, "u")).leakage_nw, notes)
    };
    // P(A and B) = 0.4, P(not A and not B) = 0.2 * 0.5 = 0.1, the rest 0.5.
    let (l, notes) = leak(Some(10.0), 0);
    close(l, 0.4 * 100.0 + 0.1 * 50.0 + 0.5 * 10.0);
    assert!(notes.is_empty(), "{notes:?}");
    // No cell value: the uncovered states take 0 and a note says so.
    let (l, notes) = leak(None, 0);
    close(l, 0.4 * 100.0 + 0.1 * 50.0);
    let n = notes.iter().find(|d| d.code() == NO_LEAKAGE).unwrap();
    assert!(n.message.contains("1 evaluations"), "{}", n.message);
    assert!(n.message.contains("nand2_1"), "{}", n.message);
    // Overlap: `A` (0.8, value 7) comes before `A and B`, which never takes a state.
    let (l, _) = leak(Some(10.0), 1);
    close(l, 0.8 * 7.0 + 0.2 * 10.0);
}

#[test]
fn no_voltage_is_an_error_naming_the_library() {
    let libs = lib_with(&|lib| {
        lib.nom_voltage_v = None;
        lib.name = "weird_lib_ss".to_owned();
    });
    let snap = design_on(&libs, INV, SDC_INV);
    let e = run_power(&snap, &[]).err().unwrap();
    assert_eq!(e.code(), NO_VOLTAGE);
    assert!(e.message.contains("weird_lib_ss"), "{}", e.message);
    assert!(e.message.contains("nom_voltage"), "{}", e.message);
}

const MIX: &str = "module top(input clk, input d, output q);\n\
    wire clkb, n, qq;\n\
    sky130_fd_sc_hd__clkbuf_1 cb (.A(clk), .X(clkb));\n\
    sky130_fd_sc_hd__dfxtp_1 ff (.CLK(clkb), .D(n), .Q(qq));\n\
    sky130_fd_sc_hd__inv_1 iv (.A(d), .Y(n));\n\
    sky130_fd_sc_hd__buf_1 ob (.A(qq), .X(q));\nendmodule\n";

/// Each instance is in the group of the rule, the groups hold the sums of their instances and
/// the three parts of every group are the sums of the parts of its instances.
#[test]
fn groups_sum_to_the_total() {
    let sdc =
        format!("{SDC}set_input_delay 0 -clock clk [get_ports d]\nset_load 0.01 [get_ports q]\n");
    let snap = design_on(common::sky130(), MIX, &sdc);
    let (rep, _, _) = run_power(&snap, &[("d", 1.0, 0.5)]).unwrap();
    let of_inst = |n: &str| of(&rep, inst(&snap, n));
    let group = |g: Group| rep.groups[&g];
    // The clock buffer is in the clock network and nothing else is; the flop is a register.
    assert_eq!(group(Group::ClockNetwork), of_inst("cb"));
    assert_eq!(group(Group::Registers), of_inst("ff"));
    let mut comb = InstPower::default();
    comb.add(&of_inst("iv"));
    comb.add(&of_inst("ob"));
    assert_eq!(group(Group::Combinational), comb);
    assert_eq!(group(Group::Macros), InstPower::default());
    assert_eq!(group(Group::Io), InstPower::default());
    // All parts are positive here: leakage everywhere, the clock and the data switch.
    for n in ["cb", "ff", "iv", "ob"] {
        let x = of_inst(n);
        assert!(
            x.leakage_nw > 0.0 && x.internal_nw > 0.0 && x.switching_nw > 0.0,
            "{n} {x:?}"
        );
    }
    let total = rep.total();
    let (mut leak, mut internal, mut switching) = (0.0, 0.0, 0.0);
    for (_, x) in &rep.per_inst {
        leak += x.leakage_nw;
        internal += x.internal_nw;
        switching += x.switching_nw;
    }
    close(total.leakage_nw, leak);
    close(total.internal_nw, internal);
    close(total.switching_nw, switching);
    assert_eq!(rep.per_inst.len(), 4);
    assert_ne!(rep.scenario, "");
    // The default activities and the clock: the share of each source adds to 1.
    close(rep.activity_share.iter().sum::<f64>(), 1.0);
    assert!(rep.activity_share[1] > 0.0 && rep.activity_share[2] > 0.0);
}

/// A group on an output pin without `related_pin` is counted once per output transition at the
/// slew 0 and the load of the net: 40 and 60 fJ at a density of 2 per ns, 100 uW.
#[test]
fn an_output_group_without_related_pin_is_counted_with_a_note() {
    let libs = inv_lib(|_| vec![arc(vec![], Some(constant(40.0)), Some(constant(60.0)))]);
    let snap = design_on(&libs, INV, SDC_INV);
    let (rep, notes, _) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    close(of(&rep, inst(&snap, "u")).internal_nw, 2.0 * 50.0 * 1000.0);
    let n = notes.iter().find(|d| d.code() == NO_RELATED_PIN).unwrap();
    assert!(n.message.contains("1 evaluations"), "{}", n.message);
    assert!(n.message.contains("inv_1"), "{}", n.message);
    assert_eq!(notes.len(), 1, "{notes:?}");
}

/// A group without `related_pin` with a condition is counted with the probability of the
/// condition: here the input A at 1, with the probability 0.25.
#[test]
fn an_output_group_without_related_pin_is_weighted_by_its_condition() {
    let cell = "sky130_fd_sc_hd__inv_1";
    let libs = lib_with(&|lib| {
        let (a, y) = (pin_ix(lib, cell, "A"), pin_ix(lib, cell, "Y"));
        let m = master(lib, cell);
        m.pins[usize::from(a)].internal.clear();
        m.pins[usize::from(y)].internal = vec![InternalPowerArc {
            related: vec![],
            when: Some(Function::TruthTable {
                vars: vec![FnVar::Pin(a)],
                bits: 0b10,
            }),
            pg_pin: None,
            rise: Some(constant(40.0)),
            fall: Some(constant(40.0)),
        }];
    });
    let snap = design_on(&libs, INV, SDC_INV);
    let (rep, _, _) = run_power(&snap, &[("a", 2.0, 0.25)]).unwrap();
    close(
        of(&rep, inst(&snap, "u")).internal_nw,
        2.0 * 40.0 * 0.25 * 1000.0,
    );
}

/// A group with the rise table only: the missing edge is 0 and the mean counts both edges. The
/// power run says nothing about it: the library build warned of the group (`LB0123`), and no
/// code of the power run is left for it.
#[test]
fn a_missing_edge_is_zero_and_the_mean_counts_both_edges() {
    let libs = inv_lib(|a| vec![arc(vec![a], Some(constant(40.0)), None)]);
    let snap = design_on(&libs, INV, SDC_INV);
    let (rep, notes, _) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    close(of(&rep, inst(&snap, "u")).internal_nw, 2.0 * 20.0 * 1000.0);
    assert!(notes.is_empty(), "{notes:?}");
}

/// Two related pins in one group count once per output transition: the density of the output
/// is split in proportion to the density of each related pin times the probability that it
/// moves the output. With A at 3 per ns and B at 1 per ns on an AND gate at the probability 0.5,
/// A is three quarters of the transitions.
#[test]
fn a_group_with_two_related_pins_counts_once() {
    const AND: &str = "module top(input clk, input a, input b, output y);\n\
        sky130_fd_sc_hd__and2_1 u (.A(a), .B(b), .X(y));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__and2_1";
    let libs = lib_with(&|lib| {
        let (a, b, x) = (
            pin_ix(lib, cell, "A"),
            pin_ix(lib, cell, "B"),
            pin_ix(lib, cell, "X"),
        );
        let m = master(lib, cell);
        for p in &mut m.pins {
            p.internal.clear();
        }
        // One group for both pins, with the energy 100 fJ.
        m.pins[usize::from(x)].internal = vec![arc(
            vec![a, b],
            Some(constant(100.0)),
            Some(constant(100.0)),
        )];
    });
    let snap = design_on(&libs, AND, SDC_AB);
    let (rep, notes, _) = run_power(&snap, &[("a", 3.0, 0.5), ("b", 1.0, 0.5)]).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    // The inputs change with the probability 0.3 and 0.1 per period of 0.1 ns (h = 0.15 and
    // 0.05), so x differs between two periods with 2 * 0.25 - 2 * 0.35 * 0.45 = 0.185: D(x) =
    // 1.85 per ns, at 100 fJ: 185 uW. Not 2 x.
    close(
        of(&rep, inst(&snap, "u")).internal_nw,
        1.85 * 100.0 * 1000.0,
    );
}

/// A pin of an ideal clock has the transition of `set_clock_transition` as its slew, as the
/// timer reads it for the clock-to-output arcs: the internal power of the clock buffer and of
/// the flop follows it.
#[test]
fn an_ideal_clock_pin_has_the_clock_transition_as_its_slew() {
    let sdc =
        format!("{SDC}set_input_delay 0 -clock clk [get_ports d]\nset_load 0.01 [get_ports q]\n");
    let run = |sdc: &str| {
        let snap = design_on(common::sky130(), MIX, sdc);
        let (rep, _, _) = run_power(&snap, &[("d", 1.0, 0.5)]).unwrap();
        (
            of(&rep, inst(&snap, "cb")).internal_nw,
            of(&rep, inst(&snap, "ff")).internal_nw,
        )
    };
    let (cb0, f0) = run(&sdc);
    let (cb1, f1) = run(&format!("{sdc}set_clock_transition 0.3 [get_clocks clk]\n"));
    assert!(cb0 > 0.0 && f0 > 0.0);
    assert!((cb1 - cb0).abs() > 1e-6 * cb0, "{cb0} {cb1}");
    assert!((f1 - f0).abs() > 1e-6 * f0, "{f0} {f1}");
}

/// The groups of an output pin share its transitions by the density of the related pin times
/// the probability that it moves the output while the condition holds. On an AND gate A moves the
/// output only when B is 1, and B only when A is 1.
#[test]
fn output_groups_share_the_transitions_by_condition_and_boolean_difference() {
    const AND: &str = "module top(input clk, input a, input b, output y);\n\
        sky130_fd_sc_hd__and2_1 u (.A(a), .B(b), .X(y));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__and2_1";
    let with = |groups: &dyn Fn(u16, u16) -> Vec<(u16, u8, f64)>| {
        let libs = lib_with(&|lib| {
            let (a, b, x) = (
                pin_ix(lib, cell, "A"),
                pin_ix(lib, cell, "B"),
                pin_ix(lib, cell, "X"),
            );
            let m = master(lib, cell);
            for p in &mut m.pins {
                p.internal.clear();
            }
            // Each entry: the related pin, the pin whose value is the condition (the condition
            // is that pin at 1, or at 0 when `bits` is 1) and the energy.
            m.pins[usize::from(x)].internal = groups(a, b)
                .into_iter()
                .map(|(rel, bits, e)| {
                    let other = if rel == a { b } else { a };
                    InternalPowerArc {
                        related: vec![rel],
                        when: Some(Function::TruthTable {
                            vars: vec![FnVar::Pin(other)],
                            bits: if bits == 1 { 0b01 } else { 0b10 },
                        }),
                        pg_pin: None,
                        rise: Some(constant(e)),
                        fall: Some(constant(e)),
                    }
                })
                .collect();
        });
        let snap = design_on(&libs, AND, SDC_AB);
        let (rep, notes, _) = run_power(&snap, &[("a", 4.0, 0.5), ("b", 2.0, 0.5)]).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        of(&rep, inst(&snap, "u")).internal_nw
    };
    // Related A, when B is 1 (10 fJ) and when B is 0 (30 fJ): only the first can move the
    // output, whatever the probability of the conditions. With h = 0.2 and 0.1 per period of
    // 0.1 ns, D(y) = (2 * 0.25 - 2 * 0.3 * 0.4) / 0.1 = 2.6, and the pairs of A and B (B at
    // its own density, with its group below) share it.
    let one = with(&|a, _| vec![(a, 0, 10.0), (a, 1, 30.0)]);
    // Only A is related: a = 4 * P(B) = 2 for the first group and 0 for the second: D * 10.
    close(one, 2.6 * 10.0 * 1000.0);
    // A when B (10 fJ) and B when A (50 fJ): the pairs have a = 4 * 0.5 and 2 * 0.5, weights 2/3
    // and 1/3, so the energy is 10 * 2/3 + 50 * 1/3 at D = 2.6.
    let two = with(&|a, b| vec![(a, 0, 10.0), (b, 0, 50.0)]);
    close(two, 2.6 * (10.0 * 2.0 / 3.0 + 50.0 / 3.0) * 1000.0);
}

/// Conditions of an input pin group weight the energy by their probability: the input power of
/// pin A when B is 1 (0.25 probability) and when B is 0.
#[test]
fn an_input_group_is_weighted_by_its_condition() {
    const AND: &str = "module top(input clk, input a, input b, output y);\n\
        sky130_fd_sc_hd__and2_1 u (.A(a), .B(b), .X(y));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__and2_1";
    let libs = lib_with(&|lib| {
        let (a, b) = (pin_ix(lib, cell, "A"), pin_ix(lib, cell, "B"));
        let m = master(lib, cell);
        for p in &mut m.pins {
            p.internal.clear();
        }
        let when = |bits| {
            Some(Function::TruthTable {
                vars: vec![FnVar::Pin(b)],
                bits,
            })
        };
        m.pins[usize::from(a)].internal = vec![
            InternalPowerArc {
                related: vec![],
                pg_pin: None,
                when: when(0b10),
                rise: Some(constant(10.0)),
                fall: Some(constant(10.0)),
            },
            InternalPowerArc {
                related: vec![],
                pg_pin: None,
                when: when(0b01),
                rise: Some(constant(30.0)),
                fall: Some(constant(30.0)),
            },
        ];
    });
    let snap = design_on(&libs, AND, SDC_AB);
    let (rep, _, _) = run_power(&snap, &[("a", 4.0, 0.5), ("b", 0.0, 0.25)]).unwrap();
    // 4 per ns times (0.25 * 10 + 0.75 * 30) fJ = 100 uW.
    close(of(&rep, inst(&snap, "u")).internal_nw, 4.0 * 25.0 * 1000.0);
}

/// A function that reads the pins `vars` as an Aig whose output is the first of them.
fn first_var(vars: Vec<FnVar>) -> Function {
    Function::Aig(craft_db::library::Aig {
        vars,
        ands: vec![],
        output: 2,
    })
}

/// Conditions over more than 12 pins are not evaluated: the leakage takes the cell value, the
/// output transitions are shared with the condition probability 1, and a note counts them.
#[test]
fn big_conditions_are_not_evaluated_with_a_note() {
    let cell = "sky130_fd_sc_hd__inv_1";
    let libs = lib_with(&|lib| {
        let (a, y) = (pin_ix(lib, cell, "A"), pin_ix(lib, cell, "Y"));
        let m = master(lib, cell);
        // Thirteen more input pins that the netlist does not connect.
        let base = m.pins.len();
        for k in 0..13 {
            let mut p = m.pins[usize::from(a)].clone();
            p.name = format!("Z{k:02}");
            p.internal.clear();
            m.pins.push(p);
        }
        let vars: Vec<FnVar> = (0..13)
            .map(|k| FnVar::Pin(u16::try_from(base + k).unwrap()))
            .collect();
        m.leakage_nw = Some(5.0);
        m.leakage_states = vec![ls(first_var(vars.clone()), 99.0, None)];
        m.pins[usize::from(a)].internal.clear();
        m.pins[usize::from(y)].internal = vec![InternalPowerArc {
            related: vec![a],
            pg_pin: None,
            when: Some(first_var(vars)),
            rise: Some(constant(10.0)),
            fall: Some(constant(10.0)),
        }];
    });
    let snap = design_on(&libs, INV, SDC_INV);
    let (rep, notes, _) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    let u = of(&rep, inst(&snap, "u"));
    close(u.leakage_nw, 5.0);
    // The condition has the probability 1: 10 fJ at 2 per ns.
    close(u.internal_nw, 2.0 * 10.0 * 1000.0);
    let big = notes
        .iter()
        .find(|d| d.code() == CONDITION_TOO_LARGE)
        .unwrap();
    assert!(big.message.contains("2 evaluations"), "{}", big.message);
    assert!(big.message.contains("inv_1"), "{}", big.message);
}

/// A related pin on a constant net has no slew: the edge is left out of the mean, with a note.
#[test]
fn a_related_pin_without_a_slew_is_a_note() {
    const AND: &str = "module top(input clk, input a, output y);\n\
        sky130_fd_sc_hd__and2_1 u (.A(a), .B(1'b1), .X(y));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__and2_1";
    let libs = lib_with(&|lib| {
        let (b, x) = (pin_ix(lib, cell, "B"), pin_ix(lib, cell, "X"));
        let m = master(lib, cell);
        for p in &mut m.pins {
            p.internal.clear();
        }
        // Only the tied pin is related: the output moves only because A does, so the pair of
        // B has weight 0 and its slew is never asked; the density is shared by B alone when
        // nothing else moves (A = 0).
        m.pins[usize::from(x)].internal =
            vec![arc(vec![b], Some(constant(50.0)), Some(constant(50.0)))];
    });
    let sdc = format!("{SDC}set_input_delay 0 -clock clk [get_ports a]\n");
    let snap = design_on(&libs, AND, &sdc);
    let (_, notes, _) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    // B has a density of 0, so A = 0 total and the pair gets the whole transition; B has no
    // slew, so both edges are left out.
    let n = notes.iter().find(|d| d.code() == NO_SLEW).unwrap();
    assert!(n.message.contains("2 output edges"), "{}", n.message);
}

/// The state of a register has the probability of its output net, as the activities give it: a
/// leakage state on the state `IQ` of a flop whose data is high 80 percent of the time. The
/// complement `IQN` and a function over the outputs follow from it.
#[test]
fn a_state_takes_the_probability_of_the_output_net() {
    const FF: &str = "module top(input clk, input d, input rb, output q);\n\
        sky130_fd_sc_hd__dfrtp_1 ff (.CLK(clk), .D(d), .RESET_B(rb), .Q(q));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__dfrtp_1";
    let libs = lib_with(&|lib| {
        let m = master(lib, cell);
        m.leakage_nw = Some(0.0);
        m.leakage_states = vec![ls(
            Function::TruthTable {
                vars: vec![FnVar::State(0)],
                bits: 0b10,
            },
            100.0,
            None,
        )];
    });
    let sdc = format!("{SDC}set_input_delay 0 -clock clk [get_ports {{d rb}}]\n");
    let snap = design_on(&libs, FF, &sdc);
    let user = [("d", 1.0, 0.8), ("rb", 0.0, 1.0)];
    let (rep, notes, _) = run_power(&snap, &user).unwrap();
    let (acts, _) = common::run(&snap, &user);
    let pq = common::act(&snap, &acts, "q").prob;
    assert!(
        (pq - 0.5).abs() > 0.1,
        "{pq}: a probability that is not 0.5"
    );
    close(of(&rep, inst(&snap, "ff")).leakage_nw, pq * 100.0);
    assert!(
        notes.iter().all(|d| d.code() != STATE_VARIABLE),
        "{notes:?}"
    );
}

/// `Q` and `Q_N` of a flop with two outputs are one state: the condition `Q and not Q_N` holds
/// when the state is 1, whether or not `Q_N` is connected, not with the probability of two
/// independent pins.
#[test]
fn complementary_outputs_are_one_state() {
    const FF: &str = "module top(input clk, input d, output q);\n\
        sky130_fd_sc_hd__dfxbp_1 ff (.CLK(clk), .D(d), .Q(q));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__dfxbp_1";
    let libs = lib_with(&|lib| {
        let (q, qn) = (pin_ix(lib, cell, "Q"), pin_ix(lib, cell, "Q_N"));
        let m = master(lib, cell);
        m.leakage_nw = Some(1000.0);
        // Variable 0 is Q, variable 1 is Q_N: the row of Q = 1 and Q_N = 0 is 0b01.
        m.leakage_states = vec![ls(
            Function::TruthTable {
                vars: vec![FnVar::Pin(q), FnVar::Pin(qn)],
                bits: 0b0010,
            },
            100.0,
            None,
        )];
    });
    let sdc = format!("{SDC}set_input_delay 0 -clock clk [get_ports d]\n");
    let snap = design_on(&libs, FF, &sdc);
    let user = [("d", 1.0, 0.8)];
    let (rep, notes, _) = run_power(&snap, &user).unwrap();
    let (acts, _) = common::run(&snap, &user);
    let pq = common::act(&snap, &acts, "q").prob;
    close(
        of(&rep, inst(&snap, "ff")).leakage_nw,
        pq * 100.0 + (1.0 - pq) * 1000.0,
    );
    // Q_N has no net and no note about it is raised: the state comes from Q.
    assert!(
        notes
            .iter()
            .all(|d| d.code() != STATE_VARIABLE && d.code() != UNCONNECTED_PIN),
        "{notes:?}"
    );
}

/// A register with no output pin on a net has its state from the activity of its output pin
/// (the register rule applies without a net): the leakage state `IQ` takes the probability 0.8
/// of the data, and no note says a state is missing.
#[test]
fn a_state_with_no_connected_output_comes_from_the_activity_of_its_pin() {
    const FF: &str = "module top(input clk, input d);\n\
        sky130_fd_sc_hd__dfxtp_1 ff (.CLK(clk), .D(d));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__dfxtp_1";
    let state = |lib: &mut Library| {
        let m = master(lib, cell);
        m.leakage_nw = Some(0.0);
        m.leakage_states = vec![ls(
            Function::TruthTable {
                vars: vec![FnVar::State(0)],
                bits: 0b10,
            },
            100.0,
            None,
        )];
    };
    let sdc = format!("{SDC}set_input_delay 0 -clock clk [get_ports d]\n");
    let snap = design_on(&lib_with(&state), FF, &sdc);
    let (rep, notes, _) = run_power(&snap, &[("d", 1.0, 0.8)]).unwrap();
    close(of(&rep, inst(&snap, "ff")).leakage_nw, 80.0);
    assert!(
        notes.iter().all(|d| d.code() != STATE_VARIABLE),
        "{notes:?}"
    );
}

/// A state that no output pin of the cell carries (here `Q` has no function) takes 0.5 and a
/// note counts it.
#[test]
fn a_state_no_output_pin_carries_is_one_half_with_a_note() {
    const FF: &str = "module top(input clk, input d);\n\
        sky130_fd_sc_hd__dfxtp_1 ff (.CLK(clk), .D(d));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__dfxtp_1";
    let libs = lib_with(&|lib| {
        let q = pin_ix(lib, cell, "Q");
        let m = master(lib, cell);
        m.pins[usize::from(q)].function = None;
        m.leakage_nw = Some(0.0);
        m.leakage_states = vec![ls(
            Function::TruthTable {
                vars: vec![FnVar::State(0)],
                bits: 0b10,
            },
            100.0,
            None,
        )];
    });
    let sdc = format!("{SDC}set_input_delay 0 -clock clk [get_ports d]\n");
    let snap = design_on(&libs, FF, &sdc);
    let (rep, notes, _) = run_power(&snap, &[("d", 1.0, 0.8)]).unwrap();
    close(of(&rep, inst(&snap, "ff")).leakage_nw, 50.0);
    let n = notes.iter().find(|d| d.code() == STATE_VARIABLE).unwrap();
    assert!(n.message.contains("1 uses"), "{}", n.message);
    assert!(n.message.contains("dfxtp_1"), "{}", n.message);
}

/// An input pin the design does not connect takes 0.5 in a condition, and a note counts it.
#[test]
fn an_unconnected_input_in_a_condition_is_one_half_with_a_note() {
    const AND: &str = "module top(input clk, input a, output y);\n\
        sky130_fd_sc_hd__and2_1 u (.A(a), .X(y));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__and2_1";
    let libs = lib_with(&|lib| {
        let b = pin_ix(lib, cell, "B");
        let m = master(lib, cell);
        m.leakage_nw = Some(0.0);
        m.leakage_states = vec![ls(
            Function::TruthTable {
                vars: vec![FnVar::Pin(b)],
                bits: 0b10,
            },
            100.0,
            None,
        )];
    });
    let sdc = format!("{SDC}set_input_delay 0 -clock clk [get_ports a]\n");
    let snap = design_on(&libs, AND, &sdc);
    let (rep, notes, _) = run_power(&snap, &[("a", 1.0, 0.5)]).unwrap();
    close(of(&rep, inst(&snap, "u")).leakage_nw, 50.0);
    let n = notes.iter().find(|d| d.code() == UNCONNECTED_PIN).unwrap();
    // The leakage condition and the function of the output pin read B.
    assert!(n.message.contains("2 uses"), "{}", n.message);
    assert!(n.message.contains("and2_1"), "{}", n.message);
}

/// An input with no input delay has no slew in the timer but one in the design-rule check, and
/// the internal power of the cell it drives counts: the same energy as with the delay.
#[test]
fn a_related_pin_on_an_untimed_path_takes_the_slew_of_the_check() {
    let sdc = "create_clock -name clk -period 0.1 [get_ports clk]\n\
        set_input_transition -rise 0.2 [get_ports a]\n\
        set_input_transition -fall 0.4 [get_ports a]\nset_load 0.02 [get_ports y]\n";
    let libs = inv_lib(|a| vec![arc(vec![a], Some(plane(1.0)), Some(plane(2.0)))]);
    let snap = design_on(&libs, INV, sdc);
    let (rep, notes, mut t) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    let v = t.vertex("u/A").unwrap();
    assert!(
        t.slew(v, SC).unwrap()[1][0].is_nan(),
        "the timer has no slew here"
    );
    let load = t
        .driven_load(SC, t.vertex("u/Y").unwrap())
        .unwrap()
        .unwrap();
    // As in `inverter_hand_case`: the output rise follows the input fall (400), the output
    // fall the input rise (200).
    let e_rise = 10.0 + 0.02 * 400.0 + 1.5 * load;
    let e_fall = 2.0 * (10.0 + 0.02 * 200.0 + 1.5 * load);
    close(
        of(&rep, inst(&snap, "u")).internal_nw,
        2.0 * (e_rise + e_fall) / 2.0 * 1000.0,
    );
    assert!(notes.iter().all(|d| d.code() != NO_SLEW), "{notes:?}");
}

/// A pair that has a share of the transitions and no slew at all (its pin is on a constant net)
/// is left out, and the other pair takes the share: the output moves by A and by the constant
/// net B, whose activity is a user value. The group of B draws 50 fJ and the group of A 10 fJ.
#[test]
fn a_pair_without_any_slew_is_left_out_and_the_share_goes_to_the_others() {
    const AND: &str = "module top(input clk, input a, output y);\n\
        wire tie;\n\
        sky130_fd_sc_hd__conb_1 t (.HI(tie));\n\
        sky130_fd_sc_hd__and2_1 u (.A(a), .B(tie), .X(y));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__and2_1";
    let libs = lib_with(&|lib| {
        let (a, b, x) = (
            pin_ix(lib, cell, "A"),
            pin_ix(lib, cell, "B"),
            pin_ix(lib, cell, "X"),
        );
        let m = master(lib, cell);
        for p in &mut m.pins {
            p.internal.clear();
        }
        m.pins[usize::from(x)].internal = vec![
            arc(vec![a], Some(constant(10.0)), Some(constant(10.0))),
            arc(vec![b], Some(constant(50.0)), Some(constant(50.0))),
        ];
    });
    let sdc = format!("{SDC}set_input_delay 0 -clock clk [get_ports a]\n");
    let snap = design_on(&libs, AND, &sdc);
    let user = [("a", 4.0, 0.5), ("tie", 3.0, 0.5)];
    let (rep, notes, _) = run_power(&snap, &user).unwrap();
    let (acts, _) = common::run(&snap, &user);
    let d = common::act(&snap, &acts, "y").density;
    assert!(d > 0.0);
    // All of the output transitions take the energy of A.
    close(of(&rep, inst(&snap, "u")).internal_nw, d * 10.0 * 1000.0);
    let n = notes.iter().find(|d| d.code() == NO_SLEW).unwrap();
    assert!(n.message.contains("2 output edges"), "{}", n.message);
}

/// The groups of two supply pins add up: each pair of group and related pin shares the output
/// transitions with the groups of its own supply pin only. 10 fJ on VPWR and 20 fJ on VGND at
/// 2 transitions per ns is 60 uW, not the mean of the two.
#[test]
fn the_internal_power_of_two_supply_pins_adds_up() {
    let cell = "sky130_fd_sc_hd__inv_1";
    let libs = lib_with(&|lib| {
        let (a, y) = (pin_ix(lib, cell, "A"), pin_ix(lib, cell, "Y"));
        let (vp, vg) = (pin_ix(lib, cell, "VPWR"), pin_ix(lib, cell, "VGND"));
        let m = master(lib, cell);
        for p in &mut m.pins {
            p.internal.clear();
        }
        let on = |g: u16, e: f64| InternalPowerArc {
            pg_pin: Some(g),
            ..arc(vec![a], Some(constant(e)), Some(constant(e)))
        };
        m.pins[usize::from(y)].internal = vec![on(vp, 10.0), on(vg, 20.0)];
    });
    let snap = design_on(&libs, INV, SDC_INV);
    let (rep, notes, _) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    close(of(&rep, inst(&snap, "u")).internal_nw, 2.0 * 30.0 * 1000.0);
    assert!(notes.is_empty(), "{notes:?}");
}

/// The leakage of two supply pins adds up, whichever is listed first: the first group that
/// holds is taken per supply pin, not over all of them.
#[test]
fn the_leakage_of_two_supply_pins_adds_up_in_any_file_order() {
    let cell = "sky130_fd_sc_hd__inv_1";
    let leak = |vss_first: bool| {
        let libs = lib_with(&|lib| {
            let a = pin_ix(lib, cell, "A");
            let (vp, vg) = (pin_ix(lib, cell, "VPWR"), pin_ix(lib, cell, "VGND"));
            let when = |high: bool| Function::TruthTable {
                vars: vec![FnVar::Pin(a)],
                bits: if high { 0b10 } else { 0b01 },
            };
            let m = master(lib, cell);
            m.leakage_nw = Some(100.0);
            let vss = [
                ls(when(true), 0.0, Some(vg)),
                ls(when(false), 1.0, Some(vg)),
            ];
            let vdd = [
                ls(when(true), 6.0, Some(vp)),
                ls(when(false), 2.0, Some(vp)),
            ];
            m.leakage_states = if vss_first {
                vss.into_iter().chain(vdd).collect()
            } else {
                vdd.into_iter().chain(vss).collect()
            };
        });
        let snap = design_on(&libs, INV, SDC_INV);
        let (rep, notes, _) = run_power(&snap, &[("a", 2.0, 0.25)]).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        of(&rep, inst(&snap, "u")).leakage_nw
    };
    // P(A) = 0.25: 0.25 * (6 + 0) + 0.75 * (2 + 1) = 3.75, the cell value never applies.
    close(leak(true), 3.75);
    close(leak(false), 3.75);
}

/// A cell with no Liberty data (a fill cell) is left out of the report and of the groups, and
/// one note counts the instances; it raises no note about leakage.
#[test]
fn cells_without_liberty_are_left_out_with_one_note() {
    const WITH_FILL: &str = "module top(input clk, input d, output q);\n\
        wire clkb, n, qq;\n\
        sky130_fd_sc_hd__clkbuf_1 cb (.A(clk), .X(clkb));\n\
        sky130_fd_sc_hd__dfxtp_1 ff (.CLK(clkb), .D(n), .Q(qq));\n\
        sky130_fd_sc_hd__inv_1 iv (.A(d), .Y(n));\n\
        sky130_fd_sc_hd__buf_1 ob (.A(qq), .X(q));\n\
        sky130_fd_sc_hd__fill_1 f1 ();\n\
        sky130_fd_sc_hd__fill_2 f2 ();\n\
        sky130_fd_sc_hd__tapvpwrvgnd_1 tap ();\nendmodule\n";
    let sdc =
        format!("{SDC}set_input_delay 0 -clock clk [get_ports d]\nset_load 0.01 [get_ports q]\n");
    let snap = design_on(common::sky130(), WITH_FILL, &sdc);
    let (rep, notes, _) = run_power(&snap, &[("d", 1.0, 0.5)]).unwrap();
    assert_eq!(rep.per_inst.len(), 4);
    for n in ["f1", "f2", "tap"] {
        assert!(rep.per_inst.iter().all(|p| p.0 != inst(&snap, n)), "{n}");
    }
    let n = notes.iter().find(|d| d.code() == NO_LIBERTY).unwrap();
    assert!(n.message.contains("3 instances"), "{}", n.message);
    assert!(n.message.contains("fill_1"), "{}", n.message);
    assert!(notes.iter().all(|d| d.code() != NO_LEAKAGE), "{notes:?}");
    // The clock group has the clock buffer alone.
    assert_eq!(
        rep.groups[&Group::ClockNetwork],
        of(&rep, inst(&snap, "cb"))
    );
}

/// Cells with no Liberty data are no reason for `PWR0017`: a library without `nom_voltage`
/// that serves only a fill cell (made from the LEF alone) gives a run.
#[test]
fn a_lef_only_cell_without_a_voltage_is_no_error() {
    const FILL: &str = "module top(input clk);\nsky130_fd_sc_hd__fill_1 f1 ();\nendmodule\n";
    let libs = lib_with(&|lib| lib.nom_voltage_v = None);
    let snap = design_on(&libs, FILL, SDC);
    let (rep, notes, _) = run_power(&snap, &[]).unwrap();
    assert_eq!(rep.per_inst.len(), 0);
    assert_eq!(rep.total(), InstPower::default());
    let codes: Vec<&str> = notes.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["PWR0025"], "{notes:?}");
}

/// A supply pin on a net with an activity adds no power: its pin is no output.
#[test]
fn a_supply_pin_adds_no_power() {
    const SUPPLY: &str = "module top(input clk, input a, input vdd, output y);\n\
        sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y), .VPWR(vdd));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__inv_1";
    let plain = inv_lib(|a| vec![arc(vec![a], Some(plane(1.0)), Some(plane(2.0)))]);
    let with = {
        let mut l = (*plain.libs[0].library).clone();
        let vp = pin_ix(&l, cell, "VPWR");
        master(&mut l, cell).pins[usize::from(vp)].internal =
            vec![arc(vec![], Some(constant(100.0)), Some(constant(100.0)))];
        let loaded = craft_db::LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: std::sync::Arc::new(l),
        };
        craft_db::LibSet::from_libraries("tt", vec![loaded]).unwrap()
    };
    let run = |libs: &craft_db::LibSet, v: &str, user: &[(&str, f64, f64)]| {
        let snap = design_on(libs, v, SDC_INV);
        let (rep, _, _) = run_power(&snap, user).unwrap();
        of(&rep, inst(&snap, "u"))
    };
    let base = run(&plain, INV, &[("a", 2.0, 0.5)]);
    let on_vdd = run(&with, SUPPLY, &[("a", 2.0, 0.5), ("vdd", 3.0, 0.5)]);
    assert!(base.internal_nw > 0.0);
    assert_eq!(on_vdd.internal_nw.to_bits(), base.internal_nw.to_bits());
    assert_eq!(on_vdd.switching_nw.to_bits(), base.switching_nw.to_bits());
}

/// A related pin the function does not read takes the sense of its timing arc: the preset of a
/// flop (`SET_B`, negative unate) raises Q when it falls, so the rise energy is read at the fall
/// slew of the pin (400) and the fall energy at its rise slew (200).
#[test]
fn a_related_pin_outside_the_function_takes_the_sense_of_its_arc() {
    const FF: &str = "module top(input clk, input d, input sb, output q);\n\
        sky130_fd_sc_hd__dfsbp_1 ff (.CLK(clk), .D(d), .SET_B(sb), .Q(q));\nendmodule\n";
    let cell = "sky130_fd_sc_hd__dfsbp_1";
    let libs = lib_with(&|lib| {
        let (sb, q) = (pin_ix(lib, cell, "SET_B"), pin_ix(lib, cell, "Q"));
        let m = master(lib, cell);
        for p in &mut m.pins {
            p.internal.clear();
        }
        m.leakage_states.clear();
        m.pins[usize::from(q)].internal = vec![arc(vec![sb], Some(plane(1.0)), Some(plane(2.0)))];
    });
    let sdc = format!(
        "{SDC}set_input_delay 0 -clock clk [get_ports {{d sb}}]\n\
         set_input_transition -rise 0.2 [get_ports sb]\n\
         set_input_transition -fall 0.4 [get_ports sb]\nset_load 0.02 [get_ports q]\n"
    );
    let snap = design_on(&libs, FF, &sdc);
    let user = [("d", 1.0, 0.5), ("sb", 2.0, 0.5)];
    let (rep, _, t) = run_power(&snap, &user).unwrap();
    let (acts, _) = common::run(&snap, &user);
    let d = common::act(&snap, &acts, "q").density;
    let load = t
        .driven_load(SC, t.vertex("ff/Q").unwrap())
        .unwrap()
        .unwrap();
    let e_rise = 10.0 + 0.02 * 400.0 + 1.5 * load;
    let e_fall = 2.0 * (10.0 + 0.02 * 200.0 + 1.5 * load);
    close(
        of(&rep, inst(&snap, "ff")).internal_nw,
        d * (e_rise + e_fall) / 2.0 * 1000.0,
    );
}

/// With conditions too large to evaluate the sense of the related pin is still the sense of the
/// function: the inverter's output rise reads the input fall slew.
#[test]
fn big_conditions_keep_the_negative_unate_sense() {
    let cell = "sky130_fd_sc_hd__inv_1";
    let libs = lib_with(&|lib| {
        let (a, y) = (pin_ix(lib, cell, "A"), pin_ix(lib, cell, "Y"));
        let m = master(lib, cell);
        let base = m.pins.len();
        for k in 0..13 {
            let mut p = m.pins[usize::from(a)].clone();
            p.name = format!("Z{k:02}");
            p.internal.clear();
            m.pins.push(p);
        }
        let vars: Vec<FnVar> = (0..13)
            .map(|k| FnVar::Pin(u16::try_from(base + k).unwrap()))
            .collect();
        m.leakage_states.clear();
        m.pins[usize::from(a)].internal.clear();
        m.pins[usize::from(y)].internal = vec![InternalPowerArc {
            related: vec![a],
            pg_pin: None,
            when: Some(first_var(vars)),
            rise: Some(plane(1.0)),
            fall: Some(plane(2.0)),
        }];
    });
    let snap = design_on(&libs, INV, SDC_INV);
    let (rep, _, t) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    let load = t
        .driven_load(SC, t.vertex("u/Y").unwrap())
        .unwrap()
        .unwrap();
    let e_rise = 10.0 + 0.02 * 400.0 + 1.5 * load;
    let e_fall = 2.0 * (10.0 + 0.02 * 200.0 + 1.5 * load);
    close(
        of(&rep, inst(&snap, "u")).internal_nw,
        2.0 * (e_rise + e_fall) / 2.0 * 1000.0,
    );
}

/// An inout pin takes input internal power for its groups without a related pin: the energy at
/// the slew of the pin (200 and 400 ps) and the load 0, not the output rule at the slew 0.
#[test]
fn an_inout_pin_takes_input_internal_power() {
    let cell = "sky130_fd_sc_hd__inv_1";
    let libs = lib_with(&|lib| {
        let (a, y) = (pin_ix(lib, cell, "A"), pin_ix(lib, cell, "Y"));
        let m = master(lib, cell);
        m.leakage_states.clear();
        m.pins[usize::from(y)].internal.clear();
        m.pins[usize::from(a)].direction = PinDirection::Inout;
        m.pins[usize::from(a)].internal = vec![arc(vec![], Some(plane(1.0)), Some(plane(1.0)))];
    });
    let snap = design_on(&libs, INV, SDC_INV);
    let (rep, notes, _) = run_power(&snap, &[("a", 2.0, 0.5)]).unwrap();
    // The mean of the rise at 200 ps and the fall at 400 ps: (14 + 18) / 2 fJ at 2 per ns.
    close(of(&rep, inst(&snap, "u")).internal_nw, 2.0 * 16.0 * 1000.0);
    assert!(
        notes.iter().all(|d| d.code() != NO_RELATED_PIN),
        "{notes:?}"
    );
}

/// A cell with no output (a diode) and a clock gate are in the clock network group, and the
/// register it clocks is a register.
#[test]
fn cells_without_an_output_and_clock_gates_are_in_the_clock_group() {
    const GATED: &str = "module top(input clk, input en, input d, output q);\n\
        wire g;\n\
        sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk), .GATE(en), .GCLK(g));\n\
        sky130_fd_sc_hd__dfxtp_1 ff (.CLK(g), .D(d), .Q(q));\n\
        sky130_fd_sc_hd__diode_2 dd (.DIODE(d));\nendmodule\n";
    let sdc = format!("{SDC}set_input_delay 0 -clock clk [get_ports {{d en}}]\n");
    let snap = design_on(common::sky130(), GATED, &sdc);
    let (rep, _, _) = run_power(&snap, &[("d", 1.0, 0.5), ("en", 0.0, 0.7)]).unwrap();
    let mut clock = InstPower::default();
    clock.add(&of(&rep, inst(&snap, "icg")));
    clock.add(&of(&rep, inst(&snap, "dd")));
    assert_eq!(rep.groups[&Group::ClockNetwork], clock);
    assert_eq!(rep.groups[&Group::Registers], of(&rep, inst(&snap, "ff")));
    assert_eq!(rep.groups[&Group::Combinational], InstPower::default());
}

#[test]
fn an_unknown_scenario_is_an_error() {
    let snap = design_on(common::sky130(), MIX, SDC);
    let mut t = timer(&snap);
    let job = Job::new(None);
    let (acts, _) = propagate(&t, &snap, &PowerKnobs::default(), &BTreeMap::new(), &job).unwrap();
    for sc in [Scenario(7), Scenario::WORST] {
        let e = analyse(&mut t, sc, &snap, &acts, &job).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0001");
    }
}

/// `n` stages of a gate, a flop and a buffer on a gated clock, with fast data.
fn wide(n: usize) -> String {
    let mut v = String::from("module top(input clk, input en, input b");
    for i in 0..n {
        write!(v, ", input d{i}").unwrap();
    }
    v.push_str(");\nwire g;\nsky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk), .GATE(en), .GCLK(g));\n");
    for i in 0..n {
        writeln!(
            v,
            "wire x{i}, q{i}, o{i};\n\
             sky130_fd_sc_hd__nand2_1 n{i} (.A(d{i}), .B(b), .Y(x{i}));\n\
             sky130_fd_sc_hd__dfxtp_1 f{i} (.CLK(g), .D(x{i}), .Q(q{i}));\n\
             sky130_fd_sc_hd__buf_1 u{i} (.A(q{i}), .X(o{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

fn bits(rep: &PowerReport, notes: &[Diagnostic]) -> (Vec<[u64; 4]>, Vec<[u64; 3]>, Vec<String>) {
    let p = |x: &InstPower| {
        [
            x.leakage_nw.to_bits(),
            x.internal_nw.to_bits(),
            x.switching_nw.to_bits(),
        ]
    };
    (
        rep.per_inst
            .iter()
            .map(|(i, x)| {
                let q = p(x);
                [u64::from(i.raw()), q[0], q[1], q[2]]
            })
            .collect(),
        rep.groups.values().map(p).collect(),
        notes
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect(),
    )
}

/// The same bits at 1 and 8 threads on more instances than a task holds.
#[test]
fn identical_at_1_and_8_threads() {
    let ports: Vec<String> = (0..6000).map(|i| format!("d{i}")).collect();
    let sdc = format!(
        "{SDC}set_input_delay 0 -clock clk [get_ports {{{} b en}}]\n",
        ports.join(" ")
    );
    let snap = design_on(common::sky130(), &wide(6000), &sdc);
    let user: Vec<(String, f64, f64)> = (0..6000)
        .map(|i| {
            (
                format!("d{i}"),
                0.5 + f64::from(i % 7),
                0.3 + f64::from(i % 3) * 0.2,
            )
        })
        .chain([("b".to_owned(), 0.0, 0.6), ("en".to_owned(), 0.0, 0.7)])
        .collect();
    let user: Vec<(&str, f64, f64)> = user.iter().map(|(n, d, p)| (n.as_str(), *d, *p)).collect();
    let go = || {
        let (rep, notes, _) = run_power(&snap, &user).unwrap();
        (bits(&rep, &notes), rep.total())
    };
    let one = run_at(1, go).unwrap();
    let eight = run_at(8, go).unwrap();
    assert!(one.0 == eight.0, "1 and 8 threads differ");
    assert_eq!(one.0.0.len(), 3 * 6000 + 1);
    assert!(one.1.total_nw() > 0.0);
}

/// An output pin with no net still dissipates: the cell takes the internal power of its output
/// at the load 0, from the activity its function gives, and no switching power. An inverter with
/// its output left out, with `.Y()` and on a net with no sink are one case, bit for bit; a flop
/// with `Q` left out has the `CLK` to `Q` group; the group is the one of the connected case.
#[test]
fn an_output_pin_without_a_net_takes_internal_power_at_load_zero() {
    const OUTS: &str = "module top(input clk, input a, input d);\n\
        wire nd;\n\
        sky130_fd_sc_hd__clkinv_2 u_omit (.A(a));\n\
        sky130_fd_sc_hd__clkinv_2 u_empty (.A(a), .Y());\n\
        sky130_fd_sc_hd__clkinv_2 u_dang (.A(a), .Y(nd));\n\
        sky130_fd_sc_hd__clkinv_2 u_load (.A(clk));\n\
        sky130_fd_sc_hd__dfxtp_1 u_ff (.CLK(clk), .D(d));\nendmodule\n";
    let sdc = format!(
        "{SDC}set_input_delay 0 -clock clk [get_ports {{a d}}]\n\
         set_input_transition 0.2 [get_ports {{a d}}]\n"
    );
    let user = [("a", 0.5, 0.5), ("d", 0.5, 0.5)];
    let snap = design_on(common::sky130(), OUTS, &sdc);
    let (rep, notes, _) = run_power(&snap, &user).unwrap();
    let of_inst = |n: &str| of(&rep, inst(&snap, n));
    let (omit, empty, dang) = (of_inst("u_omit"), of_inst("u_empty"), of_inst("u_dang"));
    assert!(omit.internal_nw > 0.0, "{omit:?}");
    for (name, x) in [("u_omit", omit), ("u_empty", empty)] {
        assert_eq!(
            x.internal_nw.to_bits(),
            dang.internal_nw.to_bits(),
            "{name}: {x:?} against the net with no sink {dang:?}"
        );
        assert_eq!(x.switching_nw, 0.0, "{name}");
    }
    assert_eq!(dang.switching_nw, 0.0, "a net with no sink has no load");
    // The group of the three is the same: the combinational one.
    assert_eq!(rep.groups[&Group::Combinational], {
        let mut s = InstPower::default();
        s.add(&omit);
        s.add(&empty);
        s.add(&dang);
        s
    });
    // A load on the clock with its output left out is in the clock network.
    let load = of_inst("u_load");
    assert!(load.internal_nw > 0.0, "{load:?}");
    assert_eq!(rep.groups[&Group::ClockNetwork], load);
    // The activity of the omitted output: the inverse of the input, with its density.
    let (acts, _) = common::run(&snap, &user);
    let y_pin = pin_ix(
        &common::sky130().libs[0].library,
        "sky130_fd_sc_hd__clkinv_2",
        "Y",
    );
    let y = acts.pin(inst(&snap, "u_omit"), y_pin).unwrap();
    let a = common::act(&snap, &acts, "a");
    close(y.density, a.density);
    close(y.prob, 1.0 - a.prob);
    // The flop with `Q` left out has the internal power of the group on `Q`, which the clock
    // pin alone does not have.
    let cell = "sky130_fd_sc_hd__dfxtp_1";
    let no_q = lib_with(&|lib| {
        let q = pin_ix(lib, cell, "Q");
        master(lib, cell).pins[usize::from(q)].internal.clear();
    });
    let snap_q = design_on(&no_q, OUTS, &sdc);
    let (rep_q, _, _) = run_power(&snap_q, &user).unwrap();
    let clock_only = of(&rep_q, inst(&snap_q, "u_ff")).internal_nw;
    let ff = of_inst("u_ff");
    assert!(clock_only > 0.0, "{clock_only}");
    assert!(ff.internal_nw > clock_only, "{ff:?} against {clock_only}");
    assert_eq!(ff.switching_nw, 0.0);
    assert_eq!(rep.groups[&Group::Registers], ff);
    // The outputs are the cell's own: no note says a state is missing.
    assert!(
        notes.iter().all(|d| d.code() != STATE_VARIABLE),
        "{notes:?}"
    );
}

/// An output no net carries on a plain gate with the clock on one input is data, as the gate on a
/// dangling net is (the timer cuts a gate with several inputs that leads to no clock pin); a
/// buffer with its output left out is on the clock network.
#[test]
fn a_plain_gate_on_the_clock_with_its_output_left_out_is_combinational() {
    const GATES: &str = "module top(input clk, input a, input d);\n\
        wire nd;\n\
        sky130_fd_sc_hd__nand2_1 u_omit (.A(clk), .B(a));\n\
        sky130_fd_sc_hd__nand2_1 u_dang (.A(clk), .B(a), .Y(nd));\n\
        sky130_fd_sc_hd__clkbuf_1 u_buf (.A(clk));\n\
        sky130_fd_sc_hd__dfxtp_1 u_ff (.CLK(clk), .D(d));\nendmodule\n";
    let sdc = format!(
        "{SDC}set_input_delay 0 -clock clk [get_ports {{a d}}]\n\
         set_input_transition 0.2 [get_ports {{a d}}]\n"
    );
    let user = [("a", 0.5, 0.5), ("d", 0.5, 0.5)];
    let snap = design_on(common::sky130(), GATES, &sdc);
    let (rep, _, _) = run_power(&snap, &user).unwrap();
    let of_inst = |n: &str| of(&rep, inst(&snap, n));
    let (omit, dang, buf) = (of_inst("u_omit"), of_inst("u_dang"), of_inst("u_buf"));
    assert!(omit.internal_nw > 0.0, "{omit:?}");
    assert_eq!(
        omit.internal_nw.to_bits(),
        dang.internal_nw.to_bits(),
        "the gate with its output left out and on a dangling net"
    );
    assert_eq!(
        rep.groups[&Group::ClockNetwork],
        buf,
        "only the buffer is clock"
    );
    assert_eq!(rep.groups[&Group::Combinational], {
        let mut s = InstPower::default();
        s.add(&omit);
        s.add(&dang);
        s
    });
}

/// The truth table of every output function of the sky130 library gives, with 0 and 1 as the
/// input probabilities of a row, the `Function::eval` of that row.
#[test]
fn every_probability_table_is_the_eval_of_the_library_function() {
    use craft_db::library::{FnVar, PinDirection};
    let set = crate::common::sky130();
    let mut tables = 0;
    for i in 0..set.cell_count() {
        let master = set.master(craft_core::id::LibCellId::new(i));
        for f in master
            .pins
            .iter()
            .filter(|p| p.direction == PinDirection::Output)
            .filter_map(|p| p.function.as_ref())
        {
            let t = sc_power::Table::of(f).unwrap();
            tables += 1;
            for row in 0..(1usize << f.vars().len()) {
                let p: Vec<f64> = (0..f.vars().len())
                    .map(|k| f64::from(u8::from((row >> k) & 1 == 1)))
                    .collect();
                let want = f.eval(&|v: FnVar| {
                    f.vars()
                        .iter()
                        .position(|x| *x == v)
                        .is_some_and(|k| (row >> k) & 1 == 1)
                });
                assert!(
                    (t.prob(&p) - f64::from(u8::from(want))).abs() < 1e-12,
                    "{} row {row}",
                    master.name
                );
            }
        }
    }
    assert!(tables > 300);
}
