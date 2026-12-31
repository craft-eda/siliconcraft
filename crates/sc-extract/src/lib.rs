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

mod cap;
pub mod codes;
mod diag;
mod network;
pub mod probe;
pub mod terms;

use std::collections::BTreeMap;

use rstar::RTree;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Rect, turn_rect};
use sc_core::id::{IoPinId, LayerId, NetId, PinId, SegId, ViaId};
use sc_db::{Design, RcNet, RouteKind, Snapshot};
use sc_kernel::{Job, csr_from_pairs, try_map, try_map_costed};
use sc_rcx_rules::{Context, Rules};

pub use codes::CODES;
pub use terms::{Group, Terms};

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
    pub via_r: Option<f64>,
    /// The size of a cell of the context grid of the layer along x and along y, in database
    /// units: the pitch across the tracks and the default width along them.
    pub grid: (i64, i64),
    /// The track pitch across the tracks of the layer and the offset of its first track on x
    /// and on y, in database units.
    pub pitch: i64,
    pub offset: (i64, i64),
    /// How far a neighbour on this layer pairs with a wire: `cc_model` tracks of the pitch
    /// (`ccThreshold`, `extCC.cpp:695-696`), the largest spacing of the tables for a layer
    /// without a pitch (`EXT0115`).
    pub window: i64,
}

/// The layers and the largest spacing of the tables.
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
}

/// The cell of the context grid of a layer along x and along y: the pitch across the tracks and
/// the width along them (`initSearchForNets` and `initPlanes` of `OpenRCX`), 1 where the library
/// gives no value, with a note.
fn grid_of(l: &sc_db::library::model::Layer, notes: &mut Vec<Diagnostic>) -> (i64, i64) {
    use sc_db::library::model::Direction;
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
}

/// A problem found while extracting one net.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Issue {
    kind: IssueKind,
    /// What it is about (layer, context, via); empty when the kind says it all.
    what: String,
    /// More about the first occurrence (a pin name, a count); not part of the fold key.
    detail: String,
}

impl Issue {
    pub(crate) fn new(kind: IssueKind, what: String) -> Self {
        Self {
            kind,
            what,
            detail: String::new(),
        }
    }

    pub(crate) fn with_detail(mut self, detail: String) -> Self {
        self.detail = detail;
        self
    }
}

/// The result of one net.
struct NetOut {
    rc: Option<RcNet>,
    terms: Terms,
    issues: Vec<Issue>,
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
                name: l.name.clone(),
                metal,
                r_per_um: l.r_kohm_per_um,
                res_rules,
                width: l.width,
                via_r: l.via_r_kohm,
                grid: if metal.is_some() {
                    grid_of(l, &mut notes)
                } else {
                    (1, 1)
                },
                pitch: match l.direction {
                    Some(sc_db::library::model::Direction::Horizontal) => i64::from(l.pitch.y),
                    Some(sc_db::library::model::Direction::Vertical) => i64::from(l.pitch.x),
                    _ => i64::from(l.pitch.x.min(l.pitch.y)),
                },
                offset: (i64::from(l.offset.x), i64::from(l.offset.y)),
                window: 0,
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
    let mut metals: Vec<(u8, usize)> = layers
        .iter()
        .enumerate()
        .filter_map(|(i, l)| Some((l.metal?, i)))
        .collect();
    metals.sort_unstable();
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

/// The networks of an extraction with the capacitance of each net by term, in net order.
pub type ExtractedTerms = (Extracted, Vec<(NetId, Terms)>);

/// The shapes and pins of every net, and the nets that have wiring, in net order.
struct ByNet {
    segs: sc_db::Csr<SegId>,
    vias: sc_db::Csr<ViaId>,
    pins: sc_db::Csr<PinId>,
    ios: sc_db::Csr<u32>,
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

/// Folds the results of the nets, in net order, into the networks, the terms and the diagnostics.
fn fold_outs(d: &Design, nets: &[NetId], outs: Vec<NetOut>, tech: &Tech) -> ExtractedTerms {
    let mut out = Vec::new();
    let mut all_terms = Vec::new();
    let mut folded: BTreeMap<(IssueKind, String), (usize, NetId, u32, String)> = BTreeMap::new();
    for (order, (net, o)) in nets.iter().zip(outs).enumerate() {
        for issue in o.issues {
            let e =
                folded
                    .entry((issue.kind, issue.what))
                    .or_insert((order, *net, 0, issue.detail));
            e.2 += 1;
        }
        if let Some(rc) = o.rc {
            out.push((*net, rc));
            all_terms.push((*net, o.terms));
        }
    }
    let mut diags: Vec<(usize, Diagnostic)> = folded
        .into_iter()
        .map(|((kind, what), (order, net, count, detail))| {
            let issue = Issue { kind, what, detail };
            (order, diagnostic(d, &issue, net, count))
        })
        .collect();
    diags.sort_by_key(|(order, _)| *order);
    let mut diags: Vec<Diagnostic> = diags.into_iter().map(|(_, x)| x).collect();
    diags.extend(tech.notes.iter().cloned());
    diags.push(Diagnostic::new(
        codes::EXT0108,
        "coupling capacitance is added to the capacitance to ground; the networks have no coupling capacitors",
    ));
    ((out, diags), all_terms)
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

    let n_nets = d.nets.len() as usize;
    let by = by_net(d, n_nets)?;
    let nets = by.nets.clone();

    let index = neighbour_index(d, &tech)?;

    let (lib_vias, design_vias) = sc_drc::extract::via_shapes(d, libs);
    let via_tables = network::ViaTables {
        lib: lib_vias,
        design: design_vias,
    };
    // The diagonal capacitance of every wire, by the net that has it.
    let diag = diag::pass(&tech, rules, &index, n_nets)?;
    let shared = NetShared {
        d,
        tech: &tech,
        rules,
        index: &index,
        via_tables: &via_tables,
        by: &by,
        diag: &diag,
        probe,
    };
    let outs = try_map_costed(
        &nets,
        |n| {
            let i = n.index();
            (by.segs.row(i).len() + by.vias.row(i).len() + by.pins.row(i).len()) as u64
        },
        |_, &net| {
            let i = net.index();
            job.charge((by.segs.row(i).len() + by.vias.row(i).len() + 1) as u64)?;
            Ok(net_out(&shared, net))
        },
    )?;

    Ok(fold_outs(d, &nets, outs, &tech))
}

/// What the work of one net reads, shared by all the nets.
struct NetShared<'a> {
    d: &'a Design,
    tech: &'a Tech,
    rules: &'a Rules,
    index: &'a cap::Index,
    via_tables: &'a network::ViaTables,
    by: &'a ByNet,
    diag: &'a sc_db::Csr<diag::DiagEntry>,
    probe: Option<&'a probe::Probe<'a>>,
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
                let rect = turn_rect(*d.io_pins.shape.get(io), *d.io_pins.orient.get(io), at)
                    .unwrap_or(Rect { lo: at, hi: at });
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
        true
    });
}

/// The network, the terms and the issues of one net.
fn net_out(sh: &NetShared<'_>, net: NetId) -> NetOut {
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
        return NetOut {
            rc: None,
            terms: Terms::default(),
            issues,
        };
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
    };
    let mut terms = Terms::default();
    let rc = network::build(&shapes, &mut issues).map(|g| {
        let gnd = cap::node_caps(
            sh.diag.row(i),
            &g,
            net,
            sh.tech,
            sh.rules,
            sh.index,
            &mut terms,
            &mut issues,
            sh.probe,
        );
        RcNet {
            nodes: g.nodes,
            res: g.res,
            gnd,
            couple: Vec::new(),
        }
    });
    merge_issues(&mut issues);
    NetOut { rc, terms, issues }
}

/// True when every shape of the net is special wiring (DEF `SPECIALNETS`): the supply grid.
fn special_only(d: &Design, segs: &[SegId], vias: &[ViaId]) -> bool {
    segs.iter()
        .all(|s| *d.segs.kind.get(s.raw()) == RouteKind::Special)
        && vias
            .iter()
            .all(|v| *d.vias.kind.get(v.raw()) == RouteKind::Special)
}

fn diagnostic(d: &Design, issue: &Issue, net: NetId, count: u32) -> Diagnostic {
    let name = d.net_name(net);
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
    };
    Diagnostic::new(code, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::geom::Point;
    use sc_db::library::model::{Direction, Layer, LayerKind};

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
