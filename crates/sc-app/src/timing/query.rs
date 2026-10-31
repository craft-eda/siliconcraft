//! `timing.slack` and `timing.paths`, and the JSON form of a path.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_timing::checks::EndKind;
use sc_timing::checks::flop::CheckLabel;
use sc_timing::codes::{QUERY_NO_CLOCK, QUERY_NO_PIN};
use sc_timing::cons::UNCLOCKED;
use sc_timing::path::{PointKind, StartKind};
use sc_timing::{ClockId, El, Path, PathFilter, Rf, Scenario, Timer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{KNOBS, timer};
use crate::registry::Registry;

const SC: Scenario = Scenario(0);

pub(super) fn add(reg: &mut Registry) {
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
}

/// The capture side of a path.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CaptureOut {
    /// The capture clock; `null` for a check with no capture clock (a maximum delay at an output
    /// port without an output delay).
    pub clock: Option<String>,
    /// The capture edge at the clock source, `rise` or `fall`.
    pub edge: String,
    /// `flop`, `output_port`, `latch` or `clock_gate`.
    pub kind: String,
    /// The instance of a register, or the port.
    pub name: String,
    /// The library cell of a register.
    pub cell: Option<String>,
    /// `lib_setup`, `lib_hold`, `output_delay`, `time_borrowed` (the setup check of a latch,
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
}

/// The JSON form of `p`: exact values, `-0.0` written as `0.0`.
pub(super) fn path_out(t: &Timer, check: CheckParam, p: &Path) -> PathOut {
    let l = &p.launch;
    PathOut {
        check: check.name().to_owned(),
        endpoint: p.endpoint_name.clone(),
        edge: edge(p.rf),
        estimated_macros: p.estimated.clone(),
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
            }
            .to_owned(),
            start: t.name(l.start),
            name: l.name.clone(),
            cell: l.cell.clone(),
            clock_time: z(l.clock_time),
            latency: z(l.latency),
            ext_delay: l.ext_delay.map(z),
            borrow: l.borrow.map(z),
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
                }
                .to_owned(),
                name: c.name.clone(),
                cell: c.cell.clone(),
                check: match cap.label {
                    CheckLabel::LibSetup => "lib_setup",
                    CheckLabel::LibHold => "lib_hold",
                    CheckLabel::OutputDelay => "output_delay",
                    CheckLabel::TimeBorrowed => "time_borrowed",
                    CheckLabel::MaxDelay => "max_delay",
                }
                .to_owned(),
                edge_time: z(cap.edge_time),
                latency: z(cap.latency),
                check_delta: z(cap.check_delta),
                uncertainty_delta: z(cap.unc_delta),
            }
        }),
        points: p
            .points
            .iter()
            .map(|x| PointOut {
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
    pub pin: String,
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
    /// The pin.
    pub pin: String,
    /// The setup slack.
    pub setup: EdgeSlacks,
    /// The hold slack.
    pub hold: EdgeSlacks,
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
            Example::flow(
                "Ask for the slack at a register input",
                r#"[knobs.diag.policy]
TIM0303 = "allow"
TIM0304 = "allow"

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "slack"
command = "timing.slack"
params = { pin = "f0/D" }
"#,
            ),
        ]})
        .with_see_also(&["timing.paths", "timing.report"])
        .with_diagnostics(&["TIM0702", "TIM0404"])
        .with_plain_strings(&["pin"])
        .with_phases(&["build", "update"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: SlackParams) -> Result<SlackOut, Diagnostic> {
        let mut t = timer(ctx)?;
        let v = pin_of(&t, &p.pin)?;
        let mut read = |el| -> Result<EdgeSlacks, Diagnostic> {
            let s = t.slack(v, SC, el)?;
            Ok(EdgeSlacks {
                rise: s.and_then(|s| finite(s[0])),
                fall: s.and_then(|s| finite(s[1])),
            })
        };
        Ok(SlackOut {
            pin: p.pin,
            setup: read(El::Late)?,
            hold: read(El::Early)?,
        })
    }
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
}

/// The output of `timing.paths`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PathsOut {
    /// `setup` or `hold`.
    pub check: String,
    /// The paths, worst first.
    pub paths: Vec<PathOut>,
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
            The command builds the timer from the committed design and changes nothing.",
        )
        .with_examples(const { &[
            Example::flow(
                "Get the worst setup path to a register input",
                r#"[knobs.diag.policy]
TIM0303 = "allow"
TIM0304 = "allow"

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "paths"
command = "timing.paths"
params = { check = "setup", count = 1, endpoint = "f0/D" }
"#,
            ),
        ]})
        .with_see_also(&["timing.report", "timing.slack"])
        .with_diagnostics(&["TIM0702", "TIM0703", "TIM0705", "TIM0706", "TIM0501", "TIM0505", "TIM0404"])
        .with_plain_strings(&["clock", "endpoint", "through"])
        .with_phases(&["build", "update"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: PathsParams) -> Result<PathsOut, Diagnostic> {
        let mut t = timer(ctx)?;
        let clock = match &p.clock {
            Some(name) => Some(
                t.resolved()
                    .clocks
                    .iter()
                    .position(|c| &c.name == name)
                    .and_then(|i| u32::try_from(i).ok())
                    .map(ClockId)
                    .ok_or_else(|| {
                        Diagnostic::new(
                            QUERY_NO_CLOCK,
                            format!("the constraints define no clock named `{name}`"),
                        )
                    })?,
            ),
            None => None,
        };
        let endpoint = p.endpoint.as_deref().map(|n| pin_of(&t, n)).transpose()?;
        let through = p.through.as_deref().map(|n| pin_of(&t, n)).transpose()?;
        let f = PathFilter {
            clock,
            endpoint,
            through,
            tag: None,
            el: p.check.el(),
        };
        let n = usize::try_from(p.count).unwrap_or(usize::MAX);
        let paths = t.critical_paths(n, &f)?;
        for note in t.path_notes() {
            ctx.env.emit(note.clone());
        }
        Ok(PathsOut {
            check: p.check.name().to_owned(),
            paths: paths.iter().map(|x| path_out(&t, p.check, x)).collect(),
        })
    }
}
