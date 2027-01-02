//! The power of an instance from the counts of a replay: the energy of each counted edge, the
//! leakage of each counted state, the parts that stay on the probability model and the notes.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;

use craft_core::id::{InstId, NetId};
use craft_db::Snapshot;
use craft_db::library::{
    FnVar, Function, InternalPowerArc, LeakageState, Library, Table, TableVar,
};
use craft_kernel::Job;
use sc_power::counted::{CellCounts, Item, PartKind, SPLIT, cell_parts};
use sc_power::{
    Activity, ActivitySource, Group, InstPower, PowerKnobs, PowerReport, analyse, propagate,
};
use sc_timing::{Scenario, Timer};

use crate::common::{design_on, net, sky130, timer};

const SC: Scenario = Scenario(0);

const INV: &str = "module top(input clk, input a, output y);\n\
    sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y));\nendmodule\n";

const SDC_INV: &str = "create_clock -name clk -period 0.1 [get_ports clk]\n\
    set_input_delay 0 -clock clk [get_ports a]\n\
    set_input_transition -rise 0.2 [get_ports a]\n\
    set_input_transition -fall 0.4 [get_ports a]\nset_load 0.02 [get_ports y]\n";

const NAND: &str = "module top(input clk, input a, input b, output y);\n\
    sky130_fd_sc_hd__nand2_1 u (.A(a), .B(b), .Y(y));\nendmodule\n";

const SDC_AB: &str = "create_clock -name clk -period 0.1 [get_ports clk]\n\
    set_input_delay 0 -clock clk [get_ports {a b}]\n";

fn close(a: f64, b: f64) {
    assert!(
        (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0),
        "{a} != {b}"
    );
}

fn lib_with(edit: &dyn Fn(&mut Library)) -> craft_db::LibSet {
    let mut lib = (*sky130().libs[0].library).clone();
    edit(&mut lib);
    let loaded = craft_db::LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: std::sync::Arc::new(lib),
    };
    craft_db::LibSet::from_libraries("tt", vec![loaded]).unwrap()
}

fn master<'a>(lib: &'a mut Library, cell: &str) -> &'a mut craft_db::library::Master {
    lib.masters.iter_mut().find(|m| m.name == cell).unwrap()
}

fn pin_ix(lib: &Library, cell: &str, pin: &str) -> u16 {
    let m = lib.masters.iter().find(|m| m.name == cell).unwrap();
    u16::try_from(m.pins.iter().position(|p| p.name == pin).unwrap()).unwrap()
}

/// The plane `10 + 0.02 slew + 1.5 load` (times `k`) in fJ.
fn plane(k: f64) -> Table {
    Table {
        var_1: Some(TableVar::InputSlewPs),
        index_1: vec![0.0, 1000.0],
        var_2: Some(TableVar::LoadFf),
        index_2: vec![0.0, 100.0],
        values: vec![10.0 * k, 160.0 * k, 30.0 * k, 180.0 * k],
    }
}

fn inst(snap: &Snapshot, name: &str) -> InstId {
    let d = &snap.design;
    InstId::new(
        (0..d.insts.len())
            .find(|&i| &*d.inst_name(i) == name)
            .unwrap(),
    )
}

fn of(rep: &PowerReport, id: InstId) -> InstPower {
    rep.per_inst.iter().find(|p| p.0 == id).unwrap().1
}

/// The power with `cells` as the counts of the replay.
fn run_with_counts(
    snap: &Snapshot,
    user: &[(&str, f64, f64)],
    cells: CellCounts,
) -> (PowerReport, Vec<craft_api::diag::Diagnostic>, Timer) {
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
    let (acts, _) = propagate(&t, snap, &PowerKnobs::default(), &user, &job).unwrap();
    let acts = acts.with_cell_counts(cells);
    let (rep, notes) = analyse(&mut t, SC, snap, &acts, &job).unwrap();
    (rep, notes, t)
}

/// The counts of the instance `u` of `cell` in the library `libs`: the key of the cell and its
/// layout, the mask of the counted parts, then `body`.
fn counts(
    libs: &craft_db::LibSet,
    cell: &str,
    snap: &Snapshot,
    (cycles, ns, mask): (u64, f64, u64),
    body: &[u64],
) -> CellCounts {
    let m = libs.libs[0]
        .library
        .masters
        .iter()
        .find(|m| m.name == cell)
        .unwrap();
    let key = cell_parts(m).key(cell);
    let mut words = vec![key, mask];
    words.extend_from_slice(body);
    let row = inst(snap, "u").raw();
    CellCounts::new(cycles, ns, vec![row], vec![words.len() as u64], words)
}

const INV_CELL: &str = "sky130_fd_sc_hd__inv_1";

/// The inverter: one group on the output with the planar tables, none on the input.
fn inv_lib() -> craft_db::LibSet {
    lib_with(&|lib| {
        let a = pin_ix(lib, "sky130_fd_sc_hd__inv_1", "A");
        let y = pin_ix(lib, "sky130_fd_sc_hd__inv_1", "Y");
        let m = master(lib, "sky130_fd_sc_hd__inv_1");
        m.leakage_nw = Some(7.5);
        m.leakage_states.clear();
        m.pins[usize::from(a)].internal.clear();
        m.pins[usize::from(y)].internal = vec![InternalPowerArc {
            related: vec![a],
            when: None,
            pg_pin: None,
            rise: Some(plane(1.0)),
            fall: Some(plane(2.0)),
        }];
    })
}

#[test]
fn the_internal_power_of_a_pin_is_the_energy_of_each_counted_edge_over_the_duration() {
    let libs = inv_lib();
    let snap = design_on(&libs, INV, SDC_INV);
    let m = libs.libs[0]
        .library
        .masters
        .iter()
        .find(|m| m.name == "sky130_fd_sc_hd__inv_1")
        .unwrap();
    let parts = cell_parts(m);
    // An inverter is a pulse cell: the part of its output pin, and the part of the same pin on a
    // net that carries a pulse.
    assert_eq!(parts.parts.len(), 2);
    assert!(matches!(parts.parts[0].kind, PartKind::Pin(_)));
    assert!(matches!(parts.parts[1].kind, PartKind::Pulse(_)));
    assert_eq!(
        parts.parts[0]
            .items
            .iter()
            .filter(|i| matches!(i, Item::Event { .. }))
            .count(),
        2
    );
    // Output rises 3 times, falls 2 times, in 50 ns: the items are the two edges of the group,
    // the unmatched changes, all changes and the shared ones.
    let words = [3 * SPLIT, 2 * SPLIT, 0, 5, 0];
    let (rep, notes, t) = run_with_counts(
        &snap,
        &[("a", 2.0, 0.5)],
        counts(&libs, INV_CELL, &snap, (10, 50.0, 1), &words),
    );
    assert!(notes.is_empty(), "{notes:?}");
    let load = t
        .driven_load(SC, t.vertex("u/Y").unwrap())
        .unwrap()
        .unwrap();
    // Negative unate: an output rise follows an input fall (slew 400 ps), a fall a rise (200).
    let e_rise = 10.0 + 0.02 * 400.0 + 1.5 * load;
    let e_fall = 2.0 * (10.0 + 0.02 * 200.0 + 1.5 * load);
    let want = (3.0 * e_rise + 2.0 * e_fall) / 50.0 * 1000.0;
    let u = of(&rep, inst(&snap, "u"));
    close(u.internal_nw, want);
    close(rep.counted[&Group::Combinational].internal_nw, want);
    // The leakage has no part, so it is the cell value and not counted.
    close(u.leakage_nw, 7.5);
    close(rep.counted[&Group::Combinational].leakage_nw, 0.0);
}

#[test]
fn the_edge_decides_the_table_so_swapped_counts_give_another_power() {
    let libs = inv_lib();
    let snap = design_on(&libs, INV, SDC_INV);
    let a = run_with_counts(
        &snap,
        &[("a", 2.0, 0.5)],
        counts(
            &libs,
            INV_CELL,
            &snap,
            (10, 50.0, 1),
            &[3 * SPLIT, 2 * SPLIT, 0, 5, 0],
        ),
    );
    let b = run_with_counts(
        &snap,
        &[("a", 2.0, 0.5)],
        counts(
            &libs,
            INV_CELL,
            &snap,
            (10, 50.0, 1),
            &[2 * SPLIT, 3 * SPLIT, 0, 5, 0],
        ),
    );
    let (pa, pb) = (
        of(&a.0, inst(&snap, "u")).internal_nw,
        of(&b.0, inst(&snap, "u")).internal_nw,
    );
    assert!((pa - pb).abs() > 1.0, "{pa} {pb}");
}

#[test]
fn the_leakage_is_the_cycles_of_each_state_times_its_value() {
    let cell = "sky130_fd_sc_hd__nand2_1";
    let libs = lib_with(&|lib| {
        let (a, b) = (
            FnVar::Pin(pin_ix(lib, cell, "A")),
            FnVar::Pin(pin_ix(lib, cell, "B")),
        );
        let f = |bits| Function::TruthTable {
            vars: vec![a, b],
            bits,
        };
        let m = master(lib, cell);
        m.leakage_nw = Some(10.0);
        m.leakage_states = vec![
            LeakageState {
                when: f(0b1000),
                value_nw: 100.0,
                pg_pin: None,
            },
            LeakageState {
                when: f(0b0001),
                value_nw: 50.0,
                pg_pin: None,
            },
        ];
        for p in &mut m.pins {
            p.internal.clear();
        }
    });
    let snap = design_on(&libs, NAND, SDC_AB);
    // 40 cycles in `A and B`, 10 in `not A and not B`, 50 uncovered, of 100 cycles. The groups
    // have no supply pin, so there is one rail, which is uncovered in those 50 cycles.
    let (rep, notes, _) = run_with_counts(
        &snap,
        &[("a", 0.0, 0.8), ("b", 0.0, 0.5)],
        counts(&libs, cell, &snap, (100, 1000.0, 1), &[40, 10, 50]),
    );
    assert!(notes.is_empty(), "{notes:?}");
    let want = 0.4 * 100.0 + 0.1 * 50.0 + 0.5 * 10.0;
    close(of(&rep, inst(&snap, "u")).leakage_nw, want);
    close(rep.counted[&Group::Combinational].leakage_nw, want);
}

#[test]
fn counts_made_for_another_cell_or_layout_are_stale_and_the_instance_takes_the_probability_model() {
    let libs = inv_lib();
    let snap = design_on(&libs, INV, SDC_INV);
    let note = |cells: CellCounts| {
        let (rep, notes, _) = run_with_counts(&snap, &[("a", 2.0, 0.5)], cells);
        let n = notes
            .iter()
            .find(|d| d.code() == sc_power::codes::COUNTS_STALE)
            .unwrap_or_else(|| panic!("no PWR0105 in {notes:?}"));
        // The model gives the power of the density: it is not 0, and none came from counts.
        close(rep.counted[&Group::Combinational].internal_nw, 0.0);
        assert!(of(&rep, inst(&snap, "u")).internal_nw > 1.0);
        n.message.clone()
    };
    let good = [3 * SPLIT, 2 * SPLIT, 0, 5, 0];
    // Another number of counts than the part has items.
    let m = note(counts(&libs, INV_CELL, &snap, (10, 50.0, 1), &good[..4]));
    assert!(
        m.starts_with("1 instances have counts made for another library cell"),
        "{m}"
    );
    // The mask names a part the cell does not have.
    note(counts(&libs, INV_CELL, &snap, (10, 50.0, 0b11), &good));
    // The key of another cell with the same number of counts: a buffer's key, same words.
    let other = counts(&libs, "sky130_fd_sc_hd__buf_1", &snap, (10, 50.0, 1), &good);
    note(other);
    // Fewer than the two words of the key and the mask.
    let row = inst(&snap, "u").raw();
    note(CellCounts::new(10, 50.0, vec![row], vec![1], vec![7]));
}

#[test]
fn an_instance_without_counts_takes_the_probability_model_everywhere() {
    let libs = inv_lib();
    let snap = design_on(&libs, INV, SDC_INV);
    let (with, _, _) = run_with_counts(&snap, &[("a", 2.0, 0.5)], CellCounts::default());
    let t = timer(&snap);
    let user: BTreeMap<NetId, Activity> = BTreeMap::from([(
        net(&snap, "a"),
        Activity {
            density: 2.0,
            prob: 0.5,
            source: ActivitySource::User,
        },
    )]);
    let job = Job::new(None);
    let (acts, _) = propagate(&t, &snap, &PowerKnobs::default(), &user, &job).unwrap();
    let mut t = t;
    let (plain, _) = analyse(&mut t, SC, &snap, &acts, &job).unwrap();
    assert_eq!(with.groups, plain.groups);
    close(with.counted[&Group::Combinational].internal_nw, 0.0);
}

const XOR: &str = "module top(input clk, input a, input b, output y);\n\
    sky130_fd_sc_hd__xor2_1 u (.A(a), .B(b), .X(y));\nendmodule\n";

/// An XOR2 whose output has a conditional group and a default group on the same related pin.
fn default_group_lib() -> craft_db::LibSet {
    let cell = "sky130_fd_sc_hd__xor2_1";
    lib_with(&|lib| {
        let (a, b, x) = (
            pin_ix(lib, cell, "A"),
            pin_ix(lib, cell, "B"),
            pin_ix(lib, cell, "X"),
        );
        let m = master(lib, cell);
        m.leakage_states.clear();
        for p in &mut m.pins {
            p.internal.clear();
        }
        // The conditional group is 4 times the default one, so that the two readings differ.
        m.pins[usize::from(x)].internal = vec![
            InternalPowerArc {
                related: vec![a],
                when: Some(Function::TruthTable {
                    vars: vec![FnVar::Pin(b)],
                    bits: 0b01,
                }),
                pg_pin: None,
                rise: Some(plane(4.0)),
                fall: Some(plane(4.0)),
            },
            InternalPowerArc {
                related: vec![a],
                when: None,
                pg_pin: None,
                rise: Some(plane(1.0)),
                fall: Some(plane(1.0)),
            },
        ];
    })
}

/// One reading of the default group in the probability model and in the counts: it applies when
/// the conditional group of its pin and related pin does not. Without that, the model would add
/// the default group to every state, and the counts only to the states where the other does not
/// hold, so the two paths would give two powers for the same cycles.
#[test]
fn the_model_and_the_counts_read_the_default_group_alike() {
    let cell = "sky130_fd_sc_hd__xor2_1";
    let libs = default_group_lib();
    let snap = design_on(&libs, XOR, SDC_AB);
    // `B` is at 1 in half of the cycles and A changes (2 per ns, in 8 ns): the output changes 16
    // times, in the states `!B` (group 0, the conditional one) and `B` (group 1, the default
    // group) in turn.
    let model = run_with_counts(
        &snap,
        &[("a", 2.0, 0.5), ("b", 0.0, 0.5)],
        CellCounts::default(),
    );
    let each = 4 * SPLIT;
    let counted = run_with_counts(
        &snap,
        &[("a", 2.0, 0.5), ("b", 0.0, 0.5)],
        // Items: the rise and fall of group 0, then of group 1, unmatched, changes, multi.
        counts(
            &libs,
            cell,
            &snap,
            (8, 8.0, 1),
            &[each, each, each, each, 0, 16, 0],
        ),
    );
    let (pm, pc) = (
        of(&model.0, inst(&snap, "u")).internal_nw,
        of(&counted.0, inst(&snap, "u")).internal_nw,
    );
    assert!(pm > 1.0, "{pm}");
    assert!((pm - pc).abs() <= 1e-9 * pm, "model {pm} counts {pc}");
    // The reading that the default group adds to every state gives another number: group 1 is a
    // quarter of group 0 in this library, so 0.5 x 4 + 1.0 x 1 over 1.5 against 0.5 x 4 + 0.5 x 1
    // over 1.
    let (e0, e1) = (4.0_f64, 1.0_f64);
    let both = (0.5 * e0 + 1.0 * e1) / 1.5;
    let one = 0.5 * e0 + 0.5 * e1;
    assert!(
        (both - one).abs() > 0.1,
        "the two readings differ in this library"
    );
}

/// A supply pin with no holding group takes its share of the value of the states no group covers
/// (the cell value split over the supply pins that have conditional groups), in the model and in
/// the counts.
#[test]
fn an_uncovered_supply_pin_takes_its_share_of_the_cell_value_in_both_paths() {
    let cell = "sky130_fd_sc_hd__inv_1";
    let libs = lib_with(&|lib| {
        let a = FnVar::Pin(pin_ix(lib, cell, "A"));
        let (vpwr, vgnd) = (pin_ix(lib, cell, "VPWR"), pin_ix(lib, cell, "VGND"));
        let m = master(lib, cell);
        m.leakage_nw = Some(8.0);
        m.leakage_states = vec![
            LeakageState {
                when: Function::TruthTable {
                    vars: vec![a],
                    bits: 0b10,
                },
                value_nw: 10.0,
                pg_pin: Some(vpwr),
            },
            LeakageState {
                when: Function::TruthTable {
                    vars: vec![a],
                    bits: 0b01,
                },
                value_nw: 20.0,
                pg_pin: Some(vgnd),
            },
        ];
        for p in &mut m.pins {
            p.internal.clear();
        }
    });
    let snap = design_on(&libs, INV, SDC_INV);
    // A is 1 in every cycle: the group of VPWR holds (10), VGND has none that holds, so it takes
    // half the cell value of 8: 14 in all.
    let model = run_with_counts(&snap, &[("a", 0.0, 1.0)], CellCounts::default());
    close(of(&model.0, inst(&snap, "u")).leakage_nw, 14.0);
    // The counts: Leak(0) 100 cycles, Leak(1) none, VPWR covered, VGND uncovered 100 cycles.
    let counted = run_with_counts(
        &snap,
        &[("a", 0.0, 1.0)],
        counts(&libs, cell, &snap, (100, 1000.0, 1), &[100, 0, 0, 100]),
    );
    close(of(&counted.0, inst(&snap, "u")).leakage_nw, 14.0);
    close(counted.0.counted[&Group::Combinational].leakage_nw, 14.0);
}

/// An output change of a flop is caused by the rising edge of its clock, whichever edge the
/// output makes: its energy is at the slew of the clock's rising edge for a rise and for a fall.
#[test]
fn a_sequential_arc_takes_the_slew_of_the_rising_clock_edge_for_both_output_edges() {
    let cell = "sky130_fd_sc_hd__dfxtp_1";
    let libs = lib_with(&|lib| {
        let (clk, q) = (pin_ix(lib, cell, "CLK"), pin_ix(lib, cell, "Q"));
        let m = master(lib, cell);
        m.leakage_states.clear();
        for p in &mut m.pins {
            p.internal.clear();
        }
        m.pins[usize::from(q)].internal = vec![InternalPowerArc {
            related: vec![clk],
            when: None,
            pg_pin: None,
            rise: Some(plane(1.0)),
            fall: Some(plane(1.0)),
        }];
    });
    let v = "module top(input clk, input d, output q);\n\
        sky130_fd_sc_hd__dfxtp_1 u (.CLK(clk), .D(d), .Q(q));\nendmodule\n";
    let snap = design_on(
        &libs,
        v,
        "create_clock -name clk -period 0.1 [get_ports clk]\nset_propagated_clock [get_clocks clk]\n\
         set_input_transition -rise 0.2 [get_ports clk]\nset_input_transition -fall 0.4 [get_ports clk]\n\
         set_input_delay 0 -clock clk [get_ports d]\nset_load 0.02 [get_ports q]\n",
    );
    // 3 rises and 2 falls of Q, in 50 ns: the items are the two edges, unmatched and changes.
    let words = [3 * SPLIT, 2 * SPLIT, 0, 5];
    let (rep, _, t) = run_with_counts(
        &snap,
        &[("d", 1.0, 0.5)],
        counts(&libs, cell, &snap, (10, 50.0, 1), &words),
    );
    let load = t
        .driven_load(SC, t.vertex("u/Q").unwrap())
        .unwrap()
        .unwrap();
    let u = of(&rep, inst(&snap, "u"));
    // With the slew of the rising edge (200 ps) for all five events, not 400 ps for the falls.
    let energy = |slew: f64| 10.0 + 0.02 * slew + 1.5 * load;
    let want = 5.0 * energy(200.0) / 50.0 * 1000.0;
    let wrong = (3.0 * energy(200.0) + 2.0 * energy(400.0)) / 50.0 * 1000.0;
    assert!((want - wrong).abs() > 1.0);
    close(rep.counted[&Group::Registers].internal_nw, u.internal_nw);
    close(u.internal_nw, want);
}
