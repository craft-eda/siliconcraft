//! `BitBody::apply` is the bulk form of `Edit::replace`: the same substitutions through the two
//! paths give the same committed IR, and the function of the result (by `sc-sim`, through the
//! `Xag` simulation) is that of the edited network.
//!
//! A batch is applied only when `Edit::replace` of the same substitutions is a plain edit (no
//! cascade through the table: `BitNet::edits()` counts one for each replacement), which is the
//! case `apply` stands for; the cascades are the business of the passes that call `apply`.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use sc_bit::flat::Serial;
use sc_bit::{ApplyFaults, BModuleId, Batch, BitBody, BitIr, Lit, View};
use sc_core::id::DpRegionId;
use sc_db::Role;
use sc_logic::prelude::*;
use sc_logic::{BitNet, Kind, LocalLit, Xag};

const INPUTS: usize = 6;

fn lit_of(
    net: &BitNet<&mut BitIr>,
    x: &mut Xag,
    memo: &mut [Option<LocalLit>],
    l: LocalLit,
) -> LocalLit {
    let n = l.node();
    if let Some(v) = memo[n as usize] {
        return v.not_if(l.is_compl());
    }
    let v = if let Some(g) = net.gate_of(n) {
        let a = lit_of(net, x, memo, g.fanins[0]);
        let b = lit_of(net, x, memo, g.fanins[1]);
        match g.kind {
            Kind::And => x.and(a, b),
            Kind::Xor => x.xor(a, b),
        }
    } else if let Some(i) = (0..net.num_inputs()).find(|&i| net.input_node(i) == n) {
        x.input(i)
    } else {
        LocalLit::FALSE
    };
    memo[n as usize] = Some(v);
    v.not_if(l.is_compl())
}

/// The network of module `m` as an `Xag`, one output for each output slot.
pub(crate) fn xag_of(ir: &mut BitIr, m: BModuleId) -> Xag {
    let (net, _) = BitNet::open(&mut *ir, m, &Serial).unwrap();
    let mut x = Xag::new(net.num_inputs());
    let mut memo = vec![None; net.num_ids() as usize];
    for k in 0..net.num_outputs() {
        let d = lit_of(&net, &mut x, &mut memo, net.output(k));
        x.add_output(d);
    }
    x
}

/// The rows of the simulation of every output of module `m` over fixed random patterns.
pub(crate) fn simulate(ir: &mut BitIr, m: BModuleId) -> Vec<Vec<u64>> {
    let x = xag_of(ir, m);
    let net_inputs = x.num_inputs() as usize;
    let mut s = 0x9E37_79B9_7F4A_7C15_u64;
    let patterns: Vec<Vec<u64>> = (0..net_inputs)
        .map(|_| {
            (0..4)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    s
                })
                .collect()
        })
        .collect();
    x.simulate(&patterns)
}

pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
}

/// `INPUTS` inputs and `gates` AND gates over earlier signals, every key once; the gates that
/// nothing reads are outputs. The node of a signal is its local id.
fn random_and_net(seed: u64, gates: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut rng = Rng(seed | 1);
    let mut sig: Vec<Lit> = (0..INPUTS)
        .map(|i| ir.add_input(m, "i", u32::try_from(i).unwrap()).unwrap())
        .collect();
    let mut keys = std::collections::BTreeSet::new();
    let mut read = vec![false; INPUTS];
    while sig.len() < INPUTS + gates {
        let (x, y) = (rng.below(sig.len()), rng.below(sig.len()));
        if x == y {
            continue;
        }
        let a = Lit::new(sig[x].node(), rng.below(2) == 1);
        let b = Lit::new(sig[y].node(), rng.below(2) == 1);
        if !keys.insert((a.raw().min(b.raw()), a.raw().max(b.raw()))) {
            continue;
        }
        sig.push(ir.and(m, a, b, None).unwrap());
        read[x] = true;
        read[y] = true;
        read.push(false);
    }
    for (k, s) in sig.iter().enumerate().skip(INPUTS) {
        if !read[k] {
            ir.add_output(m, "o", u32::try_from(k).unwrap(), *s)
                .unwrap();
        }
    }
    (ir, m)
}

/// Replacements `(old node, new literal)` of up to `k` gates by lower nodes, sorted by old. A
/// gate that reads an old is not itself replaced (the batch is decided on one state, the edits in
/// order, and the two agree only when the replaced gates are independent).
fn pick(ir: &BitIr, m: BModuleId, rng: &mut Rng, k: usize) -> Vec<(u32, u32)> {
    let mut c = ir.clone();
    let (body, _) = BitBody::open(&mut c, m, &Serial).unwrap();
    let nodes = body.id_bound();
    let mut v: Vec<(u32, u32)> = Vec::new();
    let mut readers_of_olds: Vec<u32> = Vec::new();
    for _ in 0..k {
        let old = u32::try_from(INPUTS + 1 + rng.below(nodes as usize - INPUTS - 1)).unwrap();
        let new = u32::try_from(1 + rng.below(old as usize - 1)).unwrap();
        let lit = new << 1 | u32::try_from(rng.below(2)).unwrap();
        let rd: Vec<u32> = body
            .readers(old)
            .iter()
            .filter(|&&p| p & 1 == 0)
            .map(|&p| p >> 1)
            .collect();
        let clash = v
            .iter()
            .any(|e| e.0 == old || e.0 == new || e.1 >> 1 == old)
            || readers_of_olds.contains(&old)
            || v.iter().any(|e| rd.contains(&e.0));
        if !clash {
            readers_of_olds.extend(rd);
            v.push((old, lit));
        }
    }
    v.sort_unstable();
    v
}

/// The batch through `apply` (with the faults of the test) and a commit; the message of the
/// error when `apply` or the commit refuses.
fn through_apply(
    base: &BitIr,
    m: BModuleId,
    rep: &[(u32, u32)],
    faults: ApplyFaults,
) -> Result<BitIr, String> {
    let mut ir = base.clone();
    {
        let (mut body, _) = BitBody::open(&mut ir, m, &Serial).unwrap();
        let batch = Batch {
            replace: rep.to_vec(),
            ..Batch::default()
        };
        body.apply_with(&Serial, &batch, faults)
            .map_err(|e| e.message)?;
        body.commit().map_err(|e| e.message)?;
    }
    Ok(ir)
}

/// The same substitutions through `Edit::replace`, in order; `None` when one of them cascades
/// (`BitNet::edits()` counts one for each replacement and one for each merge it causes).
fn through_edit(base: &BitIr, m: BModuleId, rep: &[(u32, u32)]) -> Option<BitIr> {
    through_edit_with(base, m, rep, true)
}

fn through_edit_with(
    base: &BitIr,
    m: BModuleId,
    rep: &[(u32, u32)],
    plain_only: bool,
) -> Option<BitIr> {
    let mut ir = base.clone();
    {
        let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
        for &(old, new) in rep {
            net.replace(old, LocalLit::new(new >> 1, new & 1 == 1), true);
        }
        if plain_only && net.edits() != rep.len() as u64 {
            return None;
        }
        net.commit().unwrap();
    }
    Some(ir)
}

/// Runs the 80 batches through both paths: how many were plain edits of `replace` and how many
/// of those `apply` did not reproduce (an error, another IR or another function).
fn compare_all(faults: ApplyFaults) -> (usize, usize) {
    let (mut compared, mut mismatches) = (0, 0);
    for seed in 1..=80u64 {
        let (base, m) = random_and_net(seed, 60);
        let mut rng = Rng(seed * 31 + 7);
        let rep = pick(&base, m, &mut rng, 1 + (seed % 4) as usize);
        let Some(mut e) = through_edit(&base, m, &rep) else {
            continue;
        };
        compared += 1;
        match through_apply(&base, m, &rep, faults) {
            Ok(mut a) => {
                let same = a.content_eq(&e) && simulate(&mut a, m) == simulate(&mut e, m);
                mismatches += usize::from(!same);
            }
            Err(_) => mismatches += 1,
        }
    }
    (compared, mismatches)
}

#[test]
fn apply_gives_the_ir_of_the_same_substitutions_through_replace() {
    let (compared, mismatches) = compare_all(ApplyFaults::default());
    assert!(compared >= 25, "only {compared} batches were plain edits");
    assert_eq!(mismatches, 0);
}

#[test]
fn the_comparison_sees_an_apply_without_the_sweep() {
    // the cone a replaced gate alone read stays alive: the IR differs
    let (_, mismatches) = compare_all(ApplyFaults {
        no_sweep: true,
        ..ApplyFaults::default()
    });
    assert!(mismatches > 0);
}

#[test]
fn the_comparison_sees_an_apply_that_leaves_the_slots_untranslated() {
    // an output keeps reading the dead node: the commit refuses it
    let (_, mismatches) = compare_all(ApplyFaults {
        slots_untranslated: true,
        ..ApplyFaults::default()
    });
    assert!(mismatches > 0);
}

#[test]
fn a_substitution_read_by_an_xor_is_the_same_through_both_paths() {
    // g = a & b; x = g ^ c; o = x; g becomes d (no complement): the XOR reads d in both
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, c, None).unwrap();
    ir.add_output(m, "o", 0, x).unwrap();
    let rep = [(g.node().raw(), d.raw())];
    let (mut ea, mut ee) = (
        through_apply(&ir, m, &rep, ApplyFaults::default()).unwrap(),
        through_edit(&ir, m, &rep).unwrap(),
    );
    assert!(ea.content_eq(&ee));
    assert_eq!(simulate(&mut ea, m), simulate(&mut ee, m));
}

#[test]
fn a_complemented_substitution_into_an_xor_is_the_same_function_with_a_flip() {
    // g becomes !d: the XOR takes d and is flipped, where Edit::replace makes a fresh row
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, c, None).unwrap();
    let r = ir.and(m, x, a, None).unwrap();
    ir.add_output(m, "o0", 0, x).unwrap();
    ir.add_output(m, "o1", 0, r).unwrap();
    let (gn, xn) = (g.node().raw(), x.node().raw());
    let rep = [(gn, d.not().raw())];
    let mut by_edit = through_edit_with(&ir, m, &rep, false).unwrap();
    let mut by_apply = ir.clone();
    {
        let (mut body, _) = BitBody::open(&mut by_apply, m, &Serial).unwrap();
        body.apply(
            &Serial,
            &Batch {
                replace: vec![(gn, d.not().raw())],
                set_ops: vec![(xn, [c.raw(), d.raw()])],
                self_flips: vec![xn],
                ..Batch::default()
            },
        )
        .unwrap();
        assert!(matches!(body.view(xn), View::Xor(_)));
        body.commit().unwrap();
    }
    assert_eq!(simulate(&mut by_apply, m), simulate(&mut by_edit, m));
}

#[test]
fn the_sweep_keeps_a_role_holder_as_the_pinned_delete_path_of_replace_does() {
    // g = a & b holds Sum(0); h = g & c is replaced by c: g loses its last reader
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [a, b, c] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let g = ir.and(m, a, b, None).unwrap();
    let h = ir.and(m, g, c, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), g)]);
    let rep = [(h.node().raw(), c.raw())];
    let (mut ea, mut ee) = (
        through_apply(&ir, m, &rep, ApplyFaults::default()).unwrap(),
        through_edit(&ir, m, &rep).unwrap(),
    );
    assert!(ea.content_eq(&ee));
    assert!(ea.is_alive(g.node()), "the holder is kept");
    assert_eq!(
        ea.arith_ports(m, DpRegionId::new(0)),
        ee.arith_ports(m, DpRegionId::new(0))
    );
    assert_eq!(simulate(&mut ea, m), simulate(&mut ee, m));
}
