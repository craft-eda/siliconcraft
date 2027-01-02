//! Pad wires: which bits of the nets of a module are one wire, the attach list that joins them
//! to ports and pins, and the errors of logic on one.
//!
//! A reader of RTL gives the nets of a module by number, with what its ports, the pins of its
//! instances and its assignments put on them. It reads neither the exchange nor anything else of
//! slang: the lowering of the exchange (`lower::module::wires`), `craft-astli` and `craft-downto` use it.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Code, Diagnostic};
use craft_word::{Member, MemberOf, OpId, WModuleId, WordIr};

use crate::codes::{RTL0202, RTL0272, RTL0273, RTL0274, RTL0279, RTL0280, RTL0282, RTL0283};

/// One range of a net that a port or pin covers.
pub struct Piece {
    /// The net, a variable of the module.
    pub var: u32,
    /// The bits `lo..hi` of the net.
    pub lo: u32,
    /// The end of the bits.
    pub hi: u32,
    /// What covers them: the bits of the port or pin from `off` on, in the order of the net.
    pub of: Cover,
    /// The bit of the port or pin that is on bit `lo` of the net: 0 unless a pin is connected
    /// to a concatenation.
    pub off: u32,
}

/// What covers a range of a net.
#[derive(Clone)]
pub enum Cover {
    /// The `inout` port of the module with this index among its `inout` ports.
    Port {
        /// The index.
        port: u32,
        /// The name of the port.
        name: String,
    },
    /// The pin `pin` (index among the `inout` ports of the callee) of instance `inst`.
    Pin {
        /// The instance, by its place among those of the module.
        inst: usize,
        /// The index of the pin.
        pin: u32,
    },
    /// Output `result` of instance `inst`.
    Drive {
        /// The instance.
        inst: usize,
        /// The index of the result.
        result: u32,
    },
    /// The input pin that is operand `pin` of instance `inst`, a load.
    Load {
        /// The instance.
        inst: usize,
        /// The index of the operand.
        pin: u32,
    },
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

/// The nets that a connection or a side of an assignment is, first item first.
pub struct Side {
    /// Each as net, bits `lo` and `hi`.
    pub list: Vec<(u32, u32, u32)>,
}

impl Side {
    /// The number of bits.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.list.iter().map(|&(_, lo, hi)| hi - lo).sum()
    }

    /// The bits as (net, bit), most significant first.
    pub fn bits(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.list
            .iter()
            .flat_map(|&(v, lo, hi)| (lo..hi).rev().map(move |b| (v, b)))
    }
}

/// Which bits of nets are one wire, and which wires are pad wires.
///
/// A pad wire is a wire that an `inout` pin or an `inout` port of the module is on. An
/// assignment with no logic on either side joins its sides bit by bit, the first item of a side
/// being its most significant bits. The joined bits are one wire: one union-find over the bits
/// that the pins, the ports and these assignments name, so the cost is linear in the module
/// whatever the order of the assignments and the length of their chains.
#[derive(Default)]
pub struct Wiring {
    ids: BTreeMap<(u32, u32), usize>,
    parent: Vec<usize>,
    /// By root: the wire is a pad wire.
    pad: Vec<bool>,
    /// By root: the bit that stands for the wire, a bit of a port first, then the first net.
    rep: Vec<(u8, u32, u32)>,
    /// The joins that short two pads.
    shorted: BTreeSet<usize>,
}

impl Wiring {
    /// The wires of the bits `ports` of the `inout` ports and the bits `pins` of the nets on
    /// `inout` pins, with the sides of `joins` as one. `is_port` tells the nets that are ports
    /// of any direction.
    pub fn new<'s>(
        ports: &[(u32, u32)],
        pins: &[(u32, u32)],
        joins: impl Iterator<Item = (&'s Side, &'s Side)>,
        is_port: impl Fn(u32) -> bool,
    ) -> Self {
        let mut w = Wiring::default();
        if ports.is_empty() && pins.is_empty() {
            return w;
        }
        for &k in ports.iter().chain(pins) {
            w.id(k);
        }
        // The roots that hold a pin of an instance: two of them joined are two pads shorted.
        let mut pinned = vec![false; w.parent.len()];
        for &k in pins {
            let r = w.id(k);
            pinned[r] = true;
        }
        let pinned_vars: BTreeSet<u32> = pins.iter().map(|&(v, _)| v).collect();
        for (c, (l, r)) in joins.enumerate() {
            if l.width() == r.width() {
                for (a, b) in l.bits().zip(r.bits()) {
                    let (x, y) = (w.id(a), w.id(b));
                    pinned.resize(w.parent.len(), false);
                    let (x, y) = (w.find(x), w.find(y));
                    if x != y {
                        if pinned[x] && pinned[y] {
                            w.shorted.insert(c);
                        }
                        w.parent[y] = x;
                        pinned[x] |= pinned[y];
                    }
                }
            }
        }
        w.pad = vec![false; w.parent.len()];
        for &k in ports.iter().chain(pins) {
            let r = w.id(k);
            let r = w.find(r);
            w.pad[r] = true;
        }
        let keys: Vec<((u32, u32), usize)> = w.ids.iter().map(|(&k, &i)| (k, i)).collect();
        w.rep = vec![(u8::MAX, u32::MAX, u32::MAX); w.parent.len()];
        for (k, i) in keys {
            let r = w.find(i);
            let rank = if is_port(k.0) {
                0
            } else if pinned_vars.contains(&k.0) {
                1
            } else {
                2
            };
            w.rep[r] = w.rep[r].min((rank, k.0, k.1));
        }
        w
    }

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

    /// Whether bit `bit` of net `var` is on a pad wire.
    #[must_use]
    pub fn is_pad(&self, var: u32, bit: u32) -> bool {
        self.root((var, bit)).is_some_and(|r| self.pad[r])
    }

    /// The bits of nets that are on a pad wire, sorted.
    #[must_use]
    pub fn pad_bits(&self) -> Vec<(u32, u32)> {
        self.ids
            .keys()
            .copied()
            .filter(|&(v, b)| self.is_pad(v, b))
            .collect()
    }

    /// Each bit on a pad wire that is not the bit that stands for its wire, with that bit.
    #[must_use]
    pub fn remap(&self) -> BTreeMap<(u32, u32), (u32, u32)> {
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

    /// Whether the sides of the join `at` touch a pad wire: it is a connection then, with the
    /// errors of one that may not be. `what` it is in words, `name` that of a net.
    #[must_use]
    pub fn connection<'n>(
        &self,
        at: usize,
        (l, r): (&Side, &Side),
        targets: &Targets,
        what: &str,
        name: impl Fn(u32) -> &'n str,
    ) -> Option<Vec<Diagnostic>> {
        let on = |s: &Side| s.bits().filter(|&(v, b)| self.is_pad(v, b)).count();
        let (nl, nr) = (on(l), on(r));
        if nl + nr == 0 {
            return None;
        }
        let bits = |n: u32| format!("{n} bit{}", if n == 1 { "" } else { "s" });
        let to_from = to_from((l, r), what, &name);
        let error =
            |code: Code, why: String| Some(vec![Diagnostic::new(code, format!("{to_from} {why}"))]);
        if l.width() != r.width() {
            return error(
                RTL0282,
                format!(
                    "joins {} to {} and some bits are on a pad wire; a connection of pad wires has the same width on both sides",
                    bits(l.width()),
                    bits(r.width())
                ),
            );
        }
        if nl != l.width() as usize || nr != r.width() as usize {
            return error(
                RTL0282,
                "joins bits of a pad wire to bits that are on no pad wire; a connection of pad wires is on pad wires only".to_owned(),
            );
        }
        let mut errors = Vec::new();
        if self.shorted.contains(&at) {
            let message = format!(
                "{to_from} joins two wires that each have an `inout` pin of an instance; a connection of pad wires may not short two pads"
            );
            errors.push(Diagnostic::new(RTL0283, message));
        }
        if let Some((v, b)) = l.bits().find(|k| targets.0.get(k).is_some_and(|&n| n > 1)) {
            let message = format!(
                "bit {b} of `{}` has more than one driver: {to_from} joins pad wires, and another source drives it",
                name(v)
            );
            errors.push(Diagnostic::new(RTL0202, message));
        }
        Some(errors)
    }
}

/// How many sources drive each bit of the left sides of the connections of pad wires. The left
/// side is the target, and a target has one driver.
pub struct Targets(BTreeMap<(u32, u32), u32>);

impl Targets {
    /// The targets of `joins`, with no driver yet.
    pub fn new<'s>(wiring: &Wiring, joins: impl Iterator<Item = (&'s Side, &'s Side)>) -> Self {
        let mut targets = BTreeMap::new();
        for (l, r) in joins {
            if l.width() == r.width() && l.bits().chain(r.bits()).any(|(v, b)| wiring.is_pad(v, b))
            {
                targets.extend(l.bits().map(|k| (k, 0)));
            }
        }
        Targets(targets)
    }

    /// Adds a driver of the bits `lo..hi` of net `var`: an assignment, those of `joins` too, or
    /// an output pin.
    pub fn drive(&mut self, var: u32, lo: u32, hi: u32) {
        for (_, n) in self.0.range_mut((var, lo)..(var, hi.max(lo))) {
            *n += 1;
        }
    }
}

/// The words for the assignment `what` from the second side to the first.
fn to_from<'n>((l, r): (&Side, &Side), what: &str, name: impl Fn(u32) -> &'n str) -> String {
    let first = |s: &Side| s.list.first().map_or("", |&(v, _, _)| name(v));
    format!("the {what} to `{}` from `{}`", first(l), first(r))
}

/// The bits of each net that are on a wire, as sorted disjoint ranges.
#[derive(Default)]
pub struct Covered(BTreeMap<u32, Vec<(u32, u32)>>);

impl Covered {
    /// The bits that the ports and `inout` pins of `pieces` cover, and those of the nets that
    /// assignments join to them.
    #[must_use]
    pub fn new(pieces: &[Piece], wiring: &Wiring) -> Self {
        let mut by: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
        for p in pieces.iter().filter(|p| p.of.rank() < 2) {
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
        Covered(by)
    }

    /// The nets with a bit on a wire.
    pub fn nets(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.keys().copied()
    }

    /// Whether any of the bits `range` of net `var` is on a wire; without a range, whether any
    /// bit of the net is.
    #[must_use]
    pub fn overlaps(&self, var: u32, range: Option<(u32, u32)>) -> bool {
        match (range, self.0.get(&var)) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some((lo, hi)), Some(v)) => v.iter().any(|&(a, b)| a < hi && lo < b),
        }
    }

    /// Whether all the bits `lo..hi` of net `var` are on a wire.
    #[must_use]
    pub fn covers(&self, var: u32, lo: u32, hi: u32) -> bool {
        self.0
            .get(&var)
            .is_some_and(|v| v.iter().any(|&(a, b)| a <= lo && hi <= b))
    }
}

/// The note that a port declared `dir` is lowered as an `inout` port.
#[must_use]
pub fn lowered_as_inout(port: &str, module: &str, dir: &str) -> Diagnostic {
    let message = format!(
        "port `{port}` of module `{module}` is declared {dir} and is on a pad wire (an `inout` pin); it is lowered as an `inout` port"
    );
    Diagnostic::new(RTL0279, message)
}

/// The error of a port declared `dir` with some bits on a pad wire and others on none.
#[must_use]
pub fn partly_on_pad(port: &str, dir: &str) -> Diagnostic {
    let message = format!(
        "the {dir} port `{port}` is on a pad wire in only some of its bits; a port with a direction is a pad port whole"
    );
    Diagnostic::new(RTL0280, message)
}

/// The error of an `inout` port that is no packed vector but has `leaves`. `dir` is its declared
/// direction when that is another.
#[must_use]
pub fn unpacked_port(port: &str, dir: Option<&str>, leaves: usize) -> Diagnostic {
    let dir = dir.map_or(String::new(), |d| format!(" (declared {d}, on a pad wire)"));
    let message = format!(
        "the inout port `{port}`{dir} has {leaves} leaves; an inout port is one packed vector"
    );
    Diagnostic::new(RTL0274, message)
}

/// The error of logic that reads the net `name` of a pad wire.
#[must_use]
pub fn logic_reads(name: &str) -> Diagnostic {
    let message =
        format!("logic reads the inout `{name}`; tri-state logic on an inout is not supported");
    Diagnostic::new(RTL0272, message)
}

/// The error of logic that drives the net `name` of a pad wire.
#[must_use]
pub fn logic_drives(name: &str) -> Diagnostic {
    let message =
        format!("logic drives the inout `{name}`; tri-state logic on an inout is not supported");
    Diagnostic::new(RTL0273, message)
}

/// The error of the output `pin` of an instance of a module with a body on the pad wire `net`.
#[must_use]
pub fn body_drives(pin: &str, inst: &str, net: &str) -> Diagnostic {
    let message = format!(
        "output pin `{pin}` of instance `{inst}` is logic of a module with a body and drives the inout net `{net}`; a pad wire is driven by the output pin of a cell"
    );
    Diagnostic::new(RTL0273, message)
}

/// The error of the `inout` pin `pin` of `width` bits that is connected to `total`. `pin` is its
/// name in backticks, with what else is known of it.
#[must_use]
pub fn pin_width(pin: &str, inst: &str, width: u32, total: u32) -> Diagnostic {
    let message = format!(
        "inout pin {pin} of instance `{inst}` has {width} bits and its connection has {total}"
    );
    Diagnostic::new(RTL0274, message)
}

/// The error of the `inout` pin `pin` (as for [`pin_width`]) that is connected to logic.
#[must_use]
pub fn pin_on_logic(pin: &str, inst: &str) -> Diagnostic {
    let message = format!(
        "inout pin {pin} of instance `{inst}` is connected to something that is not a net, a constant select or a concatenation of them"
    );
    Diagnostic::new(RTL0274, message)
}

/// The error of the output `pin` of a cell that is on the pad wire `net` in part.
#[must_use]
pub fn output_partly_on_pad(pin: &str, inst: &str, net: &str) -> Diagnostic {
    let message = format!(
        "output pin `{pin}` of instance `{inst}` drives the inout net `{net}` in a way that is not one select of it with the width of the pin"
    );
    Diagnostic::new(RTL0274, message)
}

/// The error of the input `pin` of a cell that is on a pad wire in part.
#[must_use]
pub fn input_partly_on_pad(pin: &str, inst: &str) -> Diagnostic {
    let message = format!(
        "input pin `{pin}` of instance `{inst}` is connected to bits of a pad wire and to bits that are on no wire"
    );
    Diagnostic::new(RTL0274, message)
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
/// that different pins cover are different entries. `remap` is [`Wiring::remap`], `inst_ops` the
/// op of each instance, and `net` gives the name of a net.
///
/// # Errors
/// The errors of the Word IR (`add_attach`).
pub fn attach<'n>(
    (ir, m): (&mut WordIr, WModuleId),
    inst_ops: &[Option<OpId>],
    pieces: &[Piece],
    remap: &BTreeMap<(u32, u32), (u32, u32)>,
    net: impl Fn(u32) -> &'n str,
) -> Result<(), Diagnostic> {
    // The bits that an assignment joins to a bit of another net are on that bit's wire.
    let pieces = remapped(pieces, remap);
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
                _ => net(var).to_owned(),
            };
            let name = if segments.len() == 1 {
                base
            } else if e - s == 1 {
                craft_core::names::bus_bit_name(&base, *s)
            } else {
                format!("{base}[{}:{s}]", e - 1)
            };
            ir.add_attach(m, &name, &members)?;
        }
    }
    Ok(())
}
