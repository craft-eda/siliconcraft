//! The memory that the solvers of the frames use, for a system with a wide cone: `cargo run
//! -p fc-ic3 --example memory -- <inputs> <frames>`. A random tree of AND, OR and XOR gates
//! combines the inputs.
//!
//! The counter (5 bits, saturates at 22, bad at 30) needs about 24 frames. Its bad literal is
//! and-ed with `g | !g` for a register `g` that takes the root of the tree of gates: a lifted
//! state needs no input, and the cone of the property holds all of the tree as the next-state
//! logic of `g`. The memory is the resident size of the
//! process, in words of eight bytes.

#![allow(
    clippy::unwrap_used,
    clippy::unnecessary_cast,
    clippy::unreadable_literal,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::match_wildcard_for_single_variants,
    reason = "a tool for hand use: a failure ends it"
)]

mod heap;

use fc_ic3::{Config, Ic3, Limits};
use fc_ts::{Lit, TsBuilder};
use sc_kernel::Job;
use sc_sat::BatSolver;

/// A field of `/proc/self/status` in kilobytes.
fn status_kb(field: &str) -> usize {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix(field))
        .and_then(|l| {
            l.trim_start_matches(':')
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }
}

fn main() {
    heap::ALLOC.start();
    let unit = heap::unit();
    let a: Vec<usize> = std::env::args()
        .skip(1)
        .map(|s| s.parse().unwrap())
        .collect();
    let (inputs, frames) = (a[0], a[1]);
    let bits = 5;
    let mut b = TsBuilder::new(inputs as u32, bits + 1);
    let c: Vec<Lit> = (0..bits).map(|i| b.reg(i as u32)).collect();
    let g = b.reg(bits as u32);
    let mut pending: Vec<Lit> = (0..inputs).map(|i| b.input(i as u32)).collect();
    let en = pending[0];
    let mut rng = Lcg(1);
    // A random tree over the inputs: each gate combines two of what is pending.
    while pending.len() > 1 {
        let x = pending.swap_remove(rng.next(pending.len()));
        let y = pending.swap_remove(rng.next(pending.len()));
        let x = x.not_if(rng.next(2) == 0);
        let e = match rng.next(3) {
            0 => b.and(x, y),
            1 => b.or(x, y),
            _ => b.xor(x, y),
        };
        pending.push(e);
    }
    b.set_next(bits as u32, pending[0]);
    let eq = |b: &mut TsBuilder, v: u32| {
        c.iter().enumerate().fold(Lit::TRUE, |acc, (j, &x)| {
            b.and(acc, x.not_if(v >> j & 1 == 0))
        })
    };
    let at = eq(&mut b, 22);
    let mut carry = b.and(en, !at);
    for (j, &y) in c.iter().enumerate() {
        let n = b.xor(y, carry);
        b.set_next(j as u32, n);
        carry = b.and(y, carry);
    }
    let always = b.or(g, !g);
    let at_bad = eq(&mut b, 30);
    let bad = b.and(at_bad, always);
    b.safety(bad);
    let ts = b.build().unwrap();
    let base = status_kb("VmRSS") * 128;
    let cfg = Config {
        limits: Limits {
            max_frames: Some(frames),
            ..Limits::default()
        },
        ..Config::default()
    };
    let mut ic3 = Ic3::new(&ts, &cfg, BatSolver::new, &Job::default()).unwrap();
    let after_new = status_kb("VmRSS") * 128 - base;
    let out = ic3.check().unwrap();
    let used = status_kb("VmRSS") * 128 - base;
    let rep = ic3.report();
    let (loaded, whole) = ic3.frame_gates();
    let peak_live = heap::ALLOC.peak();
    println!(
        "inputs {inputs} ands {} frames_built {} queries {} | new {} words (3 solvers), end {} words, peak {} words, per frame {} words | gates loaded {loaded} of {whole} | {}",
        ts.num_ands(),
        rep.frames,
        rep.queries,
        after_new,
        used,
        status_kb("VmHWM") * 128 - base,
        (used - after_new) / rep.frames.max(1),
        match out {
            fc_ts::Outcome::Unknown { .. } => "unknown",
            fc_ts::Outcome::Holds(_) => "holds",
            _ => "fails",
        },
    );
    println!("allocator peak {} words", peak_live / 8);
    heap::table(&ic3.into_heap_parts(&heap::live), &unit);
}
