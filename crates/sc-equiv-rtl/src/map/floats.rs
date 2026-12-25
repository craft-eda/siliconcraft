//! Nets of three-state drivers that reach a two-state type.
//!
//! A conversion to a two-state type gives 0 for a z (IEEE 1800-2023 6.11.2), so a two-state
//! variable is no copy of a net that can be z. The mapping of the conversion is the identity, and the
//! model lets the drive of a net pass through copies, so such a variable would carry the drive and
//! an output of it would be compared as a three-state one. [`check`] refuses it (`EQV0134`).
//!
//! Which nets carry a drive shows only in the whole design. The mapping records the signal of each
//! conversion ([`crate::map::expr::ExprCtx::end_drive`]); [`Body::new`] follows it, bit range by bit
//! range, through slices, concatenations, replications and extensions to the three-state drivers,
//! input ports and instance outputs behind it, and does the same for the output ports and the
//! instance inputs of the module. [`check`] then follows the ports through the hierarchy. An
//! operator ends the search: it refuses a z itself (`EQV0311`).
//!
//! Cost: for each conversion, port and connection the wiring behind it, and only in a design with a
//! three-state driver, which is mapped a second time for it.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Dir, InstTarget, Module, Op, SigId};

use crate::codes::EQV0134;

/// Where the bits of a signal can come from through wiring.
#[derive(Default)]
struct Origins {
    /// A three-state driver of the module.
    driver: bool,
    /// Input ports, by position.
    inputs: BTreeSet<usize>,
    /// Outputs of instances: the module and the name of the port.
    outputs: BTreeSet<(u32, String)>,
}

/// What [`check`] needs to know of a module.
pub(crate) struct Body {
    /// The conversions: the origins of the value, and where the conversion is.
    converted: Vec<(Origins, String)>,
    /// The origins of each output port, by name.
    outputs: BTreeMap<String, Origins>,
    /// The origins of each instance input: the module, the name of the port.
    connections: Vec<(u32, String, Origins)>,
    /// The names of the input ports, by position.
    inputs: Vec<String>,
}

impl Body {
    /// Reads the module `m`, whose nodes are those of the lowering, for the conversions
    /// `converted`.
    pub(crate) fn new(m: &Module, converted: &[(SigId, String)]) -> Body {
        let mut driver = vec![u32::MAX; m.sigs.len()];
        for (n, k) in m.nodes.iter().zip(0..) {
            if let Some(d) = driver.get_mut(n.out.index()) {
                *d = k;
            }
        }
        let inputs: Vec<_> = m.ports.iter().filter(|p| p.dir == Dir::In).collect();
        let mut from: BTreeMap<SigId, From> = BTreeMap::new();
        for (k, p) in inputs.iter().enumerate() {
            from.insert(p.sig, From::Input(k));
        }
        let mut connections = Vec::new();
        for i in &m.insts {
            let InstTarget::Module(id) = i.target else {
                continue;
            };
            for c in i.conns.iter().filter(|c| c.dir == Dir::Out) {
                from.insert(c.sig, From::Output(id.0, c.port.clone()));
            }
        }
        let search = Search { m, driver, from };
        for i in &m.insts {
            if let InstTarget::Module(id) = i.target {
                for c in i.conns.iter().filter(|c| c.dir == Dir::In) {
                    connections.push((id.0, c.port.clone(), search.origins(c.sig)));
                }
            }
        }
        Body {
            converted: converted
                .iter()
                .map(|(s, at)| (search.origins(*s), at.clone()))
                .collect(),
            outputs: m
                .ports
                .iter()
                .filter(|p| p.dir == Dir::Out)
                .map(|p| (p.name.to_string(), search.origins(p.sig)))
                .collect(),
            connections,
            inputs: inputs.iter().map(|p| p.name.to_string()).collect(),
        }
    }
}

/// A signal at the edge of a module.
enum From {
    Input(usize),
    Output(u32, String),
}

struct Search<'a> {
    m: &'a Module,
    /// The node that drives each signal.
    driver: Vec<u32>,
    from: BTreeMap<SigId, From>,
}

impl Search<'_> {
    fn width(&self, s: SigId) -> u32 {
        self.m.sigs.get(s.index()).map_or(0, |g| g.width)
    }

    fn origins(&self, s: SigId) -> Origins {
        let mut out = Origins::default();
        let mut seen: BTreeSet<(SigId, u32, u32)> = BTreeSet::new();
        // The bits `[lo, hi)` of a signal.
        let mut work = vec![(s, 0, self.width(s))];
        while let Some((s, lo, hi)) = work.pop() {
            if lo >= hi || !seen.insert((s, lo, hi)) {
                continue;
            }
            match self.from.get(&s) {
                Some(From::Input(k)) => {
                    out.inputs.insert(*k);
                    continue;
                }
                Some(From::Output(id, port)) => {
                    out.outputs.insert((*id, port.clone()));
                    continue;
                }
                None => {}
            }
            let node = self
                .driver
                .get(s.index())
                .and_then(|k| self.m.nodes.get(*k as usize));
            let Some(n) = node else { continue };
            match &n.op {
                Op::Tristate { .. } | Op::Resolve => out.driver = true,
                Op::Slice { lo: from, .. } => {
                    work.extend(n.args.first().map(|a| (*a, from + lo, from + hi)));
                }
                Op::Concat => {
                    let mut at = 0;
                    for a in n.args.iter().rev() {
                        let w = self.width(*a);
                        work.push((*a, lo.max(at) - at, hi.clamp(at, at + w) - at));
                        at += w;
                    }
                }
                Op::Repl(_) | Op::Ext { .. } => {
                    work.extend(n.args.first().map(|a| (*a, 0, self.width(*a))));
                }
                _ => {}
            }
        }
        out
    }
}

/// The ports that can carry a drive, as (module, port).
type Ports = BTreeSet<(u32, String)>;

fn floats(o: &Origins, id: u32, body: &Body, ins: &Ports, outs: &Ports) -> bool {
    o.driver
        || o.outputs.iter().any(|p| outs.contains(p))
        || o.inputs
            .iter()
            .filter_map(|k| body.inputs.get(*k))
            .any(|name| ins.contains(&(id, name.clone())))
}

/// Refuses the first conversion of a net that can be z in the design of `bodies`, by module.
///
/// # Errors
///
/// `EQV0134`.
pub(crate) fn check(bodies: &BTreeMap<u32, Body>) -> Result<(), Vec<Diagnostic>> {
    let (mut ins, mut outs) = (Ports::new(), Ports::new());
    // Each round adds a port or is the last one.
    loop {
        let before = ins.len() + outs.len();
        for (id, body) in bodies {
            for (port, o) in &body.outputs {
                if floats(o, *id, body, &ins, &outs) {
                    outs.insert((*id, port.clone()));
                }
            }
            for (callee, port, o) in &body.connections {
                if floats(o, *id, body, &ins, &outs) {
                    ins.insert((*callee, port.clone()));
                }
            }
        }
        if ins.len() + outs.len() == before {
            break;
        }
    }
    for (id, body) in bodies {
        for (o, at) in &body.converted {
            if floats(o, *id, body, &ins, &outs) {
                return Err(vec![Diagnostic::new(
                    EQV0134,
                    format!(
                        "a net of a three-state driver is converted to a two-state type at {at}: a z \
                         becomes 0 there, so the value is no copy of the net"
                    ),
                )]);
            }
        }
    }
    Ok(())
}
