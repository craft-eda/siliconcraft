//! The gain mapper as a cover engine (`CostKind::Gain`, `map_design_gain`): a small design maps
//! through the whole pass, the written netlist is proved by `check_netlist_with`, the result
//! does not depend on the thread count, the times of the constraints and the drives of the
//! sources reach the selection, and `CostKind::Gain` without the engine data is an error.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "tests; one random fixture"
)]

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, DffSpec, Lit};
use sc_core::id::LibCellId;
use sc_synth::matchlib::dont_use::DontUse;
use sc_synth::matchlib::gain::GainExclude;
use sc_synth::{
    CostKind, Cover, GainModel, GainRun, Gate, MapOpts, MatchLib, ModuleTimes, SeqMap, map_design,
    map_design_gain, write,
};

use super::common::netlist_sim;
use super::map::{libs, new_db};

/// A random network over eight inputs: ANDs and XORs on random signals and phases, a register
/// on the last signal and six outputs, some of which read the same signal. Gives the network and
/// the literals of its outputs.
fn design() -> (BitIr, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let mut sig: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "a", i).unwrap()).collect();
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for _ in 0..60 {
        let a = sig[(next() % sig.len() as u64) as usize];
        let b = sig[(next() % sig.len() as u64) as usize];
        let (a, b) = (
            if next() & 1 == 1 { a.not() } else { a },
            if next() & 1 == 1 { b.not() } else { b },
        );
        let n = if next() % 4 == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        sig.push(n);
    }
    let last = sig.len() - 1;
    let spec = DffSpec {
        clk,
        d: sig[last],
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    let mut outs = vec![sig[last]];
    for k in 0..6 {
        let o = sig[last - k * 3];
        let o = if k % 2 == 1 { o.not() } else { o };
        ir.add_output(m, "o", k as u32, o).unwrap();
        outs.push(o);
    }
    (ir, outs)
}

fn model(g: f64) -> GainModel {
    GainModel::new(libs(), &DontUse::none(), &GainExclude::none(), g).unwrap()
}

fn check(ir: &BitIr, db: &sc_db::Db, stats: &sc_synth::NetlistStats) {
    let snap = db.snapshot();
    let opts = sc_check::CheckOpts {
        sim_words: 4,
        budget: sc_sat::Budget::conflicts(500_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    };
    sc_synth::check_netlist_with(
        ir,
        &snap.design,
        Some(&stats.lit_nets),
        &opts,
        &sc_kernel::Job::default(),
        &|_, _| {},
    )
    .unwrap_or_else(|e| panic!("{e:#?}"));
}

fn gain_opts() -> MapOpts {
    MapOpts {
        cost_model: CostKind::Gain,
        ..MapOpts::default()
    }
}

type Drives = [(BModuleId, Vec<(Lit, LibCellId, u16)>)];

fn try_run(
    ir: &BitIr,
    g: f64,
    times: &[(BModuleId, ModuleTimes)],
    drives: &Drives,
) -> Result<(sc_db::Db, sc_synth::Mapped), Vec<Diagnostic>> {
    let lib = MatchLib::new(libs(), &DontUse::none()).unwrap();
    let m = model(g);
    let mut db = new_db();
    let mut t = db.begin();
    let mapped = map_design_gain(
        ir,
        &lib,
        libs(),
        &gain_opts(),
        &mut t,
        &GainRun {
            model: &m,
            times,
            drives,
        },
        &|_, _| {},
    )?;
    let _ = t.commit("map");
    Ok((db, mapped))
}

fn run(ir: &BitIr, g: f64) -> (sc_db::Db, sc_synth::Mapped) {
    try_run(ir, g, &[], &[]).unwrap_or_else(|d| panic!("{d:#?}"))
}

fn codes(m: &sc_synth::Mapped) -> Vec<&str> {
    m.notes.iter().map(|n| n.code().as_str()).collect()
}

#[test]
fn a_design_maps_with_the_gain_engine_and_the_netlist_is_proved() {
    let (ir, _) = design();
    for g in [1.6, 2.5] {
        let (db, mapped) = run(&ir, g);
        assert!(mapped.stats.gates > 0, "g = {g}");
        assert!(
            !codes(&mapped).contains(&"SYN0454"),
            "the flop of the register has a fit: {:?}",
            mapped.notes
        );
        check(&ir, &db, &mapped.stats);
    }
}

#[test]
fn the_gain_map_is_the_same_at_one_and_eight_threads() {
    let (ir, _) = design();
    let key = |ir: &BitIr| {
        let (db, mapped) = run(ir, 2.0);
        let snap = db.snapshot();
        (
            mapped.stats.by_cell.clone(),
            mapped.stats.area_um2.to_bits(),
            format!("{:?}", mapped.stats.lit_nets),
            mapped
                .notes
                .iter()
                .map(|n| n.message.clone())
                .collect::<Vec<_>>(),
            netlist_sim::pin_sets(&snap.design),
        )
    };
    let one = sc_kernel::pool(1).unwrap().install(|| key(&ir));
    let eight = sc_kernel::pool(8).unwrap().install(|| key(&ir));
    assert_eq!(one, eight);
}

#[test]
fn a_required_time_reaches_the_selection() {
    // Every output is due 1 fs after the start: no solution is that fast, so each output takes
    // the forward minimum with the note SYN0438. Without the times the same map has none.
    let (ir, outs) = design();
    let m = ir.modules()[0];
    let (_, loose) = run(&ir, 2.0);
    assert!(!codes(&loose).contains(&"SYN0438"));
    let mut sorted: Vec<(Lit, i64)> = outs.iter().map(|&o| (o, 1)).collect();
    sorted.sort_by_key(|e| e.0.raw());
    sorted.dedup_by_key(|e| e.0.raw());
    let times = ModuleTimes {
        outputs: sorted,
        ..ModuleTimes::default()
    };
    let (_, tight) = try_run(&ir, 2.0, &[(m, times)], &[]).unwrap();
    let notes: Vec<&Diagnostic> = tight
        .notes
        .iter()
        .filter(|n| n.code().as_str() == "SYN0438")
        .collect();
    assert!(!notes.is_empty(), "{:?}", tight.notes);
    assert!(
        notes[0]
            .message
            .starts_with("module `top`: the required time 0.001 ps of node "),
        "{}",
        notes[0].message
    );
}

#[test]
fn the_required_time_of_demands_that_share_a_wire_is_the_earliest() {
    // `y = x & (x | c)` is a wire to `x`: both outputs are one signal. `x` is due late, `y`
    // 1 fs after the start, so the signal takes the earlier time and the note is raised.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    let or = ir.and(m, x.not(), c.not(), None).unwrap().not();
    let y = ir.and(m, x, or, None).unwrap();
    ir.add_output(m, "o", 0, x).unwrap();
    ir.add_output(m, "o", 1, y).unwrap();
    let mut outputs = vec![(x, 1_000_000_000), (y, 1)];
    outputs.sort_by_key(|e| e.0.raw());
    let times = ModuleTimes {
        outputs,
        ..ModuleTimes::default()
    };
    let (db, mapped) = try_run(&ir, 2.0, &[(m, times)], &[]).unwrap();
    assert_eq!(mapped.stats.gates, 1, "y is a wire to x: one gate");
    assert!(
        codes(&mapped).contains(&"SYN0438"),
        "the earlier time of the two demands holds: {:?}",
        mapped.notes
    );
    check(&ir, &db, &mapped.stats);
}

#[test]
fn the_drive_of_an_input_reaches_the_forward_phase() {
    // `a` feeds many gates and is driven by a small inverter: its max load is that of the
    // cell, and no solution drives all its readers, or the cover changes.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let ins: Vec<Lit> = (0..12).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut loads = Vec::new();
    for (k, i) in ins.iter().enumerate() {
        let g = ir.and(m, a, *i, None).unwrap();
        ir.add_output(m, "o", k as u32, g).unwrap();
        // A heavy load outside the module: only a large member drives it.
        loads.push((g, 60.0));
    }
    loads.sort_by_key(|e| e.0.raw());
    let times = vec![(
        m,
        ModuleTimes {
            loads,
            ..ModuleTimes::default()
        },
    )];
    let inv = libs().cell("sky130_fd_sc_hd__inv_1").unwrap();
    let y = libs()
        .master(inv)
        .pins
        .iter()
        .position(|p| p.name == "Y")
        .unwrap() as u16;
    let ideal = try_run(&ir, 2.0, &times, &[]).unwrap().1;
    let (db, driven) = try_run(&ir, 2.0, &times, &[(m, vec![(a, inv, y)])]).unwrap();
    // The weak driver gets buffers on the input; the netlist with them is proved.
    assert_ne!(
        (
            driven.stats.by_cell.clone(),
            driven.stats.area_um2.to_bits()
        ),
        (ideal.stats.by_cell.clone(), ideal.stats.area_um2.to_bits()),
        "a driver with a small max load changes the cover"
    );
    assert!(driven.stats.lit_nets.module(m).unwrap().has_copies());
    check(&ir, &db, &driven.stats);
}

#[test]
fn the_drive_of_a_flop_output_reaches_the_forward_phase() {
    // A register output feeds many gates with heavy loads: its flop has a small max load, so
    // the cover puts buffers on it (copies of its literal). The same fanout from an input,
    // an ideal driver, gets none.
    let build = |flop: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let d = ir.add_input(m, "d", 0).unwrap();
        let src = if flop {
            let spec = DffSpec {
                clk,
                d,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            };
            ir.dff(m, spec, "q", None).unwrap().1
        } else {
            ir.add_input(m, "q", 0).unwrap()
        };
        let ins: Vec<Lit> = (0..12).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
        let mut loads = Vec::new();
        for (k, i) in ins.iter().enumerate() {
            let g = ir.and(m, src, *i, None).unwrap();
            ir.add_output(m, "o", k as u32, g).unwrap();
            loads.push((g, 80.0));
        }
        loads.sort_by_key(|e| e.0.raw());
        let times = vec![(
            m,
            ModuleTimes {
                loads,
                ..ModuleTimes::default()
            },
        )];
        (ir, m, times)
    };
    let (ir, m, times) = build(true);
    let (db, flop) = try_run(&ir, 2.0, &times, &[]).unwrap();
    assert!(flop.stats.lit_nets.module(m).unwrap().has_copies());
    check(&ir, &db, &flop.stats);
    let (ir, m, times) = build(false);
    let ideal = try_run(&ir, 2.0, &times, &[]).unwrap().1;
    assert!(!ideal.stats.lit_nets.module(m).unwrap().has_copies());
}

/// A random network over ten inputs with 90 gates and every tenth signal an output.
fn network(seed: u64) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut sig: Vec<Lit> = (0..10).map(|i| ir.add_input(m, "a", i).unwrap()).collect();
    let mut s = seed;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for _ in 0..90 {
        let a = sig[(next() % sig.len() as u64) as usize];
        let b = sig[(next() % sig.len() as u64) as usize];
        let (a, b) = (
            if next() & 1 == 1 { a.not() } else { a },
            if next() & 1 == 1 { b.not() } else { b },
        );
        let n = if next() % 3 == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        sig.push(n);
    }
    for (k, o) in sig.iter().skip(10).step_by(10).enumerate() {
        ir.add_output(m, "y", k as u32, *o).unwrap();
    }
    ir
}

#[test]
fn the_cuts_are_ranked_by_arrival_under_the_class_delays() {
    // With two cuts kept per node the ranking decides which cuts the cover sees. The areas are
    // pinned for the arrival ranking (sky130 `hd`, `G` 2); the ranking by area flow gives
    // 277.7664 um2 on the first.
    let lib = MatchLib::new(libs(), &DontUse::none()).unwrap();
    let m = model(2.0);
    for (seed, area) in [(4u64, 276.5152), (10, 222.7136)] {
        let ir = network(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut db = new_db();
        let mut t = db.begin();
        let opts = MapOpts {
            priority_cuts: 2,
            ..gain_opts()
        };
        let mapped = map_design_gain(
            &ir,
            &lib,
            libs(),
            &opts,
            &mut t,
            &GainRun {
                model: &m,
                times: &[],
                drives: &[],
            },
            &|_, _| {},
        )
        .unwrap();
        assert!(
            (mapped.stats.area_um2 - area).abs() < 1e-3,
            "seed {seed}: {}",
            mapped.stats.area_um2
        );
    }
}

#[test]
fn the_gain_kind_without_the_engine_data_is_an_error_and_the_area_map_is_untouched() {
    let (ir, _) = design();
    let lib = MatchLib::new(libs(), &DontUse::none()).unwrap();
    let map_with = |opts: &MapOpts| {
        let mut db = new_db();
        let mut t = db.begin();
        let m = map_design(&ir, &lib, libs(), opts, &mut t);
        let _ = t.commit("map");
        m
    };
    let default = map_with(&MapOpts::default()).unwrap().stats.by_cell;
    let explicit = map_with(&MapOpts {
        cost_model: CostKind::Area,
        ..MapOpts::default()
    })
    .unwrap()
    .stats
    .by_cell;
    assert_eq!(default, explicit);
    // The gain kind through the area entry point is never the area map.
    let err = map_with(&gain_opts()).unwrap_err();
    assert_eq!(err[0].code().as_str(), "SYN0455", "{err:?}");
    let (_, gain) = run(&ir, 2.0);
    assert_ne!(
        gain.stats.by_cell, default,
        "the gain cover is another cover"
    );
}

#[test]
fn a_global_gain_that_is_not_valid_is_refused_by_the_model() {
    let e = GainModel::new(libs(), &DontUse::none(), &GainExclude::none(), 0.0).unwrap_err();
    assert_eq!(e[0].code().as_str(), "SYN0434");
}

#[test]
fn a_design_maps_with_one_and_two_cuts_per_node_and_the_netlist_is_proved() {
    // The trivial cut of every node is always there, so a node always has a solution. A loose
    // required time lets the selection ask for the inverter pair (a buffer) of the other phase
    // at a delay above that of the solution that reads it: it must not read itself.
    let (ir, _) = design();
    let lib = MatchLib::new(libs(), &DontUse::none()).unwrap();
    let m = model(2.0);
    for keep in [1u16, 2] {
        let mut db = new_db();
        let mut t = db.begin();
        let opts = MapOpts {
            priority_cuts: keep,
            ..gain_opts()
        };
        let mapped = map_design_gain(
            &ir,
            &lib,
            libs(),
            &opts,
            &mut t,
            &GainRun {
                model: &m,
                times: &[],
                drives: &[],
            },
            &|_, _| {},
        )
        .unwrap_or_else(|d| panic!("{keep} cuts: {d:#?}"));
        let _ = t.commit("map");
        check(&ir, &db, &mapped.stats);
    }
}

#[test]
fn a_source_weaker_than_the_smallest_reader_is_raised_and_the_map_goes_on() {
    // On `sky130_fd_sc_hd` the flop `dfxtp_1` has e = 12.24 ps and C_clk = 1.794 fF, so at
    // G = 1.6 it drives 8.55 fF, and the smallest reader needs 1.277 + 0.330 = 1.607 fF: a flop
    // never starves the readers there. The classes here have their input capacitances taken
    // ten times larger, so the smallest reader needs 13.1 fF and the flop cannot drive it.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let q = ir.dff(m, spec, "q", None).unwrap().1;
    let xs: Vec<Lit> = (0..3).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    for (i, x) in xs.iter().enumerate() {
        let g = ir.and(m, q, *x, None).unwrap();
        ir.add_output(m, "o", i as u32, g).unwrap();
    }
    let lib = MatchLib::new(libs(), &DontUse::none()).unwrap();
    let mut model = model(1.6);
    for c in &mut model.classes.classes {
        c.c_in_ff.iter_mut().for_each(|v| *v *= 10.0);
        c.members.iter_mut().for_each(|v| v.c_in_ff *= 10.0);
    }
    let min_reader = 12.77 + model.c2pin_ff; // the smallest class (an inverter), scaled
    let flop = libs().cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    let master = libs().master(flop);
    let out = master.pins.iter().position(|p| p.name == "Q").unwrap() as u16;
    let from = model.classes.drive_load_ff(flop, master, out).unwrap();
    assert!(from < min_reader, "{from} fF against {min_reader} fF");
    let mut db = new_db();
    let mut t = db.begin();
    let mapped = map_design_gain(
        &ir,
        &lib,
        libs(),
        &gain_opts(),
        &mut t,
        &GainRun {
            model: &model,
            times: &[],
            drives: &[],
        },
        &|_, _| {},
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    let note: Vec<&str> = mapped
        .notes
        .iter()
        .filter(|n| n.code().as_str() == "SYN0457")
        .map(|n| n.message.as_str())
        .collect();
    assert_eq!(note.len(), 1, "{:?}", mapped.notes);
    let q_node = q.node().raw();
    assert!(
        note[0].starts_with(&format!(
            "module `top`: the max load of a source is below what its readers need (the input capacitance of their smallest matching cell plus the wire), so it is raised to drive them: node {q_node} from {from} fF to "
        )),
        "{}",
        note[0]
    );
    check(&ir, &db, &mapped.stats);
}

#[test]
fn a_driving_cell_without_a_fit_is_an_ideal_driver_with_a_note() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, g).unwrap();
    let tie = libs().cell("sky130_fd_sc_hd__conb_1").unwrap();
    let hi = libs()
        .master(tie)
        .pins
        .iter()
        .position(|p| p.name == "HI")
        .unwrap() as u16;
    let (_, mapped) = try_run(&ir, 2.0, &[], &[(m, vec![(a, tie, hi)])]).unwrap();
    let notes: Vec<&str> = mapped
        .notes
        .iter()
        .filter(|n| n.code().as_str() == "SYN0454")
        .map(|n| n.message.as_str())
        .collect();
    assert_eq!(
        notes,
        [format!(
            "module `top`: the driving cell or flop of source node(s) {} has no usable fit in the gain model; the source drives as an ideal driver",
            a.node().raw()
        )]
    );
}

#[test]
fn the_weaker_of_two_driving_cells_holds() {
    // Both edges name a cell: the input takes the weaker one, so the result is the same as
    // with the weak cell alone and differs from the strong cell alone.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let ins: Vec<Lit> = (0..12).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut loads = Vec::new();
    for (k, i) in ins.iter().enumerate() {
        let g = ir.and(m, a, *i, None).unwrap();
        ir.add_output(m, "o", k as u32, g).unwrap();
        loads.push((g, 60.0));
    }
    loads.sort_by_key(|e| e.0.raw());
    let times = vec![(
        m,
        ModuleTimes {
            loads,
            ..ModuleTimes::default()
        },
    )];
    let cell = |name: &str, pin: &str| {
        let c = libs().cell(name).unwrap();
        let p = libs()
            .master(c)
            .pins
            .iter()
            .position(|x| x.name == pin)
            .unwrap() as u16;
        (c, p)
    };
    let (weak, wp) = cell("sky130_fd_sc_hd__inv_1", "Y");
    let (strong, sp) = cell("sky130_fd_sc_hd__buf_8", "X");
    let area = |drives: Vec<(Lit, LibCellId, u16)>| {
        try_run(&ir, 2.0, &times, &[(m, drives)])
            .unwrap()
            .1
            .stats
            .area_um2
            .to_bits()
    };
    let both = {
        let mut v = vec![(a, weak, wp), (a, strong, sp)];
        v.sort_by_key(|e| (e.0.raw(), e.1.raw()));
        v
    };
    assert_eq!(area(both), area(vec![(a, weak, wp)]));
    assert_ne!(area(vec![(a, strong, sp)]), area(vec![(a, weak, wp)]));
}

#[test]
fn a_gate_at_copy_0_of_a_source_is_refused_by_the_writer_with_its_message() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    ir.add_output(m, "o", 0, a).unwrap();
    ir.add_output(m, "p", 0, b).unwrap();
    let inv = libs().cell("sky130_fd_sc_hd__inv_1").unwrap();
    // A gate rooted at the input `a` that is copy 0: the input is copy 0 itself.
    let cover = Cover {
        gates: vec![Gate::single(a, inv, vec![b])],
        wires: Vec::new(),
        area: 0.0,
        objective_passes: Vec::new(),
        timing: None,
    };
    let mut db = new_db();
    let mut t = db.begin();
    let err = write(&ir, &[(m, cover)], &SeqMap::default(), libs(), &mut t).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0538");
    assert_eq!(
        err.message,
        format!(
            "module top: the gates of the source literal {} are copies [0]: copy 0 is the source itself, so its gates start at copy 1 and none is there twice",
            a.raw()
        )
    );
}

#[test]
fn ignored_wire_load_selection_groups_are_noted() {
    use sc_db::library::{WireLoadRange, WireLoadSelection};
    let base = |selections: Vec<WireLoadSelection>| {
        let mut library = (*libs().libs[0].library).clone();
        library.wire_loads.selections = selections;
        let lib = sc_db::LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: std::sync::Arc::new(library),
        };
        let set = sc_db::LibSet::from_libraries("tt", vec![lib]).unwrap();
        GainModel::new(&set, &DontUse::none(), &GainExclude::none(), 2.0).unwrap()
    };
    let notes = |m: &GainModel| -> Vec<String> {
        m.notes
            .iter()
            .filter(|n| n.code().as_str() == "SYN0456")
            .map(|n| n.message.clone())
            .collect()
    };
    assert_eq!(notes(&base(Vec::new())), Vec::<String>::new());
    let one = base(vec![WireLoadSelection {
        name: "sel".into(),
        ranges: vec![WireLoadRange {
            min: 0.0,
            max: 1.0,
            model: "Small".into(),
        }],
    }]);
    let name = libs().libs[0].library.name.clone();
    assert_eq!(
        notes(&one),
        [format!(
            "library `{name}` has 1 `wire_load_selection` group(s), which are ignored: the design area is not known at the map, so the default wire-load model gives `C_2pin`"
        )]
    );
}

/// A gate whose `ports` output bits all read it, so its load is the sum of the port loads.
fn wide_fanout(ports: u32) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let n = ir.and(m, a, b, None).unwrap();
    for k in 0..ports {
        ir.add_output(m, "o", k, n).unwrap();
    }
    ir
}

#[test]
fn an_output_load_above_every_max_load_takes_the_largest_and_says_so() {
    // 60 ports on one gate load it with far more than the largest max load of any class (Hu,
    // p. 577: the load of an output is assumed to be met; the violation is left to the
    // duplication of the later phases). The map goes on with the solution of the largest max
    // load, names the output in SYN0459, and the netlist is proved.
    let ir = wide_fanout(60);
    for g in [1.6, 2.5] {
        let (db, mapped) = run(&ir, g);
        let notes: Vec<&Diagnostic> = mapped
            .notes
            .iter()
            .filter(|n| n.code().as_str() == "SYN0459")
            .collect();
        assert_eq!(notes.len(), 1, "g = {g}: {:?}", mapped.notes);
        let m = &notes[0].message;
        let node = notes[0].payload["node"].as_u64().unwrap();
        let load = notes[0].payload["load_ff"].as_f64().unwrap();
        assert!(
            load > notes[0].payload["max_load_ff"].as_f64().unwrap(),
            "{m}"
        );
        assert!(
            m.starts_with(&format!(
                "module `top`: the load {load} fF of node {node} phase "
            )),
            "{m}"
        );
        check(&ir, &db, &mapped.stats);
    }
}

#[test]
fn an_output_load_that_a_solution_drives_gives_no_note() {
    let ir = wide_fanout(2);
    let (_, mapped) = run(&ir, 2.0);
    assert!(!codes(&mapped).contains(&"SYN0459"), "{:?}", mapped.notes);
}
