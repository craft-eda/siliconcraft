//! The sequential layer: registers, stimulus and runs.

use sc_kernel::run_at;
use sc_sim::{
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
    let mut b = SeqBuilder::new(inputs, regs).unwrap();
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
                    let slot = m.seq.graph().slot(sc_sim::Id::of_slot(id));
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
fn the_words_of_a_run_come_from_the_source_by_key_not_by_position() {
    let a = Counter::new(vec![7, 8]);
    assert_eq!(a.input(3, 2, 1), keyed_word(8, 3, 2));
    assert_ne!(a.init(3, 1), a.input(3, 0, 1));
}

#[test]
fn the_batch_follows_the_budget() {
    assert_eq!(words_for(1000, 100, 1 << 20), 100);
    assert_eq!(words_for(1000, 100, 8000 * 4), 4);
    assert_eq!(words_for(1 << 30, 100, 1 << 20), 1);
    assert_eq!(words_for(10, 0, 1 << 20), 1);
}
