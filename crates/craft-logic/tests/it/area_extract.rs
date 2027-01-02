//! The command `fx` (`craft_logic::area_extract`): the function is kept, a round is kept
//! only when the AND count falls, the gates with a region tag are left alone, and the result is
//! the same at 1, 8 and 16 threads. Each rule has a fault that fails its test.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_kernel::{Job, run_at};
use craft_logic::area_extract::{
    AreaExtractParams, AreaExtractStats, par_area_extract_in, par_area_extract_with, round_on,
};
use craft_logic::{Faults, LocalLit, Network, Storage, simulate};

use super::build::Mod;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const INPUTS: u32 = 10;

/// All 1024 rows of 10 inputs: input `i` is bit `i` of the row number.
fn all_rows() -> Vec<Vec<u64>> {
    (0..INPUTS)
        .map(|i| {
            (0..16_u64)
                .map(|w| (0..64_u64).fold(0, |acc, b| acc | ((((64 * w + b) >> i) & 1) << b)))
                .collect()
        })
        .collect()
}

/// `outs` outputs, each the OR of `cubes` cubes of three literals of the inputs, made as chains
/// with no sharing but the hashed one: control logic with common cubes and common pairs. The
/// gates take `tag`.
fn sums(m: &mut Mod, rng: &mut Rng, outs: usize, cubes: usize, tag: u32) {
    let and = |m: &mut Mod, a, b| {
        if tag == 0 {
            m.and(a, b)
        } else {
            m.and_tagged(a, b, tag)
        }
    };
    for _ in 0..outs {
        let mut acc: Option<LocalLit> = None;
        for _ in 0..cubes {
            // a pool of 6 inputs, so that cubes repeat their pairs
            let lit =
                |m: &Mod, rng: &mut Rng| m.input(rng.below(6) as u32).not_if(rng.below(4) == 0);
            let (x, y, z) = (lit(m, rng), lit(m, rng), lit(m, rng));
            let xy = and(m, x, y);
            let c = and(m, xy, z);
            let extra = m.input(6 + rng.below(4) as u32);
            let c = and(m, c, extra);
            acc = Some(match acc {
                None => c,
                Some(a) => and(m, a.not_if(true), c.not_if(true)).not_if(true),
            });
        }
        m.add_output(acc.unwrap());
    }
}

fn control(seed: u64, outs: usize, cubes: usize) -> Mod {
    let mut m = Mod::new(INPUTS);
    sums(&mut m, &mut Rng(seed), outs, cubes, 0);
    m
}

/// Every node of the session: what it is and its tag and origin, and the output literals.
type Exact = (Vec<(craft_logic::Obj, craft_logic::Prov)>, Vec<u32>);

fn exact<S: Storage>(net: &S) -> Exact {
    (
        (0..net.num_ids())
            .map(|i| (net.obj(i), net.prov(i)))
            .collect(),
        (0..net.num_outputs())
            .map(|k| net.output(k).raw())
            .collect(),
    )
}

fn tagged_ands<S: Storage>(net: &S) -> usize {
    (0..net.num_ids())
        .filter(|&i| net.is_and(i) && net.tag(i) != 0)
        .count()
}

fn run(m: &Mod, faults: Faults) -> (Exact, AreaExtractStats, u32, Vec<Vec<u64>>) {
    let mut net = m.net();
    net.aux_mut().faults = faults;
    let st = par_area_extract_in(&mut net, AreaExtractParams::default(), &Job::default()).unwrap();
    let sim = simulate(&net, &all_rows());
    (exact(&net), st, net.num_ands(), sim)
}

#[test]
fn the_function_is_kept_and_the_and_count_falls_on_sums_with_common_cubes() {
    let rows = all_rows();
    let mut fell = 0;
    for seed in 1..=20 {
        let m = control(seed, 6, 5);
        let before = m.net().num_ands();
        let (_, st, after, sim) = run(&m, Faults::default());
        assert_eq!(sim, m.simulate(&rows), "seed {seed}");
        assert!(after <= before, "seed {seed}: {before} -> {after}");
        // the counters say what was written
        if st.rounds_kept > 0 {
            assert!(st.ands_after < st.ands_before, "seed {seed}");
            assert!(st.divisors > 0 && st.cover_nodes > 0, "seed {seed}");
            fell += 1;
        } else {
            assert_eq!(after, before, "seed {seed}");
        }
    }
    assert!(fell >= 15, "the AND count fell on {fell} of 20 seeds");
}

/// A round that does not have fewer AND gates is not kept: the session is as it was, and the one
/// round that ran is counted as dropped. The fault keeps it.
#[test]
fn a_round_that_does_not_shrink_the_unit_is_not_kept() {
    // a chain of ANDs of distinct inputs: nothing to share and nothing to save
    let mut m = Mod::new(INPUTS);
    let mut acc = m.input(0);
    for i in 1..INPUTS {
        let x = m.input(i);
        acc = m.and(acc, x);
    }
    m.add_output(acc);
    let before = exact(&m.net());
    let (after, st, _, _) = run(&m, Faults::default());
    assert_eq!(after, before);
    assert_eq!((st.rounds_kept, st.rounds_dropped), (0, 1));
    assert_eq!((st.ands_before, st.ands_after), (0, 0));
    let (_, st, ands, sim) = run(
        &m,
        Faults {
            fx_keeps_any_round: true,
            ..Faults::default()
        },
    );
    assert_eq!(st.rounds_kept, 3, "the fault keeps every round");
    assert_eq!(ands, INPUTS - 1);
    assert_eq!(sim, m.simulate(&all_rows()));
}

/// The gates with a region tag are in no unit: they are as they were. The fault takes them in.
#[test]
fn the_gates_with_a_region_tag_are_left_alone() {
    let mut m = Mod::new(INPUTS);
    let mut rng = Rng(7);
    sums(&mut m, &mut rng, 4, 5, 0);
    sums(&mut m, &mut rng, 4, 5, 3);
    let net = m.net();
    let (tagged, all) = (tagged_ands(&net), net.num_ands() as usize);
    let tagged_rows: Vec<_> = (0..net.num_ids())
        .filter(|&i| net.tag(i) != 0)
        .map(|i| (i, net.obj(i)))
        .collect();
    let mut net = m.net();
    let st = par_area_extract_in(&mut net, AreaExtractParams::default(), &Job::default()).unwrap();
    assert_eq!(st.units.gates as usize, all - tagged);
    assert!(st.rounds_kept > 0);
    for &(i, obj) in &tagged_rows {
        assert_eq!(net.obj(i), obj, "tagged node {i}");
    }
    assert_eq!(simulate(&net, &all_rows()), m.simulate(&all_rows()));
    let (_, st, _, sim) = run(
        &m,
        Faults {
            fx_in_regions: true,
            ..Faults::default()
        },
    );
    assert_eq!(
        st.units.gates as usize, all,
        "the fault takes the tagged gates in"
    );
    assert_eq!(sim, m.simulate(&all_rows()));
}

/// Small chunks of units and small parts of the extraction: several chunks, several parts and
/// levels wide enough to be made in parallel. The session is the same node for node at 1, 8 and
/// 16 threads.
#[test]
fn the_result_is_the_same_at_1_8_and_16_threads() {
    let mut m = Mod::new(INPUTS);
    let mut rng = Rng(11);
    sums(&mut m, &mut rng, 120, 6, 0);
    let rows = all_rows();
    let at = |threads: usize| {
        run_at(threads, || {
            let mut net = m.net();
            let st = par_area_extract_with(
                &mut net,
                AreaExtractParams::default(),
                &Job::default(),
                256,
                32,
            )
            .unwrap();
            (exact(&net), st, simulate(&net, &rows))
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one.2, m.simulate(&rows));
    assert!(one.1.rounds_kept > 0 && one.1.divisors > 0);
    assert_eq!(at(8), one);
    assert_eq!(at(16), one);
}

/// The network of an AIG as a session (inputs and outputs in the order of the AIG).
fn aig_net(a: &craft_aiger::Aig) -> craft_logic::BitNet<Box<craft_bit::BitIr>> {
    craft_logic::plain::open_job(
        a,
        Faults::default(),
        craft_logic::plain::ReadFaults::default(),
    )
    .unwrap()
}

/// One round on the job of a module: with the ranked cover and the best divisor first it ends
/// with fewer AND gates, summed over the seeds, than with either fault, and every variant keeps
/// the function.
#[test]
fn the_cover_choice_and_the_divisor_choice_decide_the_size_of_a_round() {
    let rows = all_rows();
    let (mut good, mut first_cut, mut least) = (0, 0, 0);
    for seed in 1..=12 {
        let m = control(seed, 8, 6);
        let job = craft_logic::plain::aig_of(&m.net()).unwrap();
        let want = m.simulate(&rows);
        let size = |faults: Faults| {
            let a = round_on(&job, None, faults, 1 << 14).unwrap();
            assert_eq!(
                simulate(&aig_net(&a), &rows),
                want,
                "seed {seed} {faults:?}"
            );
            a.ands.len()
        };
        good += size(Faults::default());
        first_cut += size(Faults {
            area_cover_first_cut: true,
            ..Faults::default()
        });
        least += size(Faults {
            fx_least_divisor: true,
            ..Faults::default()
        });
    }
    assert!(
        good < first_cut,
        "{good} against {first_cut} with the first cut"
    );
    assert!(
        good < least,
        "{good} against {least} with the least divisor"
    );
}
