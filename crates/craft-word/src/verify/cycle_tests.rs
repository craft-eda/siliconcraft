//! Tests of the instance summaries of the cycle search. The reference is the summary as it
//! was before the bitset pass: one search per input.

#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};

use super::{Ctx, Graph, RegReads, Sink, Summary, hierarchy, port_reads, run, summaries_for};
use crate::{OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

/// The summaries of every module and the number of cycle diagnostics, by the bitset pass or,
/// with `reference`, by the per-input search.
fn summaries(ir: &WordIr, reference: bool) -> (Vec<Option<Summary>>, usize) {
    let ctx = Ctx::new(ir);
    let mut sink = Sink::default();
    let f: fn(&Graph, &Ctx<'_>, u32) -> Summary = if reference {
        Graph::reference_summary
    } else {
        Graph::summary
    };
    let s = run(&ctx, &mut sink, true, f);
    let cycles = sink
        .finish()
        .iter()
        .filter(|d| d.code().as_str() == "WRD0104")
        .count();
    (s, cycles)
}

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str) -> ValueId {
    let spec = OpSpec::Input { name, width: 1 };
    let op = ir.add_op(m, spec, None, None).unwrap();
    val(ir, op)
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> OpId {
    ir.add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap()
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, value: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value }, None, None)
        .unwrap();
}

#[test]
fn summary_of_a_loop_reads_every_output_in_it() {
    // x = a & y, y = x ^ c; outputs y and a; b feeds nothing after the rewire.
    let mut ir = WordIr::new();
    let l = ir.add_module("leaf").unwrap();
    let a = input(&mut ir, l, "a");
    let b = input(&mut ir, l, "b");
    let c = input(&mut ir, l, "c");
    let x = nary(&mut ir, l, OpKind::And, &[a, b]);
    let xv = val(&ir, x);
    let y = nary(&mut ir, l, OpKind::Xor, &[xv, c]);
    let v = val(&ir, y);
    output(&mut ir, l, "o", v);
    output(&mut ir, l, "p", a);
    ir.set_arg(x, 1, val(&ir, y)).unwrap();
    let (s, cycles) = summaries(&ir, false);
    assert_eq!(s[l.raw() as usize], Some(vec![vec![0, 1], vec![], vec![0]]));
    assert_eq!(cycles, 1);
    assert_eq!((s, cycles), summaries(&ir, true));
}

#[test]
fn register_and_clock_gate_cut_summary_paths() {
    // o0 = reg(d), o1 = clock_gate(clk, en, te), o2 = d & en.
    let mut ir = WordIr::new();
    let m = ir.add_module("m").unwrap();
    let clk = input(&mut ir, m, "clk");
    let d = input(&mut ir, m, "d");
    let en = input(&mut ir, m, "en");
    let te = input(&mut ir, m, "te");
    let spec = OpSpec::Reg {
        name: "r1",
        clk,
        d,
        en: None,
        reset: None,
    };
    let r = ir.add_op(m, spec, None, None).unwrap();
    let cg = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                name: "c1",
                clk,
                en,
                te,
            },
            None,
            None,
        )
        .unwrap();
    let g = nary(&mut ir, m, OpKind::And, &[d, en]);
    let v = val(&ir, r);
    output(&mut ir, m, "o0", v);
    let v = val(&ir, cg);
    output(&mut ir, m, "o1", v);
    let v = val(&ir, g);
    output(&mut ir, m, "o2", v);
    let (s, cycles) = summaries(&ir, false);
    // clk reaches the gated clock only; d and en reach o2; te reaches nothing.
    assert_eq!(
        s[m.raw() as usize],
        Some(vec![vec![1], vec![2], vec![2], vec![]])
    );
    assert_eq!(cycles, 0);
    assert_eq!((s, cycles), summaries(&ir, true));
}

#[test]
fn library_summary_follows_the_listed_inputs() {
    let mut ir = WordIr::new();
    let c = ir.add_library_module("cell").unwrap();
    let a = input(&mut ir, c, "A");
    let b = input(&mut ir, c, "B");
    for (name, deps) in [("Q", vec![b]), ("R", vec![]), ("S", vec![a, b])] {
        let spec = OpSpec::LibraryOutput {
            name,
            width: 1,
            deps: &deps,
        };
        ir.add_op(c, spec, None, None).unwrap();
    }
    let (s, cycles) = summaries(&ir, false);
    assert_eq!(s[c.raw() as usize], Some(vec![vec![2], vec![0, 2]]));
    assert_eq!(cycles, 0);
    assert_eq!((s, cycles), summaries(&ir, true));
}

/// One module: inputs, the ops, and the output values, as indices into the values made so far.
#[derive(Clone, Debug)]
struct Spec {
    ins: usize,
    /// Kind (0 and, 1 xor, 2 not, 3 reg, 4 clock gate), and two operand indices.
    ops: Vec<(u8, usize, usize)>,
    outs: Vec<usize>,
    pins: Vec<usize>,
    /// Pairs of an op and one of its readers: the op is rewired to read the reader.
    loops: Vec<(usize, usize)>,
    /// Whether the leaf of the chain is a library module.
    library: bool,
}

fn spec() -> impl Strategy<Value = Spec> {
    (
        2usize..6,
        proptest::collection::vec((0u8..5, any::<usize>(), any::<usize>()), 2..14),
        proptest::collection::vec(any::<usize>(), 0..4),
        proptest::collection::vec(any::<usize>(), 6),
        proptest::collection::vec((any::<usize>(), any::<usize>()), 0..4),
        proptest::bool::weighted(0.15),
    )
        .prop_map(|(ins, ops, outs, pins, loops, library)| Spec {
            ins,
            ops,
            outs,
            pins,
            loops,
            library,
        })
}

/// A library module with `n` inputs and some outputs that list inputs as dependencies.
fn library(ir: &mut WordIr, s: &Spec) -> (WModuleId, usize) {
    let m = ir.add_library_module("lib").unwrap();
    let ins: Vec<ValueId> = (0..s.ins).map(|i| input(ir, m, &format!("i{i}"))).collect();
    for k in 0..=s.outs.len() {
        let deps: Vec<ValueId> = ins
            .iter()
            .enumerate()
            .filter(|(i, _)| !(s.pins[(k + i) % s.pins.len()] + k + i).is_multiple_of(3))
            .map(|(_, v)| *v)
            .collect();
        let spec = OpSpec::LibraryOutput {
            name: &format!("o{k}"),
            width: 1,
            deps: &deps,
        };
        ir.add_op(m, spec, None, None).unwrap();
    }
    (m, s.ins)
}

/// Builds a leaf, a middle and a top module, each instantiating the one before. Operands are
/// all one bit wide, so any rewiring is accepted by the builder.
fn build(specs: &[Spec]) -> WordIr {
    let mut ir = WordIr::new();
    let mut callee: Option<(WModuleId, usize)> = None;
    for (k, s) in specs.iter().enumerate() {
        if k == 0 && s.library {
            callee = Some(library(&mut ir, s));
            continue;
        }
        let m = ir.add_module(&format!("m{k}")).unwrap();
        let mut pool: Vec<ValueId> = (0..s.ins)
            .map(|i| input(&mut ir, m, &format!("i{i}")))
            .collect();
        if let Some((c, n)) = callee {
            let pins: Vec<ValueId> = (0..n)
                .map(|i| pool[s.pins[i % s.pins.len()] % pool.len()])
                .collect();
            let spec = OpSpec::Inst {
                callee: c,
                name: "u",
                args: &pins,
            };
            let inst = ir.add_op(m, spec, None, None).unwrap();
            pool.extend(ir.op_results(inst).map(ValueId::new));
        }
        let mut made: Vec<OpId> = Vec::new();
        for (i, &(kind, a, b)) in s.ops.iter().enumerate() {
            // The first operand is mostly the value before, so that cones are deep.
            let x = if i % 2 == 0 {
                *pool.last().unwrap()
            } else {
                pool[a % pool.len()]
            };
            let y = pool[b % pool.len()];
            let op = match kind {
                0 => nary(&mut ir, m, OpKind::And, &[x, y]),
                1 => nary(&mut ir, m, OpKind::Xor, &[x, y]),
                2 => nary(&mut ir, m, OpKind::Not, &[x]),
                3 => {
                    let spec = OpSpec::Reg {
                        name: "r2",
                        clk: pool[0],
                        d: x,
                        en: None,
                        reset: None,
                    };
                    ir.add_op(m, spec, None, None).unwrap()
                }
                _ => {
                    let spec = OpSpec::ClockGate {
                        name: "c2",
                        clk: x,
                        en: y,
                        te: pool[0],
                    };
                    ir.add_op(m, spec, None, None).unwrap()
                }
            };
            made.push(op);
            pool.push(val(&ir, op));
        }
        output(&mut ir, m, "o0", *pool.last().unwrap());
        for (k, &o) in s.outs.iter().enumerate() {
            output(&mut ir, m, &format!("o{}", k + 1), pool[o % pool.len()]);
        }
        // Close loops: an op reads one of its readers instead of its first operand.
        for &(g, r) in &s.loops {
            let g = made[g % made.len()];
            let gv = val(&ir, g);
            let readers: Vec<OpId> = made
                .iter()
                .copied()
                .filter(|&o| ir.op_args(o).contains(&gv))
                .collect();
            if readers.is_empty() {
                continue;
            }
            let reader = readers[r % readers.len()];
            let _ = ir.set_arg(g, 0, val(&ir, reader));
        }
        callee = Some((m, s.ins));
    }
    ir
}

/// The bitset pass gives the summaries and the cycles of the per-input search, also on
/// modules with cycles, registers, clock gates and library modules, and across two levels
/// of hierarchy. At least a quarter of the cases have a cycle and a summary that reaches an
/// output.
#[test]
fn summaries_equal_reference() {
    let mut runner = TestRunner::new(Config {
        cases: 256,
        rng_seed: RngSeed::Fixed(0x0153_0b17),
        ..Config::default()
    });
    let (cases, covered) = (std::cell::Cell::new(0u32), std::cell::Cell::new(0u32));
    runner
        .run(&proptest::collection::vec(spec(), 3), |specs| {
            let ir = build(&specs);
            let new = summaries(&ir, false);
            let old = summaries(&ir, true);
            cases.set(cases.get() + 1);
            if new.1 > 0
                && new
                    .0
                    .iter()
                    .flatten()
                    .flatten()
                    .any(|reached| !reached.is_empty())
            {
                covered.set(covered.get() + 1);
            }
            prop_assert_eq!(new, old);
            Ok(())
        })
        .unwrap();
    let (cases, covered) = (cases.get(), covered.get());
    eprintln!("loop coverage: {covered} of {cases}");
    assert!(
        covered * 4 >= cases,
        "only {covered} of {cases} cases have a cycle and a summary"
    );
}

/// The graph as it was built before the edges were placed by source: all pairs in one list,
/// sorted and deduplicated.
fn build_reference(ctx: &Ctx<'_>, m: u32, summaries: &[Option<Summary>]) -> Graph {
    let ir = ctx.ir;
    let ops = &ctx.ops_by_module[m as usize];
    let mut vals: Vec<u32> = ops.iter().flat_map(|o| ctx.results_of(*o)).collect();
    vals.sort_unstable();
    vals.dedup();
    let node = |v: u32| {
        vals.binary_search(&v)
            .ok()
            .and_then(|i| u32::try_from(i).ok())
    };
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for &o in ops {
        let kind = *ir.ops_kind.get(o);
        let Some(args) = ctx.args_of(o) else {
            continue;
        };
        let res = ctx.results_of(o);
        if kind == OpKind::Inst {
            let callee = ir.ops_attr.get(o)[0];
            let Some(Some(s)) = summaries.get(callee as usize) else {
                continue;
            };
            if s.len() != args.len() {
                continue;
            }
            for (a, outs) in args.iter().zip(s) {
                let Some(src) = node(*a) else { continue };
                for j in outs {
                    let r = res.start.saturating_add(*j);
                    if r < res.end
                        && let Some(dst) = node(r)
                    {
                        edges.push((src, dst));
                    }
                }
            }
            continue;
        }
        for (i, a) in args.iter().enumerate() {
            let keep = match kind {
                OpKind::Reg | OpKind::Latch => false,
                OpKind::ClockGate => i == 0,
                _ => true,
            };
            if !keep {
                continue;
            }
            let Some(src) = node(*a) else { continue };
            for r in res.clone() {
                if let Some(dst) = node(r) {
                    edges.push((src, dst));
                }
            }
        }
    }
    edges.sort_unstable();
    edges.dedup();
    let mut offsets = vec![0usize; vals.len() + 1];
    for (s, _) in &edges {
        offsets[*s as usize + 1] += 1;
    }
    for i in 0..vals.len() {
        offsets[i + 1] += offsets[i];
    }
    let targets = edges.iter().map(|e| e.1).collect();
    Graph {
        rank: crate::rank::ValueRank::new(vals),
        offsets,
        targets,
    }
}

/// The graph of every module, built by the counting pass, equals the graph of the pair list:
/// the same values, offsets and targets, so the same rows in the same order.
#[test]
fn graph_equals_pair_list_reference() {
    let mut runner = TestRunner::new(Config {
        cases: 256,
        rng_seed: RngSeed::Fixed(0x0174_0b17),
        ..Config::default()
    });
    runner
        .run(&proptest::collection::vec(spec(), 3), |specs| {
            let ir = build(&specs);
            let ctx = Ctx::new(&ir);
            let (order, _) = hierarchy(&ctx, &mut Sink::default());
            let mut summaries: Vec<Option<Summary>> = vec![None; ctx.mods as usize];
            for m in order {
                let new = Graph::build(&ctx, m, &summaries);
                let old = build_reference(&ctx, m, &summaries);
                prop_assert_eq!(new.rank.values(), old.rank.values());
                prop_assert_eq!(&new.offsets, &old.offsets);
                prop_assert_eq!(&new.targets, &old.targets);
                summaries[m as usize] = Some(new.summary(&ctx, m));
            }
            Ok(())
        })
        .unwrap();
}

/// One output `o` that is a register of the given reset, over the inputs clk, d, en, rst and a constant reset value.
fn reg_module(ir: &mut WordIr, name: &str, kind: Option<ResetKind>) -> WModuleId {
    let m = ir.add_module(name).unwrap();
    let clk = input(ir, m, "clk");
    let d = input(ir, m, "d");
    let en = input(ir, m, "en");
    let rst = input(ir, m, "rst");
    let zero = crate::Bits::zero(1);
    let k = ir.add_op(m, OpSpec::Const(&zero), None, None).unwrap();
    let rv = val(ir, k);
    let spec = OpSpec::Reg {
        name: "r",
        clk,
        d,
        en: Some(en),
        reset: kind.map(|kind| Reset {
            kind,
            signal: rst,
            value: rv,
        }),
    };
    let r = ir.add_op(m, spec, None, None).unwrap();
    let v = val(ir, r);
    output(ir, m, "o", v);
    m
}

/// A module that instantiates `callee` on five fresh inputs and outputs its result.
fn wrap(ir: &mut WordIr, name: &str, callee: WModuleId) -> WModuleId {
    let m = ir.add_module(name).unwrap();
    let pins: Vec<ValueId> = (0..4).map(|i| input(ir, m, &format!("p{i}"))).collect();
    let spec = OpSpec::Inst {
        callee,
        name: "u",
        args: &pins,
    };
    let i = ir.add_op(m, spec, None, None).unwrap();
    let v = val(ir, i);
    output(ir, m, "o", v);
    m
}

#[test]
fn port_reads_with_the_cycle_rule_equals_the_run() {
    let mut runner = TestRunner::new(Config {
        cases: 256,
        rng_seed: RngSeed::Fixed(0x0175_0b17),
        ..Config::default()
    });
    runner
        .run(&proptest::collection::vec(spec(), 3), |specs| {
            let ir = build(&specs);
            let (all, _) = summaries(&ir, false);
            let mods: Vec<WModuleId> = (0..u32::try_from(all.len()).unwrap())
                .map(WModuleId::new)
                .collect();
            let got = port_reads(&ir, RegReads::Nothing, &mods);
            for (m, g) in all.iter().zip(&got) {
                prop_assert_eq!(m.clone().unwrap_or_default(), g.clone());
            }
            // The top alone gives the same summary and nothing is lost below it.
            let top = *mods.last().unwrap();
            let one = port_reads(&ir, RegReads::Nothing, &[top]);
            prop_assert_eq!(&one[0], &got[top.index()]);
            Ok(())
        })
        .unwrap();
}

#[test]
fn async_reset_register_reads_its_reset_only() {
    let mut ir = WordIr::new();
    let a = reg_module(&mut ir, "a", Some(ResetKind::Async));
    let s = reg_module(&mut ir, "s", Some(ResetKind::Sync));
    let n = reg_module(&mut ir, "n", None);
    let got = port_reads(&ir, RegReads::AsyncReset, &[a, s, n]);
    // Ports: clk, d, en, rst.
    assert_eq!(got[0], vec![vec![], vec![], vec![], vec![0]]);
    assert_eq!(got[1], vec![Vec::<u32>::new(); 4]);
    assert_eq!(got[2], vec![Vec::<u32>::new(); 4]);
    let cut = port_reads(&ir, RegReads::Nothing, &[a]);
    assert_eq!(cut[0], vec![Vec::<u32>::new(); 4]);
}

#[test]
fn async_reset_read_passes_two_levels_of_instances() {
    let mut ir = WordIr::new();
    let leaf = reg_module(&mut ir, "leaf", Some(ResetKind::Async));
    let mid = wrap(&mut ir, "mid", leaf);
    let top = wrap(&mut ir, "top", mid);
    let got = port_reads(&ir, RegReads::AsyncReset, &[top]);
    assert_eq!(got[0], vec![vec![], vec![], vec![], vec![0]]);
    let cut = port_reads(&ir, RegReads::Nothing, &[top]);
    assert_eq!(cut[0], vec![Vec::<u32>::new(); 4]);
}

#[test]
fn port_reads_makes_no_summary_of_a_module_that_no_wanted_one_reaches() {
    let mut ir = WordIr::new();
    let leaf = reg_module(&mut ir, "leaf", Some(ResetKind::Async));
    let other = reg_module(&mut ir, "other", Some(ResetKind::Async));
    let mid = wrap(&mut ir, "mid", leaf);
    let top = wrap(&mut ir, "top", mid);
    let s = summaries_for(&ir, RegReads::AsyncReset, &[mid]);
    assert!(s[leaf.index()].is_some() && s[mid.index()].is_some());
    assert!(s[other.index()].is_none() && s[top.index()].is_none());
}
