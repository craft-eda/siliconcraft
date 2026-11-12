//! The gain mapper as a cover engine (`CostKind::Gain`, `map_design_gain`): a small design maps
//! through the whole pass, the written netlist is simulated against the Bit IR and proved by
//! `check_netlist_with`, the result does not depend on the thread count, and a map without
//! the engine data stays the area map.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "tests; one random fixture"
)]

use sc_bit::{BitIr, DffSpec, Lit};
use sc_synth::codes::{SYN0426, SYN0442, SYN0449, SYN0453};
use sc_synth::matchlib::dont_use::DontUse;
use sc_synth::matchlib::gain::GainExclude;
use sc_synth::{
    CostKind, GainModel, GainRun, MapOpts, MatchLib, ModuleTimes, map_design, map_design_gain,
};

use super::common::netlist_sim;
use super::map::{libs, new_db};

/// A random network over eight inputs: ANDs and XORs on random signals and phases, a register
/// on the first output and six outputs, some of which read the same signal.
fn design() -> BitIr {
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
    for k in 0..6 {
        let o = sig[last - k * 3];
        let o = if k % 2 == 1 { o.not() } else { o };
        ir.add_output(m, "o", k as u32, o).unwrap();
    }
    ir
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

fn run(
    ir: &BitIr,
    g: f64,
    times: &[(sc_bit::BModuleId, ModuleTimes)],
) -> (sc_db::Db, sc_synth::Mapped) {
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
        &GainRun { model: &m, times },
        &|_, _| {},
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    (db, mapped)
}

#[test]
fn a_design_maps_with_the_gain_engine_and_the_netlist_is_proved() {
    let ir = design();
    for g in [1.6, 2.5] {
        let (db, mapped) = run(&ir, g, &[]);
        assert!(mapped.stats.gates > 0, "g = {g}");
        check(&ir, &db, &mapped.stats);
    }
}

#[test]
fn the_gain_map_is_the_same_at_one_and_eight_threads() {
    let ir = design();
    let key = |ir: &BitIr| {
        let (db, mapped) = run(ir, 2.0, &[]);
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
fn a_gain_map_differs_from_the_area_map_and_the_area_map_is_untouched() {
    let ir = design();
    let lib = MatchLib::new(libs(), &DontUse::none()).unwrap();
    let map_area = |opts: &MapOpts| {
        let mut db = new_db();
        let mut t = db.begin();
        let m = map_design(&ir, &lib, libs(), opts, &mut t).unwrap();
        let _ = t.commit("map");
        m.stats.by_cell
    };
    let default = map_area(&MapOpts::default());
    let explicit = map_area(&MapOpts {
        cost_model: CostKind::Area,
        ..MapOpts::default()
    });
    assert_eq!(default, explicit);
    // `map_design` with the gain kind and no engine data is the area map, never a gain map.
    assert_eq!(map_area(&gain_opts()), default);
    let (_, gain) = run(&ir, 2.0, &[]);
    assert_ne!(
        gain.stats.by_cell, default,
        "the gain cover is another cover"
    );
}

#[test]
fn a_global_gain_that_is_not_valid_is_refused_by_the_model() {
    let e = GainModel::new(libs(), &DontUse::none(), &GainExclude::none(), 0.0).unwrap_err();
    assert_eq!(e[0].code().as_str(), "SYN0434");
    // The codes of the engine are registered.
    for c in [SYN0426, SYN0442, SYN0449, SYN0453] {
        assert!(sc_synth::codes::CODES.iter().any(|i| i.code == c), "{c:?}");
    }
}
