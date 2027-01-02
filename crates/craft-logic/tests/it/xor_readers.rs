//! `replace` handles the readers that are XOR rows (the analogue of mockturtle
//! `xag_network::replace_in_node`): a key hit, equal operands, a complement that moves to the
//! output and a self-flip that runs through two XORs. Each case checks the function by `craft-sim`
//! (through the simulation of a rebuilt module), that no live XOR still reads the replaced node, and the shape
//! of the result. The fault `xor_readers_skipped` brings back the old behaviour (the XOR readers
//! are left) and every case fails with it.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use super::build::Mod;
use craft_bit::flat::Serial;
use craft_bit::{BModuleId, BitIr, Lit, State, View};
use craft_core::id::DpRegionId;
use craft_db::Role;
use craft_logic::prelude::*;
use craft_logic::{BitNet, Faults, Kind, LocalLit};

type Inputs = [Lit; 5];

fn id(l: Lit) -> u32 {
    l.node().raw()
}

fn ll(l: Lit) -> LocalLit {
    LocalLit::new(id(l), l.is_compl())
}

fn ensure(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

/// A module on five inputs; `build` makes the gates, returns the literals the outputs read and
/// the literals the case wants to name.
fn module<T>(
    build: impl FnOnce(&mut BitIr, BModuleId, Inputs) -> (Vec<Lit>, T),
) -> (BitIr, BModuleId, Inputs, T) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins = [0, 1, 2, 3, 4].map(|i| ir.add_input(m, "i", i).unwrap());
    let (outs, made) = build(&mut ir, m, ins);
    for (k, l) in outs.into_iter().enumerate() {
        ir.add_output(m, "o", u32::try_from(k).unwrap(), l).unwrap();
    }
    (ir, m, ins, made)
}

fn lit_of(
    net: &BitNet<&mut BitIr>,
    x: &mut Mod,
    memo: &mut [Option<LocalLit>],
    subst: Option<(u32, LocalLit)>,
    l: LocalLit,
) -> LocalLit {
    let n = l.node();
    if let Some((o, r)) = subst
        && n == o
    {
        let t = lit_of(net, x, memo, None, r);
        return t.not_if(l.is_compl());
    }
    if let Some(v) = memo[n as usize] {
        return v.not_if(l.is_compl());
    }
    let v = if let Some(g) = net.gate_of(n) {
        let a = lit_of(net, x, memo, subst, g.fanins[0]);
        let b = lit_of(net, x, memo, subst, g.fanins[1]);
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

/// The network as a module over the same inputs, with node `subst.0` read as the literal
/// `subst.1` where it is used.
fn to_xag(net: &BitNet<&mut BitIr>, subst: Option<(u32, LocalLit)>) -> Mod {
    let mut x = Mod::new(net.num_inputs());
    let mut memo = vec![None; net.num_ids() as usize];
    for k in 0..net.num_outputs() {
        let d = lit_of(net, &mut x, &mut memo, subst, net.output(k));
        x.add_output(d);
    }
    x
}

/// Rows of random patterns for the five inputs (a fixed generator).
fn patterns() -> Vec<Vec<u64>> {
    let mut s = 0x9E37_79B9_7F4A_7C15_u64;
    (0..5)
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
        .collect()
}

fn dead(net: &BitNet<&mut BitIr>, l: Lit) -> bool {
    matches!(net.body().view(id(l)), View::State(State::Dead))
}

/// Replaces `old` by `new` in a session and checks the function (against the network before,
/// with `old` read as `new`), that `old` is gone and that no live XOR reads it. `shape` checks
/// what the case is about; the session is committed at the end.
fn check(
    ir: &mut BitIr,
    m: BModuleId,
    f: Faults,
    old: Lit,
    new: LocalLit,
    shape: impl FnOnce(&BitNet<&mut BitIr>) -> Result<(), String>,
) -> Result<(), String> {
    let (mut net, _) = BitNet::open_with(&mut *ir, m, &Serial, f).unwrap();
    let want = to_xag(&net, Some((id(old), new))).simulate(&patterns());
    net.replace(id(old), new, true);
    ensure(dead(&net, old), "the replaced node is deleted")?;
    for n in 0..net.num_ids() {
        if let View::Xor(g) = net.body().view(n) {
            ensure(
                g.iter().all(|x| x >> 1 != id(old)),
                "a live XOR still reads the replaced node",
            )?;
        }
    }
    ensure(
        to_xag(&net, None).simulate(&patterns()) == want,
        "the function is that of the substitution",
    )?;
    shape(&net)?;
    net.commit().unwrap();
    Ok(())
}

/// `x1 = g ^ d` becomes `c ^ d`, which `x2` is: the readers of `x1` read `x2`, with the
/// complement of the replacement.
fn hit(f: Faults, compl: bool) -> Result<(), String> {
    let (mut ir, m, [_, _, c, ..], [g, x1, x2]) = module(|ir, m, [a, b, c, d, _]| {
        let g = ir.and(m, a, b, None).unwrap();
        let x1 = ir.xor(m, g, d, None).unwrap();
        let x2 = ir.xor(m, c, d, None).unwrap();
        (vec![x1, x2], [g, x1, x2])
    });
    check(&mut ir, m, f, g, ll(c).not_if(compl), |net| {
        ensure(
            net.output(0) == LocalLit::new(id(x2), compl),
            "the readers of the merged XOR read the one that has the key",
        )?;
        ensure(dead(net, x1), "the merged XOR is deleted")
    })
}

/// `x1 = g ^ c` with `g` replaced by `c`: equal operands, the XOR is the constant.
fn tie(f: Faults, compl: bool) -> Result<(), String> {
    let (mut ir, m, [_, _, c, ..], [g, x1]) = module(|ir, m, [a, b, c, _, _]| {
        let g = ir.and(m, a, b, None).unwrap();
        let x1 = ir.xor(m, g, c, None).unwrap();
        (vec![x1], [g, x1])
    });
    check(&mut ir, m, f, g, ll(c).not_if(compl), |net| {
        ensure(
            net.output(0) == LocalLit::new(0, compl),
            "the readers read the constant of the fold",
        )?;
        ensure(dead(net, x1), "the XOR that folded is deleted")
    })
}

/// `x1 = g ^ d` becomes `c ^ d`, a gate that does not exist: the row changes in place and takes
/// the complement of the replacement on its output; the role on it follows with the complement.
fn flip(f: Faults, compl: bool) -> Result<(), String> {
    let (mut ir, m, [_, _, c, d, _], [g, x1]) = module(|ir, m, [a, b, _, d, _]| {
        let g = ir.and(m, a, b, None).unwrap();
        let x1 = ir.xor(m, g, d, None).unwrap();
        (vec![x1], [g, x1])
    });
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), x1)]);
    check(&mut ir, m, f, g, ll(c).not_if(compl), |net| {
        let o = net.output(0);
        let row = o.node();
        if compl {
            // a gate with a complement is a fresh row: `x1` keeps its function until it goes
            ensure(
                o.is_compl() && row != id(x1),
                "the output reads a fresh row, complemented",
            )?;
            ensure(dead(net, x1), "the old XOR is deleted")?;
        } else {
            ensure(o == ll(x1), "the row changes in place")?;
        }
        let View::Xor(ops) = net.body().view(row) else {
            return Err("the output reads an XOR".to_owned());
        };
        ensure(
            ops == [id(c) << 1, id(d) << 1],
            "the row reads the new operand",
        )
    })?;
    let role = ir.arith_ports(m, DpRegionId::new(0))[0];
    ensure(role.0 == Role::Sum(0), "the role is kept")?;
    ensure(
        role.1.is_compl() == compl,
        "the role follows the complement",
    )?;
    ensure(
        ir.fanins(role.1.node()) == [c, d],
        "the role is on the row over the new operand",
    )
}

/// `x1 = g ^ d` gets a fresh row when `g` is replaced by `!c`, but its only reader `p = x1 & z`
/// folds to the constant first (`z = g & c` becomes `!c & c`): `x1` has no reader left when its
/// entry is popped, and the fresh row must not stay behind unread.
fn leak(f: Faults) -> Result<(), String> {
    let (mut ir, m, [_, _, c, ..], [g]) = module(|ir, m, [a, b, c, d, _]| {
        let g = ir.and(m, a, b, None).unwrap();
        let x1 = ir.xor(m, g, d, None).unwrap();
        let z = ir.and(m, g, c, None).unwrap();
        let p = ir.and(m, x1, z, None).unwrap();
        (vec![p], [g])
    });
    check(&mut ir, m, f, g, ll(c).not(), |net| {
        ensure(
            net.output(0) == LocalLit::FALSE,
            "the output is the constant",
        )?;
        for n in 0..net.num_ids() {
            if net.gate_of(n).is_some_and(|g| g.kind == Kind::Xor) {
                ensure(
                    net.num_fanouts(n) > 0,
                    "a live XOR that nothing reads is left",
                )?;
            }
        }
        Ok(())
    })
}

/// The review reproducer: `X1 = a ^ o`, `p = o & !n`, `X3 = a ^ p`, then `o` is replaced by `!n`.
/// `p` becomes `!n & !n`, so `X3` reads `!n`: its function is that of the substitution.
fn repro(f: Faults) -> Result<(), String> {
    let (mut ir, m, [a, _, _, n, _], [o]) = module(|ir, m, [a, x, y, n, _]| {
        let o = ir.and(m, x, y, None).unwrap();
        let x1 = ir.xor(m, a, o, None).unwrap();
        let p = ir.and(m, o, n.not(), None).unwrap();
        let x3 = ir.xor(m, a, p, None).unwrap();
        (vec![x1, x3], [o])
    });
    let _ = a;
    check(&mut ir, m, f, o, ll(n).not(), |_| Ok(()))
}

/// `x1 = g ^ d` becomes a complemented fresh row and `x2 = x1 ^ e` reads it: `x2` is replaced by
/// a fresh row in turn, and the AND that reads `x2` reads its complement.
fn cascade(f: Faults) -> Result<(), String> {
    let (mut ir, m, [a, _, c, ..], [g, x2, y]) = module(|ir, m, [a, b, _, d, e]| {
        let g = ir.and(m, a, b, None).unwrap();
        let x1 = ir.xor(m, g, d, None).unwrap();
        let x2 = ir.xor(m, x1, e, None).unwrap();
        let y = ir.and(m, x2, a, None).unwrap();
        (vec![x2, y], [g, x2, y])
    });
    check(&mut ir, m, f, g, ll(c).not(), |net| {
        let o = net.output(0);
        ensure(
            o.is_compl() && o.node() != id(x2) && dead(net, x2),
            "the second XOR is replaced by a fresh row, complemented",
        )?;
        ensure(
            net.fanins(id(y))
                .is_some_and(|f| f.contains(&ll(a)) && f.contains(&o)),
            "the AND reads the complement of the new row",
        )
    })
}

/// The XOR reader is raw-odd in the IR (`!g ^ d`, normalised at the open): `g` is replaced by
/// `!c`, and with `hit` the gate `c ^ d` exists. The function is that of the IR as written.
fn odd(f: Faults, hit: bool) -> Result<(), String> {
    let (mut ir, m, [_, _, c, ..], [g, x1]) = module(|ir, m, [a, b, c, d, _]| {
        let g = ir.and(m, a, b, None).unwrap();
        let x1 = ir.xor(m, g, d, None).unwrap();
        let k = ir
            .fanins(x1.node())
            .iter()
            .position(|l| l.node() == g.node())
            .unwrap();
        ir.set_fanin(x1.node(), k, g.not()).unwrap();
        let mut outs = vec![x1];
        if hit {
            outs.push(ir.xor(m, c, d, None).unwrap());
        }
        (outs, [g, x1])
    });
    let _ = x1;
    check(&mut ir, m, f, g, ll(c).not(), |_| Ok(()))
}

type Case = fn(Faults) -> Result<(), String>;

const CASES: [(&str, Case); 11] = [
    ("hit", |f| hit(f, false)),
    ("hit with a complement", |f| hit(f, true)),
    ("tie", |f| tie(f, false)),
    ("tie with a complement", |f| tie(f, true)),
    ("in place", |f| flip(f, false)),
    ("flip", |f| flip(f, true)),
    ("self-flip through two XORs", cascade),
    ("the review reproducer", repro),
    ("a fresh row whose XOR lost its readers", leak),
    ("a raw-odd reader changed in place", |f| odd(f, false)),
    ("a raw-odd reader that hits", |f| odd(f, true)),
];

#[test]
fn replace_reaches_the_xor_readers() {
    for (name, case) in CASES {
        case(Faults::default()).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn the_fault_xor_readers_skipped_fails_every_case() {
    let skip = Faults {
        xor_readers_skipped: true,
        ..Faults::default()
    };
    // the leak case is about what is left behind, and the XOR goes with its reader there
    for (name, case) in CASES.iter().filter(|(n, _)| !n.starts_with("a fresh row")) {
        assert!(
            case(skip).is_err(),
            "{name}: passes with the XOR readers skipped, so it checks nothing"
        );
    }
}

/// A random module of AND and XOR rows over five inputs, with a random `replace(old, new)` where
/// `new` does not depend on `old`: the function after `replace` is that of the substitution.
fn random_case(seed: u64, f: Faults) -> Result<(), String> {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut pick = move |n: usize| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        usize::try_from(s >> 11).unwrap() % n
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut pool: Vec<Lit> = (0..5).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut seen_rows = std::collections::BTreeSet::new();
    for _ in 0..4 + pick(8) {
        let a = pool[pick(pool.len())];
        let b = pool[pick(pool.len())];
        let (a, b) = (
            if pick(2) == 0 { a } else { a.not() },
            if pick(2) == 0 { b } else { b.not() },
        );
        // no equal operands and no equal rows: the open leaves those to its own merges, which
        // this test is not about
        let is_xor = pick(2) == 0;
        let key = if is_xor {
            let (x, y) = (id(a).min(id(b)), id(a).max(id(b)));
            (true, x << 1, y << 1)
        } else {
            (false, a.raw().min(b.raw()), a.raw().max(b.raw()))
        };
        if id(a) == id(b) || !seen_rows.insert(key) {
            continue;
        }
        let g = if is_xor {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        pool.push(g);
    }
    for (k, l) in pool.iter().rev().take(4).enumerate() {
        ir.add_output(m, "o", u32::try_from(k).unwrap(), *l)
            .unwrap();
    }
    let gates = pool.len() - 5;
    if gates == 0 {
        return Ok(());
    }
    let old = pool[5 + pick(gates)];
    let new = pool[pick(pool.len())];
    let new = if pick(2) == 0 { new.not() } else { new };
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
    // the open merges duplicate rows and folds ties: skip a draw that lost a node
    if !net.is_live(id(old)) || !net.is_live(id(new)) {
        return Ok(());
    }
    let new = ll(new);
    // `new` must not read `old` (the open may have merged rows, so look at the session)
    let mut stack = vec![new.node()];
    let mut visited = vec![false; net.num_ids() as usize];
    while let Some(n) = stack.pop() {
        if n == id(old) {
            return Ok(());
        }
        if !std::mem::replace(&mut visited[n as usize], true)
            && let Some(g) = net.gate_of(n)
        {
            stack.extend(g.fanins.map(LocalLit::node));
        }
    }
    let want = to_xag(&net, Some((id(old), new))).simulate(&patterns());
    let had_readers = net.num_fanouts(id(old)) > 0;
    net.replace(id(old), new, true);
    ensure(
        to_xag(&net, None).simulate(&patterns()) == want,
        "the function is that of the substitution",
    )?;
    if had_readers {
        for n in 0..net.num_ids() {
            if let View::Xor(g) = net.body().view(n) {
                ensure(
                    g.iter().all(|x| x >> 1 != id(old)),
                    "a XOR reads the old node",
                )?;
            }
        }
    }
    net.commit().map_err(|e| e.message.clone())?;
    Ok(())
}

const SEEDS: u64 = 3000;

fn failing_seeds(f: Faults) -> usize {
    (1..=SEEDS).filter(|&s| random_case(s, f).is_err()).count()
}

#[test]
fn random_replacements_give_the_function_of_the_substitution() {
    let bad: Vec<(u64, String)> = (1..=SEEDS)
        .filter_map(|s| random_case(s, Faults::default()).err().map(|e| (s, e)))
        .take(5)
        .collect();
    assert!(
        bad.is_empty(),
        "seeds that differ from the substitution: {bad:?}"
    );
}

#[test]
fn every_path_of_the_xor_readers_is_covered_by_a_fault() {
    let skip = Faults {
        xor_readers_skipped: true,
        ..Faults::default()
    };
    let hit_flip = Faults {
        xor_hit_flip_lost: true,
        ..Faults::default()
    };
    let fresh_flip = Faults {
        xor_fresh_flip_lost: true,
        ..Faults::default()
    };
    for (name, f) in [
        ("readers skipped", skip),
        ("hit without its complement", hit_flip),
        ("fresh row without its complement", fresh_flip),
    ] {
        assert!(failing_seeds(f) > 0, "{name}: no random case fails");
    }
    for (name, f) in [
        ("hit without its complement", hit_flip),
        ("fresh row without its complement", fresh_flip),
    ] {
        assert!(
            CASES.iter().any(|(_, case)| case(f).is_err()),
            "{name}: no named case fails"
        );
    }
}

#[test]
fn the_review_reproducer_gives_the_substitution() {
    repro(Faults::default()).unwrap();
}
