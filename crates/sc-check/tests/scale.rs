//! A check of one module costs memory by that module, not by the design (root Scale rule).
//! A counting allocator sums every allocation of a whole check of a small module, once in a
//! design of that module alone and once next to a module of a million nodes: the two sums
//! must agree, while one table sized by the design would add at least a byte per node.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "a test panics on failure; a, b, x, y name the circuits"
)]

use craft_alloc_probe::Counting;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};
use sc_check::{CheckOpts, MEMBER_TRIES, check_comb, comb_cut, id_key, pair};

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// The nodes of the module that sits next to the checked one.
const BIG: u32 = 1_000_000;

type Op = fn(&mut BitIr, BModuleId, Lit, Lit) -> Lit;

fn or(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Lit {
    ir.and(m, a.not(), b.not(), None).unwrap().not()
}

/// A design with a module `big` of `big` gates (none for 0), then the module `small`: the
/// AND, the OR and the XOR of eight inputs, as balanced trees when `tree`, as chains
/// otherwise, plus a gate of each kind repeated, so that the check has classes, merges and
/// local matches to make.
fn design(big: u32, tree: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    if big > 0 {
        let m = ir.add_module("big");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let mut g = a;
        for k in 0..big - 2 {
            g = if k % 2 == 0 {
                ir.and(m, g, b, None).unwrap()
            } else {
                ir.xor(m, g, a, None).unwrap()
            };
        }
        ir.add_output(m, "y", 0, g).unwrap();
    }
    let m = ir.add_module("small");
    let x: Vec<Lit> = (0..8).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    let ops: [(&str, Op); 3] = [
        ("and", |ir, m, a, b| ir.and(m, a, b, None).unwrap()),
        ("or", or),
        ("xor", |ir, m, a, b| ir.xor(m, a, b, None).unwrap()),
    ];
    for (name, op) in ops {
        let y = if tree {
            let mut level = x.clone();
            while level.len() > 1 {
                level = level
                    .chunks(2)
                    .map(|p| op(&mut ir, m, p[0], p[1]))
                    .collect();
            }
            level[0]
        } else {
            x[1..].iter().fold(x[0], |acc, &v| op(&mut ir, m, acc, v))
        };
        ir.add_output(m, name, 0, y).unwrap();
        // The same function once more from the other end.
        let z = x[..7]
            .iter()
            .rev()
            .fold(x[7], |acc, &v| op(&mut ir, m, v, acc));
        ir.add_output(m, name, 1, z).unwrap();
    }
    (ir, m)
}

/// The bytes allocated by a whole check of `small` of two designs with `big` nodes beside it.
fn check_bytes(big: u32) -> usize {
    let (a, ma) = design(big, false);
    let (b, mb) = design(big, true);
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(10_000),
        escalation: 100_000,
        members: MEMBER_TRIES,
        local: true,
        seed: 3,
    };
    let job = Job::default();
    let mut solver = BatSolver::new();
    ALLOC.reset();
    let (ca, cb) = (comb_cut(&a, ma), comb_cut(&b, mb));
    let pairs = pair(&ca, &cb, &id_key(&a), &id_key(&b)).unwrap();
    let rep = check_comb((&a, ma), (&b, mb), &pairs, &opts, &mut solver, &job).unwrap();
    let bytes = ALLOC.total();
    assert!(rep.all_equal(), "{:?}", rep.outputs);
    assert_eq!(rep.outputs.len(), 6);
    bytes
}

/// One test function, so that no other test allocates while a check is measured.
#[test]
fn a_check_allocates_by_its_module_not_by_the_design() {
    let alone = check_bytes(0);
    let beside = check_bytes(BIG);
    assert!(alone > 0);
    // The smallest table by the design (a mark per node) would add `BIG` bytes.
    assert!(
        beside.abs_diff(alone) < (BIG / 100) as usize,
        "a check of the small module allocated {alone} bytes alone and {beside} bytes next \
         to {BIG} nodes"
    );
}
