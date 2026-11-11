//! `timing.clock_latency` and `timing.clock_skew`: the latency of the clocks at their clock
//! pins and the skew of each clock, read from `sc_timing::skew`.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_timing::codes::{QUERY_NO_CLOCK, QUERY_NO_PIN};
use sc_timing::skew::{ClockSkew, GlobalSkew, PairSkew, SinkKind, SinkLatency};
use sc_timing::{ClockId, El, Rf, Timer};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{KNOBS, timer};
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(LatencyCmd));
    reg.add(Box::new(SkewCmd));
}

/// A float for the JSON form: `-0.0` is `0.0`, a value that is not finite is `null`.
fn finite(x: f64) -> Option<f64> {
    x.is_finite().then_some(x + 0.0)
}

fn edge(rf: Rf) -> String {
    match rf {
        Rf::Rise => "rise",
        Rf::Fall => "fall",
    }
    .to_owned()
}

/// The clock of name `name`.
pub(crate) fn clock_of(t: &Timer, name: &str) -> Result<ClockId, Diagnostic> {
    t.resolved()
        .clocks
        .iter()
        .position(|c| c.name == name)
        .and_then(|i| u32::try_from(i).ok())
        .map(ClockId)
        .ok_or_else(|| {
            Diagnostic::new(
                QUERY_NO_CLOCK,
                format!("the constraints define no clock named `{name}`"),
            )
        })
}

/// Early and late values of one edge, in ps.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EarlyLate {
    /// The early value; `null` when there is none.
    pub early: Option<f64>,
    /// The late value; `null` when there is none.
    pub late: Option<f64>,
}

/// Values for the rising and the falling edge at the pin.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ByEdge {
    /// The rising edge at the pin.
    pub rise: EarlyLate,
    /// The falling edge at the pin.
    pub fall: EarlyLate,
}

fn by_edge(f: impl Fn(El, Rf) -> f64) -> ByEdge {
    let el = |rf| EarlyLate {
        early: finite(f(El::Early, rf)),
        late: finite(f(El::Late, rf)),
    };
    ByEdge {
        rise: el(Rf::Rise),
        fall: el(Rf::Fall),
    }
}

/// The latency of one clock at one clock pin.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SinkOut {
    /// The clock pin by its flat name.
    pub pin: String,
    /// The clock.
    pub clock: String,
    /// `register` (a clock-to-output arc starts at the pin: a flop or a latch) or `gate` (the
    /// clock pin of a clock gate).
    pub kind: String,
    /// `rise` when a rising edge at the clock source is a rising edge at the pin, `fall` when
    /// the network inverts it.
    pub polarity: String,
    /// Whether the clock is propagated at the pin; otherwise the latency is that of the
    /// constraints.
    pub propagated: bool,
    /// The source latency, in ps.
    pub source: ByEdge,
    /// The network latency, in ps: the propagated delay, or the latency of the constraints.
    pub network: ByEdge,
    /// Source plus network latency, in ps.
    pub latency: ByEdge,
    /// The slew of the clock at the pin, in ps; 0 for an ideal clock.
    pub slew: ByEdge,
}

pub(crate) fn sink_out(t: &Timer, s: &SinkLatency) -> SinkOut {
    SinkOut {
        pin: t.name(s.pin),
        clock: t.clock_name(s.clock),
        kind: match s.kind {
            SinkKind::Register => "register",
            SinkKind::Gate => "gate",
        }
        .to_owned(),
        polarity: edge(s.pol),
        propagated: s.propagated,
        source: by_edge(|el, rf| s.source[el.idx()][rf.idx()]),
        network: by_edge(|el, rf| s.network[el.idx()][rf.idx()]),
        latency: by_edge(|el, rf| s.latency(el, rf)),
        slew: by_edge(|el, rf| s.slew[el.idx()][rf.idx()]),
    }
}

/// The parameters of `timing.clock_latency`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LatencyParams {
    /// Only the clock of this name.
    pub clock: Option<String>,
    /// Only the clock pin of this flat name.
    pub pin: Option<String>,
}

/// The output of `timing.clock_latency`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LatencyOut {
    /// The clock pins, in the order of the timing graph, each clock that reaches a pin once.
    pub sinks: Vec<SinkOut>,
}

struct LatencyCmd;

macro_rules! flow_head {
    () => {
        r#"[knobs]
"timing.clocks" = "propagated"

[knobs.diag.policy]
TIM0303 = "allow"
TIM0304 = "allow"

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/clock_tree.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/clock_tree.sdc"] }
"#
    };
}

impl Command<Ctx> for LatencyCmd {
    type Params = LatencyParams;
    type Output = LatencyOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.clock_latency",
            "Give the latency of the clocks at their clock pins",
            CommandKind::Query,
            Stability::Experimental,
            KNOBS,
            &[],
        )
        .with_description(
            "Returns, for every clock pin of a register, latch or clock gate and every clock that reaches it, the source latency, the network latency, their sum and the slew of the clock, early and late, for the rising and the falling edge at the pin, in ps.\n\n\
            A propagated clock (`set_propagated_clock`, or `timing.clocks = propagated`) has the delay of its network as network latency: the delays of the clock buffers, inverters, gates and wires from its source, with the delay calculation of the timer; its slew is the propagated one. An ideal clock has the latency of the constraints and slew 0. A generated clock with a propagated master has the delay of the master to its pins as source latency.\n\n\
            `clock` and `pin` keep only the clock pins that match. A name that is no pin is `TIM0702`, a name that is no clock `TIM0703`. The command builds the timer from the committed design and changes nothing.",
        )
        .with_examples(const { &[
            Example::flow(
                "Get the latency of the clock at one register",
                concat!(flow_head!(), r#"
[[step]]
path = "latency"
command = "timing.clock_latency"
params = { pin = "f0/CLK" }
"#),
            ),
        ]})
        .with_see_also(&["timing.clock_skew", "timing.report", "cts.report"])
        .with_diagnostics(&["TIM0702", "TIM0703", "TIM0404", "TIM0286", "TIM0287", "TIM0288"])
        .with_plain_strings(&["clock", "pin"])
        .with_phases(&["build", "update"])
        .with_serving(sc_api::command::Serving::WithTimer)
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: LatencyParams) -> Result<LatencyOut, Diagnostic> {
        let mut t = timer(ctx)?;
        let clock = p.clock.as_deref().map(|n| clock_of(&t, n)).transpose()?;
        let pin = p
            .pin
            .as_deref()
            .map(|n| {
                t.vertex(n).ok_or_else(|| {
                    Diagnostic::new(
                        QUERY_NO_PIN,
                        format!("the timing graph has no pin or port named `{n}`"),
                    )
                })
            })
            .transpose()?;
        let sinks = t.clock_latency(&ctx.env.job)?;
        Ok(LatencyOut {
            sinks: sinks
                .iter()
                .filter(|s| clock.is_none_or(|c| c == s.clock) && pin.is_none_or(|v| v == s.pin))
                .map(|s| sink_out(&t, s))
                .collect(),
        })
    }
}

/// The smallest and the largest latency of a clock over its register pins for one edge at the
/// pins.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct GlobalOut {
    /// The smallest early latency in ps.
    pub min_latency: f64,
    /// The clock pin that has it.
    pub min_pin: String,
    /// The largest late latency in ps.
    pub max_latency: f64,
    /// The clock pin that has it.
    pub max_pin: String,
    /// The largest minus the smallest latency in ps.
    pub skew: f64,
}

pub(crate) fn global_out(t: &Timer, g: &GlobalSkew) -> GlobalOut {
    global_out_named(&|v| t.name(v), g)
}

/// [`global_out`] with the names of the pins from `name`.
pub(crate) fn global_out_named(
    name: &dyn Fn(sc_timing::VertexId) -> String,
    g: &GlobalSkew,
) -> GlobalOut {
    GlobalOut {
        min_latency: g.min.latency + 0.0,
        min_pin: name(g.min.pin),
        max_latency: g.max.latency + 0.0,
        max_pin: name(g.max.pin),
        skew: g.skew() + 0.0,
    }
}

/// The worst launch and capture pair of a clock for one check.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PairOut {
    /// The launch clock pin.
    pub launch: String,
    /// Its active edge.
    pub launch_edge: String,
    /// The capture clock pin.
    pub capture: String,
    /// The edge of the check at it.
    pub capture_edge: String,
    /// The launch latency in ps: late for setup, early for hold.
    pub launch_latency: f64,
    /// The capture latency in ps: early for setup, late for hold.
    pub capture_latency: f64,
    /// What the clock uncertainty adds in ps: the setup uncertainty, or minus the hold one.
    pub uncertainty: f64,
    /// Launch latency plus uncertainty minus capture latency, in ps.
    pub skew: f64,
}

fn pair_out(t: &Timer, p: &PairSkew) -> PairOut {
    PairOut {
        launch: t.name(p.launch.0),
        launch_edge: edge(p.launch.1),
        capture: t.name(p.capture.0),
        capture_edge: edge(p.capture.1),
        launch_latency: p.launch_latency + 0.0,
        capture_latency: p.capture_latency + 0.0,
        uncertainty: p.uncertainty + 0.0,
        skew: p.skew + 0.0,
    }
}

/// The skew of one clock.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ClockOut {
    /// The clock.
    pub clock: String,
    /// The global skew over the register pins for the rising edge at the pins; `null` when
    /// no register pin sees it.
    pub rise: Option<GlobalOut>,
    /// The same for the falling edge at the pins.
    pub fall: Option<GlobalOut>,
    /// The worst setup pair; `null` when no data path joins two registers of the clock.
    pub setup: Option<PairOut>,
    /// The worst hold pair.
    pub hold: Option<PairOut>,
}

fn clock_out(t: &Timer, c: &ClockSkew) -> ClockOut {
    ClockOut {
        clock: t.clock_name(c.clock),
        rise: c.global[Rf::Rise.idx()].as_ref().map(|g| global_out(t, g)),
        fall: c.global[Rf::Fall.idx()].as_ref().map(|g| global_out(t, g)),
        setup: c.worst[El::Late.idx()].as_ref().map(|p| pair_out(t, p)),
        hold: c.worst[El::Early.idx()].as_ref().map(|p| pair_out(t, p)),
    }
}

/// The parameters of `timing.clock_skew`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkewParams {
    /// Only the clock of this name.
    pub clock: Option<String>,
}

/// The output of `timing.clock_skew`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SkewOut {
    /// The clocks, in the order of the constraints.
    pub clocks: Vec<ClockOut>,
}

struct SkewCmd;

impl Command<Ctx> for SkewCmd {
    type Params = SkewParams;
    type Output = SkewOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.clock_skew",
            "Give the global skew and the worst register pair of each clock",
            CommandKind::Query,
            Stability::Experimental,
            KNOBS,
            &[],
        )
        .with_description(
            "Returns for each clock its global skew and its worst launch and capture pair, in ps, from the latencies of `timing.clock_latency`.\n\n\
            The global skew is the largest late latency minus the smallest early latency over the clock pins of the registers and latches of the clock, for each edge at the pins, with the pins that have them.\n\n\
            The skew of a pair is the definition of the clock skew report of the reference timer: for setup, the late latency of the launch clock pin at its active edge, plus the setup uncertainty, minus the early latency of the capture clock pin at the edge of its check; for hold, the early launch latency, minus the hold uncertainty, minus the late capture latency. A pair is a register or latch clock pin and the clock pin of a setup or hold check that a data path from its output reaches through nets and combinational cells, both of the same clock; exceptions do not remove a pair. The worst pair has the largest skew in magnitude; ties go to the pair first in the order of the timing graph. No common path pessimism is removed.\n\n\
            A name that is no clock is `TIM0703`. The command builds the timer from the committed design and changes nothing. The metrics are `timing.clock_skew.global` and `timing.clock_skew.setup` and `.hold` (the largest over the clocks, in ps).",
        )
        .with_examples(const { &[
            Example::flow(
                "Get the skew of the clock",
                concat!(flow_head!(), r#"
[[step]]
path = "skew"
command = "timing.clock_skew"
params = {}
"#),
            ),
        ]})
        .with_see_also(&["timing.clock_latency", "cts.report"])
        .with_diagnostics(&["TIM0703", "TIM0404", "TIM0286", "TIM0287", "TIM0288"])
        .with_plain_strings(&["clock"])
        .with_summary(&["timing.clock_skew.global", "timing.clock_skew.setup"])
        .with_phases(&["build", "update"])
        .with_serving(sc_api::command::Serving::WithTimer)
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: SkewParams) -> Result<SkewOut, Diagnostic> {
        let mut t = timer(ctx)?;
        let clock = p.clock.as_deref().map(|n| clock_of(&t, n)).transpose()?;
        let all = t.clock_skew(&ctx.env.job)?;
        let picked: Vec<&ClockSkew> = all
            .iter()
            .filter(|c| clock.is_none_or(|k| k == c.clock))
            .collect();
        let most = |f: &dyn Fn(&ClockSkew) -> Option<f64>| {
            picked
                .iter()
                .filter_map(|c| f(c))
                .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |y| y.max(x))))
        };
        let global = most(&|c| {
            c.global
                .iter()
                .flatten()
                .map(GlobalSkew::skew)
                .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |y| y.max(x))))
        });
        let setup = most(&|c| c.worst[El::Late.idx()].map(|w| w.skew.abs()));
        let hold = most(&|c| c.worst[El::Early.idx()].map(|w| w.skew.abs()));
        let ev = &mut ctx.env.events;
        for (name, v) in [
            ("timing.clock_skew.global", global),
            ("timing.clock_skew.setup", setup),
            ("timing.clock_skew.hold", hold),
        ] {
            if let Some(v) = v {
                ev.metric(None, name, v);
            }
        }
        Ok(SkewOut {
            clocks: picked.iter().map(|c| clock_out(&t, c)).collect(),
        })
    }
}
