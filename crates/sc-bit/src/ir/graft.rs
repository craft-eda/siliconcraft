//! The body of one module replaced by the body of another value: the write-back of a partial
//! copy (`hier.mode = shared`).
//!
//! A partial copy ([`crate::flat::FlatPlan`] with a stop set) is a value of one module whose
//! instances name modules of the design it was made from. [`BitIr::replace_body`] puts its rows
//! in that design in place of the rows of the module it was made for: the old rows of the module
//! are killed, the new rows are appended in the order of the copy, and the ports of the module
//! keep their rows. Every other module stays as it is, so the instances that name it stay right.
//! [`BitIr::retire_unreachable`] then retires the modules that no instance below the top names
//! any more.

use std::collections::BTreeSet;
use std::sync::Arc;

use sc_api::diag::Diagnostic;

use super::{BitIr, NONE};
use crate::codes::{BIT0105, BIT0115};
use crate::ids::{BInstId, BModuleId, BPortId, BStrId, NodeId};
use crate::kind::NodeKind;
use crate::lit::Lit;
use crate::wires::WireMember;

fn bad(m: BModuleId, what: &str) -> Diagnostic {
    Diagnostic::new(BIT0105, format!("the partial copy of {m}: {what}"))
}

/// The literal `l` of the part with its node replaced through `nmap` (node 0 stays).
fn map_lit(nmap: &[u32], l: u32) -> u32 {
    if l == NONE {
        return NONE;
    }
    (nmap[(l >> 1) as usize] << 1) | (l & 1)
}

impl BitIr {
    /// Replaces the body of the live module `m` by module 0 of `part`.
    ///
    /// The part has the ports of `m` (the same names, bits and directions in the same order,
    /// and the same `inout` bits); its instances keep their callee IDs, which must be modules of
    /// this value. The rows of `m` that it had are dead afterwards: nodes, cells, instances and
    /// tri-state nodes. The wire rows of `m` cannot be killed: they move to a new dead module
    /// called `<name>$old`. A module that has a scope tree is refused (its rows cannot move).
    ///
    /// # Errors
    /// `BIT0105` when the ports do not match or the part is not a value of one module,
    /// `BIT0115` when `m` has a scope tree already.
    #[allow(clippy::too_many_lines, reason = "one pass for each table, in order")]
    pub fn replace_body(&mut self, m: BModuleId, part: &BitIr) -> Result<(), Diagnostic> {
        self.check_module(m)?;
        let pm = BModuleId::new(0);
        // The ports.
        let mine: Vec<u32> = self
            .ports_of(m)
            .into_iter()
            .chain(self.inouts_of(m))
            .map(BPortId::raw)
            .collect();
        let theirs: Vec<u32> = part
            .ports_of(pm)
            .into_iter()
            .chain(part.inouts_of(pm))
            .map(BPortId::raw)
            .collect();
        if mine.len() != theirs.len() {
            return Err(bad(m, "the ports are not those of the module"));
        }
        for (&a, &b) in mine.iter().zip(&theirs) {
            let same = self.ports.dir.get(a) == part.ports.dir.get(b)
                && self.ports.bit.get(a) == part.ports.bit.get(b)
                && self.str(BStrId::new(*self.ports.name.get(a)))
                    == part.str(BStrId::new(*part.ports.name.get(b)));
            if !same {
                return Err(bad(m, "a port differs from the port of the module"));
            }
        }
        let port_map = |p: u32| -> u32 { theirs.binary_search(&p).map_or(NONE, |k| mine[k]) };
        if self.scope_tree(m).is_some() {
            return Err(Diagnostic::new(
                BIT0115,
                format!("{m} has a scope tree of its own and cannot be replaced"),
            ));
        }
        // Kill the old rows.
        let old = self.rows_of(m).clone();
        for &i in &old.insts {
            if *self.insts.alive.get(i) {
                self.insts.alive.set(i, false);
                let callee = *self.insts.callee.get(i) as usize;
                if let Some(c) = self.ports_mut(callee) {
                    c[3] = c[3].saturating_sub(1);
                }
            }
        }
        for &i in &old.nodes {
            self.nodes.alive.set(i, false);
        }
        for &i in &old.cells {
            self.cells.alive.set(i, false);
        }
        for &i in &old.tris {
            self.tris.alive.set(i, false);
        }
        // Wire rows have no live flag: the old wires of the module move to a dead module of their
        // own, which the verifier and the readers skip.
        if !old.wires.is_empty() {
            let name = format!("{}$old", self.module_name(m));
            let grave = self.add_module(&name);
            self.modules.alive.set(grave.raw(), false);
            for &w in &old.wires {
                self.wires.module.set(w, grave.raw());
            }
            if let Some(rows) = self.rows_mut(m.index()) {
                rows.wires.clear();
                rows.wire_owners.clear();
            }
            if let Some(rows) = self.rows_mut(grave.index()) {
                rows.wires.clone_from(&old.wires);
            }
        }
        let keys: Vec<(u32, u32)> = self
            .arith
            .range((m.raw(), 0)..=(m.raw(), u32::MAX))
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            Arc::make_mut(&mut self.arith).remove(&k);
        }
        // The nodes: one new row for each live node of the part, in its order.
        let pnodes = part.nodes_of(pm);
        let mut nmap = vec![NONE; part.nodes.alive.len() as usize];
        nmap[0] = 0;
        let mut smap = vec![NONE; part.seqs.node.len() as usize];
        let mut cmap = vec![NONE; part.cells.alive.len() as usize];
        let mut imap = vec![NONE; part.insts.alive.len() as usize];
        for &n in &pnodes {
            let kind = part.node_kind(n);
            let id = self.push_node(m.raw(), kind, [0, 0], *part.nodes.dp_region.get(n.raw()));
            self.nodes
                .origin
                .set(id.raw(), *part.nodes.origin.get(n.raw()));
            nmap[n.raw() as usize] = id.raw();
        }
        // The sequential elements.
        for &n in &pnodes {
            if !matches!(
                part.node_kind(n),
                NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate
            ) {
                continue;
            }
            let Some(s) = part.seq_of(n) else {
                return Err(bad(m, "a sequential node has no element row"));
            };
            let r = s.raw();
            let name = self.intern(part.str(BStrId::new(*part.seqs.name.get(r))));
            let row = self.seqs.node.len();
            let ctrl = *part.seqs.ctrl.get(r);
            self.seqs
                .ctrl
                .push([map_lit(&nmap, ctrl[0]), map_lit(&nmap, ctrl[1])]);
            self.seqs
                .async_
                .push(map_lit(&nmap, *part.seqs.async_.get(r)));
            self.seqs.data.push(map_lit(&nmap, *part.seqs.data.get(r)));
            self.seqs.flags.push(*part.seqs.flags.get(r));
            self.seqs.kind.push(*part.seqs.kind.get(r));
            self.seqs.name.push(name);
            self.seqs.node.push(nmap[n.raw() as usize]);
            self.seqs.sync.push(map_lit(&nmap, *part.seqs.sync.get(r)));
            smap[r as usize] = row;
        }
        // The cells.
        for c in part.cells_of(pm) {
            let r = c.raw();
            let name = self.intern(part.str(BStrId::new(*part.cells.name.get(r))));
            let [pstart, n_in] = *part.cells.pins.get(r);
            let start = self.cells.pin_lit.len();
            for k in 0..n_in {
                self.cells
                    .pin_lit
                    .push(map_lit(&nmap, *part.cells.pin_lit.get(pstart + k)));
            }
            let kind = part.cell_kind(c);
            let master = if *part.cells.master_start.get(r) == NONE {
                NONE
            } else {
                let ms = *part.cells.master_start.get(r);
                let at = self.cells.master_pin.len();
                for k in 0..n_in + *part.cells.n_out.get(r) {
                    self.cells
                        .master_pin
                        .push(*part.cells.master_pin.get(ms + k));
                }
                at
            };
            let id = self.cells.alive.push(true);
            self.cells.kind.push(kind);
            self.cells.libcell.push(*part.cells.libcell.get(r));
            self.cells.module.push(m.raw());
            self.cells.n_out.push(*part.cells.n_out.get(r));
            self.cells.name.push(name);
            self.cells.pins.push([start, n_in]);
            self.cells.dp_region.push(*part.cells.dp_region.get(r));
            self.cells.origin.push(*part.cells.origin.get(r));
            self.cells.master_start.push(master);
            if let Some(rows) = self.rows_mut(m.index()) {
                rows.cells.push(id);
            }
            cmap[r as usize] = id;
        }
        // The instances.
        for i in part.insts_of(pm) {
            let r = i.raw();
            let name = self.intern(part.str(BStrId::new(*part.insts.name.get(r))));
            let [pstart, n_in] = *part.insts.pins.get(r);
            let start = self.insts.pin_lit.len();
            for k in 0..n_in {
                self.insts
                    .pin_lit
                    .push(map_lit(&nmap, *part.insts.pin_lit.get(pstart + k)));
            }
            let callee = *part.insts.callee.get(r);
            let id = self.insts.alive.push(true);
            self.insts.callee.push(callee);
            self.insts.module.push(m.raw());
            self.insts.name.push(name);
            self.insts.pins.push([start, n_in]);
            self.insts.origin.push(*part.insts.origin.get(r));
            if let Some(rows) = self.rows_mut(m.index()) {
                rows.insts.push(id);
            }
            if let Some(c) = self.ports_mut(callee as usize) {
                c[3] += 1;
            }
            imap[r as usize] = id;
        }
        // The fanins of the nodes, now that every row has its new number.
        for &n in &pnodes {
            let id = nmap[n.raw() as usize];
            let f = *part.nodes.fanin.get(n.raw());
            let fanin = match part.node_kind(n) {
                NodeKind::And | NodeKind::Xor => [map_lit(&nmap, f[0]), map_lit(&nmap, f[1])],
                NodeKind::Input => [port_map(f[0]), 0],
                NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => [smap[f[0] as usize], 0],
                NodeKind::CellOut => [cmap[f[0] as usize], f[1]],
                NodeKind::InstOut => [imap[f[0] as usize], f[1]],
                NodeKind::Const0 => f,
            };
            self.nodes.fanin.set(id, fanin);
        }
        // The drivers of the ports: an input is its new node, an output the image of its driver.
        for (&a, &b) in mine.iter().zip(&theirs) {
            let d = *part.ports.driver.get(b);
            let new = match part.ports.dir.get(b) {
                BitPortDir::In => {
                    let n = NodeId::new(d >> 1);
                    nmap[n.raw() as usize] << 1
                }
                BitPortDir::Out => map_lit(&nmap, d),
                _ => *self.ports.driver.get(a),
            };
            self.ports.driver.set(a, new);
        }
        // The wires, the scope tree and the arithmetic regions.
        for w in part.wires_of(pm) {
            let members: Vec<WireMember> = w
                .members
                .iter()
                .map(|mem| match *mem {
                    WireMember::Port(p) => WireMember::Port(BPortId::new(port_map(p.raw()))),
                    WireMember::CellPin { cell, pin } => WireMember::CellPin {
                        cell: crate::ids::CellId::new(cmap[cell.raw() as usize]),
                        pin,
                    },
                    WireMember::InstPin { inst, port } => WireMember::InstPin {
                        inst: BInstId::new(imap[inst.raw() as usize]),
                        port,
                    },
                    WireMember::Drive(n) => WireMember::Drive(NodeId::new(nmap[n.raw() as usize])),
                    WireMember::Load { cell, input } => WireMember::Load {
                        cell: crate::ids::CellId::new(cmap[cell.raw() as usize]),
                        input,
                    },
                })
                .collect();
            self.raw_wire(m, w.name, &members);
        }
        if let Some((parents, names)) = part.scope_tree(pm) {
            self.modules.scopes.set(m.raw(), part.module_scopes(pm));
            let names: Vec<&str> = names.iter().map(|&s| part.str(s)).collect();
            self.set_scope_tree(m, &parents, &names)?;
            let modules = part.scope_modules(pm);
            if modules.iter().any(Option::is_some) {
                let texts: Vec<Option<&str>> =
                    modules.iter().map(|s| s.map(|s| part.str(s))).collect();
                self.set_scope_modules(m, &texts)?;
            }
        }
        // The buffers of the hierarchy pins of the part: their cells carry the names, and the
        // scopes of the part keep their numbers in the tree set above.
        for (pmod, name, p) in part.pin_cells() {
            if pmod != pm {
                continue;
            }
            let cell = self.intern(part.str(name));
            let text = self.intern(part.pin_cell_port(p));
            Arc::make_mut(&mut self.pin_cells).insert(
                (m.raw(), cell),
                super::PinCell {
                    scope: p.scope,
                    port: text,
                    bit: p.bit,
                    scalar: p.scalar,
                    output: p.output,
                },
            );
        }
        for (r, ports) in part.arith_regions_of(pm) {
            let mapped: Vec<_> = ports
                .iter()
                .map(|&(role, l)| (role, Lit::from_raw(map_lit(&nmap, l.raw()))))
                .collect();
            self.set_arith_ports(m, r, mapped);
        }
        Ok(())
    }

    /// Retires every live module that no instance below `top` names (and is not `top`), and
    /// returns them in ID order. Their nodes, cells, instances and
    /// tri-state nodes are dead afterwards.
    pub fn retire_unreachable(&mut self, top: BModuleId) -> Vec<BModuleId> {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        seen.insert(top.raw());
        let mut stack = vec![top];
        while let Some(m) = stack.pop() {
            for i in self.insts_of(m) {
                let c = self.inst_callee(i);
                if seen.insert(c.raw()) {
                    stack.push(c);
                }
            }
        }
        let gone: Vec<BModuleId> = self
            .modules()
            .into_iter()
            .filter(|m| !seen.contains(&m.raw()))
            .collect();
        for &m in &gone {
            self.retire_module(m);
        }
        gone
    }
}

use crate::kind::BitPortDir;
