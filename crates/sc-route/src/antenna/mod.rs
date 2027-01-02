//! Antenna repair with jumpers: a short piece of a wire near a violating gate is replaced by a
//! hop to the routing layer above, so the gate sees less metal while its layer is etched. No
//! cell moves and no net is rerouted. The method and its evidence are on the design page
//! `design/routing/antenna-repair.md`.
//!
//! - [`model`]: the geometry of one net (wires, vias, pins) and the cut of a wire by a hop.
//! - [`plan`]: the plan of one net: the violating gates, the position of each hop found with
//!   the ratio model of `sc_drc::antenna` and tested with the rule queries of `sc_drc`.
//! - this module: the technology of the repair, the rounds over the nets and the result.
//!
//! Work: the nets with a violation are planned in parallel (`try_map_costed`, cost = shapes of
//! the net), each against the same read-only [`Store`]. The plans are then taken one by one in
//! net order: a plan whose footprint (its shapes grown by one halo) meets the footprint of a
//! plan taken in this round waits for the next round, which plans it again against the store
//! with the hops taken. The first plan with a hop of a round is always taken, so every round
//! takes one plan at least. The result is the same at any thread count: a plan is a function of
//! the net and the store, and the order of taking is the order of the nets. Serial parts: the
//! taking of the plans and the edit of the store, sized by the hops (edit-sized). Peak memory
//! beyond the store: per running task one net (its wires, vias and pins), the elements and
//! adjacency of its search and one local engine of a window around a hop.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Point, Rect};
use craft_kernel::{Job, try_map_costed};
use rstar::{AABB, RTree, RTreeObject};
use sc_drc::antenna::net::Row;
use sc_drc::antenna::{AntennaTech, Kind};
use sc_drc::shape::{Class, Owner};
use sc_drc::{Shape, Store, Tech};

pub mod model;
pub mod plan;

pub use model::{NewVia, NewWire, Wire};
pub use plan::{NetPlan, PlanEnv};

/// Why a gate keeps its violation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reason {
    /// The layer is the top routing layer: there is no layer to hop to.
    NoHigherLayer,
    /// The library has no via between the layer and the one above.
    NoVia,
    /// The partial net of the gate has no wire on the layer that a hop can replace (the metal
    /// is pin metal, special wiring, fixed wiring, a wire that is too short or not a path).
    NoWire,
    /// The partial net is over its limit even when its nearest wire is cut off.
    OverLimit,
    /// A hop would put a violation on the layer above (or another gate).
    HopViolates,
    /// Every position tried breaks a design rule.
    NoLegalPlace,
    /// The violation is on a cut layer, which a hop does not reduce.
    CutLayer,
    /// The hop would run against the direction of a layer above that has rules for wires
    /// against its direction (or takes rectangles only).
    WrongWay,
}

impl Reason {
    /// Every reason, in report order.
    pub const ALL: [Reason; 8] = [
        Reason::NoHigherLayer,
        Reason::NoVia,
        Reason::NoWire,
        Reason::OverLimit,
        Reason::HopViolates,
        Reason::NoLegalPlace,
        Reason::CutLayer,
        Reason::WrongWay,
    ];

    /// The name of the reason in files and messages.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Reason::NoHigherLayer => "no_higher_layer",
            Reason::NoVia => "no_via",
            Reason::NoWire => "no_wire",
            Reason::OverLimit => "over_limit",
            Reason::HopViolates => "hop_violates",
            Reason::NoLegalPlace => "no_legal_place",
            Reason::CutLayer => "cut_layer",
            Reason::WrongWay => "wrong_way",
        }
    }

    /// The position of the reason in [`Reason::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        Reason::ALL.iter().position(|r| *r == self).unwrap_or(0)
    }
}

/// The via a hop uses between a layer and the routing layer above it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HopVia {
    /// The index of the via in the library.
    pub lib: u32,
    /// The lower routing layer.
    pub bottom: u16,
    /// The upper routing layer.
    pub top: u16,
    /// The rectangles about the origin, by library layer.
    pub shapes: Vec<(u16, Rect)>,
}

/// The geometry of a routing layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerGeom {
    /// True for a layer whose preferred direction is along x.
    pub horizontal: bool,
    /// The default wire width.
    pub width: Dbu,
}

/// The technology of the repair: the antenna rules (the only source of ratios and limits), the
/// design rules (legality of a hop), the layers and the via of each layer pair.
pub struct RepairTech<'a> {
    /// The antenna rules.
    pub antenna: &'a AntennaTech,
    /// The design rules.
    pub drc: &'a Tech,
    /// Per library layer: the geometry of a routing layer, `None` for another layer.
    pub layers: Vec<Option<LayerGeom>>,
    /// Per library layer: the via to the routing layer above, when there is one.
    pub hops: Vec<Option<HopVia>>,
}

impl RepairTech<'_> {
    /// The routing layer above library layer `lib` in the antenna stack.
    #[must_use]
    pub fn above(&self, lib: u16) -> Option<u16> {
        let p = self.antenna.pos(lib)?;
        self.antenna.stack[p + 1..]
            .iter()
            .find(|s| !s.cut)
            .map(|s| s.lib)
    }
}

/// The geometry of the nets: one net at a time, into a buffer that a task reuses.
pub trait Source: Sync {
    /// The number of net rows.
    fn count(&self) -> usize;
    /// The cost of net `n`, the key of the split into tasks.
    fn cost(&self, n: usize) -> u32;
    /// Fills `buf` with the wires, vias and pins of net `n`; `buf` is empty on entry.
    fn load<'a>(&'a self, n: usize, buf: &mut model::NetBuf<'a>);
}

/// One gate that keeps a violation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Left {
    /// The net row.
    pub net: u32,
    /// The library layer of the violating row.
    pub layer: u16,
    /// The oxide model.
    pub oxide: u8,
    /// The instance row of the gate.
    pub inst: u32,
    /// The index of the pin in its master.
    pub pin: u16,
    /// Why.
    pub reason: Reason,
}

/// What the repair did to one net.
#[derive(Clone, Debug, Default)]
pub struct NetResult {
    /// The net row.
    pub net: u32,
    /// The rows with a violation before.
    pub before: Vec<Row>,
    /// The rows with a violation after.
    pub after: Vec<Row>,
    /// The hops, in the order they were made.
    pub hops: Vec<model::HopRecord>,
    /// The wire rows removed, ascending.
    pub removed: Vec<u32>,
    /// The shapes of those wires, in the same order.
    pub removed_shapes: Vec<(u16, Rect)>,
    /// The wires that replace them, and the hops.
    pub wires: Vec<NewWire>,
    /// The vias added.
    pub vias: Vec<NewVia>,
    /// The vias of the hops, those the net had already included: the ends of the hop wires.
    pub hop_vias: Vec<NewVia>,
    /// The gates that keep a violation, with the reason.
    pub left: Vec<Left>,
    /// The length of the centre lines of the hop wires, in DBU: the wire moved from the
    /// layer of the violation to the layer above (the wire of the net is as long as before).
    pub hop_length: u64,
}

/// The result of a repair: the nets that were planned, in net order.
#[derive(Debug, Default)]
pub struct Outcome {
    /// One entry per net with a violation before.
    pub nets: Vec<NetResult>,
    /// The rounds of planning and taking it needed.
    pub rounds: u32,
}

/// What a hop may conflict with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Conflicts {
    /// A hop adds no violation of any rule: the result is legal as it is.
    #[default]
    Refuse,
    /// When no legal hop is left for a gate, a hop may conflict with the routed wiring of other
    /// nets (never with supply wiring, pins, obstructions or a hop of this run), and the rules
    /// between the hop and that wiring may be broken. The result is legal only after the nets
    /// in the way are moved, which is the job of the ECO route that holds the hops
    /// ([`Outcome::held`]).
    Wiring,
}

/// The choices of a repair.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options<'a> {
    /// What a hop may conflict with.
    pub conflicts: Conflicts,
    /// The nets (rows, ascending, no repeats) that take no hop that conflicts with other wiring.
    pub avoid: &'a [u32],
    /// The hops of the rounds before that are still held (see [`join_held`]): a hop against
    /// other wiring never conflicts with their metal, as with the hops of the run itself.
    pub carried: &'a [HeldHops],
}

/// The shapes of the hops taken in a run, and those carried from the rounds before, by layer: a
/// later hop never conflicts with a shape that lies inside one of them (a wire written back in
/// pieces is still held).
#[derive(Default)]
pub struct HeldSet {
    by_layer: std::collections::BTreeMap<u16, RTree<Foot>>,
}

impl HeldSet {
    /// The shapes `shapes` (layer and rectangle) added.
    pub(crate) fn add(&mut self, shapes: impl IntoIterator<Item = (u16, Rect)>) {
        for (l, r) in shapes {
            self.by_layer.entry(l).or_default().insert(Foot(r));
        }
    }

    /// True when `r` on layer `l` lies inside a held shape of the layer.
    pub(crate) fn holds(&self, l: u16, r: Rect) -> bool {
        self.by_layer.get(&l).is_some_and(|t| {
            t.locate_in_envelope_intersecting(Foot(r).envelope())
                .any(|f| {
                    f.0.lo.x <= r.lo.x
                        && f.0.lo.y <= r.lo.y
                        && f.0.hi.x >= r.hi.x
                        && f.0.hi.y >= r.hi.y
                })
        })
    }
}

/// The metal of the hops of one net: what the ECO route keeps while it moves the wiring around.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldHops {
    /// The net row.
    pub net: u32,
    /// The wires of the hops (with the pieces a later hop left of them), on the layers above.
    pub wires: Vec<NewWire>,
    /// The vias of the hops, the ones the net had before included.
    pub vias: Vec<NewVia>,
}

impl HeldHops {
    /// The shapes of the held metal by library layer: the hop wires and every shape of the vias.
    #[must_use]
    pub fn shapes(&self) -> Vec<(u16, Rect)> {
        let mut v: Vec<(u16, Rect)> = self.wires.iter().map(|w| (w.layer, w.rect)).collect();
        for via in &self.vias {
            v.extend(via.shapes.iter().copied());
        }
        v
    }
}

/// True when the closed rectangles `a` and `b` meet.
fn touch(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

/// The metal to hold in a round: the hops `carried` from the rounds kept before and the hops
/// `new` of this round, each by net ascending with one entry per net, joined in net order. A net
/// with both holds the union (metal that both have is held once), except for the wires of the
/// earlier hops that a new via touches on its layer: the new hop may have cut such a wire, so it
/// is not held, nor is a via at its ends that no other held wire of the earlier hops ends at.
#[must_use]
pub fn join_held(carried: &[HeldHops], new: Vec<HeldHops>) -> Vec<HeldHops> {
    let mut by_net: std::collections::BTreeMap<u32, HeldHops> =
        carried.iter().map(|h| (h.net, h.clone())).collect();
    for mut n in new {
        if let Some(o) = by_net.remove(&n.net) {
            let cut = |w: &NewWire| {
                n.vias
                    .iter()
                    .filter(|v| !o.vias.contains(v))
                    .flat_map(|v| v.shapes.iter())
                    .any(|&(l, r)| w.layer == l && touch(w.rect, r))
            };
            let (gone, kept): (Vec<NewWire>, Vec<NewWire>) =
                o.wires.iter().copied().partition(|w| cut(w));
            let ends = |ws: &[NewWire], at: Point| ws.iter().any(|w| w.a == at || w.b == at);
            let vias: Vec<NewVia> = o
                .vias
                .iter()
                .filter(|v| !n.vias.contains(v) && (!ends(&gone, v.at) || ends(&kept, v.at)))
                .cloned()
                .collect();
            let wires: Vec<NewWire> = kept.into_iter().filter(|w| !n.wires.contains(w)).collect();
            n.wires.extend(wires);
            n.vias.extend(vias);
        }
        by_net.insert(n.net, n);
    }
    by_net.into_values().collect()
}

impl NetResult {
    /// The metal of the hops of the net, `None` when it has none.
    #[must_use]
    pub fn held(&self) -> Option<HeldHops> {
        if self.hops.is_empty() {
            return None;
        }
        Some(HeldHops {
            net: self.net,
            wires: self.wires.iter().filter(|w| w.hop).copied().collect(),
            vias: self.hop_vias.clone(),
        })
    }
}

impl Outcome {
    /// The held hops of every net that got one, in net order.
    #[must_use]
    pub fn held(&self) -> Vec<HeldHops> {
        self.nets.iter().filter_map(NetResult::held).collect()
    }
}

/// The footprint of a plan in the tree of the taken ones.
struct Foot(Rect);

impl RTreeObject for Foot {
    type Envelope = AABB<[i64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners(
            [i64::from(self.0.lo.x), i64::from(self.0.lo.y)],
            [i64::from(self.0.hi.x), i64::from(self.0.hi.y)],
        )
    }
}

fn meets(a: Rect, b: Rect) -> bool {
    a.lo.x < b.hi.x && b.lo.x < a.hi.x && a.lo.y < b.hi.y && b.lo.y < a.hi.y
}

/// The rectangle `r` grown by `by` on every side.
pub(crate) fn grown(r: Rect, by: Dbu) -> Rect {
    Rect {
        lo: Point {
            x: r.lo.x.saturating_sub(by),
            y: r.lo.y.saturating_sub(by),
        },
        hi: Point {
            x: r.hi.x.saturating_add(by),
            y: r.hi.y.saturating_add(by),
        },
    }
}

/// The shapes of a plan: what it removes and what it adds, as the store holds them.
fn shapes_of(net: u32, r: &NetResult) -> (Vec<Shape>, Vec<Shape>) {
    let owner = Owner::Net(net);
    let mk = |layer: u16, rect: Rect| Shape {
        layer,
        owner,
        rect,
        class: Class::Routed,
        mask: None,
    };
    let remove: Vec<Shape> = r.removed_shapes.iter().map(|&(l, q)| mk(l, q)).collect();
    let mut add: Vec<Shape> = Vec::new();
    for w in &r.wires {
        add.push(mk(w.layer, w.rect));
    }
    for v in &r.vias {
        for &(l, q) in &v.shapes {
            add.push(mk(l, q));
        }
    }
    (remove, add)
}

/// Repairs the antenna violations of `nets` (net rows, ascending, no repeats).
///
/// # Errors
/// A cancelled job.
pub fn repair<S: Source>(
    src: &S,
    tech: &RepairTech,
    store: &mut Store,
    nets: &[u32],
    job: &Job,
) -> Result<Outcome, Diagnostic> {
    repair_with(src, tech, store, nets, job, &Options::default())
}

/// [`repair`] with the choices `opts`.
///
/// # Errors
/// A cancelled job.
pub fn repair_with<S: Source>(
    src: &S,
    tech: &RepairTech,
    store: &mut Store,
    nets: &[u32],
    job: &Job,
    opts: &Options<'_>,
) -> Result<Outcome, Diagnostic> {
    let mut out = Outcome::default();
    let mut held = HeldSet::default();
    for h in opts.carried {
        held.add(h.shapes());
    }
    let mut pending: Vec<u32> = nets.to_vec();
    let halo = Dbu::try_from(store.halo().max(store.edit_reach())).unwrap_or(Dbu::MAX);
    while !pending.is_empty() {
        job.check()?;
        out.rounds += 1;
        let plans = {
            let st: &Store = store;
            let env = PlanEnv {
                conflicts: opts.conflicts,
                avoid: opts.avoid,
                held: &held,
            };
            try_map_costed(
                &pending,
                |&n| u64::from(src.cost(n as usize)) + 1,
                |_, &n| {
                    job.check()?;
                    Ok(plan::plan_net(src, tech, st, n, &env))
                },
            )?
        };
        let mut taken: RTree<Foot> = RTree::new();
        let mut waiting: Vec<u32> = Vec::new();
        for (&n, p) in pending.iter().zip(plans) {
            let NetPlan { result, foot } = p;
            if result.hops.is_empty() {
                out.nets.push(result);
                continue;
            }
            let boxes: Vec<Rect> = foot.iter().map(|&f| grown(f, halo)).collect();
            let clash = boxes.iter().any(|b| {
                let env = Foot(*b).envelope();
                taken
                    .locate_in_envelope_intersecting(env)
                    .any(|t| meets(t.0, *b))
            });
            if clash {
                waiting.push(n);
                continue;
            }
            let (remove, add) = shapes_of(n, &result);
            let ids: Vec<u32> = remove
                .iter()
                .filter_map(|s| {
                    store
                        .ids_on(s.layer, s.rect)
                        .into_iter()
                        .find(|&i| store.shapes()[i as usize] == *s)
                })
                .collect();
            if ids.len() != remove.len() {
                return Err(Diagnostic::new(
                    crate::codes::ANTENNA_STORE,
                    format!(
                        "net row {n}: {} of {} shapes a plan removes are not in the store",
                        remove.len() - ids.len(),
                        remove.len()
                    ),
                ));
            }
            store.edit_rects(&ids, &add);
            if let Some(h) = result.held() {
                held.add(h.shapes());
            }
            for b in boxes {
                taken.insert(Foot(b));
            }
            out.nets.push(result);
        }
        pending = waiting;
    }
    craft_kernel::sort_by_key(&mut out.nets, |r| r.net);
    Ok(out)
}

/// The kind of violation of a row with a violation, for the counts of a report.
#[must_use]
pub fn kinds_of(tech: &RepairTech, r: &Row) -> Vec<Kind> {
    let cut = tech
        .antenna
        .pos(r.layer)
        .is_some_and(|p| tech.antenna.stack[p].cut);
    sc_drc::antenna::violations_of(r, cut)
        .into_iter()
        .map(|(k, _)| k)
        .collect()
}
