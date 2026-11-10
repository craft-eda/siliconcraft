//! The wire types of the timing routes of `sc serve` and the calls that fetch them. Blocking:
//! they run on the job threads of the session, never on the UI thread.

use std::fmt::Write as _;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{Api, Fail};
use crate::kit::analysis::{AnalysisState, Progress, Reason, Run};

/// The analysis state of the timer of a content id, as the state route gives it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct StateWire {
    /// `not_run`, `running`, `ready`, `failed` or `unavailable`.
    #[serde(default)]
    pub state: String,
    /// What a running build is doing.
    #[serde(default)]
    pub step: Option<String>,
    /// Seconds since the build started.
    #[serde(default)]
    pub elapsed_secs: Option<f64>,
    /// How far the build is; null when it cannot say.
    #[serde(default)]
    pub fraction: Option<f64>,
    /// The build accepts a cancel.
    #[serde(default)]
    pub cancellable: Option<bool>,
    /// The version (epoch of the view) of a ready timer.
    #[serde(default)]
    pub version: Option<u64>,
    /// Seconds since a ready timer was made.
    #[serde(default)]
    pub age_secs: Option<f64>,
    /// `steiner` or `none`.
    #[serde(default)]
    pub wire_model: Option<String>,
    /// The diagnostic code of a failed or unavailable timer.
    #[serde(default)]
    pub code: Option<String>,
    /// The short reason for the chip.
    #[serde(default)]
    pub short: Option<String>,
    /// The line for the panel header.
    #[serde(default)]
    pub line: Option<String>,
}

impl StateWire {
    /// A timer the server does not serve (an old server, or no such route).
    #[must_use]
    pub fn not_served() -> Self {
        Self {
            state: "unavailable".into(),
            short: Some("not served".into()),
            line: Some("This server gives no timing".into()),
            ..Self::default()
        }
    }

    /// The state of the shared model; `since` is the seconds since the reply arrived, added to
    /// the elapsed time of a run and to the age of a result.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, reason = "a fraction for display")]
    pub fn analysis(&self, since: f64) -> AnalysisState {
        let since = if since.is_finite() && since > 0.0 {
            since
        } else {
            0.0
        };
        let reason = || Reason {
            code: self.code.clone(),
            short: self
                .short
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| self.state.clone()),
            line: self
                .line
                .clone()
                .or_else(|| self.short.clone())
                .unwrap_or_default(),
        };
        match self.state.as_str() {
            "not_run" => AnalysisState::NotRun,
            "running" => AnalysisState::Running(Run {
                step: self.step.clone().unwrap_or_default(),
                elapsed_secs: self.elapsed_secs.unwrap_or(0.0) + since,
                progress: self.fraction.map_or(Progress::Indeterminate, |f| {
                    Progress::from_fraction(f as f32)
                }),
                cancellable: self.cancellable.unwrap_or(false),
            }),
            "ready" => AnalysisState::Ready {
                version: self.version.unwrap_or(0),
                age_secs: self.age_secs.unwrap_or(0.0) + since,
            },
            "failed" => AnalysisState::Failed(reason()),
            "unavailable" => AnalysisState::Unavailable(reason()),
            other => AnalysisState::Failed(Reason {
                code: None,
                short: "unknown state".into(),
                line: format!("The server reports the timing state `{other}`"),
            }),
        }
    }

    /// The timer is on its way or waits to be started: a reply that carries a result is not
    /// there yet.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.state == "running"
    }
}

/// WNS, TNS and failing endpoints of one check.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Figures {
    /// The worst slack in ps; null when nothing is timed.
    pub wns: Option<f64>,
    /// The sum of the negative slacks in ps.
    pub tns: f64,
    /// The endpoints with a negative slack.
    pub failing: u32,
}

/// One capture clock of the summary.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ClockRow {
    /// The clock name, or `(unclocked)`.
    pub name: String,
    /// The period in ps.
    pub period: Option<f64>,
    /// The setup figures.
    pub setup: Figures,
    /// The hold figures.
    pub hold: Figures,
}

/// The slack histogram of one check: bin `i` is `[first + i * width, first + (i + 1) * width)` ps.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Histogram {
    /// The width of a bin in ps.
    pub width: f64,
    /// The lower edge of the first bin in ps.
    pub first: f64,
    /// The endpoints in each bin.
    pub counts: Vec<u64>,
}

/// The figures of one check over the whole design.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct CheckSummary {
    /// `setup` or `hold`.
    pub check: String,
    /// The endpoints with a slack for this check.
    pub timed: u64,
    /// The whole design.
    pub total: Figures,
    /// The histogram of the timed endpoints.
    pub histogram: Histogram,
}

/// The summary route.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Summary {
    /// `steiner` or `none`.
    pub wire_model: String,
    /// The corner of the library set of the timer; the server times one corner.
    #[serde(default)]
    pub corner: String,
    /// The endpoints of the design.
    pub endpoints: u64,
    /// One row per capture clock.
    pub clocks: Vec<ClockRow>,
    /// Setup, then hold.
    pub checks: Vec<CheckSummary>,
}

/// A row of the paths route.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PathRow {
    /// The place in the answer for these filters: the `n` of `path/{n}`.
    pub id: usize,
    /// The first pin.
    pub startpoint: String,
    /// The endpoint pin.
    pub endpoint: String,
    /// The launch clock.
    #[serde(default)]
    pub launch_clock: Option<String>,
    /// The capture clock.
    #[serde(default)]
    pub capture_clock: Option<String>,
    /// The edge of the data at the endpoint.
    #[serde(default)]
    pub edge: String,
    /// The slack in ps.
    pub slack: f64,
    /// The nets on the path.
    pub depth: u32,
    /// The data path delay in ps.
    pub delay: f64,
}

/// The paths route.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PathsReply {
    /// `setup` or `hold`.
    #[serde(default)]
    pub check: String,
    /// The rows, worst first.
    pub paths: Vec<PathRow>,
    /// With `from`: the paths walked.
    #[serde(default)]
    pub scanned: Option<usize>,
    /// The scan limit ended the search.
    #[serde(default)]
    pub truncated: bool,
}

/// One point of a path: a pin, or the net it drives.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Point {
    /// `pin` or `net`.
    pub kind: String,
    /// The pin name, or the net name.
    pub pin: String,
    /// The instance of a cell pin.
    #[serde(default)]
    pub cell: Option<String>,
    /// The library cell of a cell pin.
    #[serde(default)]
    pub master: Option<String>,
    /// The sinks of the net the pin drives.
    #[serde(default)]
    pub fanout: Option<u32>,
    /// The load in fF.
    #[serde(default)]
    pub cap: Option<f64>,
    /// The slew in ps.
    #[serde(default)]
    pub slew: Option<f64>,
    /// The delay added here in ps.
    #[serde(default)]
    pub incr: f64,
    /// The arrival time in ps.
    #[serde(default)]
    pub arrival: f64,
    /// `rise` or `fall`.
    #[serde(default)]
    pub edge: String,
    /// The place of the pin in DBU.
    #[serde(default)]
    pub x: Option<i32>,
    /// The place of the pin in DBU.
    #[serde(default)]
    pub y: Option<i32>,
    /// The box `[x0, y0, x1, y1]` in DBU of the placed instance of a cell pin.
    #[serde(default)]
    pub rect: Option<[i32; 4]>,
}

/// The launch side of a path.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Launch {
    /// The launch clock.
    #[serde(default)]
    pub clock: Option<String>,
    /// `rise` or `fall`.
    #[serde(default)]
    pub edge: String,
    /// What the launch point is.
    #[serde(default)]
    pub kind: String,
    /// The launch pin.
    #[serde(default)]
    pub name: String,
    /// The library cell.
    #[serde(default)]
    pub cell: Option<String>,
    /// The time of the launch edge in ps.
    #[serde(default)]
    pub edge_time: f64,
    /// The clock latency at the launch pin in ps.
    #[serde(default)]
    pub latency: f64,
    /// True when the latency is propagated.
    #[serde(default)]
    pub propagated: bool,
    /// The external input delay in ps.
    #[serde(default)]
    pub ext_delay: Option<f64>,
    /// The time borrowed in ps.
    #[serde(default)]
    pub borrow: Option<f64>,
}

/// The capture side of a path.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Capture {
    /// The capture clock.
    #[serde(default)]
    pub clock: Option<String>,
    /// `rise` or `fall`.
    #[serde(default)]
    pub edge: String,
    /// What the capture point is.
    #[serde(default)]
    pub kind: String,
    /// The capture pin.
    #[serde(default)]
    pub name: String,
    /// The library cell.
    #[serde(default)]
    pub cell: Option<String>,
    /// The time of the capture edge in ps.
    #[serde(default)]
    pub edge_time: f64,
    /// The clock latency at the capture pin in ps.
    #[serde(default)]
    pub latency: f64,
    /// True when the latency is propagated.
    #[serde(default)]
    pub propagated: bool,
    /// The reconvergence pessimism removed in ps; null when the timer does not remove it.
    #[serde(default)]
    pub reconvergence_pessimism: Option<f64>,
    /// What the uncertainty adds to the required time in ps.
    #[serde(default)]
    pub uncertainty: f64,
    /// `lib_setup`, `lib_hold`, `output_delay`, `time_borrowed` or `max_delay`.
    #[serde(default)]
    pub check: String,
    /// What the check adds to the required time in ps.
    #[serde(default)]
    pub check_delta: f64,
}

/// One path in full.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PathFull {
    /// The `n` of the path.
    #[serde(default)]
    pub id: usize,
    /// `setup` or `hold`.
    #[serde(default)]
    pub check: String,
    /// The first pin.
    pub startpoint: String,
    /// The endpoint pin.
    pub endpoint: String,
    /// The launch clock.
    #[serde(default)]
    pub launch_clock: Option<String>,
    /// The capture clock.
    #[serde(default)]
    pub capture_clock: Option<String>,
    /// The edge of the data at the endpoint.
    #[serde(default)]
    pub edge: String,
    /// The slack in ps.
    pub slack: f64,
    /// The arrival at the endpoint in ps.
    pub arrival: f64,
    /// The required time at the endpoint in ps.
    pub required: f64,
    /// The nets on the path.
    #[serde(default)]
    pub depth: u32,
    /// The data path delay in ps.
    #[serde(default)]
    pub delay: f64,
    /// The launch side.
    pub launch: Launch,
    /// The capture side; null when the endpoint has no check of its own.
    #[serde(default)]
    pub capture: Option<Capture>,
    /// The points from the startpoint to the endpoint.
    #[serde(default)]
    pub points: Vec<Point>,
}

/// A range of slack in ps: from `lo` (included) up to `hi` (excluded).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlackRange {
    pub lo: f64,
    pub hi: f64,
}

// The edges are finite numbers of a histogram, never NaN.
impl Eq for SlackRange {}

/// The names and the slack range that narrow a paths request; an empty one is not sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathFilter {
    /// The slack range (a histogram bin).
    pub range: Option<SlackRange>,
    /// An instance, a port or the clock pin of a register.
    pub from: String,
    /// A pin or port.
    pub through: String,
    /// An endpoint pin or port.
    pub to: String,
    /// The capture clock.
    pub clock: String,
}

impl PathFilter {
    /// The names that are set (the slack range is not a name).
    #[must_use]
    pub fn names(&self) -> usize {
        [&self.from, &self.through, &self.to, &self.clock]
            .iter()
            .filter(|s| !s.is_empty())
            .count()
    }

    /// The query part (`&from=...`) for the set names, percent-encoded.
    #[must_use]
    pub fn query(&self) -> String {
        let mut out = String::new();
        for (k, v) in [
            ("from", &self.from),
            ("through", &self.through),
            ("to", &self.to),
            ("clock", &self.clock),
        ] {
            if !v.is_empty() {
                out.push('&');
                out.push_str(k);
                out.push('=');
                out.push_str(&crate::client::encode(v));
            }
        }
        if let Some(r) = self.range {
            let _ = write!(out, "&slack_min={}&slack_max={}", r.lo, r.hi);
        }
        out
    }
}

/// `setup` or `hold`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Check {
    #[default]
    Setup,
    Hold,
}

impl Check {
    /// The name the routes use.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Check::Setup => "setup",
            Check::Hold => "hold",
        }
    }
}

/// A request of the timing views, answered on a job thread.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// The analysis state (never starts a build).
    State { cid: String },
    /// The summary (starts the build on the first use).
    Summary { cid: String },
    /// `count` paths of a check and its filters from the `skip`-th on, worst first.
    Paths {
        cid: String,
        check: Check,
        filter: PathFilter,
        /// The rows before the first one asked for.
        skip: usize,
        /// The most rows.
        count: usize,
    },
    /// The path `n` of the order of a check and its filters.
    Path {
        cid: String,
        check: Check,
        filter: PathFilter,
        n: usize,
    },
    /// Cancel the build.
    Cancel { cid: String },
    /// Start the build again.
    Rerun { cid: String },
}

impl Ask {
    /// The content id the request is about.
    #[must_use]
    pub fn cid(&self) -> &str {
        match self {
            Ask::State { cid }
            | Ask::Summary { cid }
            | Ask::Paths { cid, .. }
            | Ask::Path { cid, .. }
            | Ask::Cancel { cid }
            | Ask::Rerun { cid } => cid,
        }
    }
}

/// What came back.
#[allow(
    clippy::large_enum_variant,
    reason = "a summary or a state; one value per request"
)]
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// The state route, or the state after a cancel or a rerun.
    State(StateWire),
    /// The summary.
    Summary(Summary),
    /// The rows of a paths request.
    Paths(PathsReply),
    /// One path.
    Path(Box<PathFull>),
    /// The timer is not ready: running (202), or failed or unavailable (409).
    Pending(StateWire),
    /// 429: another request is walking paths; ask again later.
    Busy,
    /// 404: no such route, or no such path.
    Missing,
    /// The server could not be reached; try again later.
    Down(String),
    /// An answer that will not change by asking again (a bad name, 413).
    Failed(String),
}

/// The answer to an [`Ask`], with the request it answers.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    /// The request.
    pub ask: Ask,
    /// The reply.
    pub reply: Reply,
}

/// A body that is either the result (200) or the state of a timer that has none (202, 409).
#[allow(clippy::large_enum_variant, reason = "one value per request")]
enum Timed<T> {
    Ready(T),
    Pending(StateWire),
}

fn state_of(v: &Value) -> StateWire {
    serde_json::from_value(v.clone()).unwrap_or_else(|_| StateWire {
        state: "failed".into(),
        short: Some("bad state".into()),
        line: Some("The server sent a timing state this client does not read".into()),
        ..StateWire::default()
    })
}

impl Api {
    fn timing_get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<Timed<T>, Fail> {
        let (status, body) = self.call_raw("GET", path, None)?;
        match status {
            200 => serde_json::from_slice(&body)
                .map(Timed::Ready)
                .map_err(|e| Fail::Format(format!("{path}: {e}"))),
            202 | 409 => {
                let v: Value = serde_json::from_slice(&body)
                    .map_err(|e| Fail::Format(format!("{path}: {e}")))?;
                Ok(Timed::Pending(state_of(&v["state"])))
            }
            _ => Err(crate::client::http_fail(status, &body)),
        }
    }

    /// `GET /v1/{cid}/timing/state`.
    ///
    /// # Errors
    /// [`Fail`].
    pub fn timing_state(&self, cid: &str) -> Result<StateWire, Fail> {
        self.json("GET", &format!("/v1/{cid}/timing/state"), None)
    }

    fn timing_post(&self, cid: &str, action: &str) -> Result<StateWire, Fail> {
        let v: Value = self.json(
            "POST",
            &format!("/v1/{cid}/timing/{action}"),
            Some(&json!({})),
        )?;
        Ok(state_of(&v["state"]))
    }
}

fn reply_of<T>(r: Result<Timed<T>, Fail>, ok: impl FnOnce(T) -> Reply) -> Reply {
    match r {
        Ok(Timed::Ready(t)) => ok(t),
        Ok(Timed::Pending(s)) => Reply::Pending(s),
        Err(e) => reply_of_fail(&e),
    }
}

/// The reply a failed call stands for.
#[must_use]
pub fn reply_of_fail(e: &Fail) -> Reply {
    match e {
        Fail::Http { status: 429, .. } => Reply::Busy,
        Fail::Http { status: 404, .. } => Reply::Missing,
        Fail::Disconnected(m) => Reply::Down(m.clone()),
        other => Reply::Failed(other.to_string()),
    }
}

/// Answers one request; blocking.
#[must_use]
pub fn serve(api: &Api, ask: Ask) -> Answer {
    let reply = match &ask {
        Ask::State { cid } => api
            .timing_state(cid)
            .map_or_else(|e| reply_of_fail(&e), Reply::State),
        Ask::Summary { cid } => reply_of(
            api.timing_get(&format!("/v1/{cid}/timing/summary")),
            Reply::Summary,
        ),
        Ask::Paths {
            cid,
            check,
            filter,
            skip,
            count,
        } => reply_of(
            api.timing_get(&format!(
                "/v1/{cid}/timing/paths?check={}&skip={skip}&count={count}{}",
                check.name(),
                filter.query()
            )),
            Reply::Paths,
        ),
        Ask::Path {
            cid,
            check,
            filter,
            n,
        } => reply_of(
            api.timing_get(&format!(
                "/v1/{cid}/timing/path/{n}?check={}{}",
                check.name(),
                filter.query()
            )),
            |p: PathFull| Reply::Path(Box::new(p)),
        ),
        Ask::Cancel { cid } => api
            .timing_post(cid, "cancel")
            .map_or_else(|e| reply_of_fail(&e), Reply::State),
        Ask::Rerun { cid } => api
            .timing_post(cid, "rerun")
            .map_or_else(|e| reply_of_fail(&e), Reply::State),
    };
    Answer { ask, reply }
}
