//! The use index: the edit through the index gives the module of the plain edit, whatever the
//! number of parts of the scan.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use crate::ir::UseIndex;
use crate::*;

/// A small deterministic generator, so that a failing case repeats.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap() % n
    }
}

/// A random module of `gates` gates, a flop and ports that read gates, and the independent
/// pairs that replace every third gate by an input or an earlier gate that is not replaced.
/// The last gate reads a replaced gate, so a scan that misses the last rows is seen.
fn module(seed: u64, gates: usize) -> (BitIr, Vec<(Lit, Lit)>) {
    let mut g = Lcg(seed);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins: Vec<Lit> = (0..5).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let mut pool = ins.clone();
    let mut made: Vec<Lit> = Vec::new();
    for _ in 0..gates {
        let x = pool[g.below(pool.len())];
        let y = pool[g.below(pool.len())];
        let x = if g.below(2) == 1 { x.not() } else { x };
        let y = if g.below(2) == 1 { y.not() } else { y };
        let l = if g.below(2) == 1 {
            ir.xor(m, x, y, None).unwrap()
        } else {
            ir.and(m, x, y, None).unwrap()
        };
        pool.push(l);
        made.push(l);
    }
    let olds: Vec<usize> = (0..made.len()).step_by(3).collect();
    let victim = made[olds[olds.len() - 1]];
    let last = ir.and(m, victim, ins[0], None).unwrap();
    for k in 0..6 {
        let l = made[g.below(made.len())];
        ir.add_output(m, "o", k, l).unwrap();
    }
    ir.add_output(m, "last", 0, last).unwrap();
    let (seq, _) = ir
        .dff(
            m,
            DffSpec {
                clk,
                d: Lit::FALSE,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "q",
            None,
        )
        .unwrap();
    ir.set_seq_data(seq, victim).unwrap();
    let mut pairs = Vec::new();
    for &k in &olds {
        // An earlier node cannot read the old gate, so no loop; it is not an old gate itself.
        let cands: Vec<Lit> = ins
            .iter()
            .copied()
            .chain(
                made[..k]
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| j % 3 != 0)
                    .map(|(_, l)| *l),
            )
            .collect();
        let new = cands[g.below(cands.len())];
        let new = if g.below(2) == 1 { new.not() } else { new };
        pairs.push((made[k], new));
    }
    (ir, pairs)
}

#[test]
fn the_edit_through_the_index_equals_the_plain_edit_at_any_number_of_scan_parts() {
    for seed in 1..6 {
        let (ir, pairs) = module(seed, 60 + 7 * usize::try_from(seed).unwrap());
        let mut plain = ir.clone();
        let want = plain.replace_uses_many(&pairs).unwrap();
        assert!(want > 3, "seed {seed}: the pairs must have readers");
        for parts in [1, 2, 7, 32, 1000] {
            let mut ix = ir.clone();
            let mut idx = UseIndex::new(pairs.iter().map(|p| p.0.node()));
            for p in 0..parts {
                let h = idx.scan_part(&ix, p, parts);
                idx.absorb(h);
            }
            let got = ix.replace_uses_many_indexed(&mut idx, &pairs).unwrap();
            assert_eq!(got, want, "seed {seed}, {parts} parts: uses redirected");
            assert!(ix.content_eq(&plain), "seed {seed}, {parts} parts");
        }
    }
}

#[test]
fn an_old_node_the_index_does_not_track_is_bit0101_and_nothing_changes() {
    let (ir, pairs) = module(9, 30);
    let mut ix = ir.clone();
    let mut idx = UseIndex::new(pairs.iter().skip(1).map(|p| p.0.node()));
    let h = idx.scan_part(&ix, 0, 1);
    idx.absorb(h);
    let e = ix.replace_uses_many_indexed(&mut idx, &pairs).unwrap_err();
    assert_eq!(e.code().as_str(), "BIT0101");
    assert!(ix.content_eq(&ir));
}
