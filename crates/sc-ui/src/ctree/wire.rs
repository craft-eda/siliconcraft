//! What the clock tree panel reads from `cts.report` and `design.object`, and how it asks.
//!
//! The panel asks no more than it shows: the figures of every tree (one request), the histogram
//! of the selected tree, the cut of the diagram, the report of the selected subtree, and for a
//! selected gate its enable net. Every ask names the content id and the build of the timer; an
//! answer for another one is dropped by the model.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{Api, Fail};
use crate::timing::wire::Timed;

/// The four kinds of arrival, in the order the server gives them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct Arr {
    /// The earliest early arrival, rising edge at the pin, in ps.
    pub early_rise: Option<f64>,
    /// Early, falling edge.
    pub early_fall: Option<f64>,
    /// The latest late arrival, rising edge.
    pub late_rise: Option<f64>,
    /// Late, falling edge.
    pub late_fall: Option<f64>,
}

/// Which side of the spread and which edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The earliest arrivals.
    Early,
    /// The latest arrivals.
    Late,
}

/// The edge at the pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// Rising.
    Rise,
    /// Falling.
    Fall,
}

impl Arr {
    /// The value of `side` and `edge`.
    #[must_use]
    pub fn get(&self, side: Side, edge: Edge) -> Option<f64> {
        match (side, edge) {
            (Side::Early, Edge::Rise) => self.early_rise,
            (Side::Early, Edge::Fall) => self.early_fall,
            (Side::Late, Edge::Rise) => self.late_rise,
            (Side::Late, Edge::Fall) => self.late_fall,
        }
    }
}

/// The counts and the sink arrival range of a subtree.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Agg {
    /// The box of the nodes of the subtree, `[x0, y0, x1, y1]` in DBU.
    #[serde(default)]
    pub bbox: [i32; 4],
    /// Sinks below the node.
    pub sinks: u64,
    /// Buffers below it, itself included.
    pub buffers: u64,
    /// Inverters below it, itself included.
    pub inverters: u64,
    /// Gates below it, itself included.
    pub gates: u64,
    /// The smallest sink arrival of each kind.
    pub min: Arr,
    /// The largest.
    pub max: Arr,
}

/// Quantiles of the arrivals of the sinks of a leaf driver (not the sinks themselves).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Ticks {
    /// The direct sinks the quantiles are over.
    pub sinks: u64,
    /// Early, rising edge.
    pub early_rise: Vec<f64>,
    /// Early, falling edge.
    pub early_fall: Vec<f64>,
    /// Late, rising edge.
    pub late_rise: Vec<f64>,
    /// Late, falling edge.
    pub late_fall: Vec<f64>,
}

impl Ticks {
    /// The ticks of `side` and `edge`.
    #[must_use]
    pub fn get(&self, side: Side, edge: Edge) -> &[f64] {
        match (side, edge) {
            (Side::Early, Edge::Rise) => &self.early_rise,
            (Side::Early, Edge::Fall) => &self.early_fall,
            (Side::Late, Edge::Rise) => &self.late_rise,
            (Side::Late, Edge::Fall) => &self.late_fall,
        }
    }
}

/// One node of the cut.
#[derive(Clone, Debug, Deserialize)]
pub struct CutNode {
    /// The node in the network (the clock from its source, the trees joined at the gates).
    pub node: u32,
    /// The tree of the record the node is in.
    #[serde(default)]
    pub tree: u32,
    /// The number of the node in that tree.
    #[serde(default)]
    pub local: u32,
    /// The visible node above it.
    pub parent: Option<u32>,
    /// `root`, `buffer`, `inverter` or `gate`.
    pub role: String,
    /// Repeaters and gates from the root, itself included.
    pub level: u32,
    /// Its place `[x, y]` in DBU.
    #[serde(default)]
    pub at: [i32; 2],
    /// The clock pin by its flat name; for a clock gate the input pin.
    pub pin: Option<String>,
    /// For a clock gate, its output pin (the root of the tree below it): a gate is one node.
    #[serde(default)]
    pub out_pin: Option<String>,
    /// The arrival at the output pin of a clock gate.
    #[serde(default)]
    pub out_arrival: Option<Arr>,
    /// The library cell.
    pub cell: Option<String>,
    /// The name of its instance, whole, from the server.
    #[serde(default)]
    pub instance: Option<String>,
    /// `open`, `collapsed`, `driver` or `leaf`.
    pub state: String,
    /// The nodes directly below it.
    pub children: u32,
    /// The arrival at its pin.
    pub arrival: Option<Arr>,
    /// The slew at its pin.
    pub slew: Option<Arr>,
    /// The subtree below it.
    pub agg: Agg,
    /// The quantiles of its direct sinks.
    pub ticks: Option<Ticks>,
}

impl CutNode {
    /// The name of the instance, as the server gives it.
    #[must_use]
    pub fn instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }
}

/// The cut of a tree.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Cut {
    /// The visible nodes, parent before child.
    pub nodes: Vec<CutNode>,
    /// The nodes opened on request are more than the budget: all are shown, nothing else is
    /// opened.
    #[serde(default)]
    pub over_budget: bool,
}

/// The smallest and largest latency of a clock.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Glob {
    /// The smallest early latency, ps.
    pub min_latency: f64,
    /// Its pin.
    pub min_pin: String,
    /// The largest late latency, ps.
    pub max_latency: f64,
    /// Its pin.
    pub max_pin: String,
    /// Largest minus smallest.
    pub skew: f64,
}

/// The latency of a clock over the sinks of a tree.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Lat {
    /// The clock.
    pub clock: String,
    /// Propagated at every sink.
    #[serde(default)]
    pub propagated: bool,
    /// Register sinks reached.
    #[serde(default)]
    pub sinks: u64,
    /// Rising edge at the pins.
    pub rise: Option<Glob>,
    /// Falling edge.
    pub fall: Option<Glob>,
}

/// A worst sink.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Worst {
    /// The node.
    pub node: u32,
    /// The pin.
    pub pin: String,
    /// Its arrival, ps.
    pub arrival: f64,
}

/// The worst sink of each kind.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct WorstSet {
    /// Earliest early, rise.
    pub early_rise: Option<Worst>,
    /// Early, fall.
    pub early_fall: Option<Worst>,
    /// Latest late, rise.
    pub late_rise: Option<Worst>,
    /// Late, fall.
    pub late_fall: Option<Worst>,
    /// The sink with the largest early arrival, rising edge.
    #[serde(default)]
    pub early_last_rise: Option<Worst>,
    /// The same, falling edge.
    #[serde(default)]
    pub early_last_fall: Option<Worst>,
    /// The sink with the smallest late arrival, rising edge.
    #[serde(default)]
    pub late_first_rise: Option<Worst>,
    /// The same, falling edge.
    #[serde(default)]
    pub late_first_fall: Option<Worst>,
}

/// A skew for the rising and the falling edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct Skew2 {
    /// Rising.
    pub rise: Option<f64>,
    /// Falling.
    pub fall: Option<f64>,
}

impl Skew2 {
    /// The value for `edge`.
    #[must_use]
    pub fn get(&self, edge: Edge) -> Option<f64> {
        match edge {
            Edge::Rise => self.rise,
            Edge::Fall => self.fall,
        }
    }
}

/// The skews of the histogram.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct SkewSet {
    /// Largest late minus smallest early.
    pub rise: Option<f64>,
    /// The same, falling edge.
    pub fall: Option<f64>,
    /// The spread of the early arrivals.
    pub early: Skew2,
    /// The spread of the late arrivals.
    pub late: Skew2,
}

/// The distribution of the sink arrivals of a tree.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Hist {
    /// Sinks with an arrival.
    pub sinks: u64,
    /// The start of the axis, ps.
    pub lo: f64,
    /// The end of the axis, ps.
    pub hi: f64,
    /// Counts per bin, early rise.
    pub early_rise: Vec<u64>,
    /// Early fall.
    pub early_fall: Vec<u64>,
    /// Late rise.
    pub late_rise: Vec<u64>,
    /// Late fall.
    pub late_fall: Vec<u64>,
    /// The worst sinks.
    pub worst: WorstSet,
    /// The skews.
    pub skew: SkewSet,
}

impl Hist {
    /// The counts of `side` and `edge`.
    #[must_use]
    pub fn counts(&self, side: Side, edge: Edge) -> &[u64] {
        match (side, edge) {
            (Side::Early, Edge::Rise) => &self.early_rise,
            (Side::Early, Edge::Fall) => &self.early_fall,
            (Side::Late, Edge::Rise) => &self.late_rise,
            (Side::Late, Edge::Fall) => &self.late_fall,
        }
    }

    /// The first and the last sink of the spread of `side` and `edge`: the earliest and the latest
    /// early sink, or the earliest and the latest late sink.
    #[must_use]
    pub fn ends(&self, side: Side, edge: Edge) -> (Option<&Worst>, Option<&Worst>) {
        let w = &self.worst;
        match (side, edge) {
            (Side::Early, Edge::Rise) => (w.early_rise.as_ref(), w.early_last_rise.as_ref()),
            (Side::Early, Edge::Fall) => (w.early_fall.as_ref(), w.early_last_fall.as_ref()),
            (Side::Late, Edge::Rise) => (w.late_first_rise.as_ref(), w.late_rise.as_ref()),
            (Side::Late, Edge::Fall) => (w.late_first_fall.as_ref(), w.late_fall.as_ref()),
        }
    }

    /// The worst sink of `side` and `edge`.
    #[must_use]
    pub fn worst_of(&self, side: Side, edge: Edge) -> Option<&Worst> {
        match (side, edge) {
            (Side::Early, Edge::Rise) => self.worst.early_rise.as_ref(),
            (Side::Early, Edge::Fall) => self.worst.early_fall.as_ref(),
            (Side::Late, Edge::Rise) => self.worst.late_rise.as_ref(),
            (Side::Late, Edge::Fall) => self.worst.late_fall.as_ref(),
        }
    }
}

/// Why a tree has no histogram.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Reason {
    /// The code.
    pub code: String,
    /// What it says.
    pub message: String,
}

/// One tree of the report.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct TreeRep {
    /// The number of the tree.
    pub tree: u32,
    /// With a subtree: its nodes as runs `[start, end)` of node numbers.
    #[serde(default)]
    pub runs: Vec<[u32; 2]>,
    /// The skew target in ps; none for an adopted tree.
    #[serde(default)]
    pub target_skew_ps: Option<f64>,
    /// The root.
    pub root: String,
    /// The clocks.
    pub clocks: Vec<String>,
    /// The most repeaters and gates from the root to a leaf.
    pub levels: u32,
    /// Sinks.
    pub sinks: u64,
    /// Gates.
    pub gates: u64,
    /// Buffers.
    pub buffers: u64,
    /// Inverters.
    pub inverters: u64,
    /// Planned wire in DBU.
    #[serde(default)]
    pub wire_dbu: i64,
    /// Latency per clock.
    #[serde(default)]
    pub latency: Vec<Lat>,
    /// The histogram.
    #[serde(default)]
    pub histogram: Option<Hist>,
    /// Why there is none.
    #[serde(default)]
    pub reason: Option<Reason>,
}

/// The output of `cts.report`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Report {
    /// The trees.
    #[serde(default)]
    pub trees: Vec<TreeRep>,
    /// The cut, with `cut`.
    #[serde(default)]
    pub cut: Option<Cut>,
}

/// The enable of a clock gate as the library marks it, with the nets on the pins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Enable {
    /// The enable pin (`clock_gate_enable_pin`).
    pub pin: String,
    /// The net on it, if connected.
    pub net: Option<String>,
    /// The test enable pin, if the cell has one.
    pub test_pin: Option<String>,
    /// The net on it, if connected.
    pub test_net: Option<String>,
}

/// A request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Every tree: figures and latency.
    Trees { cid: String, build: u64 },
    /// One tree with its histogram.
    Tree { cid: String, build: u64, tree: u32 },
    /// The cut of a tree.
    Cut {
        cid: String,
        build: u64,
        tree: u32,
        expand: Vec<u32>,
        collapse: Vec<u32>,
    },
    /// The report of a subtree, with its histogram.
    Sub {
        cid: String,
        build: u64,
        tree: u32,
        node: u32,
    },
    /// The enable pins and nets of the gate node `node` of the network of `tree`; `at` is the
    /// tree of the record and the node in it (`design.object`).
    Gate {
        cid: String,
        build: u64,
        tree: u32,
        node: u32,
        at: (u32, u32),
    },
}

impl Ask {
    /// The content id.
    #[must_use]
    pub fn cid(&self) -> &str {
        match self {
            Ask::Trees { cid, .. }
            | Ask::Tree { cid, .. }
            | Ask::Cut { cid, .. }
            | Ask::Sub { cid, .. }
            | Ask::Gate { cid, .. } => cid,
        }
    }

    /// The build of the timer.
    #[must_use]
    pub fn build(&self) -> u64 {
        match self {
            Ask::Trees { build, .. }
            | Ask::Tree { build, .. }
            | Ask::Cut { build, .. }
            | Ask::Sub { build, .. }
            | Ask::Gate { build, .. } => *build,
        }
    }
}

/// What came back.
#[derive(Clone, Debug)]
pub enum Reply {
    /// The trees (`Trees`), one tree (`Tree`, `Sub`) or a cut.
    Report(Box<Report>),
    /// The enable net of a gate, if it has one.
    Enable(Option<Enable>),
    /// The timer is not ready.
    Pending,
    /// The server is busy: ask again later.
    Busy,
    /// The server cannot be reached.
    Down(String),
    /// The request failed.
    Failed(String),
}

/// A request and its answer.
#[derive(Clone, Debug)]
pub struct Answer {
    /// The request.
    pub ask: Ask,
    /// The answer.
    pub reply: Reply,
}

/// The number of histogram bins.
pub const BINS: u32 = 30;
/// The nodes a cut shows before the user opens more.
pub const BUDGET: u32 = 200;
/// The ticks of a leaf driver per kind.
pub const TICKS: u32 = 14;

fn report(api: &Api, cid: &str, params: &Value) -> Reply {
    match api.timing_cmd::<Report>(cid, "cts.report", params) {
        Ok(Timed::Ready(r)) => Reply::Report(Box::new(r)),
        Ok(Timed::Pending(_)) => Reply::Pending,
        Err(e) => reply_of_fail(&e),
    }
}

fn reply_of_fail(e: &Fail) -> Reply {
    match e {
        Fail::Http { status: 429, .. } => Reply::Busy,
        Fail::Disconnected(m) => Reply::Down(m.clone()),
        other => Reply::Failed(other.to_string()),
    }
}

/// The enable of a gate from the fields of its `design.object`, which the server fills from the
/// library; none for a node that is no clock-gating cell.
fn enable_of(v: &Value) -> Option<Enable> {
    let field = |k: &str| {
        v["fields"]
            .as_array()?
            .iter()
            .find(|f| f["name"] == k)
            .and_then(|f| f["value"].as_str())
            .map(str::to_owned)
    };
    Some(Enable {
        pin: field("enable_pin")?,
        net: field("enable_net"),
        test_pin: field("test_pin"),
        test_net: field("test_net"),
    })
}

/// Answers one request; blocking.
#[must_use]
pub fn serve(api: &Api, ask: Ask) -> Answer {
    let reply = match &ask {
        Ask::Trees { cid, .. } => report(api, cid, &json!({"network": true})),
        Ask::Tree { cid, tree, .. } => report(
            api,
            cid,
            &json!({"tree": tree, "network": true, "histogram_bins": BINS}),
        ),
        Ask::Cut {
            cid,
            tree,
            expand,
            collapse,
            ..
        } => report(
            api,
            cid,
            &json!({"tree": tree, "network": true, "cut": {"budget": BUDGET, "expand": expand, "collapse": collapse, "ticks": TICKS}}),
        ),
        Ask::Sub {
            cid, tree, node, ..
        } => report(
            api,
            cid,
            &json!({"tree": tree, "network": true, "subtree": node, "histogram_bins": 1}),
        ),
        Ask::Gate { cid, at, .. } => match api.timing_cmd::<Value>(
            cid,
            "design.object",
            &json!({"ref": format!("ctree:{}/{}", at.0, at.1)}),
        ) {
            Ok(Timed::Ready(v)) => Reply::Enable(enable_of(&v)),
            Ok(Timed::Pending(_)) => Reply::Pending,
            Err(e) => reply_of_fail(&e),
        },
    };
    Answer { ask, reply }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_enable_is_what_the_server_says_from_the_library() {
        let v = json!({"fields": [
            {"name": "cell", "value": "sky130_fd_sc_hd__sdlclkp_1"},
            {"name": "enable_pin", "value": "GATE"},
            {"name": "enable_net", "value": "en_q"},
            {"name": "test_pin", "value": "SCE"},
        ]});
        assert_eq!(
            enable_of(&v),
            Some(Enable {
                pin: "GATE".into(),
                net: Some("en_q".into()),
                test_pin: Some("SCE".into()),
                test_net: None
            })
        );
        // A node that is no clock gate, or an answer without fields.
        assert_eq!(
            enable_of(&json!({"fields": [{"name": "cell", "value": "x"}]})),
            None
        );
        assert_eq!(enable_of(&json!({})), None);
    }

    #[test]
    fn a_cut_node_reads_its_instance_from_its_pin() {
        let n: CutNode = serde_json::from_value(json!({
            "node": 3, "parent": 1, "role": "gate", "level": 2, "pin": "a/b/g/CLK", "instance": "a/b/g", "cell": null,
            "state": "open", "children": 2, "arrival": null, "slew": null,
            "agg": {"sinks": 4, "buffers": 1, "inverters": 0, "gates": 1,
                    "min": {}, "max": {}}, "ticks": null
        }))
        .unwrap();
        assert_eq!(n.instance(), Some("a/b/g"));
        assert_eq!(n.agg.sinks, 4);
    }
}
