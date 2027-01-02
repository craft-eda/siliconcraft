//! The structural check of the wires.
//!
//! A wire is a pad wire (the `Analog` type and the `attach` statement of FIRRTL):
//! it passes through the hierarchy and nothing in the logic reads or drives it. The model keeps
//! the wires of each module beside the logic ([`crate::ir::WireMember`]); this module flattens
//! them through the `inout` ports of the modules between and compares the result of two models.
//!
//! The flat wires of a model are the sets of its leaves. A leaf is an `inout` port of the top,
//! or a pin of a library cell instance (an `inout` pin, the output pin that drives the wire, an
//! input pin that loads it), named by the instance path, the pin and the bit. The names of the
//! wires are not part of the result: two designs agree when they have the same sets.
//!
//! This is trusted bookkeeping of the checker, like the claim split of the sign-off: it is its
//! own code, not a SAT proof, and nothing in an AIGER certificate refers to it. What the
//! external checkers see is the logic cut (the leaves that are loads are no observation point
//! there, the drivers are free inputs, the `inout` ports are no input or output), the same on
//! both sides, and the check here covers what that cut leaves out.
//!
//! # Cost
//!
//! Linear in the members of the wires of the modules that hold a wire or lead to one, once for
//! each occurrence of such a module in the instance tree (each occurrence is walked once, not
//! once for each pin bit that names it); a module with no wire below it is not
//! entered. The comparison sorts the leaves.

use std::collections::{BTreeMap, HashMap};

use craft_api::diag::Diagnostic;

use crate::codes::{EQV0350, EQV0351, EQV0352};
use craft_core::hier_name::HierPath;

use crate::ir::{InstTarget, Model, WireMember};
use crate::left_out::{LeftOut, reaching};

/// What a leaf is on its wire.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum LeafRole {
    /// An `inout` port of the top module.
    Top,
    /// An `inout` pin of a library cell instance.
    Pin,
    /// The output pin of a library cell instance that drives the wire.
    Drive,
    /// An input pin of a library cell instance that reads the wire.
    Load,
}

impl LeafRole {
    fn text(self) -> &'static str {
        match self {
            LeafRole::Top => "inout port of the top",
            LeafRole::Pin => "inout pin",
            LeafRole::Drive => "driver",
            LeafRole::Load => "load",
        }
    }
}

/// One leaf of a flat wire.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct Leaf {
    /// The names of the instances from the top to the cell instance (empty for a port of the
    /// top), the path of the cell instance.
    pub path: HierPath,
    /// The pin or port.
    pub pin: String,
    /// The bit.
    pub bit: u32,
    /// What the leaf is.
    pub role: LeafRole,
}

impl Leaf {
    fn text(&self) -> String {
        let place = if self.path.is_root() {
            String::new()
        } else {
            format!("{}.", self.path.as_flat())
        };
        format!("{place}{}[{}] ({})", self.pin, self.bit, self.role.text())
    }
}

type Key = (u32, String, u32);

struct Flat<'m> {
    m: &'m Model,
    /// The path of each occurrence from the top, built once when the occurrence is made; the
    /// top is occurrence 0.
    occ: Vec<HierPath>,
    children: HashMap<(u32, u32), u32>,
    nodes: HashMap<Key, usize>,
    uf: Vec<usize>,
    leaf: Vec<Option<Leaf>>,
    /// Whether a module holds a wire or instantiates a module that does.
    live: Vec<bool>,
}

impl Flat<'_> {
    fn find(&mut self, mut x: usize) -> usize {
        while self.uf[x] != x {
            self.uf[x] = self.uf[self.uf[x]];
            x = self.uf[x];
        }
        x
    }

    fn node(&mut self, k: Key) -> usize {
        if let Some(&i) = self.nodes.get(&k) {
            return i;
        }
        let i = self.uf.len();
        self.uf.push(i);
        self.leaf.push(None);
        self.nodes.insert(k, i);
        i
    }

    /// The path of occurrence `p` from the top.
    fn path(&self, p: u32) -> &HierPath {
        &self.occ[p as usize]
    }

    fn child(&mut self, p: u32, inst: u32, name: &HierPath) -> u32 {
        if let Some(&c) = self.children.get(&(p, inst)) {
            return c;
        }
        let c = u32::try_from(self.occ.len()).unwrap_or(u32::MAX);
        let path = self.occ[p as usize].concat(name);
        self.occ.push(path);
        self.children.insert((p, inst), c);
        c
    }

    fn bad(&self, module: usize, why: &str) -> Diagnostic {
        Diagnostic::new(
            EQV0351,
            format!("module `{}`: {why}", self.m.modules[module].name),
        )
    }
}

/// The flat wires of `m`: each wire as its sorted leaves, the wires in the order of their first
/// leaf. A wire with no leaf (only ports of modules between) is left out.
///
/// # Errors
/// `EQV0351` for a wire that names an instance that is not there, or a driver or a load on
/// an instance of a module, and the first error of the verifier for a hierarchy that it refuses.
#[allow(
    clippy::too_many_lines,
    reason = "one walk over the members of the wires of an occurrence"
)]
pub fn flat_wires(m: &Model) -> Result<Vec<Vec<Leaf>>, Diagnostic> {
    let holds = |i: usize| {
        m.wires
            .get(&u32::try_from(i).unwrap_or(u32::MAX))
            .is_some_and(|w| !w.is_empty())
    };
    let Some(live) = reaching(m, holds) else {
        // The verifier refuses such a model and says why.
        let why = crate::verify::verify(m).err().unwrap_or_default();
        let why = why.into_iter().next();
        return Err(why.unwrap_or_else(|| Diagnostic::new(EQV0351, "the hierarchy is not valid")));
    };
    let mut f = Flat {
        m,
        occ: vec![HierPath::root()],
        children: HashMap::new(),
        nodes: HashMap::new(),
        uf: Vec::new(),
        leaf: Vec::new(),
        live,
    };
    // (occurrence, module)
    let mut stack: Vec<(u32, usize)> = vec![(0, m.top.index())];
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    seen.insert(0);
    while let Some((p, mi)) = stack.pop() {
        let module = &m.modules[mi];
        let empty = Vec::new();
        for w in m
            .wires
            .get(&u32::try_from(mi).unwrap_or(u32::MAX))
            .unwrap_or(&empty)
        {
            if w.members.is_empty() {
                return Err(f.bad(mi, "a wire has no member"));
            }
            let mut first: Option<usize> = None;
            for mem in &w.members {
                let (inst, pin, bit, role) = match mem {
                    WireMember::Port { name, bit } => {
                        let n = f.node((p, name.clone(), *bit));
                        if p == 0 {
                            f.leaf[n] = Some(Leaf {
                                path: HierPath::root(),
                                pin: name.clone(),
                                bit: *bit,
                                role: LeafRole::Top,
                            });
                        }
                        first = Some(join(&mut f, first, n));
                        continue;
                    }
                    WireMember::Pin { inst, pin, bit } => (*inst, pin, *bit, LeafRole::Pin),
                    WireMember::Drive { inst, pin, bit } => (*inst, pin, *bit, LeafRole::Drive),
                    WireMember::Load { inst, pin, bit } => (*inst, pin, *bit, LeafRole::Load),
                };
                let Some(i) = module.insts.get(inst as usize) else {
                    return Err(f.bad(
                        mi,
                        &format!("a wire names the instance {inst}, which is not there"),
                    ));
                };
                let n = match &i.target {
                    InstTarget::Module(c) => {
                        if role != LeafRole::Pin {
                            return Err(f.bad(
                                mi,
                                &format!(
                                    "instance `{}` of a module is a driver or a load of a wire",
                                    i.name.as_flat()
                                ),
                            ));
                        }
                        let child = f.child(p, inst, &i.name);
                        let _ = c;
                        f.node((child, pin.clone(), bit))
                    }
                    InstTarget::Cell(_) => {
                        let n = f.node((p, format!("{}\0{pin}\0{role:?}", i.name.as_flat()), bit));
                        let path = f.path(p).concat(&i.name);
                        f.leaf[n] = Some(Leaf {
                            path,
                            pin: pin.clone(),
                            bit,
                            role,
                        });
                        n
                    }
                };
                first = Some(join(&mut f, first, n));
            }
        }
        // The modules that this occurrence instantiates and that lead to a wire are entered
        // even when no wire of this module names their instance.
        for (k, i) in module.insts.iter().enumerate() {
            if let InstTarget::Module(c) = &i.target
                && f.live[c.index()]
            {
                let child = f.child(p, u32::try_from(k).unwrap_or(u32::MAX), &i.name);
                // Each occurrence is walked once, however many pin bits name it.
                if seen.insert(child) {
                    stack.push((child, c.index()));
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<Leaf>> = BTreeMap::new();
    for i in 0..f.uf.len() {
        if let Some(l) = f.leaf[i].clone() {
            let r = f.find(i);
            groups.entry(r).or_default().push(l);
        }
    }
    let mut out: Vec<Vec<Leaf>> = groups.into_values().collect();
    for g in &mut out {
        g.sort();
        g.dedup();
    }
    out.sort();
    Ok(out)
}

fn join(f: &mut Flat<'_>, first: Option<usize>, n: usize) -> usize {
    match first {
        None => n,
        Some(a) => {
            let (ra, rb) = (f.find(a), f.find(n));
            if ra != rb {
                f.uf[rb] = ra;
            }
            a
        }
    }
}

/// `EQV0352` for the first flat wire of `side` that has more than one driver.
fn one_driver(side: &str, wires: &[Vec<Leaf>]) -> Result<(), Diagnostic> {
    for w in wires {
        let drivers: Vec<String> = w
            .iter()
            .filter(|l| l.role == LeafRole::Drive)
            .map(Leaf::text)
            .collect();
        if drivers.len() > 1 {
            return Err(Diagnostic::new(
                EQV0352,
                format!(
                    "a wire of the {side} design has {} drivers: {}",
                    drivers.len(),
                    drivers.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// What a comparison found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compared {
    /// The wires of each side, which are equal.
    pub wires: usize,
    /// The leaves on them.
    pub leaves: usize,
}

/// Takes the loads of `imp` that are pins of a cell which the check leaves out
/// ([`crate::left_out`]) off the wires: an antenna diode on a pad wire is no difference. A load
/// connects nothing, so the wires stay as they are otherwise.
fn without_left_out(gold: &Model, imp: &Model, mut wires: Vec<Vec<Leaf>>) -> Vec<Vec<Leaf>> {
    if !wires.iter().flatten().any(|l| l.role == LeafRole::Load) {
        return wires;
    }
    let left = LeftOut::of(gold, imp);
    for w in &mut wires {
        w.retain(|l| l.role != LeafRole::Load || !left.has_input_cell(&l.path));
    }
    wires.retain(|w| !w.is_empty());
    wires.sort();
    wires
}

/// Compares the flat wires of `gold` and `imp`: the sets of leaves must be equal, but for the
/// loads of the cells of `imp` that the check leaves out.
///
/// # Errors
/// `EQV0351` for a model whose wires are not valid; `EQV0350` for the first wire that differs,
/// in the order of the sorted leaves, with the leaves that are missing or extra on each side.
pub fn compare(gold: &Model, imp: &Model) -> Result<Compared, Diagnostic> {
    let gw = flat_wires(gold)?;
    one_driver("gold", &gw)?;
    let iw = without_left_out(gold, imp, flat_wires(imp)?);
    one_driver("impl", &iw)?;
    let by_leaf = |side: &[Vec<Leaf>]| -> HashMap<Leaf, usize> {
        side.iter()
            .enumerate()
            .flat_map(|(k, w)| w.iter().map(move |l| (l.clone(), k)))
            .collect()
    };
    let (by_gold, by_impl) = (by_leaf(&gw), by_leaf(&iw));
    let differ = |wire: &[Leaf],
                  other_side: &[Vec<Leaf>],
                  other: &HashMap<Leaf, usize>,
                  mine_is_gold: bool| {
        let twin = wire
            .iter()
            .find_map(|l| other.get(l))
            .map(|k| &other_side[*k]);
        let (gw, iw): (&[Leaf], &[Leaf]) = match (twin, mine_is_gold) {
            (Some(t), true) => (wire, t),
            (Some(t), false) => (t, wire),
            (None, true) => (wire, &[]),
            (None, false) => (&[], wire),
        };
        let list = |a: &[Leaf], b: &[Leaf]| -> String {
            let v: Vec<String> = a
                .iter()
                .filter(|l| !b.contains(l))
                .map(Leaf::text)
                .collect();
            if v.is_empty() {
                "none".to_owned()
            } else {
                v.join(", ")
            }
        };
        let name = wire.first().map_or_else(String::new, Leaf::text);
        Diagnostic::new(
            EQV0350,
            format!(
                "the wire of `{name}` differs: gold has {} that impl has not; impl has {} that gold has not",
                list(gw, iw),
                list(iw, gw)
            ),
        )
    };
    // The first difference in the order of the sorted wires of the two sides.
    let (mut ga, mut ib) = (0, 0);
    while ga < gw.len() || ib < iw.len() {
        match (gw.get(ga), iw.get(ib)) {
            (Some(lhs), Some(rhs)) if lhs == rhs => {
                ga += 1;
                ib += 1;
            }
            (Some(lhs), Some(rhs)) if lhs < rhs => return Err(differ(lhs, &iw, &by_impl, true)),
            (Some(_) | None, Some(rhs)) => return Err(differ(rhs, &gw, &by_gold, false)),
            (Some(lhs), None) => return Err(differ(lhs, &iw, &by_impl, true)),
            (None, None) => break,
        }
    }
    Ok(Compared {
        wires: gw.len(),
        leaves: gw.iter().map(Vec::len).sum(),
    })
}
