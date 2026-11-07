//! `route.check`: the design rules of the routed shapes, by `sc-drc`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_drc::{Engine, Partition, Rule, Scope, Tech, Violation};
use sc_io::IO0002;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScopeParam {
    /// Regular wiring: a pair of shapes is checked when one of them is regular wiring.
    Routed,
    /// Regular and special wiring.
    Wiring,
    /// Every shape, the pins and obstructions of cells too.
    All,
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
    /// the owners.
    #[serde(default)]
    pub violations_out: Option<String>,
}

/// The violations of one rule kind.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RuleCount {
    /// The diagnostic code of the rule kind.
    pub code: String,
    /// The rule kind.
    pub rule: String,
    /// The violations.
    pub count: u64,
    /// The violations per layer, by layer name.
    pub layers: BTreeMap<String, u64>,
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
}

/// The shapes, polygons and windows checked and the violations of the design under `scope`.
pub(super) fn check_design(
    ctx: &mut Ctx,
    scope: Scope,
) -> Result<(u64, u64, u64, Vec<Violation>), Diagnostic> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_drc::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let (tech, notes) = Tech::new(
        libs.layers(),
        libs.layer_rules(),
        libs.dbu_per_micron(),
        libs.manufacturing_grid(),
    );
    for n in notes {
        ctx.env.emit(n);
    }
    let supplies = sc_floorplan::pdn::supply::supply_pins(d)?;
    let supply = |_: u32, pin: &str| {
        supplies
            .iter()
            .find(|s| s.pins.iter().any(|p| p == pin))
            .map(|s| s.net.raw())
    };
    let (shapes, diags) = sc_drc::extract::shapes_of(d, libs, &supply)?;
    for x in diags {
        ctx.env.emit(x);
    }
    let n_shapes = shapes.len() as u64;
    ctx.env.job.charge(n_shapes)?;
    let (engine, warns) = Engine::build(tech, shapes, scope)?;
    for w in warns {
        ctx.env.emit(w);
    }
    let windows = sc_drc::partition::windows(&engine, Partition::Adaptive)?;
    ctx.env.job.charge(engine.polys.len() as u64)?;
    let violations: Vec<Violation> = sc_drc::check_windows(&engine, &windows, &ctx.env.job)?;
    ctx.env.job.charge(windows.len() as u64)?;
    Ok((
        n_shapes,
        engine.polys.len() as u64,
        windows.len() as u64,
        violations,
    ))
}

/// The name of library layer `l`.
pub(super) fn layer_name(libs: &sc_db::LibSet, l: u16) -> String {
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
        sc_drc::Owner::Pin(i, p) => format!("{}/pin#{p}", d.names.get(d.insts.name.get(i).raw())),
        sc_drc::Owner::Obstruction(i) => {
            format!("{}/OBS", d.names.get(d.insts.name.get(i).raw()))
        }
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
        .with_outputs(&["violations_out"])
        .with_description(
            "Checks the shapes of the design against the routing rules of the library: shorts (`DRC0001`, cuts `DRC0002`), minimum width (`DRC0003`), metal spacing by width and parallel run length (`DRC0004`), end-of-line spacing (`DRC0005`), cut spacing (`DRC0006`), via enclosure (`DRC0007`), minimum area (`DRC0008`), minimum enclosed area (`DRC0009`), minimum step (`DRC0010`), the manufacturing grid (`DRC0011`), non-sufficient metal overlap (`DRC0012`), `LEF58` end-of-line spacing (`DRC0013`), end-of-line keep-out (`DRC0014`), corner spacing (`DRC0015`), rect only (`DRC0016`), cut class spacing (`DRC0017`) and enclosure (`DRC0018`) and minimum cut (`DRC0019`). The shapes are the regular and special wiring, the pins and obstructions of placed cells, the I/O pins and the routing blockages. A cell pin without a net belongs to the supply net that `floorplan.supply_nets` connects it to.\n\n\
            `scope` decides which shapes are the check's own: `routed` (regular wiring, the scope of the reference checker), `wiring` (regular and special wiring) or `all`. A pair of two shapes outside the scope is not checked, and a shape rule needs a part of the polygon in the scope. Stored rules that are not checked are notes (`DRC0101`).\n\n\
            `require` is `clean` or `report`. With `clean`, each rule kind with violations is one error with its count and the first rectangles. With `report`, one note `DRC0090` gives the counts and the step succeeds. `violations_out` writes every violation. It changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Check a routed DEF",
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "bench/reference/routed-def/routed.def" }

[[step]]
path = "check"
command = "route.check"
params = { require = "report", scope = "routed" }
"#,
        )]})
        .with_see_also(&["floorplan.pdn_check"])
        .with_diagnostics(&[
            "DRC0001", "DRC0002", "DRC0003", "DRC0004", "DRC0005", "DRC0006", "DRC0007",
            "DRC0008", "DRC0009", "DRC0010", "DRC0011", "DRC0012", "DRC0013", "DRC0014", "DRC0015",
            "DRC0016", "DRC0017", "DRC0018", "DRC0019", "DRC0090", "DRC0101", "DRC0102",
            "DRC0103", "DRC0104", "DRC0105", "IO0002", "KRN0002", "KRN0003",
        ])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the check, the file and the report in order"
    )]
    fn run(&self, ctx: &mut Ctx, p: RouteCheckParams) -> Result<RouteCheckOut, Diagnostic> {
        let scope = match p.scope {
            ScopeParam::Routed => Scope::Routed,
            ScopeParam::Wiring => Scope::Wiring,
            ScopeParam::All => Scope::All,
        };
        let (n_shapes, n_polys, n_windows, violations) = check_design(ctx, scope)?;
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(libs) = d.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_drc::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let layer_name = |l: u16| layer_name(libs, l);
        if let Some(path) = &p.violations_out {
            std::fs::write(path, violations_text(d, libs, &violations))
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
        }
        let mut rules = Vec::new();
        for r in Rule::ALL {
            let of: Vec<&Violation> = violations.iter().filter(|v| v.rule == r).collect();
            if of.is_empty() {
                continue;
            }
            let mut layers: BTreeMap<String, u64> = BTreeMap::new();
            for v in &of {
                *layers.entry(layer_name(v.layer)).or_default() += 1;
            }
            rules.push(RuleCount {
                code: r.code().as_str().to_owned(),
                rule: r.name().to_owned(),
                count: of.len() as u64,
                layers,
            });
            #[allow(clippy::cast_precision_loss, reason = "a count")]
            ctx.env
                .events
                .metric(None, &format!("route.check.{}", r.name()), of.len() as f64);
            if p.require == RequireParam::Clean {
                let first: Vec<String> = of
                    .iter()
                    .take(LISTED)
                    .map(|v| {
                        format!(
                            "{} ({}, {}) ({}, {})",
                            layer_name(v.layer),
                            v.rect.lo.x,
                            v.rect.lo.y,
                            v.rect.hi.x,
                            v.rect.hi.y
                        )
                    })
                    .collect();
                ctx.env.emit(Diagnostic::new(
                    r.code(),
                    format!(
                        "{} {} violations; first: {}",
                        of.len(),
                        r.name(),
                        first.join(", ")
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
            rules,
        })
    }
}
