//! The format page of the text form (`formats/word-text.md`) is normative, so its examples must
//! be real: every ` ```sc.word ` block parses and prints back byte-identical, a block is
//! followed by an ` ```expect ` block that states its result, and the stated results hold in the
//! reference evaluator.

#![allow(
    clippy::unwrap_used,
    clippy::similar_names,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::type_complexity,
    reason = "a test panics on failure, and the step runner is one loop"
)]

use std::collections::BTreeMap;
use std::path::Path;

use sc_db::Db;
use sc_word::{
    Bits, Evaluator, OpKind, Pred, StrId, Val, ValueId, WModuleId, WordIr, latch_next, parse,
    print, reg_next,
};

const PAGE: &str = "../../docs/site/src/content/docs/formats/word-text.md";

/// The fenced blocks of the page: language word, first line number (1-based), body.
fn blocks(page: &str) -> Vec<(String, usize, String)> {
    let mut out = Vec::new();
    let mut open: Option<(String, usize, String)> = None;
    for (i, line) in page.lines().enumerate() {
        match (&mut open, line.strip_prefix("```")) {
            (None, Some(lang)) => open = Some((lang.trim().to_owned(), i + 2, String::new())),
            (Some(_), Some("")) => out.extend(open.take()),
            (Some((_, _, body)), _) => {
                body.push_str(line);
                body.push('\n');
            }
            (None, None) => {}
        }
    }
    assert!(open.is_none(), "a code block of the page is not closed");
    out
}

fn page() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(PAGE);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn read(text: &str) -> (WordIr, Db) {
    let mut db = Db::new();
    let mut txn = db.begin();
    let (ir, _) = parse(text, "page", &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = txn.commit("parse");
    (ir, db)
}

#[test]
fn every_page_block_parses() {
    let page = page();
    let all = blocks(&page);
    let words: Vec<_> = all.iter().filter(|b| b.0 == "sc.word").collect();
    assert!(
        words.len() >= 20,
        "the page has {} sc.word blocks",
        words.len()
    );
    for (_, line, text) in words {
        let mut db = Db::new();
        let mut txn = db.begin();
        let (ir, _) = parse(text, "page", &mut txn)
            .unwrap_or_else(|d| panic!("the block at line {line} does not parse: {d:#?}"));
        let _ = txn.commit("parse");
        let printed = print(&ir, &db.snapshot().design);
        assert_eq!(&printed, text, "the block at line {line} is not canonical");
    }
}

#[test]
fn every_page_example_has_a_stated_result() {
    let page = page();
    let all = blocks(&page);
    for (i, (lang, line, _)) in all.iter().enumerate() {
        if lang == "sc.word" {
            let next = all.get(i + 1).map(|b| b.0.as_str());
            assert_eq!(
                next,
                Some("expect"),
                "the block at line {line} has no expect block"
            );
        }
        if lang == "expect" {
            let prev = i.checked_sub(1).map(|j| all[j].0.as_str());
            assert_eq!(
                prev,
                Some("sc.word"),
                "the expect block at line {line} follows no example"
            );
        }
    }
}

#[test]
fn every_op_and_predicate_has_a_row_and_an_example() {
    let page = page();
    let all = blocks(&page);
    let examples: String = all
        .iter()
        .filter(|b| b.0 == "sc.word")
        .map(|b| b.2.as_str())
        .collect();
    let (before, table) = page.split_once("## Construct table").unwrap();
    let in_table = |id: &str| table.contains(&format!("| `{id}` |"));
    let used = |word: &str| {
        examples.lines().any(|l| {
            l.trim_start().starts_with(&format!("{word} "))
                || l.contains(&format!(" = {word} "))
                || l.trim() == word
        })
    };
    for kind in OpKind::ALL {
        let name = kind.name().strip_prefix("word.").unwrap();
        let ids: Vec<String> = match kind {
            OpKind::Reg => ["plain", "en", "sync", "async", "en.sync", "en.async"]
                .iter()
                .map(|f| format!("reg.{f}"))
                .collect(),
            OpKind::Latch => vec!["latch".into()],
            OpKind::ClockGate => vec!["clock_gate".into()],
            OpKind::Inst => vec!["inst.module".into(), "inst.library".into()],
            OpKind::Icmp => Vec::new(),
            _ => vec![format!("op.{name}")],
        };
        for id in ids {
            assert!(in_table(&id), "no construct row `{id}`");
            assert!(
                before.contains(&format!("`{id}`")),
                "no row `{id}` in the tables of the ops"
            );
        }
        assert!(used(name), "no example uses {name}");
    }
    let mut preds = 0;
    while let Some(p) = Pred::from_code(preds) {
        let name = format!("{p:?}").to_lowercase();
        assert!(
            in_table(&format!("op.icmp.{name}")),
            "no row for icmp {name}"
        );
        assert!(
            examples.contains(&format!("icmp {name} ")),
            "no example uses icmp {name}"
        );
        preds += 1;
    }
    assert_eq!(preds, 10);
}

// ----- the results of the examples -----

struct Rng(u64);

impl Rng {
    fn bit(&mut self) -> bool {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33 & 1 == 1
    }

    fn bits(&mut self, w: u32) -> Vec<bool> {
        (0..w).map(|_| self.bit()).collect()
    }
}

fn to_bits(v: &[bool]) -> Bits {
    let mut words = vec![0u32; v.len().div_ceil(32)];
    for (i, b) in v.iter().enumerate() {
        if *b {
            words[i / 32] |= 1 << (i % 32);
        }
    }
    Bits::from_words(u32::try_from(v.len()).unwrap(), &words).unwrap()
}

fn from_bits(b: &Bits) -> Vec<bool> {
    (0..b.width())
        .map(|i| b.words()[(i / 32) as usize] >> (i % 32) & 1 == 1)
        .collect()
}

fn from_hex(h: &str, w: u32) -> Vec<bool> {
    let mut out = vec![false; w as usize];
    for (k, c) in h.chars().rev().enumerate() {
        let d = c.to_digit(16).unwrap();
        for j in 0..4 {
            if let Some(slot) = out.get_mut(k * 4 + j) {
                *slot = d >> j & 1 == 1;
            }
        }
    }
    out
}

fn get(vals: &[(ValueId, Val)], v: ValueId) -> Val {
    vals.iter().find(|x| x.0 == v).unwrap().1.clone()
}

fn bit0(vals: &[(ValueId, Val)], v: ValueId) -> bool {
    get(vals, v).bits.words()[0] & 1 == 1
}

/// Worlds: the initial state of every register and latch and the results of library
/// instances are random per world; a bit is defined when the evaluator cares about it and it
/// is the same in every world.
const WORLDS: usize = 24;

/// Runs the expect lines of one example. Returns false when the example instantiates a module
/// (those results are checked by hand).
fn run(ir: &WordIr, expect: &str, line: usize) -> bool {
    let m = *ir.modules().last().unwrap();
    let ops = ir.ops_of(m);
    for o in &ops {
        if ir.op_kind(*o) == OpKind::Inst && !ir.is_library(WModuleId::new(ir.op_attr(*o)[0])) {
            return false;
        }
    }
    let ev = Evaluator::new(ir, m).unwrap();
    let name = |o| ir.str(StrId::new(ir.op_attr(o)[0])).to_owned();
    let res0 = |o| ValueId::new(ir.op_results(o).start);
    let width = |v: ValueId| ir.value_width(v);
    let mut inputs = BTreeMap::new();
    let mut outputs = Vec::new();
    for o in &ops {
        match ir.op_kind(*o) {
            OpKind::Input => {
                inputs.insert(name(*o), res0(*o));
            }
            OpKind::Output => outputs.push((name(*o), ir.op_args(*o)[0])),
            _ => {}
        }
    }
    let mut rng = Rng(0x5eed);
    let mut state: Vec<BTreeMap<ValueId, Vec<bool>>> = Vec::new();
    for _ in 0..WORLDS {
        let mut s = BTreeMap::new();
        for o in &ops {
            if matches!(ir.op_kind(*o), OpKind::Reg | OpKind::Latch) {
                s.insert(res0(*o), rng.bits(width(res0(*o))));
            }
        }
        state.push(s);
    }
    for l in expect.lines() {
        let (head, rest) = l.split_once(':').unwrap();
        let step = head.strip_prefix("step ").unwrap();
        let (left, right) = rest.split_once("->").unwrap();
        let mut given: BTreeMap<&str, Vec<bool>> = BTreeMap::new();
        for t in left.split_whitespace() {
            let (k, h) = t.split_once('=').unwrap();
            given.insert(k, from_hex(h, width(inputs[k])));
        }
        // Per world: (output name, bits, care).
        let mut seen: Vec<Vec<(String, Vec<bool>, Vec<bool>)>> = Vec::new();
        for st in &mut state {
            let mut free: Vec<(ValueId, Bits)> = Vec::new();
            for (k, v) in &inputs {
                let b = given
                    .get(k.as_str())
                    .cloned()
                    .unwrap_or_else(|| vec![false; width(*v) as usize]);
                free.push((*v, to_bits(&b)));
            }
            for o in &ops {
                match ir.op_kind(*o) {
                    OpKind::ClockGate => free.push((res0(*o), to_bits(&[false]))),
                    OpKind::Inst => {
                        for r in ir.op_results(*o) {
                            let v = ValueId::new(r);
                            free.push((v, to_bits(&rng.bits(width(v)))));
                        }
                    }
                    _ => {}
                }
            }
            let with = |q: &BTreeMap<ValueId, Vec<bool>>| {
                let mut f = free.clone();
                f.extend(q.iter().map(|(v, b)| (*v, to_bits(b))));
                f
            };
            // First pass: the state is the output of every register and latch. The second pass
            // applies the asynchronous reset and the transparent latch to the outputs.
            let v1 = ev.eval(&with(st)).unwrap();
            let mut q = st.clone();
            for o in &ops {
                let a = ir.op_args(*o);
                match ir.op_kind(*o) {
                    OpKind::Reg => {
                        let fl = ir.op_attr(*o)[0];
                        let i = 2 + usize::from(fl & 1 != 0);
                        if fl & 4 != 0 && bit0(&v1, a[i]) {
                            q.insert(res0(*o), from_bits(&get(&v1, a[i + 1]).bits));
                        }
                    }
                    OpKind::Latch => {
                        let out = latch_next(ir, *o, &v1).unwrap();
                        q.insert(res0(*o), from_bits(&out.bits));
                    }
                    _ => {}
                }
            }
            let v2 = ev.eval(&with(&q)).unwrap();
            let mut outs = Vec::new();
            for (n, v) in &outputs {
                let x = get(&v2, *v);
                outs.push((n.clone(), from_bits(&x.bits), from_bits(&x.care)));
            }
            seen.push(outs);
            // The next state. A gated register takes its edge only when `en | te` is 1.
            let mut next = q.clone();
            for o in &ops {
                let a = ir.op_args(*o);
                match ir.op_kind(*o) {
                    OpKind::Reg => {
                        let fl = ir.op_attr(*o)[0];
                        let i = 2 + usize::from(fl & 1 != 0);
                        let clk = ir.value_op(a[0]);
                        let edge = if ir.op_kind(clk) == OpKind::ClockGate {
                            let g = ir.op_args(clk);
                            bit0(&v2, g[1]) || bit0(&v2, g[2])
                        } else {
                            true
                        };
                        let held = &q[&res0(*o)];
                        let n = if edge {
                            from_bits(&reg_next(ir, *o, &v2).unwrap().bits)
                        } else if fl & 4 != 0 && bit0(&v2, a[i]) {
                            from_bits(&get(&v2, a[i + 1]).bits)
                        } else {
                            held.clone()
                        };
                        next.insert(res0(*o), n);
                    }
                    OpKind::Latch => {
                        next.insert(res0(*o), q[&res0(*o)].clone());
                    }
                    _ => {}
                }
            }
            *st = next;
        }
        for t in right.split_whitespace() {
            let (k, h) = t.split_once('=').unwrap();
            let idx = seen[0].iter().position(|x| x.0 == k).unwrap();
            let w = seen[0][idx].1.len();
            assert_eq!(
                h.len(),
                w.div_ceil(4),
                "line {line} step {step}: digits of {k}"
            );
            for (di, c) in h.chars().rev().enumerate() {
                let digit: Vec<usize> = (di * 4..di * 4 + 4).filter(|b| *b < w).collect();
                let defined = |b: usize| {
                    seen.iter().all(|s| s[idx].2[b])
                        && seen.iter().all(|s| s[idx].1[b] == seen[0][idx].1[b])
                };
                if c == 'x' {
                    assert!(
                        digit.iter().all(|b| !seen[0][idx].2[*b] || !defined(*b)),
                        "line {line} step {step} {k}: digit {di} is defined, the page says x"
                    );
                } else {
                    let want = c.to_digit(16).unwrap();
                    for b in digit {
                        assert!(
                            defined(b),
                            "line {line} step {step} {k}: bit {b} is not defined"
                        );
                        assert_eq!(
                            seen[0][idx].1[b],
                            want >> (b - di * 4) & 1 == 1,
                            "line {line} step {step} {k}: bit {b}"
                        );
                    }
                }
            }
        }
    }
    true
}

#[test]
fn every_page_example_holds() {
    let page = page();
    let all = blocks(&page);
    let mut checked = 0;
    for pair in all.windows(2) {
        if pair[0].0 == "sc.word" && pair[1].0 == "expect" {
            let (ir, _) = read(&pair[0].2);
            if run(&ir, &pair[1].2, pair[0].1) {
                checked += 1;
            }
        }
    }
    // Two examples instantiate a module and are checked by hand.
    assert!(checked == 23, "{checked} examples checked");
}
