//! `init`: die, core, rows and I/O pins from the cell area.
//!
//! Core area is the sum of the cell instance areas over the utilisation. The core is cut to
//! the aspect ratio, rounded up to whole sites in x and whole rows in y; the die adds the
//! margin on each side.
//!
//! Provenance. The row form follows the LEF/DEF 5.8 Language Reference (March 2020): the DEF
//! `Rows` statement is on p. 604, where `origX origY` is "the location of the first site in
//! the row". That the location is the lower-left corner of the first site is our inference
//! from the `ROW` example of Figure 1-18 (p. 75), not a statement of the text. For horizontal
//! standard cell rows the text says "Applications typically create only N (or FS for flipped)
//! row orientations" (chapter 1, the lead-in before Example 1-6, p. 43). Starting the
//! alternation with `N` on the bottom row is our convention, not a cited rule. Also our
//! conventions, proposed and not published: the margin rounding up to whole sites and rows,
//! the even spread of the I/O pins over their slots (see [`crate::io_pins`]), pin orientation
//! `N`, a square pin shape of the layer width and the status `Placed`. The pin slots (edge,
//! layer per edge direction, spacing in tracks, corner keep-out) and their defaults follow the
//! reference pin placer, see [`crate::io_pins`].

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{InstId, LayerId, PortId};
use sc_core::names::NameLookup;
use sc_db::library::{Direction, Layer, LayerKind, MasterClass, Site, SiteClass};
use sc_db::{Design, MasterRef, OverlayPin, OverlayRow, PlacementOverlay, Snapshot};

use crate::codes;
use crate::io_pins::{EdgeLayer, SlotRules, pin_shape, slot_counts, spread};

/// The default minimum spacing of I/O pins in tracks, from the user guide of the reference pin
/// placer (`OpenROAD` `place_pins`, commit `6556255d`): "the length of two routing tracks between
/// each pin".
pub const DEFAULT_IO_MIN_SPACING_TRACKS: u32 = 2;

/// The default corner keep-out in tracks of the edge layer, at most
/// [`DEFAULT_IO_CORNER_KEEPOUT_MAX_UM`]: the source of the reference pin placer at commit
/// `6556255d` (`num_tracks_offset_` in `src/ppl/include/ppl/IOPlacer.h`, applied in
/// `IOPlacer::findLayerSlots`). Its user guide gives no value.
pub const DEFAULT_IO_CORNER_KEEPOUT_TRACKS: i64 = 15;

/// The cap of the default corner keep-out in microns, from the same source.
pub const DEFAULT_IO_CORNER_KEEPOUT_MAX_UM: i64 = 1;

/// The parameters of [`init`]. Utilisation, aspect ratio and margin have no default: no
/// published default exists. The I/O pin rules take the defaults of the reference pin placer,
/// each reported as the note `FLP0045`.
#[derive(Clone, Debug)]
pub struct InitParams {
    /// Sum of the cell instance areas over the core area, above 0 and at most 1. The core is
    /// rounded up to whole sites and rows, so the built value is a little lower.
    pub utilisation: f64,
    /// Core height over core width, above 0.
    pub aspect_ratio: f64,
    /// Space between core and die edge in microns, 0 or more. It is rounded up to whole DBU and
    /// then up to whole sites in x and whole rows in y, so it is never below the request.
    pub core_margin_um: f64,
    /// The row site. `None` takes the only `CORE` site of the library set.
    pub site: Option<String>,
    /// A routing layer of the I/O pins. A layer whose tracks run vertically serves the bottom
    /// and top edges, a horizontal one the left and right edges; the other edges take the next
    /// routing layer above it, which must have the other direction (`FLP0046`).
    pub io_layer: String,
    /// The boundary the I/O pins sit on. `None`: the die.
    pub io_edge: Option<IoEdge>,
    /// The minimum spacing between I/O pins in tracks, above 0. `None`:
    /// [`DEFAULT_IO_MIN_SPACING_TRACKS`].
    pub io_min_spacing_tracks: Option<u32>,
    /// The distance from each corner, in microns, that holds no I/O pin, 0 or more. `None`:
    /// [`DEFAULT_IO_CORNER_KEEPOUT_TRACKS`] tracks of the edge layer, at most
    /// [`DEFAULT_IO_CORNER_KEEPOUT_MAX_UM`] micron.
    pub io_corner_keepout_um: Option<f64>,
    /// What to do with instances of a block master. `None`: the design must have none
    /// (`FLP0005`).
    pub macros: Option<MacroMode>,
}

/// The boundary of the I/O pins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoEdge {
    /// The die edge, the default of the reference pin placer.
    Die,
    /// The core edge.
    Core,
}

/// How `init` treats the instances of block masters (macros).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacroMode {
    /// The area counts towards the core; the placer moves the macros.
    Movable,
    /// The area counts towards the core and the macros are placed and fixed along the bottom
    /// edge of the core: left to right, in instance order, on the site grid, in shelves of
    /// whole rows. A proposed convention, not a published one.
    Fixed,
}

/// A macro that `init` places.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroPlacement {
    /// The instance.
    pub inst: InstId,
    /// The lower-left corner.
    pub at: Point,
}

/// One placement row to add.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowSpec {
    /// Row name.
    pub name: String,
    /// Site name.
    pub site: String,
    /// Lower-left corner of the first site.
    pub origin: Point,
    /// `N` or `FS`.
    pub orient: Orient,
    /// Number of sites.
    pub count: u32,
    /// Distance between sites.
    pub step: Point,
}

/// One I/O pin to place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IoPlacement {
    /// The top-module port.
    pub port: PortId,
    /// The pin location, on the pin boundary (die or core).
    pub at: Point,
    /// The pin orientation.
    pub orient: Orient,
    /// The pin layer: that of the edge.
    pub layer: LayerId,
    /// The pin shape relative to `at`: a square of the layer width reaching into the boundary.
    pub shape: Rect,
}

/// The floorplan to apply.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The die.
    pub die: Rect,
    /// The core: the area the rows cover.
    pub core: Rect,
    /// Rows from the bottom.
    pub rows: Vec<RowSpec>,
    /// The layer of the I/O pins on the bottom and top edges (vertical tracks).
    pub io_layer_bottom_top: LayerId,
    /// The layer of the I/O pins on the left and right edges (horizontal tracks).
    pub io_layer_left_right: LayerId,
    /// One placement per top port, in port ID order.
    pub io: Vec<IoPlacement>,
    /// The sum of the standard cell instance areas in square DBU.
    pub cell_area_dbu2: i128,
    /// The sum of the block (macro) instance areas in square DBU.
    pub macro_area_dbu2: i128,
    /// The number of block instances.
    pub macro_count: u32,
    /// The names of the block masters that are abstract estimated views, sorted, without
    /// repeats.
    pub estimated_masters: Vec<String>,
    /// The macros placed and fixed, for [`MacroMode::Fixed`]; empty otherwise.
    pub macros: Vec<MacroPlacement>,
    /// Notes for the caller to report.
    pub notes: Vec<Diagnostic>,
}

/// Plans the floorplan of the top module. Nothing changes the design.
///
/// # Errors
/// `FLP0001` to `FLP0014` and `FLP0046` to `FLP0048`, see [`crate::codes::CODES`]. The checks
/// run in the order of the codes' causes: parameters, library, top module, existing floorplan,
/// site, layers, instances, size, pins.
pub fn init(snap: &Snapshot, p: &InitParams) -> Result<Plan, Diagnostic> {
    plan_scope(snap, p, Scope::Committed)
}

/// Plans the floorplan of the whole hierarchy for a trial placement: the area is the sum over
/// the leaf instances of every module the top module reaches, module instances are walked
/// (not `FLP0006`, not `FLP0018`), and an existing die, rows or I/O pins do not matter
/// (no `FLP0004`): the plan goes to an overlay ([`Plan::overlay`]), never into the design. The
/// hierarchy must be a tree, as `design.uniquify` makes it. The I/O pins are those of the top
/// module. Nothing changes the design.
///
/// # Errors
/// As [`init`], except `FLP0004`, `FLP0006` and `FLP0018`; `FLP0044` for a module that is
/// instantiated twice.
pub fn init_flat(snap: &Snapshot, p: &InitParams) -> Result<Plan, Diagnostic> {
    plan_scope(snap, p, Scope::Flat)
}

/// Which instances a plan counts and which existing floorplan it tolerates.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The top module's own instances, on a design with no floorplan.
    Committed,
    /// The leaf instances of every module below the top; any existing floorplan.
    Flat,
}

#[allow(
    clippy::too_many_lines,
    reason = "the checks in the order of their codes, then the plan"
)]
fn plan_scope(snap: &Snapshot, p: &InitParams, scope: Scope) -> Result<Plan, Diagnostic> {
    check_params(p)?;
    let d = &snap.design;
    let libs = d
        .libs
        .as_deref()
        .ok_or_else(|| Diagnostic::new(codes::NO_LIBRARY, "the design has no library set"))?;
    let top = d
        .top
        .ok_or_else(|| Diagnostic::new(codes::NO_TOP, "the design has no top module"))?;
    if scope == Scope::Committed {
        check_empty(d)?;
    }
    let (site_name, site) = choose_site(libs.sites(), p.site.as_deref())?;
    let (layer_id, _) = choose_layer(libs, &p.io_layer)?;
    let (bt_id, lr_id) = layer_pair(libs, layer_id)?;
    let (bt, lr) = (
        &libs.layers()[bt_id.raw() as usize],
        &libs.layers()[lr_id.raw() as usize],
    );
    check_pitch(bt, lr)?;
    let areas = cell_area(d, libs, top, p.macros, scope)?;
    let area = areas.cells + areas.macros;

    let geo = Geometry::new(p, libs.dbu_per_micron(), site, site_name, area)?;
    let placed = if p.macros.is_some() {
        place_macros(&areas.blocks, &geo, site, p.macros)?
    } else {
        Vec::new()
    };
    let ports = top_ports(d, top);
    let mut notes = Vec::new();
    let rules = pin_rules(p, libs.dbu_per_micron(), bt, lr, &mut notes)?;
    let (boundary, edge_name) = match p.io_edge.unwrap_or(IoEdge::Die) {
        IoEdge::Die => (geo.die, "die"),
        IoEdge::Core => (geo.core, "core"),
    };
    let slots = spread(boundary, &rules, ports.len()).ok_or_else(|| {
        let c = slot_counts(boundary, &rules);
        Diagnostic::new(
            codes::IO_SLOTS,
            format!(
                "{} ports need as many pin slots; the {edge_name} edges hold {} (bottom and top on {}: {} each, left and right on {}: {} each) at a spacing of {} tracks and corner keep-outs of {} and {} DBU",
                ports.len(),
                c.iter().sum::<u64>(),
                bt.name,
                c[0],
                lr.name,
                c[1],
                rules.min_tracks,
                rules.bottom_top.keepout,
                rules.left_right.keepout,
            ),
        )
    })?;
    let mut seen: BTreeMap<Point, PortId> = BTreeMap::new();
    for (&port, s) in ports.iter().zip(&slots) {
        if let Some(first) = seen.insert(s.at, port) {
            return Err(Diagnostic::new(
                codes::PIN_COLLISION,
                format!(
                    "ports {} and {} both land on ({}, {}), a corner of two edges; layers {} and {} with corner keep-outs of {} and {} DBU",
                    port_label(d, first),
                    port_label(d, port),
                    s.at.x,
                    s.at.y,
                    bt.name,
                    lr.name,
                    rules.bottom_top.keepout,
                    rules.left_right.keepout,
                ),
            ));
        }
    }
    let io = ports
        .iter()
        .zip(slots)
        .map(|(&port, s)| {
            let (layer, width) = if s.edge.along_x() {
                (bt_id, bt.width)
            } else {
                (lr_id, lr.width)
            };
            IoPlacement {
                port,
                at: s.at,
                orient: Orient::N,
                layer,
                shape: pin_shape(s.edge, width),
            }
        })
        .collect();
    if !areas.estimated.is_empty() {
        notes.push(Diagnostic::new(
            codes::ESTIMATED_MACROS,
            format!(
                "{} macro instances are abstract estimated views ({}); their area comes from a fitted model, not from a layout",
                areas.blocks.iter().filter(|b| b.estimated).count(),
                areas.estimated.join(", ")
            ),
        ));
    }
    Ok(Plan {
        die: geo.die,
        core: geo.core,
        rows: geo.rows,
        io_layer_bottom_top: bt_id,
        io_layer_left_right: lr_id,
        io,
        cell_area_dbu2: areas.cells,
        macro_area_dbu2: areas.macros,
        macro_count: u32::try_from(areas.blocks.len()).unwrap_or(u32::MAX),
        estimated_masters: areas.estimated,
        macros: placed,
        notes,
    })
}

/// Core, die and rows of a plan.
struct Geometry {
    core: Rect,
    die: Rect,
    rows: Vec<RowSpec>,
}

impl Geometry {
    fn new(
        p: &InitParams,
        dbu_per_micron: u32,
        site: &Site,
        site_name: &str,
        area: i128,
    ) -> Result<Geometry, Diagnostic> {
        let (site_w, site_h) = (i64::from(site.size.x), i64::from(site.size.y));
        if site_w <= 0 || site_h <= 0 {
            return Err(Diagnostic::new(
                codes::SITE_SIZE,
                format!(
                    "site {site_name} has the size {site_w} by {site_h} DBU; a row needs a positive size"
                ),
            ));
        }
        let too_large = || {
            Diagnostic::new(
                codes::TOO_LARGE,
                format!(
                    "the die for a cell area of {area} square DBU at utilisation {} does not fit the coordinate range",
                    p.utilisation
                ),
            )
        };
        let margin = margin_dbu(p.core_margin_um, dbu_per_micron).ok_or_else(|| {
            Diagnostic::new(
                codes::MARGIN_RANGE,
                format!(
                    "core_margin_um {} is more than the largest coordinate at {dbu_per_micron} DBU per micron",
                    p.core_margin_um
                ),
            )
        })?;
        let (margin_x, margin_y) = (
            (margin + site_w - 1) / site_w * site_w,
            (margin + site_h - 1) / site_h * site_h,
        );

        // The core size is the only step through f64. An f64 keeps 53 bits, so an area above
        // 2^53 square DBU is rounded to a relative error of 2^-53, about 1e-16, far below
        // one site in any core that fits the coordinate range.
        #[allow(
            clippy::cast_precision_loss,
            reason = "the relative error 2^-53 is far below one site"
        )]
        let core_area = area as f64 / p.utilisation;
        let width = (core_area / p.aspect_ratio).sqrt();
        let height = width * p.aspect_ratio;
        // A positive width and height give at least one site and one row.
        let sites = whole((width / f64::from(site.size.x)).ceil()).ok_or_else(too_large)?;
        let rows = whole((height / f64::from(site.size.y)).ceil()).ok_or_else(too_large)?;
        check_rows(rows, area, p.aspect_ratio, p.utilisation)?;
        let (core_hi_x, core_hi_y) = (margin_x + sites * site_w, margin_y + rows * site_h);
        let core = Rect {
            lo: Point {
                x: fit(margin_x).ok_or_else(too_large)?,
                y: fit(margin_y).ok_or_else(too_large)?,
            },
            hi: Point {
                x: fit(core_hi_x).ok_or_else(too_large)?,
                y: fit(core_hi_y).ok_or_else(too_large)?,
            },
        };
        let die = Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point {
                x: fit(core_hi_x + margin_x).ok_or_else(too_large)?,
                y: fit(core_hi_y + margin_y).ok_or_else(too_large)?,
            },
        };
        let count = u32::try_from(sites).map_err(|_| too_large())?;
        let rows = (0..rows)
            .map(|k| {
                Ok(RowSpec {
                    name: format!("ROW_{k}"),
                    site: site_name.to_owned(),
                    origin: Point {
                        x: core.lo.x,
                        y: fit(margin_y + k * site_h).ok_or_else(too_large)?,
                    },
                    orient: if k % 2 == 0 { Orient::N } else { Orient::FS },
                    count,
                    step: Point {
                        x: site.size.x,
                        y: 0,
                    },
                })
            })
            .collect::<Result<Vec<_>, Diagnostic>>()?;
        Ok(Geometry { core, die, rows })
    }
}

fn check_params(p: &InitParams) -> Result<(), Diagnostic> {
    let bad = |name: &str, v: f64, want: &str| {
        Err(Diagnostic::new(
            codes::BAD_PARAM,
            format!("parameter {name} is {v}; it must be {want}"),
        ))
    };
    if !(p.utilisation > 0.0 && p.utilisation <= 1.0) {
        return bad("utilisation", p.utilisation, "above 0 and at most 1");
    }
    if !(p.aspect_ratio > 0.0 && p.aspect_ratio.is_finite()) {
        return bad("aspect_ratio", p.aspect_ratio, "a finite number above 0");
    }
    if !(p.core_margin_um >= 0.0 && p.core_margin_um.is_finite()) {
        return bad(
            "core_margin_um",
            p.core_margin_um,
            "a finite number, 0 or more",
        );
    }
    if p.io_min_spacing_tracks == Some(0) {
        return bad("io_min_spacing_tracks", 0.0, "above 0");
    }
    if let Some(k) = p.io_corner_keepout_um
        && !(k >= 0.0 && k.is_finite())
    {
        return bad("io_corner_keepout_um", k, "a finite number, 0 or more");
    }
    Ok(())
}

/// A direction in lower case, or `none`.
fn direction_name(d: Option<Direction>) -> &'static str {
    match d {
        Some(Direction::Horizontal) => "horizontal",
        Some(Direction::Vertical) => "vertical",
        Some(Direction::Diag45) => "diag45",
        Some(Direction::Diag135) => "diag135",
        None => "none",
    }
}

/// The layers of the bottom and top edges (vertical tracks) and of the left and right edges
/// (horizontal tracks): `io` and the next routing layer above it, which must have the other
/// preferred direction (`FLP0046`).
fn layer_pair(libs: &sc_db::LibSet, io: LayerId) -> Result<(LayerId, LayerId), Diagnostic> {
    let layers = libs.layers();
    let l = &layers[io.raw() as usize];
    let fail = |why: String| {
        Diagnostic::new(
            codes::IO_LAYER_PAIR,
            format!(
                "io_layer {} serves one edge direction and the other takes the next routing layer above it; {why}",
                l.name
            ),
        )
    };
    if !matches!(
        l.direction,
        Some(Direction::Horizontal | Direction::Vertical)
    ) {
        return Err(fail(format!(
            "{} has the direction {}, not horizontal or vertical",
            l.name,
            direction_name(l.direction)
        )));
    }
    let above = layers
        .iter()
        .enumerate()
        .skip(io.raw() as usize + 1)
        .find(|(_, x)| x.kind == LayerKind::Routing);
    let Some((i, next)) = above else {
        return Err(fail(format!("no routing layer is above {}", l.name)));
    };
    let next_id = LayerId::new(u32::try_from(i).map_err(|_| fail("too many layers".into()))?);
    match (l.direction, next.direction) {
        (Some(Direction::Vertical), Some(Direction::Horizontal)) => Ok((io, next_id)),
        (Some(Direction::Horizontal), Some(Direction::Vertical)) => Ok((next_id, io)),
        _ => Err(fail(format!(
            "the next routing layer {} has the direction {}, and {} has {}",
            next.name,
            direction_name(next.direction),
            l.name,
            direction_name(l.direction)
        ))),
    }
}

/// The layer of the bottom and top edges needs a pitch along x, that of the left and right
/// edges one along y (`FLP0047`).
fn check_pitch(bt: &Layer, lr: &Layer) -> Result<(), Diagnostic> {
    for (l, along, pitch) in [(bt, "x", bt.pitch.x), (lr, "y", lr.pitch.y)] {
        if pitch <= 0 {
            return Err(Diagnostic::new(
                codes::IO_PITCH,
                format!(
                    "I/O pin layer {} has the track pitch {pitch} DBU along {along}, the direction of its edges; pin slots need a pitch above 0",
                    l.name
                ),
            ));
        }
    }
    Ok(())
}

/// The slot rules of the pins, with one note `FLP0045` per rule that takes its default.
fn pin_rules(
    p: &InitParams,
    dbu_per_micron: u32,
    bt: &Layer,
    lr: &Layer,
    notes: &mut Vec<Diagnostic>,
) -> Result<SlotRules, Diagnostic> {
    if p.io_edge.is_none() {
        notes.push(Diagnostic::new(
            codes::IO_DEFAULT,
            "io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer",
        ));
    }
    let tracks = p.io_min_spacing_tracks.unwrap_or_else(|| {
        notes.push(Diagnostic::new(
            codes::IO_DEFAULT,
            format!(
                "io_min_spacing_tracks is not given: {DEFAULT_IO_MIN_SPACING_TRACKS} tracks between I/O pins, the default of the reference pin placer"
            ),
        ));
        DEFAULT_IO_MIN_SPACING_TRACKS
    });
    let (bt_pitch, lr_pitch) = (i64::from(bt.pitch.x), i64::from(lr.pitch.y));
    let (bt_keep, lr_keep) = if let Some(k) = p.io_corner_keepout_um {
        let v = margin_dbu(k, dbu_per_micron).ok_or_else(|| {
            Diagnostic::new(
                codes::BAD_PARAM,
                format!(
                    "parameter io_corner_keepout_um is {k}; it must be at most the largest coordinate at {dbu_per_micron} DBU per micron"
                ),
            )
        })?;
        (v, v)
    } else {
        let cap = DEFAULT_IO_CORNER_KEEPOUT_MAX_UM * i64::from(dbu_per_micron);
        let bt_keep = (DEFAULT_IO_CORNER_KEEPOUT_TRACKS * bt_pitch).min(cap);
        let lr_keep = (DEFAULT_IO_CORNER_KEEPOUT_TRACKS * lr_pitch).min(cap);
        notes.push(Diagnostic::new(
            codes::IO_DEFAULT,
            format!(
                "io_corner_keepout_um is not given: {DEFAULT_IO_CORNER_KEEPOUT_TRACKS} tracks, at most {DEFAULT_IO_CORNER_KEEPOUT_MAX_UM} micron, the default of the reference pin placer: {bt_keep} DBU on {} (bottom and top), {lr_keep} DBU on {} (left and right)",
                bt.name, lr.name
            ),
        ));
        (bt_keep, lr_keep)
    };
    Ok(SlotRules {
        bottom_top: EdgeLayer {
            pitch: bt_pitch,
            offset: i64::from(bt.offset.x),
            width: i64::from(bt.width.max(0)),
            keepout: bt_keep,
        },
        left_right: EdgeLayer {
            pitch: lr_pitch,
            offset: i64::from(lr.offset.y),
            width: i64::from(lr.width.max(0)),
            keepout: lr_keep,
        },
        min_tracks: i64::from(tracks),
    })
}

/// The design has no die, no live row and no live I/O pin.
fn check_empty(d: &Design) -> Result<(), Diagnostic> {
    let rows = (0..d.rows.len()).filter(|&i| *d.rows.alive.get(i)).count();
    let pins = (0..d.io_pins.len())
        .filter(|&i| *d.io_pins.alive.get(i))
        .count();
    if d.die.is_some() || rows > 0 || pins > 0 {
        return Err(Diagnostic::new(
            codes::EXISTING,
            format!(
                "the design already has a floorplan (die: {}, rows: {rows}, I/O pins: {pins}); remove it first or skip this step",
                if d.die.is_some() { "yes" } else { "no" },
            ),
        ));
    }
    Ok(())
}

fn choose_site<'a>(
    sites: &'a [Site],
    want: Option<&str>,
) -> Result<(&'a str, &'a Site), Diagnostic> {
    let core: Vec<&Site> = sites
        .iter()
        .filter(|s| s.class == SiteClass::Core)
        .collect();
    let list = || {
        if core.is_empty() {
            "none".to_owned()
        } else {
            core.iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    let found = match want {
        Some(name) => core.iter().find(|s| s.name == name),
        None if core.len() == 1 => core.first(),
        None => None,
    };
    found.map(|s| (s.name.as_str(), *s)).ok_or_else(|| {
        let why = match want {
            Some(name) => format!("site {name} is not a CORE site of the library set"),
            None => format!("{} CORE sites; name one in `site`", core.len()),
        };
        Diagnostic::new(codes::SITE, format!("{why}; CORE sites: {}", list()))
    })
}

fn choose_layer<'a>(
    libs: &'a sc_db::LibSet,
    name: &str,
) -> Result<(LayerId, &'a sc_db::library::Layer), Diagnostic> {
    let routing = || {
        libs.layers()
            .iter()
            .filter(|l| l.kind == LayerKind::Routing)
            .map(|l| l.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let id = libs.layer(name).filter(|&id| {
        libs.layers()
            .get(id.raw() as usize)
            .is_some_and(|l| l.kind == LayerKind::Routing)
    });
    match id {
        Some(id) => Ok((id, &libs.layers()[id.raw() as usize])),
        None => Err(Diagnostic::new(
            codes::IO_LAYER,
            format!(
                "io_layer {name} is not a routing layer of the library set; routing layers: {}",
                routing()
            ),
        )),
    }
}

/// A block instance.
struct Block {
    inst: InstId,
    name: String,
    master: String,
    size: Point,
    estimated: bool,
}

/// The areas of the top module's instances.
struct Areas {
    /// Standard cells, in square DBU.
    cells: i128,
    /// Blocks, in square DBU.
    macros: i128,
    /// The block instances, in instance order.
    blocks: Vec<Block>,
    /// The estimated block masters, sorted.
    estimated: Vec<String>,
}

/// The sum of the cell instance areas of the top module in square DBU, and the blocks apart.
/// An instance of a pad, cover or ring master, of a block master when `macros` is `None`, or of
/// a module is an error, so no area is left out.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the instances, then one check per cause"
)]
fn cell_area(
    d: &Design,
    libs: &sc_db::LibSet,
    top: sc_core::id::ModuleId,
    macros: Option<MacroMode>,
    scope: Scope,
) -> Result<Areas, Diagnostic> {
    // The modules whose instances count: the top module, or every module it reaches.
    let reached: Option<Vec<Option<String>>> = if scope == Scope::Flat {
        Some(sc_db::hier::module_prefixes(d).map_err(|s| {
            Diagnostic::new(
                codes::SHARED_MODULE,
                format!(
                    "instance {} is a second instance of module {} ({} in all); run design.uniquify before a trial floorplan",
                    s.inst, s.module, s.count
                ),
            )
        })?)
    } else {
        None
    };
    let mut area: i128 = 0;
    let mut block_area: i128 = 0;
    let mut cells = 0_u64;
    let mut rejected: Vec<String> = Vec::new();
    let mut modules: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let record = d.ext::<sc_db::HierRecord>(&sc_db::HIER);
    let mut blocks: Vec<Block> = Vec::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let parent = *d.insts.parent.get(i);
        let counted = match &reached {
            Some(r) => r[parent.index()].is_some(),
            None => parent == top,
        };
        if !counted {
            continue;
        }
        let name = d.name(*d.insts.name.get(i));
        match *d.insts.master.get(i) {
            MasterRef::Module(_) if scope == Scope::Flat => {}
            MasterRef::Module(m) => {
                let module = d.name(*d.modules.name.get(m.raw()));
                match record.and_then(|r| r.keep_of(module)) {
                    Some(k) => kept.push(format!("{name} (module {module}, kept as {k:?})")),
                    None => modules.push(name.to_owned()),
                }
            }
            MasterRef::LibCell(c) => {
                let m = libs.master(c);
                match m.class {
                    MasterClass::Block if macros.is_some() => {
                        block_area += i128::from(m.size.x) * i128::from(m.size.y);
                        blocks.push(Block {
                            inst: InstId::new(i),
                            name: name.to_owned(),
                            master: m.name.clone(),
                            size: m.size,
                            estimated: m.estimated,
                        });
                    }
                    MasterClass::Block
                    | MasterClass::Pad
                    | MasterClass::Cover
                    | MasterClass::Ring => {
                        rejected.push(format!("{name} ({}, {:?})", m.name, m.class));
                    }
                    _ => {
                        cells += 1;
                        area += i128::from(m.size.x) * i128::from(m.size.y);
                    }
                }
            }
        }
    }
    if let Some(first) = modules.first() {
        return Err(Diagnostic::new(
            codes::HIERARCHICAL,
            format!(
                "instance {first} is an instance of a module; {} such instances; flatten the design first",
                modules.len()
            ),
        ));
    }
    if let Some(first) = kept.first() {
        return Err(Diagnostic::new(
            codes::KEPT,
            format!(
                "instance {first} is of a kept definition and has no block master; {} such instances; clear the marker with design.keep and flatten again",
                kept.len()
            ),
        ));
    }
    if let Some(first) = rejected.first() {
        return Err(Diagnostic::new(
            codes::MACRO,
            format!(
                "instance {first} is not a row-based standard cell; {} such instances; remove them from the netlist{}",
                rejected.len(),
                if macros.is_some() {
                    ""
                } else {
                    ", or set `macros` to place block masters"
                }
            ),
        ));
    }
    if (cells == 0 && blocks.is_empty()) || area + block_area <= 0 {
        return Err(Diagnostic::new(
            codes::NO_AREA,
            "the top module has no cell instance with an area",
        ));
    }
    let mut estimated: Vec<String> = blocks
        .iter()
        .filter(|b| b.estimated)
        .map(|b| b.master.clone())
        .collect();
    estimated.sort();
    estimated.dedup();
    Ok(Areas {
        cells: area,
        macros: block_area,
        blocks,
        estimated,
    })
}

/// Checks that every block fits the core and, for [`MacroMode::Fixed`], packs them in shelves
/// along the bottom edge.
fn place_macros(
    blocks: &[Block],
    geo: &Geometry,
    site: &Site,
    mode: Option<MacroMode>,
) -> Result<Vec<MacroPlacement>, Diagnostic> {
    let (core_w, core_h) = (
        i64::from(geo.core.hi.x) - i64::from(geo.core.lo.x),
        i64::from(geo.core.hi.y) - i64::from(geo.core.lo.y),
    );
    let too_big = |b: &Block, why: &str| {
        Diagnostic::new(
            codes::MACRO_FIT,
            format!(
                "block {} ({}, {} by {} DBU) {why} the core of {core_w} by {core_h} DBU; lower the utilisation or change the aspect ratio",
                b.name, b.master, b.size.x, b.size.y
            ),
        )
    };
    for b in blocks {
        if i64::from(b.size.x) > core_w || i64::from(b.size.y) > core_h {
            return Err(too_big(b, "is larger than"));
        }
    }
    if mode != Some(MacroMode::Fixed) {
        return Ok(Vec::new());
    }
    let (site_w, row_h) = (i64::from(site.size.x), i64::from(site.size.y));
    let whole_units = |v: i64, unit: i64| (v + unit - 1) / unit * unit;
    let (x0, y0) = (i64::from(geo.core.lo.x), i64::from(geo.core.lo.y));
    let (mut x, mut y, mut shelf_h) = (x0, y0, 0_i64);
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        let (w, h) = (i64::from(b.size.x), i64::from(b.size.y));
        if x + w > x0 + core_w {
            // A new shelf above the tallest macro of this one.
            y += whole_units(shelf_h, row_h);
            x = x0;
            shelf_h = 0;
        }
        if x + w > x0 + core_w || y + h > y0 + core_h {
            return Err(too_big(b, "does not fit, with the macros before it, in"));
        }
        out.push(MacroPlacement {
            inst: b.inst,
            at: Point {
                x: fit(x).ok_or_else(|| too_big(b, "is outside the coordinate range of"))?,
                y: fit(y).ok_or_else(|| too_big(b, "is outside the coordinate range of"))?,
            },
        });
        x += whole_units(w, site_w);
        shelf_h = shelf_h.max(h);
    }
    Ok(out)
}

/// The live ports of the top module in port ID order.
fn top_ports(d: &Design, top: sc_core::id::ModuleId) -> Vec<PortId> {
    (0..d.ports.len())
        .filter(|&i| *d.ports.alive.get(i) && *d.ports.module.get(i) == top)
        .map(PortId::new)
        .collect()
}

fn port_label(d: &Design, id: PortId) -> String {
    let name = d.name(*d.ports.name.get(id.raw()));
    match d.ports.bit_of(id) {
        Some(b) => format!("{name}[{b}]"),
        None => name.to_owned(),
    }
}

/// The most rows a plan may have. See the design page for the memory per row and the largest
/// real die this leaves room for.
pub const MAX_ROWS: i64 = 100_000;

fn check_rows(
    rows: i64,
    area: i128,
    aspect_ratio: f64,
    utilisation: f64,
) -> Result<(), Diagnostic> {
    if rows > MAX_ROWS {
        return Err(Diagnostic::new(
            codes::TOO_MANY_ROWS,
            format!(
                "the core would have {rows} rows, more than the cap of {MAX_ROWS} (cell area {area} square DBU, utilisation {utilisation}, aspect ratio {aspect_ratio}, height over width)"
            ),
        ));
    }
    Ok(())
}

/// The margin in whole DBU, rounded up so it is never below `um`. A product within
/// `1e-9 * dbu_per_micron` of a whole number counts as that number, which absorbs the error of
/// the multiplication (the tolerance of `DbuPerMicron::to_dbu`). `None` when above `i32::MAX`.
fn margin_dbu(um: f64, dbu_per_micron: u32) -> Option<i64> {
    let scale = f64::from(dbu_per_micron);
    let raw = um * scale;
    let near = raw.round_ties_even();
    whole(if (raw - near).abs() <= 1e-9 * scale {
        near
    } else {
        raw.ceil()
    })
}

/// `v` as a whole number of DBU, or `None` when it is not finite or not below the `i32` range.
#[allow(clippy::cast_possible_truncation, reason = "range checked just before")]
fn whole(v: f64) -> Option<i64> {
    let r = v.round_ties_even();
    (r >= 0.0 && r <= f64::from(Dbu::MAX)).then_some(r as i64)
}

fn fit(v: i64) -> Option<Dbu> {
    Dbu::try_from(v).ok()
}

impl Plan {
    /// The floorplan as an overlay for a design of `generation` with `insts` instance slots,
    /// none placed: the rows, the I/O
    /// pins (each with the plan's pin shape) and the die and core. The design is not touched.
    #[must_use]
    pub fn overlay(&self, insts: usize, generation: u32) -> PlacementOverlay {
        let rows = self
            .rows
            .iter()
            .map(|r| OverlayRow {
                name: r.name.clone(),
                site: r.site.clone(),
                origin: r.origin,
                orient: r.orient,
                count: r.count,
                step: r.step,
            })
            .collect();
        let io = self
            .io
            .iter()
            .map(|p| OverlayPin {
                port: p.port,
                at: p.at,
                orient: p.orient,
                shape: p.shape,
            })
            .collect();
        PlacementOverlay::new(self.die, self.core, rows, io, insts, generation)
    }
}

#[cfg(test)]
mod flat_tests;
#[cfg(test)]
mod tests;
