//! The stream of a run: the spans and events of [`craft_api::live::Live`], routed to the run they
//! belong to.
//!
//! [`RunLayer`] is one layer of the `tracing` registry that `trace` installs (always, also
//! without `--trace`). It sees the spans of target `sc::run` and the events of the targets
//! `sc::count`, `sc::row`, `sc::detail` and `sc::metric`. A `step` span names its run (`run`);
//! every span and event below it belongs to that run (the nearest `step` span above it).
//! Spans and events without a `step` span above them, or of a run that is not registered, are
//! ignored.
//!
//! - Every span and event goes, as a [`StreamEvent`] and in arrival order, to the listeners of
//!   its run ([`RunHandle::listen`]): `stream.jsonl` ([`file::StreamWriter`]), the terminal
//!   view, the observation ring of `sc-server`.
//! - Rows and stops are also kept per open step until the session takes them at the step end
//!   ([`RunHandle::take_rows`]), sorted by iteration and arrival, for `events.jsonl`. The
//!   record of metrics and diagnostics stays on `EventBuf`.
//! - A row, stop or detail with `bad = true` (it did not fit its kind) is dropped and counted
//!   ([`RunHandle::bad_events`]).
//!
//! Bound: a run keeps the rows of its open steps only; the step end drops what the session did
//! not take.
//!
//! Order: each listener is called under its own lock, on the emitting thread. The order is
//! arrival order and may differ between listeners; an open still comes before the spans and
//! events inside it. A listener must not emit spans or events of the run itself.
//!
//! Determinism: every row and stop of a step is sent from a serial point, in program order.
//! Serial loops may nest: an inner loop runs inside an iteration of the outer one. Each loop of
//! a step (one per kind at a time) gets a number when its first row (or its stop) arrives;
//! `take_rows` sorts by loop number, iteration and arrival, so the record groups the rows of
//! each loop. With an inner loop that ends before the outer row of its iteration: inner loop 1,
//! then the rows and the stop of the outer loop, then inner loops 2 and on. The record order
//! does not depend on the thread count only under this rule. A stop takes the loop number and
//! the largest iteration of its loop, so it sorts after the rows of that loop, and the next
//! loop of the kind starts a new number.
//!
//! Depth: a loop gets its depth when its first row (or its stop) arrives: the number of other
//! loops of the step that are open then (0 is the outermost). Its rows and its stop carry it
//! (`EventBody::Row`, `EventBody::Stop`, `StreamEvent::Row`, `StreamEvent::Stop`). An inner loop
//! that ends before the outer loop has its first row has depth 0, like the outer loop; the
//! readers of the record take that into account (the loop that stopped last wins a tie).

pub mod file;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use craft_api::event::{EventBody, Metric};
use craft_api::progress::MAX_FIELDS;
use serde::{Deserialize, Serialize};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id};
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

/// What an open span is.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SpanKind {
    /// A phase of the step.
    Phase {
        /// The phase name.
        name: String,
        /// The unit of its progress, empty when it has none.
        unit: String,
        /// The total work of the phase, 0 when unknown.
        total: u64,
    },
    /// A unit of work (a module, a cone, a region).
    Unit {
        /// The key of the unit.
        key: String,
    },
}

/// One line of the stream of a run. `kind` names the variant; the event kind of a loop row
/// is written as `row_kind`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamEvent {
    /// A step starts.
    StepBegin {
        /// The step path.
        step: String,
        /// The command it runs.
        command: String,
    },
    /// A phase or a unit opens.
    Open {
        /// The step path.
        step: String,
        /// The id of the span; it may be used again after its close.
        id: u64,
        /// The id of the enclosing phase, `None` directly under the step.
        parent: Option<u64>,
        /// What opens.
        span: SpanKind,
    },
    /// A phase or a unit closes.
    Close {
        /// The step path.
        step: String,
        /// The id of the span.
        id: u64,
    },
    /// The progress of a phase, in its unit.
    Count {
        /// The step path.
        step: String,
        /// The id of the span the count was reported in (its `Open` id), `None` directly
        /// under the step.
        span: Option<u64>,
        /// Done so far.
        done: u64,
        /// The total.
        total: u64,
    },
    /// A sample of the work units the job of the running step has charged
    /// ([`file::StreamWriter::sample`]); at most 10 per second and step.
    Work {
        /// The step path.
        step: String,
        /// Work units charged so far.
        done: u64,
        /// The expected total, or 0 when unknown.
        total: u64,
    },
    /// One row of a loop.
    Row {
        /// The step path.
        step: String,
        /// The event kind of the loop.
        #[serde(rename = "row_kind")]
        kind: String,
        /// The iteration.
        iter: u32,
        /// The most iterations, if known.
        limit: Option<u32>,
        /// The target value of this run, if the row carries one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<f64>,
        /// One value per field of the kind.
        values: Vec<f64>,
        /// The loops of the step that were open when the loop got its first row or stop (0 is
        /// the outermost).
        depth: u8,
    },
    /// How a loop stopped.
    Stop {
        /// The step path.
        step: String,
        /// The event kind of the loop.
        #[serde(rename = "row_kind")]
        kind: String,
        /// The stop reason.
        code: String,
        /// The depth of the loop, as on its rows.
        depth: u8,
    },
    /// The detail of a loop at one iteration (bars or bins).
    Detail {
        /// The step path.
        step: String,
        /// The event kind of the loop.
        #[serde(rename = "row_kind")]
        kind: String,
        /// The iteration.
        iter: u32,
        /// The labels of the bars, empty when the kind has its own.
        labels: Vec<String>,
        /// The values.
        values: Vec<f64>,
    },
    /// A copy of a recorded metric.
    Metric(Metric),
    /// A step ends (its span closed).
    StepEnd {
        /// The step path.
        step: String,
    },
}

/// Receives the stream of a run, in arrival order. Called on the thread that emitted the span
/// or event, under a lock of its own, so it must be quick and must not emit spans or events of
/// the run.
pub trait StreamListener: Send + Sync {
    /// Takes one event.
    fn event(&self, e: &StreamEvent);
}

/// A row or a stop of a step, for the record.
#[derive(Debug, Clone, PartialEq)]
pub struct RowRecord {
    /// The number of the loop within the step, in the order the loops started.
    pub loop_no: u32,
    /// The iteration (for a stop: the largest of the rows of its loop, 0 for none).
    pub iter: u32,
    /// The arrival number within the step.
    pub seq: u32,
    /// `EventBody::Row` or `EventBody::Stop`.
    pub body: EventBody,
}

/// The rows of one open step.
#[derive(Default)]
struct StepRows {
    next: u32,
    rows: Vec<RowRecord>,
    /// The number the next loop gets.
    next_loop: u32,
    /// The open loop of each kind: its number, its largest iteration so far and its depth.
    open: BTreeMap<String, (u32, u32, u8)>,
}

/// A listener and the lock its calls take.
struct Slot {
    lock: Mutex<()>,
    listener: Arc<dyn StreamListener>,
}

/// The shared state of one run.
struct Run {
    listeners: RwLock<Vec<Arc<Slot>>>,
    /// The number of listeners, read before an event is built.
    listening: AtomicUsize,
    steps: Mutex<BTreeMap<String, StepRows>>,
    bad: AtomicU64,
}

impl Run {
    fn steps(&self) -> MutexGuard<'_, BTreeMap<String, StepRows>> {
        self.steps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the run has a listener; without one no event is built.
    fn listening(&self) -> bool {
        self.listening.load(Ordering::Relaxed) > 0
    }

    fn send(&self, e: &StreamEvent) {
        let listeners = self
            .listeners
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        for slot in listeners.iter() {
            let _one = slot.lock.lock().unwrap_or_else(PoisonError::into_inner);
            slot.listener.event(e);
        }
    }

    /// Keeps a row or a stop for the record and returns the depth of its loop: the number of
    /// loops of the step open when the loop got its first row or stop (the body gets it).
    fn store(&self, step: &str, iter: Option<u32>, kind: &str, mut body: EventBody) -> u8 {
        let mut steps = self.steps();
        let Some(s) = steps.get_mut(step) else {
            return 0;
        };
        let (loop_no, iter, depth) = if let Some(open) = s.open.get_mut(kind) {
            let (no, last, depth) = *open;
            if let Some(i) = iter {
                open.1 = last.max(i);
                (no, i, depth)
            } else {
                s.open.remove(kind);
                (no, last, depth)
            }
        } else {
            let no = s.next_loop;
            s.next_loop = s.next_loop.saturating_add(1);
            let depth = u8::try_from(s.open.len()).unwrap_or(u8::MAX);
            if let Some(i) = iter {
                s.open.insert(kind.to_owned(), (no, i, depth));
            }
            (no, iter.unwrap_or(0), depth)
        };
        match &mut body {
            EventBody::Row { depth: d, .. } | EventBody::Stop { depth: d, .. } => *d = depth,
            _ => {}
        }
        let seq = s.next;
        s.next = s.next.saturating_add(1);
        s.rows.push(RowRecord {
            loop_no,
            iter,
            seq,
            body,
        });
        depth
    }
}

fn slot(listener: Arc<dyn StreamListener>) -> Arc<Slot> {
    Arc::new(Slot {
        lock: Mutex::new(()),
        listener,
    })
}

/// The registered runs of the process. Read when a `step` span opens only.
static RUNS: Mutex<BTreeMap<u64, Arc<Run>>> = Mutex::new(BTreeMap::new());

fn runs() -> MutexGuard<'static, BTreeMap<u64, Arc<Run>>> {
    RUNS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new run id, unique in the process (the first is 1).
#[must_use]
pub fn next_run_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The layer that routes the stream to the registered runs. It has no state of its own.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunLayer;

impl RunLayer {
    /// Registers the run `run_id` with `listeners`. A run registered under the same id before
    /// is replaced. Dropping the handle unregisters the run.
    #[must_use]
    pub fn register(run_id: u64, listeners: Vec<Arc<dyn StreamListener>>) -> RunHandle {
        let run = Arc::new(Run {
            listening: AtomicUsize::new(listeners.len()),
            listeners: RwLock::new(listeners.into_iter().map(slot).collect()),
            steps: Mutex::new(BTreeMap::new()),
            bad: AtomicU64::new(0),
        });
        runs().insert(run_id, Arc::clone(&run));
        RunHandle { id: run_id, run }
    }

    /// The targets this layer wants; `trace` filters the layer with it.
    #[must_use]
    pub fn wants(meta: &tracing::Metadata<'_>) -> bool {
        matches!(
            meta.target(),
            "sc::run" | "sc::count" | "sc::row" | "sc::detail" | "sc::metric"
        )
    }
}

/// A registered run. Dropping it unregisters the run.
pub struct RunHandle {
    id: u64,
    run: Arc<Run>,
}

impl std::fmt::Debug for RunHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl RunHandle {
    /// The run id: the `run` field of the `step` spans of this run.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Adds a listener after the ones the run has.
    pub fn listen(&self, l: Arc<dyn StreamListener>) {
        self.run
            .listeners
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(slot(l));
        self.run.listening.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether the step `step` of this run is open in the stream: its `step` span reached this
    /// layer. `false` when the subscriber of the thread that opened it has no [`RunLayer`].
    #[must_use]
    pub fn sees_step(&self, step: &str) -> bool {
        self.run.steps().contains_key(step)
    }

    /// The rows and stops of the open step `step`, sorted by `(loop_no, iter, seq)`, and
    /// forgets them.
    #[must_use]
    pub fn take_rows(&self, step: &str) -> Vec<RowRecord> {
        let mut rows = self
            .run
            .steps()
            .get_mut(step)
            .map(|s| std::mem::take(&mut s.rows))
            .unwrap_or_default();
        rows.sort_by_key(|r| (r.loop_no, r.iter, r.seq));
        rows
    }

    /// The number of rows, stops and details of this run that did not fit their kind.
    #[must_use]
    pub fn bad_events(&self) -> u64 {
        self.run.bad.load(Ordering::Relaxed)
    }
}

impl Drop for RunHandle {
    fn drop(&mut self) {
        let mut runs = runs();
        if runs
            .get(&self.id)
            .is_some_and(|r| Arc::ptr_eq(r, &self.run))
        {
            runs.remove(&self.id);
        }
    }
}

/// Kept on every span of a run: the run and the step path.
#[derive(Clone)]
struct Tag {
    run: Arc<Run>,
    step: Arc<str>,
    /// This span is the `step` span.
    is_step: bool,
}

/// Reads the `bad` field of an event and nothing else.
struct BadOnly(bool);

impl Visit for BadOnly {
    fn record_bool(&mut self, f: &Field, x: bool) {
        if f.name() == "bad" {
            self.0 = x;
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

/// The fields this layer reads.
#[derive(Default)]
struct Fields {
    run: Option<u64>,
    path: String,
    command: String,
    name: String,
    unit: String,
    key: String,
    kind: String,
    labels: String,
    stop: Option<String>,
    bad: bool,
    done: u64,
    total: u64,
    iter: u64,
    limit: u64,
    goal: f64,
    n: u64,
    seq: u64,
    iter_i: i64,
    value: f64,
    v: [f64; MAX_FIELDS],
}

impl Visit for Fields {
    fn record_u64(&mut self, f: &Field, x: u64) {
        match f.name() {
            "run" => self.run = Some(x),
            "done" => self.done = x,
            "total" => self.total = x,
            "iter" => self.iter = x,
            "limit" => self.limit = x,
            "n" => self.n = x,
            "seq" => self.seq = x,
            _ => {}
        }
    }
    fn record_i64(&mut self, f: &Field, x: i64) {
        // Only the metric event has signed fields; `task` is not read.
        if f.name() == "iter" {
            self.iter_i = x;
        }
    }
    fn record_f64(&mut self, f: &Field, x: f64) {
        let name = f.name();
        if name == "value" {
            self.value = x;
        } else if name == "goal" {
            self.goal = x;
        } else if let Some(i) = name.strip_prefix('v').and_then(|i| i.parse::<usize>().ok())
            && let Some(slot) = self.v.get_mut(i)
        {
            *slot = x;
        }
    }
    fn record_bool(&mut self, f: &Field, x: bool) {
        if f.name() == "bad" {
            self.bad = x;
        }
    }
    fn record_str(&mut self, f: &Field, x: &str) {
        let slot = match f.name() {
            "path" => &mut self.path,
            "command" => &mut self.command,
            "name" => &mut self.name,
            "unit" => &mut self.unit,
            "key" => &mut self.key,
            "kind" => &mut self.kind,
            "labels" => &mut self.labels,
            "stop" => {
                self.stop = Some(x.to_owned());
                return;
            }
            _ => return,
        };
        x.clone_into(slot);
    }
    fn record_debug(&mut self, f: &Field, x: &dyn std::fmt::Debug) {
        self.record_str(f, &format!("{x:?}"));
    }
}

impl Fields {
    /// The first `n` values, `-0.0` written as `0.0`.
    fn values(&self) -> Vec<f64> {
        let n = usize::try_from(self.n)
            .unwrap_or(MAX_FIELDS)
            .min(MAX_FIELDS);
        self.v[..n]
            .iter()
            .map(|&x| if x == 0.0 { 0.0 } else { x })
            .collect()
    }

    fn iter32(&self) -> u32 {
        u32::try_from(self.iter).unwrap_or(u32::MAX)
    }

    /// The target of a row; NaN means none.
    fn target(&self) -> Option<f64> {
        Some(self.goal).filter(|g| g.is_finite())
    }

    /// The limit of a row; 0 means none.
    fn limit32(&self) -> Option<u32> {
        u32::try_from(self.limit).ok().filter(|&l| l != 0)
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for RunLayer {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let meta = attrs.metadata();
        if meta.target() != "sc::run" {
            return;
        }
        let Some(span) = ctx.span(id) else { return };
        let mut f = Fields::default();
        attrs.record(&mut f);
        if meta.name() == "step" {
            let Some(run) = f.run.and_then(|r| runs().get(&r).cloned()) else {
                return;
            };
            run.steps().insert(f.path.clone(), StepRows::default());
            let step: Arc<str> = f.path.as_str().into();
            span.extensions_mut().insert(Tag {
                run: Arc::clone(&run),
                step,
                is_step: true,
            });
            if run.listening() {
                run.send(&StreamEvent::StepBegin {
                    step: f.path,
                    command: f.command,
                });
            }
            return;
        }
        let kind = match meta.name() {
            "phase" => SpanKind::Phase {
                name: f.name,
                unit: f.unit,
                total: f.total,
            },
            "unit" => SpanKind::Unit { key: f.key },
            _ => return,
        };
        let Some(parent) = span.parent() else { return };
        let Some(up) = parent.extensions().get::<Tag>().cloned() else {
            return;
        };
        let parent_id = (!up.is_step).then(|| parent.id().into_u64());
        let tag = Tag {
            is_step: false,
            ..up
        };
        let run = Arc::clone(&tag.run);
        let step = tag.step.to_string();
        span.extensions_mut().insert(tag);
        if run.listening() {
            run.send(&StreamEvent::Open {
                step,
                id: id.into_u64(),
                parent: parent_id,
                span: kind,
            });
        }
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let Some(tag) = span.extensions().get::<Tag>().cloned() else {
            return;
        };
        if tag.is_step {
            tag.run.steps().remove(&*tag.step);
        }
        if !tag.run.listening() {
            return;
        }
        let step = tag.step.to_string();
        if tag.is_step {
            tag.run.send(&StreamEvent::StepEnd { step });
        } else {
            tag.run.send(&StreamEvent::Close {
                step,
                id: id.into_u64(),
            });
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let target = event.metadata().target();
        if !matches!(
            target,
            "sc::count" | "sc::row" | "sc::detail" | "sc::metric"
        ) {
            return;
        }
        let Some(span) = ctx.event_span(event) else {
            return;
        };
        let Some(tag) = span.extensions().get::<Tag>().cloned() else {
            return;
        };
        // Only rows and stops go to the record; the other events are for listeners, so
        // without one the fields are not even read.
        // A bad event is counted even then, so only its `bad` field is read.
        if target != "sc::row" && !tag.run.listening() {
            let mut b = BadOnly(false);
            event.record(&mut b);
            if b.0 {
                tag.run.bad.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        let mut f = Fields::default();
        event.record(&mut f);
        let run = &tag.run;
        if f.bad {
            run.bad.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let step = &*tag.step;
        let mut depth = 0;
        if target == "sc::row" {
            let body = match &f.stop {
                Some(code) => EventBody::Stop {
                    kind: f.kind.clone(),
                    code: code.clone(),
                    depth: 0,
                },
                None => EventBody::Row {
                    kind: f.kind.clone(),
                    iter: f.iter32(),
                    limit: f.limit32(),
                    target: f.target(),
                    values: f.values(),
                    depth: 0,
                },
            };
            let iter = f.stop.is_none().then(|| f.iter32());
            depth = run.store(step, iter, &f.kind, body);
        }
        if !run.listening() {
            return;
        }
        let step = step.to_owned();
        let e = match target {
            "sc::count" => StreamEvent::Count {
                step,
                span: (!tag.is_step).then(|| span.id().into_u64()),
                done: f.done,
                total: f.total,
            },
            "sc::row" => match f.stop.take() {
                Some(code) => StreamEvent::Stop {
                    step,
                    kind: f.kind,
                    code,
                    depth,
                },
                None => StreamEvent::Row {
                    step,
                    iter: f.iter32(),
                    limit: f.limit32(),
                    target: f.target(),
                    values: f.values(),
                    kind: f.kind,
                    depth,
                },
            },
            "sc::detail" => StreamEvent::Detail {
                step,
                iter: f.iter32(),
                labels: if f.labels.is_empty() {
                    Vec::new()
                } else {
                    f.labels.split(',').map(str::to_owned).collect()
                },
                values: f.values(),
                kind: f.kind,
            },
            _ => StreamEvent::Metric(Metric {
                step,
                seq: u32::try_from(f.seq).unwrap_or(u32::MAX),
                iter: u32::try_from(f.iter_i).ok(),
                name: f.name,
                value: f.value,
            }),
        };
        run.send(&e);
    }
}
