//! The Word IR self-check: a pass that breaks refinement, drops care, changes state or leaves
//! the pairing fails the runner; a pass that only fixes don't-care bits passes it.

#![allow(clippy::unwrap_used, reason = "tests")]

use craft_api::diag::Diagnostic;
use craft_db::DpRegionTable;
use craft_kernel::Env;
use craft_pass::{Check, CheckKind, IrKind, OutputBy, Pass, PassMeta, Subject, run_pass};
use craft_word::{Bits, OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr};
use sc_synth::codes::{SYN0002, SYN0003, SYN0004};
use sc_synth::{WordRefinement, WordSubject};

const TOP: &str = "top";

struct Design {
    s: WordSubject,
    m: WModuleId,
}

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn find(ir: &WordIr, m: WModuleId, kind: OpKind) -> OpId {
    *ir.ops_of(m)
        .iter()
        .find(|o| ir.op_kind(**o) == kind)
        .unwrap()
}

/// Adds an op and gives its first result.
fn put(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    val(ir, op)
}

/// `top`: inputs a and b of 8 bits and a clock; y = a & b; q = reg(clk, a). Outputs y and q.
fn design() -> Design {
    let mut ir = WordIr::new();
    let m = ir.add_module(TOP).unwrap();
    let a = put(
        &mut ir,
        m,
        OpSpec::Input {
            name: "a",
            width: 8,
        },
    );
    let b = put(
        &mut ir,
        m,
        OpSpec::Input {
            name: "b",
            width: 8,
        },
    );
    let clk = put(
        &mut ir,
        m,
        OpSpec::Input {
            name: "clk",
            width: 1,
        },
    );
    let and = put(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::And,
            args: &[a, b],
        },
    );
    let q = put(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "q[7:0]",
            clk,
            d: a,
            en: None,
            reset: None,
        },
    );
    put(
        &mut ir,
        m,
        OpSpec::Output {
            name: "y",
            value: and,
        },
    );
    put(
        &mut ir,
        m,
        OpSpec::Output {
            name: "q",
            value: q,
        },
    );
    Design {
        s: WordSubject {
            ir,
            regions: DpRegionTable::default(),
            onehot_conflicts: 1000,
        },
        m,
    }
}

struct Edit<F>(F);

impl<F: FnMut(&mut WordIr)> Pass<WordSubject> for Edit<F> {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("edit", "a test pass", IrKind::Word).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }

    fn run(&mut self, s: &mut WordSubject, _: &mut Env) -> Result<(), Diagnostic> {
        (self.0)(&mut s.ir);
        Ok(())
    }
}

fn env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "word".into();
    env.seed = 1;
    env
}

fn run(d: &mut Design, f: impl FnMut(&mut WordIr)) -> Result<(), Diagnostic> {
    run_pass(&mut env(), &mut Edit(f), &mut d.s, &WordRefinement).map(|_| ())
}

/// Replaces the `and` by an op of `kind` on the same operands.
fn swap_and(kind: OpKind, m: WModuleId) -> impl FnMut(&mut WordIr) {
    move |ir| {
        let and = find(ir, m, OpKind::And);
        let args = ir.op_args(and);
        let new = ir
            .add_op(m, OpSpec::Nary { kind, args: &args }, None, None)
            .unwrap();
        ir.replace_uses(val(ir, and), val(ir, new)).unwrap();
        ir.kill_op(and).unwrap();
    }
}

#[test]
fn a_pass_that_changes_nothing_passes() {
    let mut d = design();
    let before = d.s.clone();
    let mut e = env();
    let r = run_pass(
        &mut e,
        &mut Edit(|_: &mut WordIr| {}),
        &mut d.s,
        &WordRefinement,
    )
    .unwrap();
    assert_eq!(r.patterns, 64);
    assert!(d.s.ir.content_eq(&before.ir));
    let metrics: Vec<_> = e
        .events
        .take_sorted()
        .1
        .into_iter()
        .map(|m| (m.name, m.value))
        .collect();
    assert!(
        metrics.contains(&("synth.edit.ops_before".into(), 7.0)),
        "{metrics:?}"
    );
    assert!(metrics.contains(&("synth.edit.state_ops_after".into(), 1.0)));
}

#[test]
fn a_rewrite_that_keeps_the_function_passes() {
    // a & b == b & a
    let mut d = design();
    let m = d.m;
    run(&mut d, |ir| {
        let and = find(ir, m, OpKind::And);
        let mut args = ir.op_args(and);
        args.reverse();
        let new = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::And,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        ir.replace_uses(val(ir, and), val(ir, new)).unwrap();
        ir.kill_op(and).unwrap();
    })
    .unwrap();
}

#[test]
fn and_turned_into_or_breaks_refinement() {
    let mut d = design();
    let before = d.s.clone();
    let m = d.m;
    let err = run(&mut d, swap_and(OpKind::Or, m)).unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
    assert!(err.message.contains("output y of top"), "{}", err.message);
    assert_eq!(err.payload["unit"], TOP);
    assert_eq!(err.payload["what"], "output y");
    assert!(err.payload["pattern"].as_u64().unwrap() >= 2);
    // The subject is as it was.
    assert!(d.s.ir.content_eq(&before.ir));
}

#[test]
fn a_mismatch_names_the_values_it_saw() {
    let mut d = design();
    let m = d.m;
    // y = 0 for every input: the zeros pattern agrees, the other patterns do not.
    let err = run(&mut d, |ir| {
        let and = find(ir, m, OpKind::And);
        let w = Bits::zero(8);
        let zero = ir.add_op(m, OpSpec::Const(&w), None, None).unwrap();
        ir.replace_uses(val(ir, and), val(ir, zero)).unwrap();
        ir.kill_op(and).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.payload["after"], "0x00");
    assert_ne!(err.payload["before"], "0x00");
}

#[test]
fn dropping_a_care_bit_breaks_refinement() {
    let mut d = design();
    let m = d.m;
    let err = run(&mut d, |ir| {
        let and = find(ir, m, OpKind::And);
        let dc = ir
            .add_op(m, OpSpec::Undef { width: 8 }, None, None)
            .unwrap();
        ir.replace_uses(val(ir, and), val(ir, dc)).unwrap();
        ir.kill_op(and).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
    // Pattern 0 already shows it: the value before cares about every bit.
    assert_eq!(err.payload["pattern"], 0);
    assert!(
        err.payload["after"]
            .as_str()
            .unwrap()
            .contains("with care 0x00")
    );
}

#[test]
fn fixing_a_dont_care_bit_is_a_refinement() {
    // Before: y = undef. After: y = 5.
    let mut ir = WordIr::new();
    let m = ir.add_module(TOP).unwrap();
    let dc = ir
        .add_op(m, OpSpec::Undef { width: 8 }, None, None)
        .unwrap();
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: val(&ir, dc),
        },
        None,
        None,
    )
    .unwrap();
    let mut s = WordSubject {
        ir,
        regions: DpRegionTable::default(),
        onehot_conflicts: 1000,
    };
    run_pass(
        &mut env(),
        &mut Edit(|ir: &mut WordIr| {
            let five = Bits::from_u64(8, 5).unwrap();
            let c = ir.add_op(m, OpSpec::Const(&five), None, None).unwrap();
            ir.replace_uses(val(ir, dc), val(ir, c)).unwrap();
            ir.kill_op(dc).unwrap();
        }),
        &mut s,
        &WordRefinement,
    )
    .unwrap();
}

#[test]
fn a_changed_register_input_breaks_refinement() {
    let mut d = design();
    let m = d.m;
    let err = run(&mut d, |ir| {
        let reg = find(ir, m, OpKind::Reg);
        let b = val(ir, ir.ops_of(m)[1]);
        ir.set_arg(reg, 1, b).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
    assert!(
        err.payload["what"]
            .as_str()
            .unwrap()
            .contains("next state of word.reg \"q[7:0]\""),
        "{}",
        err.payload
    );
}

#[test]
fn a_removed_register_cannot_be_paired() {
    let mut d = design();
    let m = d.m;
    let err = run(&mut d, |ir| {
        let reg = find(ir, m, OpKind::Reg);
        let a = val(ir, ir.ops_of(m)[0]);
        ir.replace_uses(val(ir, reg), a).unwrap();
        ir.kill_op(reg).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0003.as_str());
    assert!(err.message.contains("is missing"), "{}", err.message);
    assert!(err.message.contains("word.reg"));
}

#[test]
fn an_added_register_cannot_be_paired() {
    let mut d = design();
    let m = d.m;
    let err = run(&mut d, |ir| {
        let ops = ir.ops_of(m);
        let (a, clk) = (val(ir, ops[0]), val(ir, ops[2]));
        ir.add_op(
            m,
            OpSpec::Reg {
                name: "extra[7:0]",
                clk,
                d: a,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0003.as_str());
    assert!(err.message.contains("is new"), "{}", err.message);
}

/// Breaks when an instance is paired by its position alone: another module with the same ports
/// would then pass.
#[test]
fn an_instance_of_another_module_cannot_be_paired() {
    let mut d = design();
    let m = d.m;
    let ir = &mut d.s.ir;
    let [one, other] = ["one", "other"].map(|name| {
        let c = ir.add_module(name).unwrap();
        let x = put(
            ir,
            c,
            OpSpec::Input {
                name: "x",
                width: 8,
            },
        );
        put(
            ir,
            c,
            OpSpec::Output {
                name: "z",
                value: x,
            },
        );
        c
    });
    let a = val(ir, ir.ops_of(m)[0]);
    let inst = OpSpec::Inst {
        callee: one,
        name: "u",
        args: &[a],
    };
    let z = put(ir, m, inst);
    put(
        ir,
        m,
        OpSpec::Output {
            name: "z",
            value: z,
        },
    );
    let swap = |callee| {
        move |ir: &mut WordIr| {
            let old = find(ir, m, OpKind::Inst);
            let args = ir.op_args(old);
            let spec = OpSpec::Inst {
                callee,
                name: "u",
                args: &args,
            };
            let new = ir.add_op(m, spec, None, None).unwrap();
            ir.replace_uses(val(ir, old), val(ir, new)).unwrap();
            ir.kill_op(old).unwrap();
        }
    };
    // The same module again is no change.
    run(&mut d, swap(one)).unwrap();
    let err = run(&mut d, swap(other)).unwrap_err();
    assert_eq!(err.code().as_str(), SYN0003.as_str());
    assert!(
        err.message
            .contains("result 0 of word.inst \"#0 of one\" is missing"),
        "{}",
        err.message
    );
}

#[test]
fn a_new_module_cannot_be_paired() {
    let mut d = design();
    let err = run(&mut d, |ir| {
        ir.add_module("extra").unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0003.as_str());
    assert!(err.message.contains("extra"));
}

#[test]
fn a_module_that_cannot_be_evaluated_is_syn0004() {
    // A cycle that only the evaluator sees: the check is called without the verifier.
    let mut d = design();
    let m = d.m;
    let mut cyc = d.s.clone();
    let and = find(&cyc.ir, m, OpKind::And);
    cyc.ir.set_arg(and, 0, val(&cyc.ir, and)).unwrap();
    let err = WordRefinement
        .check(&cyc, &d.s, &(), &env(), 4)
        .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0004.as_str());
    assert!(
        err.message.contains("top before the pass"),
        "{}",
        err.message
    );
    assert_eq!(err.payload["code"], "WRD0104");
    // And the other way round.
    let err = WordRefinement
        .check(&d.s, &cyc, &(), &env(), 4)
        .unwrap_err();
    assert_eq!(err.payload["side"], "after");
    d.s = cyc;
}

#[test]
fn the_same_seed_and_step_give_the_same_mismatch() {
    let one = || {
        let mut d = design();
        let m = d.m;
        run(&mut d, swap_and(OpKind::Or, m)).unwrap_err().payload
    };
    assert_eq!(one(), one());
}

#[test]
fn the_pattern_count_decides_how_many_patterns_run() {
    // Every pattern but the 6th agrees is not constructible; instead check that the work is
    // charged per pattern.
    let mut d = design();
    let mut e = env();
    e.knobs.insert(
        "synth.self_check_patterns".into(),
        craft_api::knob::KnobValue::Int(3),
    );
    let one = d.s.work();
    let r = run_pass(
        &mut e,
        &mut Edit(|_: &mut WordIr| {}),
        &mut d.s,
        &WordRefinement,
    )
    .unwrap();
    assert_eq!(r.patterns, 3);
    assert_eq!(r.work, 2 * one * 4);
}

// ---- memories are state -------------------------------------------------------------------

/// `top`: a clock, an address `a` of 2 bits, data `d` and `e` of 4 bits, an enable `s`; a memory
/// `mem` of 3 rows of 4 bits with two write ports (data `d` then `e`, full masks, priorities 0 and
/// 1) and a read port at `a`, which is the output `r`.
#[allow(
    clippy::many_single_char_names,
    reason = "inputs a, d, e, s and the clock"
)]
fn memory_design() -> Design {
    let mut ir = WordIr::new();
    let m = ir.add_module(TOP).unwrap();
    let mut input = |name: &str, width: u32| put(&mut ir, m, OpSpec::Input { name, width });
    let clk = input("clk", 1);
    let a = input("a", 2);
    let d = input("d", 4);
    let e = input("e", 4);
    let s = input("s", 1);
    let mem = put(
        &mut ir,
        m,
        OpSpec::Memory {
            name: "mem[0:2][3:0]",
            rows: 3,
            width: 4,
        },
    );
    let ones = put(&mut ir, m, OpSpec::Const(&Bits::from_u64(4, 0xf).unwrap()));
    for (priority, data) in [(0, d), (1, e)] {
        ir.add_op(
            m,
            OpSpec::WritePort {
                mem,
                clk,
                addr: a,
                en: s,
                data,
                mask: ones,
                priority,
            },
            None,
            None,
        )
        .unwrap();
    }
    let r = put(&mut ir, m, OpSpec::ReadPort { mem, addr: a });
    ir.add_op(
        m,
        OpSpec::Output {
            name: "r",
            value: r,
        },
        None,
        None,
    )
    .unwrap();
    Design {
        s: WordSubject {
            ir,
            regions: DpRegionTable::default(),
            onehot_conflicts: 1000,
        },
        m,
    }
}

fn write_ports_of(ir: &WordIr, m: WModuleId) -> Vec<OpId> {
    ir.ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::WritePort)
        .collect()
}

#[test]
fn a_memory_pass_that_changes_nothing_passes_and_a_changed_write_breaks_refinement() {
    let mut d = memory_design();
    run(&mut d, |_| {}).unwrap();
    let m = d.m;
    // The later port takes the data of the earlier one: the contents differ.
    let err = run(&mut d, |ir| {
        let ports = write_ports_of(ir, m);
        let data = ir.op_args(ports[0])[4];
        ir.set_arg(ports[1], 4, data).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
    assert!(
        err.payload["what"]
            .as_str()
            .unwrap()
            .contains("next contents of word.memory \"mem[0:2][3:0]\""),
        "{}",
        err.payload
    );
}

#[test]
fn a_shadowed_write_port_may_go_and_a_live_one_may_not() {
    let m = memory_design().m;
    // The first port is shadowed by the later one (same address, enable and a full mask), so
    // dropping it keeps the contents: the check accepts it.
    let mut d = memory_design();
    run(&mut d, |ir| {
        let ports = write_ports_of(ir, m);
        ir.kill_op(ports[0]).unwrap();
    })
    .unwrap();
    // Dropping the later port leaves the data of the first one: different contents.
    let mut d = memory_design();
    let err = run(&mut d, |ir| {
        let ports = write_ports_of(ir, m);
        ir.kill_op(ports[1]).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
    // The enable of the second port is a free input in the other design: a different enable.
    let mut d = memory_design();
    let err = run(&mut d, |ir| {
        let ports = write_ports_of(ir, m);
        let clk = ir.op_args(ports[1])[1];
        ir.set_arg(ports[1], 3, clk).unwrap();
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
}

#[test]
fn a_rebuilt_port_with_its_priority_passes_and_one_with_another_priority_fails() {
    let m = memory_design().m;
    let rebuild = |priority: u32| {
        move |ir: &mut WordIr| {
            let ports = write_ports_of(ir, m);
            let first = ports[0];
            let args = ir.op_args(first);
            // The first port is rebuilt after the second one, so it has to be given a priority
            // that keeps the order of the ports by priority; the op order is the verifier's.
            ir.kill_op(first).unwrap();
            ir.add_op(
                m,
                OpSpec::WritePort {
                    mem: args[0],
                    clk: args[1],
                    addr: args[2],
                    en: args[3],
                    data: args[4],
                    mask: args[5],
                    priority,
                },
                None,
                None,
            )
            .unwrap();
        }
    };
    // Rebuilt last with priority 2, the data of the first port would win: a different memory.
    let mut d = memory_design();
    let err = run(&mut d, rebuild(2)).unwrap_err();
    assert_eq!(err.code().as_str(), SYN0002.as_str());
}

#[test]
fn a_memory_that_is_removed_or_added_cannot_be_paired() {
    let m = memory_design().m;
    let mut d = memory_design();
    let err = run(&mut d, |ir| {
        let mem = find(ir, m, OpKind::Memory);
        ir.add_op(
            m,
            OpSpec::Memory {
                name: "other[0:0][0:0]",
                rows: 1,
                width: 1,
            },
            None,
            None,
        )
        .unwrap();
        let _ = mem;
    })
    .unwrap_err();
    assert_eq!(err.code().as_str(), SYN0003.as_str());
    assert!(err.message.contains("is new"), "{}", err.message);
}
