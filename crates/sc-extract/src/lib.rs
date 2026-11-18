//! Extraction of RC networks from routed nets.
//!
//! [`extract`] reads the segments, vias and pins of the design and returns one [`RcNet`] per
//! routed net: nodes at segment ends, via points and pin points, the resistance of each wire
//! piece from the library (`Layer::r_kohm_per_um`, scaled by the default width over the
//! width of the wire) and of each via, and the capacitance of each wire piece from the
//! `OpenRCX` pattern tables. See `cap.rs` for how a wire is cut and looked up.
//!
//! Units are kOhm and fF. Coupling capacitance is added to the capacitance to ground
//! ([`COUPLING_FOLDED`]), so the networks have no coupling capacitors.
//!
//! Nets are extracted in parallel and come back in net order, identical at any thread count.
//! The serial parts are the grouping of segments, vias, pins and I/O pins by net (one counting
//! sort over each table) and the fold of the diagnostics, small next to the work per net.
//! Memory: one neighbour tree per metal layer over all routed segments, plus per thread the
//! working set of the net it extracts, so at most the threads times the largest net.

mod cap;
pub mod codes;
mod network;

use std::collections::BTreeMap;

use rstar::RTree;
use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_core::id::{LayerId, NetId, PinId, SegId, ViaId};
use sc_db::{Design, RcNet, Snapshot};
use sc_kernel::{Job, csr_from_pairs, try_map, try_map_costed};
use sc_rcx_rules::Rules;

pub use codes::CODES;

/// True: the coupling capacitance between wires is added to the capacitance to ground, and
/// the networks hold no coupling capacitors.
pub const COUPLING_FOLDED: bool = true;

/// What the extraction needs to know of a routing layer.
pub(crate) struct LayerTech {
    pub name: String,
    pub metal: Option<u8>,
    pub r_per_um: Option<f64>,
    pub width: i32,
    pub via_r: Option<f64>,
}

/// The layers and the largest spacing of the tables.
pub(crate) struct Tech {
    pub layers: Vec<LayerTech>,
    /// The metals that have a layer and the position of the layer, by metal number.
    pub metals: Vec<(u8, usize)>,
    pub far_um: f64,
    pub far_dbu: i64,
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
}

/// A problem found while extracting one net.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Issue {
    kind: IssueKind,
    /// What it is about (layer, context, via); empty when the kind says it all.
    what: String,
}

impl Issue {
    pub(crate) fn new(kind: IssueKind, what: String) -> Self {
        Self { kind, what }
    }
}

/// The result of one net.
struct NetOut {
    rc: Option<RcNet>,
    issues: Vec<Issue>,
}

fn tech_of(d: &Design, rules: &Rules, metal_of: &dyn Fn(LayerId) -> Option<u8>) -> Option<Tech> {
    let libs = d.libs.as_ref()?;
    let layers: Vec<LayerTech> = libs
        .layers()
        .iter()
        .enumerate()
        .map(|(i, l)| LayerTech {
            name: l.name.clone(),
            metal: u32::try_from(i)
                .ok()
                .and_then(|i| metal_of(LayerId::new(i))),
            r_per_um: l.r_kohm_per_um,
            width: l.width,
            via_r: l.via_r_kohm,
        })
        .collect();
    let mut metals: Vec<(u8, usize)> = layers
        .iter()
        .enumerate()
        .filter_map(|(i, l)| Some((l.metal?, i)))
        .collect();
    metals.sort_unstable();
    let far_um = rules
        .tables
        .iter()
        .flat_map(|t| t.rows.iter().map(|r| r.dist_um))
        .fold(0.0_f64, f64::max);
    // The window of the neighbour search, rounded up to a database unit.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a spacing of a table is a few micrometres"
    )]
    let far_dbu = (far_um * 1000.0).ceil() as i64;
    Some(Tech {
        layers,
        metals,
        far_um,
        far_dbu,
    })
}

/// The rows of `pairs` as a table of `rows` rows.
fn group<T: Copy + Send + Sync>(
    rows: usize,
    pairs: &[(u32, T)],
) -> Result<sc_db::Csr<T>, Diagnostic> {
    csr_from_pairs(rows, pairs)
}

/// The networks of an extraction and its diagnostics.
pub type Extracted = (Vec<(NetId, RcNet)>, Vec<Diagnostic>);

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
#[allow(
    clippy::too_many_lines,
    reason = "grouping, index, parallel map and fold, in order"
)]
pub fn extract(
    snap: &Snapshot,
    rules: &Rules,
    metal_of: &dyn Fn(LayerId) -> Option<u8>,
    job: &Job,
) -> Result<Extracted, Diagnostic> {
    let d = &snap.design;
    let Some(libs) = d.libs.as_ref() else {
        return Err(Diagnostic::new(
            codes::EXT0001,
            "no library set is loaded, so the layers and the database unit are not known",
        ));
    };
    if libs.dbu_per_micron() != 1000 {
        return Err(Diagnostic::new(
            codes::EXT0002,
            format!(
                "the library has {} database units per micron; the tables need 1000",
                libs.dbu_per_micron()
            ),
        ));
    }
    let tech = tech_of(d, rules, metal_of)
        .ok_or_else(|| Diagnostic::new(codes::EXT0001, "no library set"))?;
    job.check()?;

    // Group the shapes and pins by net: one counting sort per table.
    let n_nets = d.nets.len() as usize;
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

    // The neighbour index: one tree per metal layer, built in parallel over the layers.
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

    let outs = try_map_costed(
        &nets,
        |n| {
            let i = n.index();
            (segs.row(i).len() + vias.row(i).len() + pins.row(i).len()) as u64
        },
        |_, &net| {
            let i = net.index();
            let cost = (segs.row(i).len() + vias.row(i).len() + 1) as u64;
            job.charge(cost)?;
            let ports: Vec<Point> = ios
                .row(i)
                .iter()
                .filter_map(|&io| {
                    let port = *d.io_pins.port.get(io);
                    d.port_point_in(port, &[io]).ok()
                })
                .collect();
            let shapes = network::NetShapes {
                design: d,
                tech: &tech,
                segs: segs.row(i),
                vias: vias.row(i),
                pins: pins.row(i),
                ports: &ports,
            };
            let mut issues = Vec::new();
            let rc = network::build(&shapes, &mut issues).map(|g| {
                let gnd = cap::node_caps(&g, net, &tech, rules, &index, &mut issues);
                RcNet {
                    nodes: g.nodes,
                    res: g.res,
                    gnd,
                    couple: Vec::new(),
                }
            });
            issues.sort();
            issues.dedup();
            Ok(NetOut { rc, issues })
        },
    )?;

    let mut out = Vec::new();
    let mut folded: BTreeMap<Issue, (usize, NetId, u32)> = BTreeMap::new();
    for (order, (net, o)) in nets.iter().zip(outs).enumerate() {
        for issue in o.issues {
            let e = folded.entry(issue).or_insert((order, *net, 0));
            e.2 += 1;
        }
        if let Some(rc) = o.rc {
            out.push((*net, rc));
        }
    }
    let mut diags: Vec<(usize, Diagnostic)> = folded
        .into_iter()
        .map(|(issue, (order, net, count))| (order, diagnostic(d, &issue, net, count)))
        .collect();
    diags.sort_by_key(|(order, _)| *order);
    let mut diags: Vec<Diagnostic> = diags.into_iter().map(|(_, x)| x).collect();
    diags.push(Diagnostic::new(
        codes::EXT0108,
        "coupling capacitance is added to the capacitance to ground; the networks have no coupling capacitors",
    ));
    Ok((out, diags))
}

fn diagnostic(d: &Design, issue: &Issue, net: NetId, count: u32) -> Diagnostic {
    let name = d.names.get(d.nets.name.get(net.raw()).raw());
    let who = if count > 1 {
        format!("net {name} and {} more", count - 1)
    } else {
        format!("net {name}")
    };
    let what = &issue.what;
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
            format!("{who}: a pin or I/O pin has no point and is not a node"),
        ),
    };
    Diagnostic::new(code, text)
}
