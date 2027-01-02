//! Verification of the reader on the verdict path: the fixed-seed run of the fuzz entry over
//! the seeds, generated IRs that hold every op kind at boundary widths and print, parse back,
//! compare and print again, and the checkpoint round trip of text.
//!
//! The runs use `runner` with a fixed seed; the long run is `cargo xtask fuzz word-text`.

#![allow(
    clippy::many_single_char_names,
    reason = "operands are named a, b, c, s, t"
)]

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::Db;
use craft_db::checkpoint::read_owned;
use craft_irtext::harness::{mutated, runner};
use proptest::prelude::*;

use super::{kind_text, parse, pred_text, print};
use crate::tests::{db_with, registry, write_db};
use crate::{
    Anchor, Bits, Leaf, OpKind, OpSpec, Pred, Reset, ResetKind, SrcSpan, Ty, ValueId, WModuleId,
    WORD, WordIr,
};

fn read(text: &str) -> (WordIr, Db) {
    let mut db = Db::new();
    let mut t = db.begin();
    let (ir, _) = parse(text, "t.wir", &mut t).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
    let _ = t.commit("parse");
    (ir, db)
}

// ----- the fuzz entry over the seeds -----

const INSERTS: &[&str] = &[
    "{",
    "}",
    "(",
    ")",
    ":",
    ",",
    "\"",
    "%",
    "#",
    "..",
    "\n",
    "0x",
    "\\",
    "module",
    "library",
    "loc",
    "i8",
    "i0",
    "i16777217",
    " en ",
    " rst sync ",
    "\\x",
    "\u{e9}",
    "sc.word 2\n",
];

#[test]
fn the_seeds_are_valid_and_hold_every_construct() {
    let seeds = crate::fuzz::seeds();
    assert!(seeds.len() >= 20, "{} seeds", seeds.len());
    for s in seeds {
        let (ir, db) = read(s);
        assert_eq!(&print(&ir, &db.snapshot().design), s);
    }
    let missing = crate::fuzz::uncovered(seeds);
    assert!(missing.is_empty(), "constructs without a seed: {missing:?}");
}

/// The fixed-seed short run of the reader fuzz target: byte edits of the seeds, which hold
/// every construct. Each text goes through the entry point of the long run.
#[test]
fn fixed_seed_fuzz_run_over_the_seeds() {
    runner(2048, 0x0f0f_0628)
        .run(&mutated(crate::fuzz::seeds(), INSERTS), |d| {
            crate::fuzz::text(&d);
            Ok(())
        })
        .unwrap();
}

/// Edits of one construct at a time: each seed with one token of its text cut out. A reader
/// that panics or loses the round trip on a shortened form is found here without luck.
#[test]
fn every_token_of_every_seed_can_be_cut_out() {
    for s in crate::fuzz::seeds() {
        let tokens: Vec<(usize, usize)> = s
            .split_inclusive([' ', '\n'])
            .scan(0, |at, t| {
                let from = *at;
                *at += t.len();
                Some((from, *at))
            })
            .collect();
        for (from, to) in tokens {
            let mut cut = String::from(&s[..from]);
            cut.push_str(&s[to..]);
            crate::fuzz::text(cut.as_bytes());
        }
    }
}

// ----- generated IRs -----

/// The widths: the boundaries of a word of 32 and of 64 bits, and large ones.
const WIDTHS: &[u32] = &[1, 2, 31, 32, 33, 63, 64, 65, 127, 128, 129, 1000, 4097];

/// Names of sequential ops that hold escapes of the register grammar.
const PREFIXES: &[&str] = &["q", "a\\,b", "\\[1\\]x", "x\\\\y", "e\\.f", "g[2].c"];

#[derive(Debug)]
pub(crate) struct Plan {
    pub(crate) width: u32,
    pub(crate) name: String,
    pub(crate) words: Vec<u32>,
    pub(crate) start: u32,
    pub(crate) len: u32,
}

fn konst(
    ir: &mut WordIr,
    m: WModuleId,
    width: u32,
    words: &[u32],
    tag: Option<DpRegionId>,
) -> ValueId {
    let n = width.div_ceil(32) as usize;
    let mut w: Vec<u32> = (0..n)
        .map(|i| words[i % words.len()] ^ u32::try_from(i).unwrap())
        .collect();
    if !width.is_multiple_of(32) {
        w[n - 1] &= (1u32 << (width % 32)) - 1;
    }
    let bits = Bits::from_words(width, &w).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), tag, None).unwrap();
    ValueId::new(ir.op_results(op).start)
}

/// A name for a register of `width` bits: the prefix and the index, with a range that
/// runs down or up.
fn reg_name(prefix: &str, i: usize, width: u32) -> String {
    match (width, i % 2) {
        (1, _) => format!("{prefix}{i}"),
        (w, 0) => format!("{prefix}{i}[{}:0]", w - 1),
        (w, _) => format!("{prefix}{i}[0:{}]", w - 1),
    }
}

/// A module of `plan.width` bits that holds every kind of op, a callee module, a library
/// cell and instances of both. Every result is read by an output, so nothing is dead.
#[allow(clippy::too_many_lines, reason = "one block per op family")]
pub(crate) fn all_ops(ir: &mut WordIr, plan: &Plan) {
    let (w, n) = (plan.width, plan.name.as_str());
    let file = format!("f{n}.sv");
    let span = SrcSpan {
        file: &file,
        start: plan.start,
        end: plan.start + plan.len,
    };
    // The callee and the library cell come first, so the IDs follow the print order.
    let callee = ir.add_module(&format!("c{n}")).unwrap();
    let x = ir
        .add_op(
            callee,
            OpSpec::Input {
                name: "x",
                width: w,
            },
            None,
            None,
        )
        .unwrap();
    let xv = ValueId::new(ir.op_results(x).start);
    ir.add_op(
        callee,
        OpSpec::Output {
            name: "y",
            value: xv,
        },
        None,
        Some(span),
    )
    .unwrap();
    let cell = ir.add_library_module(&format!("l{n}")).unwrap();
    let mut pins = Vec::new();
    for k in 0..2 {
        let op = ir
            .add_op(
                cell,
                OpSpec::Input {
                    name: &format!("p{k}"),
                    width: w,
                },
                None,
                None,
            )
            .unwrap();
        pins.push(ValueId::new(ir.op_results(op).start));
    }
    ir.add_op(
        cell,
        OpSpec::LibraryOutput {
            name: "q0",
            width: w,
            deps: &pins,
        },
        None,
        None,
    )
    .unwrap();
    ir.add_op(
        cell,
        OpSpec::LibraryOutput {
            name: "q1",
            width: 1,
            deps: &pins[1..],
        },
        None,
        None,
    )
    .unwrap();

    let m = ir.add_module(&format!("w{w}{n}")).unwrap();
    let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
    let port = |ir: &mut WordIr, name: &str, width: u32| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        ValueId::new(ir.op_results(op).start)
    };
    let clk = port(ir, "clk", 1);
    let a = port(ir, &format!("a{n}"), w);
    let b = port(ir, "b", w);
    let s = port(ir, "s", 1);
    let t = port(ir, "t", 1);
    let c = konst(ir, m, w, &plan.words, Some(r0));
    let mut results: Vec<ValueId> = Vec::new();
    let mut add = |ir: &mut WordIr, spec: OpSpec<'_>, tag: Option<DpRegionId>, loc: bool| {
        let op = ir.add_op(m, spec, tag, loc.then_some(span)).unwrap();
        let r = ir.op_results(op);
        results.extend(r.map(ValueId::new));
        ValueId::new(ir.op_results(op).start)
    };
    let anchor = |ir: &mut WordIr, v: ValueId, a: Anchor| {
        let op = ir.value_op(v);
        ir.set_op_anchor(op, Some(a)).unwrap();
    };
    let u = add(ir, OpSpec::Undef { width: w }, None, false);
    anchor(ir, u, Anchor::source(0));
    let nary = [
        OpKind::Add,
        OpKind::Sub,
        OpKind::Mul,
        OpKind::DivU,
        OpKind::DivS,
        OpKind::ModU,
        OpKind::ModS,
        OpKind::And,
        OpKind::Or,
        OpKind::Xor,
        OpKind::Shl,
        OpKind::ShrU,
        OpKind::ShrS,
    ];
    for (i, kind) in nary.into_iter().enumerate() {
        let tag = [None, Some(r0), Some(r1)][i % 3];
        add(
            ir,
            OpSpec::Nary {
                kind,
                args: &[a, b],
            },
            tag,
            i % 2 == 0,
        );
    }
    add(
        ir,
        OpSpec::Nary {
            kind: OpKind::Add,
            args: &[a, b, c],
        },
        Some(r1),
        true,
    );
    add(
        ir,
        OpSpec::Nary {
            kind: OpKind::Xor,
            args: &[c, b, a, c],
        },
        None,
        false,
    );
    for kind in [
        OpKind::Neg,
        OpKind::Not,
        OpKind::AndR,
        OpKind::OrR,
        OpKind::XorR,
    ] {
        add(ir, OpSpec::Nary { kind, args: &[a] }, None, false);
    }
    for p in (0..).map_while(Pred::from_code) {
        add(ir, OpSpec::Icmp { pred: p, a, b }, None, false);
    }
    let low = w / 3;
    add(
        ir,
        OpSpec::Extract {
            a,
            low,
            width: w - low,
        },
        None,
        true,
    );
    add(
        ir,
        OpSpec::Extract {
            a,
            low: 0,
            width: 1,
        },
        None,
        false,
    );
    add(
        ir,
        OpSpec::Extract {
            a,
            low: w - 1,
            width: 1,
        },
        None,
        false,
    );
    let cat = add(
        ir,
        OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[a, b],
        },
        None,
        false,
    );
    add(ir, OpSpec::Replicate { a, count: 3 }, None, false);
    add(
        ir,
        OpSpec::Ext {
            kind: OpKind::Zext,
            a,
            width: w + 1,
        },
        None,
        false,
    );
    add(
        ir,
        OpSpec::Ext {
            kind: OpKind::Sext,
            a,
            width: w + 33,
        },
        None,
        false,
    );
    add(ir, OpSpec::Mux { sel: s, t: a, f: b }, None, false);
    let sel = add(
        ir,
        OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[s, t],
        },
        None,
        false,
    );
    add(ir, OpSpec::OnehotMux { sel, data: &[a, b] }, None, false);
    // The read of an array, with the array mark.
    let marked = add(ir, OpSpec::OnehotMux { sel, data: &[b, a] }, None, false);
    let marked_op = ir.value_op(marked);
    ir.set_array_read(marked_op).unwrap();
    add(ir, OpSpec::Tristate { en: t, data: a }, None, false);
    let _ = cat;
    // Arrays: an array value is never an output, so each array is read by an op that makes an
    // integer. One element keeps the array within the width limit at every boundary width.
    let aty = Ty::array(1, w).unwrap();
    let add_array = |ir: &mut WordIr, spec: OpSpec<'_>, tag: Option<DpRegionId>| {
        let op = ir.add_op(m, spec, tag, None).unwrap();
        ValueId::new(ir.op_results(op).start)
    };
    let arr = add_array(ir, OpSpec::ArrayCreate { args: &[a] }, None);
    let arr_k = add_array(
        ir,
        OpSpec::ConstArray {
            bits: &ir.const_bits(ir.value_op(c)),
            elem: w,
        },
        Some(r0),
    );
    let arr_b = add_array(ir, OpSpec::Bitcast { a: b, to: aty }, None);
    let arr_i = add_array(ir, OpSpec::ArrayInject { a: arr, i: s, v: b }, None);
    let arr_m = add_array(
        ir,
        OpSpec::Mux {
            sel: t,
            t: arr_i,
            f: arr_k,
        },
        None,
    );
    let arr_f = add_array(ir, OpSpec::Freeze { a: arr_m }, None);
    let name = reg_name("arr", 8, w);
    let arr_r = add_array(
        ir,
        OpSpec::Reg {
            name: &name,
            clk,
            d: arr_f,
            en: None,
            reset: Some(Reset {
                kind: ResetKind::Async,
                signal: s,
                value: arr_k,
            }),
        },
        None,
    );
    for (v, leaf) in [(arr_b, Leaf::High), (arr_r, Leaf::Op)] {
        let g = add(ir, OpSpec::ArrayGet { a: v, i: s }, None, true);
        anchor(ir, g, Anchor::source(1).with_leaf(leaf));
    }
    add(
        ir,
        OpSpec::Bitcast {
            a: arr_i,
            to: Ty::Int(w),
        },
        None,
        false,
    );
    add(ir, OpSpec::Freeze { a }, None, false);
    {
        use crate::{Ext, MaccTerm};
        let wide = w > 1;
        let terms = [
            MaccTerm {
                sub: false,
                a,
                b: None,
                ext: Ext::None,
                shift: 0,
            },
            MaccTerm {
                sub: true,
                a: b,
                b: Some(c),
                ext: Ext::None,
                shift: u32::from(wide),
            },
            MaccTerm {
                sub: false,
                a: s,
                b: Some(t),
                ext: if wide { Ext::Sext } else { Ext::None },
                shift: 0,
            },
        ];
        add(
            ir,
            OpSpec::Macc {
                terms: &terms,
                width: w,
            },
            None,
            true,
        );
    }
    let x = add(
        ir,
        OpSpec::Shiftx {
            a,
            start: s,
            width: w + 1,
        },
        None,
        true,
    );
    anchor(ir, x, Anchor::source(3).with_leaf(Leaf::Pad(1)));
    let pair = add_array(ir, OpSpec::ArrayCreate { args: &[a, b] }, None);
    let g = add(ir, OpSpec::ArrayGet { a: pair, i: s }, None, false);
    anchor(ir, g, Anchor::source(2).with_leaf(Leaf::Pad(7)));
    add(
        ir,
        OpSpec::Bitcast {
            a: pair,
            to: Ty::Int(2 * w),
        },
        None,
        false,
    );
    // A memory of one row (the handle has the type of an array, so it is never an output), a
    // read port, and two write ports: the order of the ports is their priority.
    let mem_name = format!("mem{n}[0:0][{}:0]", w - 1);
    let mem = add_array(
        ir,
        OpSpec::Memory {
            name: &mem_name,
            rows: 1,
            width: w,
        },
        None,
    );
    let g = add(ir, OpSpec::ReadPort { mem, addr: s }, None, true);
    anchor(ir, g, Anchor::source(3));
    for (priority, (data, mask)) in [(a, b), (b, a)].into_iter().enumerate() {
        add(
            ir,
            OpSpec::WritePort {
                mem,
                clk,
                addr: s,
                en: t,
                data,
                mask,
                priority: u32::try_from(priority).unwrap() * 3,
            },
            None,
            false,
        );
    }
    // Registers: the seven forms, with the names of the register grammar.
    let reset = |kind| Reset {
        kind,
        signal: s,
        value: c,
    };
    let forms: [(Option<ValueId>, Option<Reset>); 7] = [
        (None, None),
        (Some(t), None),
        (None, Some(reset(ResetKind::Sync))),
        (None, Some(reset(ResetKind::Async))),
        (Some(t), Some(reset(ResetKind::Sync))),
        (Some(t), Some(reset(ResetKind::Async))),
        (Some(t), Some(reset(ResetKind::SyncEn))),
    ];
    for (i, (en, reset)) in forms.into_iter().enumerate() {
        let name = reg_name(PREFIXES[i % PREFIXES.len()], i, w);
        add(
            ir,
            OpSpec::Reg {
                name: &name,
                clk,
                d: a,
                en,
                reset,
            },
            None,
            i == 3,
        );
    }
    let name = reg_name("l", 6, w);
    add(
        ir,
        OpSpec::Latch {
            name: &name,
            en: t,
            d: b,
        },
        None,
        false,
    );
    let gate = add(
        ir,
        OpSpec::ClockGate {
            name: "gate",
            clk,
            en: s,
            te: t,
        },
        None,
        false,
    );
    let name = reg_name("gated", 7, w);
    add(
        ir,
        OpSpec::Reg {
            name: &name,
            clk: gate,
            d: b,
            en: None,
            reset: None,
        },
        None,
        false,
    );
    add(
        ir,
        OpSpec::Inst {
            callee,
            name: &format!("i{n}"),
            args: &[a],
        },
        Some(r0),
        true,
    );
    add(
        ir,
        OpSpec::Inst {
            callee: cell,
            name: &format!("g{n}"),
            args: &[a, b],
        },
        None,
        false,
    );
    for (k, v) in results.iter().enumerate() {
        let name = format!("o{k}{n}");
        ir.add_op(
            m,
            OpSpec::Output {
                name: &name,
                value: *v,
            },
            None,
            None,
        )
        .unwrap();
    }
}

pub(crate) fn plan() -> impl Strategy<Value = Plan> {
    (
        proptest::sample::select(WIDTHS),
        "[a-z\"\\\u{a}\u{1}\u{7f}\u{e9} ]{0,6}",
        proptest::collection::vec(any::<u32>(), 1..5),
        (0u32..100_000, 0u32..1000),
    )
        .prop_map(|(width, name, words, (start, len))| Plan {
            width,
            name,
            words,
            start,
            len,
        })
}

fn db_of(regions: u32) -> Db {
    db_with(Vec::new(), regions)
}

/// Prints `ir`, reads it back, and requires the same content and the same canonical text.
fn round_trip(ir: &WordIr, db: &Db) -> Result<String, TestCaseError> {
    let first = print(ir, &db.snapshot().design);
    let mut again_db = Db::new();
    let mut t = again_db.begin();
    let (again, _) = parse(&first, "t.wir", &mut t)
        .map_err(|d| TestCaseError::fail(format!("{d:?}\n{first}")))?;
    let _ = t.commit("parse");
    prop_assert!(
        ir.content_eq(&again),
        "the parsed IR differs from the printed one:\n{first}"
    );
    prop_assert_eq!(&print(&again, &again_db.snapshot().design), &first);
    Ok(first)
}

#[test]
fn every_op_kind_at_every_boundary_width_round_trips() {
    runner(96, 0x0628_0001)
        .run(&plan(), |plan| {
            let mut ir = WordIr::new();
            all_ops(&mut ir, &plan);
            let text = round_trip(&ir, &db_of(2))?;
            for k in OpKind::ALL {
                let name = kind_text(k);
                prop_assert!(
                    text.lines().any(|l| l.contains(&format!(" = {name} "))
                        || l.trim_start().starts_with(&format!("{name} "))),
                    "no {name} in the text"
                );
            }
            for p in (0..).map_while(Pred::from_code) {
                let name = pred_text(p);
                prop_assert!(text.contains(&format!(" = icmp {name} ")), "no icmp {name}");
            }
            prop_assert!(
                text.contains(&format!(" : i{} ", plan.width))
                    || text.contains(&format!(" : i{}\n", plan.width)),
                "no type of the width"
            );
            prop_assert!(text.contains(" #0") && text.contains(" #1"));
            prop_assert!(text.contains(" loc \""));
            Ok(())
        })
        .unwrap();
}

#[test]
fn every_boundary_width_is_covered() {
    for &w in WIDTHS {
        let mut ir = WordIr::new();
        all_ops(
            &mut ir,
            &Plan {
                width: w,
                name: "x\"\\".into(),
                words: vec![0xdead_beef, 0x1234_5678],
                start: 3,
                len: 4,
            },
        );
        round_trip(&ir, &db_of(2)).unwrap();
    }
}

// ----- the checkpoint -----

/// text -> IR -> checkpoint -> IR -> text.
fn through_checkpoint(text: &str) -> String {
    let mut db = Db::new();
    let mut t = db.begin();
    let (ir, _) = parse(text, "t.wir", &mut t).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
    t.set_extension(Arc::new(ir.clone())).unwrap();
    let _ = t.commit("word");
    let dir = tempfile::tempdir().unwrap();
    let written = write_db(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&written.file, &registry()).unwrap();
    let snap = loaded.snapshot();
    let got = snap.design.ext::<WordIr>(&WORD).unwrap();
    assert!(got.content_eq(&ir), "the loaded IR differs\n{text}");
    print(got, &snap.design)
}

#[test]
fn page_examples_survive_the_checkpoint_byte_identical() {
    for s in crate::fuzz::seeds() {
        assert_eq!(&through_checkpoint(s), s);
    }
}

#[test]
fn generated_text_survives_the_checkpoint_byte_identical() {
    runner(32, 0x0628_0003)
        .run(&plan(), |plan| {
            let mut ir = WordIr::new();
            all_ops(&mut ir, &plan);
            let text = print(&ir, &db_of(2).snapshot().design);
            prop_assert_eq!(through_checkpoint(&text), text);
            Ok(())
        })
        .unwrap();
}
