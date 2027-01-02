//! `timing.slack` and `timing.paths`, and the JSON form of a path.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use sc_timing::checks::EndKind;
use sc_timing::checks::flop::CheckLabel;
use sc_timing::codes::{
    INVARIANT, QUERY_NO_PIN, QUERY_PAGE_LIMIT, QUERY_SCAN_LIMIT, QUERY_WALK_LIMIT,
};
use sc_timing::cons::UNCLOCKED;
use sc_timing::path::{PointKind, StartKind};
use sc_timing::{El, Path, PathFilter, Rf, Scenario, Timer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{KNOBS, one_scenario_of, scenario_of, timer};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(SlackCmd));
    reg.add(Box::new(PathsCmd));
}

/// A float for the JSON form: `-0.0` is `0.0`. A path holds no other value that is not finite.
fn z(x: f64) -> f64 {
    x + 0.0
}

/// A float that may be missing: `None` when it is not finite.
fn finite(x: f64) -> Option<f64> {
    x.is_finite().then(|| z(x))
}

fn edge(rf: Rf) -> String {
    match rf {
        Rf::Rise => "rise",
        Rf::Fall => "fall",
    }
    .to_owned()
}

/// Setup or hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckParam {
    /// The late side: setup.
    Setup,
    /// The early side: hold.
    Hold,
}

impl CheckParam {
    pub(super) fn el(self) -> El {
        match self {
            CheckParam::Setup => El::Late,
            CheckParam::Hold => El::Early,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            CheckParam::Setup => "setup",
            CheckParam::Hold => "hold",
        }
    }
}

/// One point of a path.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PointOut {
    /// `pin` or `net`.
    pub kind: String,
    /// The flat name of the pin, or the name of the net.
    pub name: String,
    /// The library cell of a cell pin.
    pub cell: Option<String>,
    /// The number of sinks of the net the pin drives.
    pub fanout: Option<u32>,
    /// The load on the net the pin drives, in fF.
    pub cap: Option<f64>,
    /// The slew in ps.
    pub slew: Option<f64>,
    /// The delay added at the point, in ps.
    pub incr: f64,
    /// The arrival time in ps.
    pub at: f64,
    /// The edge at the pin, `rise` or `fall`.
    pub edge: String,
    /// With `detail`: the instance of a cell pin, by its flat name; absent for a port and a net.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inst: Option<String>,
    /// With `detail`: the x of the pin in DBU; absent for a net, an unplaced pin or a pin with
    /// no shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    /// With `detail`: the y of the pin in DBU.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    /// With `detail`: the box `[x0, y0, x1, y1]` in DBU of the placed instance of a cell pin,
    /// from its origin, orientation and the size of its master; absent for a port, a net, an
    /// unplaced instance and a module instance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rect: Option<[i32; 4]>,
}

/// The launch side of a path.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LaunchOut {
    /// The launch clock; `null` for a path with no launch clock (from an input port without an
    /// input delay that a maximum delay starts).
    pub clock: Option<String>,
    /// The edge of the clock at its source, `rise` or `fall`.
    pub edge: String,
    /// `input_port`, `register`, `clock_data` or `latch_borrow` (the data pin of a latch that
    /// borrowed time).
    pub kind: String,
    /// The first pin of the path.
    pub start: String,
    /// The instance of a register, or the port.
    pub name: String,
    /// The library cell of a register.
    pub cell: Option<String>,
    /// The time of the launch edge in ps.
    pub clock_time: f64,
    /// The clock network delay up to the start in ps.
    pub latency: f64,
    /// The input delay of an input port in ps.
    pub ext_delay: Option<f64>,
    /// The time a latch borrowed after its opening edge in ps.
    pub borrow: Option<f64>,
    /// With `detail`: whether the clock latency is the propagated delay of the clock (otherwise
    /// the latency of the constraints).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub propagated: Option<bool>,
}

/// The capture side of a path.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CaptureOut {
    /// The capture clock; `null` for a check with no capture clock (a maximum delay at an output
    /// port without an output delay).
    pub clock: Option<String>,
    /// The capture edge at the clock source, `rise` or `fall`.
    pub edge: String,
    /// `flop`, `output_port`, `latch`, `clock_gate` or `async_pin`.
    pub kind: String,
    /// The instance of a register, or the port.
    pub name: String,
    /// The library cell of a register.
    pub cell: Option<String>,
    /// `lib_setup`, `lib_hold`, `lib_recovery`, `lib_removal`, `output_delay`, `time_borrowed` (the setup check of a latch,
    /// against the opening edge plus the time borrowed) or `max_delay` (a maximum delay at an
    /// output port without an output delay, with no capture clock).
    pub check: String,
    /// The time of the capture edge in ps, without latency.
    pub edge_time: f64,
    /// The clock network delay at the capture pin in ps.
    pub latency: f64,
    /// What the check adds to the required time in ps.
    pub check_delta: f64,
    /// What the clock uncertainty adds to the required time in ps.
    pub uncertainty_delta: f64,
    /// With `detail`: whether the clock latency is the propagated delay of the clock.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub propagated: Option<bool>,
}

/// A path.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PathOut {
    /// `setup` or `hold`.
    pub check: String,
    /// The endpoint pin.
    pub endpoint: String,
    /// The edge of the data at the endpoint, `rise` or `fall`.
    pub edge: String,
    /// The ID of the launch tag. It names the tag only within one run of the command.
    pub tag: u32,
    /// The slack in ps.
    pub slack: f64,
    /// The arrival time at the endpoint in ps.
    pub arrival: f64,
    /// The required time at the endpoint in ps.
    pub required: f64,
    /// The launch side.
    pub launch: LaunchOut,
    /// The capture side. `null` when the endpoint has no check of its own for the required
    /// time of the path (`TIM0705`).
    pub capture: Option<CaptureOut>,
    /// The points from the startpoint to the endpoint.
    pub points: Vec<PointOut>,
    /// The abstract estimated cell views the path passes through, sorted. Their timing is a
    /// model estimate.
    pub estimated_macros: Vec<String>,
    /// The number of nets the data crosses; given with `detail` and when `points` is false (a
    /// row has no points to count them in).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// The data path delay in ps: the arrival at the endpoint less the arrival of the launch
    /// clock at the start; given with `detail` and when `points` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<f64>,
}

/// The JSON form of `p`: exact values, `-0.0` written as `0.0`.
pub(super) fn path_out(t: &Timer, check: CheckParam, p: &Path) -> PathOut {
    path_out_with(t, check, p, None)
}

/// What `detail` reads: the design, for the places of the pins and the boxes of their cells.
pub(super) struct Detail<'a> {
    design: &'a craft_db::Design,
    /// The place of each port met so far: a port costs one scan of the I/O pins.
    ports: std::cell::RefCell<std::collections::BTreeMap<u32, Option<(i32, i32)>>>,
}

impl<'a> Detail<'a> {
    pub(super) fn new(design: &'a craft_db::Design) -> Self {
        Self {
            design,
            ports: std::cell::RefCell::default(),
        }
    }

    /// The place, the box of the cell and the instance of the pin of vertex `v`.
    fn at(&self, t: &Timer, v: sc_timing::VertexId) -> DetailAt {
        let d = self.design;
        let Some(src) = t.graph().vertex_src.get(v.0 as usize) else {
            return DetailAt::default();
        };
        let pins = d.pins.len();
        if src.0 < pins {
            let at = d
                .pin_point(craft_core::id::PinId::new(src.0))
                .ok()
                .map(|p| (p.x, p.y));
            let inst = d.pins.inst.get(src.0).raw();
            DetailAt {
                at,
                rect: sc_cmd_view::inspect::instance_rect(d, inst),
                inst: Some(d.inst_name(inst).into_owned()),
            }
        } else {
            let port = src.0 - pins;
            let at = *self.ports.borrow_mut().entry(port).or_insert_with(|| {
                d.port_point(craft_core::id::PortId::new(port))
                    .ok()
                    .map(|p| (p.x, p.y))
            });
            DetailAt {
                at,
                ..DetailAt::default()
            }
        }
    }
}

/// What `detail` finds at a pin.
#[derive(Default)]
struct DetailAt {
    at: Option<(i32, i32)>,
    rect: Option<[i32; 4]>,
    inst: Option<String>,
}

/// [`path_out`] with, for `Some(detail)`, the places of the points and the clock mode of the
/// launch and capture sides.
pub(super) fn path_out_with(
    t: &Timer,
    check: CheckParam,
    p: &Path,
    detail: Option<&Detail<'_>>,
) -> PathOut {
    let l = &p.launch;
    PathOut {
        check: check.name().to_owned(),
        endpoint: p.endpoint_name.clone(),
        edge: edge(p.rf),
        estimated_macros: p.estimated.clone(),
        depth: None,
        delay: None,
        tag: p.tag.0,
        slack: z(p.slack),
        arrival: z(p.arrival),
        required: z(p.required),
        launch: LaunchOut {
            clock: (l.clock != UNCLOCKED).then(|| l.clock_name.clone()),
            edge: edge(l.edge),
            kind: match l.kind {
                StartKind::InputPort => "input_port",
                StartKind::Register(_) => "register",
                StartKind::ClockData => "clock_data",
                StartKind::LatchBorrow => "latch_borrow",
                StartKind::Boundary => "boundary",
            }
            .to_owned(),
            start: t.name(l.start),
            name: l.name.clone(),
            cell: l.cell.clone(),
            clock_time: z(l.clock_time),
            latency: z(l.latency),
            ext_delay: l.ext_delay.map(z),
            borrow: l.borrow.map(z),
            propagated: detail.map(|_| l.propagated),
        },
        capture: p.capture.as_ref().map(|c| {
            let cap = &c.capture;
            CaptureOut {
                clock: (cap.clock != UNCLOCKED).then(|| c.clock_name.clone()),
                edge: edge(cap.edge),
                kind: match c.kind {
                    EndKind::FlopD => "flop",
                    EndKind::Output => "output_port",
                    EndKind::LatchD => "latch",
                    EndKind::IcgEnable => "clock_gate",
                    EndKind::AsyncPin => "async_pin",
                    EndKind::Boundary => "boundary",
                }
                .to_owned(),
                name: c.name.clone(),
                cell: c.cell.clone(),
                check: match cap.label {
                    CheckLabel::LibSetup => "lib_setup",
                    CheckLabel::LibHold => "lib_hold",
                    CheckLabel::LibRecovery => "lib_recovery",
                    CheckLabel::LibRemoval => "lib_removal",
                    CheckLabel::OutputDelay => "output_delay",
                    CheckLabel::TimeBorrowed => "time_borrowed",
                    CheckLabel::MaxDelay => "max_delay",
                    CheckLabel::Boundary => "boundary",
                }
                .to_owned(),
                edge_time: z(cap.edge_time),
                latency: z(cap.latency),
                check_delta: z(cap.check_delta),
                uncertainty_delta: z(cap.unc_delta),
                propagated: detail.map(|_| c.propagated),
            }
        }),
        points: p
            .points
            .iter()
            .map(|x| {
                let found = match detail {
                    Some(d) if x.kind == PointKind::Pin => d.at(t, x.vertex),
                    _ => DetailAt::default(),
                };
                PointOut {
                    kind: match x.kind {
                        PointKind::Pin => "pin",
                        PointKind::Net => "net",
                    }
                    .to_owned(),
                    name: x.name.clone(),
                    cell: x.cell.clone(),
                    fanout: x.fanout,
                    cap: x.cap.map(z),
                    slew: finite(x.slew),
                    incr: z(x.incr),
                    at: z(x.at),
                    edge: edge(x.rf),
                    inst: found.inst,
                    x: found.at.map(|a| a.0),
                    y: found.at.map(|a| a.1),
                    rect: found.rect,
                }
            })
            .collect(),
    }
}

fn pin_of(t: &Timer, name: &str) -> Result<sc_timing::VertexId, Diagnostic> {
    t.vertex(name).ok_or_else(|| {
        Diagnostic::new(
            QUERY_NO_PIN,
            format!("the timing graph has no pin or port named `{name}`"),
        )
    })
}

/// The parameters of `timing.slack`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SlackParams {
    /// The flat name of a pin or port: the instance path, `/` and the pin name, or the port name.
    /// Not with `scope`.
    #[serde(default)]
    pub pin: Option<String>,
    /// The reference of a node of the recorded hierarchy (`hier:<node>`, see `design.find` with kind
    /// `hier_node`) instead of a pin: the slack of the endpoints in its subtree, as `scope` of the
    /// output. Not with `pin`.
    #[serde(default)]
    pub scope: Option<String>,
    /// The name of a scenario (`timing.scenarios`). Without it the slack is the worst over the
    /// scenarios that cover the check.
    #[serde(default)]
    pub scenario: Option<String>,
}

/// The slack of one edge pair.
#[derive(Debug, Serialize, JsonSchema)]
pub struct EdgeSlacks {
    /// The slack of the rising edge in ps; `null` when no constrained path reaches it.
    pub rise: Option<f64>,
    /// The slack of the falling edge in ps; `null` when no constrained path reaches it.
    pub fall: Option<f64>,
}

/// The output of `timing.slack`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SlackOut {
    /// The pin, or the reference of the scope.
    pub pin: String,
    /// The setup slack; both edges `null` for a scope.
    pub setup: EdgeSlacks,
    /// The hold slack; both edges `null` for a scope.
    pub hold: EdgeSlacks,
    /// With `scope`: the endpoints of the subtree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<ScopeSlack>,
}

/// One check of the endpoints of a hierarchy node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct ScopeCheck {
    /// The endpoints with a slack.
    pub timed: u64,
    /// The endpoints with a negative slack.
    pub failing: u64,
    /// The worst slack in ps; `null` when no endpoint has one.
    pub worst: Option<f64>,
}

/// The endpoints in the subtree of a hierarchy node.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ScopeSlack {
    /// The node.
    pub node: u32,
    /// The setup check.
    pub setup: ScopeCheck,
    /// The hold check.
    pub hold: ScopeCheck,
}

struct SlackCmd;

impl Command<Ctx> for SlackCmd {
    type Params = SlackParams;
    type Output = SlackOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.slack",
            "Give the setup and hold slack of one pin",
            CommandKind::Query,
            Stability::Experimental,
            KNOBS,
            &[],
        )
        .with_description(
            "Returns the setup and hold slack of one pin or port, for the rising and the falling edge, in ps. A slack is the minimum over the launch clocks that reach the pin.\n\n\
            An edge that no constrained path reaches has a slack of `null`: the pin has no constraint there, which is not a pass. A pin that is not an endpoint has the slack of the worst endpoint it feeds.\n\n\
            The command builds the timer from the committed design and changes nothing. A name that is no pin is `TIM0702`. With `timing.wire = steiner` the design must be placed (`TIM0404`).",
        )
        .with_examples(const { &[
            Example::script(
                "Ask for the slack at a register input",
                r"knob set diag.policy {TIM0304 allow}
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
timing.slack -pin f0/D -label slack
",
            ),
        ]})
        .with_see_also(&["timing.paths", "timing.report"])
        .with_diagnostics(&["TIM0702", "TIM0404", "APP1415", "APP1416", "APP1423", "APP1424", "APP1425"])
        .with_plain_strings(&["pin", "scope", "scenario"])
        .with_phases(&["build", "update"])
        .with_serving(craft_api::command::Serving::WithTimer)
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: SlackParams) -> Result<SlackOut, Diagnostic> {
        let mut t = timer(ctx)?;
        let sc = scenario_of(&t, p.scenario.as_deref())?;
        let pin = match (&p.pin, &p.scope) {
            (Some(pin), None) => pin.clone(),
            (None, Some(scope)) => {
                return scope_slack(ctx, &mut t, scope, sc, p.scenario.is_none());
            }
            _ => {
                return Err(Diagnostic::new(
                    craft_cmd_base::codes::INSPECT_INVALID,
                    "give `pin` or `scope`, one of them",
                ));
            }
        };
        let v = pin_of(&t, &pin)?;
        let mut read = |el| -> Result<EdgeSlacks, Diagnostic> {
            let s = t.slack(v, sc, el)?;
            Ok(EdgeSlacks {
                rise: s.and_then(|s| finite(s[0])),
                fall: s.and_then(|s| finite(s[1])),
            })
        };
        Ok(SlackOut {
            pin,
            setup: read(El::Late)?,
            hold: read(El::Early)?,
            scope: None,
        })
    }
}

/// The check summary of every node of the hierarchy: the endpoints of the subtree, made once per
/// timer of a served view (`TimerModel::cached`).
#[derive(Debug)]
pub(crate) struct HierTiming {
    sub: Vec<[ScopeCheck; 2]>,
}

fn add_slack(c: &mut ScopeCheck, s: f64) {
    c.timed += 1;
    c.failing += u64::from(s < 0.0);
    c.worst = Some(c.worst.map_or(s, |w| w.min(s)));
}

/// Endpoints per task of the map from endpoint to node.
const ENDPOINT_CHUNK: usize = 16 * 1024;

impl HierTiming {
    /// The summary for `h`: the endpoints are mapped to their nodes in parallel in chunks, the
    /// counts are added in endpoint order (integers and a minimum, so any order gives the same
    /// numbers), and the nodes add up to their parents in one backward pass over the nodes.
    #[allow(
        clippy::many_single_char_names,
        clippy::cast_possible_truncation,
        clippy::needless_range_loop,
        reason = "a pass over the nodes by row index, two checks side by side"
    )]
    fn build(
        h: &sc_cmd_view::hier::HierIndex,
        d: &craft_db::Design,
        t: &mut Timer,
        sc: Scenario,
    ) -> Result<HierTiming, Diagnostic> {
        let n = h.len() as usize;
        // The node of the scope of each cell: the hierarchy index lists the scopes of the top in
        // the order of `TopScopes`, so a node is the position of its scope.
        let at = craft_db::TopScopes::of(d).positions();
        let mut sub = vec![[ScopeCheck::default(); 2]; n];
        for (k, el) in [El::Late, El::Early].into_iter().enumerate() {
            let slacks = t.endpoint_slacks(sc, el)?;
            let timer: &Timer = t;
            let starts: Vec<usize> = (0..slacks.len()).step_by(ENDPOINT_CHUNK).collect();
            let nodes = craft_kernel::try_map(&starts, |_, &lo| {
                Ok(slacks[lo..slacks.len().min(lo + ENDPOINT_CHUNK)]
                    .iter()
                    .map(|(ei, _)| {
                        // The scope column of the cell of the endpoint; a port is the top.
                        timer
                            .vertex_pin(timer.endpoints()[*ei].vertex)
                            .map_or(0, |p| {
                                let inst = *d.pins.inst.get(p.raw());
                                at.get(d.insts.scope.get(inst.raw()).index())
                                    .copied()
                                    .filter(|&k| k != u32::MAX)
                                    .unwrap_or(0)
                            })
                    })
                    .collect::<Vec<u32>>())
            })?;
            for (node, (_, s)) in nodes.iter().flatten().zip(&slacks) {
                add_slack(&mut sub[*node as usize][k], *s);
            }
        }
        for i in (1..n).rev() {
            let Some(p) = h.parent(i as u32) else {
                continue;
            };
            for k in 0..2 {
                let c = sub[i][k];
                let q = &mut sub[p as usize][k];
                q.timed += c.timed;
                q.failing += c.failing;
                q.worst = match (q.worst, c.worst) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
            }
        }
        Ok(HierTiming { sub })
    }
}

/// `timing.slack` with `scope`: the endpoints in the subtree of a hierarchy node.
fn scope_slack(
    ctx: &mut Ctx,
    t: &mut Timer,
    scope: &str,
    sc: Scenario,
    cacheable: bool,
) -> Result<SlackOut, Diagnostic> {
    let bad = |m: &str| Diagnostic::new(craft_cmd_base::codes::INSPECT_INVALID, m.to_owned());
    let (kind, name) =
        sc_cmd_view::inspect::model::parse_ref(scope).map_err(|e| bad(&e.message))?;
    if kind != sc_cmd_view::inspect::Kind::HierNode {
        return Err(bad("`scope` is a `hier:<node>` reference"));
    }
    let snap = ctx.db.snapshot();
    let view = sc_cmd_view::hier::of(ctx);
    let h = view.index(&snap.design)?;
    let node = sc_cmd_view::inspect::hier_check(h, name)?;
    // The served cache holds the worst over the scenarios; a named scenario is made on its own.
    let sums = match super::served_model(ctx) {
        Some(m) if cacheable => {
            m.cached("hier-timing", || HierTiming::build(h, &snap.design, t, sc))?
        }
        _ => std::sync::Arc::new(HierTiming::build(h, &snap.design, t, sc)?),
    };
    let [setup, hold] = sums.sub[node as usize];
    let no_edges = || EdgeSlacks {
        rise: None,
        fall: None,
    };
    Ok(SlackOut {
        pin: scope.to_owned(),
        setup: no_edges(),
        hold: no_edges(),
        scope: Some(ScopeSlack { node, setup, hold }),
    })
}

/// The parameters of `timing.paths`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PathsParams {
    /// Setup or hold.
    pub check: CheckParam,
    /// The most paths to return.
    pub count: u32,
    /// Only paths captured by the clock of this name.
    pub clock: Option<String>,
    /// Only paths to the pin or port of this flat name.
    pub endpoint: Option<String>,
    /// Only paths through the pin or port of this flat name.
    pub through: Option<String>,
    /// The paths of the order to leave out before the first one returned: the offset of a page.
    /// `skip` is at most 1000000 (`TIM0726`). A page (`skip` above 0, `points` false or
    /// `detail` true) has at most 1000 paths (`TIM0725`).
    #[serde(default)]
    pub skip: u32,
    /// Only paths that start at this instance, port or clock pin, found among the first `scan`
    /// paths that the other filters keep; the output says how many were walked (`scanned`) and
    /// whether the limit ended the search (`truncated`).
    #[serde(default)]
    pub from: Option<String>,
    /// The paths walked to find those that start at `from`; 2000 without it.
    #[serde(default)]
    pub scan: Option<u32>,
    /// Only paths with a slack of at least this many ps. The paths before the range are walked
    /// and left out, at most 1000000.
    #[serde(default)]
    pub slack_min: Option<f64>,
    /// Only paths with a slack below this many ps. The order is by slack, so the walk ends at the
    /// first path that is not below it.
    #[serde(default)]
    pub slack_max: Option<f64>,
    /// Whether each path has its points. Without them a path is a row of a table.
    #[serde(default = "yes")]
    pub points: bool,
    /// Adds what a viewer draws: the place of each pin and the box of its cell on the points
    /// (`inst`, `x`, `y`, `rect`, in DBU), whether the clock latency of the launch and capture
    /// sides is propagated (`propagated`), and the `depth` and `delay` of the path.
    #[serde(default)]
    pub detail: bool,
    /// The name of the scenario whose paths are returned (`timing.scenarios`). Without it, the
    /// scenario with the worst slack for the check among those that cover it.
    #[serde(default)]
    pub scenario: Option<String>,
}

fn yes() -> bool {
    true
}

/// The most paths of a page.
const MAX_PAGE: usize = 1000;
/// The most paths a request walks to reach its first row (`skip`, `slack_min`).
const MAX_WALK: usize = 1_000_000;
/// The paths walked to find those that start at `from`, without `scan`.
const MAX_SCAN: usize = 2000;

/// The output of `timing.paths`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PathsOut {
    /// `setup` or `hold`.
    pub check: String,
    /// With more than one scenario: the name of the scenario the paths are of. Absent with one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    /// The paths, worst first.
    pub paths: Vec<PathOut>,
    /// With `from` or a slack range: the number of paths walked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanned: Option<usize>,
    /// True when `from` or a slack range was given and the walk limit was reached, so a matching
    /// path may be missing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

struct PathsCmd;

impl Command<Ctx> for PathsCmd {
    type Params = PathsParams;
    type Output = PathsOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.paths",
            "Return the worst setup or hold paths",
            CommandKind::Query,
            Stability::Experimental,
            KNOBS,
            &[],
        )
        .with_description(
            "Returns the worst setup or hold paths as structured data: for each path the endpoint, the edge, the slack, the launch and capture sides and every point with its cell, fanout, load, slew, delay and arrival. Values are exact, in ps and fF.\n\n\
            At most `count` paths come back, and at most `timing.paths_per_endpoint` for one endpoint. A path is the worst path of one launch clock, launch edge and data edge at its endpoint; with `through`, it is the worst path through that pin for each launch and edge at the pin (the walk back from the pin and then on to the endpoint that sets its required time). Paths are ordered by slack, then the source ID of the endpoint pin, then the edge (rise first), then the launch tag.\n\n\
            `clock` (the capture clock), `endpoint` and `through` keep only the paths that match; with `through` and `endpoint` it is the worst path from that pin to that endpoint, found by a search of its own. A name that is no pin is `TIM0702`, a name that is no clock `TIM0703`. Endpoints without a capture clock or without a launch have no path and are reported as notes (`TIM0501`, `TIM0505`). Fewer paths than `count` is a note (`TIM0706`). A path whose endpoint has no check of its own for its required time has no capture side (`TIM0705`).\n\n\
            A viewer pages through the paths: `skip` leaves out the first paths of the order, `slack_min` and `slack_max` keep the paths in a slack range, `from` keeps the paths that start at an instance, a port or a clock pin (found among the first `scan` paths, 2000 without it, and `truncated` says when that limit ended the search), `points` false gives rows without points and `detail` adds the place of each pin, the box and the instance of its cell and whether the clock latency is propagated; both give the `depth` (the number of nets) and the `delay` of each path. A page has at most 1000 paths (`TIM0725`), `skip` is at most 1000000 (`TIM0726`), and a server that runs the command bounds `count` and `scan` for every request (`TIM0725`, `TIM0727`).\n\n\
            The paths are those of one scenario (`timing.scenarios`): the one `scenario` names (an unknown name is `APP1425`), or without it the scenario with the worst slack for the check, which the output names when the design has more than one.\n\n\
The command builds the timer from the committed design and changes nothing.",
        )
        .with_examples(const { &[
            Example::script(
                "Get the worst setup path to a register input",
                r"knob set diag.policy {TIM0304 allow}
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
timing.paths -check setup -count 1 -endpoint f0/D -label paths
",
            ),
        ]})
        .with_see_also(&["timing.report", "timing.slack"])
        .with_diagnostics(&["APP1425", "TIM0702", "TIM0703", "TIM0705", "TIM0706", "TIM0501", "TIM0505", "TIM0404", "TIM0725", "TIM0726", "TIM0727"])
        .with_plain_strings(&["clock", "endpoint", "through", "from", "scenario"])
        .with_phases(&["build", "update"])
        .with_serving(craft_api::command::Serving::WithTimer)
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: PathsParams) -> Result<PathsOut, Diagnostic> {
        // Page and scan bounds: the server sets them in the environment and they hold for every
        // request; a session has none, and the page bound holds only for a page.
        let limits = ctx.env.query_limits;
        let page_cap = match limits {
            Some(l) => Some(l.max_page),
            None if p.skip > 0 || !p.points || p.detail => Some(MAX_PAGE),
            None => None,
        };
        if let Some(cap) = page_cap
            && usize::try_from(p.count).unwrap_or(usize::MAX) > cap
        {
            return Err(Diagnostic::new(
                QUERY_PAGE_LIMIT,
                format!("a page has at most {cap} paths, `count` is {}", p.count),
            ));
        }
        if let Some(l) = limits
            && p.scan
                .map_or(MAX_SCAN, |n| usize::try_from(n).unwrap_or(usize::MAX))
                > l.max_scan
        {
            return Err(Diagnostic::new(
                QUERY_SCAN_LIMIT,
                format!("`scan` is above the scan limit {}", l.max_scan),
            ));
        }
        if usize::try_from(p.skip).unwrap_or(usize::MAX) > MAX_WALK {
            return Err(Diagnostic::new(
                QUERY_WALK_LIMIT,
                format!("`skip` is above the walk limit {MAX_WALK}"),
            ));
        }
        let mut t = timer(ctx)?;
        let snap = ctx.db.snapshot();
        let detail = Detail::new(&snap.design);
        let sc = one_scenario_of(&mut t, p.scenario.as_deref(), p.check.el())?;
        let scenario =
            (t.scenarios().len() > 1).then(|| t.scenarios()[usize::from(sc.0)].name.clone());
        let walked = walk(&mut t, &p, sc, &|t, path| {
            let mut out = path_out_with(t, p.check, path, p.detail.then_some(&detail));
            if p.detail || !p.points {
                out.depth = Some(
                    u32::try_from(out.points.iter().filter(|x| x.kind == "net").count())
                        .unwrap_or(u32::MAX),
                );
                out.delay = Some(z(out.arrival - (out.launch.clock_time + out.launch.latency)));
            }
            if !p.points {
                out.points.clear();
            }
            out
        })?;
        if !walked.filtered {
            for note in t.path_notes() {
                ctx.env.emit(note.clone());
            }
        }
        Ok(PathsOut {
            check: p.check.name().to_owned(),
            scenario,
            paths: walked.items,
            scanned: walked.scanned,
            truncated: walked.truncated,
        })
    }
}

/// What a walk gave.
struct Walked {
    items: Vec<PathOut>,
    scanned: Option<usize>,
    truncated: bool,
    /// A slack range or `from` was given: the walk may end early, and the notes of the timer
    /// are then empty.
    filtered: bool,
}

/// The paths `skip` to `skip + count` of the order for `p`, each made by `make` from the timer
/// and the path (the path is dropped after). The order is that of [`Timer::critical_paths`].
///
/// Cost: without a filter the walk is the walk of `critical_paths` up to `skip + count` paths,
/// one path alive at a time, with no more memory than the answer. A slack range walks the paths
/// before it too (in order, none kept, at most [`MAX_WALK`]); `from` walks up to `scan` ([`MAX_SCAN`] without it). With
/// `through` the timer builds every path through that pin before it gives the first (the cone of
/// the pin). The walk is serial, so there is no per-thread term.
fn walk(
    t: &mut Timer,
    p: &PathsParams,
    sc: Scenario,
    make: &dyn Fn(&Timer, &Path) -> PathOut,
) -> Result<Walked, Diagnostic> {
    let clock = p
        .clock
        .as_deref()
        .map(|name| super::clocks::clock_of(t, name))
        .transpose()?;
    let endpoint = p.endpoint.as_deref().map(|n| pin_of(t, n)).transpose()?;
    let through = p.through.as_deref().map(|n| pin_of(t, n)).transpose()?;
    let f = PathFilter {
        clock,
        endpoint,
        through,
        tag: None,
        el: p.check.el(),
    };
    let skip = usize::try_from(p.skip).unwrap_or(usize::MAX);
    let count = usize::try_from(p.count).unwrap_or(usize::MAX);
    let want = skip.saturating_add(count);
    let filtered = p.from.is_some() || p.slack_min.is_some() || p.slack_max.is_some();
    let fetch = if p.slack_min.is_some() {
        MAX_WALK.max(want)
    } else if p.from.is_some() {
        p.scan
            .map_or(MAX_SCAN, |n| usize::try_from(n).unwrap_or(usize::MAX))
            .max(want)
    } else {
        want
    };
    let mut items = Vec::new();
    let (mut walked, mut matched, mut done) = (0_usize, 0_usize, false);
    let mut sink = |t: &Timer, path: Path| -> Result<(), Diagnostic> {
        walked += 1;
        let slack = z(path.slack);
        if p.slack_max.is_some_and(|hi| slack >= hi) {
            // Worst first: no later path is below the range.
            done = true;
            return Err(Diagnostic::new(INVARIANT, "past the range"));
        }
        let keep = p.slack_min.is_none_or(|lo| slack >= lo)
            && p.from
                .as_ref()
                .is_none_or(|from| path.launch.name == *from || t.name(path.launch.start) == *from);
        if keep {
            if matched >= skip {
                items.push(make(t, &path));
            }
            matched += 1;
            if matched >= want {
                done = true;
                // Ends a walk that would go on: the walk gives no other way to stop.
                if fetch > want {
                    return Err(Diagnostic::new(INVARIANT, "enough paths"));
                }
            }
        }
        Ok(())
    };
    let ended = t.critical_paths_each(sc, fetch, &f, &mut sink);
    if let Err(d) = ended
        && !done
    {
        return Err(d);
    }
    Ok(Walked {
        items,
        scanned: filtered.then_some(walked),
        truncated: filtered && !done && walked >= fetch,
        filtered,
    })
}
