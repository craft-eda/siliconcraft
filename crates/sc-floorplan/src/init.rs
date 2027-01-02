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
//! the even spread of the I/O pins over their slots (see `sc_pins`), pin orientation
//! `N`, a square pin shape of the layer width and the status `Placed`. The pin slots (edge,
//! layer per edge direction, spacing in tracks, corner keep-out) and their defaults follow the
//! reference pin placer, see `sc_pins`. The routing tracks follow the reference floorplanner,
//! see [`crate::tracks`]; the pins take their slots on the tracks the plan makes.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::{InstId, LayerId, PortId};
use craft_core::names::NameLookup;
use craft_core::units::DbuPerMicron;
use craft_db::library::{MasterClass, Site, SiteClass};
use craft_db::{
    BlockFrames, Design, MasterRef, OverlayPin, OverlayRow, PlaceStatus, PlacementOverlay, Snapshot,
};

use crate::codes;
use crate::tracks::{self, PlannedTracks, TrackRuleUm};
use sc_pins::{PinAt, PinBoundary, PinRequest};

/// The parameters of [`init`]. Utilisation, aspect ratio and margin have no default: no
/// published default exists. The I/O pin rules (`pins`) take the defaults of `sc_pins`, each
/// reported as the note `PIN0001`.
#[derive(Clone, Debug)]
pub struct InitParams {
    /// Sum of the cell instance areas over the core area, above 0 and at most 1. The core is
    /// rounded up to whole sites and rows, so the built value is a little lower. Given with
    /// `aspect_ratio` and `core_margin_um` and without `die_um` and `core_um`.
    pub utilisation: Option<f64>,
    /// Core height over core width, above 0.
    pub aspect_ratio: Option<f64>,
    /// Space between core and die edge in microns, 0 or more. It is rounded up to whole DBU and
    /// then up to whole sites in x and whole rows in y, so it is never below the request.
    pub core_margin_um: Option<f64>,
    /// The die size `[width, height]` in microns, from the origin (0, 0). Given with `core_um`
    /// and without the three values above.
    pub die_um: Option<[f64; 2]>,
    /// The core `[x0, y0, x1, y1]` in microns, inside the die, on the site and row grid.
    pub core_um: Option<[f64; 4]>,
    /// The row site. `None` takes the only `CORE` site of the library set.
    pub site: Option<String>,
    /// The I/O pin rules: the layers of each edge direction, the boundary, the spacing and the
    /// corner keep-out (see `sc_pins::resolve`).
    pub pins: PinRequest,
    /// Whether to place the I/O pins. A trial plan ([`init_flat`]) always spreads them.
    pub io_pins: IoPins,
    /// What to do with instances of a block master. `None`: the design must have none
    /// (`FLP0005`).
    pub macros: Option<MacroMode>,
    /// The track rules (see [`crate::tracks`]). `None`: the LEF pitch and offset of every
    /// routing layer (note `FLP0045`).
    pub tracks: Option<Vec<TrackRuleUm>>,
}

/// What `init` does with the I/O pins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoPins {
    /// One pin per port without a fixed pin, spread evenly over the free slots in port order.
    Even,
    /// No pin; the pin steps place them later.
    None,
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

/// A placed pad that `init` fixes where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadPlacement {
    /// The instance.
    pub inst: InstId,
    /// The lower-left corner, as placed.
    pub at: Point,
    /// The orientation, as placed.
    pub orient: Orient,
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
    /// One placement per top port without a fixed pin, in port ID order; none for
    /// [`IoPins::None`].
    pub io: Vec<IoPlacement>,
    /// The pin geometry of the plan with the boundary and the spacing set, to store in the
    /// design.
    pub geometry: PinRequest,
    /// The fixed I/O pins the plan keeps.
    pub fixed_pins: u32,
    /// The sum of the standard cell instance areas in square DBU.
    pub cell_area_dbu2: i128,
    /// The sum of the block (macro) instance areas in square DBU.
    pub macro_area_dbu2: i128,
    /// The number of block instances.
    pub macro_count: u32,
    /// The names of the block masters that are abstract estimated views, sorted, without
    /// repeats.
    pub estimated_masters: Vec<String>,
    /// The number of pad instances, which the plan leaves where they are.
    pub pad_count: u32,
    /// The placed pad instances that are not fixed yet: the plan fixes them where they are.
    pub fixed_pads: Vec<PadPlacement>,
    /// The macros placed and fixed, for [`MacroMode::Fixed`]; empty otherwise.
    pub macros: Vec<MacroPlacement>,
    /// The routing tracks over the die; a trial plan ([`init_flat`]) has those of the pin
    /// layers only.
    pub tracks: Vec<PlannedTracks>,
    /// Notes for the caller to report.
    pub notes: Vec<Diagnostic>,
}

/// Plans the floorplan of the top module. Nothing changes the design.
///
/// # Errors
/// `FLP0001` to `FLP0014`, the track rule codes `FLP0046` and `FLP0047` and the pin rule codes
/// `PIN0002` to `PIN0007` of `sc_pins`, and `PIN0009`, `PIN0013` and `PIN0017` for the port
/// rules stored in the design. The checks run in this order: parameters, library, top module,
/// existing floorplan, site, track rules, instances, size, pin rules, pins. Fixed I/O pins
/// stay where they are: their ports get no new pin, and the slots of their layer closer than
/// the minimum spacing are not used; nor are the slots of the excluded intervals of the port
/// rules.
pub fn init(snap: &Snapshot, p: &InitParams) -> Result<Plan, Diagnostic> {
    plan_scope(snap, p, Scope::Committed, None)
}

/// Plans the floorplan of the whole hierarchy for a trial placement: the area is the sum over
/// the leaf instances of every module the top module reaches, module instances are walked
/// (not `FLP0006`, not `FLP0018`), and an existing die, rows or I/O pins do not matter
/// (no `FLP0004`): the plan goes to an overlay ([`Plan::overlay`]), never into the design. The
/// hierarchy must be a tree, as the `uniquify` stage of `synthesize` makes it. The I/O pins are those of the top
/// module, on the tracks of the default rule (the LEF pitch and offset) of their layers; the
/// plan has the tracks of the pin layers only and no track note. Nothing changes the design.
///
/// # Errors
/// As [`init`], except `FLP0004`, `FLP0006` and `FLP0018`; `DB0225` for a module that is
/// instantiated twice.
pub fn init_flat(snap: &Snapshot, p: &InitParams) -> Result<Plan, Diagnostic> {
    plan_scope(snap, p, Scope::Flat, None)
}

/// [`init_flat`] for a design with blocks (`design.block`) that several instances may share:
/// the blocks are not walked, and each instance of a block is a movable macro of the footprint
/// of its frame (`frames`, by module), so the area of the trial is the leaf instances of the
/// top plus the footprints. `p.macros` must be `Some(Movable)`.
///
/// # Errors
/// As [`init_flat`] (`DB0225` only for a module outside the blocks); `FLP0018` for an instance
/// of a block that has no frame; `FLP0005` when `p.macros` is `None`.
pub fn init_flat_blocks(
    snap: &Snapshot,
    p: &InitParams,
    frames: &BlockFrames,
) -> Result<Plan, Diagnostic> {
    if p.macros.is_none() {
        return Err(Diagnostic::new(
            codes::MACRO,
            "a trial with block instances places them as macros: set `macros`",
        ));
    }
    plan_scope(snap, p, Scope::Flat, Some(frames))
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
fn plan_scope(
    snap: &Snapshot,
    p: &InitParams,
    scope: Scope,
    frames: Option<&BlockFrames>,
) -> Result<Plan, Diagnostic> {
    let sizing = check_params(p)?;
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
    let track_rules = match scope {
        Scope::Committed => tracks::rules(libs, p.tracks.as_deref())?,
        Scope::Flat => tracks::pin_layer_defaults(libs, &p.pins),
    };
    let areas = cell_area(d, libs, top, p.macros, scope, frames)?;
    let area = areas.cells + areas.macros;
    let ports = top_ports(d, top);
    let (geometry, _) = p.pins.settled();

    let (geo, planned, track_notes, rules) = if let (
        Sizing::Area {
            utilisation,
            aspect_ratio,
            margin_um,
        },
        Scope::Flat,
    ) = (&sizing, scope)
    {
        let spec = FlatAreaSpec {
            libs,
            site,
            site_name,
            track_rules: &track_rules,
            pins: &p.pins,
            areas: &areas,
            port_count: ports.len(),
            utilisation: *utilisation,
            aspect_ratio: *aspect_ratio,
            margin_um: *margin_um,
        };
        plan_flat_area(&spec)?
    } else {
        let geo = match &sizing {
            Sizing::Area {
                utilisation,
                aspect_ratio,
                margin_um,
            } => Geometry::new(
                (*utilisation, *aspect_ratio, *margin_um),
                libs.dbu_per_micron(),
                site,
                site_name,
                area,
            )?,
            Sizing::Explicit { die_um, core_um } => Geometry::explicit(
                *die_um,
                *core_um,
                libs.dbu_per_micron(),
                site,
                site_name,
                area,
            )?,
        };
        let (planned, track_notes) = tracks::plan(libs, geo.die, &track_rules.rules);
        let rules = sc_pins::resolve(&sc_pins::PinTech::of(libs), &p.pins, &|layer, dir| {
            tracks::of_layer(&planned, layer, dir)
        })?;
        (geo, planned, track_notes, rules)
    };
    let mut planned = planned;
    let mask_note = match scope {
        Scope::Committed => {
            let rows: Vec<tracks::masks::SiteRow<'_>> = geo
                .rows
                .iter()
                .map(|r| tracks::masks::SiteRow {
                    site: &r.site,
                    origin: r.origin,
                    orient: r.orient,
                    count: r.count,
                    step: r.step,
                })
                .collect();
            tracks::masks::assign_all(libs, &rows, &mut planned)?
        }
        Scope::Flat => None,
    };
    let fixed_pads = check_pads(d, libs, top, scope, geo.die, geo.core)?;
    let placed = if p.macros.is_some() {
        place_macros(&areas.blocks, &geo, site, p.macros)?
    } else {
        Vec::new()
    };
    let mut notes = rules.notes.clone();
    if scope == Scope::Committed {
        notes.extend(track_rules.notes);
        notes.extend(track_notes);
        notes.extend(mask_note);
    }
    let boundary = match rules.boundary {
        PinBoundary::Die => geo.die,
        PinBoundary::Core => geo.core,
    };
    let (to_place, slots, fixed_pins) = match scope {
        Scope::Flat => (ports.clone(), rules.spread(boundary, ports.len())?, 0),
        Scope::Committed => committed_slots(d, &ports, &rules, boundary, p)?,
    };
    let io = to_place
        .iter()
        .zip(slots)
        .map(|(&port, s)| IoPlacement {
            port,
            at: s.at,
            orient: Orient::N,
            layer: s.layer,
            shape: rules.shape(&s),
        })
        .collect();
    if areas.pads > 0 && scope == Scope::Flat {
        notes.push(Diagnostic::new(
            codes::PADS_TRIAL,
            format!(
                "{} pad instances are placed as movable points of zero area in the trial placement, which has no pad ring",
                areas.pads
            ),
        ));
    } else if areas.pads > 0 {
        notes.push(Diagnostic::new(
            codes::PADS,
            format!(
                "{} pad instances stay outside the core and add nothing to its area; a pad must be placed before placement, which never moves it and refuses an unplaced one (PLC0002)",
                areas.pads
            ),
        ));
    }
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
        io,
        cell_area_dbu2: areas.cells,
        macro_area_dbu2: areas.macros,
        macro_count: u32::try_from(areas.blocks.len()).unwrap_or(u32::MAX),
        estimated_masters: areas.estimated,
        pad_count: areas.pads,
        fixed_pads,
        macros: placed,
        tracks: planned,
        geometry,
        fixed_pins,
        notes,
    })
}

/// The ports to place, their slots and the count of fixed pins kept, for a plan of the design:
/// ports with a fixed pin keep it; the even spread uses the slots that the excluded intervals
/// of the stored port rules and the fixed pins leave. Without either it is the spread over
/// every slot.
fn committed_slots(
    d: &Design,
    ports: &[PortId],
    rules: &sc_pins::PinRules,
    boundary: Rect,
    p: &InitParams,
) -> Result<(Vec<PortId>, Vec<sc_pins::Slot>, u32), Diagnostic> {
    let stored = sc_pins::record_of(d)
        .map(|r| r.rules.clone())
        .unwrap_or_default();
    if p.io_pins == IoPins::Even && stored.has_port_rules() {
        return Err(Diagnostic::new(
            sc_pins::codes::EVEN_WITH_RULES,
            format!(
                "pins = \"even\" spreads the I/O pins in port order and does not follow the port rules of the design ({}); use pins = \"none\" and place the pins with floorplan.place_pin, or remove the port rules",
                stored.counts()
            ),
        ));
    }
    let index: std::collections::HashMap<PortId, usize> =
        ports.iter().enumerate().map(|(i, &q)| (q, i)).collect();
    let t = &d.io_pins;
    let fixed: Vec<PinAt> = (0..t.len())
        .filter(|&i| *t.alive.get(i) && *t.status.get(i) == PlaceStatus::Fixed)
        .filter_map(|i| {
            index.get(t.port.get(i)).map(|&port| PinAt {
                port,
                at: *t.at.get(i),
                layer: t.layer_of(craft_core::id::IoPinId::new(i)),
                shape: Some(*t.shape.get(i)),
            })
        })
        .collect();
    let fixed_count = u32::try_from(fixed.len()).unwrap_or(u32::MAX);
    if stored == sc_pins::PortRules::default() && fixed.is_empty() {
        let n = if p.io_pins == IoPins::Even {
            ports.len()
        } else {
            0
        };
        return Ok((ports.to_vec(), rules.spread(boundary, n)?, 0));
    }
    let names: Vec<String> = ports.iter().map(|q| d.port_names(q.raw()).0).collect();
    let bound = sc_pins::bind(&stored, rules, boundary, &names)?;
    if p.io_pins == IoPins::None {
        return Ok((Vec::new(), Vec::new(), fixed_count));
    }
    let mut held = vec![false; ports.len()];
    for f in &fixed {
        held[f.port] = true;
    }
    let to_place: Vec<PortId> = ports
        .iter()
        .zip(&held)
        .filter(|(_, h)| !**h)
        .map(|(&q, _)| q)
        .collect();
    let grid = rules.grid(boundary);
    let free = bound.free_slots(&grid, rules, &fixed);
    let slots = rules.spread_free(&grid, &free, to_place.len())?;
    Ok((to_place, slots, fixed_count))
}

/// Core, die and rows of a plan.
struct Geometry {
    core: Rect,
    die: Rect,
    rows: Vec<RowSpec>,
}

impl Geometry {
    fn new(
        sizing: (f64, f64, f64),
        dbu_per_micron: u32,
        site: &Site,
        site_name: &str,
        area: i128,
    ) -> Result<Geometry, Diagnostic> {
        let (utilisation, _, _) = sizing;
        let (margin_x, margin_y, sites, rows) =
            area_initial_grid(sizing, dbu_per_micron, site, site_name, area)?;
        let too_large = || {
            Diagnostic::new(
                codes::TOO_LARGE,
                format!(
                    "the die for a cell area of {area} square DBU at utilisation {utilisation} does not fit the coordinate range"
                ),
            )
        };
        let (core, die) = rect_for_grid(
            (margin_x, margin_y),
            (sites, rows),
            (i64::from(site.size.x), i64::from(site.size.y)),
            &too_large,
        )?;
        let rows = make_rows(core, site, site_name, sites, rows)?;
        Ok(Geometry { core, die, rows })
    }

    /// The die and core as given, in microns. The die starts at (0, 0). The core must be inside
    /// the die with its corner and size on the site and row grid; nothing is rounded.
    #[allow(
        clippy::too_many_lines,
        reason = "one check per code, in the order of the codes"
    )]
    fn explicit(
        die_um: [f64; 2],
        core_um: [f64; 4],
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
        let conv = DbuPerMicron::new(dbu_per_micron);
        let dbu = |name: &str, v: f64| -> Result<i64, Diagnostic> {
            conv.map_err(|e| e.to_string())
                .and_then(|c| c.to_dbu(v).map(i64::from).map_err(|e| e.to_string()))
                .map_err(|e| {
                    Diagnostic::new(
                        codes::DIE_VALUE,
                        format!(
                            "{name} is {v}; it must be a finite length that is a whole number of DBU ({dbu_per_micron} per micron) inside the coordinate range ({e})"
                        ),
                    )
                })
        };
        let (dw, dh) = (dbu("die_um[0]", die_um[0])?, dbu("die_um[1]", die_um[1])?);
        let names = ["core_um[0]", "core_um[1]", "core_um[2]", "core_um[3]"];
        let mut c = [0_i64; 4];
        for k in 0..4 {
            c[k] = dbu(names[k], core_um[k])?;
        }
        if dw <= 0 || dh <= 0 {
            return Err(Diagnostic::new(
                codes::DIE_VALUE,
                format!("die_um is {dw} by {dh} DBU; both sides must be above 0"),
            ));
        }
        let [x0, y0, x1, y1] = c;
        if x0 < 0 || y0 < 0 || x1 <= x0 || y1 <= y0 {
            return Err(Diagnostic::new(
                codes::DIE_VALUE,
                format!(
                    "core_um is [{x0}, {y0}, {x1}, {y1}] DBU; it must be [x0, y0, x1, y1] with 0 <= x0 < x1 and 0 <= y0 < y1"
                ),
            ));
        }
        if x1 > dw || y1 > dh {
            return Err(Diagnostic::new(
                codes::CORE_OUTSIDE_DIE,
                format!(
                    "the core [{x0}, {y0}, {x1}, {y1}] DBU is not inside the die of {dw} by {dh} DBU"
                ),
            ));
        }
        if x0 % site_w != 0
            || y0 % site_h != 0
            || (x1 - x0) % site_w != 0
            || (y1 - y0) % site_h != 0
        {
            let snap_lo = |v: i64, u: i64| (v + u - 1) / u * u;
            let snap_hi = |v: i64, u: i64| v / u * u;
            let (nx, ny) = (snap_lo(x0, site_w), snap_lo(y0, site_h));
            let (nw, nh) = (snap_hi(x1 - nx, site_w), snap_hi(y1 - ny, site_h));
            let nearest = if nw > 0 && nh > 0 {
                format!(
                    "the nearest core inside it is [{nx}, {ny}, {}, {}]",
                    nx + nw,
                    ny + nh
                )
            } else {
                "no core inside it holds a whole site and a whole row".to_owned()
            };
            return Err(Diagnostic::new(
                codes::CORE_OFF_GRID,
                format!(
                    "the core [{x0}, {y0}, {x1}, {y1}] DBU is not on the grid of site {site_name} ({site_w} by {site_h} DBU): its corner and its size must be whole sites in x and whole rows in y; {nearest}"
                ),
            ));
        }
        let too_large = || {
            Diagnostic::new(
                codes::TOO_LARGE,
                "the die does not fit the coordinate range".to_owned(),
            )
        };
        let (sites, rows) = ((x1 - x0) / site_w, (y1 - y0) / site_h);
        if rows > MAX_ROWS {
            return Err(Diagnostic::new(
                codes::TOO_MANY_ROWS,
                format!(
                    "the core would have {rows} rows, more than the cap of {MAX_ROWS} (core_um gives a height of {} DBU)",
                    y1 - y0
                ),
            ));
        }
        let core_area = i128::from(x1 - x0) * i128::from(y1 - y0);
        if area > core_area {
            return Err(Diagnostic::new(
                codes::CORE_TOO_SMALL,
                format!(
                    "the cells and blocks need {area} square DBU and the core of core_um has {core_area}; enlarge the core"
                ),
            ));
        }
        let core = Rect {
            lo: Point {
                x: fit(x0).ok_or_else(too_large)?,
                y: fit(y0).ok_or_else(too_large)?,
            },
            hi: Point {
                x: fit(x1).ok_or_else(too_large)?,
                y: fit(y1).ok_or_else(too_large)?,
            },
        };
        let die = Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point {
                x: fit(dw).ok_or_else(too_large)?,
                y: fit(dh).ok_or_else(too_large)?,
            },
        };
        let rows = make_rows(core, site, site_name, sites, rows)?;
        Ok(Geometry { core, die, rows })
    }
}

/// Core margin rounded up to whole sites and rows, and the initial `(sites, rows)` from
/// `(area / utilisation, aspect_ratio)`.
fn area_initial_grid(
    (utilisation, aspect_ratio, core_margin_um): (f64, f64, f64),
    dbu_per_micron: u32,
    site: &Site,
    site_name: &str,
    area: i128,
) -> Result<(i64, i64, i64, i64), Diagnostic> {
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
                "the die for a cell area of {area} square DBU at utilisation {utilisation} does not fit the coordinate range"
            ),
        )
    };
    let margin = margin_dbu(core_margin_um, dbu_per_micron).ok_or_else(|| {
        Diagnostic::new(
            codes::MARGIN_RANGE,
            format!(
                "core_margin_um {core_margin_um} is more than the largest coordinate at {dbu_per_micron} DBU per micron"
            ),
        )
    })?;
    let (margin_x, margin_y) = (
        ceil_div(margin, site_w) * site_w,
        ceil_div(margin, site_h) * site_h,
    );
    #[allow(
        clippy::cast_precision_loss,
        reason = "the relative error 2^-53 is far below one site"
    )]
    let core_area = area as f64 / utilisation;
    let width = (core_area / aspect_ratio).sqrt();
    let height = width * aspect_ratio;
    let sites = whole((width / f64::from(site.size.x)).ceil()).ok_or_else(too_large)?;
    let rows = whole((height / f64::from(site.size.y)).ceil()).ok_or_else(too_large)?;
    check_rows(rows, area, aspect_ratio, utilisation)?;
    Ok((margin_x, margin_y, sites, rows))
}

/// Core and die rectangles for `sites` by `rows` with `(margin_x, margin_y)`.
fn rect_for_grid(
    (margin_x, margin_y): (i64, i64),
    (sites, rows): (i64, i64),
    (site_w, site_h): (i64, i64),
    too_large: &dyn Fn() -> Diagnostic,
) -> Result<(Rect, Rect), Diagnostic> {
    let core_hi_x = margin_x
        .checked_add(sites.checked_mul(site_w).ok_or_else(too_large)?)
        .ok_or_else(too_large)?;
    let core_hi_y = margin_y
        .checked_add(rows.checked_mul(site_h).ok_or_else(too_large)?)
        .ok_or_else(too_large)?;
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
    Ok((core, die))
}

/// `ceil(a / b)` for `a >= 0` and `b > 0`.
fn ceil_div(a: i64, b: i64) -> i64 {
    -((-a).div_euclid(b))
}

/// Minimum `(sites, rows)` needed to hold the widest and tallest block individually.
fn macro_min_grid(blocks: &[Block], site_w: i64, row_h: i64) -> (i64, i64) {
    let mut ms = 0_i64;
    let mut mr = 0_i64;
    for b in blocks {
        ms = ms.max(ceil_div(i64::from(b.size.x), site_w));
        mr = mr.max(ceil_div(i64::from(b.size.y), row_h));
    }
    (ms, mr)
}

/// Bottom-left skyline packing check (Baker, Coffman and Rivest 1980) for blocks of `Orient::N`
/// inside `(core_w, core_h)` on alternating `(N, FS)` rows (even rows only for `y`) and sites,
/// keeping at least `cell_area` of free row area outside snapped macro footprints.
fn skyline_pack_order(
    blocks: &[Block],
    order: &[usize],
    (core_w, core_h): (i64, i64),
    (site_w, row_h): (i64, i64),
) -> bool {
    let y_step = row_h.saturating_mul(2);
    let mut segs: Vec<(i64, i64, i64)> = vec![(0, core_w, 0)];
    let mut next_segs: Vec<(i64, i64, i64)> = Vec::with_capacity(order.len() * 2 + 2);
    for &idx in order {
        let bw = i64::from(blocks[idx].size.x);
        let bh = i64::from(blocks[idx].size.y);
        if bw > core_w || bh > core_h {
            return false;
        }
        let mut best: Option<(i64, i64)> = None;
        for s in &segs {
            let cand_x = ceil_div(s.0, site_w) * site_w;
            if cand_x + bw > core_w {
                continue;
            }
            let cand_hi = cand_x + bw;
            let mut base_y = 0_i64;
            for ov in &segs {
                if ov.1 > cand_x && ov.0 < cand_hi {
                    base_y = base_y.max(ov.2);
                }
            }
            let cand_y = ceil_div(base_y, y_step) * y_step;
            if cand_y + bh <= core_h && best.is_none_or(|b| (cand_y, cand_x) < b) {
                best = Some((cand_y, cand_x));
            }
        }
        let Some((py, px)) = best else {
            return false;
        };
        let top = py + bh;
        let rx = px + bw;
        next_segs.clear();
        let mut inserted = false;
        for &(a, b, y) in &segs {
            if b <= px || a >= rx {
                if !inserted && a >= rx {
                    next_segs.push((px, rx, top));
                    inserted = true;
                }
                next_segs.push((a, b, y));
            } else {
                if a < px {
                    next_segs.push((a, px, y));
                }
                if !inserted {
                    next_segs.push((px, rx, top));
                    inserted = true;
                }
                if b > rx {
                    next_segs.push((rx, b, y));
                }
            }
        }
        if !inserted {
            next_segs.push((px, rx, top));
        }
        segs.clear();
        for seg in &next_segs {
            if let Some(last) = segs.last_mut()
                && last.1 == seg.0
                && last.2 == seg.2
            {
                last.1 = seg.1;
            } else {
                segs.push(*seg);
            }
        }
    }
    true
}

/// True when all `blocks` pack cleanly inside `(core_w, core_h)` leaving room for `cell_area`.
fn blocks_pack_in(
    blocks: &[Block],
    cell_area: i128,
    (core_w, core_h): (i64, i64),
    (site_w, row_h): (i64, i64),
) -> bool {
    if blocks.is_empty() {
        return true;
    }
    let snapped_area: i128 = blocks
        .iter()
        .map(|b| {
            let w = i128::from(ceil_div(i64::from(b.size.x), site_w) * site_w);
            let h = i128::from(ceil_div(i64::from(b.size.y), row_h) * row_h);
            w * h
        })
        .sum();
    if i128::from(core_w) * i128::from(core_h) - snapped_area < cell_area {
        return false;
    }
    let mut by_h: Vec<usize> = (0..blocks.len()).collect();
    by_h.sort_unstable_by_key(|&i| {
        (
            std::cmp::Reverse(i64::from(blocks[i].size.y)),
            std::cmp::Reverse(i64::from(blocks[i].size.x)),
            i,
        )
    });
    if skyline_pack_order(blocks, &by_h, (core_w, core_h), (site_w, row_h)) {
        return true;
    }
    let mut by_side: Vec<usize> = (0..blocks.len()).collect();
    by_side.sort_unstable_by_key(|&i| {
        let w = i64::from(blocks[i].size.x);
        let h = i64::from(blocks[i].size.y);
        (std::cmp::Reverse(h.max(w)), std::cmp::Reverse(w * h), i)
    });
    skyline_pack_order(blocks, &by_side, (core_w, core_h), (site_w, row_h))
}

fn routing_layer_id(libs: &craft_db::LibSet, name: &str) -> Option<LayerId> {
    let id = libs.layer(name)?;
    (libs.layers()[id.index()].kind == craft_db::library::LayerKind::Routing).then_some(id)
}

/// True when every layer requested by `pins` has a valid default track rule in `track_rules`.
fn all_pin_layers_have_rules(
    libs: &craft_db::LibSet,
    track_rules: &tracks::Rules,
    pins: &PinRequest,
) -> bool {
    pins.vertical.iter().chain(&pins.horizontal).all(|name| {
        routing_layer_id(libs, name)
            .is_some_and(|id| track_rules.rules.iter().any(|(r, ..)| r.layer == id))
    })
}

/// Analytical seed (Weste & Harris core-limited vs pad-limited boundary) for the number of sites
/// per row needed to hold `need` pin slots at `aspect_ratio`.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "analytical perimeter seed refined by exact binary search"
)]
fn pad_limited_seed(
    libs: &craft_db::LibSet,
    track_rules: &tracks::Rules,
    pins: &PinRequest,
    need: usize,
    site_w: i64,
    aspect_ratio: f64,
) -> i64 {
    let spacing = f64::from(
        pins.min_spacing_tracks
            .unwrap_or(sc_pins::DEFAULT_MIN_SPACING_TRACKS)
            .max(1),
    );
    let mut inv_x = 0.0_f64;
    for name in &pins.vertical {
        if let Some(id) = routing_layer_id(libs, name)
            && let Some((r, ..)) = track_rules.rules.iter().find(|(r, ..)| r.layer == id)
            && r.x_pitch > 0
        {
            inv_x += 1.0 / (f64::from(r.x_pitch) * spacing);
        }
    }
    let mut inv_y = 0.0_f64;
    for name in &pins.horizontal {
        if let Some(id) = routing_layer_id(libs, name)
            && let Some((r, ..)) = track_rules.rules.iter().find(|(r, ..)| r.layer == id)
            && r.y_pitch > 0
        {
            inv_y += 1.0 / (f64::from(r.y_pitch) * spacing);
        }
    }
    let rate_per_site = 2.0 * site_w as f64 * (inv_x + aspect_ratio * inv_y);
    if rate_per_site > 0.0 && rate_per_site.is_finite() {
        (need as f64 / rate_per_site).ceil().max(1.0) as i64
    } else {
        1
    }
}

struct FlatAreaSpec<'a> {
    libs: &'a craft_db::LibSet,
    site: &'a Site,
    site_name: &'a str,
    track_rules: &'a tracks::Rules,
    pins: &'a PinRequest,
    areas: &'a Areas,
    port_count: usize,
    utilisation: f64,
    aspect_ratio: f64,
    margin_um: f64,
}

impl FlatAreaSpec<'_> {
    fn rows_for(
        &self,
        base_sites: i64,
        base_rows: i64,
        sites: i64,
        too_large: &dyn Fn() -> Diagnostic,
    ) -> Result<i64, Diagnostic> {
        if sites == base_sites {
            return Ok(base_rows);
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "f64 site scaling matches Geometry::new"
        )]
        let w = sites as f64 * f64::from(self.site.size.x);
        let r = whole((w * self.aspect_ratio / f64::from(self.site.size.y)).ceil())
            .ok_or_else(too_large)?;
        Ok(base_rows.max(r))
    }

    fn build_tracks_and_pins(
        &self,
        die: Rect,
    ) -> (
        Vec<PlannedTracks>,
        Vec<Diagnostic>,
        Result<sc_pins::PinRules, Diagnostic>,
    ) {
        let tech = sc_pins::PinTech::of(self.libs);
        let (planned, notes) = tracks::plan(self.libs, die, &self.track_rules.rules);
        let rules = sc_pins::resolve(&tech, self.pins, &|l, d| tracks::of_layer(&planned, l, d));
        (planned, notes, rules)
    }

    fn check_pin_fit(
        &self,
        core: Rect,
        die: Rect,
        rules_res: &Result<sc_pins::PinRules, Diagnostic>,
    ) -> Result<(bool, bool), Diagnostic> {
        let tiny_die_no_tracks = match rules_res {
            Ok(_) => false,
            Err(e)
                if e.code().as_str() == "PIN0007"
                    && all_pin_layers_have_rules(self.libs, self.track_rules, self.pins) =>
            {
                true
            }
            Err(e) => return Err(e.clone()),
        };
        let pins_ok = if tiny_die_no_tracks {
            false
        } else if self.port_count == 0 {
            true
        } else if let Ok(r) = rules_res {
            let bnd = match r.boundary {
                PinBoundary::Die => die,
                PinBoundary::Core => core,
            };
            r.slot_count(bnd) >= u64::try_from(self.port_count).unwrap_or(u64::MAX)
        } else {
            false
        };
        Ok((pins_ok, tiny_die_no_tracks))
    }

    fn exceeds_caps(
        &self,
        margins: (i64, i64),
        base: (i64, i64),
        cand: i64,
        too_large: &dyn Fn() -> Diagnostic,
    ) -> bool {
        let area = self.areas.cells + self.areas.macros;
        let (site_w, site_h) = (i64::from(self.site.size.x), i64::from(self.site.size.y));
        let Ok(r) = self.rows_for(base.0, base.1, cand, too_large) else {
            return true;
        };
        check_rows(r, area, self.aspect_ratio, self.utilisation).is_err()
            || rect_for_grid(margins, (cand, r), (site_w, site_h), too_large).is_err()
    }

    fn fits_at(
        &self,
        margins: (i64, i64),
        base: (i64, i64),
        cand: i64,
        too_large: &dyn Fn() -> Diagnostic,
    ) -> Result<bool, Diagnostic> {
        let area = self.areas.cells + self.areas.macros;
        let (site_w, site_h) = (i64::from(self.site.size.x), i64::from(self.site.size.y));
        let rows = self.rows_for(base.0, base.1, cand, too_large)?;
        check_rows(rows, area, self.aspect_ratio, self.utilisation)?;
        let (core, die) = rect_for_grid(margins, (cand, rows), (site_w, site_h), too_large)?;
        if !self.areas.blocks.is_empty()
            && !blocks_pack_in(
                &self.areas.blocks,
                self.areas.cells,
                (core.width(), core.height()),
                (site_w, site_h),
            )
        {
            return Ok(false);
        }
        let (_, _, rules) = self.build_tracks_and_pins(die);
        let (pins_ok, tiny_no_tracks) = self.check_pin_fit(core, die, &rules)?;
        Ok(pins_ok && !tiny_no_tracks)
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "f64 site scaling matches Geometry::new"
    )]
    fn search_sites(
        &self,
        margins: (i64, i64),
        base: (i64, i64),
        pins_ok_init: bool,
        too_large: &dyn Fn() -> Diagnostic,
    ) -> Result<i64, Diagnostic> {
        let (base_sites, base_rows) = base;
        let area = self.areas.cells + self.areas.macros;
        let (site_w, site_h) = (i64::from(self.site.size.x), i64::from(self.site.size.y));
        let max_sites_x = (i64::from(Dbu::MAX) - 2 * margins.0) / site_w;
        let max_h = MAX_ROWS
            .saturating_mul(site_h)
            .min(i64::from(Dbu::MAX) - 2 * margins.1);
        let max_rows_cap = (max_h / site_h).min(MAX_ROWS);
        let max_w = (max_rows_cap.saturating_mul(site_h) as f64 / self.aspect_ratio).floor();
        let max_sites_y = whole((max_w / site_w as f64).floor()).unwrap_or(max_sites_x);
        let mut max_sites = max_sites_x.min(max_sites_y).max(base_sites);
        while max_sites > base_sites && self.exceeds_caps(margins, base, max_sites, too_large) {
            max_sites -= 1;
        }

        let mut lo = base_sites;
        let mut hi: Option<i64> = None;
        if !pins_ok_init && self.port_count > 0 {
            let seed = pad_limited_seed(
                self.libs,
                self.track_rules,
                self.pins,
                self.port_count,
                site_w,
                self.aspect_ratio,
            )
            .clamp(base_sites, max_sites);
            if seed > lo {
                if self.fits_at(margins, base, seed, too_large)? {
                    hi = Some(seed);
                } else {
                    lo = seed;
                }
            }
        }
        if hi.is_none() {
            let mut step = (lo / 4).max(1);
            while lo < max_sites {
                let cand = lo.saturating_add(step).min(max_sites);
                if self.fits_at(margins, base, cand, too_large)? {
                    hi = Some(cand);
                    break;
                }
                lo = cand;
                step = step.saturating_mul(2);
            }
        }
        let Some(mut hi) = hi else {
            let r = self.rows_for(
                base_sites,
                base_rows,
                max_sites.saturating_add(1),
                too_large,
            )?;
            check_rows(r, area, self.aspect_ratio, self.utilisation)?;
            let _ = rect_for_grid(
                margins,
                (max_sites.saturating_add(1), r),
                (site_w, site_h),
                too_large,
            )?;
            return Err(too_large());
        };
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if self.fits_at(margins, base, mid, too_large)? {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Ok(hi)
    }
}

type FlatPlan = (
    Geometry,
    Vec<PlannedTracks>,
    Vec<Diagnostic>,
    sc_pins::PinRules,
);

/// Plans `Scope::Flat` geometry, tracks and pin rules for `Sizing::Area`: keeps the area-based
/// grid whenever it fits all macros and ports, and enlarges proportionally at `aspect_ratio` when
/// macro dimensions, macro packing or pin slots demand a larger die.
fn plan_flat_area(spec: &FlatAreaSpec<'_>) -> Result<FlatPlan, Diagnostic> {
    let areas = spec.areas;
    let area = areas.cells + areas.macros;
    let (site_w, site_h) = (i64::from(spec.site.size.x), i64::from(spec.site.size.y));
    let (margin_x, margin_y, sites0, rows0) = area_initial_grid(
        (spec.utilisation, spec.aspect_ratio, spec.margin_um),
        spec.libs.dbu_per_micron(),
        spec.site,
        spec.site_name,
        area,
    )?;
    let (min_m_sites, min_m_rows) = macro_min_grid(&areas.blocks, site_w, site_h);
    let base_sites = sites0.max(min_m_sites).max(1);
    let base_rows = rows0.max(min_m_rows).max(1);
    check_rows(base_rows, area, spec.aspect_ratio, spec.utilisation)?;

    let too_large = || {
        Diagnostic::new(
            codes::TOO_LARGE,
            format!(
                "the die for a cell area of {area} square DBU at utilisation {} does not fit the coordinate range",
                spec.utilisation
            ),
        )
    };
    let (core_init, die_init) = rect_for_grid(
        (margin_x, margin_y),
        (base_sites, base_rows),
        (site_w, site_h),
        &too_large,
    )?;
    let (planned0, notes0, first_rules) = spec.build_tracks_and_pins(die_init);
    let (pins_ok_init, tiny_die_no_tracks) =
        spec.check_pin_fit(core_init, die_init, &first_rules)?;
    let macros_ok_init = areas.blocks.is_empty()
        || blocks_pack_in(
            &areas.blocks,
            areas.cells,
            (core_init.width(), core_init.height()),
            (site_w, site_h),
        );

    let (sites, rows, core, die, planned, track_notes, rules) =
        if macros_ok_init && pins_ok_init && !tiny_die_no_tracks {
            (
                base_sites,
                base_rows,
                core_init,
                die_init,
                planned0,
                notes0,
                first_rules?,
            )
        } else {
            let hi = spec.search_sites(
                (margin_x, margin_y),
                (base_sites, base_rows),
                pins_ok_init,
                &too_large,
            )?;
            let final_rows = spec.rows_for(base_sites, base_rows, hi, &too_large)?;
            check_rows(final_rows, area, spec.aspect_ratio, spec.utilisation)?;
            let (core, die) = rect_for_grid(
                (margin_x, margin_y),
                (hi, final_rows),
                (site_w, site_h),
                &too_large,
            )?;
            let (planned, track_notes, rules) = spec.build_tracks_and_pins(die);
            (hi, final_rows, core, die, planned, track_notes, rules?)
        };
    let row_specs = make_rows(core, spec.site, spec.site_name, sites, rows)?;
    Ok((
        Geometry {
            core,
            die,
            rows: row_specs,
        },
        planned,
        track_notes,
        rules,
    ))
}

/// `rows` rows of `sites` sites from the bottom of the core, alternating `N` and `FS`.
fn make_rows(
    core: Rect,
    site: &Site,
    site_name: &str,
    sites: i64,
    rows: i64,
) -> Result<Vec<RowSpec>, Diagnostic> {
    let too_large = || {
        Diagnostic::new(
            codes::TOO_LARGE,
            "the die does not fit the coordinate range".to_owned(),
        )
    };
    let count = u32::try_from(sites).map_err(|_| too_large())?;
    (0..rows)
        .map(|k| {
            Ok(RowSpec {
                name: format!("ROW_{k}"),
                site: site_name.to_owned(),
                origin: Point {
                    x: core.lo.x,
                    y: fit(i64::from(core.lo.y) + k * i64::from(site.size.y))
                        .ok_or_else(too_large)?,
                },
                orient: if k % 2 == 0 { Orient::N } else { Orient::FS },
                count,
                step: Point {
                    x: site.size.x,
                    y: 0,
                },
            })
        })
        .collect()
}

/// How a plan sizes the die and the core.
enum Sizing {
    /// From the cell area: utilisation, aspect ratio and margin.
    Area {
        utilisation: f64,
        aspect_ratio: f64,
        margin_um: f64,
    },
    /// Given: the die size and the core box in microns.
    Explicit { die_um: [f64; 2], core_um: [f64; 4] },
}

fn check_params(p: &InitParams) -> Result<Sizing, Diagnostic> {
    let bad = |name: &str, v: f64, want: &str| {
        Err(Diagnostic::new(
            codes::BAD_PARAM,
            format!("parameter {name} is {v}; it must be {want}"),
        ))
    };
    p.pins.check()?;
    let area_given: Vec<&str> = [
        ("utilisation", p.utilisation.is_some()),
        ("aspect_ratio", p.aspect_ratio.is_some()),
        ("core_margin_um", p.core_margin_um.is_some()),
    ]
    .iter()
    .filter(|(_, g)| *g)
    .map(|(n, _)| *n)
    .collect();
    match (p.die_um, p.core_um) {
        (Some(die_um), Some(core_um)) => {
            if !area_given.is_empty() {
                return Err(Diagnostic::new(
                    codes::BOTH_SIZES,
                    format!(
                        "die_um and core_um give the die and the core, and {} would size the core from the cell area; give one way or the other",
                        area_given.join(", ")
                    ),
                ));
            }
            Ok(Sizing::Explicit { die_um, core_um })
        }
        (Some(_), None) => Err(Diagnostic::new(
            codes::DIE_CORE_PAIR,
            "die_um is given without core_um; die_um and core_um are given together",
        )),
        (None, Some(_)) => Err(Diagnostic::new(
            codes::DIE_CORE_PAIR,
            "core_um is given without die_um; die_um and core_um are given together",
        )),
        (None, None) => {
            let (Some(utilisation), Some(aspect_ratio), Some(core_margin_um)) =
                (p.utilisation, p.aspect_ratio, p.core_margin_um)
            else {
                let missing: Vec<&str> = [
                    ("utilisation", p.utilisation.is_none()),
                    ("aspect_ratio", p.aspect_ratio.is_none()),
                    ("core_margin_um", p.core_margin_um.is_none()),
                ]
                .iter()
                .filter(|(_, m)| *m)
                .map(|(n, _)| *n)
                .collect();
                return Err(Diagnostic::new(
                    codes::NO_SIZE,
                    format!(
                        "no size for the die: {} not given; give utilisation, aspect_ratio and core_margin_um (they have no default), or die_um and core_um",
                        missing.join(", ")
                    ),
                ));
            };
            if !(utilisation > 0.0 && utilisation <= 1.0) {
                return bad("utilisation", utilisation, "above 0 and at most 1");
            }
            if !(aspect_ratio > 0.0 && aspect_ratio.is_finite()) {
                return bad("aspect_ratio", aspect_ratio, "a finite number above 0");
            }
            if !(core_margin_um >= 0.0 && core_margin_um.is_finite()) {
                return bad(
                    "core_margin_um",
                    core_margin_um,
                    "a finite number, 0 or more",
                );
            }
            Ok(Sizing::Area {
                utilisation,
                aspect_ratio,
                margin_um: core_margin_um,
            })
        }
    }
}

/// The design has no die, no live row and no live I/O pin that is not fixed.
fn check_empty(d: &Design) -> Result<(), Diagnostic> {
    let rows = (0..d.rows.len()).filter(|&i| *d.rows.alive.get(i)).count();
    let pins = (0..d.io_pins.len())
        .filter(|&i| *d.io_pins.alive.get(i) && *d.io_pins.status.get(i) != PlaceStatus::Fixed)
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
    /// The pad instances: fixed outside the core, no part of the core area.
    pads: u32,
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
    libs: &craft_db::LibSet,
    top: craft_core::id::ModuleId,
    macros: Option<MacroMode>,
    scope: Scope,
    frames: Option<&BlockFrames>,
) -> Result<Areas, Diagnostic> {
    // The modules whose instances count: the top module, or every module it reaches (the blocks
    // of `frames` are not entered).
    let cut = frames.and_then(|_| craft_db::hier::block_flags(d));
    let reached: Option<Vec<Option<String>>> = if scope == Scope::Flat {
        Some(craft_db::hier::module_prefixes_cut_or_diagnostic(
            d,
            cut.as_deref(),
        )?)
    } else {
        None
    };
    let mut area: i128 = 0;
    let mut block_area: i128 = 0;
    let mut cells = 0_u64;
    let mut pads = 0_u32;
    let mut rejected: Vec<String> = Vec::new();
    let mut modules: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut unframed: Vec<String> = Vec::new();
    let record = d.ext::<craft_db::HierRecord>(&craft_db::HIER);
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
        let name = d.inst_name(i);
        match *d.insts.master.get(i) {
            MasterRef::Module(m)
                if scope == Scope::Flat && cut.as_deref().is_some_and(|c| c[m.index()]) =>
            {
                let module = d.name(*d.modules.name.get(m.raw()));
                let Some(frame) = frames.and_then(|f| f.get(&m)) else {
                    unframed.push(format!("{name} (module {module})"));
                    continue;
                };
                block_area += i128::from(frame.footprint.x) * i128::from(frame.footprint.y);
                blocks.push(Block {
                    inst: InstId::new(i),
                    name: name.to_string(),
                    master: module.to_owned(),
                    size: frame.footprint,
                    estimated: false,
                });
            }
            MasterRef::Module(_) if scope == Scope::Flat => {}
            MasterRef::Module(m) => {
                let module = d.name(*d.modules.name.get(m.raw()));
                if record.is_some_and(|r| r.is_block(module)) {
                    kept.push(format!("{name} (module {module}, a block)"));
                } else {
                    modules.push(name.to_string());
                }
            }
            MasterRef::LibCell(c) => {
                let m = libs.master(c);
                match m.class {
                    MasterClass::Block if macros.is_some() => {
                        block_area += i128::from(m.size.x) * i128::from(m.size.y);
                        blocks.push(Block {
                            inst: InstId::new(i),
                            name: name.to_string(),
                            master: m.name.clone(),
                            size: m.size,
                            estimated: m.estimated,
                        });
                    }
                    MasterClass::Pad => pads += 1,
                    MasterClass::Block | MasterClass::Cover | MasterClass::Ring => {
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
                "instance {first} is of a block definition and has no block master; {} such instances; give the module a library block master",
                kept.len()
            ),
        ));
    }
    if let Some(first) = unframed.first() {
        return Err(Diagnostic::new(
            codes::BLOCK_NO_FRAME,
            format!(
                "instance {first} is of a block that has no frame; {} such instances; give the trial a frame for the block",
                unframed.len()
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
        pads,
    })
}

/// A placed pad instance must lie inside the die and outside the core: pads are fixed outside
/// the core, and the rows would otherwise run under a pad. Unplaced pads are left alone (placement
/// refuses them until they are placed). Only the top module's own instances count in a committed
/// plan; a flat plan checks none, as its trial places the pads as movable objects.
#[allow(clippy::many_single_char_names, reason = "box corners")]
fn check_pads(
    d: &Design,
    libs: &craft_db::LibSet,
    top: craft_core::id::ModuleId,
    scope: Scope,
    die: Rect,
    core: Rect,
) -> Result<Vec<PadPlacement>, Diagnostic> {
    if scope == Scope::Flat {
        return Ok(Vec::new());
    }
    let mut kept: Vec<PadPlacement> = Vec::new();
    let mut inside: Vec<String> = Vec::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i)
            || *d.insts.parent.get(i) != top
            || *d.insts.status.get(i) == PlaceStatus::Unplaced
        {
            continue;
        }
        let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            continue;
        };
        let m = libs.master(c);
        if m.class != MasterClass::Pad {
            continue;
        }
        let (w, h) = if craft_core::geom::sideways(*d.insts.orient.get(i)) {
            (m.size.y, m.size.x)
        } else {
            (m.size.x, m.size.y)
        };
        let (x, y) = (*d.insts.x.get(i), *d.insts.y.get(i));
        if *d.insts.status.get(i) != PlaceStatus::Fixed {
            kept.push(PadPlacement {
                inst: InstId::new(i),
                at: Point { x, y },
                orient: *d.insts.orient.get(i),
            });
        }
        let (x1, y1) = (i64::from(x) + i64::from(w), i64::from(y) + i64::from(h));
        if x < die.lo.x || y < die.lo.y || x1 > i64::from(die.hi.x) || y1 > i64::from(die.hi.y) {
            return Err(Diagnostic::new(
                codes::PAD_OUTSIDE_DIE,
                format!(
                    "pad instance {} at ({x}, {y}) with the outline to ({x1}, {y1}) is not inside the die [{}, {}, {}, {}] DBU",
                    d.inst_name(i),
                    die.lo.x,
                    die.lo.y,
                    die.hi.x,
                    die.hi.y
                ),
            ));
        }
        if i64::from(x) < i64::from(core.hi.x)
            && x1 > i64::from(core.lo.x)
            && i64::from(y) < i64::from(core.hi.y)
            && y1 > i64::from(core.lo.y)
        {
            inside.push(format!("{} at ({x}, {y})", d.inst_name(i)));
        }
    }
    if let Some(first) = inside.first() {
        return Err(Diagnostic::new(
            codes::PAD_IN_CORE,
            format!(
                "pad instance {first} overlaps the core [{}, {}, {}, {}] DBU; {} such pads; pads sit outside the core",
                core.lo.x,
                core.lo.y,
                core.hi.x,
                core.hi.y,
                inside.len()
            ),
        ));
    }
    Ok(kept)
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
fn top_ports(d: &Design, top: craft_core::id::ModuleId) -> Vec<PortId> {
    (0..d.ports.len())
        .filter(|&i| *d.ports.alive.get(i) && *d.ports.module.get(i) == top)
        .map(PortId::new)
        .collect()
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
    DbuPerMicron::new(dbu_per_micron)
        .ok()?
        .to_dbu_ceil(um)
        .ok()
        .map(i64::from)
        .filter(|&v| v >= 0)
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
                layer: Some(p.layer),
            })
            .collect();
        PlacementOverlay::new(self.die, self.core, rows, io, insts, generation)
    }
}

#[cfg(test)]
mod flat_tests;
#[cfg(test)]
mod pad_tests;
#[cfg(test)]
mod pin_tests;
#[cfg(test)]
pub(crate) mod tests;
