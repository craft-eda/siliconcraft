//! Extraction of RC networks from routed nets.
//!
//! [`extract`] reads the segments, vias and pins of the design and returns one [`RcNet`] per
//! routed net: nodes at segment ends, via points and pin points, the resistance of each wire
//! piece from the rules file (`RESOVER`: one value per um for the metal, times the length of the
//! wire shape, no width term; a wire wider than the default width of its layer has its
//! resistance scaled by the default width over its width) and of each via from the library,
//! and the capacitance of each wire piece from the
//! `OpenRCX` pattern tables. See `cap.rs` for how a wire is cut and looked up.
//!
//! The metal of a path wire is its centre line widened by half the width on each side and
//! lengthened by its extensions, half the width at both ends by default (the DEF rule). The
//! resistance and capacitance of a wire, and the boxes of the neighbours and of the metal
//! above and below it, use that metal, so a wire is its width longer than its centre line.
//!
//! [`extract_model`] takes both from a [`WireModel`] instead, which is asked for the whole
//! neighbourhood of a piece and gives the coupling to each neighbour: see `model.rs` for the
//! interface, `around.rs` for the cuts and `coupled.rs` for the result. The nets, nodes and
//! joints are the same. What follows on capacitance is about the tables.
//!
//! Units are kOhm and fF. Coupling capacitance is added to the capacitance to ground
//! ([`COUPLING_FOLDED`]), so the networks have no coupling capacitors.
//!
//! Connectivity is decided on the shapes (see `network.rs`, with the pieces of `sc-drc` it
//! reuses): a pin attaches where its shapes touch a wire or via pad of its net on the same
//! layer, and a net whose shapes form more than one piece is reported. Power and ground nets
//! (a net with a power or ground pin of a cell, or with special wiring only) are not extracted; their shapes stay in the
//! neighbour index.
//!
//! Wires of one net that lie on exactly the same line are merged and count their capacitance
//! once. Parallel wires of one net a few database units apart that overlap are not merged
//! (they are different lines), so over the overlap they are counted twice.
//!
//! Limits, stated so the correlation against the reference extraction can test them: wires of
//! the same net are not neighbours of each other and do not shield (both sides of a wire use
//! the row for no neighbour when only wires of its own net are near); via pads are not
//! neighbours or context of other wires, and coupling through vias is not counted, nor the
//! fringe of a via pad (`OpenRCX` computes it and drops it); a wire
//! narrower than the narrowest table takes that table (`EXT0111`); where two wires touch
//! without meeting on their centre lines the nearest points are joined by a resistor of 0.
//!
//! Nets are extracted in parallel and come back in net order, identical at any thread count.
//! The serial parts are the grouping of segments, vias, pins and I/O pins by net (one counting
//! sort over each table) and the fold of the diagnostics, small next to the work per net.
//! Memory: one neighbour tree per metal layer over all routed segments, the entries of the
//! diagonal pass (a few per wire, for the whole design before the net pass), plus per thread the
//! working set of the net it extracts, so at most the threads times the largest net.

mod around;
mod cap;
mod cells;
pub mod codes;
mod coupled;
mod cut_site;
mod diag;
mod file_model;
pub mod model;
mod network;
pub mod probe;
mod ranges;
mod strips;
pub mod terms;
mod unanswered;

use std::collections::BTreeMap;

use craft_api::diag::{Code, Diagnostic};
use craft_core::geom::{Rect, turn_rect};
use craft_core::id::{IoPinId, LayerId, NetId, PinId, SegId, ViaId};
use craft_db::{Design, RcNet, RouteKind, Snapshot};
use craft_kernel::{Job, csr_from_pairs, try_map, try_map_costed};
use rstar::RTree;
use sc_rcx_rules::{Context, Rules};

pub use codes::CODES;
pub use coupled::{
    CoupledNet, Coupling, Couplings, Coverage, Extraction, Keep, Lacks, PairCap, net_label,
};
pub use file_model::FileModel;
pub use model::{
    Ahead, Around, AtCut, Beyond, CutCap, LayerCap, Line, Mean, Near, Neighbour, NeighbourEnd,
    NoAnswer, Pad, Past, Scratch, Shape, Tip, ViaCut, WireCap, WireEnd, WireModel,
};
pub use terms::{Group, Terms};
pub use unanswered::{Unanswered, unanswered};

/// True: the coupling capacitance between wires is added to the capacitance to ground, and
/// the networks hold no coupling capacitors.
pub const COUPLING_FOLDED: bool = true;

/// The number of tracks within which wires are paired (`cc_model`, `OpenRCX.tcl:152`,
/// `ext_options.h:51`).
pub(crate) const CC_MODEL: i64 = 10;

/// What the extraction needs to know of a routing layer.
pub(crate) struct LayerTech {
    pub name: String,
    pub metal: Option<u8>,
    /// The resistance per um of the library, scaled by the default width over the width.
    pub r_per_um: Option<f64>,
    /// The resistance per um of the rules file (`RESOVER`) at the default width.
    pub res_rules: Option<f64>,
    pub width: i32,
    /// The direction of the layer, true for along x.
    pub along_x: Option<bool>,
    /// The number of masks.
    pub masks: u32,
    pub via_r: Option<f64>,
    /// The size of a cell of the context grid of the layer along x and along y, in database
    /// units: the pitch across the tracks and the default width along them.
    pub grid: (i64, i64),
    /// The track pitch across the tracks of the layer and the offset of its first track on x
    /// and on y, in database units.
    pub pitch: i64,
    pub offset: (i64, i64),
    /// What the end of a neighbour does, from a wire model.
    pub end: LayerEnd,
    /// How far a neighbour on this layer pairs with a wire: `cc_model` tracks of the pitch
    /// (`ccThreshold`, `extCC.cpp:695-696`), the largest spacing of the tables for a layer
    /// without a pitch (`EXT0115`).
    pub window: i64,
}

/// The supply net of a cell pin without a net, by the name of the pin.
pub type SupplyOf<'a> = dyn Fn(&str) -> Option<NetId> + Sync + 'a;

/// How a wire of a layer acts past its end, in database units (see [`Past`]).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LayerEnd {
    /// The furthest that any acts.
    pub reach: i64,
    pub least_gap: i64,
    /// Why the model does not know how far one acts: then it acts as drawn.
    pub unknown: Option<&'static str>,
    /// The model takes metal past an end as such, so it is no neighbour.
    pub front: bool,
    /// An answer of the model can depend on the width of a neighbour.
    pub widths: bool,
}

/// The layers and the largest spacing of the tables.
#[derive(Default)]
pub(crate) struct Tech {
    pub layers: Vec<LayerTech>,
    /// The metals that have a layer and the position of the layer, by metal number.
    pub metals: Vec<(u8, usize)>,
    pub far_um: f64,
    /// The narrowest table width in um of each metal and context.
    pub narrowest: BTreeMap<(u8, Context), f64>,
    /// The lower left corner of the die, the origin of the context grids.
    pub origin: (i64, i64),
    /// What the grids could not take from the library: layer, code and text.
    pub notes: Vec<Diagnostic>,
    /// The database units per um.
    pub dbu: f64,
}

impl Tech {
    /// What is said about the coverage of a layer.
    fn cover_notes(&self, slot: usize, c: &around::Cover, diags: &mut Vec<Diagnostic>) {
        if c.no_cap > 0 || c.no_res > 0 {
            #[allow(clippy::cast_precision_loss, reason = "a length is far below 2^53")]
            let part = |v: i64| {
                format!(
                    "{} um ({:.2} %)",
                    self.um(v),
                    100.0 * v as f64 / c.length.max(v).max(1) as f64
                )
            };
            diags.push(Diagnostic::new(
            codes::EXT0121,
            format!(
                "layer {}: of {} um of wire the model has no capacitance for {} and no resistance for {}",
                self.layers[slot].name,
                self.um(c.length),
                part(c.no_cap),
                part(c.no_res)
            ),
        ));
        }
        if c.least_gap > 0 {
            diags.push(Diagnostic::new(
            codes::EXT0125,
            format!(
                "layer {}: {} um of {} um of wire have a neighbour past its end that is nearly in line with them; it is taken at the least gap of the layer there",
                self.layers[slot].name,
                self.um(c.least_gap),
                self.um(c.length)
            ),
        ));
        }
        for (len, code, what) in [
            (
                c.close,
                codes::EXT0126,
                "metal closer than the smallest spacing beside it; the metal is taken at that spacing",
            ),
            (
                c.either,
                codes::EXT0127,
                "a shape of a cell without a mask beside, below or above it, on a layer with several; as a neighbour it is taken on the other mask than the wire, and below or above on the one that the next shape along the wire does not have",
            ),
        ] {
            if len > 0 {
                let text = format!(
                    "layer {}: {} um of {} um of wire have {what}",
                    self.layers[slot].name,
                    self.um(len),
                    self.um(c.length)
                );
                diags.push(Diagnostic::new(code, text));
            }
        }
    }

    /// A length in database units as um.
    pub(crate) fn um(&self, v: i64) -> f64 {
        um(v, self.dbu)
    }
}

/// The cell of the context grid of a layer along x and along y: the pitch across the tracks and
/// the width along them (`initSearchForNets` and `initPlanes` of `OpenRCX`), 1 where the library
/// gives no value, with a note.
fn grid_of(l: &craft_db::library::model::Layer, notes: &mut Vec<Diagnostic>) -> (i64, i64) {
    use craft_db::library::model::Direction;
    let (px, py) = (i64::from(l.pitch.x), i64::from(l.pitch.y));
    let width = i64::from(l.width);
    let across = match l.direction {
        Some(Direction::Horizontal) => py,
        Some(Direction::Vertical) => px,
        _ => {
            notes.push(Diagnostic::new(
                codes::EXT0114,
                format!(
                    "layer {} has no horizontal or vertical preferred direction, so its context grid takes the smaller pitch across both axes",
                    l.name
                ),
            ));
            px.min(py)
        }
    };
    if across <= 0 || width <= 0 {
        notes.push(Diagnostic::new(
            codes::EXT0115,
            format!(
                "layer {} has no pitch or no width in the library, so its metal is taken as it is, not rounded to a grid",
                l.name
            ),
        ));
        return (1, 1);
    }
    match l.direction {
        Some(Direction::Vertical) => (across, width),
        Some(Direction::Horizontal) => (width, across),
        _ => (across, across),
    }
}

/// What kind of thing went wrong, for the fold of the diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum IssueKind {
    NoMetal,
    NoTable,
    Fallback,
    NoLayerR,
    NoViaR,
    SkippedSeg,
    NoPoint,
    PinOffWire,
    NoShape,
    Split,
    Clamped,
    Supply,
    ModelNoCap,
    ModelNoRes,
    ModelNoVia,
    ModelNoEnd,
    /// The model does not know where the metal of an end is in silicon.
    ModelNoLength,
    /// The model does not know how far a neighbour acts past its end.
    ModelNoPast,
    /// The model knows an end, and not what metal ahead of it does.
    ModelNoFront,
    /// The model has no capacitance for the cuts of a via.
    ModelNoCut,
    /// The model has the cuts of a via for a pin of another length only.
    ModelOtherPin,
    ModelPlateBelow,
    ModelPlateAbove,
}

/// A problem found while extracting one net.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Issue {
    kind: IssueKind,
    /// What it is about (layer, context, via); empty when the kind says it all.
    what: String,
    /// More about the first occurrence (a pin name, a count); not part of the fold key.
    detail: String,
    /// The length of wire it is about in database units, or the number of wire ends, summed by
    /// the fold; 0 for none.
    length: i64,
}

impl Issue {
    pub(crate) fn new(kind: IssueKind, what: String) -> Self {
        Self {
            kind,
            what,
            detail: String::new(),
            length: 0,
        }
    }

    pub(crate) fn with_detail(mut self, detail: String) -> Self {
        self.detail = detail;
        self
    }

    pub(crate) fn with_length(mut self, length: i64) -> Self {
        self.length = length;
        self
    }
}

/// The result of one net: `T` is what its source of capacitance gives beside the network.
struct NetOut<T> {
    rc: Option<(RcNet, T)>,
    issues: Vec<Issue>,
}

/// Sums of some nets that were below 0: how many, what was missing in all, and the most with its net.
#[derive(Default)]
struct Missing {
    count: usize,
    sum: f64,
    most: Option<(f64, NetId)>,
}

impl Missing {
    /// Adds `count` sums of a net that are `sum` in all, the lowest `worst`.
    fn add(&mut self, net: NetId, count: usize, [sum, worst]: [f64; 2]) {
        self.count += count;
        self.sum -= sum;
        if worst < 0.0 && self.most.is_none_or(|(most, _)| -worst > most) {
            self.most = Some((-worst, net));
        }
    }

    /// The sizes, when there are any.
    fn sizes(&self, d: &Design) -> Option<String> {
        self.most.map(|(most, net)| {
            let name = d.net_name(net);
            format!(
                "{:.6} fF in all, {most:.6} fF at most, of net {name}",
                self.sum
            )
        })
    }
}

/// What was below 0 in all nets: couplings, sums to ground and totals.
#[derive(Default)]
struct BelowZero {
    couplings: Missing,
    ground: Missing,
    total: Missing,
}

impl BelowZero {
    fn add(&mut self, net: NetId, below: &around::Below) {
        self.couplings
            .add(net, below.nets, [below.sum, below.worst]);
        for (sum, all) in [
            (below.ground, &mut self.ground),
            (below.total, &mut self.total),
        ] {
            all.add(net, usize::from(sum < 0.0), [sum; 2]);
        }
    }

    fn note(&self, d: &Design) -> Option<Diagnostic> {
        let couplings = self.couplings.sizes(d).map(|sizes| {
            format!(
                "the ends of wires take more from {} couplings than the wires have: {sizes}; they are 0 and ground has the difference",
                self.couplings.count
            )
        });
        let ground = self.ground.sizes(d).map(|sizes| {
            format!(
                "the capacitance to ground of {} nets is then below 0: {sizes}; it is 0 and the couplings of the net have the difference",
                self.ground.count
            )
        });
        let total = self.total.sizes(d).map(|sizes| {
            format!(
                "the total of {} nets is below 0 itself: {sizes}; they have no capacitance",
                self.total.count
            )
        });
        let text: Vec<String> = [couplings, ground, total].into_iter().flatten().collect();
        (!text.is_empty()).then(|| Diagnostic::new(codes::EXT0123, text.join("; ")))
    }
}

/// The networks of the nets with what their source gives, and the diagnostics.
type Folded<T> = (Vec<(NetId, RcNet, T)>, Vec<Diagnostic>);

/// The parts of a [`LayerTech`] that the library gives alone; the source of the capacitance adds
/// its own.
fn layer_tech(l: &craft_db::library::model::Layer, metal: Option<u8>) -> LayerTech {
    use craft_db::library::model::Direction;
    LayerTech {
        name: l.name.clone(),
        metal,
        r_per_um: l.r_kohm_per_um,
        res_rules: None,
        width: l.width,
        along_x: match l.direction {
            Some(Direction::Horizontal) => Some(true),
            Some(Direction::Vertical) => Some(false),
            _ => None,
        },
        masks: l.mask_count(),
        via_r: l.via_r_kohm,
        grid: (1, 1),
        pitch: match l.direction {
            Some(Direction::Horizontal) => i64::from(l.pitch.y),
            Some(Direction::Vertical) => i64::from(l.pitch.x),
            _ => i64::from(l.pitch.x.min(l.pitch.y)),
        },
        offset: (i64::from(l.offset.x), i64::from(l.offset.y)),
        end: LayerEnd::default(),
        window: 0,
    }
}

/// The numbered metals and the positions of their layers, by metal number.
fn metals_of(layers: &[LayerTech]) -> Vec<(u8, usize)> {
    let mut metals: Vec<(u8, usize)> = layers
        .iter()
        .enumerate()
        .filter_map(|(i, l)| Some((l.metal?, i)))
        .collect();
    metals.sort_unstable();
    metals
}

/// What the extraction from a wire model needs of the layers: no table, and the reach of the
/// model as the window of the neighbours.
fn model_tech(
    d: &Design,
    of: &ModelOf<'_>,
    metal_of: &dyn Fn(LayerId) -> Option<u8>,
) -> Result<Tech, Diagnostic> {
    let (model, libs) = (of.model, libs_of(d)?);
    // The layers of two corners differ in their values alone.
    let values = of.libs.unwrap_or(libs).layers();
    let dbu = f64::from(libs.dbu_per_micron());
    let mut layers = Vec::with_capacity(libs.layers().len());
    for (i, l) in libs.layers().iter().enumerate() {
        let metal = u32::try_from(i)
            .ok()
            .and_then(|i| metal_of(LayerId::new(i)));
        let mut t = layer_tech(l, metal);
        if let Some(v) = values.get(i) {
            (t.r_per_um, t.via_r) = (v.r_kohm_per_um, v.via_r_kohm);
        }
        if let Some(m) = metal {
            let reach = model.reach_um(m);
            // A coordinate is 32 bits wide, so a longer reach is no length of a design.
            if !(0.0..=1e6).contains(&reach) {
                return Err(Diagnostic::new(
                    codes::EXT0003,
                    format!(
                        "the wire model gives a reach of {reach} um for metal {m} (layer {}); it must be from 0 to 1000000 um",
                        l.name
                    ),
                ));
            }
            #[allow(clippy::cast_possible_truncation, reason = "checked above")]
            let reach = (reach * dbu).round() as i64;
            t.window = reach;
            t.end = past_of(model, m, dbu);
        }
        layers.push(t);
    }
    let metals = metals_of(&layers);
    Ok(Tech {
        notes: same_direction(&metals, &layers),
        metals,
        layers,
        far_um: 0.0,
        narrowest: BTreeMap::new(),
        origin: (0, 0),
        dbu,
    })
}

/// A note for each two metals in a row with the same direction: the one is not across the other, so
/// the metal behind it is taken as a plate (see `around.rs`).
fn same_direction(metals: &[(u8, usize)], layers: &[LayerTech]) -> Vec<Diagnostic> {
    metals
        .windows(2)
        .map(|w| [&layers[w[0].1], &layers[w[1].1]])
        .filter(|[a, b]| a.along_x == b.along_x)
        .map(|[a, b]| {
            Diagnostic::new(
                codes::EXT0129,
                format!(
                    "the layers {} and {} have the same direction; where they lie in a row, the metal two layers away from a wire is taken as a solid plate",
                    a.name, b.name
                ),
            )
        })
        .collect()
}

/// What the model says about a neighbour of `metal` past its end.
fn past_of(model: &dyn WireModel, metal: u8, dbu: f64) -> LayerEnd {
    let front = model.front_reach(metal).iter().all(|r| *r > 0.0);
    let widths = model.neighbour_width(metal);
    let is_length = |um: f64| (0.0..=1e6).contains(&um);
    let end = model.past(metal).map_err(|e| e.reason);
    let end = end.and_then(|end| {
        let good = is_length(end.reach_um) && is_length(end.least_gap_um);
        good.then_some(end).ok_or(model::BAD_VALUE)
    });
    #[allow(clippy::cast_possible_truncation, reason = "checked above")]
    let units = |um: f64| (um * dbu).round() as i64;
    match end {
        Ok(end) => LayerEnd {
            reach: units(end.reach_um),
            least_gap: units(end.least_gap_um),
            unknown: None,
            front,
            widths,
        },
        Err(why) => LayerEnd {
            unknown: Some(why),
            front,
            widths,
            ..LayerEnd::default()
        },
    }
}

/// The libraries of the design.
fn libs_of(d: &Design) -> Result<&craft_db::LibSet, Diagnostic> {
    d.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            codes::EXT0001,
            "no library set is loaded, so the layers and the database unit are not known",
        )
    })
}

/// Checks that a database unit is 1 nm, the unit of the grids and lengths of the tables.
fn check_unit(d: &Design) -> Result<(), Diagnostic> {
    let libs = libs_of(d)?;
    if libs.dbu_per_micron() == 1000 {
        return Ok(());
    }
    Err(Diagnostic::new(
        codes::EXT0002,
        format!(
            "the library has {} database units per micron; the tables need 1000",
            libs.dbu_per_micron()
        ),
    ))
}

fn tech_of(d: &Design, rules: &Rules, metal_of: &dyn Fn(LayerId) -> Option<u8>) -> Option<Tech> {
    let libs = d.libs.as_ref()?;
    let mut notes: Vec<Diagnostic> = Vec::new();
    let mut layers: Vec<LayerTech> = libs
        .layers()
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let metal = u32::try_from(i)
                .ok()
                .and_then(|i| metal_of(LayerId::new(i)));
            let res_rules = metal
                .and_then(|m| rules.res_per_um(m, f64::from(l.width) / 1000.0));
            if metal.is_some() && res_rules.is_none() {
                notes.push(Diagnostic::new(
                    codes::EXT0116,
                    format!(
                        "layer {} has no resistance table (`RESOVER`) in the rules at its width of {} um, so its wires take the resistance of the library",
                        l.name,
                        f64::from(l.width) / 1000.0
                    ),
                ));
            }
            LayerTech {
                res_rules,
                grid: if metal.is_some() {
                    grid_of(l, &mut notes)
                } else {
                    (1, 1)
                },
                ..layer_tech(l, metal)
            }
        })
        .collect();
    // A layer without a pitch has no tracks: the diagonal pass skips it as source and as target.
    if rules.diag_model {
        for l in layers.iter().filter(|l| l.metal.is_some() && l.pitch <= 0) {
            notes.push(Diagnostic::new(
                codes::EXT0117,
                format!(
                    "layer {} has no pitch in the library, so it has no tracks and its wires have no diagonal capacitance, as source or as target",
                    l.name
                ),
            ));
        }
    }
    let metals = metals_of(&layers);
    let far_um = rules.far_um();
    let mut narrowest: BTreeMap<(u8, Context), f64> = BTreeMap::new();
    for t in rules
        .tables
        .iter()
        .filter(|t| t.context != Context::ResOver)
    {
        let e = narrowest.entry((t.metal, t.context)).or_insert(t.width_um);
        *e = e.min(t.width_um);
    }
    // The window of the neighbour search: `cc_model` tracks, as OpenRCX pairs wires; the largest
    // spacing of the tables, rounded up to a database unit, for a layer without a pitch.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a spacing of a table is a few micrometres"
    )]
    let far_dbu = (far_um * 1000.0).ceil() as i64;
    for l in &mut layers {
        l.window = if l.pitch > 0 {
            CC_MODEL * l.pitch
        } else {
            far_dbu
        };
    }
    Some(Tech {
        layers,
        metals,
        far_um,
        narrowest,
        origin: d
            .die
            .map_or((0, 0), |r| (i64::from(r.lo.x), i64::from(r.lo.y))),
        notes,
        dbu: f64::from(libs.dbu_per_micron()),
    })
}

/// The rows of `pairs` as a table of `rows` rows.
fn group<T: Copy + Send + Sync>(
    rows: usize,
    pairs: &[(u32, T)],
) -> Result<craft_db::Csr<T>, Diagnostic> {
    csr_from_pairs(rows, pairs)
}

/// The networks of an extraction and its diagnostics.
pub type Extracted = (Vec<(NetId, RcNet)>, Vec<Diagnostic>);

/// The networks of an extraction with the capacitance of each net by term, in net order.
pub type ExtractedTerms = (Extracted, Vec<(NetId, Terms)>);

/// The shapes and pins of every net, and the nets that have wiring, in net order.
struct ByNet {
    segs: craft_db::Csr<SegId>,
    vias: craft_db::Csr<ViaId>,
    pins: craft_db::Csr<PinId>,
    ios: craft_db::Csr<u32>,
    nets: Vec<NetId>,
}

/// Groups the shapes and pins by net: one counting sort per table.
fn by_net(d: &Design, n_nets: usize) -> Result<ByNet, Diagnostic> {
    let mut seg_pairs: Vec<(u32, SegId)> = Vec::new();
    for i in 0..d.segs.len() {
        if *d.segs.alive.get(i) {
            let n = d.segs.net.get(i).raw();
            if (n as usize) < n_nets {
                seg_pairs.push((n, SegId::new(i)));
            }
        }
    }
    let mut via_pairs: Vec<(u32, ViaId)> = Vec::new();
    for i in 0..d.vias.len() {
        if *d.vias.alive.get(i) {
            let n = d.vias.net.get(i).raw();
            if (n as usize) < n_nets {
                via_pairs.push((n, ViaId::new(i)));
            }
        }
    }
    let mut pin_pairs: Vec<(u32, PinId)> = Vec::new();
    for i in 0..d.pins.len() {
        if *d.pins.alive.get(i)
            && let Some(n) = d.pins.net.get(i)
            && (n.raw() as usize) < n_nets
        {
            pin_pairs.push((n.raw(), PinId::new(i)));
        }
    }
    let mut io_pairs: Vec<(u32, u32)> = Vec::new();
    for i in 0..d.io_pins.len() {
        if *d.io_pins.alive.get(i)
            && let Some(n) = d.ports.net_of(*d.io_pins.port.get(i))
            && (n.raw() as usize) < n_nets
        {
            io_pairs.push((n.raw(), i));
        }
    }
    let segs = group(n_nets, &seg_pairs)?;
    let vias = group(n_nets, &via_pairs)?;
    let pins = group(n_nets, &pin_pairs)?;
    let ios = group(n_nets, &io_pairs)?;
    let nets: Vec<NetId> = (0..n_nets)
        .filter(|&n| {
            (!segs.row(n).is_empty() || !vias.row(n).is_empty())
                && u32::try_from(n).is_ok_and(|n| d.nets.is_alive(NetId::new(n)))
        })
        .filter_map(|n| u32::try_from(n).ok().map(NetId::new))
        .collect();
    Ok(ByNet {
        segs,
        vias,
        pins,
        ios,
        nets,
    })
}

/// The neighbour index: one tree per metal layer, built in parallel over the layers.
fn neighbour_index(d: &Design, tech: &Tech) -> Result<cap::Index, Diagnostic> {
    let by_layer = d.segs_by_layer();
    let slots: Vec<usize> = (0..by_layer.layers.len()).collect();
    let built = try_map(&slots, |_, &slot| {
        let layer = by_layer.layers[slot];
        let metal = tech
            .layers
            .get(layer.index())
            .is_some_and(|l| l.metal.is_some());
        Ok((
            layer,
            metal.then(|| RTree::bulk_load(cap::shapes_of(d, &by_layer, slot))),
        ))
    })?;
    let mut trees: Vec<Option<RTree<cap::Shape>>> = (0..tech.layers.len()).map(|_| None).collect();
    for (layer, tree) in built {
        if let Some(t) = trees.get_mut(layer.index()) {
            *t = tree;
        }
    }
    let index = cap::Index { trees };
    Ok(index)
}

/// Folds the results of the nets, in net order, into the networks with what their source gives
/// and the diagnostics.
fn fold_outs<T>(d: &Design, nets: &[NetId], outs: Vec<NetOut<T>>) -> Folded<T> {
    /// The occurrences of one kind of issue: the first net and its place, the number of nets,
    /// the first detail and the length.
    struct Fold {
        order: usize,
        net: NetId,
        count: u32,
        detail: String,
        length: i64,
    }
    let mut out = Vec::new();
    let mut folded: BTreeMap<(IssueKind, String), Fold> = BTreeMap::new();
    for (order, (net, o)) in nets.iter().zip(outs).enumerate() {
        for issue in o.issues {
            let e = folded
                .entry((issue.kind, issue.what))
                .or_insert_with(|| Fold {
                    order,
                    net: *net,
                    count: 0,
                    detail: issue.detail,
                    length: 0,
                });
            e.count += 1;
            e.length += issue.length;
        }
        if let Some((rc, more)) = o.rc {
            out.push((*net, rc, more));
        }
    }
    let mut diags: Vec<(usize, Diagnostic)> = folded
        .into_iter()
        .map(|((kind, what), f)| {
            let issue = Issue {
                kind,
                what,
                detail: f.detail,
                length: f.length,
            };
            (f.order, diagnostic(d, &issue, f.net, f.count))
        })
        .collect();
    diags.sort_by_key(|(order, _)| *order);
    (out, diags.into_iter().map(|(_, x)| x).collect())
}

/// Extracts the RC networks of all routed nets of `snap`.
///
/// A net is routed when it has a live segment or via. `metal_of` gives the `OpenRCX` metal
/// number (from 1) of a routing layer, `None` for a layer the tables do not number. The
/// networks come in net order, with the diagnostics of the run in the order of the first net
/// they occur on, repeats folded into one (net, layer and context named, the number of nets
/// counted). The run ends with a note that coupling is folded ([`COUPLING_FOLDED`]).
///
/// # Errors
/// `EXT0001` without a library set, `EXT0002` when the database unit is not 1000 per micron,
/// and the diagnostic of the job when it is cancelled or its budget is spent.
pub fn extract(
    snap: &Snapshot,
    rules: &Rules,
    metal_of: &dyn Fn(LayerId) -> Option<u8>,
    job: &Job,
) -> Result<Extracted, Diagnostic> {
    extract_terms(snap, rules, metal_of, job).map(|(e, _)| e)
}

/// [`extract`] with the capacitance of each extracted net by term ([`Terms`]), for the
/// comparison with the reference extraction; the networks are the same.
///
/// # Errors
/// As [`extract`].
pub fn extract_terms(
    snap: &Snapshot,
    rules: &Rules,
    metal_of: &dyn Fn(LayerId) -> Option<u8>,
    job: &Job,
) -> Result<ExtractedTerms, Diagnostic> {
    extract_probed(snap, rules, metal_of, job, None)
}

/// [`extract_terms`] with a [`probe::Probe`] that sums the geometry of the pieces.
///
/// # Errors
/// As [`extract`].
pub fn extract_probed(
    snap: &Snapshot,
    rules: &Rules,
    metal_of: &dyn Fn(LayerId) -> Option<u8>,
    job: &Job,
    probe: Option<&probe::Probe<'_>>,
) -> Result<ExtractedTerms, Diagnostic> {
    let d = &snap.design;
    check_unit(d)?;
    let tech = tech_of(d, rules, metal_of)
        .ok_or_else(|| Diagnostic::new(codes::EXT0001, "no library set"))?;
    job.check()?;
    let by = by_net(d, d.nets.len() as usize)?;
    let index = neighbour_index(d, &tech)?;
    // The diagonal capacitance of every wire, by the net that has it.
    let diag = diag::pass(&tech, rules, &index, d.nets.len() as usize)?;
    let (made, mut diags) = each_net(d, &tech, &by, None, job, |net, g, issues| {
        let mut terms = Terms::default();
        let gnd = cap::node_caps(
            diag.row(net.index()),
            g,
            net,
            &tech,
            rules,
            &index,
            &mut terms,
            issues,
            probe,
        );
        (gnd, terms)
    })?;
    let mut out = Vec::with_capacity(made.len());
    let mut all_terms = Vec::with_capacity(made.len());
    for (net, rc, terms) in made {
        out.push((net, rc));
        all_terms.push((net, terms));
    }
    diags.extend(tech.notes);
    diags.push(Diagnostic::new(
        codes::EXT0108,
        "coupling capacitance is added to the capacitance to ground; the networks have no coupling capacitors",
    ));
    Ok(((out, diags), all_terms))
}

/// What an extraction takes its values from.
#[derive(Clone, Copy)]
pub struct ModelOf<'a> {
    /// The model of the wires.
    pub model: &'a dyn WireModel,
    /// The temperature of the resistance in degrees Celsius.
    pub temp_c: f64,
    /// The library set of the corner that the networks are for, whose resistances stand in for what the model
    /// lacks; `None` for that of the design.
    pub libs: Option<&'a craft_db::LibSet>,
}

impl<'a> ModelOf<'a> {
    /// `model` at `temp_c` with the library set of the design.
    #[must_use]
    pub fn new(model: &'a dyn WireModel, temp_c: f64) -> Self {
        let libs = None;
        Self {
            model,
            temp_c,
            libs,
        }
    }
}

/// Extracts the RC networks of all routed nets of `snap` with the resistance and capacitance of
/// `model`, at `temp_c` degrees Celsius.
///
/// The nets, the nodes, the connectivity, the layer numbers of `metal_of` and the order of the
/// result are those of [`extract`]. Each wire is cut where its neighbours change, with the
/// crossing wires as means over windows, and the coupling is kept per pair of nets, supply nets
/// included: `around.rs` has the rules, [`Extraction`] the forms of the result. Unlike [`extract`]
/// it counts the pads of the vias, in the capacitance of their net and around other wires, and
/// each spot of metal of a net once (`strips.rs`). The metal of placed cells is beside and across the
/// wires as well: the pins of other nets, and the obstructions as ground (`cells.rs`). The pins of a
/// net are not in its capacitance, which a library gives for them, nor is routed metal inside one; they
/// shield its wires like its own metal. The shape of an I/O pin is routed metal of its net, because no
/// library has its capacitance. Routing blockages are not neighbours.
///
/// `supply` gives the supply net of a pin that has no net, by the name of the pin: a cell without logic has no
/// pins in the netlist, and its rails are those of the net all the same. A pin without either is ground.
///
/// `keep` says what of the couplings the result has; every value is the same either way.
///
/// A piece without an answer has no capacitance (`EXT0118`), or takes the resistance of the
/// library (`EXT0119`, `EXT0120`); its length is in [`Extraction::coverage`] and, by layer, in
/// `EXT0121`.
///
/// # Errors
/// `EXT0001` without a library set, `EXT0003` for a reach of the model that is not a length, and
/// the diagnostic of the job. Any database unit is taken.
pub fn extract_model(
    snap: &Snapshot,
    of: &ModelOf<'_>,
    metal_of: &dyn Fn(LayerId) -> Option<u8>,
    supply: &SupplyOf,
    keep: Keep,
    job: &Job,
) -> Result<Extraction, Diagnostic> {
    let d = &snap.design;
    let (model, temp_c) = (of.model, of.temp_c);
    let tech = model_tech(d, of, metal_of)?;
    job.check()?;
    let by = by_net(d, d.nets.len() as usize)?;
    let metal = network::ViaMetal::new(d, libs_of(d)?);
    let mut strips = strips::Strips::new(d, &tech, &metal)?;
    let cells = cells::Cells::new(d, libs_of(d)?, &tech, supply)?;
    let no_length = strips.lengthen(model, &cells, &tech)?;
    job.check()?;
    let idle = std::sync::Mutex::default();
    let run = model::ModelRun {
        model,
        temp_c,
        idle: &idle,
    };
    let of_model = network::OfModel {
        run,
        metal: &metal,
        vias: of.libs.unwrap_or(libs_of(d)?).vias(),
    };
    let (made, more) = each_net(d, &tech, &by, Some(of_model), job, |net, g, issues| {
        let caps = around::net_caps(&run, g, net, &tech, (&strips, &cells), issues);
        let couplings = Couplings::new(caps.couplings, g.nodes.len(), keep);
        (
            caps.gnd,
            (
                couplings,
                caps.cover,
                caps.below,
                (
                    Lacks::of(issues),
                    caps.end_without_length || coupled::is_too_small(issues),
                ),
            ),
        )
    })?;
    let mut diags = tech.notes.clone();
    diags.extend(more);
    let mut cover: BTreeMap<usize, around::Cover> = BTreeMap::new();
    let mut nets = Vec::with_capacity(made.len());
    let mut sums = BelowZero::default();
    let mut lacks = Lacks {
        lengths: no_length.values().sum(),
        ..Lacks::default()
    };
    let mut too_small: (u64, Option<NetId>) = (0, None);
    for (net, rc, (couplings, of_net, below, (of_cuts, is_small))) in made {
        sums.add(net, &below);
        if is_small {
            too_small = (too_small.0 + 1, too_small.1.or(Some(net)));
        }
        lacks.add(&of_cuts);
        for (slot, c) in of_net {
            cover.entry(slot).or_default().add(&c);
        }
        nets.push(CoupledNet { net, rc, couplings });
    }
    let mut coverage = Vec::with_capacity(cover.len());
    diags.extend(sums.note(d));
    diags.extend(small_note(d, nets.len(), too_small));
    for (slot, c) in cover {
        tech.cover_notes(slot, &c, &mut diags);
        coverage.push(Coverage {
            layer: LayerId::new(u32::try_from(slot).unwrap_or(u32::MAX)),
            length_um: tech.um(c.length),
            no_cap_um: tech.um(c.no_cap),
            no_res_um: tech.um(c.no_res),
            least_gap_um: tech.um(c.least_gap),
            nearest_um: c.nearest.map(|len| tech.um(len)),
        });
    }
    diags.extend(nearest_note(&coverage));
    for ((slot, why), n) in &no_length {
        diags.push(Diagnostic::new(
            codes::EXT0136,
            format!("layer {}: {why}; {}", tech.layers[*slot].name, as_drawn(*n)),
        ));
    }
    for (slot, n) in &cells.left_out {
        diags.push(Diagnostic::new(
            codes::EXT0128,
            format!(
                "layer {}: {n} obstruction shapes of placed cells have the spacing 0, so they are for the router only and no metal",
                tech.layers[*slot].name
            ),
        ));
    }
    Ok(Extraction {
        nets,
        coverage,
        lacks,
        too_small: too_small.0,
        diags,
    })
}

/// The warning about the nets whose total is too small: how many of `all`, and the first.
fn small_note(d: &Design, all: usize, (count, first): (u64, Option<NetId>)) -> Option<Diagnostic> {
    first.map(|first| {
        Diagnostic::new(
            codes::EXT0137,
            format!(
                "the total capacitance of {count} of {all} extracted nets is too small, the first is {}: a piece of wire, an end, the length of an end or a cut of them has no value in the model and counts as 0; do not use the totals of these nets",
                net_label(d, first)
            ),
        )
    })
}

/// One note for the run about metal of a size that the model does not have.
fn nearest_note(coverage: &[Coverage]) -> Option<Diagnostic> {
    let sum = |f: fn(&Coverage) -> f64| coverage.iter().map(f).sum::<f64>();
    let [below, above] = [sum(|c| c.nearest_um[0]), sum(|c| c.nearest_um[1])];
    (below + above > 0.0).then(|| {
        Diagnostic::new(
            codes::EXT0135,
            format!(
                "of {:.3} um of wire {below:.3} um have metal on the next layer below, and {above:.3} um above, of a width or spacing that the model does not have; the nearest one counts",
                sum(|c| c.length_um)
            ),
        )
    })
}

/// What the message about `n` ends without a length says of them.
fn as_drawn(n: u64) -> String {
    format!(
        "{n} ends of metal are taken as they are drawn, with the charge that the model has for them"
    )
}

/// A length in database units as um.
fn um(v: i64, dbu: f64) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "a length is far below 2^53")]
    let v = v as f64;
    v / dbu
}

/// The networks of all routed nets, one task per net: the graph from the shapes, the capacitance
/// of its nodes and more from `caps`.
fn each_net<T: Send>(
    d: &Design,
    tech: &Tech,
    by: &ByNet,
    model: Option<network::OfModel<'_>>,
    job: &Job,
    caps: impl Fn(NetId, &mut network::Graph, &mut Vec<Issue>) -> (Vec<f64>, T) + Sync,
) -> Result<Folded<T>, Diagnostic> {
    let (lib, design) = sc_drc::extract::via_shapes(d, libs_of(d)?);
    let shared = NetShared {
        d,
        tech,
        via_tables: &network::ViaTables { lib, design },
        by,
        model,
    };
    let outs = try_map_costed(
        &by.nets,
        |n| {
            let i = n.index();
            (by.segs.row(i).len() + by.vias.row(i).len() + by.pins.row(i).len()) as u64
        },
        |_, &net| {
            let i = net.index();
            job.charge((by.segs.row(i).len() + by.vias.row(i).len() + 1) as u64)?;
            Ok(net_out(&shared, net, &caps))
        },
    )?;
    Ok(fold_outs(d, &by.nets, outs))
}

/// What the work of one net reads, shared by all the nets.
struct NetShared<'a> {
    d: &'a Design,
    tech: &'a Tech,
    via_tables: &'a network::ViaTables,
    by: &'a ByNet,
    model: Option<network::OfModel<'a>>,
}

/// The shape of an I/O pin as it is placed.
pub(crate) fn port_rect(d: &Design, io: u32) -> Option<Rect> {
    let (shape, at) = (*d.io_pins.shape.get(io), *d.io_pins.at.get(io));
    turn_rect(shape, *d.io_pins.orient.get(io), at)
}

/// The pins of the ports of a net, with a note for each that has no point.
fn port_pins(d: &Design, ios: &[u32], issues: &mut Vec<Issue>) -> Vec<network::PortPin> {
    let mut ports: Vec<network::PortPin> = Vec::new();
    for &io in ios {
        let port = *d.io_pins.port.get(io);
        let name = d.names.get(d.ports.name.get(port.raw()).raw()).to_string();
        match d.port_point_in(port, &[io]) {
            Ok(point) => {
                let at = *d.io_pins.at.get(io);
                let rect = port_rect(d, io).unwrap_or(Rect { lo: at, hi: at });
                ports.push(network::PortPin {
                    name,
                    point,
                    layer: d.io_pins.layer_of(IoPinId::new(io)),
                    rect,
                });
            }
            Err(_) => issues.push(
                Issue::new(IssueKind::NoPoint, String::new())
                    .with_detail(format!("I/O pin of port {name}")),
            ),
        }
    }
    ports
}

/// One issue per kind and subject; the details of the others (the names of several pins) are
/// joined, so no pin is lost from the message.
fn merge_issues(issues: &mut Vec<Issue>) {
    issues.sort();
    issues.dedup_by(|a, b| {
        if a.kind != b.kind || a.what != b.what {
            return false;
        }
        if !a.detail.is_empty() && !b.detail.split(", ").any(|d| d == a.detail) {
            if !b.detail.is_empty() {
                b.detail.push_str(", ");
            }
            b.detail.push_str(&a.detail);
        }
        b.length += a.length;
        true
    });
}

/// The network of one net, what `caps` gives with it, and the issues.
fn net_out<T>(
    sh: &NetShared<'_>,
    net: NetId,
    caps: &impl Fn(NetId, &mut network::Graph, &mut Vec<Issue>) -> (Vec<f64>, T),
) -> NetOut<T> {
    let (d, by) = (sh.d, sh.by);
    let i = net.index();
    let mut issues = Vec::new();
    let supply = if network::is_supply(d, by.pins.row(i)) {
        Some("power or ground pin")
    } else if special_only(d, by.segs.row(i), by.vias.row(i)) {
        Some("special wiring only")
    } else {
        None
    };
    if let Some(why) = supply {
        issues.push(Issue::new(IssueKind::Supply, why.to_string()));
        return NetOut { rc: None, issues };
    }
    let ports = port_pins(d, by.ios.row(i), &mut issues);
    let shapes = network::NetShapes {
        design: d,
        tech: sh.tech,
        via_tables: sh.via_tables,
        segs: by.segs.row(i),
        vias: by.vias.row(i),
        pins: by.pins.row(i),
        ports: &ports,
        model: sh.model,
    };
    let rc = network::build(&shapes, &mut issues).map(|mut g| {
        let (gnd, more) = caps(net, &mut g, &mut issues);
        let rc = RcNet {
            nodes: g.nodes,
            res: g.res,
            gnd,
            couple: Vec::new(),
        };
        (rc, more)
    });
    merge_issues(&mut issues);
    NetOut { rc, issues }
}

/// True when every shape of the net is special wiring (DEF `SPECIALNETS`): the supply grid.
fn special_only(d: &Design, segs: &[SegId], vias: &[ViaId]) -> bool {
    segs.iter()
        .all(|s| *d.segs.kind.get(s.raw()) == RouteKind::Special)
        && vias
            .iter()
            .all(|v| *d.vias.kind.get(v.raw()) == RouteKind::Special)
}

/// The code and the text of an issue of a wire model about the nets `who`.
fn of_model(issue: &Issue, who: &str, dbu: f64) -> (Code, String) {
    let what = &issue.what;
    match issue.kind {
        IssueKind::ModelNoCap => (
            codes::EXT0118,
            format!(
                "{who}: layer {what}; {} um of wire get no capacitance, the first with {}",
                um(issue.length, dbu),
                issue.detail
            ),
        ),
        IssueKind::ModelNoRes => (
            codes::EXT0119,
            format!(
                "{who}: layer {what}; {} um of wire take the resistance of the library, the first with {}",
                um(issue.length, dbu),
                issue.detail
            ),
        ),
        IssueKind::ModelNoVia => (
            codes::EXT0120,
            format!("{who}: {what}; it takes the resistance of the library"),
        ),
        IssueKind::ModelNoCut => (
            codes::EXT0131,
            format!(
                "{who}: {what}; the cuts of {} vias add no capacitance",
                issue.length
            ),
        ),
        IssueKind::ModelOtherPin => (
            codes::EXT0134,
            format!(
                "{who}: {what}; the cuts of {} vias on a pin have the capacitance that the model has for the one length of pin it knows",
                issue.length
            ),
        ),
        IssueKind::ModelNoLength => (
            codes::EXT0136,
            format!(
                "{who}: layer {what}; {}",
                as_drawn(u64::try_from(issue.length).unwrap_or(0))
            ),
        ),
        IssueKind::ModelNoFront => (
            codes::EXT0133,
            format!(
                "{who}: layer {what}; {} ends of wires are taken as if nothing were ahead of them",
                issue.length
            ),
        ),
        IssueKind::ModelPlateBelow | IssueKind::ModelPlateAbove => (
            codes::EXT0130,
            format!(
                "{who}: layer {what}; for {} um of wire the metal two metals {} it is a solid plate",
                um(issue.length, dbu),
                if issue.kind == IssueKind::ModelPlateBelow {
                    "below"
                } else {
                    "above"
                }
            ),
        ),
        IssueKind::ModelNoPast => (
            codes::EXT0138,
            format!(
                "{who}: layer {what}; {} ends of neighbours act only as far as they are drawn",
                issue.length
            ),
        ),
        _ => (
            codes::EXT0124,
            format!(
                "{who}: layer {what}; {} ends of wires add no capacitance",
                issue.length
            ),
        ),
    }
}

fn diagnostic(d: &Design, issue: &Issue, net: NetId, count: u32) -> Diagnostic {
    let name = d.net_name(net);
    let who = if count > 1 {
        format!("net {name} and {} more", count - 1)
    } else {
        format!("net {name}")
    };
    let what = &issue.what;
    let dbu = d
        .libs
        .as_ref()
        .map_or(1000.0, |l| f64::from(l.dbu_per_micron()));
    let (code, text) = match issue.kind {
        IssueKind::NoMetal => (
            codes::EXT0101,
            format!(
                "{who}: layer {what} has no metal number in the rules, so its wires get no capacitance"
            ),
        ),
        IssueKind::NoTable => (
            codes::EXT0102,
            format!(
                "{who}: the rules have no table row for {what}; the capacitance of those pieces is 0"
            ),
        ),
        IssueKind::Fallback => (
            codes::EXT0103,
            format!("{who}: {what}, because the rules have no table for the first"),
        ),
        IssueKind::NoLayerR => (
            codes::EXT0104,
            format!("{who}: layer {what} has no resistance in the library, so its wires get 0"),
        ),
        IssueKind::NoViaR => (
            codes::EXT0105,
            format!("{who}: {what} has no resistance in the library, so it gets 0"),
        ),
        IssueKind::SkippedSeg => (
            codes::EXT0106,
            format!("{who}: a segment or via that cannot be used was left out"),
        ),
        IssueKind::NoPoint => (
            codes::EXT0107,
            format!("{who}: {} has no point and is not a node", issue.detail),
        ),
        IssueKind::PinOffWire => (
            codes::EXT0109,
            format!(
                "{who}: {} touches no wire or via pad of its net on its layers and is not a node",
                issue.detail
            ),
        ),
        IssueKind::NoShape => (
            codes::EXT0113,
            format!("{who}: {} has no shape and is not a node", issue.detail),
        ),
        IssueKind::Split => (
            codes::EXT0110,
            format!(
                "{who}: its shapes form {}, not joined by any wire, via or pin; the network is not a tree",
                issue.detail
            ),
        ),
        IssueKind::Clamped => (
            codes::EXT0111,
            format!("{who}: {what}; the narrowest table is used"),
        ),
        IssueKind::Supply => (
            codes::EXT0112,
            format!("{who}: a net with {what} is not extracted"),
        ),
        IssueKind::ModelNoCap
        | IssueKind::ModelNoRes
        | IssueKind::ModelNoVia
        | IssueKind::ModelNoEnd
        | IssueKind::ModelNoLength
        | IssueKind::ModelNoPast
        | IssueKind::ModelNoFront
        | IssueKind::ModelNoCut
        | IssueKind::ModelOtherPin
        | IssueKind::ModelPlateBelow
        | IssueKind::ModelPlateAbove => of_model(issue, &who, dbu),
    };
    Diagnostic::new(code, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::geom::Point;
    use craft_db::library::model::{Direction, Layer, LayerKind};

    fn layer(dir: Option<Direction>, pitch: (i32, i32), width: i32) -> Layer {
        Layer {
            masks: None,
            name: "m".into(),
            kind: LayerKind::Routing,
            direction: dir,
            pitch: Point {
                x: pitch.0,
                y: pitch.1,
            },
            offset: Point { x: 0, y: 0 },
            width,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        }
    }

    #[test]
    fn the_grid_is_the_pitch_across_the_tracks_and_the_width_along_them() {
        let mut notes = Vec::new();
        // Horizontal wires: along x the width, across (along y) the pitch of the y axis.
        assert_eq!(
            grid_of(
                &layer(Some(Direction::Horizontal), (460, 340), 170),
                &mut notes
            ),
            (170, 340)
        );
        assert_eq!(
            grid_of(
                &layer(Some(Direction::Vertical), (460, 340), 170),
                &mut notes
            ),
            (460, 170)
        );
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn a_layer_without_direction_or_pitch_gets_its_own_note() {
        let mut notes = Vec::new();
        assert_eq!(
            grid_of(&layer(None, (460, 340), 170), &mut notes),
            (340, 340)
        );
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "EXT0114");
        assert!(
            notes[0].message.contains("layer m")
                && notes[0]
                    .message
                    .contains("no horizontal or vertical preferred direction")
                && notes[0].message.contains("smaller pitch"),
            "{}",
            notes[0].message
        );
        let mut notes = Vec::new();
        assert_eq!(
            grid_of(&layer(Some(Direction::Vertical), (0, 340), 170), &mut notes),
            (1, 1)
        );
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "EXT0115");
        assert!(notes[0].message.contains("layer m"), "{}", notes[0].message);
        assert!(
            notes[0].message.contains("no pitch or no width"),
            "{}",
            notes[0].message
        );
    }
}
