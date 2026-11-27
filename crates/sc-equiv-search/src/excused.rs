//! Equalities excused by a register literal: candidates `!g | a == b`
//! ([`Candidate::EqualWhen`]).
//!
//! Two register bits without a reset that are loaded together under a valid bit, such as the
//! replicated instruction registers `instr_rdata_id_o` and `instr_rdata_alu_id_o` of ibex,
//! start at their own free values. They are equal once a load has written both, and the
//! valid bit `g` is 0 until then, so `!g | a == b` is inductive while `a == b` is false after
//! reset and no `Equal` candidate proposes it. Random simulation from reset rarely completes
//! the load (on ibex-small `instr_valid_id_q` is 1 in 944 of 61,440 sampled lanes), so the
//! two bits disagree in most lanes of every step; the search therefore starts from the
//! guards, not from the pairs.
//!
//! It uses the same random simulation as [`crate::signature`] (same rounds, steps and seed) three
//! more times:
//!
//! 1. Roles. A free-start bit is a register value latch (name table) whose value in step 1,
//!    after the reset step, is not the same in every lane: the reset did not set it. A guard is
//!    a register value latch that is 0 in every lane of step 1 (the reset clears it) and 1 in
//!    at least [`MIN_GUARD_LANES`] sampled lanes. The guards are taken most often 1 first
//!    (then name table order), at most [`MAX_GUARD_CANDIDATES`]; the free-start bits in name
//!    table order, at most [`MAX_FREE_BITS`].
//! 2. Classes. Each free-start bit gets one signature per guard: a hash of its values in the
//!    lanes where the guard is 1, a gold bit masked by its x literal. Bits with equal
//!    signatures under a guard form a class; each member pairs with the class leader (the
//!    first in name table order). A class of bits that are 0 wherever the guard is 1 says
//!    nothing and is skipped, and so is a pair whose bits have the same signature over all
//!    lanes (they never differ, so no guard excuses anything; paired free starts of the miter
//!    are such twins) before it takes guard slots.
//! 3. Check. A pair and a guard become a candidate when the two bits are equal in every lane
//!    where the guard is 1 and differ in some lane (both x literals 0, the lanes where the
//!    guard is x excuse); a pair that never differs is an `Equal` candidate already. Each
//!    pair keeps its first [`MAX_GUARDS`] guards, and at most [`MAX_CANDIDATES`] candidates
//!    are kept, in the order of the pairs. The pair table keeps only the first
//!    [`MAX_CANDIDATES`] pairs (smallest keys), which are the only ones the output can use.
//!
//! A wrong guess costs a lemma that the induction drops, never a verdict. Cost, with
//! `G <= MAX_GUARD_CANDIDATES` guards, `F <= MAX_FREE_BITS` free-start bits and `r` register
//! latches: three simulation runs (`O(rounds * steps * size)` each), `O(rounds * steps * (r +
//! G * F))` for the signatures, a sort of `F` signatures per guard and
//! `O(rounds * steps * MAX_CANDIDATES * MAX_GUARDS)` for the check. Memory: `O(r)`, `G * F`
//! signatures (16 MiB at the caps) and at most [`MAX_CANDIDATES`] pairs with
//! [`MAX_GUARDS`] guards each. The free-start bits beyond [`MAX_FREE_BITS`] are cut and
//! counted ([`Excused::bits_cut`]).

#![allow(
    clippy::cast_possible_truncation,
    reason = "variable numbers fit u32 and u64 counts of a pass fit usize"
)]

use std::collections::{BTreeMap, HashSet};

use sc_equiv_aig::{Aig, Lit, NameTable, RailMap};

use crate::candidate::Candidate;
use crate::simulate::{RunKind, SimModel, Step, sample_run};
use sc_kernel::for_chunks_mut;
use sc_sim::mix;

/// How many guards each pair proposes at most.
pub const MAX_GUARDS: usize = 2;

/// How many guards get signatures at most.
pub const MAX_GUARD_CANDIDATES: usize = 256;

/// How many free-start bits get signatures at most.
pub const MAX_FREE_BITS: usize = 8192;

/// How many candidates the search gives at most.
pub const MAX_CANDIDATES: usize = 4096;

/// Registers per task of the parallel passes.
const CHUNK: usize = 2048;

/// Guards per task of the signature run.
const GUARDS_PER_TASK: usize = 4;

/// A guard must be 1 in at least this many sampled lanes.
pub const MIN_GUARD_LANES: u64 = 64;

/// The result of [`excused_search`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Excused {
    /// The candidates, in the order of the pairs.
    pub candidates: Vec<Candidate>,
    /// The free-start bits beyond [`MAX_FREE_BITS`] that got no signature.
    pub bits_cut: usize,
}
/// A register value latch: its variable and the x literal of a gold bit.
type Reg = (u32, Option<Lit>);

/// Word `w` of `reg` with the lanes where its x literal is 1 cleared.
fn known(st: &Step<'_>, reg: Reg, w: usize) -> u64 {
    st.row(reg.0)[w] & !x_word(st, reg, w)
}

/// Word `w` of the x of `reg`.
fn x_word(st: &Step<'_>, reg: Reg, w: usize) -> u64 {
    reg.1.map_or(0, |x| st.word(x, w))
}

/// The candidates `EqualWhen(a, b, g)` for `aig` from `rounds` runs of `steps` steps (seed
/// `seed`), in the order of the pairs (leader, then member, in name table order), each pair's
/// guards most often 1 first. Deterministic in its arguments; empty when `rounds` is 0 or
/// `steps` is less than 2.
#[must_use]
pub fn excused_search(
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
) -> Excused {
    if rounds == 0 || steps < 2 {
        return Excused::default();
    }
    excused_on(&SimModel::new(aig), aig, names, rails, rounds, steps, seed)
}

/// What the first run knows of a register: the lanes in which it is known and 1, and whether
/// step 1 had a 1 and a 0 in some lane.
#[derive(Clone, Copy, Default)]
struct Role {
    ones: u64,
    step1_one: bool,
    step1_zero: bool,
}

/// [`excused_search`] on a model that the caller shares with other simulations of `aig`.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "the three simulation runs share their tables"
)]
pub fn excused_on(
    model: &SimModel,
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
) -> Excused {
    excused_run(
        model,
        (aig, names, rails),
        (rounds, steps, seed),
        RunKind::Random,
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "the three simulation runs share their tables"
)]
fn excused_run(
    model: &SimModel,
    (aig, names, rails): (&Aig, &NameTable, &RailMap),
    (rounds, steps, seed): (u32, u32, u64),
    kind: RunKind,
) -> Excused {
    if rounds == 0 || steps < 2 {
        return Excused::default();
    }
    let x_latches: HashSet<u32> = rails.iter().map(|(_, x)| x.var()).collect();
    let mut regs: Vec<Reg> = Vec::new();
    for (id, _, _) in names.iter() {
        let Some(l) = aig.latch(id) else { continue };
        if !x_latches.contains(&l.var) {
            regs.push((l.var, rails.get(Lit::new(l.var, false))));
        }
    }

    // Run 1: the roles. Per register latch the lanes where it is 1, and whether step 1 had a
    // 1 and a 0 in some lane.
    let mut role = vec![Role::default(); regs.len()];
    sample_run(model, rounds, steps, seed, kind, |st| {
        let first = st.step == 1;
        for_chunks_mut(&mut role, CHUNK, |start, chunk| {
            for (k, r) in chunk.iter_mut().enumerate() {
                let reg = regs[start + k];
                for (w, &x) in st.row(reg.0).iter().enumerate() {
                    r.ones += u64::from(known(st, reg, w).count_ones());
                    if first {
                        r.step1_one |= x != 0;
                        r.step1_zero |= x != !0;
                    }
                }
            }
        });
    });
    let mut free: Vec<usize> = (0..regs.len())
        .filter(|&k| role[k].step1_one && role[k].step1_zero)
        .collect();
    let bits_cut = free.len().saturating_sub(MAX_FREE_BITS);
    free.truncate(MAX_FREE_BITS);
    let mut guards: Vec<usize> = (0..regs.len())
        .filter(|&k| !role[k].step1_one && role[k].ones >= MIN_GUARD_LANES)
        .collect();
    guards.sort_by(|&x, &y| role[y].ones.cmp(&role[x].ones).then(x.cmp(&y)));
    guards.truncate(MAX_GUARD_CANDIDATES);
    if free.len() < 2 || guards.is_empty() {
        return Excused {
            candidates: Vec::new(),
            bits_cut,
        };
    }

    // Run 2: one signature per guard and free-start bit, the signature of a bit that is 0
    // wherever the guard is 1, and one signature per free-start bit over all lanes (indexed by
    // register). Every guard folds the same number of words, so the signature of "always 0"
    // is one value for all guards.
    let nf = free.len();
    let mut all_free = vec![0u64; nf];
    let mut sig = vec![0u64; guards.len() * nf];
    let mut zero = 0u64;
    sample_run(model, rounds, steps, seed, kind, |st| {
        for _ in 0..st.words() {
            zero = mix(zero.wrapping_add(1));
        }
        for_chunks_mut(&mut all_free, CHUNK, |start, chunk| {
            for (j, a) in chunk.iter_mut().enumerate() {
                let reg = regs[free[start + j]];
                for w in 0..st.words() {
                    let h = mix(a.wrapping_add(known(st, reg, w)).wrapping_add(1));
                    *a = mix(h.wrapping_add(x_word(st, reg, w)));
                }
            }
        });
        for_chunks_mut(&mut sig, nf * GUARDS_PER_TASK, |start, chunk| {
            for (r, row) in chunk.chunks_mut(nf).enumerate() {
                let g = regs[guards[start / nf + r]];
                for w in 0..st.words() {
                    let mask = known(st, g, w);
                    for (s, &k) in row.iter_mut().zip(&free) {
                        *s = mix(s.wrapping_add(known(st, regs[k], w) & mask).wrapping_add(1));
                    }
                }
            }
        });
    });
    let mut all = vec![0u64; regs.len()];
    for (&a, &k) in all_free.iter().zip(&free) {
        all[k] = a;
    }
    // (leader, member) -> the guards, as indices into `guards` (most often 1 first). Only the
    // first MAX_CANDIDATES keys are kept: the output takes the pairs in key order.
    let mut pairs: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    let mut class: Vec<(u64, usize)> = Vec::with_capacity(nf);
    for gi in 0..guards.len() {
        class.clear();
        class.extend(
            sig[gi * nf..(gi + 1) * nf]
                .iter()
                .zip(&free)
                .filter(|&(&s, _)| s != zero)
                .map(|(&s, &k)| (s, k)),
        );
        class.sort_unstable();
        for group in class.chunk_by(|x, y| x.0 == y.0) {
            let lead = group[0].1;
            for &(_, k) in &group[1..] {
                if all[lead] == all[k] {
                    continue;
                }
                let key = (lead, k);
                if pairs.len() >= MAX_CANDIDATES
                    && !pairs.contains_key(&key)
                    && pairs.last_key_value().is_some_and(|(last, _)| key > *last)
                {
                    continue;
                }
                let gs = pairs.entry(key).or_default();
                if gs.len() < MAX_GUARDS {
                    gs.push(gi);
                }
                if pairs.len() > MAX_CANDIDATES {
                    pairs.pop_last();
                }
            }
        }
    }
    drop(sig);
    let mut cands: Vec<(usize, usize, usize)> = Vec::new();
    for (&(a, b), gs) in &pairs {
        for &gi in gs {
            cands.push((a, b, gi));
        }
        if cands.len() >= MAX_CANDIDATES {
            break;
        }
    }
    cands.truncate(MAX_CANDIDATES);

    // Run 3: the exact check, without hashing. Per candidate: (wrong, differ).
    // The candidates come from the run with the reset at random; the run with the reset held
    // (when the model has one) only refutes: it sets the wrong bit, never the differ bit.
    let mut verdict = vec![(false, false); cands.len()];
    let mut check = |st: &Step<'_>, held: bool| {
        for_chunks_mut(&mut verdict, CHUNK, |start, chunk| {
            for (i, v) in chunk.iter_mut().enumerate() {
                let (a, b, gi) = cands[start + i];
                let (ra, rb) = (regs[a], regs[b]);
                for w in 0..st.words() {
                    let d = (st.row(ra.0)[w] ^ st.row(rb.0)[w])
                        & !x_word(st, ra, w)
                        & !x_word(st, rb, w);
                    if d == 0 {
                        continue;
                    }
                    if !held {
                        v.1 = true;
                    }
                    if known(st, regs[guards[gi]], w) & d != 0 {
                        v.0 = true;
                    }
                }
            }
        });
    };
    sample_run(model, rounds, steps, seed, kind, &mut |st: &Step<'_>| {
        check(st, false);
    });
    if kind == RunKind::Random {
        sample_run(
            model,
            rounds,
            steps,
            seed,
            RunKind::Held,
            &mut |st: &Step<'_>| check(st, true),
        );
    }
    let lit = |k: usize| Lit::new(regs[k].0, false);
    let candidates = cands
        .iter()
        .zip(&verdict)
        .filter(|&(_, &(w, d))| d && !w)
        .map(|(&(a, b, gi), _)| Candidate::EqualWhen(lit(a), lit(b), lit(guards[gi])))
        .collect();
    Excused {
        candidates,
        bits_cut,
    }
}

/// The candidates of [`excused_search`] alone.
#[cfg(test)]
fn excused_equalities(
    aig: &Aig,
    names: &NameTable,
    rails: &RailMap,
    rounds: u32,
    steps: u32,
    seed: u64,
) -> Vec<Candidate> {
    excused_search(aig, names, rails, rounds, steps, seed).candidates
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sc_equiv_aig::{Init, Side};

    /// A gold valid bit `v` and two gold copies `a`, `b` of an instruction register without
    /// a reset, loaded together from `d` when `load` is 1 (`v` takes `load`, 0 in the reset
    /// step), against an impl
    /// valid bit `v_reg` and one copy `a_reg`. The bad compares the gold output register
    /// `o` (next state `v & b`) with the impl one `o_reg` (`v_reg & a_reg`), outside the name
    /// table. Returns the AIG, the names, `first` and the literals
    /// of `v`, `v_reg`, `a`, `b`, `a_reg`.
    #[allow(
        clippy::many_single_char_names,
        reason = "the latches of a small design"
    )]
    pub(crate) fn valid_pipe() -> (Aig, NameTable, Lit, [Lit; 5]) {
        valid_pipe_twins(2)
    }

    /// [`valid_pipe`] with `twins` more gold free-start bits `t0`, `t1`, ... that all take the
    /// input `e` in every step, so they are equal in every sampled lane (the paired starts of a miter),
    /// created before the others (they come first in the name table), and two gold free-start
    /// bits `z1`, `z2` that are 0 wherever `v` is 1 and differ elsewhere.
    #[allow(
        clippy::many_single_char_names,
        reason = "the latches of a small design"
    )]
    pub(crate) fn valid_pipe_twins(twins: usize) -> (Aig, NameTable, Lit, [Lit; 5]) {
        let mut b = Aig::builder();
        let twin_ids: Vec<_> = (0..twins)
            .map(|k| b.latch(format!("t{k}"), Init::Free))
            .collect();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let load = b.input("load");
        let d = b.input("d");
        let specs = [
            ("v", Side::Gold, Init::Zero),
            ("v_reg", Side::Impl, Init::Zero),
            ("a", Side::Gold, Init::Free),
            ("b", Side::Gold, Init::Free),
            ("a_reg", Side::Impl, Init::Free),
        ];
        let ids: Vec<_> = specs.iter().map(|(n, _, i)| b.latch(*n, *i)).collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        // The valid bits are 0 after the reset step.
        let valid = b.and(load, !first);
        let e = b.input("e");
        for &t in &twin_ids {
            b.set_next(t, e);
        }
        // `z1` and `z2` are cleared by a load, as `v` is set by it.
        let zs: Vec<_> = ["z1", "z2"]
            .iter()
            .map(|n| (b.latch(*n, Init::Free), *n))
            .collect();
        for (&(z, _), src) in zs.iter().zip([d, load]) {
            let n = b.and(src, !valid);
            b.set_next(z, n);
        }
        b.set_next(ids[0], valid);
        b.set_next(ids[1], valid);
        for k in 2..5 {
            // load ? d : q
            let take = b.and(load, d);
            let keep = b.and(!load, l[k]);
            let next = !b.and(!take, !keep);
            b.set_next(ids[k], next);
        }
        // The output registers `o = v & b` and `o_reg = v_reg & a_reg`.
        let o = b.latch("o", Init::Zero);
        let o_reg = b.latch("o_reg", Init::Zero);
        let gold = b.and(l[0], l[3]);
        let imp = b.and(l[1], l[4]);
        b.set_next(o, gold);
        b.set_next(o_reg, imp);
        let (ol, orl) = (b.latch_lit(o), b.latch_lit(o_reg));
        let p = b.and(ol, !orl);
        let q = b.and(!ol, orl);
        let bad = !b.and(!p, !q);
        b.bad("out", bad);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut names = NameTable::new();
        for (k, &t) in twin_ids.iter().enumerate() {
            names.insert(t, Side::Gold, format!("t{k}"));
        }
        for &(z, n) in &zs {
            names.insert(z, Side::Gold, n);
        }
        for (id, (n, side, _)) in ids.iter().zip(specs) {
            names.insert(*id, side, n);
        }
        (aig, names, first, [l[0], l[1], l[2], l[3], l[4]])
    }

    #[test]
    fn copies_loaded_under_a_valid_bit_are_equal_where_it_is_1() {
        let (aig, names, _, [v, vr, a, b, ar]) = valid_pipe();
        let c = excused_equalities(&aig, &names, &RailMap::new(), 8, 16, 7);
        // One class {a, b, a_reg} with leader `a`; both valid bits are 0 wherever the copies
        // differ (before the first load) and 1 in half of the lanes.
        assert_eq!(
            c,
            vec![
                Candidate::EqualWhen(a, b, v),
                Candidate::EqualWhen(a, b, vr),
                Candidate::EqualWhen(a, ar, v),
                Candidate::EqualWhen(a, ar, vr),
            ]
        );
        assert_eq!(
            excused_equalities(&aig, &names, &RailMap::new(), 0, 16, 7),
            vec![]
        );
        assert_eq!(
            excused_equalities(&aig, &names, &RailMap::new(), 8, 1, 7),
            vec![]
        );
    }

    #[test]
    fn pairs_that_never_differ_and_zero_classes_give_no_candidate() {
        // The fixture holds the twins `t0`, `t1` (equal in every lane) and `z1`, `z2` (0
        // wherever `v` is 1). The candidates are the four of the copies alone.
        let (aig, names, _, [v, vr, a, b, ar]) = valid_pipe();
        let c = excused_search(&aig, &names, &RailMap::new(), 8, 16, 7);
        assert_eq!(
            c.candidates,
            vec![
                Candidate::EqualWhen(a, b, v),
                Candidate::EqualWhen(a, b, vr),
                Candidate::EqualWhen(a, ar, v),
                Candidate::EqualWhen(a, ar, vr),
            ]
        );
        assert_eq!(c.bits_cut, 0);
    }

    #[test]
    fn many_twins_do_not_push_out_the_real_pairs() {
        // One class of 8,000 twins before the copies gives 7,999 pairs that never differ, more
        // than MAX_CANDIDATES keys.
        let (aig, names, _, [v, vr, a, b, ar]) = valid_pipe_twins(8000);
        let c = excused_search(&aig, &names, &RailMap::new(), 8, 16, 7);
        assert_eq!(
            c.candidates,
            vec![
                Candidate::EqualWhen(a, b, v),
                Candidate::EqualWhen(a, b, vr),
                Candidate::EqualWhen(a, ar, v),
                Candidate::EqualWhen(a, ar, vr),
            ]
        );
        assert_eq!(c.bits_cut, 0);
    }

    #[test]
    fn free_start_bits_beyond_the_cap_are_counted() {
        // 8,300 twins, 2 zero-class bits and 3 copies: 8,305 free-start bits.
        let (aig, names, _, _) = valid_pipe_twins(8300);
        let c = excused_search(&aig, &names, &RailMap::new(), 8, 16, 7);
        assert_eq!(c.bits_cut, 8305 - MAX_FREE_BITS);
        assert_eq!(c.candidates, vec![]);
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "the latches of a small design"
    )]
    fn lanes_where_a_gold_bit_is_x_do_not_count_as_a_difference() {
        // Gold `a` and `b` (x latches `a.x`, `b.x`) are loaded together under `v`. A load
        // with `e` set after step 1 makes both x, `a` with the value `d ^ e` and `b` with
        // `d`: where `v` is 1 they differ only where they are x, so `v` is still the guard.
        let mut bld = Aig::builder();
        let load = bld.input("load");
        let d = bld.input("d");
        let e = bld.input("e");
        let one = bld.latch("one", Init::Zero);
        bld.set_next(one, Lit::TRUE);
        let ids: Vec<_> = [
            ("v", Init::Zero),
            ("a", Init::Free),
            ("a.x", Init::Zero),
            ("b", Init::Free),
            ("b.x", Init::Zero),
        ]
        .iter()
        .map(|(n, i)| bld.latch(*n, *i))
        .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| bld.latch_lit(id)).collect();
        let after = bld.latch_lit(one);
        let mux = |bld: &mut sc_equiv_aig::AigBuilder, s: Lit, t: Lit, f: Lit| {
            let x = bld.and(s, t);
            let y = bld.and(!s, f);
            !bld.and(!x, !y)
        };
        let valid = bld.and(load, after);
        bld.set_next(ids[0], valid);
        let xe = bld.and(e, after);
        let dp = bld.and(d, !xe);
        let dn = bld.and(!d, xe);
        let garbled = !bld.and(!dp, !dn);
        let na = mux(&mut bld, load, garbled, l[1]);
        bld.set_next(ids[1], na);
        let nb = mux(&mut bld, load, d, l[3]);
        bld.set_next(ids[3], nb);
        for k in [2, 4] {
            let nx = mux(&mut bld, load, xe, l[k]);
            bld.set_next(ids[k], nx);
        }
        bld.bad("never", Lit::FALSE);
        let aig = bld.finish().unwrap_or_else(|err| panic!("{err}"));
        let mut names = NameTable::new();
        for (k, n) in [(0, "v"), (1, "a"), (3, "b")] {
            names.insert(ids[k], Side::Gold, n);
        }
        let mut rails = RailMap::new();
        rails.insert(l[1], l[2]);
        rails.insert(l[3], l[4]);
        let (v, a, ax, b, bx) = (l[0], l[1], l[2], l[3], l[4]);
        let c = excused_equalities(&aig, &names, &rails, 8, 16, 7);
        assert_eq!(c, vec![Candidate::EqualWhen(a, b, v)]);
        // The lemma is `first | a.x | b.x | !v | a == b`.
        let lemma = c[0].lemma(&rails, Lit::FALSE);
        assert_eq!(lemma.guards, vec![ax, bx, !v]);
        assert_eq!(lemma.relation, Candidate::Equal(a, b));
        // Read without the rails, the lanes where they are x rule `v` out.
        assert_eq!(
            excused_equalities(&aig, &names, &RailMap::new(), 8, 16, 7),
            vec![]
        );
    }
}
