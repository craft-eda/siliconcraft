//! Conversion between AIGs and Bit IR modules.
//!
//! A module becomes an AIG when it holds only inputs, outputs, `and` and `xor` nodes. An AIG
//! becomes a module when it has no latch and no property. Ports are named by symbols
//! `name[bit]`; the cut points and the job sidecar that carry sequential designs are not part
//! of this conversion.

use std::collections::{HashMap, HashSet};

use sc_api::diag::Diagnostic;

use crate::codes::{BIT0302, BIT0303};
use crate::ids::{BModuleId, BStrId, NodeId};
use crate::ir::BitIr;
use crate::kind::{BitPortDir, NodeKind};
use crate::lit::Lit;
use sc_aiger::{Aig, AigAnd, SymKind, Symbol};

pub(super) fn not_convertible(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(BIT0302, msg)
}

/// The symbol text of a port bit.
fn port_symbol(name: &str, bit: u32) -> Result<String, Diagnostic> {
    if name.is_empty() || name.contains('\n') {
        return Err(not_convertible(format!(
            "port name {name:?} cannot be a symbol: it is empty or has a line feed"
        )));
    }
    Ok(format!("{name}[{bit}]"))
}

/// The port name and bit of a symbol. A symbol `name[bit]` with a canonical decimal bit gives
/// that name and bit; any other symbol is a name of bit 0.
fn parse_port(sym: &str) -> (String, u32) {
    if let Some(inner) = sym.strip_suffix(']')
        && let Some(open) = inner.rfind('[')
        && open > 0
    {
        let digits = &inner[open + 1..];
        let canonical = !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && (digits.len() == 1 || !digits.starts_with('0'));
        if canonical && let Ok(bit) = digits.parse::<u32>() {
            return (inner[..open].to_owned(), bit);
        }
    }
    (sym.to_owned(), 0)
}

/// Builds the AND gates of a module while it walks the logic of the outputs.
pub(super) struct Export<'a> {
    pub(super) ir: &'a BitIr,
    pub(super) m: BModuleId,
    /// The AIG literal of each node reached so far.
    pub(super) lit_of: HashMap<u32, u32>,
    pub(super) ands: Vec<AigAnd>,
    pub(super) next_var: u32,
}

impl Export<'_> {
    fn new_and(&mut self, rhs0: u32, rhs1: u32) -> u32 {
        let lhs = 2 * self.next_var;
        self.next_var += 1;
        self.ands.push(AigAnd { lhs, rhs0, rhs1 });
        lhs
    }

    /// The AIG literal of an IR literal whose node is already done.
    fn done(&self, l: Lit) -> Option<u32> {
        if l.node().raw() == 0 {
            return Some(l.raw() & 1);
        }
        self.lit_of.get(&l.node().raw()).map(|&x| x ^ (l.raw() & 1))
    }

    /// Walks the fanin cone of `root` with an explicit stack, children first, and returns the
    /// AIG literal of `root`.
    pub(super) fn export(&mut self, root: Lit) -> Result<u32, Diagnostic> {
        let mut stack: Vec<NodeId> = Vec::new();
        let mut open: HashSet<u32> = HashSet::new();
        if self.done(root).is_none() {
            stack.push(root.node());
            open.insert(root.node().raw());
        }
        while let Some(&n) = stack.last() {
            let fanins = self.ir.fanins(n);
            let mut pending = None;
            for f in fanins {
                if self.done(f).is_some() {
                    continue;
                }
                let node = f.node();
                if node.raw() >= self.ir.node_count()
                    || !self.ir.is_alive(node)
                    || self.ir.node_module(node) != Some(self.m)
                    || !matches!(self.ir.node_kind(node), NodeKind::And | NodeKind::Xor)
                {
                    return Err(not_convertible(format!(
                        "{n} reads {node}, which is not logic of the module"
                    )));
                }
                if open.contains(&node.raw()) {
                    return Err(not_convertible(format!(
                        "{node} is in a loop through logic"
                    )));
                }
                pending = Some(node);
                break;
            }
            if let Some(node) = pending {
                open.insert(node.raw());
                stack.push(node);
                continue;
            }
            let [a, b] = fanins;
            let (la, lb) = (self.done(a), self.done(b));
            let (Some(la), Some(lb)) = (la, lb) else {
                return Err(not_convertible(format!(
                    "{n} has an operand that is not done"
                )));
            };
            let lit = if self.ir.node_kind(n) == NodeKind::Xor {
                // a ^ b = !(!(a & !b) & !(!a & b))
                let t1 = self.new_and(la, lb ^ 1);
                let t2 = self.new_and(la ^ 1, lb);
                self.new_and(t1 ^ 1, t2 ^ 1) ^ 1
            } else {
                self.new_and(la, lb)
            };
            self.lit_of.insert(n.raw(), lit);
            open.remove(&n.raw());
            stack.pop();
        }
        self.done(root)
            .ok_or_else(|| not_convertible("an output reads a node that is not logic"))
    }
}

/// A module as an AIG in binary order.
///
/// The module holds only inputs, outputs, `and` and `xor` nodes. Inputs and outputs keep their
/// port order and get the symbols `name[bit]`. An `xor(a, b)` becomes
/// `!(!(a & !b) & !(!a & b))`. Logic that no output reads is not exported.
///
/// # Errors
/// `BIT0302` for a module that does not exist, a node, cell, instance or tri-state port of
/// another kind, a port name that cannot be a symbol, or a loop through logic.
pub fn module_to_aig(ir: &BitIr, m: BModuleId) -> Result<Aig, Diagnostic> {
    if !ir.modules().contains(&m) {
        return Err(not_convertible(format!("{m} is not a live module")));
    }
    if !ir.cells_of(m).is_empty() || !ir.insts_of(m).is_empty() || !ir.tris_of(m).is_empty() {
        return Err(not_convertible(format!(
            "{m} has a cell, an instance or a tri-state port; only inputs, outputs, and and xor convert"
        )));
    }
    if let Some(n) = ir.nodes_of(m).into_iter().find(|&n| {
        !matches!(
            ir.node_kind(n),
            NodeKind::Input | NodeKind::And | NodeKind::Xor
        )
    }) {
        return Err(not_convertible(format!(
            "{n} is a {:?} node; only inputs, and and xor convert",
            ir.node_kind(n)
        )));
    }
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    for p in ir.ports_of(m) {
        let name = ir.str(BStrId::new(*ir.ports.name.get(p.raw())));
        let bit = *ir.ports.bit.get(p.raw());
        let driver = Lit::from_raw(*ir.ports.driver.get(p.raw()));
        match ir.ports.dir.get(p.raw()) {
            BitPortDir::In => ins.push((name, bit, driver)),
            BitPortDir::Out => outs.push((name, bit, driver)),
            BitPortDir::TriOut => {
                return Err(not_convertible(format!("{p} is a tri-state port")));
            }
            // `ports_of` leaves out the inout ports: a wire is no input or output of the AIG.
            BitPortDir::Inout => {}
        }
    }
    let mut e = Export {
        ir,
        m,
        lit_of: HashMap::new(),
        ands: Vec::new(),
        next_var: 1,
    };
    let mut aig = Aig::default();
    for (k, &(name, bit, driver)) in ins.iter().enumerate() {
        let lit = 2 * e.next_var;
        e.next_var += 1;
        e.lit_of.insert(driver.node().raw(), lit);
        aig.inputs.push(lit);
        aig.symbols.push(Symbol {
            kind: SymKind::Input,
            pos: u32::try_from(k).unwrap_or(u32::MAX),
            name: port_symbol(name, bit)?,
        });
    }
    for (k, &(name, bit, driver)) in outs.iter().enumerate() {
        let lit = e.export(driver)?;
        aig.outputs.push(lit);
        aig.symbols.push(Symbol {
            kind: SymKind::Output,
            pos: u32::try_from(k).unwrap_or(u32::MAX),
            name: port_symbol(name, bit)?,
        });
    }
    aig.max_var = e.next_var - 1;
    aig.ands = e.ands;
    Ok(aig.reencode())
}

/// A port to add: name, bit and position in the AIG.
type PortPlan = (String, u32, usize);

/// The ports of one kind in the order they are added.
///
/// A symbol gives the name and bit; a position without a symbol gets `<prefix><k>`, with `_`
/// added until the name is not one of a symbol of the same kind. The ports keep their
/// positions when the bits of every name ascend in that order, which is what the builder
/// needs. Otherwise they are sorted by the smallest position of the name, then the bit.
/// Returns the plan and the number of ports named by position.
fn plan_ports(
    kind: SymKind,
    count: usize,
    prefix: &str,
    symbols: &HashMap<(SymKind, u32), &str>,
) -> Result<(Vec<PortPlan>, u32), Diagnostic> {
    let at = |k: usize| symbols.get(&(kind, u32::try_from(k).unwrap_or(u32::MAX)));
    let mut used: HashSet<(String, u32)> = HashSet::new();
    let mut plan: Vec<Option<PortPlan>> = (0..count)
        .map(|k| {
            at(k).map(|sym| {
                let (n, b) = parse_port(sym);
                used.insert((n.clone(), b));
                (n, b, k)
            })
        })
        .collect();
    let mut unnamed = 0;
    for (k, slot) in plan.iter_mut().enumerate() {
        if slot.is_none() {
            unnamed += 1;
            let mut name = format!("{prefix}{k}");
            while used.contains(&(name.clone(), 0)) {
                name.push('_');
            }
            used.insert((name.clone(), 0));
            *slot = Some((name, 0, k));
        }
    }
    let mut plan: Vec<PortPlan> = plan.into_iter().flatten().collect();
    let mut sorted: Vec<&PortPlan> = plan.iter().collect();
    sorted.sort_by(|x, y| (&x.0, x.1).cmp(&(&y.0, y.1)));
    if let Some(w) = sorted
        .windows(2)
        .find(|w| w[0].0 == w[1].0 && w[0].1 == w[1].1)
    {
        let what = if kind == SymKind::Input {
            "input"
        } else {
            "output"
        };
        return Err(not_convertible(format!(
            "two {what}s (positions {} and {}) are named {}[{}]",
            w[0].2, w[1].2, w[0].0, w[0].1
        ))
        .with_payload(serde_json::json!({
            "kind": what,
            "name": w[0].0,
            "bit": w[0].1,
            "positions": [w[0].2, w[1].2],
        })));
    }
    let mut last: HashMap<&str, u32> = HashMap::new();
    let ascending = plan.iter().all(|(n, b, _)| {
        let ok = last.get(n.as_str()).is_none_or(|&l| *b > l);
        last.insert(n, *b);
        ok
    });
    if !ascending {
        let mut first: HashMap<String, usize> = HashMap::new();
        for (n, _, k) in &plan {
            first.entry(n.clone()).or_insert(*k);
        }
        plan.sort_by_key(|(n, b, _)| (first[n], *b));
    }
    Ok((plan, unnamed))
}

/// The AIG defines each variable once, by an even non-zero literal, and every variable that a
/// literal uses is 0 or defined by an input or an AND.
fn check_defined(aig: &Aig) -> Result<(), Diagnostic> {
    let mut defined: HashSet<u32> = HashSet::new();
    let defs = aig
        .inputs
        .iter()
        .map(|&x| ("input", x))
        .chain(aig.ands.iter().map(|g| ("AND", g.lhs)));
    for (what, x) in defs {
        if x & 1 == 1 || x == 0 {
            return Err(not_convertible(format!(
                "{what} literal {x} is not even and non-zero"
            )));
        }
        if !defined.insert(x >> 1) {
            return Err(not_convertible(format!(
                "variable {} is defined twice (by {what} literal {x} and another definition)",
                x >> 1
            )));
        }
    }
    let uses = aig
        .outputs
        .iter()
        .copied()
        .chain(aig.ands.iter().flat_map(|g| [g.rhs0, g.rhs1]));
    for x in uses {
        if x >> 1 != 0 && !defined.contains(&(x >> 1)) {
            return Err(not_convertible(format!(
                "literal {x} uses variable {}, which no input or AND defines",
                x >> 1
            )));
        }
    }
    Ok(())
}

/// An AIG as a module of `ir` named `name`.
///
/// Each AND becomes an `and` node. Ports are named from the symbols (`name[bit]`, or a plain
/// name of bit 0). An input or output without a symbol is named `i<k>` or `o<k>` after its
/// position, with `_` added if a symbol already has that name, and one `BIT0303` note counts
/// them. The ports keep the order of the AIG when the bits of every name ascend in that order,
/// as the builder needs; otherwise they are sorted by the smallest position of the name, then
/// the bit. The AIG may be in any order; it must have no latch, bad state, constraint, justice
/// or fairness item.
///
/// # Errors
/// `BIT0302` for an AIG with a latch or a property, with two inputs or two outputs of one name
/// and bit, with a literal whose variable no input or AND defines, with a variable defined twice or by
/// an odd or zero literal, or with a cycle among the ANDs. Nothing is added to `ir` for any of these. The builder's own errors, such as the
/// node limit, pass through.
pub fn aig_to_module(
    aig: &Aig,
    ir: &mut BitIr,
    name: &str,
) -> Result<(BModuleId, Vec<Diagnostic>), Diagnostic> {
    if !aig.latches.is_empty()
        || !aig.bad.is_empty()
        || !aig.constraints.is_empty()
        || !aig.justice.is_empty()
        || !aig.fairness.is_empty()
    {
        return Err(not_convertible(
            "the AIG has a latch, bad state, constraint, justice or fairness item; only combinational AIGs convert",
        ));
    }
    let symbols: HashMap<(SymKind, u32), &str> = aig
        .symbols
        .iter()
        .map(|s| ((s.kind, s.pos), s.name.as_str()))
        .collect();
    let (ins, unnamed_in) = plan_ports(SymKind::Input, aig.inputs.len(), "i", &symbols)?;
    let (outs, unnamed_out) = plan_ports(SymKind::Output, aig.outputs.len(), "o", &symbols)?;
    check_defined(aig)?;
    let reordered;
    let a = if aig.is_binary_order() {
        aig
    } else {
        reordered = aig.reencode();
        if !reordered.is_binary_order() {
            return Err(not_convertible(
                "the ANDs of the AIG are in a cycle, so they have no order",
            ));
        }
        &reordered
    };
    let mut lits = vec![Lit::FALSE; 1 + a.inputs.len() + a.ands.len()];
    // `check_defined` and the binary-order test above make every variable of a used literal 0,
    // an input (`1..=I`) or an AND (`I+1..=I+A`), so the index is inside `lits`.
    let resolve = |lits: &[Lit], x: u32| Lit::from_raw(lits[(x >> 1) as usize].raw() ^ (x & 1));
    let m = ir.add_module(name);
    for (n, bit, pos) in &ins {
        lits[pos + 1] = ir.add_input(m, n, *bit)?;
    }
    let first = a.inputs.len() + 1;
    for (k, g) in a.ands.iter().enumerate() {
        let (x, y) = (resolve(&lits, g.rhs0), resolve(&lits, g.rhs1));
        lits[first + k] = ir.and(m, x, y, None)?;
    }
    for (n, bit, pos) in &outs {
        let driver = resolve(&lits, a.outputs[*pos]);
        ir.add_output(m, n, *bit, driver)?;
    }
    let mut notes = Vec::new();
    if unnamed_in + unnamed_out > 0 {
        notes.push(
            Diagnostic::new(
                BIT0303,
                format!(
                    "{unnamed_in} inputs and {unnamed_out} outputs have no symbol and are named by position"
                ),
            )
            .with_payload(serde_json::json!({"inputs": unnamed_in, "outputs": unnamed_out})),
        );
    }
    Ok((m, notes))
}
