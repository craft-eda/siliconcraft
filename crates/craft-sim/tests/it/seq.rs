//! The sequential layer: registers, stimulus and runs.

use craft_kernel::run_at;
use craft_sim::{
    Counter, Edge, Flow, Init, Input, Role, Schedule, Seq, SeqBuilder, Source, Stimulus, Tick,
    keyed_row, keyed_word, mix, run, words_for,
};

/// A random model of `ni` inputs, `nr` registers and `ng` gates, and the scalar description
/// (`(op, a, b, c)` with operands as `node << 1 | inv`) that the reference evaluates. Nodes are
/// the inputs, the registers, then the gates.
struct Model {
    seq: Seq,
    gates: Vec<(u8, usize, usize, usize)>,
    next: Vec<usize>,
    ni: usize,
    nr: usize,
}

fn model(seed: u64, ni: usize, nr: usize, ng: usize) -> Model {
    let rnd = |k: u64| mix(seed ^ mix(k));
    let inputs: Vec<Input> = (0..ni)
        .map(|i| Input {
            key: i as u64,
            role: Role::Free,
        })
        .collect();
    let regs: Vec<(u64, Init)> = (0..nr)
        .map(|r| {
            let init = [Init::Zero, Init::One, Init::Free][(rnd(1000 + r as u64) % 3) as usize];
            (r as u64, init)
        })
        .collect();
    let mut b = SeqBuilder::new(inputs, regs, ni + nr + ng + 1).unwrap();
    let mut edges: Vec<Edge> = (0..ni).map(|i| b.input(i)).collect();
    edges.extend((0..nr).map(|r| b.reg(r)));
    let pick = |k: u64, n: usize| {
        let x = rnd(k);
        ((x >> 8) as usize % n) << 1 | (x & 1) as usize
    };
    let edge = |edges: &[Edge], o: usize| {
        let e = edges[o >> 1];
        Edge::new(e.id(), (o & 1) == 1)
    };
    let mut gates = Vec::new();
    for g in 0..ng {
        let n = edges.len();
        let (op, x, y, z) = (
            (rnd(2000 + g as u64) % 3) as u8,
            pick(3000 + g as u64, n),
            pick(4000 + g as u64, n),
            pick(5000 + g as u64, n),
        );
        let e = match op {
            0 => b.and(edge(&edges, x), edge(&edges, y)),
            1 => b.xor(edge(&edges, x), edge(&edges, y)),
            _ => b.mux(edge(&edges, x), edge(&edges, y), edge(&edges, z)),
        }
        .unwrap();
        edges.push(e);
        gates.push((op, x, y, z));
    }
    let next: Vec<usize> = (0..nr)
        .map(|r| pick(6000 + r as u64, edges.len()))
        .collect();
    let nexte: Vec<Edge> = next.iter().map(|&o| edge(&edges, o)).collect();
    Model {
        seq: b.finish(&nexte),
        gates,
        next,
        ni,
        nr,
    }
}

/// The scalar run of one lane: per step, the values of all nodes.
fn reference(m: &Model, init: &[bool], steps: &[Vec<bool>]) -> Vec<Vec<bool>> {
    let mut state = init.to_vec();
    let mut out = Vec::new();
    for inputs in steps {
        let mut v: Vec<bool> = inputs.clone();
        v.extend(&state);
        let val = |v: &[bool], o: usize| v[o >> 1] ^ (o & 1 == 1);
        for &(op, a, b, c) in &m.gates {
            let x = match op {
                0 => val(&v, a) & val(&v, b),
                1 => val(&v, a) ^ val(&v, b),
                _ => {
                    if val(&v, a) {
                        val(&v, b)
                    } else {
                        val(&v, c)
                    }
                }
            };
            v.push(x);
        }
        state = m.next.iter().map(|&o| val(&v, o)).collect();
        out.push(v);
    }
    out
}

fn collect(
    m: &Model,
    stim: &Stimulus<Counter>,
    words: usize,
    batch: usize,
    steps: usize,
) -> Vec<u64> {
    // Per (word, step, node) in that order, independent of the batch.
    let nodes = m.ni + m.nr + m.gates.len();
    let mut out = vec![0u64; words * steps * nodes];
    let sched = Schedule {
        steps,
        sample_from: 0,
    };
    run(&m.seq, stim, sched, words, batch, |t| {
        if let Tick::Step {
            step,
            first_word,
            values,
        } = t
        {
            for w in 0..values.words() {
                for n in 0..nodes {
                    let id = if n < m.ni + m.nr { n } else { n + 1 };
                    let slot = m.seq.graph().slot(craft_sim::Id::of_slot(id));
                    out[((first_word + w) * steps + step) * nodes + n] = values.row(slot)[w];
                }
            }
        }
        Flow::Go
    })
    .unwrap();
    out
}

#[test]
fn keyed_word_is_the_stream_of_keyed_row() {
    let mut row = [0u64; 5];
    keyed_row(9, 4, &mut row);
    for (t, w) in row.iter().enumerate() {
        assert_eq!(*w, keyed_word(9, 4, t as u64));
    }
    // The reference generator: state steps by the golden constant before each output.
    let mut state = mix(9 ^ mix(4));
    for w in row {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        assert_eq!(w, mix(state));
    }
    assert_eq!(mix(0x9E37_79B9_7F4A_7C15), 0xE220_A839_7B1D_CDAF);
}

#[test]
fn a_run_matches_the_scalar_reference_in_every_lane() {
    for case in 0..6u64 {
        let m = model(case, 4, 6, 40);
        let stim = Stimulus::new(Counter::new(vec![11, 12, 13]));
        let steps = 7;
        let got = collect(&m, &stim, 3, 3, steps);
        let nodes = m.ni + m.nr + m.gates.len();
        for w in 0..3 {
            for lane in [0u32, 5, 63] {
                let bits = stim.lane_bits(&m.seq, w, lane, steps);
                let want = reference(&m, &bits.init, &bits.steps);
                for t in 0..steps {
                    for n in 0..nodes {
                        let g = got[(w * steps + t) * nodes + n] >> lane & 1 == 1;
                        assert_eq!(g, want[t][n], "case {case} w{w} lane {lane} t{t} n{n}");
                    }
                }
            }
        }
    }
}

#[test]
fn values_are_the_same_at_any_thread_count_and_batch() {
    let m = model(77, 8, 40, 400);
    let stim = Stimulus::new(Counter::new((0..5).map(|r| 100 + r).collect()));
    let want = collect(&m, &stim, 5, 5, 6);
    for threads in [1, 4, 16] {
        for batch in [1, 2, 5] {
            let got = run_at(threads, || collect(&m, &stim, 5, batch, 6)).unwrap();
            assert_eq!(got, want, "threads {threads} batch {batch}");
        }
    }
}

#[test]
fn a_sink_can_stop_the_run_and_sees_the_batch_ends() {
    let m = model(3, 2, 3, 10);
    let stim = Stimulus::new(Counter::new(vec![1, 2, 3, 4]));
    let sched = Schedule {
        steps: 4,
        sample_from: 1,
    };
    let (mut steps, mut ends) = (Vec::new(), Vec::new());
    let r = run(&m.seq, &stim, sched, 4, 2, |t| {
        match t {
            Tick::Step {
                step, first_word, ..
            } => steps.push((first_word, step)),
            Tick::End { first_word, words } => ends.push((first_word, words)),
        }
        Flow::Go
    })
    .unwrap();
    assert_eq!(r, Flow::Go);
    assert_eq!(steps, [(0, 1), (0, 2), (0, 3), (2, 1), (2, 2), (2, 3)]);
    assert_eq!(ends, [(0, 2), (2, 2)]);
    let mut seen = 0;
    let r = run(&m.seq, &stim, sched, 4, 2, |t| {
        if matches!(t, Tick::End { .. }) {
            seen += 1;
            Flow::Stop
        } else {
            Flow::Go
        }
    })
    .unwrap();
    assert_eq!((r, seen), (Flow::Stop, 1));
}

#[test]
fn reset_inputs_are_active_then_inactive_except_in_the_minority_lanes() {
    let mut stim = Stimulus::new(Counter::new(vec![5]));
    stim.reset_steps = 2;
    stim.minority = 0xF0;
    let low = Role::Reset { active: false };
    let high = Role::Reset { active: true };
    assert_eq!(stim.input(low, 0, 0, 0), 0);
    assert_eq!(stim.input(high, 0, 1, 0), !0);
    let rand = keyed_word(5, 0, 2);
    // Active low: inactive is 1, the minority lanes keep the random value.
    assert_eq!(stim.input(low, 0, 2, 0), !0xF0 | (rand & 0xF0));
    assert_eq!(stim.input(high, 0, 2, 0), rand & 0xF0);
    assert_eq!(stim.input(Role::Free, 0, 2, 0), rand);
    stim.minority = 0;
    assert_eq!(stim.input(low, 0, 5, 0), !0);
    assert_eq!(stim.input(high, 0, 5, 0), 0);
}

#[test]
fn a_row_of_the_counter_is_the_words_asked_one_by_one() {
    let c = Counter::new((0..6).map(|r| 40 + r).collect());
    for key in [0u64, 3, u64::MAX] {
        for step in [0usize, 1, 9] {
            let mut row = [0u64; 4];
            c.input_row(key, step, 2, &mut row);
            let one: Vec<u64> = (2..6).map(|w| c.input(key, step, w)).collect();
            assert_eq!(row.to_vec(), one);
            assert_eq!(row[0], keyed_word(42, key, step as u64));
        }
    }
    assert_ne!(c.init(3, 1), c.input(3, 0, 1));
}

/// Inputs and registers beyond one chunk of rows (so that the fill and the copy have chunks that
/// start above 0) and levels wider than one task, at several thread counts and batch sizes.
#[test]
fn a_model_beyond_one_chunk_and_one_task_is_the_same_at_any_thread_count() {
    let m = model(5, 700, 900, 6000);
    let stim = Stimulus::new(Counter::new((0..5).map(|r| 7 + r).collect()));
    let want = collect(&m, &stim, 5, 5, 3);
    // The scalar reference on a few lanes, with a chunk start above 0 among the registers.
    let nodes = m.ni + m.nr + m.gates.len();
    for (w, lane) in [(0usize, 0u32), (3, 41)] {
        let bits = stim.lane_bits(&m.seq, w, lane, 3);
        let r = reference(&m, &bits.init, &bits.steps);
        for t in 0..3 {
            for n in (0..nodes).step_by(37) {
                assert_eq!(
                    want[(w * 3 + t) * nodes + n] >> lane & 1 == 1,
                    r[t][n],
                    "w{w} t{t} n{n}"
                );
            }
        }
    }
    for threads in [1, 4, 16] {
        for batch in [1, 2, 5] {
            let got = run_at(threads, || collect(&m, &stim, 5, batch, 3)).unwrap();
            assert!(got == want, "threads {threads} batch {batch}");
        }
    }
}

#[test]
fn the_batch_follows_the_budget() {
    assert_eq!(words_for(1000, 100, 1 << 20), 100);
    assert_eq!(words_for(1000, 100, 8000 * 4), 4);
    assert_eq!(words_for(1 << 30, 100, 1 << 20), 1);
    assert_eq!(words_for(10, 0, 1 << 20), 1);
}

/// The model of `m` again, on `Seq::levelled` from its scalar description.
fn levelled_of(m: &Model) -> (Seq, Vec<u32>) {
    let (ni, nr) = (m.ni, m.nr);
    let zero = ni + nr;
    let edge = |o: usize| {
        let at = if o >> 1 < zero { o >> 1 } else { (o >> 1) + 1 };
        Edge::new(craft_sim::Id::of_slot(at), o & 1 == 1)
    };
    let spec = |i: usize| match i.cmp(&zero) {
        std::cmp::Ordering::Less => craft_sim::Spec::Input,
        std::cmp::Ordering::Equal => craft_sim::Spec::Zero,
        std::cmp::Ordering::Greater => {
            let (op, a, b, c) = m.gates[i - zero - 1];
            match op {
                0 => craft_sim::Spec::And(edge(a), edge(b)),
                1 => craft_sim::Spec::Xor(edge(a), edge(b)),
                _ => craft_sim::Spec::Mux(edge(a), edge(b), edge(c)),
            }
        }
    };
    let inputs = m.seq.inputs().to_vec();
    let regs: Vec<(u64, Init)> = m.seq.regs().iter().map(|r| (r.key, r.init)).collect();
    let next: Vec<Edge> = m.next.iter().map(|&o| edge(o)).collect();
    let specs: Vec<craft_sim::Spec> = (0..zero + 1 + m.gates.len()).map(spec).collect();
    Seq::levelled(&specs, inputs, &regs, &next).unwrap()
}

#[test]
fn a_levelled_model_has_the_rows_of_the_built_model() {
    // Several levels, 20000 gates: more than one chunk of the placed fill.
    for (seed, ni, nr, ng) in [(1u64, 4, 3, 40), (2, 8, 12, 300), (3, 16, 40, 20_000)] {
        let m = model(seed, ni, nr, ng);
        let (lv, slot) = levelled_of(&m);
        assert_eq!(lv.graph().len(), m.seq.graph().len());
        assert_eq!(lv.regs().len(), nr);
        let words = 2;
        let run_values = |s: &Seq| {
            let mut values = craft_sim::Values::new(s.graph(), words).unwrap();
            let mut state = vec![0u64; nr * words];
            s.init_state(&mut state, |r, w| mix(7 ^ (r * 31 + w) as u64));
            for step in 0..4u64 {
                s.step(&mut values, &mut state, |i, row| {
                    for (w, x) in row.iter_mut().enumerate() {
                        *x = mix(step << 20 ^ (i * 17 + w) as u64);
                    }
                });
            }
            (values, state)
        };
        let (a, sa) = run_values(&m.seq);
        let (b, sb) = run_values(&lv);
        assert_eq!(sa, sb, "state after 4 steps, seed {seed}");
        for n in 0..zero_plus(&m) {
            let sa = m.seq.graph().slot(craft_sim::Id::of_slot(n));
            let sb = slot[n] as usize;
            assert_eq!(sb, sa, "same slot of node {n}, seed {seed}");
            assert_eq!(a.row(sa), b.row(sb), "node {n}, seed {seed}");
        }
    }
}

fn zero_plus(m: &Model) -> usize {
    m.ni + m.nr + 1 + m.gates.len()
}

#[test]
fn a_levelled_model_refuses_nodes_that_do_not_start_with_the_inputs() {
    // Node 1 is declared an input but is a gate on level 1: its slot is behind the zero row.
    let z = Edge::new(craft_sim::Id::of_slot(0), false);
    let spec = |i: usize| match i {
        0 => craft_sim::Spec::Input,
        1 => craft_sim::Spec::And(z, z),
        _ => craft_sim::Spec::Zero,
    };
    let input = Input {
        key: 0,
        role: Role::Free,
    };
    let specs: Vec<craft_sim::Spec> = (0..3).map(spec).collect();
    let r = Seq::levelled(&specs, vec![input, input], &[], &[]);
    assert!(
        matches!(r, Err(craft_sim::BuildError::NotBefore(0))),
        "{r:?}"
    );
}
