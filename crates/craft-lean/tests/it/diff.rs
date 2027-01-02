//! The differential test: the Lean semantics against the reference evaluator of `craft-word`.
//!
//! Each case is exported to Lean, driven with random vectors (inputs, present state and every
//! free value, all from one fixed seed) and evaluated by `lean --run` once for all cases. The
//! same vectors go to the reference evaluator, which gives every value with a care mask. The
//! Lean outputs and next state must agree on every bit that the evaluator cares about.
//!
//! A bit with care 0 is a free value. Every vector is run with two draws of the `Free` fields,
//! and both must agree with the evaluator on the cared bits. A bit with care 0 must follow the
//! draw: over the vectors it has to differ between the two draws at least once. A free value that
//! the export or the library replaced by a constant never differs, so the test fails.

#![allow(
    clippy::many_single_char_names,
    reason = "operands a, b, c and widths w follow the notation of the format page"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use craft_lean::{Interface, export_with_interface};
use craft_word::text::{Detached, parse_with};
use craft_word::{
    Bits, Evaluator, OpId, OpKind, Val, ValueId, WModuleId, WordIr, memory_next, reg_next,
};

use super::cases::{Case, Corner, feedback, generated, hierarchy, hierarchy2, ibex};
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

/// A name of the design as the Lean file writes it.
fn q(name: &str) -> String {
    format!("«{name}»")
}

/// The path of a leaf (`inst_u0.q`) with each name quoted.
fn qpath(path: &str) -> String {
    path.split('.').map(q).collect::<Vec<_>>().join(".")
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
fn leaves(fields: &[craft_lean::Field], state: bool, ifaces: &Ifaces, prefix: &str) -> Vec<Leaf> {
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
fn build(fields: &[craft_lean::Field], state: bool, ifaces: &Ifaces, idx: &mut usize) -> String {
    let items: Vec<String> = fields
        .iter()
        .map(|f| {
            if let Some(w) = bitvec_width(&f.ty) {
                *idx += 1;
                format!("{} := BitVec.ofNat {w} r[{}]!", q(&f.name), *idx - 1)
            } else {
                let (callee, _) = f.ty.split_once('.').unwrap_or_default();
                let ifc = &ifaces[callee];
                let inner = if state { &ifc.state } else { &ifc.free };
                format!("{} := {}", q(&f.name), build(inner, state, ifaces, idx))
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

/// The corner `c` at `w` bits.
fn corner(c: Corner, w: u32) -> Bits {
    let words = (w as usize).div_ceil(32);
    let mut v = vec![0u32; words];
    match c {
        Corner::Zero => {}
        Corner::Ones => {
            v.fill(u32::MAX);
            if !w.is_multiple_of(32) {
                v[words - 1] = (1u32 << (w % 32)) - 1;
            }
        }
        Corner::Min => v[(w as usize - 1) / 32] = 1 << ((w - 1) % 32),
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
    /// Two draws of the free values.
    free: Vec<Bits>,
    free2: Vec<Bits>,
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
    let rows = (0..case.fixed.len() + case.vectors)
        .map(|k| {
            let mut draw =
                |ws: &[u32]| -> Vec<Bits> { ws.iter().map(|w| value(rng, *w, &dict)).collect() };
            let mut inputs = draw(&wi);
            if let Some(corners) = case.fixed.get(k) {
                assert_eq!(
                    corners.len(),
                    wi.len(),
                    "the fixed vector {k} of {}",
                    case.top
                );
                inputs = corners
                    .iter()
                    .zip(&wi)
                    .map(|(c, w)| corner(*c, *w))
                    .collect();
            }
            Row {
                inputs,
                state: draw(&ws),
                free: draw(&wf),
                free2: draw(&wf),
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
    let free2 = build(&p.ifc.free, false, &p.ifaces, &mut idx);
    let outs = |o: &str| -> String {
        p.ifc
            .outputs
            .iter()
            .map(|f| format!("hx {o}.{}", q(&f.name)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let nexts = |s: &str| -> String {
        p.state
            .iter()
            .map(|l| format!("hx {s}.{}", qpath(&l.path)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (outs1, outs2, nexts1, nexts2) = (outs("o"), outs("o2"), nexts("s'"), nexts("s2"));
    format!(
        "def row_{n} (r : Array Nat) : String :=\n\
         \x20 let i : {n}.Inputs := {inputs}\n\
         \x20 let s : {n}.State := {state}\n\
         \x20 let f : {n}.Free := {free}\n\
         \x20 let f2 : {n}.Free := {free2}\n\
         \x20 let (o, s') := {n}.step i s f\n\
         \x20 let (o2, s2) := {n}.step i s f2\n\
         \x20 \" \".intercalate [{outs1}] ++ \" | \" ++ \" \".intercalate [{nexts1}] ++ \" # \" ++\n\
         \x20   \" \".intercalate [{outs2}] ++ \" | \" ++ \" \".intercalate [{nexts2}]\n\n",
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
    differences_with(pkg, cases, &str::to_owned)
}

/// As [`differences`], with a change of the exported Lean text of each case first (the mutation
/// of a free value that `Ops.lean` does not hold).
pub(crate) fn differences_with(
    pkg: &Package,
    cases: &[Case],
    mutate_lean: &dyn Fn(&str) -> String,
) -> Vec<String> {
    let mut rng = Rng(0x5eed_1234_abcd_0001);
    let prepared: Vec<Prepared> = cases.iter().map(|c| prepare(c, &mut rng)).collect();
    let mut lean = String::from("import ScWord\n");
    lean.push_str(PRELUDE);
    for p in &prepared {
        for line in mutate_lean(&p.lean)
            .lines()
            .filter(|l| !l.starts_with("import "))
        {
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
                .chain(&r.free2)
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
        let mut sens = Sens::new();
        for (k, r) in p.rows.iter().enumerate() {
            let Some(line) = by_case.get(&(p.name.clone(), k)) else {
                diffs.push(format!("{} vector {k}: no Lean result", p.name));
                continue;
            };
            diffs.extend(
                compare(p, r, line, &mut sens)
                    .into_iter()
                    .map(|d| format!("{} vector {k}: {d}", p.name)),
            );
        }
        for (label, (seen, moved)) in &sens {
            for (b, n) in seen.iter().enumerate() {
                if *n >= MIN_FREE_VECTORS && !moved[b] {
                    diffs.push(format!(
                        "{}: bit {b} of {label} is free in {n} vectors and never followed the free values",
                        p.name
                    ));
                }
            }
        }
    }
    diffs
}

/// The number of leaves of the state of `m`: one for each `reg` and `memory`, and the
/// leaves of the state of each instance.
fn state_leaves(ir: &WordIr, m: WModuleId) -> usize {
    ir.ops_of(m)
        .into_iter()
        .map(|op| match ir.op_kind(op) {
            OpKind::Reg | OpKind::Memory => 1,
            OpKind::Inst => state_leaves(ir, WModuleId::new(ir.op_attr(op)[0])),
            _ => 0,
        })
        .sum()
}

/// The values of the module after the settling of its asynchronously reset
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
            OpKind::Reg
                if ir
                    .reg_shape(*op)
                    .is_some_and(|s| s.reset == Some(craft_word::ResetKind::Async)) =>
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
            OpKind::Reg | OpKind::Memory => {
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
    let next = next_state(ir, m, &vals, &callee_next);
    (vals, next)
}

/// The next state of the module as leaves: its registers and memories, and the state of each
/// instance as its callee gave it.
fn next_state(
    ir: &WordIr,
    m: WModuleId,
    vals: &[(ValueId, Val)],
    callee_next: &[Vec<Val>],
) -> Vec<Val> {
    let ports = ir.memory_ports(m);
    let mut next = Vec::new();
    let mut next_inst = 0;
    for op in ir.ops_of(m) {
        match ir.op_kind(op) {
            OpKind::Reg => next.push(reg_next(ir, op, vals)),
            OpKind::Memory => {
                let ps = ports
                    .iter()
                    .find(|(x, _)| *x == op)
                    .map(|(_, p)| p.clone())
                    .unwrap_or_default();
                next.push(memory_next(ir, op, &ps, vals));
            }
            OpKind::Inst => {
                next.extend(callee_next[next_inst].iter().cloned().map(Ok));
                next_inst += 1;
            }
            _ => {}
        }
    }
    next.into_iter()
        .map(|r| r.unwrap_or_else(|d| panic!("{d:?}")))
        .collect()
}

/// Whether `lean` agrees with `want` on every bit that `want` cares about.
fn agrees(lean: &Bits, want: &Val) -> bool {
    lean.words()
        .iter()
        .zip(want.bits.words())
        .zip(want.care.words())
        .all(|((l, w), c)| (l ^ w) & c == 0)
}

/// The number of vectors in which a bit has care 0 before it has to have followed the free values
/// at least once.
const MIN_FREE_VECTORS: u32 = 16;

/// For each output or state leaf: how often each bit had care 0, and whether it ever differed
/// between the two draws of the free values.
type Sens = BTreeMap<String, (Vec<u32>, Vec<bool>)>;

/// Notes the bits of `label` with care 0 in `want`, and which of them differ between the Lean
/// results `a` and `b` of the two draws.
fn observe(sens: &mut Sens, label: &str, a: &Bits, b: &Bits, want: &Val) {
    let w = want.bits.width();
    let e = sens
        .entry(label.to_owned())
        .or_insert_with(|| (vec![0; w as usize], vec![false; w as usize]));
    for i in 0..w {
        if !want.care.bit(i) {
            e.0[i as usize] += 1;
            if a.bit(i) != b.bit(i) {
                e.1[i as usize] = true;
            }
        }
    }
}

fn compare(p: &Prepared, r: &Row, line: &str, sens: &mut Sens) -> Vec<String> {
    let (vals, next) = evaluate(&p.ir, p.m, &r.inputs, &r.state);
    let (line1, line2) = line.split_once(" # ").unwrap_or((line, ""));
    let (outs, nexts) = line1.split_once(" | ").unwrap_or((line1, ""));
    let (outs2, nexts2) = line2.split_once(" | ").unwrap_or((line2, ""));
    let mut diffs = Vec::new();
    let ir = &p.ir;
    let out_ops: Vec<OpId> = ir
        .ops_of(p.m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Output)
        .collect();
    let words = |t: &str| -> Vec<String> {
        t.split(' ')
            .filter(|x| !x.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let (outs, outs2) = (words(outs), words(outs2));
    for (k, tok) in outs.iter().enumerate() {
        let v = ir.op_args(out_ops[k])[0];
        let want = vals
            .iter()
            .find(|(x, _)| *x == v)
            .map_or_else(|| panic!("output value"), |(_, x)| x.clone());
        let w = ir.value_width(v);
        let got = from_hex(tok, w);
        let got2 = from_hex(outs2.get(k).map_or("0", String::as_str), w);
        for (draw, g) in [("1", &got), ("2", &got2)] {
            if !agrees(g, &want) {
                diffs.push(format!(
                    "output {} (draw {draw}) is {}, the evaluator has bits {} care {}",
                    p.ifc.outputs[k].name,
                    hex(g),
                    hex(&want.bits),
                    hex(&want.care)
                ));
            }
        }
        observe(
            sens,
            &format!("output {}", p.ifc.outputs[k].name),
            &got,
            &got2,
            &want,
        );
    }
    let (nexts, nexts2) = (words(nexts), words(nexts2));
    for (k, tok) in nexts.iter().enumerate() {
        let w = next[k].bits.width();
        let got = from_hex(tok, w);
        let got2 = from_hex(nexts2.get(k).map_or("0", String::as_str), w);
        for (draw, g) in [("1", &got), ("2", &got2)] {
            if !agrees(g, &next[k]) {
                diffs.push(format!(
                    "next state {} (draw {draw}) is {}, the evaluator has bits {} care {}",
                    p.state[k].path,
                    hex(g),
                    hex(&next[k].bits),
                    hex(&next[k].care)
                ));
            }
        }
        observe(
            sens,
            &format!("next state {}", p.state[k].path),
            &got,
            &got2,
            &next[k],
        );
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
/// make the cases of its op differ, so the test above can fail. The free sources come first: the
/// definition takes a constant where it should take the free value `fr`.
const MUTATIONS: &[(&str, &str, &str, &str)] = &[
    (
        "BitVec.setWidth w (a >>> (i.toNat * w)) else fr",
        "BitVec.setWidth w (a >>> (i.toNat * w)) else (0 : BitVec w)",
        "array_",
        "array_get past the end is a constant",
    ),
    (
        "if b = 0 then fr else a / b",
        "if b = 0 then (0 : BitVec _w) else a / b",
        "bin_divu_",
        "divu by zero is a constant",
    ),
    (
        "if b = 0 then fr else a % b",
        "if b = 0 then (0 : BitVec _w) else a % b",
        "bin_modu_",
        "modu by zero is a constant",
    ),
    (
        "if b = 0 then fr else BitVec.sdiv a b",
        "if b = 0 then (0 : BitVec _w) else BitVec.sdiv a b",
        "bin_divs_",
        "divs by zero is a constant",
    ),
    (
        "if b = 0 then fr else BitVec.srem a b",
        "if b = 0 then (0 : BitVec _w) else BitVec.srem a b",
        "bin_mods_",
        "mods by zero is a constant",
    ),
    (
        "(fr &&& ~~~valid)",
        "((0 : BitVec r) &&& ~~~valid)",
        "shiftx_",
        "the bits of shiftx past the operand are a constant",
    ),
    (
        "if e = 1 then d else fr",
        "if e = 1 then d else (0 : BitVec _w)",
        "tri_",
        "a tristate that is off is a constant",
    ),
    (
        "arrayGet n w mem a fr",
        "arrayGet n w mem a 0",
        "memory_",
        "read_port past the end is a constant",
    ),
    (
        "if b = 0 then fr else BitVec.sdiv a b",
        "if a = BitVec.intMin _w \u{2227} b = -1 then a + 1 else if b = 0 then fr else BitVec.sdiv a b",
        "bin_divs_",
        "divs of the most negative value by -1 is wrong",
    ),
    (
        "if b = 0 then fr else BitVec.srem a b",
        "if a = BitVec.intMin _w \u{2227} b = -1 then a else if b = 0 then fr else BitVec.srem a b",
        "bin_mods_",
        "mods of the most negative value by -1 is wrong",
    ),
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
        "if en = 1 \u{2227} a.toNat < n then",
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
        "if r = 1 then rv else q",
        "q",
        "reg_async_",
        "the output of a register with an asynchronous reset ignores the reset",
    ),
    (
        "if r = 1 then rv else q",
        "q",
        "ac_",
        "the output of a register with an asynchronous reset ignores the reset, in a callee",
    ),
    (
        "if r = 1 then rv else q",
        "q",
        "as_",
        "the output of a register with an asynchronous reset ignores the reset, in a split instance",
    ),
    (
        "def xor (_w : Nat) (a b : BitVec _w) : BitVec _w := a ^^^ b",
        "def xor (_w : Nat) (a b : BitVec _w) : BitVec _w := a ||| b",
        "h2_",
        "xor in the middle of two levels of hierarchy is or",
    ),
];

/// The free values that the exporter writes as fields of `Free`: the lines of the exported text
/// that hold `marker` get the constant 0 where they read a field of `f`. (The definition of the
/// op does not hold these: the `undef` is the field itself, and the chain of a `onehot_mux` starts
/// from it.)
const LEAN_MUTATIONS: &[(&str, &str, &str)] = &[
    (
        "onehot_",
        "ScWord.onehotCase",
        "a onehot_mux that is not one-hot is a constant",
    ),
    ("undef_", ":= f.\u{ab}x_v'", "an undef is a constant"),
    (
        "fr_",
        ":= f.\u{ab}x_v'",
        "an undef inside a callee is a constant",
    ),
];

/// `lean` with every free field read on a line with `marker` replaced by 0.
fn zero_free(lean: &str, marker: &str) -> String {
    lean.lines()
        .map(|line| {
            if !line.contains(marker) {
                return line.to_owned();
            }
            let mut out = String::new();
            let mut rest = line;
            while let Some(at) = rest.find("f.\u{ab}x_") {
                out.push_str(&rest[..at]);
                let end = rest[at..]
                    .find('\u{bb}')
                    .map_or(rest.len(), |e| at + e + '\u{bb}'.len_utf8());
                out.push('0');
                rest = &rest[end..];
            }
            out.push_str(rest);
            out
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The second reader of an `undef` with several readers takes the free value of the first, so
/// the two operands of the `xor` are one value and its result is 0.
fn share_undef(lean: &str) -> String {
    lean.lines()
        .map(|line| {
            if line.starts_with("  let") {
                line.replace("_u1\u{bb}", "_u0\u{bb}")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The two write ports of a memory swap their operands: the lower priority comes last, so the
/// port that should lose wins.
fn swap_write_ports(lean: &str) -> String {
    let lines: Vec<&str> = lean.lines().collect();
    let ports: Vec<usize> = (0..lines.len())
        .filter(|k| lines[*k].contains("ScWord.writePort"))
        .collect();
    let mut out: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
    if let [a, b] = ports[..] {
        // `let n : T := ScWord.writePort N W acc addr en d k`: the first four words after the
        // function name stay, the rest swap.
        let split = |l: &str| -> (String, Vec<String>) {
            let at = l.find("ScWord.writePort").unwrap_or(0);
            let words: Vec<String> = l[at..].split(' ').map(str::to_owned).collect();
            (l[..at].to_owned(), words)
        };
        let (pa, wa) = split(lines[a]);
        let (pb, wb) = split(lines[b]);
        let join = |p: &str, head: &[String], tail: &[String]| {
            format!("{p}{} {}", head.join(" "), tail.join(" "))
        };
        out[a] = join(&pa, &wa[..4], &wb[4..]);
        out[b] = join(&pb, &wb[..4], &wa[4..]);
    }
    out.join("\n")
}

#[test]
fn a_broken_definition_makes_the_test_fail() {
    use rayon::prelude::*;
    let cases = all_cases();
    let run = |prefix: &str, pkg: &Package, mutate_lean: &dyn Fn(&str) -> String| {
        let picked: Vec<Case> = cases_with(&cases, prefix);
        differences_with(pkg, &picked, mutate_lean)
    };
    let mut failures: Vec<String> = MUTATIONS
        .par_iter()
        .filter_map(|(from, to, prefix, why)| {
            let pkg = Package::build(|text| {
                assert!(text.contains(from), "the mutation target {from:?} is gone");
                text.replacen(from, to, 1)
            });
            let diffs = run(prefix, &pkg, &str::to_owned);
            check_mutation(prefix, why, &diffs)
        })
        .collect();
    let pkg = Package::build(str::to_owned);
    for (prefix, marker, why) in LEAN_MUTATIONS {
        let diffs = run(prefix, &pkg, &|l| zero_free(l, marker));
        failures.extend(check_mutation(prefix, why, &diffs));
    }
    let diffs = run("memory_", &pkg, &swap_write_ports);
    failures.extend(check_mutation(
        "memory_",
        "the write ports swap their priority",
        &diffs,
    ));
    let diffs = run("us_", &pkg, &share_undef);
    failures.extend(check_mutation(
        "us_",
        "two readers of an undef take one free value",
        &diffs,
    ));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn cases_with(cases: &[Case], prefix: &str) -> Vec<Case> {
    cases
        .iter()
        .filter(|c| c.top.starts_with(prefix))
        .cloned()
        .collect()
}

/// A complaint when a mutation made no case differ, or made a case of another op differ.
fn check_mutation(prefix: &str, why: &str, diffs: &[String]) -> Option<String> {
    if diffs.is_empty() {
        Some(format!("no difference for the mutation: {why}"))
    } else {
        diffs
            .iter()
            .find(|d| !d.starts_with(prefix))
            .map(|d| format!("{why}: a difference outside {prefix}: {d}"))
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
    assert!(lean.contains("_root_.«hier_sub».outputs"));
    assert!(lean.contains("_root_.«hier_sub».next"));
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
