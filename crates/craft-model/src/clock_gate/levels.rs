//! What a clock gives beside its edges: the enable that a gate holds, and the level of a clock that is read as data.
//!
//! # The enable that a gate holds
//!
//! The latch of a gate takes its enable while its clock is low and holds it while the clock is high (IEEE
//! 1800-2023 9.2.2.3). So a gated clock goes back with its clock when the latch holds a 1, and this is the
//! enable of the opening edge, whatever the enable is now. For each gate whose closing edge is used the flat design
//! gets one register `H`. It is on the edge at which the clock of the gate rises, and keeps its value when that
//! edge does not come because a gate before it is closed. With `c` the clock of a gate and `E` its enable:
//!
//! - the gated clock rises when `c` rises and `E` is 1;
//! - it falls when `c` falls and `H` is 1.
//!
//! The edges of `c` are those of its root, of its inverse, or of a gate by the same rule. The two edges of a
//! port never come at one moment, so `H` was written half a period before it is read here.
//!
//! `H` is a register like any other from here on: it has a claim, an entry of the register map, and a start that
//! nothing gives, because nothing writes a latch before the first edge.
//!
//! # The level of a clock
//!
//! A clock that logic reads is a free input of the step, its level, one for both designs and for all readers. It
//! has no relation to the edges of the step. A register on an edge of the clock reads the clock from
//! before or after the edge (a race when the value passes an assignment, IEEE 1800-2023 4.8), and the free
//! input is each of the two. That all readers at one edge have the same one is an assumption of the page.
//!
//! A gated clock is the level of its clock and what the latch of the gate shows. The latch shows what it holds while
//! its clock is high. At the edge at which its clock rises it has followed the enable until then, so a reader that gets
//! the clock from after this edge gets the enable of now, the value that `H` takes at this very edge. So the
//! latch is `w ? next of H : H`. The input `w` is free, one for each edge of a port at which gates open, for both
//! designs and all latches: 1 for a reader at this edge, 0 for one at any other time. The four pairs of a level and
//! a `w` are more than what can be. With `H` alone a reader at the edge would get the enable of the edge before.
//!
//! The enable of a gate must not read the level of the clock that the gate is on. The latch stops to follow at
//! the edge itself, so it holds the enable for the level before the edge, and other readers can have the one
//! after it.
//!
//! Cost: linear in the clock nets, and one pass over the design for each clock whose level is read when there are gates.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::hier_name::HierPath;

use super::{At, Gates, Net, NetSrc, Root, flip, u};
use crate::codes::{EQV0317, EQV0369, EQV0370};
use crate::ir::{Edge, Node, Op, Reg, RegName, SelectForm, Sig, SigId};
use crate::rules::Rules;
use crate::seq::{Flat, NodeKind, Origin};

/// The position in its module of a register that is no register of the module: the `H` of a gate.
pub(crate) const HELD: u32 = u32::MAX;

/// A gate: its latch, or its node.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gate {
    Latch(usize),
    Node(usize),
}

struct Lower<'a> {
    flat: &'a mut Flat,
    gates: &'a mut Gates,
    roots: &'a [Root],
    rules: &'a Rules,
    src: BTreeMap<SigId, NetSrc>,
    enables: BTreeMap<Gate, SigId>,
    held: BTreeMap<Gate, SigId>,
    /// The next value of each of them.
    nexts: BTreeMap<Gate, SigId>,
    diags: Vec<Diagnostic>,
}

/// Whether the seeded fault that reads the enable of now at the closing edge is on.
#[cfg(feature = "mutation-controls")]
fn reads_now(rules: &Rules) -> bool {
    rules.mutation() == Some(crate::rules::Mutation::HeldEnableOfNow)
}

#[cfg(not(feature = "mutation-controls"))]
fn reads_now(_rules: &Rules) -> bool {
    false
}

/// The seeded faults that read one value of a latch always: its next value with 1, what it holds with 2.
#[cfg(feature = "mutation-controls")]
fn fixed_latch(rules: &Rules) -> Option<usize> {
    match rules.mutation() {
        Some(crate::rules::Mutation::GatedLevelReadsNext) => Some(1),
        Some(crate::rules::Mutation::GatedLevelReadsHeld) => Some(2),
        _ => None,
    }
}

#[cfg(not(feature = "mutation-controls"))]
fn fixed_latch(_rules: &Rules) -> Option<usize> {
    None
}

/// Adds a signal that is a copy of the bit `at`.
pub(super) fn copy_of(flat: &mut Flat, (s, lo): At) -> SigId {
    let out = SigId(u(flat.module.sigs.len()));
    flat.module.sigs.push(Sig {
        width: 1,
        name: None,
    });
    let op = Op::Slice { lo, width: 1 };
    let args = vec![s];
    flat.module.nodes.push(Node { op, args, out });
    let (path, index) = (0, HELD);
    flat.node_org.push(Origin { path, index });
    flat.node_kind.push(NodeKind::Plain);
    out
}

impl Lower<'_> {
    fn node(&mut self, op: Op, args: Vec<SigId>, path: u32) -> SigId {
        let out = SigId(u(self.flat.module.sigs.len()));
        self.flat.module.sigs.push(Sig {
            width: 1,
            name: None,
        });
        self.flat.module.nodes.push(Node { op, args, out });
        self.flat.node_org.push(Origin { path, index: HELD });
        self.flat.node_kind.push(NodeKind::Plain);
        self.gates.skip_node.push(false);
        out
    }

    fn and(&mut self, a: Option<SigId>, b: SigId, path: u32) -> SigId {
        match a {
            Some(a) => self.node(Op::And, vec![a, b], path),
            None => b,
        }
    }

    /// The gate that makes the net `base` with the signal of its clock; `None` for a root.
    fn gate_of(&self, base: SigId) -> Option<(Gate, SigId)> {
        match *self.src.get(&base)? {
            NetSrc::Latch { latch, on, .. } => Some((Gate::Latch(latch), on)),
            NetSrc::Gate { gate, .. } => {
                let on = self.flat.module.clock_gates[gate].clk;
                Some((Gate::Node(gate), on))
            }
            NetSrc::Root | NetSrc::Bare { .. } => None,
        }
    }

    fn path(&self, g: Gate) -> u32 {
        match g {
            Gate::Latch(l) => self.flat.latch_org[l].path,
            Gate::Node(k) => self.flat.gate_org[k].path,
        }
    }

    /// The enable of a gate as it is now.
    fn enable(&mut self, g: Gate) -> SigId {
        if let Some(s) = self.enables.get(&g) {
            return *s;
        }
        let s = match g {
            Gate::Latch(l) => self.flat.module.latches[l].d,
            Gate::Node(k) => {
                let c = &self.flat.module.clock_gates[k];
                let (en, te) = (c.en, c.te);
                let path = self.path(g);
                self.node(Op::Or, vec![en, te], path)
            }
        };
        self.enables.insert(g, s);
        s
    }

    /// What says whether the edge `e` of `net` comes with the edge of its root; `None` when it always does.
    fn comes(&mut self, net: Net, e: Edge) -> Option<SigId> {
        let e = if net.inverted { flip(e) } else { e };
        let (g, on) = self.gate_of(net.base)?;
        let clk = self.gates.net(on)?;
        let of = if e == Edge::Pos {
            self.enable(g)
        } else {
            self.hold(g, on)
        };
        let before = self.comes(clk, e);
        let path = self.path(g);
        Some(self.and(before, of, path))
    }

    /// The register `H` of gate `g` on the clock `on`.
    fn hold(&mut self, g: Gate, on: SigId) -> SigId {
        if reads_now(self.rules) {
            return self.enable(g);
        }
        if let Some(h) = self.held.get(&g) {
            return *h;
        }
        let path = self.path(g);
        let h = SigId(u(self.flat.module.sigs.len()));
        self.flat.module.sigs.push(Sig {
            width: 1,
            name: None,
        });
        self.held.insert(g, h);
        let Some(clk) = self.gates.net(on) else {
            return h;
        };
        let (root, edge) = (self.roots[clk.root], clk.edge(Edge::Pos));
        let (label, name) = match g {
            Gate::Latch(l) => (
                self.flat.latch_label(l),
                self.flat.module.latches[l].name.clone(),
            ),
            Gate::Node(k) => {
                let name = format!("gate{}_enable", self.flat.gate_org[k].index);
                let name = RegName::parse(&name).unwrap_or(RegName(Vec::new()));
                (self.flat.gate_label(k), name)
            }
        };
        if !root.has(edge) {
            self.diags.push(Diagnostic::new(
                EQV0317,
                format!(
                    "{label} opens on the {edge:?} edge, but the run uses the {:?} edge",
                    flip(edge)
                ),
            ));
        }
        let now = self.enable(g);
        let next = match self.comes(clk, Edge::Pos) {
            None => now,
            Some(rises) => {
                let form = SelectForm::Cond;
                self.node(Op::Mux { form }, vec![rises, now, h], path)
            }
        };
        self.nexts.insert(g, next);
        self.flat.module.regs.push(Reg {
            name,
            clk: root.sig,
            edge,
            d: next,
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q: h,
        });
        self.flat.reg_org.push(Origin { path, index: HELD });
        self.flat.reg_mux.push(None);
        h
    }

    /// What the latch of gate `g` on the clock `on` shows to a reader, for `out` or a new signal.
    fn shows(&mut self, g: Gate, on: SigId, out: Option<SigId>) -> SigId {
        let h = self.hold(g, on);
        let next = self.nexts.get(&g).copied().unwrap_or(h);
        let clk = self.gates.net(on);
        let at = clk.map(|c| (c.root, c.edge(Edge::Pos) == Edge::Neg));
        let sigs = &mut self.flat.module.sigs;
        let opens = &mut self.gates.opens;
        let w = *opens.entry(at.unwrap_or_default()).or_insert_with(|| {
            sigs.push(Sig {
                width: 1,
                name: None,
            });
            SigId(u(sigs.len() - 1))
        });
        let form = SelectForm::Cond;
        let mut args = vec![w, next, h];
        if let Some(always) = fixed_latch(self.rules) {
            args = vec![w, args[always], args[always]];
        }
        let path = self.path(g);
        let made = self.node(Op::Mux { form }, args, path);
        if let (Some(out), Some(n)) = (out, self.flat.module.nodes.last_mut()) {
            n.out = out;
            return out;
        }
        made
    }

    /// Finds the closing edges that are used, and what says whether they come.
    fn closing(&mut self) {
        for i in 0..self.flat.module.regs.len() {
            let (clk, edge) = (self.flat.module.regs[i].clk, self.flat.module.regs[i].edge);
            let net = self.gates.net(clk).filter(|n| !n.reads_enable_at(edge));
            if let Some(s) = net.and_then(|n| self.comes(n, edge)) {
                self.gates.late_regs.insert(i, s);
            }
        }
        for (base, _) in self.gates.order.clone() {
            let Some((_, on)) = self.gate_of(base) else {
                continue;
            };
            let Some(clk) = self.gates.net(on) else {
                continue;
            };
            let net = Net {
                base,
                inverted: false,
                ..clk
            };
            if !clk.reads_enable_at(Edge::Pos) {
                if let Some(s) = self.comes(net, Edge::Pos) {
                    self.gates.late.insert(base, s);
                }
                self.gates.uneven.insert(base);
            } else if self.gates.uneven.contains(&clk.base) {
                self.gates.uneven.insert(base);
            }
        }
    }

    /// Gives the clocks in `read` a value: the levels of their roots, and the wiring, the inverters and the gates on
    /// the way.
    fn values(&mut self, read: Vec<SigId>) {
        let mut driver = vec![u32::MAX; self.flat.module.sigs.len()];
        for (n, i) in self.flat.module.nodes.iter().zip(0..) {
            driver[n.out.index()] = i;
        }
        let is_clock: BTreeSet<SigId> = self.gates.nets.keys().map(|at: &At| at.0).collect();
        let mut seen: BTreeSet<SigId> = BTreeSet::new();
        let mut shown: BTreeSet<usize> = BTreeSet::new();
        let mut work = read;
        while let Some(s) = work.pop() {
            if !seen.insert(s) {
                continue;
            }
            if let Some(k) = self.roots.iter().position(|r| r.sig == s && !r.is_made()) {
                self.gates.levels.insert(k);
                continue;
            }
            // A made clock has its logic as its value.
            let made = self.gates.net(s).filter(|n| n.gate.is_none());
            if made.is_some_and(|n| self.roots[n.root].is_made()) {
                continue;
            }
            match self.gate_of(s) {
                Some((g @ Gate::Node(_), on)) => {
                    let latch = self.shows(g, on, None);
                    let path = self.path(g);
                    self.node(Op::And, vec![on, latch], path);
                    if let Some(n) = self.flat.module.nodes.last_mut() {
                        n.out = s;
                    }
                    work.push(on);
                    continue;
                }
                Some((g @ Gate::Latch(l), on)) => {
                    let q = self.flat.module.latches[l].q;
                    // The `and` of the gate, and the copies between the latch and it.
                    let mut at = s;
                    while at != q {
                        let i = driver[at.index()] as usize;
                        let Some(n) = self.flat.module.nodes.get(i) else {
                            break;
                        };
                        self.gates.skip_node[i] = false;
                        at = *n.args.iter().find(|a| **a != on).unwrap_or(&q);
                    }
                    if shown.insert(l) {
                        self.shows(g, on, Some(q));
                    }
                    work.push(on);
                    continue;
                }
                None => {}
            }
            let i = driver[s.index()];
            if i == u32::MAX {
                continue;
            }
            self.gates.skip_node[i as usize] = false;
            let args = self.flat.module.nodes[i as usize].args.iter();
            work.extend(args.filter(|a| is_clock.contains(a)));
        }
        self.gates.beside.retain(|s| !seen.contains(s));
    }

    /// Refuses a clock pin and an output port on a clock whose two edges do not depend on one enable: they show
    /// the whole wave, and the claim about them has one enable.
    fn uneven_waves(&mut self) {
        let is = |s: SigId, b: u32| {
            let net = self.gates.nets.get(&(s, b));
            net.is_some_and(|n| self.gates.uneven.contains(&n.base))
        };
        let f = &*self.flat;
        for (path, inst, pin, _) in f.cell_clock.iter().filter(|c| is(c.3, 0)) {
            let inst = f.inst_key(*path, inst);
            self.diags.push(Diagnostic::new(
                EQV0370,
                format!(
                    "the clock pin `{pin}` of the cell instance `{}` is on such a clock",
                    inst.display()
                ),
            ));
        }
        for (name, s) in &f.outputs {
            for b in (0..f.width(*s)).filter(|b| is(*s, *b)) {
                self.diags.push(Diagnostic::new(
                    EQV0370,
                    format!("bit {b} of the output port `{name}` is such a clock"),
                ));
            }
        }
    }

    /// Refuses a gate whose enable reads the level of the clock that the gate is on, through logic, the reset of a
    /// register or a cell.
    fn own_levels(&mut self) {
        let fm = &self.flat.module;
        if self.src.len() == self.roots.len() {
            return;
        }
        let mut readers: Vec<Vec<u32>> = vec![Vec::new(); fm.sigs.len()];
        for (n, i) in fm.nodes.iter().zip(0u32..) {
            if self.gates.skip_node[i as usize] {
                continue;
            }
            for a in &n.args {
                readers[a.index()].push(i);
            }
            if let Op::Tristate { en, d } = n.op {
                readers[en.index()].push(i);
                readers[d.index()].push(i);
            }
        }
        // The output of a cell that is not modelled is one value for all readers of a step, and it can follow each input.
        let mut outs: BTreeMap<(u32, &HierPath), Vec<SigId>> = BTreeMap::new();
        for (path, inst, _, s) in &self.flat.cell_out {
            outs.entry((*path, inst)).or_default().push(*s);
        }
        let mut cells: BTreeMap<SigId, Vec<(u32, &HierPath)>> = BTreeMap::new();
        for (path, inst, _, s) in &self.flat.cell_in {
            cells.entry(*s).or_default().push((*path, inst));
        }
        // A made clock is there in its own bit, and in the levels of the clocks that make it.
        let is_made = |k: usize| self.roots[k].is_made();
        let gated = self.gates.order.iter().filter(|o| o.1 != NetSrc::Root);
        let gated = gated.filter_map(|o| Some(self.gates.net(o.0)?.root));
        let made: BTreeSet<usize> = gated.filter(|k| is_made(*k)).collect();
        for k in self.gates.levels.iter().copied().chain(made) {
            let mut seen = vec![false; fm.sigs.len()];
            let (from, bit) = self.roots[k].at;
            let of_bit = |i: &&u32| match fm.nodes[**i as usize].op {
                Op::Slice { lo, width } => (lo..lo + width).contains(&bit),
                _ => true,
            };
            let first = readers[from.index()].iter().filter(of_bit);
            let mut work: Vec<SigId> = first.map(|i| fm.nodes[*i as usize].out).collect();
            for cell in cells.get(&from).into_iter().flatten() {
                work.extend(outs.get(cell).into_iter().flatten());
            }
            seen[from.index()] = self.flat.width(from) == 1;
            while let Some(s) = work.pop() {
                if std::mem::replace(&mut seen[s.index()], true) {
                    continue;
                }
                work.extend(readers[s.index()].iter().map(|i| fm.nodes[*i as usize].out));
                for cell in cells.get(&s).into_iter().flatten() {
                    work.extend(outs.get(cell).into_iter().flatten());
                }
            }
            for (base, src) in &self.gates.order {
                let on = self.gates.net(*base).is_some_and(|n| {
                    n.root == k
                        || self
                            .gates
                            .made_from
                            .get(&n.root)
                            .is_some_and(|p| p.contains(&k))
                });
                let (enables, label) = match *src {
                    NetSrc::Latch { latch, .. } => {
                        (vec![fm.latches[latch].d], self.flat.latch_label(latch))
                    }
                    NetSrc::Gate { gate, .. } => {
                        let c = &fm.clock_gates[gate];
                        (vec![c.en, c.te], self.flat.gate_label(gate))
                    }
                    NetSrc::Root | NetSrc::Bare { .. } => continue,
                };
                if on && enables.iter().any(|s| seen[s.index()]) {
                    self.diags.push(Diagnostic::new(
                        EQV0369,
                        format!("the enable of {label} reads the clock that the gate is on"),
                    ));
                }
            }
        }
    }
}

/// Adds to `flat` what the clocks of `gates` need beside their edges. `read` are the clocks that something reads
/// as data.
pub(crate) fn lower(
    flat: &mut Flat,
    gates: &mut Gates,
    roots: &[Root],
    read: Vec<SigId>,
    rules: &Rules,
) -> Result<(), Vec<Diagnostic>> {
    let src = gates.order.iter().copied().collect();
    let mut l = Lower {
        flat,
        gates,
        roots,
        rules,
        src,
        enables: BTreeMap::new(),
        held: BTreeMap::new(),
        nexts: BTreeMap::new(),
        diags: Vec::new(),
    };
    l.closing();
    l.uneven_waves();
    l.values(read);
    l.own_levels();
    if l.diags.is_empty() {
        Ok(())
    } else {
        Err(l.diags)
    }
}
