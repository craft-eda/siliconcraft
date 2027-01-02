//! `route.check`: the design rules of the routed shapes, by `sc-drc`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_drc::{Rule, Scope, Tech, Violation};
use sc_format::IO0002;
use sc_kernel::{Ctx, Job};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(RouteCheckCmd));
}

/// What `route.check` requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequireParam {
    /// Each rule kind with a violation is one error.
    Clean,
    /// One note with the counts; the step succeeds.
    Report,
}

/// The shapes `route.check` treats as its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScopeParam {
    /// Regular wiring: a pair of shapes is checked when one of them is regular wiring.
    Routed,
    /// Regular and special wiring.
    Wiring,
    /// Every shape, the pins and obstructions of cells too.
    All,
}

impl ScopeParam {
    /// The name in the parameters: `routed`, `wiring` or `all`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ScopeParam::Routed => "routed",
            ScopeParam::Wiring => "wiring",
            ScopeParam::All => "all",
        }
    }

    /// The scope of the checker.
    #[must_use]
    pub fn scope(self) -> Scope {
        match self {
            ScopeParam::Routed => Scope::Routed,
            ScopeParam::Wiring => Scope::Wiring,
            ScopeParam::All => Scope::All,
        }
    }
}

/// The parameters of `route.check`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteCheckParams {
    /// Whether violations fail the step (`clean`) or are only reported (`report`). There is no
    /// default.
    pub require: RequireParam,
    /// The shapes that are checked: `routed`, `wiring` or `all`. There is no default.
    pub scope: ScopeParam,
    /// A file for every violation, one line each: code, rule, layer, the rectangle in DBU and
    /// the owners. A viewer server writes no file, so it refuses this (`APP1421`).
    #[serde(default)]
    pub violations_out: Option<String>,
    /// A file with one line per violation, in the order of `violations_out`: the gap in DBU to
    /// the nearest signal pin shape of a cell on the layer of the violation (empty when none
    /// is within half a micron), whether a supply is involved, and the master under the centre
    /// of the rectangle (empty when none). A viewer server writes no file, so it refuses this (`APP1421`).
    #[serde(default)]
    pub anatomy_out: Option<String>,
    /// A file with one line per placed library instance: its master and its box in DBU.
    #[serde(default)]
    pub instances_out: Option<String>,
}

/// The violations of one rule kind.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RuleCount {
    /// The diagnostic code of the rule kind.
    pub code: String,
    /// The rule kind.
    pub rule: String,
    /// The name of the rule kind a viewer shows, `MetalSpacing`.
    pub title: String,
    /// The violations.
    pub count: u64,
    /// The violations per layer, by layer name.
    pub layers: BTreeMap<String, u64>,
}

/// The violations on one layer.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LayerCount {
    /// The layer name.
    pub layer: String,
    /// `routing` or `cut`, or another kind of library layer.
    pub kind: String,
    /// The violations.
    pub count: u64,
}

/// The output of `route.check`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RouteCheckOut {
    /// The shapes checked.
    pub shapes: u64,
    /// Their polygons.
    pub polygons: u64,
    /// The windows of the check.
    pub windows: u64,
    /// The violations.
    pub violations: u64,
    /// The rule kinds with violations, in code order.
    pub rules: Vec<RuleCount>,
    /// The layers with violations, in library order.
    pub layers: Vec<LayerCount>,
}

/// What a check of the design found.
pub(crate) struct Checked {
    pub(crate) shapes: u64,
    pub(crate) polygons: u64,
    pub(crate) windows: u64,
    pub(crate) violations: Vec<Violation>,
    /// The notes and warnings of the technology, the shapes and the polygons, in order.
    pub(crate) notes: Vec<Diagnostic>,
}

/// Whether a check reads the masks of the shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Masks {
    /// `route.check`: a shape without a mask on a layer with several is a violation, and the
    /// mask clauses of the rules are checked.
    Check,
    /// The judge of the detailed router, which reads masks on the layers where it gives its
    /// wires one (`super::masks`) and on no other.
    Router,
}

/// The shapes, polygons and windows checked and the violations of the design under `scope`.
pub(super) fn check_design(
    ctx: &mut Ctx,
    scope: Scope,
    masks: Masks,
) -> Result<(u64, u64, u64, Vec<Violation>), Diagnostic> {
    let snap = ctx.db.snapshot();
    let c = check_of(&snap.design, scope, masks, &ctx.env.job)?;
    for n in c.notes {
        ctx.env.emit(n);
    }
    Ok((c.shapes, c.polygons, c.windows, c.violations))
}

/// The check of design `d` under `scope`.
pub(crate) fn check_of(
    d: &sc_db::Design,
    scope: Scope,
    masks: Masks,
    job: &Job,
) -> Result<Checked, Diagnostic> {
    let mut notes = Vec::new();
    let Some(libs) = d.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_drc::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let masked = match masks {
        Masks::Check => None,
        Masks::Router => Some(super::masks::masked_tracks(d, libs)?),
    };
    let (tech, tech_notes) = match &masked {
        None => Tech::new(
            libs.layers(),
            libs.layer_rules(),
            libs.dbu_per_micron(),
            libs.manufacturing_grid(),
        ),
        Some(m) => super::masks::router_tech(libs, m),
    };
    notes.extend(tech_notes);
    let supplies = sc_floorplan::pdn::supply::supply_pins(d)?;
    let mut tech = tech;
    if tech.wants_supply_nets() {
        tech.supply_nets = super::detailed::supply_rows(d, &supplies);
    }
    let supply = |_: u32, pin: &str| {
        supplies
            .iter()
            .find(|s| s.pins.iter().any(|p| p == pin))
            .map(|s| s.net.raw())
    };
    let (mut shapes, diags) = sc_drc::extract::shapes_of(d, libs, &supply)?;
    notes.extend(diags);
    if masks == Masks::Check {
        tech.mask_unrecorded = sc_drc::extract::io_pin_shapes(d, &tech);
        let n = tech.mask_unrecorded.len();
        if n > 0 {
            notes.push(Diagnostic::new(
                sc_drc::codes::IO_PIN_MASK_UNKNOWN,
                format!(
                    "{n} I/O pin shapes on layers with several masks have no recorded mask and are not checked for one"
                ),
            ));
        }
    }
    if let Some(m) = &masked {
        super::masks::clear_unread(&mut shapes, m);
    }
    let (on_grid, grid_notes) = sc_drc::OnGrid::of_design(d, libs, &tech);
    notes.extend(grid_notes);
    let mut wires = on_grid.check_design(d)?;
    // Open ports are of the design, not of the scope: they are reported under every scope.
    wires.extend(sc_drc::ports::open_ports(d, libs, &shapes)?);
    // So is a pin reached otherwise than by a via inside it.
    wires.extend(sc_drc::via_in_pin::broken_pins(d, libs, &tech, &shapes)?);
    let t = sc_drc::check_tiled(tech, shapes, scope, job)?;
    notes.extend(t.warnings);
    let mut violations = t.violations;
    if !wires.is_empty() {
        violations.extend(wires);
        sc_drc::violation::canonical(&mut violations);
    }
    Ok(Checked {
        shapes: t.shapes,
        polygons: t.polygons,
        windows: t.windows,
        violations,
        notes,
    })
}

/// The violations per rule kind and layer: counted in parallel in units of 65 536 violations,
/// the units added in order.
///
/// # Errors
/// The error of the parallel map.
pub(crate) fn tally(violations: &[Violation]) -> Result<BTreeMap<(Rule, u16), u64>, Diagnostic> {
    const UNIT: usize = 1 << 16;
    let units: Vec<&[Violation]> = violations.chunks(UNIT).collect();
    let parts = sc_kernel::try_map(&units, |_, part| {
        let mut m: BTreeMap<(Rule, u16), u64> = BTreeMap::new();
        for v in *part {
            *m.entry((v.rule, v.layer)).or_default() += 1;
        }
        Ok(m)
    })?;
    let mut all: BTreeMap<(Rule, u16), u64> = BTreeMap::new();
    for m in parts {
        for (k, n) in m {
            *all.entry(k).or_default() += n;
        }
    }
    Ok(all)
}

/// The counts per rule kind (in code order, those with violations) of a tally, each with its
/// counts per layer.
pub(crate) fn rule_counts(
    libs: &sc_db::LibSet,
    tally: &BTreeMap<(Rule, u16), u64>,
) -> Vec<RuleCount> {
    let mut per: BTreeMap<Rule, BTreeMap<u16, u64>> = BTreeMap::new();
    for ((r, l), n) in tally {
        *per.entry(*r).or_default().entry(*l).or_default() += n;
    }
    per.into_iter()
        .map(|(r, layers)| RuleCount {
            code: r.code().as_str().to_owned(),
            rule: r.name().to_owned(),
            title: r.title().to_owned(),
            count: layers.values().sum(),
            layers: layers
                .into_iter()
                .map(|(l, n)| (layer_name(libs, l), n))
                .collect(),
        })
        .collect()
}

/// The counts per layer of a tally, in library order.
pub(crate) fn layer_counts(
    libs: &sc_db::LibSet,
    tally: &BTreeMap<(Rule, u16), u64>,
) -> Vec<LayerCount> {
    let mut per: BTreeMap<u16, u64> = BTreeMap::new();
    for ((_, l), n) in tally {
        *per.entry(*l).or_default() += n;
    }
    per.into_iter()
        .map(|(l, count)| LayerCount {
            layer: layer_name(libs, l),
            kind: layer_kind(libs, l).to_owned(),
            count,
        })
        .collect()
}

/// The kind of library layer `l`: `routing`, `cut`, or another kind.
pub(crate) fn layer_kind(libs: &sc_db::LibSet, l: u16) -> &'static str {
    use sc_db::library::LayerKind;
    match libs.layers().get(l as usize).map(|x| x.kind) {
        Some(LayerKind::Routing) => "routing",
        Some(LayerKind::Cut) => "cut",
        Some(LayerKind::Masterslice) => "masterslice",
        Some(LayerKind::Overlap) => "overlap",
        Some(LayerKind::Implant) => "implant",
        None => "unknown",
    }
}

/// The name of library layer `l`.
pub(crate) fn layer_name(libs: &sc_db::LibSet, l: u16) -> String {
    libs.layers()
        .get(l as usize)
        .map_or_else(|| format!("#{l}"), |x| x.name.clone())
}

/// The file of `violations_out`: one line per violation.
pub(super) fn violations_text(
    d: &sc_db::Design,
    libs: &sc_db::LibSet,
    violations: &[Violation],
) -> String {
    let mut t = String::from("code\trule\tlayer\txlo\tylo\txhi\tyhi\towners\n");
    for v in violations {
        let owners: Vec<String> = v
            .owners
            .iter()
            .flatten()
            .map(|o| owner_name(d, *o))
            .collect();
        let _ = writeln!(
            t,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            v.rule.code().as_str(),
            v.rule.name(),
            layer_name(libs, v.layer),
            v.rect.lo.x,
            v.rect.lo.y,
            v.rect.hi.x,
            v.rect.hi.y,
            owners.join(" ")
        );
    }
    t
}

/// How many rectangles an error message lists.
const LISTED: usize = 5;

struct RouteCheckCmd;

fn owner_name(d: &sc_db::Design, o: sc_drc::Owner) -> String {
    match o {
        sc_drc::Owner::Net(n) => sc_io::def::write::net_name(d, sc_core::id::NetId::new(n))
            .unwrap_or_else(|_| format!("net#{n}")),
        sc_drc::Owner::FloatingPower => "(unconnected power pins)".to_owned(),
        sc_drc::Owner::FloatingGround => "(unconnected ground pins)".to_owned(),
        sc_drc::Owner::Pin(i, p) if i == u32::MAX => format!("(I/O pin {p})"),
        sc_drc::Owner::Pin(i, p) => {
            sc_core::hier_name::object(&d.inst_name(i), &format!("pin#{p}"))
        }
        sc_drc::Owner::Obstruction(i) => sc_core::hier_name::object(&d.inst_name(i), "OBS"),
        sc_drc::Owner::Blockage(b) => format!("(blockage {b})"),
    }
}

impl Command<Ctx> for RouteCheckCmd {
    type Params = RouteCheckParams;
    type Output = RouteCheckOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.check",
            "Check the design rules of the routed shapes",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_outputs(&["violations_out", "anatomy_out", "instances_out"])
        .with_serving(sc_api::command::Serving::Job)
        .with_description(
            "Checks the shapes of the design against the routing rules of the library: shorts (`DRC0001`, cuts `DRC0002`), minimum width (`DRC0003`), metal spacing by width and parallel run length (`DRC0004`), end-of-line spacing (`DRC0005`), cut spacing (`DRC0006`), via enclosure (`DRC0007`), minimum area (`DRC0008`), minimum enclosed area (`DRC0009`), minimum step (`DRC0010`), the manufacturing grid (`DRC0011`), non-sufficient metal overlap (`DRC0012`), `LEF58` end-of-line spacing (`DRC0013`), end-of-line keep-out (`DRC0014`), corner spacing (`DRC0015`), rect only (`DRC0016`), cut class spacing (`DRC0017`) and enclosure (`DRC0018`), minimum cut (`DRC0019`), wires in the preferred direction off the tracks (`DRC0020`), obstruction cuts that join two nets (`DRC0021`), the enclosure of a cut at a line end (`DRC0022`), the spacing table between two cut layers (`DRC0023`), the spacing of a cut with adjacent cuts (`DRC0024`), shapes without a mask on a layer with several masks (`DRC0025`) and wires of another mask than their track (`DRC0026`) and ports of a pin with `LEF58_MUSTJOINALLPORTS` that no routed metal joins to the rest of the net (`DRC0112`, under every scope) and a pin with `LEF58_VIAINPINONLY` that routed metal reaches by a planar connection or a via outside it (`DRC0113`, under every scope). The mask clauses of the rules are checked on the masks of the shapes. The shapes are the regular and special wiring, the pins and obstructions of placed cells, the I/O pins and the routing blockages. A cell pin without a net belongs to the supply net that `floorplan.supply_nets` connects it to.\n\n\
            `scope` decides which shapes are the check's own: `routed` (regular wiring, the scope of the reference checker), `wiring` (regular and special wiring) or `all`. A pair of two shapes outside the scope is not checked, and a shape rule needs a part of the polygon in the scope. Stored rules that are not checked are notes (`DRC0101`).\n\n\
            `require` is `clean` or `report`. With `clean`, each rule kind with violations is one error with its count and the first rectangles. With `report`, one note `DRC0090` gives the counts and the step succeeds. `violations_out` writes every violation. `anatomy_out` writes, per violation in the same order, the gap in DBU to the nearest signal pin shape of a cell on the layer of the violation (a via rule: on the routing layers it joins; none within half a micron: empty), whether a supply is involved and the master under the centre of its rectangle (none: empty). `instances_out` writes the master and box of each placed instance. It changes nothing.\n\n\
            A viewer server runs the check of a scope once per content id, as the job `drc:<scope>` of the view: the first request starts it and is answered with the state of the job until the result is there, and later requests read that result. `design.find` lists its violations as the objects of kind `marker`. A served request may not write `violations_out` (`APP1421`).",
        )
        .with_examples(const { &[Example::script(
            "Check a routed DEF",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def bench/reference/routed-def/routed.def -label place
route.check -require report -scope routed -label check
",
        )]})
        .with_see_also(&["floorplan.pdn_check"])
        .with_diagnostics(&[
            "DRC0001", "DRC0002", "DRC0003", "DRC0004", "DRC0005", "DRC0006", "DRC0007",
            "DRC0008", "DRC0009", "DRC0010", "DRC0011", "DRC0012", "DRC0013", "DRC0014", "DRC0015",
            "DRC0016", "DRC0017", "DRC0018", "DRC0019", "DRC0020", "DRC0021", "DRC0090", "DRC0101", "DRC0102",
            "DRC0103", "DRC0104", "DRC0105", "DRC0106", "DRC0022", "DRC0023", "DRC0108", "DRC0109", "DRC0024", "DRC0025", "DRC0026", "DRC0110", "DRC0111", "DRC0112", "DRC0113", "IO0002", "KRN0002", "KRN0003", "APP1421",
        ])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the check or its served result, the file, the counts and the report in order"
    )]
    fn run(&self, ctx: &mut Ctx, p: RouteCheckParams) -> Result<RouteCheckOut, Diagnostic> {
        // A served view hands over the result of its rule check of this scope; a session checks.
        let served = ctx
            .env
            .provided
            .get_keyed::<super::served::DrcModel>(&crate::served::JobKey::Drc(p.scope).text());
        let own;
        let (n_shapes, n_polys, n_windows, violations): (u64, u64, u64, &[Violation]) =
            if let Some(m) = &served {
                (m.shapes, m.polygons, m.windows, &m.violations)
            } else {
                let (shapes, polygons, windows, list) =
                    check_design(ctx, p.scope.scope(), Masks::Check)?;
                own = list;
                (shapes, polygons, windows, &own)
            };
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(libs) = d.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_drc::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        if let Some(path) = &p.violations_out {
            std::fs::write(path, violations_text(d, libs, violations))
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        if let Some(path) = &p.anatomy_out {
            std::fs::write(path, super::anatomy::anatomy_text(d, libs, violations)?)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        if let Some(path) = &p.instances_out {
            std::fs::write(path, super::anatomy::instances_text(d, libs))
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        // A served check keeps its tally; a session counts once here.
        let counted;
        let table = if let Some(m) = &served {
            &m.tally
        } else {
            counted = tally(violations)?;
            &counted
        };
        let rules = rule_counts(libs, table);
        for r in &rules {
            #[allow(clippy::cast_precision_loss, reason = "a count")]
            ctx.env
                .events
                .metric(None, &format!("route.check.{}", r.rule), r.count as f64);
        }
        if p.require == RequireParam::Clean {
            // The first rectangles of each rule kind: from the index of a served check, or in one
            // pass over the list of a session.
            let text = |v: &Violation| {
                format!(
                    "{} ({}, {}) ({}, {})",
                    layer_name(libs, v.layer),
                    v.rect.lo.x,
                    v.rect.lo.y,
                    v.rect.hi.x,
                    v.rect.hi.y
                )
            };
            let mut first: BTreeMap<Rule, Vec<String>> = BTreeMap::new();
            if let Some(m) = &served {
                for r in Rule::ALL {
                    let ids = m.of_rule(r);
                    if !ids.is_empty() {
                        first.insert(
                            r,
                            ids.iter()
                                .take(LISTED)
                                .map(|&i| text(&m.violations[i as usize]))
                                .collect(),
                        );
                    }
                }
            } else {
                for v in violations {
                    let f = first.entry(v.rule).or_default();
                    if f.len() < LISTED {
                        f.push(text(v));
                    }
                }
            }
            for (r, c) in first.into_iter().zip(&rules) {
                ctx.env.emit(Diagnostic::new(
                    r.0.code(),
                    format!(
                        "{} {} violations; first: {}",
                        c.count,
                        r.0.name(),
                        r.1.join(", ")
                    ),
                ));
            }
        }
        #[allow(clippy::cast_precision_loss, reason = "a count")]
        ctx.env
            .events
            .metric(None, "route.check.violations", violations.len() as f64);
        if p.require == RequireParam::Report && !violations.is_empty() {
            let counts: Vec<String> = rules
                .iter()
                .map(|r| format!("{} {}", r.count, r.rule))
                .collect();
            ctx.env.emit(Diagnostic::new(
                sc_drc::codes::REPORT,
                format!(
                    "{} rule violations: {}",
                    violations.len(),
                    counts.join(", ")
                ),
            ));
        }
        Ok(RouteCheckOut {
            shapes: n_shapes,
            polygons: n_polys,
            windows: n_windows,
            violations: violations.len() as u64,
            layers: layer_counts(libs, table),
            rules,
        })
    }

    fn served_job(&self, p: &RouteCheckParams) -> Result<Option<String>, Diagnostic> {
        if p.violations_out.is_some() || p.anatomy_out.is_some() || p.instances_out.is_some() {
            return Err(Diagnostic::new(
                crate::codes::SERVED_NO_FILE,
                "a served view writes no file; leave out `violations_out`, `anatomy_out` and `instances_out`",
            ));
        }
        Ok(Some(crate::served::JobKey::Drc(p.scope).text()))
    }
}
