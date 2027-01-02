//! The latency of the latest sink of each clock split by what made the buffers on its way
//! (`attribution` of `cts.report`), and the buffers and area of each clock by the same roles.
//!
//! A stage is the way from the input pin of a driver (a repeater, a gate, the root of a tree) to
//! the input pin of the next node on the path, as the timer times it: the cell and the wire of
//! the net it drives. It counts for the role of its driver. The roles are the stages of the
//! builder kept in the record (`cluster`, `line`, `delay`, `tune`, `root`), `gate` (a clock gate
//! and the net after it), `port` (the net of the clock port to its first node) and `unknown`
//! (a repeater of a tree that was not built, or that refinement made). The sum of the stages and
//! the start (the latency at the first pin of the path) is the latency of the sink.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use sc_ctree::record::{Obj, Role, Stage};
use sc_ctree::{ClockTreeRecord, Tree};
use schemars::JsonSchema;
use serde::Serialize;

use super::{build, node_units};

/// The roles of a report, in output order.
pub(crate) const ROLES: [&str; 8] = [
    "port", "cluster", "line", "delay", "tune", "root", "gate", "unknown",
];
const PORT: usize = 0;
const GATE: usize = 6;
const UNKNOWN: usize = 7;

/// The index in [`ROLES`] of the stage of a repeater.
fn stage_role(s: Stage) -> usize {
    match s {
        Stage::None => UNKNOWN,
        Stage::Cluster => 1,
        Stage::Line => 2,
        Stage::Delay => 3,
        Stage::Tune => 4,
        Stage::Root => 5,
    }
}

/// One role of a clock.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct RoleOut {
    /// `port`, `cluster`, `line`, `delay`, `tune`, `root`, `gate` or `unknown`.
    pub role: String,
    /// The cells of the role in the trees of the clock: repeaters, and for `gate` the clock gates.
    pub cells: u64,
    /// Their library area in um2.
    pub area_um2: f64,
    /// The stages of the role on the way to the latest sink.
    pub stages: u32,
    /// The time of those stages in ps: the cell and the wire of the net each drives.
    pub latency_ps: f64,
}

/// The latest sink of one clock and the roles of its trees.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ClockAttrOut {
    /// The clock.
    pub clock: String,
    /// The register clock pin with the largest late latency for the rising edge at the pin.
    pub latest_pin: String,
    /// Its latency in ps.
    pub latency_ps: f64,
    /// The latency at the first pin of the way (the source latency of the clock), in ps.
    pub start_ps: f64,
    /// The roles in the order `port`, `cluster`, `line`, `delay`, `tune`, `root`, `gate`,
    /// `unknown`: `start_ps` and the `latency_ps` of the roles add up to `latency_ps`.
    pub roles: Vec<RoleOut>,
}

/// The stages on a path as `(role index, latency at the pin)` from the first pin to the sink
/// (whose role is not used): the time and the count of each role and the latency at the first
/// pin.
#[must_use]
pub(crate) fn split(path: &[(usize, f64)]) -> ([f64; 8], [u32; 8], f64) {
    let mut ps = [0.0; 8];
    let mut n = [0; 8];
    for w in path.windows(2) {
        ps[w[0].0] += w[1].1 - w[0].1;
        n[w[0].0] += 1;
    }
    (ps, n, path.first().map_or(0.0, |p| p.1))
}

/// The role of the stage that node `i` of `tree` drives, or `None` for a node with no stage (a
/// sink, a Steiner point).
fn role_of(tree: &Tree, i: u32) -> Option<usize> {
    match tree.role(i) {
        Role::Root => Some(if tree.meta().parent_gate.is_some() {
            GATE
        } else {
            PORT
        }),
        Role::Buffer | Role::Inverter => Some(stage_role(tree.stage(i))),
        Role::Gate => Some(GATE),
        Role::Sink | Role::Steiner => None,
    }
}

/// The objects of the way from the root of the network to the sink `(tree, node)`, with the role
/// of the stage each drives (the sink last, with `unknown`).
pub(crate) fn path_of(rec: &ClockTreeRecord, tree: u32, node: u32) -> Vec<(Obj, usize)> {
    let mut up: Vec<(Obj, usize)> = Vec::new();
    let (mut at, mut i) = (tree, node);
    let mut guard = 0_u32;
    while let Some(t) = rec.tree(at) {
        if t.role(i) != Role::Steiner {
            up.push((t.obj(i), role_of(t, i).unwrap_or(UNKNOWN)));
        }
        guard += 1;
        if guard > 1 << 20 {
            break;
        }
        if let Some(p) = t.parent(i) {
            i = p;
            continue;
        }
        // The root of a tree below a gate: go on at the input pin of that gate.
        let Some(g) = t.meta().parent_gate else {
            break;
        };
        let Some(r) = rec.find(Obj::Pin(craft_core::id::PinId::new(g))) else {
            break;
        };
        at = r.tree;
        i = r.node;
    }
    up.reverse();
    up
}

/// The cells and area of each role.
#[derive(Default)]
struct Sums {
    cells: [u64; 8],
    area: [f64; 8],
}

/// The cells and area of each role over the trees that carry `clock`, in parallel over units of
/// nodes and summed in unit order (the sum does not depend on the threads).
fn counts(d: &craft_db::Design, trees: &[Arc<Tree>], clock: &str) -> Result<Sums, Diagnostic> {
    let mine: Vec<Arc<Tree>> = trees
        .iter()
        .filter(|t| t.meta().clocks.iter().any(|c| c == clock))
        .cloned()
        .collect();
    let units = node_units(&mine);
    let parts = craft_kernel::try_map(&units, |_, &(k, lo, hi)| {
        let t = &mine[k as usize];
        let mut sums = Sums::default();
        for i in lo..hi {
            let Some(r) = role_of(t, i).filter(|_| t.role(i) != Role::Root) else {
                continue;
            };
            sums.cells[r] += 1;
            if let Obj::Pin(p) = t.obj(i)
                && let Some((m, _, _)) = build::master_pin(d, p)
            {
                sums.area[r] += m.area_um2.unwrap_or(0.0);
            }
        }
        Ok(sums)
    })?;
    let mut total = Sums::default();
    for part in parts {
        for r in 0..8 {
            total.cells[r] += part.cells[r];
            total.area[r] += part.area[r];
        }
    }
    Ok(total)
}

/// What [`attribute`] reads of a timer: the clock network timer of `cts.report` or the full timer
/// of a served view, which give the same times.
pub(crate) trait AttrTimer {
    /// The clock of the constraints with this name.
    fn clock_named(&self, name: &str) -> Option<sc_timing::ClockId>;
    /// The vertex of an object of a tree.
    fn vertex_of(&self, obj: Obj) -> Option<sc_timing::VertexId>;
    /// The name of a vertex.
    fn vertex_text(&self, v: sc_timing::VertexId) -> String;
    /// The propagated clock at the pins of scenario 0.
    ///
    /// # Errors
    /// The errors of the timer.
    fn times_at(
        &mut self,
        pins: &[sc_timing::VertexId],
        job: &craft_kernel::Job,
    ) -> Result<Vec<Option<sc_timing::skew::PinClockTimes>>, Diagnostic>;
}

impl AttrTimer for sc_timing::skew::ClockNetworkTimer {
    fn clock_named(&self, name: &str) -> Option<sc_timing::ClockId> {
        self.clock(name)
    }
    fn vertex_of(&self, obj: Obj) -> Option<sc_timing::VertexId> {
        match obj {
            Obj::Pin(p) => self.pin_vertex(p),
            Obj::Port(p) => self.port_vertex(p),
            Obj::Point => None,
        }
    }
    fn vertex_text(&self, v: sc_timing::VertexId) -> String {
        self.name(v)
    }
    fn times_at(
        &mut self,
        pins: &[sc_timing::VertexId],
        job: &craft_kernel::Job,
    ) -> Result<Vec<Option<sc_timing::skew::PinClockTimes>>, Diagnostic> {
        self.clock_pin_times(sc_timing::Scenario(0), pins, job)
    }
}

impl AttrTimer for sc_timing::Timer {
    fn clock_named(&self, name: &str) -> Option<sc_timing::ClockId> {
        crate::timing::clocks::clock_of(self, name).ok()
    }
    fn vertex_of(&self, obj: Obj) -> Option<sc_timing::VertexId> {
        match obj {
            Obj::Pin(p) => self.pin_vertex(p),
            Obj::Port(p) => self.port_vertex(p).map(sc_timing::VertexId),
            Obj::Point => None,
        }
    }
    fn vertex_text(&self, v: sc_timing::VertexId) -> String {
        self.name(v)
    }
    fn times_at(
        &mut self,
        pins: &[sc_timing::VertexId],
        job: &craft_kernel::Job,
    ) -> Result<Vec<Option<sc_timing::skew::PinClockTimes>>, Diagnostic> {
        self.clock_pin_times(sc_timing::Scenario(0), pins, job)
    }
}

/// The attribution of every clock of the record: `sinks` are the register latencies of the
/// timer, `pins` the sink pins `(tree, vertex, node)` of the whole record.
///
/// Cost: the cells of the record once, and the clock pins of one path for each clock (the pins
/// are read in one query).
///
/// # Errors
/// The errors of the parallel map and of the timer.
pub(crate) fn attribute(
    t: &mut dyn AttrTimer,
    d: &craft_db::Design,
    rec: &ClockTreeRecord,
    pins: &[(u32, sc_timing::VertexId, u32)],
    sinks: &[sc_timing::skew::SinkLatency],
    job: &craft_kernel::Job,
) -> Result<Vec<ClockAttrOut>, Diagnostic> {
    use sc_timing::skew::SinkKind;
    use sc_timing::{El, Rf};
    let mut clocks: Vec<&str> = Vec::new();
    for t in rec.trees() {
        for c in &t.meta().clocks {
            if !clocks.contains(&c.as_str()) {
                clocks.push(c);
            }
        }
    }
    let mut out = Vec::new();
    for name in clocks {
        let Some(id) = t.clock_named(name) else {
            continue;
        };
        // The latest register sink of the clock, the first of equal ones.
        let mut best: Option<(f64, sc_timing::VertexId)> = None;
        for s in sinks {
            if s.kind != SinkKind::Register || !s.propagated || s.clock != id {
                continue;
            }
            let l = s.latency(El::Late, Rf::Rise);
            if l.is_finite() && best.is_none_or(|b| l > b.0) {
                best = Some((l, s.pin));
            }
        }
        let Some((latency, pin)) = best else {
            continue;
        };
        let Some(&(k, _, node)) = pins.iter().find(|p| p.1 == pin) else {
            continue;
        };
        let way = path_of(rec, k, node);
        let verts: Vec<Option<sc_timing::VertexId>> =
            way.iter().map(|&(o, _)| t.vertex_of(o)).collect();
        let asked: Vec<sc_timing::VertexId> = verts.iter().flatten().copied().collect();
        let read = t.times_at(&asked, job)?;
        let mut next_time = read.into_iter();
        let mut timed: Vec<(usize, f64)> = Vec::new();
        for (v, &(_, role)) in verts.iter().zip(&way) {
            let Some(pin_times) = v.and_then(|_| next_time.next()).flatten() else {
                continue;
            };
            let l = pin_times.latency[El::Late.idx()][Rf::Rise.idx()];
            if l.is_finite() {
                timed.push((role, l));
            }
        }
        let (ps, stages, start) = split(&timed);
        let sums = counts(d, rec.trees(), name)?;
        out.push(ClockAttrOut {
            clock: name.to_owned(),
            latest_pin: t.vertex_text(pin),
            latency_ps: latency + 0.0,
            start_ps: start + 0.0,
            roles: (0..8)
                .map(|r| RoleOut {
                    role: ROLES[r].to_owned(),
                    cells: sums.cells[r],
                    area_um2: sums.area[r] + 0.0,
                    stages: stages[r],
                    latency_ps: ps[r] + 0.0,
                })
                .collect(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path of five pins: the port net, two cluster stages, a delay stage and the sink.
    #[test]
    fn the_stages_of_a_path_add_up_by_role() {
        let path = [
            (PORT, 10.0),
            (1, 25.0),
            (3, 100.0),
            (1, 130.0),
            (UNKNOWN, 400.0),
        ];
        let (ps, n, start) = split(&path);
        assert_eq!(start, 10.0);
        assert_eq!(ps, [15.0, 345.0, 0.0, 30.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(n, [1, 2, 0, 1, 0, 0, 0, 0]);
        // The start and the stages are the latency of the sink.
        assert_eq!(start + ps.iter().sum::<f64>(), 400.0);
    }
}
