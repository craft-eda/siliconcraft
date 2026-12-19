//! The differential test: the Lean semantics against the reference evaluator of `sc-word`.
//!
//! Each case is exported to Lean, driven with random vectors (inputs, present state and every
//! free value, all from one fixed seed) and evaluated by `lean --run` once for all cases. The
//! same vectors go to the reference evaluator, which gives every value with a care mask. The
//! Lean outputs and next state must agree on every bit that the evaluator cares about; a bit
//! with care 0 is a free value, and the Lean side may take any value there.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "operands a, b, c and widths w follow the notation of the format page"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_word::text::{Detached, parse_with};
use sc_word::{
    Bits, Evaluator, OpId, OpKind, Val, ValueId, WModuleId, WordIr, latch_next, memory_next,
    reg_next,
};
use sc_word_lean::{Interface, export_with_interface};

use super::cases::{Case, feedback, generated, hierarchy, hierarchy2, ibex};
use super::lean::Package;

/// xorshift64*: a fixed-seed generator, so that CI runs the same vectors.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// A `BitVec` leaf of a structure, by its path from the top structure (`q`, `inst_u0.q`).
#[derive(Clone)]
struct Leaf {
    path: String,
    w: u32,
}

/// The interfaces of the modules of a case, by module name.
type Ifaces = BTreeMap<String, Interface>;

fn bitvec_width(ty: &str) -> Option<u32> {
    ty.strip_prefix("BitVec ").and_then(|w| w.parse().ok())
}

/// The leaves of the fields `fields` (of `State` or `Free`; `state` tells which), in the order
/// of the Lean structure with the structures of instances opened in place.
fn leaves(fields: &[sc_word_lean::Field], state: bool, ifaces: &Ifaces, prefix: &str) -> Vec<Leaf> {
    let mut out = Vec::new();
    for f in fields {
        if let Some(w) = bitvec_width(&f.ty) {
            out.push(Leaf {
                path: format!("{prefix}{}", f.name),
                w,
            });
        } else {
            let (callee, _) =
                f.ty.split_once('.')
                    .unwrap_or_else(|| panic!("the type {:?}", f.ty));
            let ifc = &ifaces[callee];
            let inner = if state { &ifc.state } else { &ifc.free };
            out.extend(leaves(
                inner,
                state,
                ifaces,
                &format!("{prefix}{}.", f.name),
            ));
        }
    }
    out
}

/// The Lean record of `fields` built from the numbers `r[idx..]`, in the order of [`leaves`].
fn build(fields: &[sc_word_lean::Field], state: bool, ifaces: &Ifaces, idx: &mut usize) -> String {
    let items: Vec<String> = fields
        .iter()
        .map(|f| {
            if let Some(w) = bitvec_width(&f.ty) {
                *idx += 1;
                format!("{} := BitVec.ofNat {w} r[{}]!", f.name, *idx - 1)
            } else {
                let (callee, _) = f.ty.split_once('.').unwrap_or_default();
                let ifc = &ifaces[callee];
                let inner = if state { &ifc.state } else { &ifc.free };
                format!("{} := {}", f.name, build(inner, state, ifaces, idx))
            }
        })
        .collect();
    format!("{{ {} }}", items.join(", "))
}

fn read(text: &str) -> WordIr {
    parse_with(text, "case.sw", &mut Detached::default())
        .unwrap_or_else(|d| panic!("{d:#?}\n{text}"))
        .0
}

fn module_of(ir: &WordIr, name: &str) -> WModuleId {
    ir.modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == name)
        .unwrap_or_else(|| panic!("no module {name}"))
}

/// A value of `w` bits: mostly random, often a corner (0, all ones, 1, the sign bit, a small
/// number, or a constant of the module with that width).
fn value(rng: &mut Rng, w: u32, dict: &BTreeMap<u32, Vec<Bits>>) -> Bits {
    let words = (w as usize).div_ceil(32);
    let mut v: Vec<u32> = (0..words)
        .map(|_| u32::try_from(rng.next() >> 32).unwrap_or(0))
        .collect();
    match rng.next() % 10 {
        0 => v.fill(0),
        1 => v.fill(u32::MAX),
        2 => {
            v.fill(0);
            v[0] = 1;
        }
        3 => {
            v.fill(0);
            let top = (w - 1) as usize;
            v[top / 32] = 1 << (top % 32);
        }
        4 => {
            let small = u32::try_from(rng.next() % 70).unwrap_or(0);
            v.fill(0);
            v[0] = small;
        }
        5 | 6 => {
            if let Some(c) = dict.get(&w).filter(|c| !c.is_empty()) {
                let k = usize::try_from(rng.next() % c.len() as u64).unwrap_or(0);
                return c[k].clone();
            }
        }
        _ => {}
    }
    if !w.is_multiple_of(32)
        && let Some(last) = v.last_mut()
    {
        *last &= (1u32 << (w % 32)) - 1;
    }
    Bits::from_words(w, &v).unwrap_or_else(|d| panic!("{d:?}"))
}

fn hex(b: &Bits) -> String {
    let mut s = String::new();
    for w in b.words().iter().rev() {
        let _ = write!(s, "{w:08x}");
    }
    let t = s.trim_start_matches('0');
    if t.is_empty() {
        "0".to_owned()
    } else {
        t.to_owned()
    }
}

fn from_hex(h: &str, w: u32) -> Bits {
    let mut words = Vec::new();
    let mut rest = h;
    while !rest.is_empty() {
        let cut = rest.len().saturating_sub(8);
        let (head, tail) = rest.split_at(cut);
        words.push(u32::from_str_radix(tail, 16).unwrap_or_else(|e| panic!("{h}: {e}")));
        rest = head;
    }
    Bits::from_words(w, &words).unwrap_or_else(|d| panic!("{h} in {w} bits: {d:?}"))
}

/// One vector: the inputs, the present state and the free values, in the order of the
/// interface.
struct Row {
    inputs: Vec<Bits>,
    state: Vec<Bits>,
    free: Vec<Bits>,
}

/// A case after the export: the IR, the module, the interface, the vectors.
struct Prepared {
    name: String,
    ir: WordIr,
    m: WModuleId,
    lean: String,
    ifc: Interface,
    ifaces: Ifaces,
    /// The leaves of the top `State`.
    state: Vec<Leaf>,
    rows: Vec<Row>,
}

fn prepare(case: &Case, rng: &mut Rng) -> Prepared {
    let ir = read(&case.text);
    let m = module_of(&ir, &case.top);
    let (lean, ifc) = export_with_interface(&ir, &case.top)
        .unwrap_or_else(|d| panic!("export of {}: {d:#?}", case.top));
    let mut dict: BTreeMap<u32, Vec<Bits>> = BTreeMap::new();
    for op in ir.ops_of(m) {
        if ir.op_kind(op) == OpKind::Const {
            let b = ir.const_bits(op);
            dict.entry(b.width()).or_default().push(b);
        }
    }
    let ifaces: Ifaces = ir
        .modules()
        .into_iter()
        .filter(|x| !ir.is_library(*x))
        .filter_map(|x| {
            let name = ir.module_name(x).to_owned();
            export_with_interface(&ir, &name)
                .ok()
                .map(|(_, i)| (name, i))
        })
        .collect();
    let wi: Vec<u32> = leaves(&ifc.inputs, true, &ifaces, "")
        .iter()
        .map(|l| l.w)
        .collect();
    let state = leaves(&ifc.state, true, &ifaces, "");
    let ws: Vec<u32> = state.iter().map(|l| l.w).collect();
    let wf: Vec<u32> = leaves(&ifc.free, false, &ifaces, "")
        .iter()
        .map(|l| l.w)
        .collect();
    let rows = (0..case.vectors)
        .map(|_| {
            let mut draw =
                |ws: &[u32]| -> Vec<Bits> { ws.iter().map(|w| value(rng, *w, &dict)).collect() };
            Row {
                inputs: draw(&wi),
                state: draw(&ws),
                free: draw(&wf),
            }
        })
        .collect();
    Prepared {
        name: case.top.clone(),
        ir,
        m,
        lean,
        ifc,
        ifaces,
        state,
        rows,
    }
}

/// The Lean driver of one case: `rowName` reads one line of numbers and prints the outputs and
/// the next state as hex.
fn driver(p: &Prepared) -> String {
    let n = &p.name;
    let (ni, ns) = (
        leaves(&p.ifc.inputs, true, &p.ifaces, "").len(),
        p.state.len(),
    );
    let mut idx = 0;
    let inputs = build(&p.ifc.inputs, true, &p.ifaces, &mut idx);
    let state = build(&p.ifc.state, true, &p.ifaces, &mut idx);
    let free = build(&p.ifc.free, false, &p.ifaces, &mut idx);
    assert_eq!(
        idx,
        ni + ns + leaves(&p.ifc.free, false, &p.ifaces, "").len()
    );
    let outs: String = p
        .ifc
        .outputs
        .iter()
        .map(|f| format!("hx o.{}", f.name))
        .collect::<Vec<_>>()
        .join(", ");
    let nexts: String = p
        .state
        .iter()
        .map(|l| format!("hx s'.{}", l.path))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "def row_{n} (r : Array Nat) : String :=\n\
         \x20 let i : {n}.Inputs := {inputs}\n\
         \x20 let s : {n}.State := {state}\n\
         \x20 let f : {n}.Free := {free}\n\
         \x20 let (o, s') := {n}.step i s f\n\
         \x20 \" \".intercalate [{outs}] ++ \" | \" ++ \" \".intercalate [{nexts}]\n\n",
    )
}

const PRELUDE: &str = "\
set_option linter.unusedVariables false

def hx {n : Nat} (b : BitVec n) : String := String.ofList (Nat.toDigits 16 b.toNat)

";

const MAIN: &str = "\
def hexNat (s : String) : Nat :=
  s.foldl (fun acc c => acc * 16 + (if c.isDigit then c.toNat - 48 else c.toNat - 87)) 0

def main (args : List String) : IO Unit := do
  let txt ← IO.FS.readFile (args.head!)
  for line in txt.splitOn \"\\n\" do
    match line.splitOn \" \" with
    | name :: idx :: rest =>
      match table.find? (fun p => p.1 == name) with
      | some (_, f) => IO.println s!\"{name} {idx} {f (rest.map hexNat).toArray}\"
      | none => IO.println s!\"{name} {idx} unknown case\"
    | _ => pure ()
";

/// Runs the cases of `cases` against the package and returns the differences, one text each.
pub(crate) fn differences(pkg: &Package, cases: &[Case]) -> Vec<String> {
    let mut rng = Rng(0x5eed_1234_abcd_0001);
    let prepared: Vec<Prepared> = cases.iter().map(|c| prepare(c, &mut rng)).collect();
    let mut lean = String::from("import ScWord\n");
    lean.push_str(PRELUDE);
    for p in &prepared {
        for line in p.lean.lines().filter(|l| !l.starts_with("import ")) {
            lean.push_str(line);
            lean.push('\n');
        }
        lean.push_str(&driver(p));
    }
    let table: Vec<String> = prepared
        .iter()
        .map(|p| format!("(\"{0}\", row_{0})", p.name))
        .collect();
    let _ = writeln!(
        lean,
        "def table : List (String × (Array Nat → String)) := [{}]\n",
        table.join(", ")
    );
    lean.push_str(MAIN);
    let mut data = String::new();
    for p in &prepared {
        for (k, r) in p.rows.iter().enumerate() {
            let all: Vec<String> = r
                .inputs
                .iter()
                .chain(&r.state)
                .chain(&r.free)
                .map(hex)
                .collect();
            let _ = writeln!(data, "{} {k} {}", p.name, all.join(" "));
        }
    }
    let src = pkg.file("Diff.lean", &lean);
    let vec_file = pkg.file("vectors.txt", &data);
    let out = pkg
        .lean(&["--run".as_ref(), src.as_os_str(), vec_file.as_os_str()])
        .unwrap_or_else(|e| panic!("lean failed:\n{}", &e[e.len().saturating_sub(1500)..]));
    let mut by_case: BTreeMap<(String, usize), String> = BTreeMap::new();
    for line in out.lines() {
        let mut it = line.splitn(3, ' ');
        if let (Some(n), Some(k), Some(rest)) = (it.next(), it.next(), it.next())
            && let Ok(k) = k.parse()
        {
            by_case.insert((n.to_owned(), k), rest.to_owned());
        }
    }
    let mut diffs = Vec::new();
    for p in &prepared {
        for (k, r) in p.rows.iter().enumerate() {
            let Some(line) = by_case.get(&(p.name.clone(), k)) else {
                diffs.push(format!("{} vector {k}: no Lean result", p.name));
                continue;
            };
            diffs.extend(
                compare(p, r, line)
                    .into_iter()
                    .map(|d| format!("{} vector {k}: {d}", p.name)),
            );
        }
    }
    diffs
}

/// The number of leaves of the state of `m`: one for each `reg`, `latch` and `memory`, and the
/// leaves of the state of each instance.
fn state_leaves(ir: &WordIr, m: WModuleId) -> usize {
    ir.ops_of(m)
        .into_iter()
        .map(|op| match ir.op_kind(op) {
            OpKind::Reg | OpKind::Latch | OpKind::Memory => 1,
            OpKind::Inst => state_leaves(ir, WModuleId::new(ir.op_attr(op)[0])),
            _ => 0,
        })
        .sum()
}

/// The values of the module after the settling of its latches and its asynchronously reset
/// registers: the evaluator takes those sources as given, so the page rule gives their value and
/// the module runs again.
fn settle(
    ir: &WordIr,
    ev: &Evaluator<'_>,
    free: &mut [(ValueId, Bits)],
    state_ops: &[OpId],
) -> Vec<(ValueId, Val)> {
    let mut vals = ev.eval(free).unwrap_or_else(|d| panic!("{d:?}"));
    let mut changed = false;
    for op in state_ops {
        let res = ValueId::new(ir.op_results(*op).start);
        let new = match ir.op_kind(*op) {
            OpKind::Latch => Some(latch_next(ir, *op, &vals).unwrap_or_else(|d| panic!("{d:?}"))),
            OpKind::Reg
                if ir
                    .reg_shape(*op)
                    .is_some_and(|s| s.reset == Some(sc_word::ResetKind::Async)) =>
            {
                let a = ir.op_args(*op);
                let (rr, rv) = (a[a.len() - 2], a[a.len() - 1]);
                let get = |v: ValueId| {
                    vals.iter()
                        .find(|(k, _)| *k == v)
                        .map_or_else(|| panic!("value"), |(_, x)| x.clone())
                };
                let (rr, rv, q) = (get(rr), get(rv), get(res));
                Some(if rr.bits.bit(0) { rv } else { q })
            }
            _ => None,
        };
        if let Some(n) = new
            && let Some(slot) = free.iter_mut().find(|(k, _)| *k == res)
        {
            slot.1 = n.bits;
            changed = true;
        }
    }
    if changed {
        vals = ev.eval(free).unwrap_or_else(|d| panic!("{d:?}"));
    }
    vals
}

/// The values of the module for a row by the reference evaluator, and the next state as leaves.
///
/// The evaluator does not cross instances: each instance is evaluated on its own with the
/// values of its operands, and the results go back to the evaluation of the module, until they
/// stop changing (a module without a combinational cycle settles in one round for each
/// instance). A callee must have no free value that its outputs read, since the results of an
/// instance are given with every bit cared for.
fn evaluate(
    ir: &WordIr,
    m: WModuleId,
    inputs: &[Bits],
    state: &[Bits],
) -> (Vec<(ValueId, Val)>, Vec<Val>) {
    let ev = Evaluator::new(ir, m).unwrap_or_else(|d| panic!("{d:?}"));
    let mut free: Vec<(ValueId, Bits)> = Vec::new();
    let mut inputs = inputs.iter();
    let mut off = 0;
    let mut state_ops: Vec<OpId> = Vec::new();
    let mut insts: Vec<(OpId, WModuleId, std::ops::Range<usize>)> = Vec::new();
    for op in ir.ops_of(m) {
        let res = ValueId::new(ir.op_results(op).start);
        match ir.op_kind(op) {
            OpKind::Input => free.push((
                res,
                inputs.next().cloned().unwrap_or_else(|| panic!("input")),
            )),
            OpKind::Reg | OpKind::Latch | OpKind::Memory => {
                free.push((res, state[off].clone()));
                off += 1;
                state_ops.push(op);
            }
            OpKind::Inst => {
                let callee = WModuleId::new(ir.op_attr(op)[0]);
                let n = state_leaves(ir, callee);
                insts.push((op, callee, off..off + n));
                off += n;
            }
            _ => {}
        }
    }
    assert_eq!(off, state.len(), "state leaves of {}", ir.module_name(m));
    let mut results: Vec<(ValueId, Bits)> = insts
        .iter()
        .flat_map(|(op, ..)| ir.op_results(*op))
        .map(|r| {
            let v = ValueId::new(r);
            let zero = Bits::from_words(
                ir.value_width(v),
                &vec![0; (ir.value_width(v) as usize).div_ceil(32)],
            )
            .unwrap_or_else(|d| panic!("{d:?}"));
            (v, zero)
        })
        .collect();
    let mut callee_next: Vec<Vec<Val>> = vec![Vec::new(); insts.len()];
    let mut vals;
    let mut rounds = 0;
    loop {
        let mut all = free.clone();
        all.extend(results.iter().cloned());
        vals = settle(ir, &ev, &mut all, &state_ops);
        let mut changed = false;
        let mut k = 0;
        for (n, (op, callee, range)) in insts.iter().enumerate() {
            let args: Vec<Bits> = ir
                .op_args(*op)
                .iter()
                .map(|a| {
                    vals.iter()
                        .find(|(x, _)| x == a)
                        .map_or_else(|| panic!("operand"), |(_, v)| v.bits.clone())
                })
                .collect();
            let (cvals, cnext) = evaluate(ir, *callee, &args, &state[range.clone()]);
            callee_next[n] = cnext;
            let outs: Vec<ValueId> = ir
                .ops_of(*callee)
                .into_iter()
                .filter(|o| ir.op_kind(*o) == OpKind::Output)
                .map(|o| ir.op_args(o)[0])
                .collect();
            for (j, r) in ir.op_results(*op).enumerate() {
                let (_, v) = cvals
                    .iter()
                    .find(|(x, _)| *x == outs[j])
                    .unwrap_or_else(|| panic!("callee output"));
                assert!(
                    (0..v.bits.width()).all(|b| v.care.bit(b)),
                    "an output of {} has free bits: the hierarchy cases must have none",
                    ir.module_name(*callee)
                );
                if results[k].1 != v.bits {
                    results[k].1 = v.bits.clone();
                    changed = true;
                }
                debug_assert_eq!(results[k].0.raw(), r);
                k += 1;
            }
        }
        rounds += 1;
        if !changed {
            break;
        }
        assert!(rounds <= insts.len() + 1, "the instances do not settle");
    }
    let ports = ir.memory_ports(m);
    let mut next = Vec::new();
    let mut next_inst = 0;
    for op in ir.ops_of(m) {
        match ir.op_kind(op) {
            OpKind::Reg => next.push(reg_next(ir, op, &vals)),
            OpKind::Latch => next.push(latch_next(ir, op, &vals)),
            OpKind::Memory => {
                let ps = ports
                    .iter()
                    .find(|(x, _)| *x == op)
                    .map(|(_, p)| p.clone())
                    .unwrap_or_default();
                next.push(memory_next(ir, op, &ps, &vals));
            }
            OpKind::Inst => {
                next.extend(callee_next[next_inst].iter().cloned().map(Ok));
                next_inst += 1;
            }
            _ => {}
        }
    }
    let next = next
        .into_iter()
        .map(|r| r.unwrap_or_else(|d| panic!("{d:?}")))
        .collect();
    (vals, next)
}

/// Whether `lean` agrees with `want` on every bit that `want` cares about.
fn agrees(lean: &Bits, want: &Val) -> bool {
    lean.words()
        .iter()
        .zip(want.bits.words())
        .zip(want.care.words())
        .all(|((l, w), c)| (l ^ w) & c == 0)
}

fn compare(p: &Prepared, r: &Row, line: &str) -> Vec<String> {
    let (vals, next) = evaluate(&p.ir, p.m, &r.inputs, &r.state);
    let (outs, nexts) = line.split_once(" | ").unwrap_or((line, ""));
    let mut diffs = Vec::new();
    let ir = &p.ir;
    let out_ops: Vec<OpId> = ir
        .ops_of(p.m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Output)
        .collect();
    for (k, tok) in outs.split(' ').filter(|t| !t.is_empty()).enumerate() {
        let v = ir.op_args(out_ops[k])[0];
        let want = vals
            .iter()
            .find(|(x, _)| *x == v)
            .map_or_else(|| panic!("output value"), |(_, x)| x.clone());
        let got = from_hex(tok, ir.value_width(v));
        if !agrees(&got, &want) {
            diffs.push(format!(
                "output {} is {tok}, the evaluator has bits {} care {}",
                p.ifc.outputs[k].name,
                hex(&want.bits),
                hex(&want.care)
            ));
        }
    }
    for (k, tok) in nexts.split(' ').filter(|t| !t.is_empty()).enumerate() {
        let got = from_hex(tok, next[k].bits.width());
        if !agrees(&got, &next[k]) {
            diffs.push(format!(
                "next state {} is {tok}, the evaluator has bits {} care {}",
                p.state[k].path,
                hex(&next[k].bits),
                hex(&next[k].care)
            ));
        }
    }
    let _ = r;
    diffs
}

fn all_cases() -> Vec<Case> {
    let mut cases = generated();
    cases.push(ibex());
    cases.push(hierarchy());
    cases.push(hierarchy2());
    cases.push(feedback());
    cases
}

#[test]
fn the_lean_semantics_agree_with_the_reference_evaluator() {
    let pkg = Package::build(str::to_owned);
    let cases = all_cases();
    let vectors: usize = cases.iter().map(|c| c.vectors).sum();
    let diffs = differences(&pkg, &cases);
    eprintln!("{} cases, {vectors} vectors", cases.len());
    assert!(
        diffs.is_empty(),
        "{} differences, the first ones:\n{}",
        diffs.len(),
        diffs
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The mutations of the semantics: a broken copy of one definition of `Ops.lean`. Each must
/// make the cases of its op differ, so the test above can fail.
const MUTATIONS: &[(&str, &str, &str, &str)] = &[
    (
        "def sub (_w : Nat) (a b : BitVec _w) : BitVec _w := a - b",
        "def sub (_w : Nat) (a b : BitVec _w) : BitVec _w := b - a",
        "bin_sub_",
        "sub",
    ),
    (
        "BitVec.sshiftRight a b.toNat",
        "a >>> b",
        "bin_shrs_",
        "shrs fills with zeros",
    ),
    (
        "BitVec.ofBool (a.slt b)",
        "BitVec.ofBool (a.ult b)",
        "cmp_slt_",
        "slt compares unsigned",
    ),
    (
        "if b = 0 then fr else BitVec.sdiv a b",
        "if b = 0 then fr else a / b",
        "bin_divs_",
        "divs is unsigned",
    ),
    (
        "2 ^ (w - k) - 1",
        "2 ^ (w - k)",
        "shiftx_",
        "shiftx takes one bit too many from the operand",
    ),
    (
        "if en = 1 ∧ a.toNat < n then",
        "if a.toNat < n then",
        "memory_",
        "a write port ignores its enable",
    ),
    (
        "if r = 1 then rv else if e = 1 then d else q",
        "if e = 1 then d else if r = 1 then rv else q",
        "reg_en_sync_",
        "the enable beats the reset",
    ),
    (
        "def xor (_w : Nat) (a b : BitVec _w) : BitVec _w := a ^^^ b",
        "def xor (_w : Nat) (a b : BitVec _w) : BitVec _w := a ||| b",
        "h2_",
        "xor in the middle of two levels of hierarchy is or",
    ),
];

#[test]
fn a_broken_definition_makes_the_test_fail() {
    for (from, to, prefix, why) in MUTATIONS {
        let pkg = Package::build(|text| {
            assert!(text.contains(from), "the mutation target {from:?} is gone");
            text.replacen(from, to, 1)
        });
        let cases: Vec<Case> = all_cases()
            .into_iter()
            .filter(|c| c.top.starts_with(prefix))
            .collect();
        let diffs = differences(&pkg, &cases);
        assert!(!diffs.is_empty(), "no difference for the mutation: {why}");
        assert!(diffs.iter().all(|d| d.starts_with(prefix)), "{diffs:?}");
    }
}

/// A lemma about a callee rewrites inside the caller without unfolding the callee: the proof
/// unfolds only the `outputs` of the top, rewrites with the lemma about `hier_sub.outputs`
/// and closes the goal.
#[test]
fn a_lemma_about_a_callee_rewrites_inside_the_caller() {
    let c = hierarchy();
    let ir = read(&c.text);
    let (lean, ifc) = export_with_interface(&ir, &c.top).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(ifc.state.len(), 2);
    assert_eq!(ifc.state[0].ty, "hier_sub.State");
    assert!(lean.contains("hier_sub.outputs"));
    assert!(lean.contains("hier_sub.next"));
    let pkg = Package::build(str::to_owned);
    let proof = format!(
        "{lean}\n\
         theorem sub_sum (i : hier_sub.Inputs) (s : hier_sub.State) (f : hier_sub.Free) :\n\
         \x20   (hier_sub.outputs i s f).sum = s.q_7_0 + i.d := by\n\
         \x20 simp only [hier_sub.outputs, ScWord.add]\n\
         \n\
         theorem top_y (i : hier_top.Inputs) (s : hier_top.State) (f : hier_top.Free) :\n\
         \x20   (hier_top.outputs i s f).y = s.inst_u1.q_7_0 + (s.inst_u0.q_7_0 + i.d) := by\n\
         \x20 simp only [hier_top.outputs, sub_sum]\n\
         \n\
         /-- `step` is the pair, and the callee stays folded when the top is unfolded. -/\n\
         example (i : hier_top.Inputs) (s : hier_top.State) (f : hier_top.Free) :\n\
         \x20   hier_top.step i s f = (hier_top.outputs i s f, hier_top.next i s f) := rfl\n\
         \n\
         example (i : hier_top.Inputs) (s : hier_top.State) (f : hier_top.Free) :\n\
         \x20   (hier_top.next i s f).inst_u0 = hier_sub.next {{ clk := i.clk, d := i.d, e := i.e }} s.inst_u0 f.x_inst_u0 := by\n\
         \x20 simp only [hier_top.next]\n"
    );
    let f = pkg.file("hier.lean", &proof);
    pkg.lean(&[f.as_os_str()]).unwrap_or_else(|e| panic!("{e}"));
}
