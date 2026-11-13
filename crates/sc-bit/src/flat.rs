//! The Bit IR of one module with every instance copied into it: the flat view of `synth.inline`
//! and the measurement of `bench footprint`.
//!
//! The copy is the flat netlist of the module: one node per node of each occurrence, one
//! sequential element, cell and fixed cell per occurrence, no instance. Names of sequential
//! elements and fixed cells are the instance path, a `/`, and the name in the callee. Origins and
//! datapath regions are not carried (the flat module is scope 0 only).
//!
//! The copy refuses what it cannot do correctly ([`FlatRefusal`]): a tri-state port in any
//! module of the tree, an instance whose pins do not match the ports of its callee, an input
//! node that no port binds, a node with no copy, a cell without outputs, a loop through logic
//! and two elements with the same flat name. Nothing becomes constant zero silently.
//!
//! Scale: the copy is serial, and three parts follow the flat design and not one occurrence:
//! the new value, the sets of flat names (one string per sequential element and fixed cell, for
//! the collision check) and the placeholders of the instances on a loop. A map per occurrence is
//! sized by the nodes of the callee and freed when the occurrence is done. The copy of a design of
//! millions of gates is held by one thread.

#![allow(
    clippy::many_single_char_names,
    reason = "ids of the source and the copy read best as c, i, k, m, n, s"
)]

use std::collections::{HashMap, HashSet};
use std::fmt;

use sc_api::diag::Diagnostic;

use crate::ids::{BInstId, BModuleId, CellId, NodeId, SeqId};
use crate::ir::{BitIr, DffSpec};
use crate::kind::{BitPortDir, CellKind, NodeKind};
use crate::lit::Lit;

/// What a flat copy holds besides the value.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FlatStats {
    /// Occurrences of modules copied, the top included.
    pub occurrences: u64,
}

/// Why a copy was refused. Each case has its own meaning, and a caller gives each its own code.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FlatRefusal {
    /// A module of the tree has a tri-state port.
    TriState,
    /// An instance or a cell has other pin counts than its callee or its outputs.
    PortCount,
    /// An input node that no port binds, or a node that has no copy.
    Unbound,
    /// Two sequential elements, or two fixed cells, get the same flat name.
    Name,
    /// A cell with no outputs.
    NoOutputs,
    /// A loop through logic that no instance breaks.
    Loop,
}

/// The error of [`inline_all`].
#[derive(Clone, Debug)]
pub enum FlatError {
    /// The copy was refused; the text names the module, instance or element.
    Refused(FlatRefusal, String),
    /// A builder of the new value failed.
    Build(Diagnostic),
}

impl fmt::Display for FlatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlatError::Refused(_, m) => f.write_str(m),
            FlatError::Build(d) => f.write_str(&d.message),
        }
    }
}

impl std::error::Error for FlatError {}

impl From<Diagnostic> for FlatError {
    fn from(d: Diagnostic) -> Self {
        FlatError::Build(d)
    }
}

fn refuse<T>(kind: FlatRefusal, message: String) -> Result<T, FlatError> {
    Err(FlatError::Refused(kind, message))
}

/// One occurrence being copied: its node map and the places that wait for a data input.
struct Frame {
    module: BModuleId,
    path: String,
    /// New literal (uncomplemented) of each old node.
    map: HashMap<u32, Lit>,
    /// Old cell to the new outputs, old instance to the new outputs.
    cells: HashMap<u32, Vec<Lit>>,
    insts: HashMap<u32, Vec<Lit>>,
    /// Sequential elements created with a placeholder data input: (old, new).
    pending: Vec<(SeqId, SeqId)>,
    /// Nodes on the stack of the walk, with their stack index.
    open: HashMap<u32, usize>,
    /// Instances whose outputs feed their own inputs (acyclic once flat): copied with
    /// placeholder inputs that are replaced at the end.
    deferred: HashSet<u32>,
    /// For each deferred instance: its input literals in the source, and the placeholders.
    pending_inst: Vec<(Vec<Lit>, Vec<Lit>)>,
}

struct Flat<'a> {
    src: &'a BitIr,
    dst: BitIr,
    top: BModuleId,
    stats: FlatStats,
    /// Placeholder literal to the literal that takes its place.
    fix: Vec<(Lit, Lit)>,
    /// The flat names of the sequential elements and of the fixed cells made so far.
    seq_names: HashSet<String>,
    cell_names: HashSet<String>,
}

impl Flat<'_> {
    fn name(frame: &Frame, base: &str) -> String {
        if frame.path.is_empty() {
            base.to_owned()
        } else {
            format!("{}/{base}", frame.path)
        }
    }

    /// The new literal of `l` in the occurrence; a node with no copy is an error.
    fn lit(&self, frame: &Frame, l: Lit) -> Result<Lit, FlatError> {
        let Some(&base) = frame.map.get(&l.node().raw()) else {
            return refuse(
                FlatRefusal::Unbound,
                format!(
                    "{} of module {} has no copy: a signal with no binding",
                    l.node(),
                    self.src.module_name(frame.module)
                ),
            );
        };
        Ok(if l.is_compl() { base.not() } else { base })
    }

    /// The nodes that `n` needs before it can be built.
    fn needs(&self, frame: &Frame, n: NodeId) -> Vec<NodeId> {
        let src = self.src;
        let mut lits: Vec<Lit> = Vec::new();
        match src.node_kind(n) {
            NodeKind::And | NodeKind::Xor => lits.extend(src.fanins(n)),
            NodeKind::CellOut => {
                let [c, _] = src.fanins(n).map(Lit::raw);
                lits.extend(src.cell_inputs(CellId::new(c)));
            }
            NodeKind::InstOut => {
                let [i, _] = src.fanins(n).map(Lit::raw);
                if !frame.deferred.contains(&i) {
                    lits.extend(src.inst_inputs(BInstId::new(i)));
                }
            }
            // A sequential element is a source: its inputs are patched after the walk.
            NodeKind::Const0
            | NodeKind::Input
            | NodeKind::Dff
            | NodeKind::Latch
            | NodeKind::ClockGate => {}
        }
        lits.into_iter().map(Lit::node).collect()
    }

    /// Builds node `root` of the occurrence and everything it needs.
    fn resolve(&mut self, frame: &mut Frame, root: NodeId) -> Result<(), FlatError> {
        let mut stack = vec![root];
        while let Some(&n) = stack.last() {
            if frame.map.contains_key(&n.raw()) {
                stack.pop();
                continue;
            }
            let todo: Vec<NodeId> = self
                .needs(frame, n)
                .into_iter()
                .filter(|d| !frame.map.contains_key(&d.raw()))
                .collect();
            if !todo.is_empty() {
                if let Some(&from) = frame.open.get(&n.raw()) {
                    // Defer an instance on the cycle: the stack from the earlier visit of `n`
                    // holds the path (open nodes) and their pending inputs.
                    let inst = stack[from..]
                        .iter()
                        .filter(|x| frame.open.contains_key(&x.raw()))
                        .find(|x| self.src.node_kind(**x) == NodeKind::InstOut);
                    if let Some(x) = inst {
                        let [i, _] = self.src.fanins(*x).map(Lit::raw);
                        frame.deferred.insert(i);
                        frame.open.clear();
                        stack.clear();
                        stack.push(root);
                        continue;
                    }
                    return refuse(
                        FlatRefusal::Loop,
                        format!(
                            "loop through {n} ({:?}) in module {} without an instance",
                            self.src.node_kind(n),
                            self.src.module_name(frame.module)
                        ),
                    );
                }
                frame.open.insert(n.raw(), stack.len() - 1);
                stack.extend(todo);
                continue;
            }
            frame.open.remove(&n.raw());
            stack.pop();
            self.build(frame, n)?;
        }
        Ok(())
    }

    /// The output `k` of the list `outs` of `what` in the occurrence, or the error of a pin
    /// that the callee does not have.
    fn pin(&self, frame: &Frame, what: &str, outs: &[Lit], k: u32) -> Result<Lit, FlatError> {
        outs.get(k as usize).copied().map_or_else(
            || {
                refuse(
                    FlatRefusal::PortCount,
                    format!(
                        "output {k} of {what} in module {} does not exist: it has {}",
                        self.src.module_name(frame.module),
                        outs.len()
                    ),
                )
            },
            Ok,
        )
    }

    #[allow(clippy::too_many_lines, reason = "one arm for each kind of node")]
    fn build(&mut self, frame: &mut Frame, n: NodeId) -> Result<(), FlatError> {
        let m = self.top;
        let src = self.src;
        let new = match src.node_kind(n) {
            NodeKind::Const0 => Lit::FALSE,
            // An input that a port bound is in the map already.
            NodeKind::Input => {
                return refuse(
                    FlatRefusal::Unbound,
                    format!(
                        "input {n} of module {} is bound by no port",
                        src.module_name(frame.module)
                    ),
                );
            }
            NodeKind::And => {
                let [a, b] = src.fanins(n);
                let (a, b) = (self.lit(frame, a)?, self.lit(frame, b)?);
                self.dst.and(m, a, b, None)?
            }
            NodeKind::Xor => {
                let [a, b] = src.fanins(n);
                let (a, b) = (self.lit(frame, a)?, self.lit(frame, b)?);
                self.dst.xor(m, a, b, None)?
            }
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                let Some(s) = src.seq_of(n) else {
                    return Err(FlatError::Build(Diagnostic::new(
                        crate::codes::BIT0105,
                        format!("{n} is a sequential node with no element row"),
                    )));
                };
                let i = src.seq_info(s);
                let name = Self::name(frame, src.str(src.seq_name(s)));
                if !self.seq_names.insert(name.clone()) {
                    return refuse(
                        FlatRefusal::Name,
                        format!(
                            "the sequential element {name} of module {} gets a flat name that another element has",
                            src.module_name(frame.module)
                        ),
                    );
                }
                let (ns, out) = match i.kind {
                    NodeKind::Dff => self.dst.dff(
                        m,
                        DffSpec {
                            clk: Lit::FALSE,
                            d: Lit::FALSE,
                            en: i.en.map(|_| Lit::FALSE),
                            async_ctrl: i.async_ctrl.map(|c| (Lit::FALSE, c.1)),
                            sync_ctrl: i.sync_ctrl.map(|c| (Lit::FALSE, c.1)),
                        },
                        &name,
                        None,
                    )?,
                    NodeKind::Latch => self.dst.latch(m, Lit::FALSE, Lit::FALSE, &name, None)?,
                    _ => self
                        .dst
                        .clock_gate(m, Lit::FALSE, Lit::FALSE, Lit::FALSE, &name, None)?,
                };
                frame.pending.push((s, ns));
                out
            }
            NodeKind::CellOut => {
                let [c, pin] = src.fanins(n).map(Lit::raw);
                if !frame.cells.contains_key(&c) {
                    let cell = CellId::new(c);
                    let ins = src
                        .cell_inputs(cell)
                        .into_iter()
                        .map(|x| self.lit(frame, x))
                        .collect::<Result<Vec<Lit>, FlatError>>()?;
                    let kind = src.cell_kind(cell);
                    let lib = src.cell_libcell(cell);
                    let outs = if kind == CellKind::Fixed {
                        let (pi, po) = src.cell_master_pins(cell);
                        if pi.len() != ins.len() {
                            return refuse(
                                FlatRefusal::PortCount,
                                format!(
                                    "the fixed cell {} of module {} has {} input pins and {} inputs",
                                    src.str(src.cell_name(cell)),
                                    src.module_name(frame.module),
                                    pi.len(),
                                    ins.len()
                                ),
                            );
                        }
                        let pairs: Vec<(u16, Lit)> = pi.into_iter().zip(ins).collect();
                        let name = Self::name(frame, src.str(src.cell_name(cell)));
                        if !self.cell_names.insert(name.clone()) {
                            return refuse(
                                FlatRefusal::Name,
                                format!(
                                    "the fixed cell {name} of module {} gets a flat name that another cell has",
                                    src.module_name(frame.module)
                                ),
                            );
                        }
                        self.dst.fixed_cell(m, lib, &name, &pairs, &po, None)?.1
                    } else {
                        self.dst.cell(m, kind, lib, &ins, None)?.1
                    };
                    frame.cells.insert(c, outs);
                }
                let what = format!("cell {}", CellId::new(c));
                self.pin(frame, &what, &frame.cells[&c], pin)?
            }
            NodeKind::InstOut => {
                let [i, k] = src.fanins(n).map(Lit::raw);
                self.expand_inst(frame, BInstId::new(i))?;
                let what = format!("instance {}", src.str(src.inst_name(BInstId::new(i))));
                self.pin(frame, &what, &frame.insts[&i], k)?
            }
        };
        frame.map.insert(n.raw(), new);
        Ok(())
    }

    /// Copies the instance `i` of the occurrence (once).
    fn expand_inst(&mut self, frame: &mut Frame, i: BInstId) -> Result<(), FlatError> {
        if frame.insts.contains_key(&i.raw()) {
            return Ok(());
        }
        let src = self.src;
        let old = src.inst_inputs(i);
        let path = Self::name(frame, src.str(src.inst_name(i)));
        let outs = if frame.deferred.contains(&i.raw()) {
            let mut phs = Vec::with_capacity(old.len());
            for _ in &old {
                phs.push(self.dst.and(self.top, Lit::TRUE, Lit::TRUE, None)?);
            }
            let outs = self.expand(src.inst_callee(i), &phs, path)?;
            frame.pending_inst.push((old, phs));
            outs
        } else {
            let ins = old
                .into_iter()
                .map(|x| self.lit(frame, x))
                .collect::<Result<Vec<Lit>, FlatError>>()?;
            self.expand(src.inst_callee(i), &ins, path)?
        };
        frame.insts.insert(i.raw(), outs);
        Ok(())
    }

    /// Copies one occurrence of `module` with `inputs` on its input bits, in port order, and
    /// returns the literals of its output bits, in port order.
    #[allow(
        clippy::too_many_lines,
        reason = "the walk of one occurrence in its order"
    )]
    fn expand(
        &mut self,
        module: BModuleId,
        inputs: &[Lit],
        path: String,
    ) -> Result<Vec<Lit>, FlatError> {
        self.stats.occurrences += 1;
        let src = self.src;
        let mname = src.module_name(module);
        let n_in = src
            .ports_of(module)
            .into_iter()
            .filter(|p| src.ports.dir.get(p.raw()) == &BitPortDir::In)
            .count();
        if n_in != inputs.len() {
            return refuse(
                FlatRefusal::PortCount,
                format!(
                    "the instance {} of module {mname} binds {} inputs, the module has {n_in}",
                    if path.is_empty() { "(top)" } else { &path },
                    inputs.len()
                ),
            );
        }
        let mut frame = Frame {
            module,
            path,
            map: HashMap::new(),
            cells: HashMap::new(),
            insts: HashMap::new(),
            pending: Vec::new(),
            open: HashMap::new(),
            deferred: HashSet::new(),
            pending_inst: Vec::new(),
        };
        let mut outs_old = Vec::new();
        let mut next_in = 0usize;
        for p in src.ports_of(module) {
            let driver = Lit::from_raw(*src.ports.driver.get(p.raw()));
            match src.ports.dir.get(p.raw()) {
                BitPortDir::In => {
                    frame.map.insert(driver.node().raw(), inputs[next_in]);
                    next_in += 1;
                }
                BitPortDir::Out => outs_old.push(driver),
                BitPortDir::TriOut => {
                    return refuse(
                        FlatRefusal::TriState,
                        format!(
                            "module {mname} has the tri-state port {}[{}]",
                            src.str(crate::ids::BStrId::new(*src.ports.name.get(p.raw()))),
                            *src.ports.bit.get(p.raw())
                        ),
                    );
                }
            }
        }
        for n in src.nodes_of(module) {
            self.resolve(&mut frame, n)?;
        }
        for c in src.cells_of(module) {
            if src.cell_output_count(c) == 0 {
                return refuse(
                    FlatRefusal::NoOutputs,
                    format!("the cell {c} of module {mname} has no outputs"),
                );
            }
        }
        for i in src.insts_of(module) {
            self.expand_inst(&mut frame, i)?;
        }
        loop {
            if let Some((old_lits, phs)) = frame.pending_inst.pop() {
                for (o, ph) in old_lits.into_iter().zip(phs) {
                    self.resolve(&mut frame, o.node())?;
                    let t = self.lit(&frame, o)?;
                    self.fix.push((ph, t));
                }
                continue;
            }
            let Some((old, new)) = frame.pending.pop() else {
                break;
            };
            let i = src.seq_info(old);
            let mut lits: Vec<Lit> = Vec::new();
            lits.extend(i.clk);
            lits.extend(i.en);
            lits.extend(i.async_ctrl.map(|c| c.0));
            lits.extend(i.sync_ctrl.map(|c| c.0));
            lits.push(i.data);
            for l in &lits {
                self.resolve(&mut frame, l.node())?;
            }
            let map = |l: Option<Lit>| -> Result<u32, FlatError> {
                l.map_or(Ok(crate::ids::NONE), |l| Ok(self.lit(&frame, l)?.raw()))
            };
            let ctrl = if i.kind == NodeKind::Latch {
                [map(i.en)?, crate::ids::NONE]
            } else {
                [map(i.clk)?, map(i.en)?]
            };
            let async_ = map(i.async_ctrl.map(|c| c.0))?;
            let sync = map(i.sync_ctrl.map(|c| c.0))?;
            let data = self.lit(&frame, i.data)?.raw();
            let d = &mut self.dst;
            d.seqs.ctrl.set(new.raw(), ctrl);
            d.seqs.async_.set(new.raw(), async_);
            d.seqs.sync.set(new.raw(), sync);
            d.seqs.data.set(new.raw(), data);
        }
        let mut outs = Vec::with_capacity(outs_old.len());
        for d in outs_old {
            self.resolve(&mut frame, d.node())?;
            outs.push(self.lit(&frame, d)?);
        }
        Ok(outs)
    }
}

impl Flat<'_> {
    /// Replaces the placeholders of the deferred instances by their literals and kills them.
    fn substitute(&mut self) -> Result<(), FlatError> {
        if self.fix.is_empty() {
            return Ok(());
        }
        let pairs: Vec<(NodeId, Lit)> = self.fix.iter().map(|(ph, t)| (ph.node(), *t)).collect();
        self.dst.resolve_placeholders(&pairs)?;
        Ok(())
    }
}

/// The module `top` of `ir` with every instance copied, as a new value of one module named
/// like `top`. Dead rows are not copied.
///
/// # Errors
/// [`FlatError::Refused`] with the case ([`FlatRefusal`]): a tri-state port in a module of the
/// tree, pin counts that do not match, an input or node with no binding, a cell without
/// outputs, a loop through logic, or two elements with one flat name; [`FlatError::Build`] for
/// an error of a builder of the new value.
pub fn inline_all(ir: &BitIr, top: BModuleId) -> Result<(BitIr, FlatStats), FlatError> {
    let mut flat = Flat {
        src: ir,
        dst: BitIr::new(),
        top: BModuleId::new(0),
        stats: FlatStats::default(),
        fix: Vec::new(),
        seq_names: HashSet::new(),
        cell_names: HashSet::new(),
    };
    let m = flat.dst.add_module(ir.module_name(top));
    flat.top = m;
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for p in ir.ports_of(top) {
        let name = ir.str(crate::ids::BStrId::new(*ir.ports.name.get(p.raw())));
        let bit = *ir.ports.bit.get(p.raw());
        match ir.ports.dir.get(p.raw()) {
            BitPortDir::In => {
                inputs.push(flat.dst.add_input(m, name, bit)?);
            }
            BitPortDir::Out => outputs.push((name, bit)),
            BitPortDir::TriOut => {
                return refuse(
                    FlatRefusal::TriState,
                    format!(
                        "module {} has the tri-state port {name}[{bit}]",
                        ir.module_name(top)
                    ),
                );
            }
        }
    }
    let outs = flat.expand(top, &inputs, String::new())?;
    for ((name, bit), d) in outputs.into_iter().zip(outs) {
        flat.dst.add_output(m, name, bit, d)?;
    }
    flat.substitute()?;
    Ok((flat.dst, flat.stats))
}
