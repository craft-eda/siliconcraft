//! Inout ports and pins: the attach list of a module.
//!
//! An `inout` is a pad wire. It passes from a port of a module to the `inout` pins of
//! instances (black boxes of pad cells and the modules that lead to them) and is read and
//! driven by no logic of the design. The frontend lowers it beside the graph: the `inout`
//! ports of a module are `inout` ports of the Word module, and the nets that they and the
//! `inout` pins of its instances are connected to become entries of the attach list. An
//! output pin of an instance on such a net is the driver of the wire.
//!
//! A port declared `input` or `output` whose net is on an `inout` pin is a bond-pad net, a
//! pad port ([`pad_ports`]): the module is lowered as if the port were declared `inout`, with
//! the note `RTL0279`. The kind that an instance sees is the lowered one, so the rule works up
//! the hierarchy: the callee's pad port is an `inout` pin of its caller. A pad port is on the
//! wire whole (`RTL0280` otherwise), and logic on it is `RTL0272` or `RTL0273` as for any
//! `inout`.
//!
//! A continuous assignment or net declaration assignment with no logic on either side (nets,
//! constant selects of them or concatenations of them, the forms of `selects`) and a bit on a
//! pad wire is a connection: its sides are joined bit by bit, first item most significant. The
//! joined bits are one wire ([`Wiring`], one union-find, shared by [`pad_ports`] and [`scan`]):
//! a port with a direction on it is a pad port, the assignment is dropped from the module
//! ([`Pads::patched`]) and [`build`] writes one entry for the joined bits, with the members at
//! their own bit ranges. Sides of different widths, or with bits on and off a pad wire, are
//! `RTL0282`.
//!
//! [`scan`] runs before anything is lowered: it finds the nets, checks the connections and
//! reports the logic that reads or drives one (`RTL0272`, `RTL0273`). [`build`] runs after the
//! instances are lowered and writes the entries.
//!
//! The scan costs time in proportion to the module only when the module has an `inout` port
//! or an instance with an `inout` pin; any other module returns after its instances.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_word::{Member, MemberOf, OpId};

use super::super::expr::packed_width;
use super::super::expr::support::{expr_kids, expr_span};
use super::super::lvalue::written;
use super::super::name::Leaf;
use super::super::{Cx, location};
use super::Call;
use crate::codes::{RTL0202, RTL0272, RTL0273, RTL0274, RTL0280, RTL0281, RTL0282, RTL0283};
use crate::exchange::model::{Expr, Module, PortDir, Span, VarKind};

/// One range of a net that a port or pin covers.
struct Piece {
    /// The net, a variable of the module.
    var: u32,
    /// The bits `lo..hi` of the net.
    lo: u32,
    hi: u32,
    /// What covers them: the bits of the port or pin from `off` on, in the order of the net.
    of: Cover,
    /// The bit of the port or pin that is on bit `lo` of the net: 0 unless a pin is connected
    /// to a concatenation.
    off: u32,
}

#[derive(Clone)]
enum Cover {
    /// The `inout` port of the module with this index among its `inout` ports.
    Port { port: u32, name: String },
    /// The pin `pin` (index among the `inout` ports of the callee) of instance `inst`.
    Pin { inst: usize, pin: u32 },
    /// Output `result` of instance `inst`.
    Drive { inst: usize, result: u32 },
    /// The input pin that is operand `pin` of instance `inst`, a load.
    Load { inst: usize, pin: u32 },
}

impl Plan {
    /// Whether input port `port` of the callee of instance `inst` is a load.
    pub(super) fn is_load(&self, inst: usize, port: usize) -> bool {
        self.loads.contains(&(inst, port))
    }
}

impl Cover {
    /// The order of the members of an entry: ports, pins, drivers.
    fn rank(&self) -> u8 {
        match self {
            Cover::Port { .. } => 0,
            Cover::Pin { .. } => 1,
            Cover::Drive { .. } => 2,
            Cover::Load { .. } => 3,
        }
    }
}

/// The nets and ranges of a module that are on wires.
#[derive(Default)]
pub(super) struct Plan {
    /// The nets: the variables of the `inout` ports and the variables that an `inout` pin is
    /// connected to.
    vars: BTreeSet<u32>,
    /// The input pins that are loads, as (instance, port of the callee): the lowering gives
    /// each a placeholder operand.
    loads: BTreeSet<(usize, usize)>,
    /// The ports, then the pins, then the drivers, in the order of the module.
    pieces: Vec<Piece>,
    /// The bits of each net that a port or a pin covers, as sorted disjoint ranges: the bits
    /// that are on a wire. Built once the ports and pins are known.
    wire: BTreeMap<u32, Vec<(u32, u32)>>,
    /// The bits of nets that an assignment joins to a bit of another net, each as the bit
    /// (net, bit) that stands for its wire in the attach list.
    remap: BTreeMap<(u32, u32), (u32, u32)>,
}

impl Plan {
    /// Builds the ranges of `wire` from the ports and pins and from the nets that
    /// assignments join to them.
    fn index_wire(&mut self, wiring: &Wiring) {
        let mut by: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
        for p in self.pieces.iter().filter(|p| p.of.rank() < 2) {
            by.entry(p.var).or_default().push((p.lo, p.hi));
        }
        for (var, bit) in wiring.pad_bits() {
            by.entry(var).or_default().push((bit, bit + 1));
        }
        for v in by.values_mut() {
            v.sort_unstable();
            let mut merged: Vec<(u32, u32)> = Vec::with_capacity(v.len());
            for &(lo, hi) in v.iter() {
                match merged.last_mut() {
                    Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
                    _ => merged.push((lo, hi)),
                }
            }
            *v = merged;
        }
        self.wire = by;
    }

    /// Whether any of the bits `range` of net `var` is on a wire; without a range, whether any
    /// bit of the net is.
    fn overlaps(&self, var: u32, range: Option<(u32, u32)>) -> bool {
        match (range, self.wire.get(&var)) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some((lo, hi)), Some(v)) => v.iter().any(|&(a, b)| a < hi && lo < b),
        }
    }

    /// Whether all the bits `lo..hi` of net `var` are on a wire.
    fn covers(&self, var: u32, lo: u32, hi: u32) -> bool {
        self.wire
            .get(&var)
            .is_some_and(|v| v.iter().any(|&(a, b)| a <= lo && hi <= b))
    }
}

fn error(code: sc_api::diag::Code, message: String, cx: &Cx<'_>, span: &Span) -> Diagnostic {
    Diagnostic::new(code, message).at(location(cx.ex, span))
}

/// The expressions of the tree of `root`, added to `into`.
fn subtree(cx: &Cx<'_>, root: u32, into: &mut BTreeSet<u32>) {
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        let Some(e) = usize::try_from(i).ok().and_then(|i| cx.md.exprs.get(i)) else {
            continue;
        };
        if into.insert(i) {
            stack.extend(expr_kids(cx, e));
        }
    }
}

/// The references that `root` writes, added to `into`: the variable of a select and of a
/// concatenation, not the expressions of the indices, which are reads.
fn lvalue_refs(cx: &Cx<'_>, root: u32, into: &mut BTreeSet<u32>) {
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        let Some(e) = usize::try_from(i).ok().and_then(|i| cx.md.exprs.get(i)) else {
            continue;
        };
        match e {
            Expr::Ref { .. } => {
                into.insert(i);
            }
            Expr::Index { base, .. } | Expr::Range { base, .. } => stack.push(*base),
            Expr::Concat { items, .. } => stack.extend(items.iter().copied()),
            _ => {}
        }
    }
}

/// The ranges of nets that `e` is, first item of a concatenation first, each as net, bits `lo`
/// and `hi`; `None` when it is not a net, a constant select or a concatenation of them.
fn selects(cx: &Cx<'_>, e: u32) -> Option<Vec<(u32, u32, u32)>> {
    let list = written(cx, e).ok()?;
    list.iter()
        .map(|w| {
            w.exact
                .then_some(w.range)
                .flatten()
                .map(|(lo, hi)| (w.var, lo, hi))
        })
        .collect()
}

/// The index among the results of the instance of the first result of output port `k`.
fn result_of(call: &Call, k: usize) -> u32 {
    let before: usize = call
        .callee
        .ports
        .iter()
        .take(k)
        .filter(|p| !p.input && !p.inout)
        .map(|p| p.widths.len())
        .sum();
    u32::try_from(before).unwrap_or(u32::MAX)
}

/// The words that say a pin is a pad port of its callee.
fn pad_text(pad: Option<&str>) -> String {
    pad.map_or(String::new(), |d| format!(" (a pad port, declared {d})"))
}

/// What a module has on pad wires: the pad ports and the nets that assignments join to them.
pub(super) struct Pads {
    /// The ports with a direction that are on a pad wire, as the variable of the port and its
    /// declared direction (`"input"` or `"output"`).
    pub ports: BTreeMap<u32, &'static str>,
    wiring: Wiring,
}

impl Pads {
    /// The module with the pad ports declared `inout` and without the assignments that join
    /// pad wires (connections, no logic: the attach list holds them), or `None` when it
    /// needs neither.
    pub(super) fn patched(&self, md: &Module) -> Option<Module> {
        let joins = !self.wiring.assigns.is_empty() || !self.wiring.inits.is_empty();
        if self.ports.is_empty() && !joins {
            return None;
        }
        let mut pm = md.clone();
        for p in &mut pm.ports {
            if self.ports.contains_key(&p.var) {
                p.dir = PortDir::InOut;
                // The `init` of an input port is the value of an open port, no driver
                // (IEEE 1800-2023 23.2.2.4): it has no meaning on a pad wire either.
                if let Some(v) = pm.vars.get_mut(p.var as usize)
                    && self.ports.get(&p.var) == Some(&"input")
                {
                    v.init = None;
                }
            }
        }
        for v in &self.wiring.inits {
            pm.vars[*v as usize].init = None;
        }
        let mut k = 0;
        pm.assigns.retain(|_| {
            k += 1;
            !self.wiring.assigns.contains(&(k - 1))
        });
        Some(pm)
    }
}

/// Which bits of nets are one wire, and which wires are pad wires.
///
/// A pad wire is a wire that an `inout` pin or an `inout` port of the module is on. An
/// assignment whose two sides are nets, constant selects of nets or concatenations of them (the
/// forms of `selects`, no logic) joins its sides bit by bit, the first item of a side being its
/// most significant bits. The joined bits are one wire: one union-find over the bits that the
/// pins, the ports and these assignments name, so the cost is linear in the module whatever the
/// order of the assignments and the length of their chains. An assignment that joins no pad
/// wire is ordinary wiring and is left to the lowering. One rule for [`pad_ports`] and [`scan`]:
/// both read it from here.
struct Wiring {
    ids: BTreeMap<(u32, u32), usize>,
    parent: Vec<usize>,
    /// By root: the wire is a pad wire.
    pad: Vec<bool>,
    /// By root: the bit that stands for the wire, a bit of a port first, then the first net.
    rep: Vec<(u8, u32, u32)>,
    /// The assignments (index in `assigns`) that join a pad wire, and the nets whose
    /// declaration assignment (`wire w = a;`) does.
    assigns: BTreeSet<usize>,
    inits: BTreeSet<u32>,
    /// The expressions of the two sides of those assignments.
    roots: Vec<u32>,
    errs: Vec<Diagnostic>,
}

/// Bits of nets as (net, bit).
type Bits = Vec<(u32, u32)>;

/// The two sides of a candidate assignment: bits of nets, first item first.
struct Side {
    list: Vec<(u32, u32, u32)>,
}

impl Side {
    fn width(&self) -> u32 {
        self.list.iter().map(|&(_, lo, hi)| hi - lo).sum()
    }

    /// The bits, most significant first.
    fn bits(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.list
            .iter()
            .flat_map(|&(v, lo, hi)| (lo..hi).rev().map(move |b| (v, b)))
    }
}

/// Where a candidate assignment is: `assigns[i]`, or the declaration of net `var`.
#[derive(Clone, Copy)]
enum Origin {
    Assign(usize),
    Init(u32),
}

impl Wiring {
    fn id(&mut self, key: (u32, u32)) -> usize {
        let next = self.parent.len();
        let id = *self.ids.entry(key).or_insert(next);
        if id == next {
            self.parent.push(next);
        }
        id
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.parent[i] != i {
            self.parent[i] = self.parent[self.parent[i]];
            i = self.parent[i];
        }
        i
    }

    /// The root of bit `key`, if any assignment, pin or port names it. No path compression:
    /// a lookup of a finished wiring.
    fn root(&self, key: (u32, u32)) -> Option<usize> {
        let mut i = *self.ids.get(&key)?;
        while self.parent[i] != i {
            i = self.parent[i];
        }
        Some(i)
    }

    fn is_pad(&self, var: u32, bit: u32) -> bool {
        self.root((var, bit)).is_some_and(|r| self.pad[r])
    }

    /// The bits of nets that are on a pad wire.
    fn pad_bits(&self) -> Vec<(u32, u32)> {
        self.ids
            .keys()
            .copied()
            .filter(|&(v, b)| self.is_pad(v, b))
            .collect()
    }

    /// Each bit on a pad wire that is not the bit that stands for its wire, with that bit.
    fn remap(&self) -> BTreeMap<(u32, u32), (u32, u32)> {
        let mut out = BTreeMap::new();
        for &k in self.ids.keys() {
            if let Some(r) = self.root(k)
                && self.pad[r]
            {
                let (_, v, b) = self.rep[r];
                if (v, b) != k {
                    out.insert(k, (v, b));
                }
            }
        }
        out
    }

    /// Adds to each bit of `targets` the number of writers of it: assignments, declaration
    /// assignments, procedural writes, output arguments of calls and output pins of instances.
    /// A target that has more than one is driven twice.
    fn count_drivers(cx: &Cx<'_>, calls: &[Call], targets: &mut BTreeMap<(u32, u32), u32>) {
        let md = cx.md;
        let mut roots: Vec<u32> = md.assigns.iter().map(|a| a.lhs).collect();
        for e in &md.exprs {
            match e {
                Expr::Assign { lhs, .. } => roots.push(*lhs),
                Expr::Call { sub, args, .. } => {
                    if let Some(sd) = md.subs.get(*sub as usize) {
                        roots.extend(
                            sd.args
                                .iter()
                                .zip(args)
                                .filter(|(a, _)| a.dir != PortDir::In)
                                .map(|(_, x)| *x),
                        );
                    }
                }
                _ => {}
            }
        }
        for call in calls {
            for (p, conn) in call.callee.ports.iter().zip(&call.conns) {
                if let Some(e) = conn.filter(|_| !p.input && !p.inout) {
                    roots.push(e);
                }
            }
        }
        let mut bump = |var: u32, lo: u32, hi: u32| {
            for b in lo..hi {
                if let Some(n) = targets.get_mut(&(var, b)) {
                    *n += 1;
                }
            }
        };
        for r in roots {
            if let Ok(list) = written(cx, r) {
                for x in list {
                    if let Some((lo, hi)) = x.range {
                        bump(x.var, lo, hi);
                    }
                }
            }
        }
        for (v, var) in md.vars.iter().enumerate() {
            if var.init.is_none() {
                continue;
            }
            let v = u32::try_from(v).unwrap_or(u32::MAX);
            if let Ok(l) = cx.layouts.leaves(cx.ex, var.ty, &var.name, &var.span) {
                let width: u32 = l.iter().map(|x| x.width).sum();
                bump(v, 0, width);
            }
        }
    }

    /// The seeds: the bits of the `inout` ports and of the nets on `inout` pins, and the bits
    /// of the pins alone.
    fn seeds(cx: &Cx<'_>, calls: &[Call], leaves: &[Vec<Leaf>]) -> (Bits, Bits) {
        let md = cx.md;
        let mut seeds: Vec<(u32, u32)> = Vec::new();
        let mut pins: Vec<(u32, u32)> = Vec::new();
        for (p, l) in md.ports.iter().zip(leaves) {
            if let (PortDir::InOut, [leaf]) = (p.dir, l.as_slice()) {
                seeds.extend((0..leaf.width).map(|b| (p.var, b)));
            }
        }
        for call in calls {
            for (p, conn) in call.callee.ports.iter().zip(&call.conns) {
                if let Some(e) = conn.filter(|_| p.inout)
                    && let Some(list) = selects(cx, e)
                {
                    let side = Side { list };
                    pins.extend(side.bits());
                }
            }
        }
        (seeds, pins)
    }

    /// The candidates: assignments of a select of nets to a select of nets.
    fn candidates(cx: &Cx<'_>, port_dir: &BTreeMap<u32, PortDir>) -> Vec<(Side, Side, Origin)> {
        let md = cx.md;
        let mut cands: Vec<(Side, Side, Origin)> = Vec::new();
        for (i, a) in md.assigns.iter().enumerate() {
            if let (Some(l), Some(r)) = (whole(cx, a.lhs), whole(cx, a.rhs)) {
                cands.push((l, r, Origin::Assign(i)));
            }
        }
        for (v, var) in md.vars.iter().enumerate() {
            let v = u32::try_from(v).unwrap_or(u32::MAX);
            let is_net = matches!(var.kind, VarKind::Wire | VarKind::Tri | VarKind::Uwire);
            // The `init` of an input port is the value of an open port, no driver; the `init`
            // of an `inout` is logic (`RTL0273`).
            if !is_net || matches!(port_dir.get(&v), Some(PortDir::In | PortDir::InOut)) {
                continue;
            }
            let Some(init) = var.init else { continue };
            let Some(r) = whole(cx, init) else { continue };
            if let Ok(l) = cx.layouts.leaves(cx.ex, var.ty, &var.name, &var.span)
                && let [leaf] = l.as_slice()
            {
                cands.push((
                    Side {
                        list: vec![(v, 0, leaf.width)],
                    },
                    r,
                    Origin::Init(v),
                ));
            }
        }
        cands
    }

    /// Records the assignments that join a pad wire as connections, with the errors of those
    /// that are none.
    fn report(
        &mut self,
        cx: &Cx<'_>,
        cands: &[(Side, Side, Origin)],
        shorted: &BTreeSet<usize>,
        targets: &BTreeMap<(u32, u32), u32>,
    ) {
        let md = cx.md;
        let w = self;
        for (c, (l, r, origin)) in cands.iter().enumerate() {
            let on = |s: &Side| s.bits().filter(|&(v, b)| w.is_pad(v, b)).count();
            let (nl, nr) = (on(l), on(r));
            if nl + nr == 0 {
                continue;
            }
            match origin {
                Origin::Assign(i) => {
                    w.assigns.insert(*i);
                    w.roots.extend([md.assigns[*i].lhs, md.assigns[*i].rhs]);
                }
                Origin::Init(v) => {
                    w.inits.insert(*v);
                    w.roots.extend(md.vars[*v as usize].init);
                }
            }
            let (at, span) = match origin {
                Origin::Assign(i) => (md.assigns[*i].span, "assignment"),
                Origin::Init(v) => (md.vars[*v as usize].span, "declaration assignment"),
            };
            let name = |s: &Side| {
                s.list
                    .first()
                    .map_or("", |&(v, _, _)| md.vars[v as usize].name.as_str())
                    .to_owned()
            };
            let bits = |n: u32| format!("{n} bit{}", if n == 1 { "" } else { "s" });
            let to_from = format!("the {span} to `{}` from `{}`", name(l), name(r));
            let mut err = |code, msg: String| {
                w.errs
                    .push(Diagnostic::new(code, msg).at(location(cx.ex, &at)));
            };
            if l.width() != r.width() {
                err(
                    RTL0282,
                    format!(
                        "{to_from} joins {} to {} and some bits are on a pad wire; a connection of pad wires has the same width on both sides",
                        bits(l.width()),
                        bits(r.width())
                    ),
                );
                continue;
            }
            if nl != l.width() as usize || nr != r.width() as usize {
                err(
                    RTL0282,
                    format!(
                        "{to_from} joins bits of a pad wire to bits that are on no pad wire; a connection of pad wires is on pad wires only"
                    ),
                );
                continue;
            }
            if shorted.contains(&c) {
                err(
                    RTL0283,
                    format!(
                        "{to_from} joins two wires that each have an `inout` pin of an instance; a connection of pad wires may not short two pads"
                    ),
                );
            }
            if let Some((v, b)) = l.bits().find(|k| targets.get(k).is_some_and(|&n| n > 1)) {
                err(
                    RTL0202,
                    format!(
                        "bit {b} of `{}` has more than one driver: {to_from} joins pad wires, and another source drives it",
                        md.vars[v as usize].name
                    ),
                );
            }
        }
    }

    fn new(cx: &Cx<'_>, calls: &[Call], leaves: &[Vec<Leaf>]) -> Self {
        let md = cx.md;
        let mut w = Wiring {
            ids: BTreeMap::new(),
            parent: Vec::new(),
            pad: Vec::new(),
            rep: Vec::new(),
            assigns: BTreeSet::new(),
            inits: BTreeSet::new(),
            roots: Vec::new(),
            errs: Vec::new(),
        };
        let (mut seeds, pins) = Self::seeds(cx, calls, leaves);
        seeds.extend(pins.iter().copied());
        if seeds.is_empty() {
            return w;
        }
        // One lookup of the ports, for the loops below.
        let port_dir: BTreeMap<u32, PortDir> = md.ports.iter().map(|p| (p.var, p.dir)).collect();
        let cands = Self::candidates(cx, &port_dir);
        for &k in &seeds {
            w.id(k);
        }
        // The roots that hold a pin of an instance: two of them joined are two pads shorted.
        let mut pinned = vec![false; w.parent.len()];
        for &k in &pins {
            let r = w.id(k);
            pinned[r] = true;
        }
        let pinned_vars: BTreeSet<u32> = pins.iter().map(|&(v, _)| v).collect();
        let mut shorted: BTreeSet<usize> = BTreeSet::new();
        for (c, (l, r, _)) in cands.iter().enumerate() {
            if l.width() == r.width() {
                for (a, b) in l.bits().zip(r.bits()) {
                    let (x, y) = (w.id(a), w.id(b));
                    pinned.resize(w.parent.len(), false);
                    let (x, y) = (w.find(x), w.find(y));
                    if x != y {
                        if pinned[x] && pinned[y] {
                            shorted.insert(c);
                        }
                        w.parent[y] = x;
                        pinned[x] |= pinned[y];
                    }
                }
            }
        }
        w.pad = vec![false; w.parent.len()];
        for &k in &seeds {
            let r = w.id(k);
            let r = w.find(r);
            w.pad[r] = true;
        }
        let keys: Vec<((u32, u32), usize)> = w.ids.iter().map(|(&k, &i)| (k, i)).collect();
        w.rep = vec![(u8::MAX, u32::MAX, u32::MAX); w.parent.len()];
        for (k, i) in keys {
            let r = w.find(i);
            let rank = if port_dir.contains_key(&k.0) {
                0
            } else if pinned_vars.contains(&k.0) {
                1
            } else {
                2
            };
            w.rep[r] = w.rep[r].min((rank, k.0, k.1));
        }
        // The assignments that join a pad wire are connections, or an error.
        let mut targets: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        for (l, r, _) in &cands {
            if l.width() == r.width() && l.bits().chain(r.bits()).any(|(v, b)| w.is_pad(v, b)) {
                targets.extend(l.bits().map(|k| (k, 0)));
            }
        }
        Self::count_drivers(cx, calls, &mut targets);
        w.report(cx, &cands, &shorted, &targets);
        w
    }
}

/// The nets, constant selects and concatenations of `e` (see `selects`), when no item was
/// dropped: the bits of the items are all the bits of the declared type of `e`. A select that
/// is an invalid index is dropped by `written` (it reads x), so such a side is not a connection.
fn whole(cx: &Cx<'_>, e: u32) -> Option<Side> {
    let list = selects(cx, e)?;
    let side = Side { list };
    (packed_width(cx, e).ok()? == side.width()).then_some(side)
}

/// The ports with a direction of the module that are on a pad wire: the nets of an `inout`
/// pin and of an `inout` port, and the nets that assignments join to them (see [`Wiring`]).
/// A pin is `inout` as its callee lowered it, so a callee port that is a pad port makes the
/// port of its caller one. The nets of a connection are found by `selects`, the rule of `scan`;
/// a connection that is not a select of nets is reported by `scan`.
pub(super) fn pad_ports(cx: &Cx<'_>, calls: &[Call], leaves: &[Vec<Leaf>]) -> Pads {
    let wiring = Wiring::new(cx, calls, leaves);
    let on: BTreeSet<u32> = wiring.pad_bits().into_iter().map(|(v, _)| v).collect();
    let ports = cx
        .md
        .ports
        .iter()
        .filter(|p| p.dir != PortDir::InOut && on.contains(&p.var))
        .map(|p| {
            (
                p.var,
                if p.dir == PortDir::In {
                    "input"
                } else {
                    "output"
                },
            )
        })
        .collect();
    Pads { ports, wiring }
}

/// Finds the nets on wires and their members, and reports the connections that are not one
/// select of a net and the logic that reads or drives such a net.
#[allow(
    clippy::too_many_lines,
    reason = "the members, the drivers, the writes and the reads of one module in order"
)]
pub(super) fn scan(
    cx: &Cx<'_>,
    calls: &[Call],
    leaves: &[Vec<Leaf>],
    pads: &Pads,
) -> (Plan, Vec<Diagnostic>) {
    let md = cx.md;
    let wiring = &pads.wiring;
    let mut plan = Plan::default();
    let mut errs = wiring.errs.clone();
    let mut port = 0u32;
    for (p, l) in md.ports.iter().zip(leaves) {
        if let (PortDir::InOut, [leaf]) = (p.dir, l.as_slice()) {
            plan.vars.insert(p.var);
            plan.pieces.push(Piece {
                var: p.var,
                lo: 0,
                hi: leaf.width,
                of: Cover::Port {
                    port,
                    name: p.name.clone(),
                },
                off: 0,
            });
            port += 1;
        }
    }
    // The pins; the connections of the output pins wait until the nets are known.
    let mut legit: BTreeSet<u32> = BTreeSet::new();
    let mut outs: Vec<(usize, usize, u32)> = Vec::new();
    let mut ins: Vec<(usize, usize, u32)> = Vec::new();
    for (i, (inst, call)) in md.insts.iter().zip(calls).enumerate() {
        let mut pin = 0u32;
        for (k, p) in call.callee.ports.iter().enumerate() {
            let conn = call.conns.get(k).copied().flatten();
            if p.inout {
                let this = pin;
                pin += 1;
                let Some(e) = conn else { continue };
                subtree(cx, e, &mut legit);
                let width: u32 = p.widths.iter().sum();
                let total: u32 =
                    selects(cx, e).map_or(0, |l| l.iter().map(|(_, lo, hi)| hi - lo).sum());
                match selects(cx, e) {
                    Some(list) if total == width => {
                        // The first item is the most significant: the pin is cut from the top.
                        let mut top = width;
                        for (var, lo, hi) in list {
                            top -= hi - lo;
                            plan.vars.insert(var);
                            plan.pieces.push(Piece {
                                var,
                                lo,
                                hi,
                                of: Cover::Pin {
                                    inst: i,
                                    pin: this,
                                },
                                off: top,
                            });
                        }
                    }
                    Some(_) => errs.push(error(
                        RTL0274,
                        format!(
                            "inout pin `{}`{} of instance `{}` has {width} bits and its connection has {total}",
                            p.name,
                            pad_text(p.pad),
                            inst.name
                        ),
                        cx,
                        &inst.span,
                    )),
                    None => errs.push(error(
                        RTL0274,
                        format!(
                            "inout pin `{}`{} of instance `{}` is connected to something that is not a net, a constant select or a concatenation of them",
                            p.name,
                            pad_text(p.pad),
                            inst.name
                        ),
                        cx,
                        &inst.span,
                    )),
                }
            } else if !p.input
                && let Some(e) = conn
            {
                outs.push((i, k, e));
            } else if p.input
                && let Some(e) = conn
            {
                ins.push((i, k, e));
            }
        }
    }
    if plan.vars.is_empty() {
        return (plan, errs);
    }
    // A pad port is on a pad wire whole: all its bits are on one.
    for (p, l) in md.ports.iter().zip(leaves) {
        let Some(dir) = pads.ports.get(&p.var) else {
            continue;
        };
        let width: u32 = l.iter().map(|x| x.width).sum();
        if (0..width).any(|b| !wiring.is_pad(p.var, b)) {
            errs.push(
                Diagnostic::new(
                    RTL0280,
                    format!(
                        "the {dir} port `{}` is on a pad wire in only some of its bits; a port with a direction is a pad port whole",
                        p.name
                    ),
                )
                .at(location(cx.ex, &md.vars[p.var as usize].span)),
            );
        }
    }
    plan.index_wire(wiring);
    plan.remap = wiring.remap();
    plan.vars.extend(plan.wire.keys().copied());
    // Every net on a wire is an `inout` port or no port: `pad_ports` and `selects` find the
    // same nets, so a port with a direction here is a fault of the tool.
    for var in plan.wire.keys() {
        if let Some(p) = md
            .ports
            .iter()
            .find(|p| p.var == *var && p.dir != PortDir::InOut)
        {
            errs.push(error(
                RTL0281,
                format!(
                    "the port `{}` of module `{}` has a direction and is on a pad wire, and was not lowered as an inout port",
                    p.name, md.def
                ),
                cx,
                &md.vars[*var as usize].span,
            ));
        }
    }
    // The assignments that join pad wires are wiring, no logic: their nets are no reads and no
    // drivers.
    for r in &wiring.roots {
        subtree(cx, *r, &mut legit);
    }
    let name_of = |var: u32| md.vars.get(var as usize).map_or("", |v| v.name.as_str());
    // An output pin on a net is the driver of the wire.
    let mut consumed: BTreeSet<u32> = BTreeSet::new();
    for (i, k, e) in outs {
        lvalue_refs(cx, e, &mut consumed);
        let Ok(list) = written(cx, e) else { continue };
        let Some(hit) = list.iter().find(|w| plan.overlaps(w.var, w.range)) else {
            continue;
        };
        let (inst, call) = (&md.insts[i], &calls[i]);
        let p = &call.callee.ports[k];
        if !cx.ir.is_library(call.callee.word) {
            // The logic of a module with a body on a pad wire is tri-state logic.
            errs.push(error(
                RTL0273,
                format!(
                    "output pin `{}` of instance `{}` is logic of a module with a body and drives the inout net `{}`; a pad wire is driven by the output pin of a cell",
                    p.name,
                    inst.name,
                    name_of(hit.var)
                ),
                cx,
                &inst.span,
            ));
            continue;
        }
        match (list.as_slice(), p.widths.as_slice()) {
            ([w], [width]) if w.exact && w.range.is_some_and(|(lo, hi)| hi - lo == *width) => {
                let (lo, hi) = w.range.unwrap_or((0, 0));
                plan.pieces.push(Piece {
                    var: w.var,
                    lo,
                    hi,
                    of: Cover::Drive {
                        inst: i,
                        result: result_of(call, k),
                    },
                    off: 0,
                });
            }
            _ => errs.push(error(
                RTL0274,
                format!(
                    "output pin `{}` of instance `{}` drives the inout net `{}` in a way that is not one select of it with the width of the pin",
                    p.name,
                    inst.name,
                    name_of(hit.var)
                ),
                cx,
                &inst.span,
            )),
        }
    }
    // An input pin of a cell that is connected to nets that are all on wires is a load.
    for (i, k, e) in ins {
        let (inst, call) = (&md.insts[i], &calls[i]);
        let p = &call.callee.ports[k];
        let [width] = p.widths.as_slice() else {
            continue;
        };
        let Some(list) = selects(cx, e) else { continue };
        let total: u32 = list.iter().map(|(_, lo, hi)| hi - lo).sum();
        if !cx.ir.is_library(call.callee.word) || total != *width {
            continue;
        }
        // A load is on bits that are all on a wire; bits on no wire make it a plain input.
        if !list.iter().all(|&(v, lo, hi)| plan.covers(v, lo, hi)) {
            if list
                .iter()
                .any(|&(v, lo, hi)| plan.overlaps(v, Some((lo, hi))))
            {
                errs.push(error(
                    RTL0274,
                    format!(
                        "input pin `{}` of instance `{}` is connected to bits of a pad wire and to bits that are on no wire",
                        p.name, inst.name
                    ),
                    cx,
                    &inst.span,
                ));
            }
            continue;
        }
        subtree(cx, e, &mut legit);
        plan.loads.insert((i, k));
        let before: usize = call
            .callee
            .ports
            .iter()
            .take(k)
            .filter(|q| q.input)
            .map(|q| q.widths.len())
            .sum();
        let mut top = *width;
        for (var, lo, hi) in list {
            top -= hi - lo;
            plan.pieces.push(Piece {
                var,
                lo,
                hi,
                of: Cover::Load {
                    inst: i,
                    pin: u32::try_from(before).unwrap_or(u32::MAX),
                },
                off: top,
            });
        }
    }
    // Writes: the left side of an assignment, an output argument of a call.
    let mut roots: Vec<u32> = md.assigns.iter().map(|a| a.lhs).collect();
    for e in &md.exprs {
        match e {
            Expr::Assign { lhs, .. } => roots.push(*lhs),
            Expr::Call { sub, args, .. } => {
                if let Some(sd) = md.subs.get(*sub as usize) {
                    roots.extend(
                        sd.args
                            .iter()
                            .zip(args)
                            .filter(|(a, _)| a.dir != PortDir::In)
                            .map(|(_, x)| *x),
                    );
                }
            }
            _ => {}
        }
    }
    for r in roots {
        lvalue_refs(cx, r, &mut consumed);
        let Ok(list) = written(cx, r) else { continue };
        if let (Some(w), Some(e)) = (
            list.iter().find(|w| plan.overlaps(w.var, w.range)),
            usize::try_from(r).ok().and_then(|r| md.exprs.get(r)),
        ) {
            errs.push(error(
                RTL0273,
                format!(
                    "logic drives the inout `{}`; tri-state logic on an inout is not supported",
                    name_of(w.var)
                ),
                cx,
                &expr_span(e),
            ));
        }
    }
    for v in &plan.vars {
        let var = &md.vars[*v as usize];
        if var.init.is_some() {
            errs.push(error(
                RTL0273,
                format!(
                    "logic drives the inout `{}` in its declaration; tri-state logic on an inout is not supported",
                    var.name
                ),
                cx,
                &var.span,
            ));
        }
    }
    // A constant select of bits that are on no wire reads no wire: its net is only a name.
    let mut benign: BTreeSet<u32> = BTreeSet::new();
    for (i, e) in md.exprs.iter().enumerate() {
        let (Expr::Index { base, .. } | Expr::Range { base, .. }) = e else {
            continue;
        };
        let Some(Expr::Ref { var, .. }) = md.exprs.get(*base as usize) else {
            continue;
        };
        if !plan.vars.contains(var) {
            continue;
        }
        let Some(list) = u32::try_from(i).ok().and_then(|i| selects(cx, i)) else {
            continue;
        };
        if list
            .iter()
            .all(|&(v, lo, hi)| !plan.overlaps(v, Some((lo, hi))))
        {
            benign.insert(*base);
        }
    }
    // Reads: any other use of the net.
    for (i, e) in md.exprs.iter().enumerate() {
        let Expr::Ref { var, span, .. } = e else {
            continue;
        };
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        if plan.vars.contains(var)
            && !legit.contains(&i)
            && !consumed.contains(&i)
            && !benign.contains(&i)
        {
            errs.push(error(
                RTL0272,
                format!(
                    "logic reads the inout `{}`; tri-state logic on an inout is not supported",
                    name_of(*var)
                ),
                cx,
                span,
            ));
        }
    }
    (plan, errs)
}

/// The pieces with each bit that is joined to the bit of another net moved to that net, bit
/// by bit; the other bits of a piece stay one range.
fn remapped(pieces: &[Piece], remap: &BTreeMap<(u32, u32), (u32, u32)>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    for p in pieces {
        // Consecutive bits that land on consecutive bits of one net are one piece, so the
        // attach list does not depend on how the wire was written.
        let first = out.len();
        for b in p.lo..p.hi {
            let (var, bit) = remap.get(&(p.var, b)).copied().unwrap_or((p.var, b));
            match out.get_mut(first..).and_then(<[Piece]>::last_mut) {
                Some(last) if last.var == var && last.hi == bit => last.hi += 1,
                _ => out.push(Piece {
                    var,
                    lo: bit,
                    hi: bit + 1,
                    of: p.of.clone(),
                    off: p.off + b - p.lo,
                }),
            }
        }
    }
    out
}

/// Writes the attach list of the module: one entry for each range of a net that a port or pin
/// covers, named after the port when it has one and after the net otherwise. Bits of a net
/// that different pins cover are different entries.
///
/// # Errors
/// The errors of the Word IR (`add_attach`).
pub(super) fn build(
    cx: &mut Cx<'_>,
    inst_ops: &[Option<OpId>],
    plan: &Plan,
) -> Result<(), Diagnostic> {
    let md = cx.md;
    // The bits that an assignment joins to a bit of another net are on that bit's wire.
    let pieces = remapped(&plan.pieces, &plan.remap);
    let mut by_var: BTreeMap<u32, Vec<&Piece>> = BTreeMap::new();
    for p in &pieces {
        by_var.entry(p.var).or_default().push(p);
    }
    for (var, pieces) in by_var {
        let mut cuts: Vec<u32> = pieces.iter().flat_map(|p| [p.lo, p.hi]).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let segments: Vec<(u32, u32)> = cuts
            .windows(2)
            .map(|w| (w[0], w[1]))
            .filter(|(s, e)| pieces.iter().any(|p| p.lo <= *s && *e <= p.hi))
            .collect();
        for (s, e) in &segments {
            let covering: Vec<&&Piece> =
                pieces.iter().filter(|p| p.lo <= *s && *e <= p.hi).collect();
            // An entry that only output pins and loads are on is no wire: nothing connects.
            if covering.iter().all(|p| p.of.rank() >= 2) {
                // A load on no wire would lose its connection: the scan decides a load by the
                // bits that are on a wire, so this is a defect.
                if let Some(p) = covering.iter().find(|p| p.of.rank() == 3) {
                    let Cover::Load { inst, .. } = &p.of else {
                        continue;
                    };
                    return Err(Diagnostic::new(
                        RTL0274,
                        format!(
                            "input pin of instance {inst} is a load of bits that are on no wire"
                        ),
                    ));
                }
                continue;
            }
            let mut members = Vec::with_capacity(covering.len());
            for rank in 0..4 {
                for p in covering.iter().filter(|p| p.of.rank() == rank) {
                    let (lo, hi) = (p.off + s - p.lo, p.off + e - p.lo);
                    let of = match &p.of {
                        Cover::Port { port, .. } => MemberOf::Port { port: *port },
                        Cover::Pin { inst, pin } => {
                            let Some(Some(op)) = inst_ops.get(*inst) else {
                                continue;
                            };
                            MemberOf::Pin {
                                inst: *op,
                                pin: *pin,
                            }
                        }
                        Cover::Load { inst, pin } => {
                            let Some(Some(op)) = inst_ops.get(*inst) else {
                                continue;
                            };
                            MemberOf::Load {
                                inst: *op,
                                pin: *pin,
                            }
                        }
                        Cover::Drive { inst, result } => {
                            let Some(Some(op)) = inst_ops.get(*inst) else {
                                continue;
                            };
                            MemberOf::Drive {
                                inst: *op,
                                result: *result,
                            }
                        }
                    };
                    // A port or pin is covered in full, so its bits start at `s - lo of the
                    // piece`; the member is the same range of the port or pin.
                    members.push(Member { of, lo, hi });
                }
            }
            let ports: Vec<&str> = covering
                .iter()
                .filter_map(|p| match &p.of {
                    Cover::Port { name, .. } => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            let base = match ports.as_slice() {
                [one] => (*one).to_owned(),
                _ => md.vars[var as usize].name.clone(),
            };
            let name = if segments.len() == 1 {
                base
            } else if e - s == 1 {
                sc_core::names::bus_bit_name(&base, *s)
            } else {
                format!("{base}[{}:{s}]", e - 1)
            };
            cx.ir.add_attach(cx.m, &name, &members)?;
        }
    }
    Ok(())
}
