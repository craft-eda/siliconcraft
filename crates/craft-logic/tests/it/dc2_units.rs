//! `&dc2` per unit (`craft_logic::dc2_units`): the units equal the serial `dc2_in` where the
//! components are independent and of equal depth, the function is kept, and the result is the
//! same at 1, 8 and 16 threads.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_kernel::{Job, run_at};
use craft_logic::dar::Dc2Params;
use craft_logic::dc2_units::{Dc2Stats, build_answer, par_dc2_in, par_dc2_with, run_largest_unit};
use craft_logic::{Fanouts, LocalLit, Network, Storage, simulate};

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

const INPUTS: u32 = 8;

/// A random recipe: gate k reads two earlier picks (inputs first) with polarities.
fn recipe(rng: &mut Rng, gates: usize) -> Vec<(usize, bool, usize, bool)> {
    (0..gates)
        .map(|k| {
            let pool = INPUTS as usize + k;
            (
                rng.below(pool),
                rng.below(2) == 1,
                rng.below(pool),
                rng.below(2) == 1,
            )
        })
        .collect()
}

/// The module: the recipe once for each tag in `tags` (tag t gates read only gates of tag t and
/// the inputs), the unread gates of each tag as outputs, tag by tag.
fn replicas(recipes: &[Vec<(usize, bool, usize, bool)>]) -> Mod {
    let mut m = Mod::new(INPUTS);
    for (t, r) in recipes.iter().enumerate() {
        let mut lits: Vec<LocalLit> = (0..INPUTS).map(|i| m.input(i)).collect();
        let mut read = vec![false; INPUTS as usize + r.len()];
        for &(a, ca, b, cb) in r {
            let (x, y) = (lits[a].not_if(ca), lits[b].not_if(cb));
            read[a] = true;
            read[b] = true;
            lits.push(m.and_tagged(x, y, t as u32 + 1));
        }
        // one output slot for each gate that nothing reads (a gate made twice has one slot)
        let mut seen = std::collections::BTreeSet::new();
        for k in INPUTS as usize..lits.len() {
            let node = lits[k].node();
            if !read[k] && node > INPUTS && seen.insert(node) {
                m.add_output(LocalLit::new(node, false));
            }
        }
    }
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

fn run_units(m: &Mod, threads: usize) -> (Exact, Dc2Stats, u32) {
    run_at(threads, || {
        let mut net = m.net();
        let st = par_dc2_in(&mut net, Dc2Params::default(), &Job::default()).unwrap();
        (exact(&net), st, net.num_ands())
    })
    .unwrap()
}

/// The network of an AIG as a session (inputs and outputs in the order of the AIG).
fn aig_net(a: &craft_aiger::Aig) -> craft_logic::BitNet<Box<craft_bit::BitIr>> {
    craft_logic::plain::open_job(
        a,
        craft_logic::Faults::default(),
        craft_logic::plain::ReadFaults::default(),
    )
    .unwrap()
}

/// A shape of the network from the outputs that does not depend on node numbers: for each output
/// the structure of its cone, operands in either order, inputs by their place.
fn shape<S: Storage>(net: &S) -> Vec<String> {
    (0..net.num_outputs())
        .map(|k| cone(net, net.output(k)))
        .collect()
}

/// The structure of the cone of `l` (see [`shape`]).
fn cone<S: Storage>(net: &S, l: LocalLit) -> String {
    fn go<S: Storage>(
        net: &S,
        l: LocalLit,
        memo: &mut std::collections::BTreeMap<u32, String>,
    ) -> String {
        let n = l.node();
        let body = if let Some(s) = memo.get(&n) {
            s.clone()
        } else {
            let s = match net.and_fanins(n) {
                Some(f) => {
                    let mut ops = [go(net, f[0], memo), go(net, f[1], memo)];
                    ops.sort();
                    format!("({} {})", ops[0], ops[1])
                }
                None if n == 0 => "0".to_owned(),
                None => format!(
                    "i{}",
                    (0..net.num_inputs())
                        .find(|&i| net.input_node(i) == n)
                        .unwrap()
                ),
            };
            memo.insert(n, s.clone());
            s
        };
        if l.is_compl() {
            format!("!{body}")
        } else {
            body
        }
    }
    go(net, l, &mut std::collections::BTreeMap::new())
}

/// All 256 rows of 8 inputs: input `i` is bit `i` of the row number.
fn all_rows() -> Vec<Vec<u64>> {
    (0..INPUTS)
        .map(|i| {
            (0..4_u64)
                .map(|w| (0..64_u64).fold(0, |acc, b| acc | ((((64 * w + b) >> i) & 1) << b)))
                .collect()
        })
        .collect()
}

/// A module of one tag that is one connected component and reads every input is one unit. The
/// module after the pass is the answer of the one `dc2_in` on the job of the unit (`run_largest_unit`,
/// outputs in the order of the unit: the lowest output slot first), as a network from the outputs
/// (`shape`: the node numbers differ), with two exact accounts of where it can differ:
///
/// - an answer gate hash-hits an old gate, and the cascade of a replacement merges gates that
///   became equal: each merge is counted (`Dc2Stats::cascade_merges`), and the session has at
///   most that many gates fewer than the answer (a merge of an old gate that the answer replaces
///   anyway frees nothing);
/// - an output whose new literal may read a changed output keeps its cone (`outputs_dead`, `outputs_loop_guarded`).
///
/// With neither, the shape is the answer exactly. The function is checked on all 256 rows. It is
/// not the whole-session `dc2_in` node for node (see the module doc of `dc2_units`).
#[test]
fn a_unit_is_the_dc2_of_its_own_job_exactly() {
    let (mut tested, mut exact, mut merged_runs, mut skipped_runs) = (0, 0, 0, 0);
    for seed in 0..80 {
        let mut rng = Rng(seed);
        let n = 30 + rng.below(70);
        let m = replicas(&[recipe(&mut rng, n)]);
        let before = m.net();
        let reads_all_inputs = (1..=INPUTS).all(|i| before.num_fanouts(i) > 0);
        let mut net = m.net();
        let st = par_dc2_in(&mut net, Dc2Params::default(), &Job::default()).unwrap();
        if st.units != 1 || !reads_all_inputs {
            continue;
        }
        let want = run_largest_unit(&before, Dc2Params::default()).unwrap();
        assert_eq!(st.retried, 0);
        let rows = all_rows();
        assert_eq!(
            simulate(&net, &rows),
            m.simulate(&rows),
            "function, seed {seed}"
        );
        let reference = aig_net(&want);
        tested += 1;
        if st.outputs_dead + st.outputs_loop_guarded > 0 {
            skipped_runs += 1;
            continue;
        }
        if st.cascade_merges == 0 {
            let (w, g) = (shape(&reference), shape(&net));
            if let Some(k) = w.iter().zip(&g).position(|(a, b)| a != b) {
                panic!("seed {seed} output {k}:\nwant {}\ngot  {}", w[k], g[k]);
            }
            exact += 1;
        } else {
            merged_runs += 1;
            // a merge of a gate that was going to die anyway (an old gate the answer replaces)
            // frees nothing, so the merges are an upper bound of the difference, not its value
            assert!(
                net.num_ands() <= reference.num_ands()
                    && reference.num_ands() - net.num_ands() <= st.cascade_merges,
                "seed {seed}: {} vs {} gates, {} merges",
                net.num_ands(),
                reference.num_ands(),
                st.cascade_merges
            );
        }
    }
    eprintln!(
        "one-unit modules {tested}: exact {exact}, merged {merged_runs}, skipped {skipped_runs}"
    );
    assert!(
        tested >= 10 && exact >= 5,
        "{tested} one-unit modules, {exact} exact"
    );
}

/// The unit computation alone: the answer of `dc2_in` on the job, made by the hashed creation of
/// the write back in a session that holds only the inputs, has exactly the shape of the scratch
/// session that `dc2_in` made. (The write into the session of the module is the test above.)
#[test]
fn the_answer_made_in_a_session_of_inputs_only_is_the_shape_of_dc2_on_the_job() {
    let mut tested = 0;
    for seed in 0..40 {
        let mut rng = Rng(300 + seed);
        let n = 30 + rng.below(70);
        let m = replicas(&[recipe(&mut rng, n)]);
        let answer = run_largest_unit(&m.net(), Dc2Params::default()).unwrap();
        if answer.ands.is_empty() || answer.inputs.len() != INPUTS as usize {
            continue; // the job reads fewer inputs than the module has
        }
        let scratch = aig_net(&answer);
        let mut fresh = Mod::new(INPUTS).net();
        let inputs: Vec<LocalLit> = (0..INPUTS).map(|i| LocalLit::new(1 + i, false)).collect();
        let outs = build_answer(&mut fresh, &inputs, &answer);
        let made: Vec<String> = outs.iter().map(|&l| cone(&fresh, l)).collect();
        assert_eq!(shape(&scratch), made, "seed {seed}");
        tested += 1;
    }
    assert!(tested >= 5, "{tested} jobs");
}

/// Units of different tags do not depend on each other: the gates after the pass are the sum of
/// the gates of each tag alone.
#[test]
fn tags_do_not_depend_on_each_other() {
    for seed in 0..16 {
        let mut rng = Rng(seed);
        let recipes: Vec<_> = (0..3)
            .map(|_| {
                let n = 40 + rng.below(60);
                recipe(&mut rng, n)
            })
            .collect();
        let mut sum = 0;
        for r in &recipes {
            let single = replicas(std::slice::from_ref(r));
            let before = single.net().num_ands();
            let (_, st, ands) = run_units(&single, 4);
            assert_eq!(st.retried, 0);
            assert!(ands <= before, "seed {seed}");
            sum += ands;
        }
        let m = replicas(&recipes);
        let (_, st, ands) = run_units(&m, 4);
        assert!(st.units >= 3, "seed {seed}: {st:?}");
        assert_eq!(ands, sum, "seed {seed}");
    }
}

#[test]
fn the_result_is_the_same_at_1_8_and_16_threads_and_the_function_is_kept() {
    for seed in 0..8 {
        let mut rng = Rng(100 + seed);
        let recipes: Vec<_> = (0..4)
            .map(|_| {
                let n = 30 + rng.below(60);
                recipe(&mut rng, n)
            })
            .collect();
        let m = replicas(&recipes);
        let (a1, s1, _) = run_units(&m, 1);
        for threads in [8, 16] {
            let (a, s, _) = run_units(&m, threads);
            assert_eq!(a, a1, "seed {seed} at {threads}");
            assert_eq!(s.units, s1.units);
        }
        let rows: Vec<Vec<u64>> = (0..INPUTS)
            .map(|_| vec![rng.next() << 20 ^ rng.next(), rng.next() << 7 ^ rng.next()])
            .collect();
        let before = m.simulate(&rows);
        let mut net = m.net();
        par_dc2_in(&mut net, Dc2Params::default(), &Job::default()).unwrap();
        assert_eq!(simulate(&net, &rows), before, "seed {seed}");
    }
}

/// Gates of different tags that read each other: units are cut at the tag borders and the
/// function is kept.
#[test]
fn tags_that_read_each_other_keep_their_function() {
    for seed in 0..8 {
        let mut rng = Rng(500 + seed);
        let mut m = Mod::new(INPUTS);
        let mut lits: Vec<LocalLit> = (0..INPUTS).map(|i| m.input(i)).collect();
        for _ in 0..150 {
            let n = lits.len();
            let (a, b) = (
                lits[rng.below(n)].not_if(rng.below(2) == 1),
                lits[rng.below(n)].not_if(rng.below(2) == 1),
            );
            let tag = rng.below(4) as u32;
            lits.push(m.and_tagged(a, b, tag));
        }
        for l in lits.iter().skip(INPUTS as usize + 120) {
            m.add_output(*l);
        }
        let rows: Vec<Vec<u64>> = (0..INPUTS)
            .map(|_| vec![rng.next() << 20 ^ rng.next()])
            .collect();
        let before = m.simulate(&rows);
        let mut net = m.net();
        let st = par_dc2_in(&mut net, Dc2Params::default(), &Job::default()).unwrap();
        assert!(st.units >= 1);
        assert_eq!(simulate(&net, &rows), before, "seed {seed}");
    }
}

#[test]
fn a_unit_never_holds_two_tags() {
    // a tag-1 gate under a tag-2 gate that repeats it: no unit sees both
    let mut m = Mod::new(2);
    let (a, b) = (m.input(0), m.input(1));
    let g1 = m.and_tagged(a, b, 1);
    let g2 = m.and_tagged(g1, a, 2);
    m.add_output(g2);
    let mut net = m.net();
    let st = par_dc2_in(&mut net, Dc2Params::default(), &Job::default()).unwrap();
    assert_eq!(st.units, 2);
    assert_eq!(net.num_ands(), 2);
}

/// Chunks of a few units each: the answers of a chunk are written before the next is cut out, and
/// the result is the same at 1, 8 and 16 threads and keeps the function.
#[test]
fn small_chunks_give_the_same_network_at_every_thread_count() {
    for seed in 0..6 {
        let mut rng = Rng(900 + seed);
        let recipes: Vec<_> = (0..5)
            .map(|_| {
                let n = 30 + rng.below(40);
                recipe(&mut rng, n)
            })
            .collect();
        let m = replicas(&recipes);
        let rows: Vec<Vec<u64>> = (0..INPUTS)
            .map(|_| vec![rng.next() << 20 ^ rng.next()])
            .collect();
        let before = m.simulate(&rows);
        let run = |threads: usize| {
            run_at(threads, || {
                let mut net = m.net();
                let st = par_dc2_with(&mut net, Dc2Params::default(), &Job::default(), 60).unwrap();
                assert!(st.chunks > 1, "{st:?}");
                assert_eq!(simulate(&net, &rows), before);
                exact(&net)
            })
            .unwrap()
        };
        let a1 = run(1);
        assert_eq!(run(8), a1, "seed {seed}");
        assert_eq!(run(16), a1, "seed {seed}");
    }
}

/// The answers are written in unit order: the ids that the gates get (the literals of the output
/// slots) are the same at any thread count; the fault writes the small units first and the ids
/// differ.
#[test]
fn the_answers_are_written_in_unit_order_and_not_in_completion_order() {
    let mut rng = Rng(77);
    let recipes: Vec<_> = (0..4)
        .map(|k| recipe(&mut rng, 20 + 25 * (3 - k)))
        .collect();
    let m = replicas(&recipes);
    let outs = |threads: usize, fault: bool| {
        run_at(threads, || {
            let mut net = m.net();
            net.aux_mut().faults.dc2_units_completion_order = fault;
            par_dc2_in(&mut net, Dc2Params::default(), &Job::default()).unwrap();
            (0..net.num_outputs())
                .map(|k| net.output(k).raw())
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    let want = outs(1, false);
    assert_eq!(outs(8, false), want);
    assert_eq!(outs(16, false), want);
    assert_ne!(
        outs(1, true),
        want,
        "the fault writes the small units first"
    );
}
