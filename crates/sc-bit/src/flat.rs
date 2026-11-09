//! The Bit IR of one module with every instance copied into it: a flat view, for measuring what
//! it costs per node next to the hierarchical value (`bench footprint`).
//!
//! The copy is the flat netlist of the module: one node per node of each occurrence, one
//! sequential element, cell and fixed cell per occurrence, no instance. Names of sequential
//! elements and fixed cells are the instance path, a `/`, and the name in the callee. Origins and
//! datapath regions are not carried (the flat module is scope 0 only), and tri-state ports of
//! the top are not copied (they are counted). The cost follows the flat size: a map per
//! occurrence sized by the nodes of the callee, freed when the occurrence is done.

#![allow(
    clippy::many_single_char_names,
    reason = "ids of the source and the copy read best as c, i, k, m, n, s"
)]

use std::collections::HashMap;

use crate::ids::{BModuleId, CellId, NodeId, SeqId};
use crate::ir::{BitIr, DffSpec};
use crate::kind::{BitPortDir, CellKind, NodeKind};
use crate::lit::Lit;

/// What a flat copy holds besides the value.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FlatStats {
    /// Occurrences of modules copied, the top included.
    pub occurrences: u64,
    /// Tri-state ports of the top that were left out.
    pub tri_ports_skipped: u32,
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
    /// Nodes on the stack of the walk, to refuse a loop.
    /// Nodes on the stack of the walk, with their stack index.
    open: HashMap<u32, usize>,
    /// Instances whose outputs feed their own inputs (acyclic once flat): copied with
    /// placeholder inputs that are replaced at the end.
    deferred: std::collections::HashSet<u32>,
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
}

impl Flat<'_> {
    fn name(frame: &Frame, base: &str) -> String {
        if frame.path.is_empty() {
            base.to_owned()
        } else {
            format!("{}/{base}", frame.path)
        }
    }

    fn lit(frame: &Frame, l: Lit) -> Lit {
        let base = frame
            .map
            .get(&l.node().raw())
            .copied()
            .unwrap_or(Lit::FALSE);
        if l.is_compl() { base.not() } else { base }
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
                    lits.extend(src.inst_inputs(crate::ids::BInstId::new(i)));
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
    fn resolve(&mut self, frame: &mut Frame, root: NodeId) -> Result<(), String> {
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
                    return Err(format!(
                        "loop through {n} ({:?}) in {} without an instance",
                        self.src.node_kind(n),
                        frame.module
                    ));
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

    fn build(&mut self, frame: &mut Frame, n: NodeId) -> Result<(), String> {
        let e = |d: sc_api::diag::Diagnostic| d.message;
        let m = self.top;
        let src = self.src;
        let new = match src.node_kind(n) {
            // An input that no port bound (a dead input row) is constant.
            NodeKind::Const0 | NodeKind::Input => Lit::FALSE,
            NodeKind::And => {
                let [a, b] = src.fanins(n);
                let (a, b) = (Self::lit(frame, a), Self::lit(frame, b));
                self.dst.and(m, a, b, None).map_err(e)?
            }
            NodeKind::Xor => {
                let [a, b] = src.fanins(n);
                let (a, b) = (Self::lit(frame, a), Self::lit(frame, b));
                self.dst.xor(m, a, b, None).map_err(e)?
            }
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                let Some(s) = src.seq_of(n) else {
                    return Err(format!("{n} has no element"));
                };
                let i = src.seq_info(s);
                let name = Self::name(frame, src.str(src.seq_name(s)));

                let (ns, out) = match i.kind {
                    NodeKind::Dff => self
                        .dst
                        .dff(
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
                        )
                        .map_err(e)?,
                    NodeKind::Latch => self
                        .dst
                        .latch(m, Lit::FALSE, Lit::FALSE, &name, None)
                        .map_err(e)?,
                    _ => self
                        .dst
                        .clock_gate(m, Lit::FALSE, Lit::FALSE, Lit::FALSE, &name, None)
                        .map_err(e)?,
                };
                frame.pending.push((s, ns));
                out
            }
            NodeKind::CellOut => {
                let [c, pin] = src.fanins(n).map(Lit::raw);
                if !frame.cells.contains_key(&c) {
                    let cell = CellId::new(c);
                    let ins: Vec<Lit> = src
                        .cell_inputs(cell)
                        .into_iter()
                        .map(|x| Self::lit(frame, x))
                        .collect();
                    let kind = src.cell_kind(cell);
                    let lib = src.cell_libcell(cell);
                    let outs = if kind == CellKind::Fixed {
                        let (pi, po) = src.cell_master_pins(cell);
                        let pairs: Vec<(u16, Lit)> = pi.into_iter().zip(ins).collect();
                        let name = Self::name(frame, src.str(src.cell_name(cell)));
                        self.dst
                            .fixed_cell(m, lib, &name, &pairs, &po, None)
                            .map_err(e)?
                            .1
                    } else {
                        self.dst.cell(m, kind, lib, &ins, None).map_err(e)?.1
                    };
                    frame.cells.insert(c, outs);
                }
                frame.cells[&c]
                    .get(pin as usize)
                    .copied()
                    .unwrap_or(Lit::FALSE)
            }
            NodeKind::InstOut => {
                let [i, k] = src.fanins(n).map(Lit::raw);
                self.expand_inst(frame, crate::ids::BInstId::new(i))?;
                frame.insts[&i]
                    .get(k as usize)
                    .copied()
                    .unwrap_or(Lit::FALSE)
            }
        };
        frame.map.insert(n.raw(), new);
        Ok(())
    }

    /// Copies the instance `i` of the occurrence (once).
    fn expand_inst(&mut self, frame: &mut Frame, i: crate::ids::BInstId) -> Result<(), String> {
        if frame.insts.contains_key(&i.raw()) {
            return Ok(());
        }
        let src = self.src;
        let old = src.inst_inputs(i);
        let path = Self::name(frame, src.str(src.inst_name(i)));
        let outs = if frame.deferred.contains(&i.raw()) {
            let mut phs = Vec::with_capacity(old.len());
            for _ in &old {
                let ph = self
                    .dst
                    .and(self.top, Lit::TRUE, Lit::TRUE, None)
                    .map_err(|d| d.message)?;
                phs.push(ph);
            }
            let outs = self.expand(src.inst_callee(i), &phs, path)?;
            frame.pending_inst.push((old, phs));
            outs
        } else {
            let ins: Vec<Lit> = old.into_iter().map(|x| Self::lit(frame, x)).collect();
            self.expand(src.inst_callee(i), &ins, path)?
        };
        frame.insts.insert(i.raw(), outs);
        Ok(())
    }

    /// Copies one occurrence of `module` with `inputs` on its input bits, in port order, and
    /// returns the literals of its output bits, in port order.
    fn expand(
        &mut self,
        module: BModuleId,
        inputs: &[Lit],
        path: String,
    ) -> Result<Vec<Lit>, String> {
        self.stats.occurrences += 1;
        let src = self.src;
        let mut frame = Frame {
            module,
            path,
            map: HashMap::new(),
            cells: HashMap::new(),
            insts: HashMap::new(),
            pending: Vec::new(),
            open: HashMap::new(),
            deferred: std::collections::HashSet::new(),
            pending_inst: Vec::new(),
        };
        let mut outs_old = Vec::new();
        let mut next_in = 0usize;
        for p in src.ports_of(module) {
            let driver = Lit::from_raw(*src.ports.driver.get(p.raw()));
            match src.ports.dir.get(p.raw()) {
                BitPortDir::In => {
                    let bound = inputs.get(next_in).copied().unwrap_or(Lit::FALSE);
                    next_in += 1;
                    frame.map.insert(driver.node().raw(), bound);
                }
                BitPortDir::Out => outs_old.push(driver),
                BitPortDir::TriOut => {}
            }
        }
        for n in src.nodes_of(module) {
            self.resolve(&mut frame, n)?;
        }
        for c in src.cells_of(module) {
            if src.cell_output_count(c) == 0 {
                return Err(format!("{c} has no outputs"));
            }
        }
        for i in src.insts_of(module) {
            self.expand_inst(&mut frame, i)?;
        }
        loop {
            if let Some((old_lits, phs)) = frame.pending_inst.pop() {
                for (o, ph) in old_lits.into_iter().zip(phs) {
                    self.resolve(&mut frame, o.node())?;
                    let t = Self::lit(&frame, o);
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
            let map = |l: Option<Lit>| l.map_or(crate::ids::NONE, |l| Self::lit(&frame, l).raw());
            let ctrl = if i.kind == NodeKind::Latch {
                [map(i.en), crate::ids::NONE]
            } else {
                [map(i.clk), map(i.en)]
            };
            let d = &mut self.dst;
            d.seqs.ctrl.set(new.raw(), ctrl);
            d.seqs.async_.set(new.raw(), map(i.async_ctrl.map(|c| c.0)));
            d.seqs.sync.set(new.raw(), map(i.sync_ctrl.map(|c| c.0)));
            d.seqs.data.set(new.raw(), Self::lit(&frame, i.data).raw());
        }
        let mut outs = Vec::with_capacity(outs_old.len());
        for d in outs_old {
            self.resolve(&mut frame, d.node())?;
            outs.push(Self::lit(&frame, d));
        }
        Ok(outs)
    }
}

impl Flat<'_> {
    /// Replaces the placeholders of the deferred instances by their literals and kills them.
    fn substitute(&mut self) -> Result<(), String> {
        if self.fix.is_empty() {
            return Ok(());
        }
        let pairs: Vec<(NodeId, Lit)> = self.fix.iter().map(|(ph, t)| (ph.node(), *t)).collect();
        self.dst
            .resolve_placeholders(&pairs)
            .map_err(|d| d.message)?;
        Ok(())
    }
}

/// The module `top` of `ir` with every instance copied, as a new value of one module named
/// like `top`. Dead rows are not copied.
///
/// # Errors
/// A loop through logic, a cell without outputs, or a builder error (the text of the diagnostic).
pub fn inline_all(ir: &BitIr, top: BModuleId) -> Result<(BitIr, FlatStats), String> {
    let mut flat = Flat {
        src: ir,
        dst: BitIr::new(),
        top: BModuleId::new(0),
        stats: FlatStats::default(),
        fix: Vec::new(),
    };
    let m = flat.dst.add_module(ir.module_name(top));
    flat.top = m;
    let e = |d: sc_api::diag::Diagnostic| d.message;
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for p in ir.ports_of(top) {
        let name = ir.str(crate::ids::BStrId::new(*ir.ports.name.get(p.raw())));
        let bit = *ir.ports.bit.get(p.raw());
        match ir.ports.dir.get(p.raw()) {
            BitPortDir::In => {
                inputs.push(flat.dst.add_input(m, name, bit).map_err(e)?);
            }
            BitPortDir::Out => outputs.push((name, bit)),
            BitPortDir::TriOut => flat.stats.tri_ports_skipped += 1,
        }
    }
    let outs = flat.expand(top, &inputs, String::new())?;
    for ((name, bit), d) in outputs.into_iter().zip(outs) {
        flat.dst.add_output(m, name, bit, d).map_err(e)?;
    }
    flat.substitute()?;
    Ok((flat.dst, flat.stats))
}
