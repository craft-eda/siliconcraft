//! Tests of the bit rules of the cycle search: the table of the format page against the code,
//! the reads of every op against the definitions of the page, one ring through each kind of
//! op that loops and one that does not, and the size of the graph.

#![allow(
    clippy::many_single_char_names,
    clippy::type_complexity,
    clippy::too_many_lines,
    reason = "literals and ids read best as a, b, c, m, n; a case is a table row"
)]

use std::collections::{BTreeMap, BTreeSet};

use super::Ctx;
use super::bit_tests::{add, callee, extract, nary, ring, run_cycles, val};
use super::bitcycle::{LAST_SIZE, Memo, rule_of};
use crate::{Bits, OpKind, OpSpec, Ty, ValueId, WModuleId, WordIr};

const PAGE: &str = "/../../docs/site/src/content/docs/formats/word-text.md";

/// The rows `| `op` | rule | ... |` of the section "Combinational cycles" of the page.
fn page_rules() -> BTreeMap<String, String> {
    let path = format!("{}{PAGE}", crate::manifest_dir());
    let page = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let (_, rest) = page.split_once("## Combinational cycles").unwrap();
    let section = rest.split("\n## ").next().unwrap();
    let mut rules = BTreeMap::new();
    for line in section.lines() {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.len() < 4 {
            continue;
        }
        let (Some(op), Some(rule)) = (
            cells[1].strip_prefix('`').and_then(|c| c.strip_suffix('`')),
            cells[2].strip_prefix('`').and_then(|c| c.strip_suffix('`')),
        ) else {
            continue;
        };
        assert!(
            rules.insert(op.to_owned(), rule.to_owned()).is_none(),
            "{op} twice"
        );
    }
    rules
}

#[test]
fn the_rule_of_every_op_is_the_rule_of_the_page() {
    let page = page_rules();
    let mut seen = BTreeSet::new();
    for kind in OpKind::ALL {
        let op = kind.name().strip_prefix("word.").unwrap();
        assert_eq!(
            page.get(op).map(String::as_str),
            Some(rule_of(kind, false).name()),
            "the rule of `{op}`"
        );
        seen.insert(op.to_owned());
    }
    assert_eq!(
        page.get("output.lib").map(String::as_str),
        Some(rule_of(OpKind::Output, true).name())
    );
    seen.insert("output.lib".to_owned());
    let listed: BTreeSet<String> = page.keys().cloned().collect();
    assert_eq!(listed, seen, "the page lists exactly the ops");
}

/// A case of the table of reads: the widths of the operands, the way to make the op, and the
/// operand bits that result bit `j` reads, written from the page.
struct Case {
    op: &'static str,
    ins: Vec<u32>,
    make: Box<dyn Fn(&mut WordIr, WModuleId, &[ValueId]) -> ValueId>,
    reads: Box<dyn Fn(u32) -> Vec<(usize, u32)>>,
}

fn bits(port: usize, w: u32, f: impl Fn(u32) -> bool) -> Vec<(usize, u32)> {
    (0..w).filter(|b| f(*b)).map(|b| (port, b)).collect()
}

fn k(ir: &mut WordIr, m: WModuleId, w: u32, v: u64) -> ValueId {
    let c = Bits::from_u64(w, v).unwrap();
    add(ir, m, OpSpec::Const(&c))
}

fn nary_case(
    op: &'static str,
    kind: OpKind,
    ins: Vec<u32>,
    reads: fn(u32, &[u32]) -> Vec<(usize, u32)>,
) -> Case {
    let widths = ins.clone();
    Case {
        op,
        ins,
        make: Box::new(move |ir, m, x| nary(ir, m, kind, x)),
        reads: Box::new(move |j| reads(j, &widths)),
    }
}

fn cases() -> Vec<Case> {
    let prefix = |j: u32, ws: &[u32]| -> Vec<(usize, u32)> {
        (0..ws.len())
            .flat_map(|p| bits(p, ws[p], |b| b <= j))
            .collect()
    };
    let same =
        |j: u32, ws: &[u32]| -> Vec<(usize, u32)> { (0..ws.len()).map(|p| (p, j)).collect() };
    let all = |_j: u32, ws: &[u32]| -> Vec<(usize, u32)> {
        (0..ws.len())
            .flat_map(|p| bits(p, ws[p], |_| true))
            .collect()
    };
    let mut v = vec![
        nary_case("add", OpKind::Add, vec![3, 3], prefix),
        nary_case("sub", OpKind::Sub, vec![3, 3], prefix),
        nary_case("mul", OpKind::Mul, vec![3, 3], prefix),
        nary_case("neg", OpKind::Neg, vec![3], prefix),
        nary_case("divu", OpKind::DivU, vec![2, 2], all),
        nary_case("divs", OpKind::DivS, vec![2, 2], all),
        nary_case("modu", OpKind::ModU, vec![2, 2], all),
        nary_case("mods", OpKind::ModS, vec![2, 2], all),
        nary_case("and", OpKind::And, vec![2, 2], same),
        nary_case("or", OpKind::Or, vec![2, 2], same),
        nary_case("xor", OpKind::Xor, vec![2, 2], same),
        nary_case("not", OpKind::Not, vec![2], same),
        nary_case("and_r", OpKind::AndR, vec![3], all),
        nary_case("or_r", OpKind::OrR, vec![3], all),
        nary_case("xor_r", OpKind::XorR, vec![3], all),
        nary_case("concat", OpKind::Concat, vec![1, 2], |j, _| {
            // The first operand is the most significant.
            if j == 2 { vec![(0, 0)] } else { vec![(1, j)] }
        }),
    ];
    // The select is bit 0; the data operands have 2 bits.
    v.push(Case {
        op: "tristate",
        ins: vec![1, 2],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Tristate {
                    en: x[0],
                    data: x[1],
                },
            )
        }),
        reads: Box::new(|j| vec![(0, 0), (1, j)]),
    });
    v.push(Case {
        op: "mux",
        ins: vec![1, 2, 2],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Mux {
                    sel: x[0],
                    t: x[1],
                    f: x[2],
                },
            )
        }),
        reads: Box::new(|j| vec![(0, 0), (1, j), (2, j)]),
    });
    v.push(Case {
        op: "onehot_mux",
        ins: vec![2, 2, 2],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::OnehotMux {
                    sel: x[0],
                    data: &[x[1], x[2]],
                },
            )
        }),
        reads: Box::new(|j| vec![(0, 0), (0, 1), (1, j), (2, j)]),
    });
    v.push(Case {
        op: "icmp",
        ins: vec![2, 2],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Icmp {
                    pred: crate::Pred::Eq,
                    a: x[0],
                    b: x[1],
                },
            )
        }),
        reads: Box::new(|_| vec![(0, 0), (0, 1), (1, 0), (1, 1)]),
    });
    v.push(Case {
        op: "extract",
        ins: vec![4],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Extract {
                    a: x[0],
                    low: 1,
                    width: 2,
                },
            )
        }),
        reads: Box::new(|j| vec![(0, 1 + j)]),
    });
    v.push(Case {
        op: "replicate",
        ins: vec![2],
        make: Box::new(|ir, m, x| add(ir, m, OpSpec::Replicate { a: x[0], count: 2 })),
        reads: Box::new(|j| vec![(0, j % 2)]),
    });
    v.push(Case {
        op: "zext",
        ins: vec![2],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Ext {
                    kind: OpKind::Zext,
                    a: x[0],
                    width: 4,
                },
            )
        }),
        reads: Box::new(|j| if j < 2 { vec![(0, j)] } else { Vec::new() }),
    });
    v.push(Case {
        op: "sext",
        ins: vec![2],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Ext {
                    kind: OpKind::Sext,
                    a: x[0],
                    width: 4,
                },
            )
        }),
        reads: Box::new(|j| vec![(0, j.min(1))]),
    });
    // Shifts by a constant 1 of a 3-bit value.
    for (op, kind) in [
        ("shl", OpKind::Shl),
        ("shru", OpKind::ShrU),
        ("shrs", OpKind::ShrS),
    ] {
        v.push(Case {
            op: Box::leak(format!("{op}.const").into_boxed_str()),
            ins: vec![3],
            make: Box::new(move |ir, m, x| {
                let one = k(ir, m, 3, 1);
                nary(ir, m, kind, &[x[0], one])
            }),
            reads: Box::new(move |j| match kind {
                OpKind::Shl => {
                    if j >= 1 {
                        vec![(0, j - 1)]
                    } else {
                        Vec::new()
                    }
                }
                OpKind::ShrU => {
                    if j + 1 < 3 {
                        vec![(0, j + 1)]
                    } else {
                        Vec::new()
                    }
                }
                _ => vec![(0, (j + 1).min(2))],
            }),
        });
        v.push(Case {
            op: Box::leak(format!("{op}.var").into_boxed_str()),
            ins: vec![3, 3],
            make: Box::new(move |ir, m, x| nary(ir, m, kind, x)),
            reads: Box::new(move |j| {
                let mut r = bits(1, 3, |_| true);
                if kind == OpKind::Shl {
                    r.extend(bits(0, 3, |b| b <= j));
                } else {
                    r.extend(bits(0, 3, |b| b >= j));
                }
                r
            }),
        });
    }
    v.push(Case {
        op: "array_create",
        ins: vec![2, 2],
        make: Box::new(|ir, m, x| {
            let arr = add(ir, m, OpSpec::ArrayCreate { args: x });
            add(
                ir,
                m,
                OpSpec::Bitcast {
                    a: arr,
                    to: Ty::Int(4),
                },
            )
        }),
        reads: Box::new(|j| vec![(j as usize / 2, j % 2)]),
    });
    v.push(Case {
        op: "array_get",
        ins: vec![4, 2],
        make: Box::new(|ir, m, x| {
            let arr = add(
                ir,
                m,
                OpSpec::Bitcast {
                    a: x[0],
                    to: Ty::array(2, 2).unwrap(),
                },
            );
            add(ir, m, OpSpec::ArrayGet { a: arr, i: x[1] })
        }),
        reads: Box::new(|j| vec![(0, j), (0, 2 + j), (1, 0), (1, 1)]),
    });
    v.push(Case {
        op: "array_inject",
        ins: vec![4, 1, 2],
        make: Box::new(|ir, m, x| {
            let arr = add(
                ir,
                m,
                OpSpec::Bitcast {
                    a: x[0],
                    to: Ty::array(2, 2).unwrap(),
                },
            );
            let put = add(
                ir,
                m,
                OpSpec::ArrayInject {
                    a: arr,
                    i: x[1],
                    v: x[2],
                },
            );
            add(
                ir,
                m,
                OpSpec::Bitcast {
                    a: put,
                    to: Ty::Int(4),
                },
            )
        }),
        reads: Box::new(|j| vec![(0, j), (1, 0), (2, j % 2)]),
    });
    v.push(Case {
        op: "shiftx.const",
        ins: vec![4],
        make: Box::new(|ir, m, x| {
            let one = k(ir, m, 3, 1);
            add(
                ir,
                m,
                OpSpec::Shiftx {
                    a: x[0],
                    start: one,
                    width: 2,
                },
            )
        }),
        reads: Box::new(|j| vec![(0, j + 1)]),
    });
    v.push(Case {
        op: "shiftx.const.wide",
        ins: vec![3],
        make: Box::new(|ir, m, x| {
            let one = k(ir, m, 3, 1);
            add(
                ir,
                m,
                OpSpec::Shiftx {
                    a: x[0],
                    start: one,
                    width: 4,
                },
            )
        }),
        reads: Box::new(|j| {
            if j + 1 < 3 {
                vec![(0, j + 1)]
            } else {
                Vec::new()
            }
        }),
    });
    v.push(Case {
        op: "shiftx.var",
        ins: vec![3, 2],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Shiftx {
                    a: x[0],
                    start: x[1],
                    width: 2,
                },
            )
        }),
        reads: Box::new(|j| {
            let mut r = bits(1, 2, |_| true);
            r.extend(bits(0, 3, |b| b >= j));
            r
        }),
    });
    v.push(Case {
        op: "shiftx.var.wide",
        ins: vec![2, 2],
        make: Box::new(|ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Shiftx {
                    a: x[0],
                    start: x[1],
                    width: 4,
                },
            )
        }),
        reads: Box::new(|j| {
            let mut r = bits(1, 2, |_| true);
            r.extend(bits(0, 2, |b| b >= j));
            r
        }),
    });
    v
}

/// The (input bit, output bit) pairs of module `m` with the bit summary.
fn pairs(ir: &WordIr, m: WModuleId) -> BTreeSet<(u32, u32)> {
    let ctx = Ctx::new(ir);
    let mut memo = Memo::new(ctx.mods);
    memo.ensure(&ctx, m.raw());
    memo.get(m.raw()).unwrap().pairs()
}

#[test]
fn the_reads_of_every_op_are_the_definitions_of_the_page() {
    for case in cases() {
        let mut ir = WordIr::new();
        let m = ir.add_module("t").unwrap();
        let ports: Vec<ValueId> = case
            .ins
            .iter()
            .enumerate()
            .map(|(i, w)| {
                add(
                    &mut ir,
                    m,
                    OpSpec::Input {
                        name: &format!("i{i}"),
                        width: *w,
                    },
                )
            })
            .collect();
        let y = (case.make)(&mut ir, m, &ports);
        add(
            &mut ir,
            m,
            OpSpec::Output {
                name: "y",
                value: y,
            },
        );
        let offset: Vec<u32> = case
            .ins
            .iter()
            .scan(0, |at, w| {
                let o = *at;
                *at += w;
                Some(o)
            })
            .collect();
        let w = ir.value_width(y);
        let mut want = BTreeSet::new();
        for j in 0..w {
            for (p, b) in (case.reads)(j) {
                want.insert((offset[p] + b, j));
            }
        }
        assert_eq!(pairs(&ir, m), want, "the reads of `{}`", case.op);
    }
}

#[test]
fn registers_and_latches_read_nothing_and_a_clock_gate_reads_its_clock() {
    let mut ir = WordIr::new();
    let m = ir.add_module("t").unwrap();
    let clk = add(
        &mut ir,
        m,
        OpSpec::Input {
            name: "clk",
            width: 1,
        },
    );
    let d = add(
        &mut ir,
        m,
        OpSpec::Input {
            name: "d",
            width: 2,
        },
    );
    let en = add(
        &mut ir,
        m,
        OpSpec::Input {
            name: "en",
            width: 1,
        },
    );
    let te = add(
        &mut ir,
        m,
        OpSpec::Input {
            name: "te",
            width: 1,
        },
    );
    let q = add(
        &mut ir,
        m,
        OpSpec::Reg {
            name: "q[1:0]",
            clk,
            d,
            en: None,
            reset: None,
        },
    );
    let l = add(
        &mut ir,
        m,
        OpSpec::Latch {
            name: "l[1:0]",
            en: clk,
            d,
        },
    );
    let g = add(
        &mut ir,
        m,
        OpSpec::ClockGate {
            name: "g",
            clk,
            en,
            te,
        },
    );
    add(
        &mut ir,
        m,
        OpSpec::Output {
            name: "q",
            value: q,
        },
    );
    add(
        &mut ir,
        m,
        OpSpec::Output {
            name: "l",
            value: l,
        },
    );
    add(
        &mut ir,
        m,
        OpSpec::Output {
            name: "g",
            value: g,
        },
    );
    // Input bits: clk 0, d 1..2, en 3, te 4. Output bits: q 0..1, l 2..3, g 4.
    let want: BTreeSet<(u32, u32)> = [(0, 4)].into();
    assert_eq!(pairs(&ir, m), want);
}

#[test]
fn a_library_output_reads_every_bit_of_its_listed_inputs() {
    let mut ir = WordIr::new();
    let c = ir.add_library_module("cell").unwrap();
    let a = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "A",
            width: 2,
        },
    );
    let b = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "B",
            width: 2,
        },
    );
    let _ = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "C",
            width: 2,
        },
    );
    let _ = a;
    add(
        &mut ir,
        c,
        OpSpec::LibraryOutput {
            name: "Y",
            width: 2,
            deps: &[b],
        },
    );
    let want: BTreeSet<(u32, u32)> = [(2, 0), (2, 1), (3, 0), (3, 1)].into();
    assert_eq!(pairs(&ir, c), want);
}

// ----- rings -----

/// Feeds bit `out` of the result of the instance to bit `bit` of input `port`.
type Feed = (u32, usize, u32);

/// A parent with an instance of `c` whose arguments are inputs of the parent, except that bit
/// `bit` of argument `port` is bit `out` of the first result. Returns the `WRD0104` messages.
fn ring_of(ir: &mut WordIr, c: WModuleId, ins: &[u32], feed: Feed) -> Vec<String> {
    let t = ir.add_module("top").unwrap();
    let args: Vec<ValueId> = ins
        .iter()
        .enumerate()
        .map(|(i, w)| {
            add(
                ir,
                t,
                OpSpec::Input {
                    name: &format!("p{i}"),
                    width: *w,
                },
            )
        })
        .collect();
    let inst = ir
        .add_op(
            t,
            OpSpec::Inst {
                callee: c,
                name: "u",
                args: &args,
            },
            None,
            None,
        )
        .unwrap();
    let y = val(ir, inst);
    let (out, port, bit) = feed;
    let from = extract(ir, t, y, out);
    let w = ins[port];
    let joined = if w == 1 {
        from
    } else {
        let parts: Vec<ValueId> = (0..w)
            .rev()
            .map(|b| {
                if b == bit {
                    from
                } else {
                    extract(ir, t, args[port], b)
                }
            })
            .collect();
        nary(ir, t, OpKind::Concat, &parts)
    };
    ir.set_arg(inst, u32::try_from(port).unwrap(), joined)
        .unwrap();
    add(
        ir,
        t,
        OpSpec::Output {
            name: "o",
            value: y,
        },
    );
    run_cycles(ir).0
}

/// A ring case: the callee is built by `body` from inputs of the widths `ins`; each feed of
/// `pos` closes a loop of bits and each feed of `neg` does not.
struct Ring {
    op: &'static str,
    ins: Vec<u32>,
    body: Box<dyn Fn(&mut WordIr, WModuleId, &[ValueId]) -> ValueId>,
    pos: Vec<Feed>,
    neg: Vec<Feed>,
}

fn ring_case(
    op: &'static str,
    ins: &[u32],
    body: impl Fn(&mut WordIr, WModuleId, &[ValueId]) -> ValueId + 'static,
    pos: &[Feed],
    neg: &[Feed],
) -> Ring {
    Ring {
        op,
        ins: ins.to_vec(),
        body: Box::new(body),
        pos: pos.to_vec(),
        neg: neg.to_vec(),
    }
}

fn nary_ring(op: &'static str, kind: OpKind, ins: &[u32], pos: &[Feed], neg: &[Feed]) -> Ring {
    // An op of two operands on one port reads the port twice.
    let twice = ins.len() == 1 && !matches!(kind, OpKind::Neg | OpKind::Not);
    ring_case(
        op,
        ins,
        move |ir, m, x| {
            if twice {
                nary(ir, m, kind, &[x[0], x[0]])
            } else {
                nary(ir, m, kind, x)
            }
        },
        pos,
        neg,
    )
}

/// `y = {f(x[1:0]), x[2]}` for an op `f` of two bits that reads all of them: y[2:1] or y[1]
/// is the result, y[0] the bit of `x` that the op does not read.
fn beside(op: &'static str, kind: OpKind, pos: &[Feed], neg: &[Feed]) -> Ring {
    ring_case(
        op,
        &[3],
        move |ir, m, x| {
            let lo = extract(ir, m, x[0], 0);
            let hi = extract(ir, m, x[0], 1);
            let two = nary(ir, m, OpKind::Concat, &[hi, lo]);
            let r = if matches!(kind, OpKind::AndR | OpKind::OrR | OpKind::XorR) {
                nary(ir, m, kind, &[two])
            } else {
                let q = nary(ir, m, kind, &[two, two]);
                extract(ir, m, q, 0)
            };
            let x2 = extract(ir, m, x[0], 2);
            nary(ir, m, OpKind::Concat, &[r, x2])
        },
        pos,
        neg,
    )
}

fn rings() -> Vec<Ring> {
    let mut v = vec![
        // prefix: y[j] reads x[0..=j]
        nary_ring(
            "add",
            OpKind::Add,
            &[2],
            &[(1, 0, 0), (1, 0, 1)],
            &[(0, 0, 1)],
        ),
        nary_ring("sub", OpKind::Sub, &[2], &[(1, 0, 0)], &[(0, 0, 1)]),
        nary_ring("mul", OpKind::Mul, &[2], &[(1, 0, 0)], &[(0, 0, 1)]),
        nary_ring("neg", OpKind::Neg, &[2], &[(1, 0, 0)], &[(0, 0, 1)]),
        // same: y[j] reads x[j]
        nary_ring("and", OpKind::And, &[2], &[(1, 0, 1)], &[(1, 0, 0)]),
        nary_ring("or", OpKind::Or, &[2], &[(0, 0, 0)], &[(0, 0, 1)]),
        nary_ring("xor", OpKind::Xor, &[2], &[(1, 0, 1)], &[(0, 0, 1)]),
        nary_ring("not", OpKind::Not, &[2], &[(1, 0, 1)], &[(1, 0, 0)]),
        // all: the result bit (y[1] here) reads both bits, y[0] reads x[2] only
        beside("divu", OpKind::DivU, &[(1, 0, 1), (1, 0, 0)], &[(0, 0, 0)]),
        beside("divs", OpKind::DivS, &[(1, 0, 1)], &[(0, 0, 0)]),
        beside("modu", OpKind::ModU, &[(1, 0, 1)], &[(0, 0, 0)]),
        beside("mods", OpKind::ModS, &[(1, 0, 1)], &[(0, 0, 0)]),
        beside("and_r", OpKind::AndR, &[(1, 0, 1), (1, 0, 0)], &[(0, 0, 0)]),
        beside("or_r", OpKind::OrR, &[(1, 0, 1)], &[(0, 0, 0)]),
        beside("xor_r", OpKind::XorR, &[(1, 0, 1)], &[(0, 0, 0)]),
        // shifts by a constant 1 of a 3-bit value
        ring_case(
            "shl.const",
            &[3],
            |ir, m, x| {
                let one = k(ir, m, 3, 1);
                nary(ir, m, OpKind::Shl, &[x[0], one])
            },
            &[(1, 0, 0), (2, 0, 1)],
            &[(1, 0, 1), (0, 0, 0)],
        ),
        ring_case(
            "shru.const",
            &[3],
            |ir, m, x| {
                let one = k(ir, m, 3, 1);
                nary(ir, m, OpKind::ShrU, &[x[0], one])
            },
            &[(0, 0, 1), (1, 0, 2)],
            &[(0, 0, 0), (2, 0, 2)],
        ),
        ring_case(
            "shrs.const",
            &[3],
            |ir, m, x| {
                let one = k(ir, m, 3, 1);
                nary(ir, m, OpKind::ShrS, &[x[0], one])
            },
            &[(2, 0, 2), (1, 0, 2)],
            &[(0, 0, 2), (0, 0, 0)],
        ),
        // variable shifts: x on port 0, the amount on port 1
        nary_ring(
            "shl.var",
            OpKind::Shl,
            &[3, 3],
            &[(2, 0, 0), (0, 1, 2)],
            &[(0, 0, 2), (1, 0, 2)],
        ),
        nary_ring(
            "shru.var",
            OpKind::ShrU,
            &[3, 3],
            &[(0, 0, 2), (2, 1, 0)],
            &[(2, 0, 0), (1, 0, 0)],
        ),
        nary_ring(
            "shrs.var",
            OpKind::ShrS,
            &[3, 3],
            &[(0, 0, 2), (1, 1, 1)],
            &[(2, 0, 0), (1, 0, 0)],
        ),
        // selection
        ring_case(
            "extract",
            &[4],
            |ir, m, x| {
                add(
                    ir,
                    m,
                    OpSpec::Extract {
                        a: x[0],
                        low: 1,
                        width: 2,
                    },
                )
            },
            &[(0, 0, 1), (1, 0, 2)],
            &[(0, 0, 2), (1, 0, 1)],
        ),
        nary_ring(
            "concat",
            OpKind::Concat,
            &[1, 2],
            &[(2, 0, 0), (1, 1, 1)],
            &[(2, 1, 0), (0, 0, 0)],
        ),
        ring_case(
            "replicate",
            &[2],
            |ir, m, x| add(ir, m, OpSpec::Replicate { a: x[0], count: 2 }),
            &[(2, 0, 0), (3, 0, 1)],
            &[(2, 0, 1), (3, 0, 0)],
        ),
        ring_case(
            "zext",
            &[2],
            |ir, m, x| {
                add(
                    ir,
                    m,
                    OpSpec::Ext {
                        kind: OpKind::Zext,
                        a: x[0],
                        width: 4,
                    },
                )
            },
            &[(1, 0, 1)],
            &[(3, 0, 1), (1, 0, 0)],
        ),
        ring_case(
            "sext",
            &[2],
            |ir, m, x| {
                add(
                    ir,
                    m,
                    OpSpec::Ext {
                        kind: OpKind::Sext,
                        a: x[0],
                        width: 4,
                    },
                )
            },
            &[(3, 0, 1), (2, 0, 1)],
            &[(3, 0, 0), (0, 0, 1)],
        ),
        // mux: select x[4], t = x[1:0], f = x[3:2]
        ring_case(
            "mux",
            &[5],
            |ir, m, x| {
                let sel = extract(ir, m, x[0], 4);
                let t = add(
                    ir,
                    m,
                    OpSpec::Extract {
                        a: x[0],
                        low: 0,
                        width: 2,
                    },
                );
                let f = add(
                    ir,
                    m,
                    OpSpec::Extract {
                        a: x[0],
                        low: 2,
                        width: 2,
                    },
                );
                add(ir, m, OpSpec::Mux { sel, t, f })
            },
            &[(0, 0, 4), (1, 0, 3), (0, 0, 0)],
            &[(0, 0, 1), (1, 0, 2), (0, 0, 3)],
        ),
        // onehot_mux: select x[5:4], d0 = x[1:0], d1 = x[3:2]
        ring_case(
            "onehot_mux",
            &[6],
            |ir, m, x| {
                let sel = add(
                    ir,
                    m,
                    OpSpec::Extract {
                        a: x[0],
                        low: 4,
                        width: 2,
                    },
                );
                let d0 = add(
                    ir,
                    m,
                    OpSpec::Extract {
                        a: x[0],
                        low: 0,
                        width: 2,
                    },
                );
                let d1 = add(
                    ir,
                    m,
                    OpSpec::Extract {
                        a: x[0],
                        low: 2,
                        width: 2,
                    },
                );
                add(
                    ir,
                    m,
                    OpSpec::OnehotMux {
                        sel,
                        data: &[d0, d1],
                    },
                )
            },
            &[(0, 0, 5), (1, 0, 3), (0, 0, 2)],
            &[(0, 0, 1), (0, 0, 3), (1, 0, 0)],
        ),
        // tristate: enable x[2], data x[1:0]
        ring_case(
            "tristate",
            &[3],
            |ir, m, x| {
                let en = extract(ir, m, x[0], 2);
                let data = add(
                    ir,
                    m,
                    OpSpec::Extract {
                        a: x[0],
                        low: 0,
                        width: 2,
                    },
                );
                add(ir, m, OpSpec::Tristate { en, data })
            },
            &[(0, 0, 2), (1, 0, 1)],
            &[(0, 0, 1), (1, 0, 0)],
        ),
        // the clock reaches the gated clock; the enables do not
        ring_case(
            "clock_gate",
            &[1, 1, 1],
            |ir, m, x| {
                add(
                    ir,
                    m,
                    OpSpec::ClockGate {
                        name: "g",
                        clk: x[0],
                        en: x[1],
                        te: x[2],
                    },
                )
            },
            &[(0, 0, 0)],
            &[(0, 1, 0), (0, 2, 0)],
        ),
        // state cuts every path
        ring_case(
            "reg",
            &[1, 2],
            |ir, m, x| {
                add(
                    ir,
                    m,
                    OpSpec::Reg {
                        name: "q[1:0]",
                        clk: x[0],
                        d: x[1],
                        en: None,
                        reset: None,
                    },
                )
            },
            &[],
            &[(0, 0, 0), (1, 1, 1)],
        ),
        ring_case(
            "latch",
            &[1, 2],
            |ir, m, x| {
                add(
                    ir,
                    m,
                    OpSpec::Latch {
                        name: "l[1:0]",
                        en: x[0],
                        d: x[1],
                    },
                )
            },
            &[],
            &[(0, 0, 0), (1, 1, 1)],
        ),
    ];
    // Icmp: result bit 0 of `{icmp(x[1:0], x[1:0]), x[2]}` is y[1].
    v.push(ring_case(
        "icmp",
        &[3],
        |ir, m, x| {
            let lo = extract(ir, m, x[0], 0);
            let hi = extract(ir, m, x[0], 1);
            let two = nary(ir, m, OpKind::Concat, &[hi, lo]);
            let r = add(
                ir,
                m,
                OpSpec::Icmp {
                    pred: crate::Pred::Eq,
                    a: two,
                    b: two,
                },
            );
            let x2 = extract(ir, m, x[0], 2);
            nary(ir, m, OpKind::Concat, &[r, x2])
        },
        &[(1, 0, 1), (1, 0, 0)],
        &[(0, 0, 0)],
    ));
    v.push(ring_case(
        "array_create",
        &[2, 2],
        |ir, m, x| {
            let arr = add(ir, m, OpSpec::ArrayCreate { args: x });
            add(
                ir,
                m,
                OpSpec::Bitcast {
                    a: arr,
                    to: Ty::Int(4),
                },
            )
        },
        &[(0, 0, 0), (3, 1, 1)],
        &[(0, 1, 0), (2, 0, 1)],
    ));
    v.push(ring_case(
        "array_get",
        &[4, 2],
        |ir, m, x| {
            let arr = add(
                ir,
                m,
                OpSpec::Bitcast {
                    a: x[0],
                    to: Ty::array(2, 2).unwrap(),
                },
            );
            add(ir, m, OpSpec::ArrayGet { a: arr, i: x[1] })
        },
        &[(0, 0, 0), (0, 0, 2), (1, 1, 0)],
        &[(0, 0, 1), (1, 0, 0)],
    ));
    v.push(ring_case(
        "array_inject",
        &[4, 1, 2],
        |ir, m, x| {
            let arr = add(
                ir,
                m,
                OpSpec::Bitcast {
                    a: x[0],
                    to: Ty::array(2, 2).unwrap(),
                },
            );
            let put = add(
                ir,
                m,
                OpSpec::ArrayInject {
                    a: arr,
                    i: x[1],
                    v: x[2],
                },
            );
            add(
                ir,
                m,
                OpSpec::Bitcast {
                    a: put,
                    to: Ty::Int(4),
                },
            )
        },
        &[(0, 0, 0), (2, 2, 0), (3, 0, 3), (0, 1, 0)],
        &[(0, 0, 1), (0, 0, 2), (2, 0, 0), (1, 2, 0)],
    ));
    v.push(ring_case(
        "shiftx.const",
        &[4],
        |ir, m, x| {
            let one = k(ir, m, 3, 1);
            add(
                ir,
                m,
                OpSpec::Shiftx {
                    a: x[0],
                    start: one,
                    width: 2,
                },
            )
        },
        &[(0, 0, 1), (1, 0, 2)],
        &[(0, 0, 0), (0, 0, 2), (1, 0, 1)],
    ));
    v.push(ring_case(
        "shiftx.var",
        &[3, 2],
        |ir, m, x| {
            add(
                ir,
                m,
                OpSpec::Shiftx {
                    a: x[0],
                    start: x[1],
                    width: 2,
                },
            )
        },
        &[(0, 0, 2), (1, 1, 0)],
        &[(1, 0, 0)],
    ));
    v
}

#[test]
fn a_ring_through_each_op_loops_exactly_when_the_bit_is_read() {
    for r in rings() {
        for (set, expect) in [(&r.pos, 1usize), (&r.neg, 0usize)] {
            for feed in set {
                let mut ir = WordIr::new();
                let c = ir.add_module("c").unwrap();
                let ports: Vec<ValueId> = r
                    .ins
                    .iter()
                    .enumerate()
                    .map(|(i, w)| {
                        add(
                            &mut ir,
                            c,
                            OpSpec::Input {
                                name: &format!("x{i}"),
                                width: *w,
                            },
                        )
                    })
                    .collect();
                let y = (r.body)(&mut ir, c, &ports);
                add(
                    &mut ir,
                    c,
                    OpSpec::Output {
                        name: "y",
                        value: y,
                    },
                );
                let msgs = ring_of(&mut ir, c, &r.ins, *feed);
                assert_eq!(msgs.len(), expect, "{} feed {feed:?}: {msgs:?}", r.op);
            }
        }
    }
}

#[test]
fn a_ring_through_a_library_cell_follows_the_listed_inputs() {
    for (feed_port, expect) in [(0usize, 1usize), (1, 1), (2, 0)] {
        let mut ir = WordIr::new();
        let c = ir.add_library_module("cell").unwrap();
        let a = add(
            &mut ir,
            c,
            OpSpec::Input {
                name: "A",
                width: 2,
            },
        );
        let b = add(
            &mut ir,
            c,
            OpSpec::Input {
                name: "B",
                width: 2,
            },
        );
        let _ = add(
            &mut ir,
            c,
            OpSpec::Input {
                name: "C",
                width: 2,
            },
        );
        add(
            &mut ir,
            c,
            OpSpec::LibraryOutput {
                name: "Y",
                width: 2,
                deps: &[a, b],
            },
        );
        let msgs = ring_of(&mut ir, c, &[2, 2, 2], (1, feed_port, 1));
        assert_eq!(msgs.len(), expect, "port {feed_port}: {msgs:?}");
    }
}

// ----- size -----

#[test]
fn the_graph_does_not_grow_with_the_callee_or_the_number_of_instances() {
    for n in [1usize, 8] {
        let mut ir = WordIr::new();
        // Make the callee large: a chain of 3000 inverters in front of its output.
        let big = ir.add_module("big").unwrap();
        let x = add(
            &mut ir,
            big,
            OpSpec::Input {
                name: "x",
                width: 2,
            },
        );
        let mut t = x;
        for _ in 0..3000 {
            t = nary(&mut ir, big, OpKind::Not, &[t]);
        }
        add(
            &mut ir,
            big,
            OpSpec::Output {
                name: "y",
                value: t,
            },
        );
        ring(&mut ir, big, n);
        LAST_SIZE.with(|s| s.set((0, 0)));
        let (msgs, word) = run_cycles(&ir);
        assert!(word && msgs.len() == 1, "the ring loops by bit: {msgs:?}");
        let (nodes, edges) = LAST_SIZE.with(std::cell::Cell::get);
        // Copying the callee into each instance would give 6000 nodes per instance.
        assert!(nodes < 40 * n + 40, "{nodes} nodes for {n} instances");
        assert!(edges < 80 * n + 80, "{edges} edges for {n} instances");
    }
}

// ----- limits and fallbacks -----

use super::bitcycle::{Limits, TEST_LIMITS};

/// Runs `f` with the limits of the search set, and resets them after.
fn with_limits<T>(nodes: usize, summary_words: usize, f: impl FnOnce() -> T) -> T {
    TEST_LIMITS.with(|l| {
        l.set(Limits {
            nodes,
            summary_words,
        });
    });
    let out = f();
    TEST_LIMITS.with(|l| l.set(Limits::DEFAULT));
    out
}

/// A callee that adds its input to itself (bit `j` of the result reads bits `0..=j`), in a
/// parent that feeds result bit 0 to the top input bit: no bit reads itself.
fn prefix_ring(w: u32) -> Vec<String> {
    let mut ir = WordIr::new();
    let c = ir.add_module("c").unwrap();
    let x = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "x",
            width: w,
        },
    );
    let y = nary(&mut ir, c, OpKind::Add, &[x, x]);
    add(
        &mut ir,
        c,
        OpSpec::Output {
            name: "y",
            value: y,
        },
    );
    ring_of(&mut ir, c, &[w], (0, 0, w - 1))
}

/// A callee with `y = a ^ b` on `w` bits, in a parent that feeds result bit 0 to the top bit of
/// `a`: no bit reads itself.
fn xor_ring(w: u32) -> Vec<String> {
    let mut ir = WordIr::new();
    let c = ir.add_module("c").unwrap();
    let a = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "a",
            width: w,
        },
    );
    let b = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "b",
            width: w,
        },
    );
    let y = nary(&mut ir, c, OpKind::Xor, &[a, b]);
    add(
        &mut ir,
        c,
        OpSpec::Output {
            name: "y",
            value: y,
        },
    );
    ring_of(&mut ir, c, &[w, w], (0, 0, w - 1))
}

#[test]
fn a_cap_on_the_graph_keeps_the_word_cycle() {
    let ring = || {
        let mut ir = WordIr::new();
        let c = callee(&mut ir, "c", false);
        ring(&mut ir, c, 2);
        run_cycles(&ir).0
    };
    assert_eq!(ring(), Vec::<String>::new(), "no cap, no loop of bits");
    let capped = with_limits(4, 1 << 20, ring);
    assert_eq!(capped.len(), 1, "{capped:?}");
}

#[test]
fn a_cap_on_a_summary_keeps_the_word_cycle() {
    assert_eq!(
        prefix_ring(200),
        Vec::<String>::new(),
        "no cap, no loop of bits"
    );
    // The classes of the summary hold about 200 * 200 / 2 numbers, 10000 words.
    let capped = with_limits(1 << 20, 1000, || prefix_ring(200));
    assert_eq!(capped.len(), 1, "{capped:?}");
    // A limit above the classes lets the search finish.
    let wide = with_limits(1 << 20, 20_000, || prefix_ring(200));
    assert_eq!(wide, Vec::<String>::new());
}

#[test]
fn the_classes_of_a_bitwise_op_hold_a_few_numbers_per_bit() {
    // `y = a ^ b` on 4096 bits: a[j] and b[j] reach output bit j only, so there are 4096
    // classes of two input bits and one output bit. A bit set per class would hold
    // 4096 * 64 words.
    let w = 4096u32;
    let mut ir = WordIr::new();
    let m = ir.add_module("t").unwrap();
    let a = add(
        &mut ir,
        m,
        OpSpec::Input {
            name: "a",
            width: w,
        },
    );
    let b = add(
        &mut ir,
        m,
        OpSpec::Input {
            name: "b",
            width: w,
        },
    );
    let y = nary(&mut ir, m, OpKind::Xor, &[a, b]);
    add(
        &mut ir,
        m,
        OpSpec::Output {
            name: "y",
            value: y,
        },
    );
    let ctx = Ctx::new(&ir);
    let mut memo = Memo::new(ctx.mods);
    memo.ensure(&ctx, m.raw());
    let entries = memo.get(m.raw()).unwrap().entries();
    assert_eq!(
        entries,
        3 * w as usize,
        "one output bit and two input bits per class"
    );
}

#[test]
fn a_cap_on_the_live_sets_keeps_the_word_cycle() {
    // 8192 input bits, each with a set of 64 words, are alive together.
    assert_eq!(
        with_limits(1 << 20, 600_000, || xor_ring(4096)),
        Vec::<String>::new()
    );
    let over = with_limits(1 << 20, 100_000, || xor_ring(4096));
    assert_eq!(over.len(), 1, "{over:?}");
}

#[test]
fn a_recursive_hierarchy_does_not_start_the_search_by_bit() {
    let mut ir = WordIr::new();
    let c = ir.add_module("c").unwrap();
    let x = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "x",
            width: 1,
        },
    );
    add(
        &mut ir,
        c,
        OpSpec::Output {
            name: "y",
            value: x,
        },
    );
    let b = ir.add_module("b").unwrap();
    let bx = add(
        &mut ir,
        b,
        OpSpec::Input {
            name: "x",
            width: 1,
        },
    );
    let call = ir
        .add_op(
            b,
            OpSpec::Inst {
                callee: c,
                name: "u",
                args: &[bx],
            },
            None,
            None,
        )
        .unwrap();
    let r = val(&ir, call);
    add(
        &mut ir,
        b,
        OpSpec::Output {
            name: "y",
            value: r,
        },
    );
    // c calls b: b and c call each other.
    ir.add_op(
        c,
        OpSpec::Inst {
            callee: b,
            name: "v",
            args: &[x],
        },
        None,
        None,
    )
    .unwrap();
    // The recursion is WRD0114 and the word summary of `b` does not exist, so the word graph
    // of the parent has no cycle through it and the search by bit never starts. It must not
    // panic or hang.
    let msgs = ring_of(&mut ir, b, &[1], (0, 0, 0));
    assert_eq!(msgs, Vec::<String>::new());
}

// ----- a constant amount of 2^32 or more -----

/// A callee `y = x <op> k` for a 40-bit `x` and the constant `k = 2^35`, and a parent that
/// feeds bit `out` of the result to bit `bit` of `x`.
fn huge_shift(kind: OpKind, out: u32, bit: u32) -> usize {
    let mut ir = WordIr::new();
    let c = ir.add_module("c").unwrap();
    let x = add(
        &mut ir,
        c,
        OpSpec::Input {
            name: "x",
            width: 40,
        },
    );
    let k = Bits::from_u64(40, 1 << 35).unwrap();
    let amount = add(&mut ir, c, OpSpec::Const(&k));
    let y = if kind == OpKind::Shiftx {
        add(
            &mut ir,
            c,
            OpSpec::Shiftx {
                a: x,
                start: amount,
                width: 40,
            },
        )
    } else {
        nary(&mut ir, c, kind, &[x, amount])
    };
    add(
        &mut ir,
        c,
        OpSpec::Output {
            name: "y",
            value: y,
        },
    );
    ring_of(&mut ir, c, &[40], (out, 0, bit)).len()
}

#[test]
fn a_constant_amount_of_2_pow_32_or_more_shifts_every_bit_out() {
    // shl and shru read nothing: no feed closes a loop, where an amount that is not known
    // would let bit 0 of a shl read bit 0.
    assert_eq!(huge_shift(OpKind::Shl, 0, 0), 0);
    assert_eq!(huge_shift(OpKind::Shl, 39, 0), 0);
    assert_eq!(huge_shift(OpKind::ShrU, 0, 39), 0);
    // shrs reads the sign bit: every result bit reads bit 39, and no other.
    assert_eq!(huge_shift(OpKind::ShrS, 0, 39), 1);
    assert_eq!(huge_shift(OpKind::ShrS, 0, 0), 0);
    assert_eq!(huge_shift(OpKind::ShrS, 39, 38), 0);
    // A shiftx start past the width selects nothing: a start that is not known would let
    // bit 0 read every bit.
    assert_eq!(huge_shift(OpKind::Shiftx, 0, 0), 0);
    assert_eq!(huge_shift(OpKind::Shiftx, 0, 39), 0);
    assert_eq!(huge_shift(OpKind::Shiftx, 39, 39), 0);
}
