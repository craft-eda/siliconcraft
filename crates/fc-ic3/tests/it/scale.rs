//! Work that grows with the system.

use fc_ts::{Lit, Outcome, TsBuilder};

use crate::common::{cfg, run};
use fc_ic3::{Config, Limits};

#[test]
fn a_chain_of_lemmas_as_long_as_the_frame_needs_no_deep_stack() {
    // `n` registers in a chain from a register that stays 0: "register i is 0" needs "register
    // i - 1 is 0", so the move to the infinite frame follows the chain to its end. The counter
    // beside it (to 9, bad at 12) needs more frames, so the lemmas of the chain get
    // there. A call for each lemma of the chain does not fit in the stack of the thread.
    let n = 1500;
    let mut b = TsBuilder::new(0, n + 4);
    let chain: Vec<Lit> = (0..n).map(|i| b.reg(i)).collect();
    let bits: Vec<Lit> = (n..n + 4).map(|i| b.reg(i)).collect();
    b.set_next(0, chain[0]);
    for i in 1..n {
        b.set_next(i, chain[i as usize - 1]);
    }
    let equals = |b: &mut TsBuilder, k: u32| {
        bits.iter()
            .enumerate()
            .fold(Lit::TRUE, |a, (i, &x)| b.and(a, x.not_if(k >> i & 1 == 0)))
    };
    let top = equals(&mut b, 9);
    let mut carry = !top;
    for (i, &x) in bits.iter().enumerate() {
        let next = b.xor(x, carry);
        b.set_next(n + i as u32, next);
        carry = b.and(x, carry);
    }
    let mut bad = equals(&mut b, 12);
    for &r in &chain {
        bad = b.or(bad, r);
    }
    b.safety(bad);
    let ts = b.build().unwrap();
    let c = Config {
        self_check: false,
        limits: Limits::default(),
        ..cfg()
    };
    let (out, r) = std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(move || run(&ts, &c).unwrap())
        .unwrap()
        .join()
        .unwrap();
    assert!(matches!(out, Outcome::Holds(_)), "{out:?}");
    assert!(r.frames > 2, "{r:?}");
}

/// A counter that saturates at `sat`, moved by the parity of `width` inputs, and bad at `bad`
/// or when a register of a chain of `chain` registers, which stays 0, is 1.
fn wide_counter(bits: u32, sat: u32, bad: u32, width: u32, chain: u32) -> fc_ts::Ts {
    let mut b = TsBuilder::new(width, bits + chain);
    let regs: Vec<Lit> = (0..bits).map(|i| b.reg(i)).collect();
    let links: Vec<Lit> = (0..chain).map(|i| b.reg(bits + i)).collect();
    if chain > 0 {
        b.set_next(bits, links[0]);
    }
    for i in 1..chain {
        b.set_next(bits + i, links[i as usize - 1]);
    }
    let mut en = Lit::FALSE;
    for i in 0..width {
        let x = b.input(i);
        en = b.xor(en, x);
    }
    let equals = |b: &mut TsBuilder, k: u32| {
        regs.iter()
            .enumerate()
            .fold(Lit::TRUE, |a, (i, &x)| b.and(a, x.not_if(k >> i & 1 == 0)))
    };
    let at_sat = equals(&mut b, sat);
    let mut carry = b.and(en, !at_sat);
    for (i, &x) in regs.iter().enumerate() {
        let next = b.xor(x, carry);
        b.set_next(i as u32, next);
        carry = b.and(x, carry);
    }
    let mut bad = equals(&mut b, bad);
    for &r in &links {
        bad = b.or(bad, r);
    }
    b.safety(bad);
    b.build().unwrap()
}

fn run_ic3(ts: &fc_ts::Ts) -> fc_ic3::Ic3<sc_sat::BatSolver> {
    let c = Config {
        self_check: false,
        limits: Limits::default(),
        ..crate::common::bat()
    };
    let mut ic3 =
        fc_ic3::Ic3::new(ts, &c, sc_sat::BatSolver::new, &sc_kernel::Job::default()).unwrap();
    assert!(matches!(ic3.check().unwrap(), Outcome::Holds(_)));
    ic3
}

#[test]
fn an_obligation_keeps_the_inputs_as_bits() {
    // 2048 inputs are 32 words as bits, 1024 words as literals of four bytes.
    let st = run_ic3(&wide_counter(10, 600, 700, 2048, 0)).po_stats();
    assert!(st.allocated >= 100, "{st:?}");
    assert!(st.live >= 1 && st.live <= st.peak_live, "{st:?}");
    assert!(st.peak_words >= st.words, "{st:?}");
    assert!(st.peak_words <= st.allocated * 100, "{st:?}");
}

#[test]
fn the_obligations_that_nothing_holds_are_freed() {
    // The chain of 1500 registers gives 1500 obligations, each over 64 inputs. Its lemmas all
    // move to the infinite frame, and the obligations with them: at the end a handful is left.
    let st = run_ic3(&wide_counter(4, 9, 12, 64, 1500)).po_stats();
    assert!(st.allocated >= 1500, "{st:?}");
    assert!(st.live <= 20, "{st:?}");
    assert!(st.words <= 20 * 40, "{st:?}");
    assert!(st.peak_live >= 1000, "{st:?}");
}

#[test]
fn the_obligations_of_a_refused_abstract_path_are_freed() {
    // Each of the 60 refinements drops the queue and the obligations that the lemmas hold.
    let mut b = TsBuilder::new(1, 60);
    let head = b.input(0);
    b.set_next(0, head);
    for i in 1..60 {
        let before = b.reg(i - 1);
        b.set_next(i, before);
    }
    b.assume(!head);
    let last = b.reg(59);
    b.safety(last);
    let c = Config {
        abs_trans: true,
        ..cfg()
    };
    let job = sc_kernel::Job::default();
    let mut ic3 = fc_ic3::Ic3::new(&b.build().unwrap(), &c, sc_sat::BatSolver::new, &job).unwrap();
    assert!(matches!(ic3.check().unwrap(), Outcome::Holds(_)));
    let st = ic3.po_stats();
    assert!(st.allocated > 1000, "{st:?}");
    assert!(st.peak_live <= 120, "{st:?}");
}

/// A counter (5 bits, saturates at 22, bad at 30) moved by input 0, with a register `g` beside
/// it: the bad literal is combined by AND with `g | !g` (true whatever `g` is, so no state needs it), and
/// `g` takes the root of a tree of gates over `inputs` inputs. The cone of the property holds
/// the tree as the next-state logic of `g`.
fn counter_with_wide_register(inputs: u32) -> fc_ts::Ts {
    let mut b = TsBuilder::new(inputs, 6);
    let c: Vec<Lit> = (0..5).map(|i| b.reg(i)).collect();
    let g = b.reg(5);
    let mut pending: Vec<Lit> = (0..inputs).map(|i| b.input(i)).collect();
    let en = pending[0];
    let mut state = 1u64;
    let mut pick = |n: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize % n
    };
    while pending.len() > 1 {
        let x = pending.swap_remove(pick(pending.len()));
        let y = pending.swap_remove(pick(pending.len()));
        let e = match pick(3) {
            0 => b.and(x, y),
            1 => b.or(x, !y),
            _ => b.xor(x, y),
        };
        pending.push(e);
    }
    b.set_next(5, pending[0]);
    let equals = |b: &mut TsBuilder, k: u32| {
        c.iter()
            .enumerate()
            .fold(Lit::TRUE, |a, (i, &y)| b.and(a, y.not_if(k >> i & 1 == 0)))
    };
    let at = equals(&mut b, 22);
    let mut carry = b.and(en, !at);
    for (i, &y) in c.iter().enumerate() {
        let n = b.xor(y, carry);
        b.set_next(i as u32, n);
        carry = b.and(y, carry);
    }
    let always = b.or(g, !g);
    let at_bad = equals(&mut b, 30);
    let bad = b.and(at_bad, always);
    b.safety(bad);
    b.build().unwrap()
}

#[test]
fn a_solver_loads_the_gates_that_a_query_reads() {
    let ts = counter_with_wide_register(1000);
    let ic3 = run_ic3(&ts);
    let (loaded, whole) = ic3.frame_gates();
    println!("{loaded} of {whole}");
    assert!(whole > 20 * 1700, "{loaded} of {whole}");
    assert!(loaded * 5 < whole, "{loaded} of {whole}");
}
