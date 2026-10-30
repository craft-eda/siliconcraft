//! The mapping of a Word IR onto the equivalence model.
//!
//! Every Word value becomes a signal, every op a node (or a few), and the state ops become
//! registers and clock gates. Each case that the format page marks as free becomes an explicit
//! `Free` node: `dontcare`, a division or remainder by zero, a `onehot_mux` off one-hot and a
//! `tristate` that is off.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{
    Bit4, Bits4, ClockGate, Conn, DeclName, Dir, Edge, Inst, InstTarget, Level, Model, Module,
    ModuleId, NamePiece, Node, Op, Port, Reg, RegName, SelectForm, Sig, SigId,
};
use sc_word::codes::{WRD0103, WRD0114, WRD0121};
use sc_word::{OpId, OpKind, Pred, StrId, ValueId, WModuleId, WordIr};

use crate::codes::{EQV0211, EQV0212, EQV0213, EQV0215};
use crate::cycles;

/// The register flags of `op_attr(op)[0]`: an enable, a reset and an asynchronous reset.
const REG_ENABLE: u32 = 1;
const REG_RESET: u32 = 2;
const REG_ASYNC: u32 = 4;

/// The result of a mapping: the model and the notes (`EQV0213`).
#[derive(Clone, PartialEq, Debug)]
pub struct Mapped {
    /// The model. Check it with `sc_equiv_model::verify::verify`.
    pub model: Model,
    /// Notes raised on the way; none is an error.
    pub notes: Vec<Diagnostic>,
}

/// Maps the Word IR `ir` with the top module `top` onto the model. Only the modules that the
/// top reaches are mapped.
///
/// # Errors
///
/// `EQV0212` when `top` is not a module of the IR, `EQV0211` for a construct outside the
/// one-clock subset, `EQV0215` for an asynchronous reset value that is not constant,
/// `WRD0104` for a combinational cycle by the bit rules of the format page, `WRD0121` for a
/// register name that does not name the bits of its op, and `WRD0114` for a recursive
/// hierarchy.
pub fn to_model(ir: &WordIr, top: &str) -> Result<Mapped, Vec<Diagnostic>> {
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
    let mut notes = Vec::new();
    let mut errors = Vec::new();
    for m in &reach {
        match map_module(ir, *m, &ids, &mut notes) {
            Ok(module) => modules.push(module),
            Err(mut e) => errors.append(&mut e),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let top = ids.get(&top_id).copied().unwrap_or(ModuleId(0));
    Ok(Mapped {
        model: Model { modules, top },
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

fn str_of(ir: &WordIr, id: u32) -> &str {
    ir.str(StrId::new(id))
}

/// The name of a port: the page grammar when it parses, else the text as one identifier.
fn decl_name(text: &str) -> DeclName {
    DeclName::parse(text).unwrap_or_else(|_| DeclName {
        pieces: vec![NamePiece {
            prefix: text.to_owned(),
            selectors: Vec::new(),
            written: None,
        }],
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

struct Cx<'a> {
    ir: &'a WordIr,
    m: WModuleId,
    sigs: Vec<Sig>,
    nodes: Vec<Node>,
    vmap: BTreeMap<u32, SigId>,
    errs: Vec<Diagnostic>,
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
                self.ir.module_name(self.m)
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

    fn konst(&mut self, bits: Bits4) -> SigId {
        let w = bits.width();
        self.tmp(Op::Const(bits), Vec::new(), w)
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

/// Names of the bits of registers and clock gates of a module, for `WRD0121`.
#[derive(Default)]
struct Labels {
    seen: BTreeMap<String, String>,
}

#[allow(clippy::too_many_lines, reason = "one arm per op of the Word IR")]
fn map_module(
    ir: &WordIr,
    m: WModuleId,
    ids: &BTreeMap<WModuleId, ModuleId>,
    notes: &mut Vec<Diagnostic>,
) -> Result<Module, Vec<Diagnostic>> {
    let mut cx = Cx {
        ir,
        m,
        sigs: Vec::new(),
        nodes: Vec::new(),
        vmap: BTreeMap::new(),
        errs: Vec::new(),
    };
    let ops = ir.ops_of(m);
    for op in &ops {
        for r in ir.op_results(*op) {
            let s = cx.new_sig(ir.value_width(ValueId::new(r)));
            cx.vmap.insert(r, s);
        }
    }
    let mname = ir.module_name(m).to_owned();
    let mut ports = Vec::new();
    let mut regs = Vec::new();
    let mut clock_gates = Vec::new();
    let mut insts = Vec::new();
    let mut labels = Labels::default();
    for op in ops {
        let kind = ir.op_kind(op);
        let args: Vec<SigId> = ir.op_args(op).into_iter().map(|v| cx.sig(v)).collect();
        let attr = ir.op_attr(op);
        let results: Vec<SigId> = ir
            .op_results(op)
            .map(|r| cx.vmap.get(&r).copied().unwrap_or(SigId(0)))
            .collect();
        let out = results.first().copied();
        let w = out.map_or(0, |o| cx.width(o));
        match kind {
            OpKind::Input => {
                if let Some(o) = out {
                    ports.push(Port {
                        name: decl_name(str_of(ir, attr[0])),
                        dir: Dir::In,
                        sig: o,
                    });
                }
            }
            OpKind::Output => {
                if let Some(a) = args.first() {
                    ports.push(Port {
                        name: decl_name(str_of(ir, attr[0])),
                        dir: Dir::Out,
                        sig: *a,
                    });
                }
            }
            OpKind::Const => {
                if let Some(o) = out {
                    cx.emit(Op::Const(bits4(ir, op)), Vec::new(), o);
                }
            }
            OpKind::DontCare => {
                if let Some(o) = out {
                    cx.emit(Op::Free, Vec::new(), o);
                }
            }
            OpKind::Add | OpKind::And | OpKind::Or | OpKind::Xor => {
                let f = match kind {
                    OpKind::Add => Op::Add,
                    OpKind::And => Op::And,
                    OpKind::Or => Op::Or,
                    _ => Op::Xor,
                };
                if let Some(o) = out {
                    cx.fold(&f, &args, o);
                }
            }
            OpKind::Sub | OpKind::Mul | OpKind::Shl | OpKind::ShrU | OpKind::ShrS => {
                let f = match kind {
                    OpKind::Sub => Op::Sub,
                    OpKind::Mul => Op::Mul,
                    OpKind::Shl => Op::Shl,
                    OpKind::ShrU => Op::Shr,
                    _ => Op::AShr,
                };
                if let Some(o) = out {
                    cx.emit(f, args, o);
                }
            }
            OpKind::Neg | OpKind::Not | OpKind::AndR | OpKind::OrR | OpKind::XorR => {
                let f = match kind {
                    OpKind::Neg => Op::Neg,
                    OpKind::Not => Op::Not,
                    OpKind::AndR => Op::RedAnd,
                    OpKind::OrR => Op::RedOr,
                    _ => Op::RedXor,
                };
                if let Some(o) = out {
                    cx.emit(f, args, o);
                }
            }
            OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS => {
                let signed = matches!(kind, OpKind::DivS | OpKind::ModS);
                let f = if matches!(kind, OpKind::DivU | OpKind::DivS) {
                    Op::Div { signed }
                } else {
                    Op::Mod { signed }
                };
                if let Some(o) = out {
                    let q = cx.tmp(f, args.clone(), w);
                    let nonzero = cx.tmp(Op::RedOr, vec![args[1]], 1);
                    let free = cx.tmp(Op::Free, Vec::new(), w);
                    cx.emit(
                        Op::Mux {
                            form: SelectForm::Cond,
                        },
                        vec![nonzero, q, free],
                        o,
                    );
                }
            }
            OpKind::Icmp => {
                if let Some(o) = out {
                    let p = Pred::from_code(attr[0]).unwrap_or(Pred::Eq);
                    cx.emit(pred_op(p), args, o);
                }
            }
            OpKind::Slice => {
                if let Some(o) = out {
                    cx.emit(
                        Op::Slice {
                            lo: attr[0],
                            width: w,
                        },
                        args,
                        o,
                    );
                }
            }
            OpKind::Concat => {
                if let Some(o) = out {
                    cx.emit(Op::Concat, args, o);
                }
            }
            OpKind::Replicate => {
                if let Some(o) = out {
                    cx.emit(Op::Repl(attr[0]), args, o);
                }
            }
            OpKind::Zext | OpKind::Sext => {
                if let Some(o) = out {
                    cx.emit(
                        Op::Ext {
                            signed: kind == OpKind::Sext,
                            width: w,
                        },
                        args,
                        o,
                    );
                }
            }
            OpKind::Mux => {
                if let Some(o) = out {
                    cx.emit(
                        Op::Mux {
                            form: SelectForm::Cond,
                        },
                        args,
                        o,
                    );
                }
            }
            OpKind::OnehotMux => {
                if let Some(o) = out {
                    let sel = args[0];
                    let n = args.len() - 1;
                    let mut acc = cx.tmp(Op::Free, Vec::new(), w);
                    for i in (0..n).rev() {
                        let mut bits = vec![Bit4::Zero; n];
                        bits[i] = Bit4::One;
                        let c = cx.konst(Bits4::new(bits));
                        let hit = cx.tmp(Op::Eq, vec![sel, c], 1);
                        let mux = Op::Mux {
                            form: SelectForm::Cond,
                        };
                        if i == 0 {
                            cx.emit(mux, vec![hit, args[1], acc], o);
                        } else {
                            acc = cx.tmp(mux, vec![hit, args[i + 1], acc], w);
                        }
                    }
                }
            }
            OpKind::Tristate => {
                if let Some(o) = out {
                    let free = cx.tmp(Op::Free, Vec::new(), w);
                    cx.emit(
                        Op::Mux {
                            form: SelectForm::Cond,
                        },
                        vec![args[0], args[1], free],
                        o,
                    );
                }
            }
            OpKind::Latch => cx.errs.push(Diagnostic::new(
                EQV0211,
                format!(
                    "module {mname:?} has the latch {:?}; only a clock gate may hold a latch",
                    str_of(ir, attr[1])
                ),
            )),
            OpKind::ClockGate => {
                if let Some(o) = out {
                    seq_name(
                        ir,
                        &mname,
                        "clock gate",
                        str_of(ir, attr[1]),
                        w,
                        &mut labels,
                        notes,
                        &mut cx.errs,
                    );
                    clock_gates.push(ClockGate {
                        clk: args[0],
                        en: args[1],
                        te: args[2],
                        gclk: o,
                    });
                }
            }
            OpKind::Reg => {
                if let Some(o) = out {
                    let name = seq_name(
                        ir,
                        &mname,
                        "register",
                        str_of(ir, attr[1]),
                        w,
                        &mut labels,
                        notes,
                        &mut cx.errs,
                    );
                    map_reg(&mut cx, &mname, op, attr[0], &args, o, name, &mut regs);
                }
            }
            OpKind::Inst => {
                let callee = WModuleId::new(attr[0]);
                let target = match ids.get(&callee) {
                    Some(id) if !ir.is_library(callee) => InstTarget::Module(*id),
                    _ => InstTarget::Cell(ir.module_name(callee).to_owned()),
                };
                let mut conns = Vec::new();
                let mut inputs = args.iter();
                let mut outputs = results.iter();
                for p in ir.ops_of(callee) {
                    let dir = match ir.op_kind(p) {
                        OpKind::Input => Dir::In,
                        OpKind::Output => Dir::Out,
                        _ => continue,
                    };
                    let sig = if dir == Dir::In {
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
                insts.push(Inst {
                    name: str_of(ir, attr[1]).to_owned(),
                    target,
                    conns,
                });
            }
        }
    }
    if !cx.errs.is_empty() {
        return Err(cx.errs);
    }
    Ok(Module {
        name: mname,
        ports,
        sigs: cx.sigs,
        nodes: cx.nodes,
        regs,
        latches: Vec::new(),
        clock_gates,
        insts,
    })
}

/// Parses and checks the name of a register or clock gate. Returns the name when it parses
/// and names `width` bits, else an empty name.
#[allow(clippy::too_many_arguments, reason = "context of one diagnostic")]
fn seq_name(
    ir: &WordIr,
    module: &str,
    what: &str,
    text: &str,
    width: u32,
    labels: &mut Labels,
    notes: &mut Vec<Diagnostic>,
    errs: &mut Vec<Diagnostic>,
) -> RegName {
    let _ = ir;
    let bad = |why: String| {
        Diagnostic::new(
            WRD0121,
            format!("module {module:?}: the name {text:?} of a {what} {why}"),
        )
    };
    let name = match RegName::parse(text) {
        Ok(n) => n,
        Err(e) if e.message.starts_with("empty") => {
            errs.push(bad(format!("is empty or has an empty identifier ({e})")));
            return RegName(Vec::new());
        }
        Err(e) => {
            notes.push(Diagnostic::new(
                EQV0213,
                format!(
                    "module {module:?}: the name {text:?} of a {what} is not in the name grammar \
                     ({e}); the {what} keeps an internal name"
                ),
            ));
            return RegName(Vec::new());
        }
    };
    if name.width() != Some(u64::from(width)) {
        errs.push(bad(format!(
            "does not name its {width} bits (it names {})",
            name.width()
                .map_or_else(|| "more than 2^64".to_owned(), |w| w.to_string())
        )));
        return RegName(Vec::new());
    }
    for i in 0..u64::from(width) {
        let Some(label) = name.try_bit(i) else {
            continue;
        };
        if let Some(first) = labels.seen.get(&label) {
            errs.push(bad(format!(
                "names the bit {label:?}, which the name {first:?} names too"
            )));
            return RegName(Vec::new());
        }
    }
    for i in 0..u64::from(width) {
        if let Some(label) = name.try_bit(i) {
            labels.seen.insert(label, text.to_owned());
        }
    }
    name
}

#[allow(clippy::too_many_arguments, reason = "context of one register")]
fn map_reg(
    cx: &mut Cx<'_>,
    mname: &str,
    op: OpId,
    flags: u32,
    args: &[SigId],
    q: SigId,
    name: RegName,
    regs: &mut Vec<Reg>,
) {
    let ir = cx.ir;
    let (clk, mut d) = (args[0], args[1]);
    let mut at = 2;
    let mut en = None;
    if flags & REG_ENABLE != 0 {
        en = args.get(at).copied();
        at += 1;
    }
    let mut sync_rst = None;
    let mut async_rst = None;
    if flags & REG_RESET != 0 {
        let (r, rv) = (args[at], args[at + 1]);
        let rv_value = ir.op_args(op)[at + 1];
        let rv_op = ir.value_op(rv_value);
        let konst = (ir.op_kind(rv_op) == OpKind::Const).then(|| bits4(ir, rv_op));
        if flags & REG_ASYNC != 0 {
            if let Some(bits) = konst {
                async_rst = Some((r, Level::High, bits));
            } else {
                cx.errs.push(Diagnostic::new(
                    EQV0215,
                    format!(
                        "module {mname:?}: the asynchronous reset value of a register is not a constant"
                    ),
                ));
            }
        } else if let Some(bits) = konst {
            sync_rst = Some((r, bits));
        } else {
            // next = r ? rv : (en ? d : state), with a register that loads when r | en.
            let w = cx.width(q);
            d = cx.tmp(
                Op::Mux {
                    form: SelectForm::Cond,
                },
                vec![r, rv, d],
                w,
            );
            en = en.map(|e| cx.tmp(Op::Or, vec![e, r], 1));
        }
    }
    regs.push(Reg {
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
