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
        ..cfg()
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
