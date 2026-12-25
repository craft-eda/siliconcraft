//! The mapping of a Word IR onto the equivalence model.
//!
//! Every Word value becomes a signal, every op a node (or a few), and the state ops become
//! registers, latches and clock gates. Each case that the format page marks as free becomes an
//! explicit `Free` node: `undef`, a division or remainder by zero, a `onehot_mux` off
//! one-hot. A `tristate` is a model `Op::Tristate`. The model is returned only after the verifier of the
//! model has accepted it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::CellLib;
use sc_equiv_model::codes::EQV0351;
use sc_equiv_model::ir::{
    Bit4, Bits4, CellTarget, ClockGate, Conn, DeclName, Dir, Edge, Inst, InstTarget, Latch, Level,
    Model, Module, ModuleId, NamePiece, Node, Op, Port, Reg, RegName, SelectForm, Sig, SigId, Wire,
    WireMember,
};
use sc_equiv_model::verify::verify;
use sc_word::codes::{WRD0103, WRD0114, WRD0121};
use sc_word::{MemberOf, OpId, OpKind, Pred, ResetKind, StrId, ValueId, WModuleId, WordIr};

use crate::codes::{EQV0212, EQV0213, EQV0214, EQV0215, EQV0216};
use crate::cycles;

/// A model that the verifier of the model has accepted, with the notes of the mapping.
#[derive(Clone, PartialEq, Debug)]
pub struct Verified {
    model: Model,
    notes: Vec<Diagnostic>,
}

impl Verified {
    /// The model.
    #[must_use]
    pub fn model(&self) -> &Model {
        &self.model
    }

    /// The notes raised on the way (`EQV0213`); none is an error.
    #[must_use]
    pub fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }

    /// The model and the notes.
    #[must_use]
    pub fn into_parts(self) -> (Model, Vec<Diagnostic>) {
        (self.model, self.notes)
    }
}

/// The result of the mapping before the verifier of the model has seen it.
struct Mapped {
    model: Model,
    notes: Vec<Diagnostic>,
}

/// Maps the Word IR `ir` with the top module `top` onto the model and checks the model with
/// `sc_equiv_model::verify::verify`. Only the modules that the top reaches are mapped. A model
/// that the verifier refuses is refused here with its diagnostics: the design is not proved.
///
/// # Errors
///
/// `EQV0212` when `top` is not a module of the IR, `EQV0215` for an asynchronous reset value
/// that is not constant, `EQV0216` for an op that does not have the shape the verifier of the
/// Word IR guarantees, `WRD0104` for a combinational cycle by the bit rules of the format
/// page, `WRD0121` for a register name that does not name the bits of its op, `WRD0114` for
/// a recursive hierarchy, and every error of the verifier of the model.
pub fn to_model(ir: &WordIr, top: &str) -> Result<Verified, Vec<Diagnostic>> {
    to_model_with(ir, top, &CellLib::default())
}

/// As [`to_model`], with the cells of a Liberty library. An instance of a library module whose
/// cell is an integrated clock gate of `lib` becomes a model clock gate (`clk & latch(en | te)`,
/// `te` = 0 for a cell without a test pin); its other pins stay on a cell instance of the same
/// name only when one of them is neither the enable nor the test enable
/// (`GateSplit::keeps_instance`), which the miter then
/// pairs by name. Every other library instance is a cell as in [`to_model`]; the pin directions
/// come from the ports of the library module in the text.
///
/// Cost: one lookup in `lib` per instance of a library module, `O(log cells)`, and a copy of
/// the connections of a gate.
///
/// # Errors
///
/// As [`to_model`], and `EQV0214` for an instance of a clock gate cell whose library module
/// does not have the clock, enable and gated clock ports of the gate with the directions of the
/// library.
pub fn to_model_with(ir: &WordIr, top: &str, lib: &CellLib) -> Result<Verified, Vec<Diagnostic>> {
    let Mapped { model, notes } = map_ir(ir, top, lib)?;
    verify(&model)?;
    Ok(Verified { model, notes })
}

fn map_ir(ir: &WordIr, top: &str, lib: &CellLib) -> Result<Mapped, Vec<Diagnostic>> {
    let Some(top_id) = ir
        .modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == top && !ir.is_library(*m))
    else {
        return Err(vec![Diagnostic::new(
            EQV0212,
            format!("the Word IR has no module {top:?} to use as the top"),
        )]);
    };
    let mut order = Vec::new();
    let mut state: BTreeMap<WModuleId, bool> = BTreeMap::new();
    let mut errs = Vec::new();
    visit(ir, top_id, &mut state, &mut order, &mut errs);
    if !errs.is_empty() {
        return Err(errs);
    }
    let cyc = cycles::check(ir, &order);
    if !cyc.is_empty() {
        return Err(cyc);
    }
    // Model modules in the module order of the IR.
    let mut reach: Vec<WModuleId> = order.clone();
    reach.sort();
    let ids: BTreeMap<WModuleId, ModuleId> = reach
        .iter()
        .enumerate()
        .map(|(i, m)| (*m, ModuleId(u32::try_from(i).unwrap_or(u32::MAX))))
        .collect();
    let mut modules = Vec::new();
    let mut wires = BTreeMap::new();
    let mut notes = Vec::new();
    let mut errors = Vec::new();
    let mut cells = BTreeMap::new();
    for m in &reach {
        match map_module(ir, *m, &ids, &mut cells, lib) {
            Ok((module, w, mut n)) => {
                if !w.is_empty() {
                    wires.insert(u32::try_from(modules.len()).unwrap_or(u32::MAX), w);
                }
                modules.push(module);
                notes.append(&mut n);
            }
            Err(mut e) => errors.append(&mut e),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let top = ids.get(&top_id).copied().unwrap_or(ModuleId(0));
    Ok(Mapped {
        model: Model {
            modules,
            top,
            wires,
        },
        notes,
    })
}

/// Post-order walk over the instances of module bodies. `state`: false while on the stack,
/// true when done.
fn visit(
    ir: &WordIr,
    m: WModuleId,
    state: &mut BTreeMap<WModuleId, bool>,
    order: &mut Vec<WModuleId>,
    errs: &mut Vec<Diagnostic>,
) {
    state.insert(m, false);
    for op in ir.ops_of(m) {
        if ir.op_kind(op) != OpKind::Inst {
            continue;
        }
        let callee = WModuleId::new(ir.op_attr(op)[0]);
        if ir.is_library(callee) {
            continue;
        }
        match state.get(&callee) {
            Some(false) => errs.push(Diagnostic::new(
                WRD0114,
                format!(
                    "module {:?} instantiates {:?}, which is on the path to it",
                    ir.module_name(m),
                    ir.module_name(callee)
                ),
            )),
            Some(true) => {}
            None => visit(ir, callee, state, order, errs),
        }
    }
    state.insert(m, true);
    order.push(m);
}

/// `name` with a backslash before each character that the grammar of register names reads as
/// punctuation.
fn escape_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '\\' | ',' | '.' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The name of the bits of an array register, highest first, from the name that the text gives it. The text
/// lists the elements from element 0 on (`m[0:3][1:0]` has element 0 first), and element 0 is in the
/// lowest bits of the value. `w` is the width of an element.
fn array_name(name: &RegName, w: u32) -> RegName {
    let bits = name.width().unwrap_or(0);
    let step = usize::try_from(w.max(1)).unwrap_or(usize::MAX);
    let elements = (0..bits).step_by(step);
    RegName(
        elements
            .flat_map(|lo| name.part(lo, lo + u64::from(w)).0)
            .collect(),
    )
}

fn str_of(ir: &WordIr, id: u32) -> &str {
    ir.str(StrId::new(id))
}

/// The name of a port: the page grammar when it parses, else the text as one identifier.
fn decl_name(text: &str) -> DeclName {
    DeclName::parse(text).unwrap_or_else(|_| {
        DeclName::from_pieces(vec![NamePiece {
            prefix: text.to_owned(),
            selectors: Vec::new(),
            written: None,
        }])
    })
}

fn bits4(ir: &WordIr, op: OpId) -> Bits4 {
    let b = ir.const_bits(op);
    Bits4::new(
        (0..b.width())
            .map(|i| if b.bit(i) { Bit4::One } else { Bit4::Zero })
            .collect(),
    )
}

/// Whether a name of the grammar of the format page has an empty name, an empty item or a
/// piece with no identifier (a selector, a dot or a comma where an identifier belongs). A
/// backslash quotes the next character.
fn has_empty_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    let mut ident = 0usize;
    let mut in_selector = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
                if !in_selector {
                    ident += 1;
                }
            }
            ',' | '.' if !in_selector => {
                if ident == 0 {
                    return true;
                }
                ident = 0;
            }
            '[' if !in_selector => {
                if ident == 0 {
                    return true;
                }
                in_selector = true;
            }
            ']' => in_selector = false,
            _ if !in_selector => ident += 1,
            _ => {}
        }
    }
    ident == 0 && !in_selector
}

/// How many operands an op has.
enum Arity {
    Exact(usize),
    AtLeast(usize),
}

/// The operand count that the verifier of the Word IR enforces. `None` for ops that are checked
/// elsewhere (`reg`, `inst`).
fn arity(kind: OpKind) -> Option<Arity> {
    Some(match kind {
        OpKind::Input | OpKind::Const | OpKind::Undef | OpKind::Memory => Arity::Exact(0),
        OpKind::WritePort => Arity::Exact(6),
        OpKind::Output
        | OpKind::Neg
        | OpKind::Not
        | OpKind::AndR
        | OpKind::OrR
        | OpKind::XorR
        | OpKind::Zext
        | OpKind::Sext
        | OpKind::Extract
        | OpKind::Freeze
        | OpKind::Bitcast
        | OpKind::Replicate => Arity::Exact(1),
        OpKind::ArrayCreate => Arity::AtLeast(1),
        OpKind::Sub
        | OpKind::Mul
        | OpKind::DivU
        | OpKind::DivS
        | OpKind::ModU
        | OpKind::ModS
        | OpKind::Shl
        | OpKind::ShrU
        | OpKind::ShrS
        | OpKind::Icmp
        | OpKind::Tristate
        | OpKind::ArrayGet
        | OpKind::Shiftx
        | OpKind::ReadPort
        | OpKind::Latch => Arity::Exact(2),
        OpKind::Mux | OpKind::ClockGate | OpKind::ArrayInject => Arity::Exact(3),
        OpKind::Add | OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Concat => Arity::AtLeast(2),
        OpKind::OnehotMux => Arity::AtLeast(3),
        OpKind::Reg | OpKind::Inst | OpKind::Macc => return None,
    })
}

fn pred_op(p: Pred) -> Op {
    match p {
        Pred::Eq => Op::Eq,
        Pred::Ne => Op::Ne,
        Pred::Ult => Op::Lt { signed: false },
        Pred::Ule => Op::Le { signed: false },
        Pred::Ugt => Op::Gt { signed: false },
        Pred::Uge => Op::Ge { signed: false },
        Pred::Slt => Op::Lt { signed: true },
        Pred::Sle => Op::Le { signed: true },
        Pred::Sgt => Op::Gt { signed: true },
        Pred::Sge => Op::Ge { signed: true },
    }
}

const COND: Op = Op::Mux {
    form: SelectForm::Cond,
};

/// The state of the mapping of one module.
struct Cx<'a> {
    ir: &'a WordIr,
    mname: String,
    sigs: Vec<Sig>,
    nodes: Vec<Node>,
    vmap: BTreeMap<u32, SigId>,
    errs: Vec<Diagnostic>,
    notes: Vec<Diagnostic>,
    /// The first name that holds each bit label of a register, latch or clock gate.
    labels: BTreeMap<String, String>,
    ports: Vec<Port>,
    regs: Vec<Reg>,
    latches: Vec<Latch>,
    clock_gates: Vec<ClockGate>,
    insts: Vec<Inst>,
    /// The input pins of instances that are loads of a wire: `(inst op, input index)`. A load
    /// is no connection of the model instance, so the logic check has no observation point
    /// there (the same cut as the mappings of the RTL and the netlist make).
    loads: std::collections::BTreeSet<(OpId, u32)>,
    /// The position in `insts` of each instance op that has one.
    inst_pos: BTreeMap<OpId, u32>,
    /// The write ports of each memory of the module, in priority order, by the memory op.
    ports_of: BTreeMap<OpId, Vec<OpId>>,
    /// The cell of each library module met so far, shared by all instances of all modules.
    cells: &'a mut BTreeMap<WModuleId, CellTarget>,
    /// The Liberty cells: which library modules are clock gates.
    lib: &'a CellLib,
}

impl Cx<'_> {
    fn new_sig(&mut self, width: u32) -> SigId {
        self.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.sigs.len() - 1).unwrap_or(u32::MAX))
    }

    fn width(&self, s: SigId) -> u32 {
        self.sigs[s.index()].width
    }

    fn sig(&mut self, v: ValueId) -> SigId {
        if let Some(s) = self.vmap.get(&v.raw()) {
            return *s;
        }
        self.errs.push(Diagnostic::new(
            WRD0103,
            format!(
                "{v} is read in module {:?} but is not a value of a live op of it",
                self.mname
            ),
        ));
        self.new_sig(1)
    }

    fn emit(&mut self, op: Op, args: Vec<SigId>, out: SigId) {
        self.nodes.push(Node { op, args, out });
    }

    fn tmp(&mut self, op: Op, args: Vec<SigId>, width: u32) -> SigId {
        let out = self.new_sig(width);
        self.emit(op, args, out);
        out
    }

    fn free(&mut self, width: u32) -> SigId {
        self.tmp(Op::Free, Vec::new(), width)
    }

    /// Left fold of a binary op over the operands, the last node driving `out`.
    fn fold(&mut self, op: &Op, args: &[SigId], out: SigId) {
        let w = self.width(out);
        let mut acc = args[0];
        for (i, a) in args[1..].iter().enumerate() {
            if i + 2 == args.len() {
                self.emit(op.clone(), vec![acc, *a], out);
            } else {
                acc = self.tmp(op.clone(), vec![acc, *a], w);
            }
        }
    }

    /// `macc`: each term is its factors extended to the result width, multiplied, moved up by
    /// its shift (the low bits of the product with zeros below) and then added to or subtracted
    /// from the terms before it; the first term is negated when it is subtracted. The last
    /// step drives `out`.
    fn macc(&mut self, op: OpId, out: SigId) {
        let w = self.width(out);
        let terms = match self.ir.macc_terms_checked(op) {
            Ok(t) => t,
            Err(why) => {
                self.internal(OpKind::Macc, &why);
                return;
            }
        };
        let mut acc: Option<SigId> = None;
        let last = terms.len() - 1;
        for (i, t) in terms.iter().enumerate() {
            let signed = t.ext == sc_word::Ext::Sext;
            let mut factors = Vec::new();
            for v in std::iter::once(t.a).chain(t.b) {
                let s = self.sig(v);
                if self.width(s) > w {
                    self.internal(OpKind::Macc, "has a factor wider than its result");
                    return;
                }
                factors.push(if self.width(s) < w {
                    self.tmp(Op::Ext { signed, width: w }, vec![s], w)
                } else {
                    s
                });
            }
            let mut value = if factors.len() == 2 {
                self.tmp(Op::Mul, factors, w)
            } else {
                factors[0]
            };
            if t.shift > 0 {
                let low = self.tmp(
                    Op::Slice {
                        lo: 0,
                        width: w - t.shift,
                    },
                    vec![value],
                    w - t.shift,
                );
                let zeros = self.tmp(Op::Const(Bits4::from_u64(t.shift, 0)), Vec::new(), t.shift);
                value = self.tmp(Op::Concat, vec![low, zeros], w);
            }
            acc = Some(match acc {
                None if t.sub => self.tmp(Op::Neg, vec![value], w),
                None => value,
                Some(a) => {
                    let op = if t.sub { Op::Sub } else { Op::Add };
                    if i == last {
                        self.emit(op, vec![a, value], out);
                        return;
                    }
                    self.tmp(op, vec![a, value], w)
                }
            });
        }
    }

    fn internal(&mut self, kind: OpKind, why: &str) {
        self.errs.push(Diagnostic::new(
            EQV0216,
            format!(
                "module {:?}: a {} op {why}; the verifier of the Word IR refuses this",
                self.mname,
                kind.name()
            ),
        ));
    }

    /// The bits of `n` elements' index: `ceil(log2 n)`, at least 1.
    fn index_bits(n: u32) -> u32 {
        (n - 1).bit_width().max(1)
    }

    /// An index of an array of `n` elements, as the low `index_bits(n)` bits `lo` and the flag
    /// `high` that a higher bit is set (none when the index has no higher bit). The index is
    /// cut so that the nodes that compare it have the width of the count, not of the index.
    fn array_index(&mut self, idx: SigId, n: u32) -> (SigId, Option<SigId>) {
        let kb = Self::index_bits(n);
        let iw = self.width(idx);
        match iw.cmp(&kb) {
            std::cmp::Ordering::Equal => (idx, None),
            std::cmp::Ordering::Less => {
                let lo = self.tmp(
                    Op::Ext {
                        signed: false,
                        width: kb,
                    },
                    vec![idx],
                    kb,
                );
                (lo, None)
            }
            std::cmp::Ordering::Greater => {
                let lo = self.tmp(Op::Slice { lo: 0, width: kb }, vec![idx], kb);
                let top = self.tmp(
                    Op::Slice {
                        lo: kb,
                        width: iw - kb,
                    },
                    vec![idx],
                    iw - kb,
                );
                let high = self.tmp(Op::RedOr, vec![top], 1);
                (lo, Some(high))
            }
        }
    }

    /// The element `k` of the array `a` of elements of `ew` bits.
    fn element(&mut self, a: SigId, k: u32, ew: u32) -> SigId {
        self.tmp(
            Op::Slice {
                lo: k * ew,
                width: ew,
            },
            vec![a],
            ew,
        )
    }

    /// `array_get`: element `i`; an index of at least the number of elements gives a free value
    /// (one for this op). The elements are chosen by a tree on the bits of the index.
    fn array_get(&mut self, args: &[SigId], out: SigId) {
        let (ew, total) = (self.width(out), self.width(args[0]));
        let n = total / ew;
        let kb = Self::index_bits(n);
        let (lo, high) = self.array_index(args[1], n);
        let mut cur: Vec<SigId> = (0..n).map(|k| self.element(args[0], k, ew)).collect();
        // The positions past the end read the last element: the flag below replaces them.
        cur.resize(1usize << kb, cur[cur.len() - 1]);
        for j in 0..kb {
            let bit = self.tmp(Op::Slice { lo: j, width: 1 }, vec![lo], 1);
            cur = cur
                .chunks(2)
                .map(|p| self.tmp(COND, vec![bit, p[1], p[0]], ew))
                .collect();
        }
        let mut past = high;
        if u64::from(n) != 1u64 << kb {
            let count = self.tmp(Op::Const(Bits4::from_u64(kb, u64::from(n))), Vec::new(), kb);
            let ge = self.tmp(Op::Ge { signed: false }, vec![lo, count], 1);
            past = Some(match past {
                Some(h) => self.tmp(Op::Or, vec![h, ge], 1),
                None => ge,
            });
        }
        match past {
            Some(p) => {
                let free = self.free(ew);
                self.emit(COND, vec![p, free, cur[0]], out);
            }
            None => self.emit(Op::Concat, vec![cur[0]], out),
        }
    }

    /// `shiftx`: the bits of the operand from the start on; a bit at or above the width of
    /// the operand is a free value, and so is every bit when the start is at or past the operand.
    fn shiftx(&mut self, args: &[SigId], out: SigId) {
        let (n, wa, ws) = (self.width(out), self.width(args[0]), self.width(args[1]));
        let pw = wa + n;
        let pad = self.free(n);
        let padded = self.tmp(Op::Concat, vec![pad, args[0]], pw);
        let wc = ws.max(32 - wa.leading_zeros());
        let start = if wc > ws {
            self.tmp(
                Op::Ext {
                    signed: false,
                    width: wc,
                },
                vec![args[1]],
                wc,
            )
        } else {
            args[1]
        };
        let limit = self.tmp(
            Op::Const(Bits4::from_u64(wc, u64::from(wa))),
            Vec::new(),
            wc,
        );
        let past = self.tmp(Op::Ge { signed: false }, vec![start, limit], 1);
        let amt = match wc.cmp(&pw) {
            std::cmp::Ordering::Less => self.tmp(
                Op::Ext {
                    signed: false,
                    width: pw,
                },
                vec![start],
                pw,
            ),
            std::cmp::Ordering::Greater => {
                self.tmp(Op::Slice { lo: 0, width: pw }, vec![start], pw)
            }
            std::cmp::Ordering::Equal => start,
        };
        let shifted = self.tmp(Op::Shr, vec![padded, amt], pw);
        let low = self.tmp(Op::Slice { lo: 0, width: n }, vec![shifted], n);
        let free = self.free(n);
        self.emit(COND, vec![past, free, low], out);
    }

    /// `array_inject`: the array with element `i` replaced; an index of at least the number of
    /// elements changes nothing.
    fn array_inject(&mut self, args: &[SigId], out: SigId) {
        let (total, ew) = (self.width(args[0]), self.width(args[2]));
        let n = total / ew;
        let kb = Self::index_bits(n);
        let (lo, high) = self.array_index(args[1], n);
        let below = high.map(|h| self.tmp(Op::Not, vec![h], 1));
        let mut parts = Vec::new();
        for k in 0..n {
            let old = self.element(args[0], k, ew);
            let at = self.tmp(Op::Const(Bits4::from_u64(kb, u64::from(k))), Vec::new(), kb);
            let mut hit = self.tmp(Op::Eq, vec![lo, at], 1);
            if let Some(b) = below {
                hit = self.tmp(Op::And, vec![hit, b], 1);
            }
            parts.push(self.tmp(COND, vec![hit, args[2], old], ew));
        }
        // The first operand of a concatenation holds the most significant bits.
        parts.reverse();
        self.emit(Op::Concat, parts, out);
    }

    /// A memory of `R` rows of `W` bits: `R` registers of `W` bits named `name[k][W-1:0]` (row
    /// `k`), and the contents `out` as their concatenation, row 0 in the low bits. The write
    /// ports apply to each row in the order of the ops, so the later port wins: for each port the
    /// row takes the bits of `data` that the mask selects when the enable is 1 and the address
    /// is the row. An address of at least the number of rows is no row. The registers have the
    /// clock of the ports; a memory with no port keeps its rows by a clock that never rises.
    /// The nodes grow with the rows, the width and the ports, not with the width of an address.
    fn map_memory(&mut self, op: OpId, out: SigId) {
        let ir = self.ir;
        let Some((rows, w)) = ir.memory_shape(op) else {
            self.internal(OpKind::Memory, "has no rows");
            return;
        };
        let name = str_of(ir, ir.op_attr(op)[1]).to_owned();
        let ports = self.ports_of.get(&op).cloned().unwrap_or_default();
        let clk = match ports.first() {
            Some(p) => {
                let c = ir.op_args(*p)[1];
                self.sig(c)
            }
            None => self.tmp(Op::Const(Bits4::new(vec![Bit4::Zero])), Vec::new(), 1),
        };
        let q: Vec<SigId> = (0..rows).map(|_| self.new_sig(w)).collect();
        let mut cur = q.clone();
        let kb = Self::index_bits(rows);
        for p in &ports {
            let a: Vec<SigId> = ir.op_args(*p).into_iter().map(|v| self.sig(v)).collect();
            if ir.op_args(*p)[1] != ir.op_args(*ports.first().unwrap_or(p))[1] {
                self.internal(OpKind::WritePort, "has another clock than the first port");
                return;
            }
            let (lo, high) = self.array_index(a[2], rows);
            let below = high.map(|h| self.tmp(Op::Not, vec![h], 1));
            let en = match below {
                Some(b) => self.tmp(Op::And, vec![a[3], b], 1),
                None => a[3],
            };
            for (k, row) in cur.iter_mut().enumerate() {
                let at = self.tmp(Op::Const(Bits4::from_u64(kb, k as u64)), Vec::new(), kb);
                let hit = self.tmp(Op::Eq, vec![lo, at], 1);
                let on = self.tmp(Op::And, vec![hit, en], 1);
                let wide = self.tmp(Op::Repl(w), vec![on], w);
                let wm = self.tmp(Op::And, vec![wide, a[5]], w);
                let keep = self.tmp(Op::Not, vec![wm], w);
                let old = self.tmp(Op::And, vec![*row, keep], w);
                let new = self.tmp(Op::And, vec![a[4], wm], w);
                *row = self.tmp(Op::Or, vec![old, new], w);
            }
        }
        for (k, (d, q)) in cur.iter().zip(&q).enumerate() {
            // Row `k` is the run of the bits of the name from `(rows - 1 - k) * w`, the element
            // names that the registers of the rows get after the split of the array register.
            let lo = u64::from(rows - 1 - u32::try_from(k).unwrap_or(0)) * u64::from(w);
            let part = RegName::parse(&name)
                .map(|n| n.part(lo, lo + u64::from(w)))
                .ok()
                .filter(|p| !p.0.is_empty());
            let text = match part {
                Some(p) => p.to_string(),
                None if w == 1 => format!("{}[{k}]", escape_name(&name)),
                None => format!("{}[{k}][{}:0]", escape_name(&name), w - 1),
            };
            let name = self.seq_name("memory row", &text, w);
            self.regs.push(Reg {
                name,
                clk,
                edge: Edge::Pos,
                d: *d,
                en: None,
                sync_rst: None,
                async_rst: None,
                init: None,
                q: *q,
            });
        }
        let mut concat = q;
        concat.reverse();
        self.emit(Op::Concat, concat, out);
    }

    /// Division or remainder: the result is free when the divisor is zero.
    fn division(&mut self, op: Op, args: &[SigId], out: SigId) {
        let w = self.width(out);
        let q = self.tmp(op, args.to_vec(), w);
        let nonzero = self.tmp(Op::RedOr, vec![args[1]], 1);
        let free = self.free(w);
        self.emit(COND, vec![nonzero, q, free], out);
    }

    /// `onehot_mux`: data `i` when bit `i` of the select is the only bit set, else a free value.
    /// The test of each bit uses prefix and suffix ors of the bits of the select, so the
    /// nodes grow linearly with the number of data values.
    fn onehot(&mut self, args: &[SigId], out: SigId) {
        let w = self.width(out);
        let sel = args[0];
        let data = &args[1..];
        let n = data.len();
        let bit: Vec<SigId> = (0..n)
            .map(|i| {
                let lo = u32::try_from(i).unwrap_or(u32::MAX);
                self.tmp(Op::Slice { lo, width: 1 }, vec![sel], 1)
            })
            .collect();
        let mut prefix = vec![bit[0]];
        for i in 1..n {
            let p = self.tmp(Op::Or, vec![prefix[i - 1], bit[i]], 1);
            prefix.push(p);
        }
        let mut suffix = vec![bit[n - 1]; n];
        for i in (0..n - 1).rev() {
            suffix[i] = self.tmp(Op::Or, vec![bit[i], suffix[i + 1]], 1);
        }
        let mut acc = self.free(w);
        for i in (0..n).rev() {
            let others = match (i.checked_sub(1), (i + 1 < n).then_some(i + 1)) {
                (Some(a), Some(b)) => self.tmp(Op::Or, vec![prefix[a], suffix[b]], 1),
                (Some(a), None) => prefix[a],
                (None, Some(b)) => suffix[b],
                (None, None) => unreachable!("a onehot_mux has two data values"),
            };
            let none_else = self.tmp(Op::Not, vec![others], 1);
            let hit = self.tmp(Op::And, vec![bit[i], none_else], 1);
            if i == 0 {
                self.emit(COND, vec![hit, data[0], acc], out);
            } else {
                acc = self.tmp(COND, vec![hit, data[i], acc], w);
            }
        }
    }

    /// Parses and checks the name of a register, latch or clock gate. Returns the name when it
    /// parses and names `width` bits, else an empty name. A name outside the grammar is a note;
    /// an empty name, an empty identifier, a wrong number of bits and a repeated bit are errors.
    fn seq_name(&mut self, what: &str, text: &str, width: u32) -> RegName {
        let module = self.mname.clone();
        let bad = |why: String| {
            Diagnostic::new(
                WRD0121,
                format!("module {module:?}: the name {text:?} of a {what} {why}"),
            )
        };
        if text.is_empty() || has_empty_identifier(text) {
            self.errs
                .push(bad("is empty or has an empty identifier".to_owned()));
            return RegName(Vec::new());
        }
        let name = match RegName::parse(text) {
            Ok(n) => n,
            Err(e) => {
                self.notes.push(Diagnostic::new(
                    EQV0213,
                    format!(
                        "module {module:?}: the name {text:?} of a {what} is not in the name \
                         grammar ({e}); the {what} keeps an internal name"
                    ),
                ));
                return RegName(Vec::new());
            }
        };
        if name.width() != Some(u64::from(width)) {
            self.errs.push(bad(format!(
                "does not name its {width} bits (it names {})",
                name.width()
                    .map_or_else(|| "more than 2^64".to_owned(), |w| w.to_string())
            )));
            return RegName(Vec::new());
        }
        let mut mine = BTreeSet::new();
        for i in 0..u64::from(width) {
            let Some(label) = name.try_bit(i) else {
                continue;
            };
            if let Some(first) = self.labels.get(&label) {
                let why = format!("names the bit {label:?}, which the name {first:?} names too");
                self.errs.push(bad(why));
                return RegName(Vec::new());
            }
            if !mine.insert(label.clone()) {
                self.errs
                    .push(bad(format!("names the bit {label:?} more than once")));
                return RegName(Vec::new());
            }
        }
        for label in mine {
            self.labels.insert(label, text.to_owned());
        }
        name
    }

    fn map_reg(&mut self, op: OpId, args: &[SigId], q: SigId, name: RegName) {
        let ir = self.ir;
        let Some(shape) = ir.reg_shape(op) else {
            self.internal(OpKind::Reg, "has flags that no register has");
            return;
        };
        let expected = 2 + usize::from(shape.enable) + 2 * usize::from(shape.reset.is_some());
        if args.len() != expected {
            self.internal(
                OpKind::Reg,
                &format!("has {} operands, its flags give {expected}", args.len()),
            );
            return;
        }
        let (clk, mut d) = (args[0], args[1]);
        let mut at = 2;
        let mut en = None;
        if shape.enable {
            en = Some(args[at]);
            at += 1;
        }
        let mut sync_rst = None;
        let mut async_rst = None;
        if let Some(kind) = shape.reset {
            let (r, rv) = (args[at], args[at + 1]);
            let rv_op = ir.value_op(ir.op_args(op)[at + 1]);
            let konst = (ir.op_kind(rv_op) == OpKind::Const).then(|| bits4(ir, rv_op));
            match (kind, konst) {
                // `rv` is already a mapped signal; it is used directly as the value of
                // `Reg::async_rst`, with no new node.
                (ResetKind::Async, Some(_)) => async_rst = Some((r, Level::High, rv)),
                (ResetKind::Async, None) => self.errs.push(Diagnostic::new(
                    EQV0215,
                    format!(
                        "module {:?}: the asynchronous reset value of a register is not a constant",
                        self.mname
                    ),
                )),
                (ResetKind::Sync, Some(bits)) => sync_rst = Some((r, bits)),
                (ResetKind::SyncEn, _) => {
                    // next = en ? (r ? rv : d) : state: the reset is part of the data under
                    // the enable.
                    let w = self.width(q);
                    d = self.tmp(COND, vec![r, rv, d], w);
                }
                (ResetKind::Sync, None) => {
                    // next = r ? rv : (en ? d : state), with a register that loads when r | en.
                    let w = self.width(q);
                    d = self.tmp(COND, vec![r, rv, d], w);
                    en = en.map(|e| self.tmp(Op::Or, vec![e, r], 1));
                }
            }
        }
        self.regs.push(Reg {
            name,
            clk,
            edge: Edge::Pos,
            d,
            en,
            sync_rst,
            async_rst,
            init: None,
            q,
        });
    }

    /// The bit that a compare gives the complement of: `x == 1'b0` and `x != 1'b1`, the constant on
    /// either side. The Word IR keeps the latch enable `clk == 1'b0` of a clock gate as a compare, and
    /// the clock rules of the model read a `not` of a clock. A bit of the Word IR is 0 or 1, so the two
    /// are one function for each bit, a clock or not; and both refuse a three-state operand.
    /// A compare that gives the bit itself stays a compare: a copy would hand on a three-state value.
    fn complement_of(&self, op: OpId, args: &[SigId]) -> Option<SigId> {
        let ir = self.ir;
        let inverts = match ir.icmp_pred(op)? {
            Pred::Eq => false,
            Pred::Ne => true,
            _ => return None,
        };
        let is_it = |k: usize| {
            let v = ir.value_op(ir.op_args(op)[k]);
            if ir.op_kind(v) != OpKind::Const {
                return false;
            }
            let c = ir.const_bits(v);
            c.width() == 1 && c.bit(0) == inverts
        };
        (0..2).find(|k| is_it(*k)).map(|k| args[1 - k])
    }

    /// The library cell `callee`: its name and, from the inputs that each of its outputs lists,
    /// the combinational dependencies of the outputs. A registered output lists none.
    ///
    /// A cell of the Liberty library is the target of the library, the one that the RTL and a netlist
    /// have too: with it come the clock pins of a cell that is not modelled (a memory).
    ///
    /// Cost: the table of a cell is built once, in time linear in its ports and listed inputs,
    /// and kept for the whole mapping; an instance clones two `Arc`s.
    fn cell_target(&mut self, callee: WModuleId) -> CellTarget {
        if let Some(cell) = self.cells.get(&callee) {
            return cell.clone();
        }
        let ir = self.ir;
        let mut cell = self.lib.target(ir.module_name(callee));
        if cell.deps.is_none() && ir.is_library(callee) {
            let port = |op: OpId| decl_name(str_of(ir, ir.op_attr(op)[0])).to_string();
            let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for p in ir.ops_of(callee) {
                if matches!(ir.op_kind(p), OpKind::Output) {
                    let inputs = ir
                        .op_args(p)
                        .into_iter()
                        .map(|v| port(ir.value_op(v)))
                        .collect();
                    deps.insert(port(p), inputs);
                }
            }
            cell.deps = Some(Arc::new(deps));
        }
        self.cells.insert(callee, cell.clone());
        cell
    }

    fn map_inst(
        &mut self,
        op: OpId,
        args: &[SigId],
        results: &[SigId],
        ids: &BTreeMap<WModuleId, ModuleId>,
    ) {
        let ir = self.ir;
        let attr = ir.op_attr(op);
        let callee = WModuleId::new(attr[0]);
        let target = match ids.get(&callee) {
            Some(id) if !ir.is_library(callee) => InstTarget::Module(*id),
            _ => InstTarget::Cell(self.cell_target(callee)),
        };
        let mut conns = Vec::new();
        let mut inputs = args.iter();
        let mut outputs = results.iter();
        let mut in_index = 0u32;
        for p in ir.ops_of(callee) {
            let dir = match ir.op_kind(p) {
                OpKind::Input => Dir::In,
                OpKind::Output => Dir::Out,
                _ => continue,
            };
            let sig = if dir == Dir::In {
                in_index += 1;
                if self.loads.contains(&(op, in_index - 1)) {
                    inputs.next();
                    continue;
                }
                inputs.next()
            } else {
                outputs.next()
            };
            if let Some(sig) = sig {
                conns.push(Conn {
                    port: decl_name(str_of(ir, ir.op_attr(p)[0])).to_string(),
                    dir,
                    sig: *sig,
                });
            }
        }
        let name_text = str_of(ir, attr[1]).to_owned();
        let name = match sc_equiv_model::ir::gold_inst_name(&name_text) {
            Ok(n) => n,
            Err(d) => {
                self.errs.push(d);
                return;
            }
        };
        if ir.is_library(callee)
            && self
                .lib
                .get(ir.module_name(callee))
                .is_some_and(|c| c.clock_gate.is_some())
        {
            match self.lib.split_gate(ir.module_name(callee), &conns) {
                Ok(g) => {
                    let te = g.te.unwrap_or_else(|| {
                        self.tmp(Op::Const(Bits4::new(vec![Bit4::Zero])), Vec::new(), 1)
                    });
                    self.clock_gates.push(ClockGate {
                        clk: g.clk,
                        en: g.en,
                        te,
                        gclk: g.gclk,
                    });
                    if g.keeps_instance() {
                        self.insts.push(Inst {
                            name,
                            target,
                            conns: g.rest,
                        });
                    }
                }
                Err(why) => self.errs.push(Diagnostic::new(
                    EQV0214,
                    format!("instance `{name_text}` in module {:?}: {why}", self.mname),
                )),
            }
            return;
        }
        self.inst_pos
            .insert(op, u32::try_from(self.insts.len()).unwrap_or(u32::MAX));
        self.insts.push(Inst {
            name,
            target,
            conns,
        });
    }

    /// The wires of the module `m` from its attach list: one wire for each bit of an entry,
    /// with the members as the model names them. Cost: linear in the bits of the members.
    ///
    /// # Errors
    /// `EQV0351` for a member that has no place in the model: its instance is a clock gate that
    /// the model has no instance for, or its port or pin is not there.
    fn wires(&self, m: WModuleId) -> Result<Vec<Wire>, Diagnostic> {
        let ir = self.ir;
        let ports = ir.inout_ports(m);
        let nth = |callee: WModuleId, want: OpKind, index: u32| -> Option<String> {
            let p = ir
                .ops_of(callee)
                .into_iter()
                .filter(|p| ir.op_kind(*p) == want)
                .nth(usize::try_from(index).ok()?)?;
            Some(str_of(ir, ir.op_attr(p)[0]).to_owned())
        };
        let callee_of = |inst: OpId| WModuleId::new(ir.op_attr(inst)[0]);
        let mut out = Vec::new();
        for e in ir.attach_entries(m) {
            let Some(first) = e.members.first() else {
                continue;
            };
            for k in 0..first.width() {
                let mut members = Vec::new();
                for mem in &e.members {
                    if k >= mem.width() {
                        continue;
                    }
                    let bit = mem.lo + k;
                    let made = match mem.of {
                        MemberOf::Port { port } => {
                            ports.get(port as usize).map(|p| WireMember::Port {
                                name: p.name.to_owned(),
                                bit,
                            })
                        }
                        MemberOf::Pin { inst, pin } => {
                            let callee = callee_of(inst);
                            let name = ir
                                .inout_ports(callee)
                                .get(pin as usize)
                                .map(|p| p.name.to_owned());
                            let at = self.inst_pos.get(&inst).copied();
                            name.zip(at)
                                .map(|(pin, inst)| WireMember::Pin { inst, pin, bit })
                        }
                        MemberOf::Drive { inst, result } => {
                            let name = nth(callee_of(inst), OpKind::Output, result);
                            let at = self.inst_pos.get(&inst).copied();
                            name.zip(at)
                                .map(|(pin, inst)| WireMember::Drive { inst, pin, bit })
                        }
                        MemberOf::Load { inst, pin } => {
                            let name = nth(callee_of(inst), OpKind::Input, pin);
                            let at = self.inst_pos.get(&inst).copied();
                            name.zip(at)
                                .map(|(pin, inst)| WireMember::Load { inst, pin, bit })
                        }
                    };
                    let Some(w) = made else {
                        let place = match mem.of {
                            MemberOf::Port { port } => format!("the inout port {port}"),
                            MemberOf::Pin { inst, .. }
                            | MemberOf::Drive { inst, .. }
                            | MemberOf::Load { inst, .. } => format!(
                                "the instance `{}`, which has no instance in the model (a clock gate) or no such pin",
                                str_of(ir, ir.op_attr(inst)[1])
                            ),
                        };
                        return Err(Diagnostic::new(
                            EQV0351,
                            format!(
                                "module `{}`: a member of the wire `{}` is on {place}",
                                self.mname, e.name
                            ),
                        ));
                    };
                    members.push(w);
                }
                out.push(Wire { members });
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_lines, reason = "one arm per op of the Word IR")]
    fn map_op(&mut self, op: OpId, ids: &BTreeMap<WModuleId, ModuleId>) {
        let ir = self.ir;
        let kind = ir.op_kind(op);
        let raw_args = ir.op_args(op);
        let args: Vec<SigId> = raw_args.into_iter().map(|v| self.sig(v)).collect();
        let attr = ir.op_attr(op);
        let results: Vec<SigId> = ir
            .op_results(op)
            .map(|r| self.vmap.get(&r).copied().unwrap_or(SigId(0)))
            .collect();
        let bad_count = match arity(kind) {
            Some(Arity::Exact(n)) => args.len() != n,
            Some(Arity::AtLeast(n)) => args.len() < n,
            None => false,
        };
        if bad_count {
            self.internal(kind, &format!("has {} operands", args.len()));
            return;
        }
        let Some(&out) = results.first() else {
            // Only an output port and an instance without results make no value.
            match kind {
                OpKind::Output => {
                    self.ports.push(Port {
                        name: decl_name(str_of(ir, attr[0])),
                        dir: Dir::Out,
                        sig: args[0],
                    });
                }
                OpKind::Inst => self.map_inst(op, &args, &results, ids),
                // A write port acts through the registers of its memory (`map_memory`).
                OpKind::WritePort => {}
                _ => self.internal(kind, "makes no value"),
            }
            return;
        };
        let w = self.width(out);
        match kind {
            OpKind::Input => self.ports.push(Port {
                name: decl_name(str_of(ir, attr[0])),
                dir: Dir::In,
                sig: out,
            }),
            OpKind::Output => self.ports.push(Port {
                name: decl_name(str_of(ir, attr[0])),
                dir: Dir::Out,
                sig: args[0],
            }),
            OpKind::Const => self.emit(Op::Const(bits4(ir, op)), Vec::new(), out),
            OpKind::Undef => self.emit(Op::Free, Vec::new(), out),
            OpKind::Add => self.fold(&Op::Add, &args, out),
            OpKind::And => self.fold(&Op::And, &args, out),
            OpKind::Or => self.fold(&Op::Or, &args, out),
            OpKind::Xor => self.fold(&Op::Xor, &args, out),
            OpKind::Sub => self.emit(Op::Sub, args, out),
            OpKind::Mul => self.emit(Op::Mul, args, out),
            OpKind::Shl => self.emit(Op::Shl, args, out),
            OpKind::ShrU => self.emit(Op::Shr, args, out),
            OpKind::ShrS => self.emit(Op::AShr, args, out),
            OpKind::Neg => self.emit(Op::Neg, args, out),
            OpKind::Not => self.emit(Op::Not, args, out),
            OpKind::AndR => self.emit(Op::RedAnd, args, out),
            OpKind::OrR => self.emit(Op::RedOr, args, out),
            OpKind::XorR => self.emit(Op::RedXor, args, out),
            OpKind::DivU => self.division(Op::Div { signed: false }, &args, out),
            OpKind::DivS => self.division(Op::Div { signed: true }, &args, out),
            OpKind::ModU => self.division(Op::Mod { signed: false }, &args, out),
            OpKind::ModS => self.division(Op::Mod { signed: true }, &args, out),
            OpKind::Icmp if let Some(x) = self.complement_of(op, &args) => {
                self.emit(Op::Not, vec![x], out);
            }
            OpKind::Icmp => match ir.icmp_pred(op) {
                Some(p) => self.emit(pred_op(p), args, out),
                None => self.internal(kind, "has a predicate that is not one of the ten"),
            },
            OpKind::Extract => self.emit(
                Op::Slice {
                    lo: attr[0],
                    width: w,
                },
                args,
                out,
            ),
            // A free value of the model is one value for all its uses, which is the meaning of
            // `freeze`; an `undef` has one use, so its two meanings are the same here.
            OpKind::Concat | OpKind::Freeze | OpKind::Bitcast => self.emit(Op::Concat, args, out),
            OpKind::Replicate => self.emit(Op::Repl(attr[0]), args, out),
            OpKind::Zext | OpKind::Sext => self.emit(
                Op::Ext {
                    signed: kind == OpKind::Sext,
                    width: w,
                },
                args,
                out,
            ),
            OpKind::Mux => self.emit(COND, args, out),
            OpKind::ArrayCreate => {
                // The first element is in the lowest bits.
                let mut elems = args;
                elems.reverse();
                self.emit(Op::Concat, elems, out);
            }
            OpKind::ArrayGet | OpKind::ReadPort => self.array_get(&args, out),
            OpKind::Shiftx => self.shiftx(&args, out),
            OpKind::Macc => self.macc(op, out),
            OpKind::Memory => self.map_memory(op, out),
            OpKind::ArrayInject => self.array_inject(&args, out),
            OpKind::OnehotMux => self.onehot(&args, out),
            // The model has the driver as an op; the enable and the data are named in it.
            OpKind::Tristate => self.emit(
                Op::Tristate {
                    en: args[0],
                    d: args[1],
                },
                Vec::new(),
                out,
            ),
            OpKind::Latch => {
                let name = self.seq_name("latch", str_of(ir, attr[1]), w);
                // The mapping keeps the latch as it is; whether a latch is allowed is decided
                // by the check that follows the mapping.
                self.latches.push(Latch {
                    name,
                    en: args[0],
                    en_level: Level::High,
                    d: args[1],
                    q: out,
                });
            }
            OpKind::ClockGate => {
                self.seq_name("clock gate", str_of(ir, attr[1]), w);
                self.clock_gates.push(ClockGate {
                    clk: args[0],
                    en: args[1],
                    te: args[2],
                    gclk: out,
                });
            }
            OpKind::Reg => {
                let mut name = self.seq_name("register", str_of(ir, attr[1]), w);
                let element = ir
                    .value_ty(ValueId::new(ir.op_results(op).start))
                    .stored()
                    .1;
                if element > 0 {
                    name = array_name(&name, element);
                }
                self.map_reg(op, &args, out, name);
            }
            OpKind::Inst => self.map_inst(op, &args, &results, ids),
            // No result: handled before this match.
            OpKind::WritePort => {}
        }
    }
}

fn map_module(
    ir: &WordIr,
    m: WModuleId,
    ids: &BTreeMap<WModuleId, ModuleId>,
    cells: &mut BTreeMap<WModuleId, CellTarget>,
    lib: &CellLib,
) -> Result<(Module, Vec<Wire>, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut loads = std::collections::BTreeSet::new();
    for e in ir.attach_entries(m) {
        for mem in &e.members {
            if let MemberOf::Load { inst, pin } = mem.of {
                loads.insert((inst, pin));
            }
        }
    }
    let mut cx = Cx {
        ir,
        mname: ir.module_name(m).to_owned(),
        sigs: Vec::new(),
        nodes: Vec::new(),
        vmap: BTreeMap::new(),
        errs: Vec::new(),
        notes: Vec::new(),
        labels: BTreeMap::new(),
        ports: Vec::new(),
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts: Vec::new(),
        loads,
        inst_pos: BTreeMap::new(),
        ports_of: ir.memory_ports(m).into_iter().collect(),
        cells,
        lib,
    };
    let ops = ir.ops_of(m);
    for op in &ops {
        for r in ir.op_results(*op) {
            let s = cx.new_sig(ir.value_width(ValueId::new(r)));
            cx.vmap.insert(r, s);
        }
    }
    for op in ops {
        cx.map_op(op, ids);
    }
    if !cx.errs.is_empty() {
        return Err(cx.errs);
    }
    let wires = match cx.wires(m) {
        Ok(w) => w,
        Err(d) => return Err(vec![d]),
    };
    Ok((
        Module {
            name: cx.mname,
            ports: cx.ports,
            sigs: cx.sigs,
            nodes: cx.nodes,
            regs: cx.regs,
            latches: cx.latches,
            clock_gates: cx.clock_gates,
            insts: cx.insts,
        },
        wires,
        cx.notes,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read_text;

    fn parse(text: &str) -> WordIr {
        read_text(text, "t.wir")
            .unwrap_or_else(|d| panic!("{d:#?}"))
            .0
    }

    /// `x` goes through `pass` and `z`, one bit of the result, is fed back as an operand of
    /// the concat: a word cycle through an instance, where no bit reads itself.
    fn word_cycle_without_bit_cycle() -> WordIr {
        let mut ir = parse(
            "sc.word 1\nmodule \"pass\" {\n  %0 = input \"a\" : i2\n  output \"y\" %0\n}\n\
             module \"top\" {\n  %0 = input \"x\" : i1\n  %1 = input \"z\" : i1\n  \
             %2 = concat %0, %1 : i2\n  %3 = inst \"pass\" \"u\" (%2) : i2\n  \
             %4 = extract %3, 1 : i1\n  %5 = extract %3, 0 : i1\n  output \"hi\" %4\n  output \"lo\" %5\n}\n",
        );
        let top = ir
            .modules()
            .into_iter()
            .find(|m| ir.module_name(*m) == "top")
            .unwrap_or_else(|| panic!("no top"));
        let ops = ir.ops_of(top);
        let concat = *ops
            .iter()
            .find(|o| ir.op_kind(**o) == OpKind::Concat)
            .unwrap_or_else(|| panic!("no concat"));
        let extract = *ops
            .iter()
            .find(|o| ir.op_kind(**o) == OpKind::Extract)
            .unwrap_or_else(|| panic!("no extract"));
        let hi = ValueId::new(ir.op_results(extract).start);
        ir.set_arg(concat, 1, hi)
            .unwrap_or_else(|d| panic!("{d:?}"));
        ir
    }

    #[test]
    fn the_mapping_accepts_a_page_legal_design_before_the_verifier_of_the_model() {
        let ir = word_cycle_without_bit_cycle();
        let mapped = map_ir(&ir, "top", &CellLib::default()).unwrap_or_else(|d| panic!("{d:#?}"));
        assert_eq!(mapped.model.modules.len(), 2);
        // `to_model` hands the model out only when the verifier of the model accepts it, and
        // otherwise returns its diagnostics.
        match verify(&mapped.model) {
            Ok(()) => assert!(to_model(&ir, "top").is_ok()),
            Err(d) => {
                let e = to_model(&ir, "top").unwrap_err();
                assert_eq!(e, d);
            }
        }
    }

    #[test]
    fn empty_identifiers_are_found_by_the_grammar() {
        for empty in [
            "", ",", "a,", ",a", "a..b", ".a", "a.", "[3:0]", "a,[1]", "a.[1]",
        ] {
            assert!(has_empty_identifier(empty), "{empty:?}");
        }
        for fine in [
            "a",
            "a[3:0]",
            "a\\,b[1:0]",
            "a.b,c[1]",
            "q[x",
            "foo\\[3\\]",
            "a\\",
        ] {
            assert!(!has_empty_identifier(fine), "{fine:?}");
        }
    }
}
