//! Nets without a drive that reach a two-state type.
//!
//! A conversion to a two-state type gives 0 for a z (IEEE 1800-2023 6.11.2), so a two-state
//! variable is no copy of a net that can be z or that nothing drives. The mapping of the conversion is
//! the identity, and the model lets the drive of a net pass through copies, so such a variable would
//! carry the drive and an output of it would be compared as a three-state one. [`check`] refuses
//! the conversion of a net of a three-state driver (`EQV0134`): the value of a released net is a 0
//! there, which the identity does not give. A bit of a net that nothing drives is x in the model
//! whatever reads it, so there only the missing drive has to end: [`check`] gives these bits, and
//! the mapping is done again with an operator on them.
//!
//! Which nets carry a drive shows only in the whole design. The mapping records the signal of each
//! conversion ([`crate::map::expr::ExprCtx::end_drive`]); [`Body::new`] follows it, bit range by bit
//! range, through slices, concatenations, replications and extensions to the drivers, input ports
//! and instance outputs behind it, and does the same for the output ports and the instance inputs of
//! the module. [`check`] then follows the ports through the hierarchy. An operator ends the
//! search: it refuses a z itself (`EQV0311`) and ends the drive of an undriven net.
//!
//! Cost: for each conversion, port and connection the wiring behind it, and only in a design with a
//! three-state driver or a net bit without a driver, which is mapped a second time for it, and a
//! third time where a conversion reads such a bit.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Dir, InstTarget, Module, Op, SigId};

use crate::codes::EQV0134;

/// The bits of the conversions of one body, by the number of the conversion: ranges `[lo, hi)`.
pub(crate) type Cuts = BTreeMap<u32, Vec<(u32, u32)>>;

/// Where bits of a signal can come from through wiring.
enum Origin {
    /// A three-state driver of the module.
    Driver,
    /// A net of the module that nothing drives.
    Undriven,
    /// An input port, by position.
    Input(usize),
    /// An output of an instance: the module and the name of the port.
    Output(u32, String),
}

/// The bits `[lo, hi)` of a signal and their origin.
struct Range {
    lo: u32,
    hi: u32,
    from: Origin,
}

type Origins = Vec<Range>;

/// A conversion to a two-state type.
struct Converted {
    number: u32,
    origins: Origins,
    /// Where it is.
    at: String,
}

/// What [`check`] needs to know of a module.
pub(crate) struct Body {
    converted: Vec<Converted>,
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
    pub(crate) fn new(m: &Module, converted: &[(u32, SigId, String)]) -> Body {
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
                .map(|(number, s, at)| Converted {
                    number: *number,
                    origins: search.origins(*s),
                    at: at.clone(),
                })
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
        let mut out = Vec::new();
        let mut seen: BTreeSet<(SigId, u32, u32, u32)> = BTreeSet::new();
        // The bits `[lo, hi)` of a signal, and the bits of `s` that they are. The two have the same
        // length, or the bits of `s` are all read as one (the bits of a sign extension).
        let whole = (0, self.width(s));
        let mut work = vec![(s, whole, whole)];
        while let Some((s, (lo, hi), at)) = work.pop() {
            if lo >= hi || !seen.insert((s, lo, hi, at.0)) {
                continue;
            }
            // The bits `[from, to)` of those of `at`, for the bits `[lo + from, lo + to)`.
            let of = |from: u32, to: u32| {
                if at.1 - at.0 == hi - lo {
                    (at.0 + from, at.0 + to)
                } else {
                    at
                }
            };
            let mut found = |from| {
                out.push(Range {
                    lo: at.0,
                    hi: at.1,
                    from,
                });
            };
            match self.from.get(&s) {
                Some(From::Input(k)) => {
                    found(Origin::Input(*k));
                    continue;
                }
                Some(From::Output(id, port)) => {
                    found(Origin::Output(*id, port.clone()));
                    continue;
                }
                None => {}
            }
            let node = self
                .driver
                .get(s.index())
                .and_then(|k| self.m.nodes.get(*k as usize));
            let Some(n) = node else { continue };
            let arg = n.args.first().copied();
            match &n.op {
                Op::Tristate { .. } | Op::Resolve => found(Origin::Driver),
                Op::Undriven => found(Origin::Undriven),
                Op::Slice { lo: from, .. } => {
                    work.extend(arg.map(|a| (a, (from + lo, from + hi), at)));
                }
                Op::Concat => {
                    let mut low = 0;
                    for a in n.args.iter().rev() {
                        let w = self.width(*a);
                        let (from, to) = (lo.max(low), hi.min(low + w));
                        if from < to {
                            work.push((*a, (from - low, to - low), of(from - lo, to - lo)));
                        }
                        low += w;
                    }
                }
                Op::Repl(_) => {
                    let w = arg.map_or(0, |a| self.width(a)).max(1);
                    let mut from = lo;
                    while from < hi {
                        let copy = from / w * w;
                        let to = hi.min(copy + w);
                        let bits = (from - copy, to - copy);
                        work.extend(arg.map(|a| (a, bits, of(from - lo, to - lo))));
                        from = to;
                    }
                }
                Op::Ext { signed, .. } => {
                    let w = arg.map_or(0, |a| self.width(a));
                    let end = hi.min(w);
                    if lo < end {
                        work.extend(arg.map(|a| (a, (lo, end), of(0, end - lo))));
                    }
                    let from = lo.max(w);
                    if *signed && w > 0 && from < hi {
                        work.extend(arg.map(|a| (a, (w - 1, w), of(from - lo, hi - lo))));
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// The ports that can carry a drive, as (module, port).
type Ports = BTreeSet<(u32, String)>;

/// What a net can carry.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The drive of a three-state driver.
    ThreeState,
    /// The missing drive of a net without a driver.
    Undriven,
}

/// The ports that can carry the drive of one kind, inputs and outputs.
struct Carriers {
    kind: Kind,
    inputs: Ports,
    outputs: Ports,
}

impl Carriers {
    fn new(kind: Kind, bodies: &BTreeMap<u32, Body>) -> Carriers {
        let mut c = Carriers {
            kind,
            inputs: Ports::new(),
            outputs: Ports::new(),
        };
        // Each round adds a port or is the last one.
        loop {
            let before = c.inputs.len() + c.outputs.len();
            for (id, body) in bodies {
                for (port, o) in &body.outputs {
                    if o.iter().any(|r| c.reaches(&r.from, *id, body)) {
                        c.outputs.insert((*id, port.clone()));
                    }
                }
                for (callee, port, o) in &body.connections {
                    if o.iter().any(|r| c.reaches(&r.from, *id, body)) {
                        c.inputs.insert((*callee, port.clone()));
                    }
                }
            }
            if c.inputs.len() + c.outputs.len() == before {
                return c;
            }
        }
    }

    /// Whether bits with the origin `o` in the module `id` can carry the drive.
    fn reaches(&self, o: &Origin, id: u32, body: &Body) -> bool {
        match o {
            Origin::Driver => self.kind == Kind::ThreeState,
            Origin::Undriven => self.kind == Kind::Undriven,
            Origin::Output(callee, port) => self.outputs.contains(&(*callee, port.clone())),
            Origin::Input(k) => body
                .inputs
                .get(*k)
                .is_some_and(|name| self.inputs.contains(&(id, name.clone()))),
        }
    }
}

/// Refuses the first conversion of a net that can be z in the design of `bodies`, by module, and
/// gives the bits of the conversions that can come from a net without a driver.
///
/// # Errors
///
/// `EQV0134`.
pub(crate) fn check(bodies: &BTreeMap<u32, Body>) -> Result<BTreeMap<u32, Cuts>, Vec<Diagnostic>> {
    let z = Carriers::new(Kind::ThreeState, bodies);
    for (id, body) in bodies {
        for c in &body.converted {
            if c.origins.iter().any(|r| z.reaches(&r.from, *id, body)) {
                return Err(vec![Diagnostic::new(
                    EQV0134,
                    format!(
                        "a net of a three-state driver is converted to a two-state type at {}: a z \
                         becomes 0 there, so the value is no copy of the net",
                        c.at
                    ),
                )]);
            }
        }
    }
    let none = Carriers::new(Kind::Undriven, bodies);
    let mut cuts = BTreeMap::new();
    for (id, body) in bodies {
        let mut of_body = Cuts::new();
        for c in &body.converted {
            let read = c.origins.iter();
            let mut bits: Vec<(u32, u32)> = read
                .filter(|r| none.reaches(&r.from, *id, body))
                .map(|r| (r.lo, r.hi))
                .collect();
            if bits.is_empty() {
                continue;
            }
            bits.sort_unstable();
            let mut joined: Vec<(u32, u32)> = Vec::with_capacity(bits.len());
            for (lo, hi) in bits {
                match joined.last_mut() {
                    Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
                    _ => joined.push((lo, hi)),
                }
            }
            of_body.insert(c.number, joined);
        }
        if !of_body.is_empty() {
            cuts.insert(*id, of_body);
        }
    }
    Ok(cuts)
}
