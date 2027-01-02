//! Ideal networks: `set_ideal_network` and the vertices it makes ideal.
//!
//! [`Cx::ideal_network`] resolves the objects of the command to source vertices
//! ([`IdealSource`]). [`trace`] runs after [`resolve`](super::resolve), with the clock network,
//! and follows the sources through the graph:
//!
//! - A net with an ideal driver makes its load pins ideal.
//! - A combinational cell passes the state on when every input that can start a path through it
//!   is ideal, constant or unconnected and at least one is ideal (the arcs of a latch or a
//!   register are not combinational: the network stops there).
//! - `-no_propagate` limits the network to the net of the source.
//!
//! The propagation rule is our own definition (`OpenSTA` has no ideal networks); see the design
//! page `timing-graph`, section "Ideal networks". The forward pass gives an arc whose two ends
//! are ideal the delay 0 and the slew 0 (`prop::fwd`); the wire model leaves the net out
//! (`prop::wire`).

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_db::constraints::{Constraint, ObjSpec};
use craft_db::library::ArcKind as LibArcKind;

use super::clocks::{BitSet, lib_kind};
use super::query::{Obj, Want};
use super::{Cx, Resolved};
use crate::codes::{IDEAL_NET_NO_DRIVER, IDEAL_NET_PROPAGATE, IDEAL_STOPS};
use crate::delay::PackedLib;
use crate::graph::{ArcKind, Graph, NONE};
use crate::source::{Names, ObjRef, ObjectIndex};
use crate::types::VertexId;

/// How many names a folded note lists.
const NAMED: usize = 3;

/// One source of an ideal network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdealSource {
    /// The pin or port the network starts at; for a net, its driver.
    pub vertex: VertexId,
    /// The network is limited to the net of the vertex.
    pub no_propagate: bool,
}

impl Cx<'_> {
    /// `set_ideal_network`: the sources of the command go to `r.ideal`.
    pub(super) fn ideal_network(
        &mut self,
        k: &Constraint,
        r: &mut Resolved,
        no_propagate: bool,
        specs: &[ObjSpec],
    ) {
        let Some(objs) = self.object_list(
            specs,
            k.file,
            "set_ideal_network object list",
            &[&[Want::Port, Want::Pin], &[Want::Net]],
        ) else {
            return;
        };
        let mut taken: Vec<String> = Vec::new();
        let mut undriven: Vec<String> = Vec::new();
        for o in objs {
            match o {
                Obj::Src(ObjRef::Net(n)) => {
                    let name = self.src.name(ObjRef::Net(n));
                    let driver = self
                        .g()
                        .nets
                        .driver
                        .get(n as usize)
                        .copied()
                        .unwrap_or(NONE);
                    if driver == NONE {
                        undriven.push(name);
                        continue;
                    }
                    if !no_propagate {
                        taken.push(name);
                    }
                    r.ideal.push(IdealSource {
                        vertex: VertexId(driver),
                        no_propagate: true,
                    });
                }
                _ => {
                    if let Some(vertex) = self.vertex_of(o, k) {
                        r.ideal.push(IdealSource {
                            vertex,
                            no_propagate,
                        });
                    }
                }
            }
        }
        for (code, what, names) in [
            (
                IDEAL_NET_PROPAGATE,
                "without `-no_propagate`; each is taken as if the option were given",
                taken,
            ),
            (
                IDEAL_NET_NO_DRIVER,
                "with no driver, so nothing is made ideal",
                undriven,
            ),
        ] {
            if names.is_empty() {
                continue;
            }
            let first: Vec<String> = names.iter().take(NAMED).map(|n| format!("`{n}`")).collect();
            self.diags.push(
                Diagnostic::new(
                    code,
                    format!(
                        "`set_ideal_network` names {} net(s) {what}; first: {}",
                        names.len(),
                        first.join(", ")
                    ),
                )
                .at(self.loc_of(k)),
            );
        }
    }
}

/// Whether input pin `u` carries nothing that is timed: it has no fan-in arc that is enabled
/// (an unconnected pin, or one on a constant net).
fn quiet(g: &Graph, u: u32) -> bool {
    g.fanin
        .row(u as usize)
        .iter()
        .all(|a| g.arcs.disabled[a.0 as usize])
}

/// Whether the enabled arc `a` is a combinational arc of a cell that is not cut.
fn passes(g: &Graph, lib: &PackedLib, a: usize) -> bool {
    match g.arcs.kind[a] {
        ArcKind::Cell(m) => {
            !g.arcs.cut[a]
                && lib_kind(g, lib, m).is_some_and(|(k, ..)| k == LibArcKind::Combinational)
        }
        _ => false,
    }
}

/// Whether pin `to` of a cell takes the ideal state: every combinational arc into it starts at
/// an ideal or a quiet pin.
fn takes(g: &Graph, ideal: &BitSet, to: u32) -> bool {
    g.fanin.row(to as usize).iter().all(|a| {
        let ai = a.0 as usize;
        // An arc that starts a path (cut) or is not a cell arc does not carry the input.
        // Any other enabled cell arc is timed, so its input must be ideal or quiet (a
        // three-state enable arc included).
        if g.arcs.disabled[ai] || g.arcs.cut[ai] || !matches!(g.arcs.kind[ai], ArcKind::Cell(_)) {
            return true;
        }
        let u = g.arcs.from[ai];
        ideal.contains(VertexId(u)) || quiet(g, u)
    })
}

/// The ideal vertices of the sources in `res.ideal`, and the note for the pins where the
/// network stops.
#[must_use]
pub fn trace(
    g: &Graph,
    lib: &PackedLib,
    res: &Resolved,
    names: &dyn Names,
) -> (BitSet, Vec<Diagnostic>) {
    let mut ideal = BitSet::new(g.vertices());
    let mut work: Vec<u32> = Vec::new();
    let mut stops: BTreeSet<u32> = BTreeSet::new();
    for s in &res.ideal {
        ideal.insert(s.vertex);
        if s.no_propagate {
            for &a in g.fanout.row(s.vertex.0 as usize) {
                let ai = a.0 as usize;
                if !g.arcs.disabled[ai] && matches!(g.arcs.kind[ai], ArcKind::Net(_)) {
                    ideal.insert(VertexId(g.arcs.to[ai]));
                }
            }
        } else {
            work.push(s.vertex.0);
        }
    }
    // A vertex is expanded once, however many ways reach it; one that only a `-no_propagate`
    // source made ideal is expanded when a propagating walk reaches it.
    let mut expanded = BitSet::new(g.vertices());
    while let Some(v) = work.pop() {
        if expanded.contains(VertexId(v)) {
            continue;
        }
        expanded.insert(VertexId(v));
        let mut stop = g
            .fanin
            .row(v as usize)
            .iter()
            .any(|a| matches!(g.arcs.kind[a.0 as usize], ArcKind::Check(_)));
        for &a in g.fanout.row(v as usize) {
            let ai = a.0 as usize;
            if g.arcs.disabled[ai] {
                continue;
            }
            let to = g.arcs.to[ai];
            match g.arcs.kind[ai] {
                ArcKind::Net(_) => {
                    ideal.insert(VertexId(to));
                    work.push(to);
                }
                ArcKind::Cell(_) if passes(g, lib, ai) => {
                    if takes(g, &ideal, to) {
                        ideal.insert(VertexId(to));
                        work.push(to);
                    }
                }
                // A check, a clock-to-output arc or a latch arc: the network stops.
                ArcKind::Check(_) => stop = true,
                ArcKind::Cell(_) if g.arcs.cut[ai] => stop = true,
                // A timed arc that does not pass the state (a three-state enable): it neither
                // continues the network nor stops it at a sequential cell.
                ArcKind::Cell(_) => {}
            }
        }
        if stop {
            stops.insert(v);
        }
    }
    let mut diags = Vec::new();
    if !stops.is_empty() {
        let first: Vec<String> = stops
            .iter()
            .take(NAMED)
            .map(|&v| format!("`{}`", names.pin(g.vertex_src[v as usize])))
            .collect();
        diags.push(Diagnostic::new(
            IDEAL_STOPS,
            format!(
                "the ideal network stops at {} pin(s) of sequential cells; first: {}",
                stops.len(),
                first.join(", ")
            ),
        ));
    }
    (ideal, diags)
}
