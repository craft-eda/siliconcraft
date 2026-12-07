//! Why this file is Rust: the thread-count runs on a random flop set larger than a wave, the
//! legality code and the helper that the lowering tests use to apply the pass; the controls one
//! by one are the cases in `tests/passes/legalize_dff/`.
//!
//! The pass `legalize_dff`: the controls that no usable flop carries go into the data.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; literals read best as a, b, e, m, and the counts are small"
)]

use std::hash::{Hash, Hasher};

use sc_bit::{BitIr, DffSpec, Lit, NodeId, NodeKind, SeqId, SetReset};
use sc_db::DpRegionTable;
use sc_kernel::determinism_check;
use sc_pass::run_pass;
use sc_synth::host::host_env;
use sc_synth::{
    BitSubject, Carriers, DffFault, FlopKind, LegalizeDff, LegalizeRefinement,
    legalize_dff::illegal_controls,
};

/// `ir` after `legalize_dff` with `carriers`, through the runner with its self-check.
pub(crate) fn legalized(ir: BitIr, carriers: Carriers) -> BitIr {
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut pass = LegalizeDff::new(carriers.clone());
    run_pass(
        &mut host_env("test"),
        &mut pass,
        &mut s,
        &LegalizeRefinement::new(carriers),
    )
    .unwrap();
    s.ir
}

/// A draw from a fixed generator (xorshift): the same flop set on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A module of `n` flops with random controls: an enable or none, an asynchronous clear or
/// preset or none, a synchronous reset or set (plain, or `a & en`) or none.
fn random_flops(n: usize, seed: u64) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let ins: Vec<Lit> = (0..16)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    let mut rng = Rng(seed);
    let pick = |rng: &mut Rng| {
        let l = ins[rng.below(ins.len() as u64) as usize];
        if rng.below(2) == 0 { l } else { l.not() }
    };
    for k in 0..n {
        let d = pick(&mut rng);
        let en = (rng.below(3) != 0).then(|| pick(&mut rng));
        let async_ctrl = match rng.below(4) {
            0 => Some((pick(&mut rng), SetReset::Reset)),
            1 => Some((pick(&mut rng), SetReset::Set)),
            _ => None,
        };
        let sr = if rng.below(2) == 0 {
            SetReset::Reset
        } else {
            SetReset::Set
        };
        let sync_ctrl = match (rng.below(3), en) {
            (0, _) => Some((pick(&mut rng), sr)),
            (1, Some(e)) => {
                let a = pick(&mut rng);
                Some((ir.and(m, a, e, None).unwrap(), sr))
            }
            _ => None,
        };
        let (_, q) = ir
            .dff(
                m,
                DffSpec {
                    clk,
                    d,
                    en,
                    async_ctrl,
                    sync_ctrl,
                },
                &format!("q{k}"),
                None,
            )
            .unwrap();
        ir.add_output(m, "o", k as u32, q).unwrap();
    }
    ir
}

/// A digest of every row that the pass can change: the nodes and the controls of the flops.
fn digest(ir: &BitIr) -> (u32, u64) {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for i in 0..ir.node_count() {
        let n = NodeId::new(i);
        if ir.is_alive(n) && matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            ir.fanins(n).hash(&mut h);
        }
    }
    for i in 0..ir.seq_count() {
        let info = ir.seq_info(SeqId::new(i));
        (
            info.data.raw(),
            info.en.map(Lit::raw),
            info.sync_ctrl.map(|c| (c.0.raw(), c.1 == SetReset::Set)),
        )
            .hash(&mut h);
    }
    (ir.node_count(), h.finish())
}

fn library() -> Carriers {
    Carriers::new(vec![
        FlopKind::default(),
        FlopKind {
            enable: true,
            ..FlopKind::default()
        },
        FlopKind {
            sync_reset: true,
            clear: true,
            ..FlopKind::default()
        },
    ])
}

/// The result is the same at 1, 2 and 8 threads, on a flop set that spans chunks and waves
/// (the runner's check is left out here: it clones the design for each pattern word).
#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let ir = random_flops(270_000, 0x5eed);
    let (nodes, hash) = determinism_check(|| digest(&legalized_quick(ir.clone(), library())));
    assert!(nodes > ir.node_count(), "the folds made gates");
    assert_ne!(hash, 0);
}

/// The pass without the self-check, for the large sets.
fn legalized_quick(ir: BitIr, carriers: Carriers) -> BitIr {
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut env = host_env("test");
    env.knobs.insert(
        "run.self_check".to_owned(),
        sc_api::knob::KnobValue::Bool(false),
    );
    run_pass(
        &mut env,
        &mut LegalizeDff::new(carriers),
        &mut s,
        &sc_pass::NoCheck,
    )
    .unwrap();
    s.ir
}

/// On a smaller random set the runner's check runs (the next state is the same) and no flop
/// keeps a control that no usable flop carries.
#[test]
fn a_random_flop_set_is_legal_and_has_the_same_next_state() {
    for (lib, name) in [
        (library(), "library"),
        (Carriers::new(vec![FlopKind::default()]), "plain flops"),
        (
            Carriers::new(vec![FlopKind::default()]).with_clock_gate(),
            "gating",
        ),
        (Carriers::all(), "all"),
    ] {
        let ir = random_flops(3000, 0xface);
        let out = legalized(ir, lib.clone());
        assert_eq!(illegal_controls(&out, &lib), [], "{name}");
    }
}

/// A flop that keeps a control that no usable flop carries is `SYN0139`.
#[test]
fn a_flop_with_an_uncarried_enable_is_illegal() {
    let ir = random_flops(40, 7);
    let plain = Carriers::new(vec![FlopKind::default()]);
    let bad = illegal_controls(&ir, &plain);
    assert_ne!(bad.len(), 0);
    assert!(bad.iter().all(|d| d.code().as_str() == "SYN0139"));
    assert!(
        bad[0].message.contains("module top: flop q"),
        "{}",
        bad[0].message
    );
}

/// A fault that drops the hold is caught by the check of the runner.
#[test]
fn the_check_of_the_runner_refuses_a_dropped_hold() {
    let ir = random_flops(200, 11);
    let carriers = Carriers::new(vec![FlopKind::default()]);
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut pass = LegalizeDff::new(carriers.clone());
    pass.fault = Some(DffFault::HoldDropped);
    let e = run_pass(
        &mut host_env("test"),
        &mut pass,
        &mut s,
        &LegalizeRefinement::new(carriers),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0002", "{}", e.message);
}
