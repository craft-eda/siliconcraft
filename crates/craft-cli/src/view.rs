//! The view model: what a run looks like so far, with no terminal code.
//!
//! The terminal UI, plain output and `siliconcraft watch` all read this. Feed it the records of the
//! run ([`View::record`]) and the live events ([`View::live`], with progress in a named
//! unit); read the live area ([`View::running`]), the status line
//! ([`View::status`]) and the finished rows ([`View::take_history`]).
//!
//! Diagnostics come from the record only, so each is printed once. Every collection is
//! capped, so a long or hostile input cannot grow memory without bound.
//!
//! A unit is listed under the phase it names. A unit whose phase was never seen (a reader
//! that joined mid-run, a cut file) is ignored: it is not listed and its close is a no-op.
//! The bar counts do not depend on it.
//!
//! Rows, stops and details of loops go to [`crate::loopview::Loops`] in the running step; the
//! innermost open loop owns the frame. A row of a kind the view does not know (not in
//! `craft_api::progress::KINDS`, not given to [`View::with_kinds`]) is ignored; a stop of a known
//! kind closes its loop whatever its code.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::endview::{End, LoopRecord, Outcome, headline_index};
use crate::fold::{Fold, Seen};
use crate::loopview::{Loops, MAX_LOOPS, Row, StopReason};
use craft_api::diag::{Diagnostic, Severity};
use craft_api::event::{Event, EventBody, StepStatus};
use craft_api::progress::Kind;
use sc_app::Registry;
use sc_app::stream::{SpanKind, StreamEvent};

/// The most rows waiting in the history. Later diagnostics are dropped and counted in
/// [`View::diags_dropped`].
pub const MAX_PENDING: usize = 10_000;
/// The longest text kept for a step path, a command, a phase or a typed line, in characters.
pub const MAX_TEXT: usize = 400;
/// The most phase rows of one step.
pub const MAX_PHASES: usize = 200;
/// The most metric names remembered for one step.
pub const MAX_METRICS: usize = 1_000;
/// The deepest phase path kept; deeper paths are cut to this depth.
pub const MAX_PHASE_DEPTH: usize = 8;
/// The most ended steps remembered, so a late live event cannot restart one.
pub const MAX_ENDED: usize = 10_000;

/// The most unit keys listed per phase in the live area; the rest are counted.
pub const MAX_RUNNING: usize = 32;
/// The most open spans (phases and units) the view tracks at once; later opens are ignored.
pub const MAX_OPEN_SPANS: usize = 4_096;

/// A row for the scrollback.
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryItem {
    /// The first row of a run.
    Header {
        /// The build id.
        build: String,
        /// The run directory.
        run_dir: String,
        /// The thread count.
        threads: u32,
    },
    /// A step ended. Its diagnostics follow as [`HistoryItem::Diag`] rows.
    StepResult {
        /// The step path.
        step: String,
        /// The command it ran.
        command: String,
        /// How it ended.
        status: StepStatus,
        /// The time between begin and end, if the begin was seen.
        elapsed_ms: Option<u64>,
        /// The summary metrics of the command that have a value, in the order of the meta,
        /// newest value each.
        summary: Vec<(String, f64)>,
        /// The outermost loop of the step with its rows from the record, if it ran one (see
        /// [`headline_index`]). The line shows its figures and stop reason in place of the
        /// summary.
        outcome: Option<Box<Outcome>>,
    },
    /// The final table of the loop of the result line, from the rows of the record. It follows
    /// the [`HistoryItem::StepResult`] and comes before the diagnostics. No other loop of the
    /// step has a table.
    FinalTable(Box<Outcome>),
    /// Loops of the step without a table: the others it ran and those not kept (more than
    /// `MAX_LOOPS`); the record has them all.
    MoreLoops(u64),
    /// A diagnostic of the record.
    Diag(Box<Diagnostic>),
    /// Diagnostics of the run that repeat one drawn in an earlier step and were not drawn
    /// (see `fold.rs`); the record has them. It ends the run.
    Repeated(u64),
    /// Diagnostics of one kind that were not drawn (see `fold.rs`); the record has them.
    Folded {
        /// The code.
        code: String,
        /// The name slang gave them, if any.
        slang: Option<String>,
        /// How many were not drawn.
        count: u64,
    },
    /// A line the user typed.
    Typed(String),
}

/// Where a phase is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseState {
    /// Listed by the command, not started.
    Pending,
    /// Open.
    Running,
    /// Ended.
    Done,
}

/// A phase in the live area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseRow {
    /// The names from the outermost phase to this one.
    pub path: Vec<String>,
    /// Where it is.
    pub state: PhaseState,
    /// When it last began, if it did.
    pub began_ms: Option<u64>,
    /// How long it ran in all, once it ended: the sum over its runs.
    pub elapsed_ms: Option<u64>,
    /// How many times it began in the step.
    pub runs: u32,
    /// The time of its ended runs.
    pub total_ms: u64,
}

impl PhaseRow {
    /// The name shown: the last name of the path and `×N` after a phase that ran more than once.
    #[must_use]
    pub fn label(&self) -> String {
        let name = self.path.last().map_or("", String::as_str);
        if self.runs > 1 {
            format!("{name} \u{d7}{}", self.runs)
        } else {
            name.to_owned()
        }
    }
}

/// Progress in a named unit (`12 / 40 modules`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedProgress {
    /// The unit.
    pub unit: String,
    /// The work done.
    pub done: u64,
    /// The work in all; more than zero.
    pub total: u64,
}

/// The units that run now inside one phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningUnits {
    /// The phase they run in (empty directly under the step).
    pub path: Vec<String>,
    /// The keys of the first [`MAX_RUNNING`] open units, in the order they opened.
    pub keys: Vec<String>,
    /// Open units beyond the listed keys.
    pub more: u64,
}

/// The step that runs now.
#[derive(Debug, Clone, PartialEq)]
pub struct RunningStep {
    /// The step path.
    pub step: String,
    /// The command it runs.
    pub command: String,
    /// When it began.
    pub began_ms: u64,
    /// The phases: those of the meta first (pending), others as they open.
    pub phases: Vec<PhaseRow>,
    /// The progress of the running phase in the unit its command names, if it reported any.
    /// Work units of the job are never shown.
    pub progress: Option<NamedProgress>,
    /// Phase rows not kept because [`MAX_PHASES`] was reached.
    pub phases_dropped: u64,
    /// The open units, per phase.
    pub units: Vec<RunningUnits>,
    /// The loops of the step. The innermost open one owns the frame ([`Loops::frame`]).
    pub loops: Loops,
    /// The most rows the content of the frame has wanted in this step; the frame does not get
    /// shorter while the step runs.
    pub rows_floor: std::cell::Cell<u16>,
}

/// An open span the view follows.
enum Span {
    Phase {
        path: Vec<String>,
        unit: String,
    },
    Unit {
        /// The enclosing phase, `None` directly under the step.
        parent: Option<u64>,
        /// The path of the row it is listed in, fixed at open.
        path: Vec<String>,
        /// Whether its key is listed (else it is counted in `more`).
        kept: bool,
        key: String,
    },
}

/// The line under the live area.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusLine {
    /// The steps begun so far (the number of the running or last step).
    pub k: u32,
    /// The steps expected: [`View::plan`], else the steps seen.
    pub n: u32,
    /// The running or last step.
    pub step: String,
    /// The command of that step, so its metric labels stay short after it ended.
    pub command: String,
    /// Its elapsed time as of the latest time given to the view; `None` when its begin had
    /// no time of its own (a record read without live events).
    pub elapsed_ms: Option<u64>,
    /// The summary metrics of that step, newest value each.
    pub values: Vec<(String, f64)>,
    /// Warnings seen in all.
    pub warnings: u64,
    /// Errors seen in all.
    pub errors: u64,
    /// Lines of the record that could not be read ([`View::set_skipped`]).
    pub skipped: u64,
    /// Rows, stops and details of the stream that did not fit their kind and were dropped
    /// ([`View::set_bad_events`]).
    pub bad_events: u64,
}

struct Meta {
    phases: Vec<String>,
    summary: Vec<String>,
}

#[derive(Default)]
struct StepState {
    command: String,
    began_ms: Option<u64>,
    metrics: BTreeMap<String, f64>,
    /// The loops of the step as the record has them, in the order they opened.
    loops: Vec<LoopRecord>,
    /// The stops seen, for the order of the stops.
    stops: u32,
    /// Loops beyond `MAX_LOOPS`, counted once each.
    loops_dropped: u64,
    /// Kinds of the dropped loops that have not stopped yet.
    dropped_open: Vec<&'static str>,
}

/// The view model. See the module documentation.
pub struct View {
    meta: BTreeMap<String, Meta>,
    history: VecDeque<HistoryItem>,
    rows_dropped: u64,
    ended: BTreeSet<String>,
    ended_order: VecDeque<String>,
    held: Vec<(String, Box<Diagnostic>)>,
    /// The fold of the diagnostics of each step that has not ended.
    folds: BTreeMap<String, Fold>,
    /// The diagnostics already drawn in the run.
    seen: Seen,
    diags_dropped: u64,
    running: Option<RunningStep>,
    status: StatusLine,
    cur: Option<(String, StepState)>,
    begun: u32,
    /// The open spans of the running step, by id.
    spans: BTreeMap<u64, Span>,
    /// The ids of the open phases, outermost first.
    open_phases: Vec<u64>,
    /// Kinds of loop rows beyond `craft_api::progress::KINDS`.
    kinds: Vec<&'static Kind>,
    /// The threads of the run, once the header said.
    threads: Option<u32>,
}

/// The name a summary metric is shown under. A metric of a synthesis stage (`synth.lower.flops`
/// of `synthesize`) is not under the id of the command: it loses the namespace of its stage, as a
/// metric of the command loses the id of the command, so the line of a one-stage window reads
/// `flops 4`. Every other metric keeps its name.
fn stage_metric(command: &str, name: &str) -> String {
    let own = name
        .strip_prefix(command)
        .is_some_and(|rest| rest.starts_with('.'));
    match name.rsplit_once('.') {
        Some((_, short)) if !own && name.starts_with("synth.") => short.to_owned(),
        _ => name.to_owned(),
    }
}

fn clip(s: &str) -> String {
    match s.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => format!("{}...", &s[..end]),
        None => s.to_owned(),
    }
}

impl View {
    /// An empty view. The registry gives the phases and summary metrics of each command.
    #[must_use]
    pub fn new(reg: &Registry) -> View {
        let meta = reg
            .commands()
            .map(|c| {
                let m = c.meta();
                (
                    m.id.to_owned(),
                    Meta {
                        phases: m.phases.iter().map(|s| (*s).to_owned()).collect(),
                        summary: m.summary_metrics.iter().map(|s| (*s).to_owned()).collect(),
                    },
                )
            })
            .collect();
        View {
            meta,
            history: VecDeque::new(),
            rows_dropped: 0,
            ended: BTreeSet::new(),
            ended_order: VecDeque::new(),
            held: Vec::new(),
            folds: BTreeMap::new(),
            seen: Seen::default(),
            diags_dropped: 0,
            running: None,
            status: StatusLine::default(),
            cur: None,
            begun: 0,
            spans: BTreeMap::new(),
            open_phases: Vec::new(),
            kinds: Vec::new(),
            threads: None,
        }
    }

    /// Also reads rows of these kinds, besides those of `craft_api::progress::KINDS`. A row of
    /// a kind that is in neither is ignored.
    #[must_use]
    pub fn with_kinds(mut self, kinds: &[&'static Kind]) -> View {
        self.kinds.extend_from_slice(kinds);
        self
    }

    /// The kind of rows with this name, if the view knows it.
    fn kind_of(&self, name: &str) -> Option<&'static Kind> {
        self.kinds
            .iter()
            .find(|k| k.name == name)
            .copied()
            .or_else(|| craft_api::progress::kind(name))
    }

    /// Adds the header row.
    pub fn header(&mut self, build: &str, run_dir: &str, threads: u32) {
        self.threads = Some(threads);
        self.push_row(HistoryItem::Header {
            build: clip(build),
            run_dir: clip(run_dir),
            threads,
        });
    }

    /// The threads of the run, when the header gave them (`siliconcraft watch` has no header).
    #[must_use]
    pub fn threads(&self) -> Option<u32> {
        self.threads
    }

    /// Sets the number of steps expected, for `k/n`.
    pub fn plan(&mut self, n: u32) {
        self.status.n = n.max(self.begun);
    }

    /// Takes one event of the record. The record is complete without live events: a step
    /// begin starts the step if no live event did. A step result is followed by the
    /// diagnostics of that step.
    pub fn record(&mut self, e: &Event, t_ms: u64) {
        self.record_with(e, t_ms, true);
    }

    /// Like [`record`](Self::record) for a record whose times are not known: `t_ms` only
    /// places the running step on the screen, and the result has no elapsed time.
    pub fn record_untimed(&mut self, e: &Event, t_ms: u64) {
        self.record_with(e, t_ms, false);
    }

    fn record_with(&mut self, e: &Event, t_ms: u64, timed: bool) {
        match &e.body {
            EventBody::StepBegin { command, .. } => self.begin(&e.step, command, t_ms, timed),
            EventBody::Diagnostic { diagnostic, .. } => {
                match diagnostic.severity() {
                    Severity::Error => self.status.errors += 1,
                    Severity::Warning => self.status.warnings += 1,
                    Severity::Note => {}
                }
                let step = clip(&e.step);
                if self.seen.is_repeat(&step, diagnostic) {
                    self.seen.count_repeat();
                    return;
                }
                if !self
                    .folds
                    .entry(step.clone())
                    .or_default()
                    .admit(diagnostic)
                {
                    return;
                }
                if self.history.len() + self.held.len() >= MAX_PENDING {
                    self.diags_dropped += 1;
                } else {
                    self.seen.remember(&step, diagnostic);
                    self.held.push((step, diagnostic.clone()));
                }
            }
            EventBody::StepEnd { status, .. } => self.end(&e.step, *status, t_ms, timed),
            EventBody::Row {
                kind,
                iter,
                target,
                values,
                depth,
                ..
            } => self.record_row(&e.step, kind, (*iter, *target), values, *depth),
            EventBody::Stop { kind, code, .. } => self.record_stop(&e.step, kind, code),
        }
    }

    /// A row of the record for a loop of the step. A kind the view does not know, a row without
    /// one value per field and a row of another step are ignored.
    fn record_row(
        &mut self,
        step: &str,
        kind: &str,
        (iter, target): (u32, Option<f64>),
        values: &[f64],
        depth: u8,
    ) {
        let Some(kind) = self.kind_of(kind) else {
            return;
        };
        if values.len() != kind.fields.len() {
            return;
        }
        let step = clip(step);
        let Some((_, st)) = self.cur.as_mut().filter(|(s, _)| *s == step) else {
            return;
        };
        let row = Row {
            iter,
            values: values.to_vec(),
        };
        if let Some(l) = st
            .loops
            .iter_mut()
            .rev()
            .find(|l| l.is_open() && l.kind().name == kind.name)
        {
            l.push(row);
            l.set_target(target);
        } else if st.loops.len() < MAX_LOOPS {
            let mut l = LoopRecord::new(kind, row, depth);
            l.set_target(target);
            st.loops.push(l);
        } else if !st.dropped_open.contains(&kind.name) {
            st.dropped_open.push(kind.name);
            st.loops_dropped += 1;
        }
    }

    /// The stop of the open loop of this kind in the record. A code the kind does not list
    /// still closes the loop.
    fn record_stop(&mut self, step: &str, kind: &str, code: &str) {
        let Some(kind) = self.kind_of(kind) else {
            return;
        };
        let step = clip(step);
        let Some((_, st)) = self.cur.as_mut().filter(|(s, _)| *s == step) else {
            return;
        };
        let reason = kind
            .stops
            .iter()
            .find(|s| s.code == code)
            .map_or_else(|| StopReason::unknown(code), StopReason::Known);
        if let Some(l) = st
            .loops
            .iter_mut()
            .rev()
            .find(|l| l.is_open() && l.kind().name == kind.name)
        {
            st.stops += 1;
            l.stop(reason, st.stops);
        } else {
            st.dropped_open.retain(|k| *k != kind.name);
        }
    }

    /// Sets the count shown in the status line for lines of the record that could not be
    /// read.
    pub fn set_skipped(&mut self, n: u64) {
        self.status.skipped = n;
    }

    /// Sets the count shown in the status line for events of the stream that were dropped.
    pub fn set_bad_events(&mut self, n: u64) {
        self.status.bad_events = n;
    }

    /// Takes one event of the stream. Work samples are not drawn here; the end of a step
    /// comes from the record.
    pub fn live(&mut self, e: &StreamEvent, t_ms: u64) {
        match e {
            StreamEvent::StepBegin { step, command } => self.begin(step, command, t_ms, true),
            StreamEvent::Open {
                step,
                id,
                parent,
                span,
            } => {
                if self.is_running(step) {
                    self.open_span(*id, *parent, span, t_ms);
                }
            }
            StreamEvent::Close { step, id } => {
                if self.is_running(step) {
                    self.close_span(*id, t_ms);
                }
            }
            StreamEvent::Count {
                step,
                span,
                done,
                total,
            } => {
                // A count names its phase. Without one it belongs to the innermost phase
                // still open (the last one opened).
                let unit = span
                    .as_ref()
                    .or_else(|| self.open_phases.last())
                    .and_then(|id| match self.spans.get(id) {
                        Some(Span::Phase { unit, .. }) => Some(unit.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                if let Some(r) = &mut self.running
                    && r.step == clip(step)
                    && *total > 0
                    && !unit.is_empty()
                {
                    r.progress = Some(NamedProgress {
                        unit,
                        done: (*done).min(*total),
                        total: *total,
                    });
                }
            }
            StreamEvent::Row { .. } | StreamEvent::Stop { .. } | StreamEvent::Detail { .. } => {
                self.loop_event(e);
            }
            StreamEvent::Work { .. } | StreamEvent::StepEnd { .. } => {}
            StreamEvent::Metric(m) => {
                let Some((s, st)) = &mut self.cur else { return };
                let step = clip(&m.step);
                if *s != step || self.ended.contains(&step) {
                    return;
                }
                let name = clip(&m.name);
                let listed = self
                    .meta
                    .get(&st.command)
                    .is_some_and(|mt| mt.summary.contains(&name));
                if st.metrics.len() < MAX_METRICS || listed || st.metrics.contains_key(&name) {
                    st.metrics.insert(name.clone(), m.value);
                }
                self.refresh_status(t_ms);
            }
        }
    }

    /// A row, stop or detail of a loop of the running step. A kind the view does not know is
    /// ignored; a stop code it does not know still closes the loop.
    fn loop_event(&mut self, e: &StreamEvent) {
        match e {
            StreamEvent::Row {
                step,
                kind,
                iter,
                limit,
                target,
                values,
                ..
            } => {
                let Some(kind) = self.kind_of(kind) else {
                    return;
                };
                if let Some(r) = self.running.as_mut().filter(|r| r.step == clip(step)) {
                    let row = Row {
                        iter: *iter,
                        values: values.clone(),
                    };
                    r.loops.row_target(kind, row, *limit, *target);
                }
            }
            StreamEvent::Stop {
                step, kind, code, ..
            } => {
                let Some(kind) = self.kind_of(kind) else {
                    return;
                };
                let reason = kind
                    .stops
                    .iter()
                    .find(|s| s.code == code)
                    .map_or_else(|| StopReason::unknown(code), StopReason::Known);
                if let Some(r) = self.running.as_mut().filter(|r| r.step == clip(step)) {
                    r.loops.stop(kind, reason);
                }
            }
            StreamEvent::Detail {
                step,
                kind,
                iter,
                labels,
                values,
            } => {
                let Some(kind) = self.kind_of(kind) else {
                    return;
                };
                if let Some(r) = self.running.as_mut().filter(|r| r.step == clip(step)) {
                    r.loops.detail(kind, *iter, labels.clone(), values.clone());
                }
            }
            _ => {}
        }
    }

    fn is_running(&self, step: &str) -> bool {
        self.running.as_ref().is_some_and(|r| r.step == clip(step))
    }

    /// The path of the phase `id`, empty for none or an unknown one.
    fn path_of(&self, id: Option<u64>) -> Vec<String> {
        match id.and_then(|i| self.spans.get(&i)) {
            Some(Span::Phase { path, .. }) => path.clone(),
            _ => Vec::new(),
        }
    }

    fn open_span(&mut self, id: u64, parent: Option<u64>, span: &SpanKind, t_ms: u64) {
        // An id that is still open is replaced: the old span goes first.
        self.close_span(id, t_ms);
        if self.spans.len() >= MAX_OPEN_SPANS {
            return;
        }
        match span {
            SpanKind::Phase { name, unit, .. } => {
                let mut path = self.path_of(parent);
                path.push(clip(name));
                path.truncate(MAX_PHASE_DEPTH);
                self.phase(&path, true, t_ms);
                self.spans.insert(
                    id,
                    Span::Phase {
                        path,
                        unit: clip(unit),
                    },
                );
                self.open_phases.retain(|p| *p != id);
                self.open_phases.push(id);
            }
            SpanKind::Unit { key } => {
                // A unit whose phase is not known (a reader that joined late, a cut file) is
                // not listed; only its phase can say where it runs.
                let path = match parent {
                    None => Vec::new(),
                    Some(p) => match self.spans.get(&p) {
                        Some(Span::Phase { path, .. }) => path.clone(),
                        _ => return,
                    },
                };
                let Some(r) = &mut self.running else { return };
                let at = r.units.iter().position(|u| u.path == path);
                let at = at.unwrap_or_else(|| {
                    r.units.push(RunningUnits {
                        path: path.clone(),
                        keys: Vec::new(),
                        more: 0,
                    });
                    r.units.len() - 1
                });
                let row = &mut r.units[at];
                let key = clip(key);
                let kept = row.keys.len() < MAX_RUNNING;
                if kept {
                    row.keys.push(key.clone());
                } else {
                    row.more += 1;
                }
                self.spans.insert(
                    id,
                    Span::Unit {
                        parent,
                        path,
                        kept,
                        key,
                    },
                );
            }
        }
    }

    fn close_span(&mut self, id: u64, t_ms: u64) {
        match self.spans.remove(&id) {
            Some(Span::Phase { path, .. }) => {
                self.open_phases.retain(|p| *p != id);
                self.phase(&path, false, t_ms);
                if let Some(r) = &mut self.running {
                    r.units.retain(|u| u.path != path);
                }
                // The units of the phase end with it; their own closes find nothing.
                self.spans.retain(
                    |_, sp| !matches!(sp, Span::Unit { parent, .. } if *parent == Some(id)),
                );
            }
            Some(Span::Unit {
                path, kept, key, ..
            }) => {
                let Some(r) = &mut self.running else { return };
                let Some(at) = r.units.iter().position(|u| u.path == path) else {
                    return;
                };
                let row = &mut r.units[at];
                if kept {
                    if let Some(i) = row.keys.iter().position(|k| *k == key) {
                        row.keys.remove(i);
                    }
                } else {
                    row.more = row.more.saturating_sub(1);
                }
                if row.keys.is_empty() && row.more == 0 {
                    r.units.remove(at);
                }
            }
            None => {}
        }
    }

    /// The open spans followed now.
    #[cfg(test)]
    fn open_spans(&self) -> usize {
        self.spans.len()
    }

    /// Adds a line the user typed to the history.
    pub fn typed(&mut self, line: &str) {
        self.push_row(HistoryItem::Typed(clip(line)));
    }

    /// Moves the held diagnostics of steps that never ended into the history, oldest
    /// first. Call it when a run is aborted.
    pub fn flush_held(&mut self) {
        for (_, d) in std::mem::take(&mut self.held) {
            if self.history.len() < MAX_PENDING {
                self.history.push_back(HistoryItem::Diag(d));
            } else {
                self.diags_dropped += 1;
            }
        }
        for (_, fold) in std::mem::take(&mut self.folds) {
            self.push_folded(&fold);
        }
    }

    /// Ends the run: adds the row that counts the diagnostics not drawn because an earlier
    /// step drew them, if there are any. Call it once, after [`flush_held`](Self::flush_held).
    pub fn end_run(&mut self) {
        let n = self.seen.take_repeated();
        if n > 0 {
            self.push_row(HistoryItem::Repeated(n));
        }
    }

    /// Adds the summary rows of the kinds of `fold` that were not drawn.
    fn push_folded(&mut self, fold: &Fold) {
        for (code, slang, count) in fold.folded() {
            if self.history.len() < MAX_PENDING {
                self.history
                    .push_back(HistoryItem::Folded { code, slang, count });
            }
        }
    }

    /// Adds a row. At the cap the oldest row goes and is counted, so the newest stay.
    fn push_row(&mut self, item: HistoryItem) {
        if self.history.len() >= MAX_PENDING {
            self.history.pop_front();
            self.rows_dropped += 1;
        }
        self.history.push_back(item);
    }

    /// Rows (headers, results, typed lines) dropped from the history because
    /// [`MAX_PENDING`] rows were waiting. The oldest go first.
    #[must_use]
    pub fn rows_dropped(&self) -> u64 {
        self.rows_dropped
    }

    /// Takes the rows for the scrollback, oldest first.
    pub fn take_history(&mut self) -> Vec<HistoryItem> {
        std::mem::take(&mut self.history).into()
    }

    /// The step that runs now.
    #[must_use]
    pub fn running(&self) -> Option<&RunningStep> {
        self.running.as_ref()
    }

    /// The status line.
    #[must_use]
    pub fn status(&self) -> &StatusLine {
        &self.status
    }

    /// Diagnostics not kept because [`MAX_PENDING`] rows were waiting. The status counters
    /// include them.
    #[must_use]
    pub fn diags_dropped(&self) -> u64 {
        self.diags_dropped
    }

    fn count_step(&mut self) {
        self.begun += 1;
        self.status.k = self.begun;
        self.status.n = self.status.n.max(self.begun);
    }

    fn begin(&mut self, step: &str, command: &str, t_ms: u64, timed: bool) {
        let step = clip(step);
        if self.ended.contains(&step) || self.running.as_ref().is_some_and(|r| r.step == step) {
            return;
        }
        let command = clip(command);
        let phases = self
            .meta
            .get(&command)
            .map(|m| {
                m.phases
                    .iter()
                    .take(MAX_PHASES)
                    .map(|p| PhaseRow {
                        path: vec![p.clone()],
                        state: PhaseState::Pending,
                        began_ms: None,
                        elapsed_ms: None,
                        runs: 0,
                        total_ms: 0,
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.count_step();
        self.cur = Some((
            step.clone(),
            StepState {
                command: command.clone(),
                began_ms: timed.then_some(t_ms),
                metrics: BTreeMap::new(),
                loops: Vec::new(),
                stops: 0,
                loops_dropped: 0,
                dropped_open: Vec::new(),
            },
        ));
        self.running = Some(RunningStep {
            step,
            command,
            began_ms: t_ms,
            phases,
            progress: None,
            phases_dropped: 0,
            units: Vec::new(),
            loops: Loops::default(),
            rows_floor: std::cell::Cell::new(0),
        });
        self.spans.clear();
        self.open_phases.clear();
        self.refresh_status(t_ms);
    }

    fn phase(&mut self, path: &[String], begin: bool, t_ms: u64) {
        let Some(r) = &mut self.running else { return };
        // The progress belongs to the phase that reported it.
        r.progress = None;
        let path: Vec<String> = path.iter().take(MAX_PHASE_DEPTH).map(|p| clip(p)).collect();
        if path.is_empty() {
            return;
        }
        let at = if let Some(i) = r.phases.iter().position(|p| p.path == path) {
            i
        } else {
            if r.phases.len() >= MAX_PHASES {
                r.phases_dropped += 1;
                return;
            }
            // After the last row below the parent, else before the first pending listed phase
            // (an optional phase opens in its place), else at the end.
            let parent = &path[..path.len().saturating_sub(1)];
            let at = if parent.is_empty() {
                r.phases
                    .iter()
                    .position(|p| p.state == PhaseState::Pending && p.path.len() == 1)
                    .unwrap_or(r.phases.len())
            } else {
                r.phases
                    .iter()
                    .rposition(|p| p.path.starts_with(parent))
                    .map_or(r.phases.len(), |i| i + 1)
            };
            r.phases.insert(
                at,
                PhaseRow {
                    path,
                    state: PhaseState::Pending,
                    began_ms: None,
                    elapsed_ms: None,
                    runs: 0,
                    total_ms: 0,
                },
            );
            at
        };
        let row = &mut r.phases[at];
        if begin {
            row.state = PhaseState::Running;
            row.began_ms = Some(t_ms);
            row.elapsed_ms = None;
            row.runs = row.runs.saturating_add(1);
        } else {
            row.state = PhaseState::Done;
            if let Some(b) = row.began_ms {
                row.total_ms = row.total_ms.saturating_add(t_ms.saturating_sub(b));
            }
            row.elapsed_ms = row.began_ms.map(|_| row.total_ms);
        }
    }

    /// How a loop of `step` that recorded no stop ended: cancelled or failed with the code of the
    /// first error of the step when the step failed, else open.
    fn loop_fallback(&self, step: &str, status: StepStatus) -> End {
        if status != StepStatus::Failed {
            return End::Open;
        }
        let first = self
            .held
            .iter()
            .find(|(s, d)| s == step && d.severity() == Severity::Error)
            .map(|(_, d)| d.code().as_str());
        match first {
            Some(code) if code == craft_kernel::codes::CANCELLED.as_str() => End::Cancelled,
            Some(code) => End::Failed(Some(code.to_owned())),
            None => End::Failed(None),
        }
    }

    fn end(&mut self, step: &str, status: StepStatus, t_ms: u64, timed: bool) {
        let step = clip(step);
        if self.ended.contains(&step) {
            return;
        }
        if self.ended.len() >= MAX_ENDED
            && let Some(old) = self.ended_order.pop_front()
        {
            self.ended.remove(&old);
        }
        self.ended.insert(step.clone());
        self.ended_order.push_back(step.clone());
        // A step that was never begun: a disabled one, or a record that starts late.
        if self.cur.as_ref().is_none_or(|(s, _)| *s != step) {
            self.count_step();
            self.cur = Some((step.clone(), StepState::default()));
        }
        let (command, began_ms) = self
            .cur
            .as_ref()
            .map(|(_, st)| (st.command.clone(), st.began_ms))
            .unwrap_or_default();
        let summary = self.cur.as_ref().map(|(_, st)| self.summary_of(st));
        let summary = summary.unwrap_or_default();
        let elapsed_ms = began_ms.filter(|_| timed).map(|b| t_ms.saturating_sub(b));
        let status_command = command.clone();
        let (loops, loops_dropped) = self
            .cur
            .as_mut()
            .map(|(_, st)| (std::mem::take(&mut st.loops), st.loops_dropped))
            .unwrap_or_default();
        // The result line and the final table are those of the outermost loop; the other loops
        // are counted in a note.
        let headline = headline_index(&loops, status == StepStatus::Failed);
        let fallback = self.loop_fallback(&step, status);
        let mut outcomes: Vec<Outcome> = loops
            .into_iter()
            .map(|l| l.finish(fallback.clone()))
            .collect();
        let head = headline.map(|i| outcomes.remove(i));
        self.push_row(HistoryItem::StepResult {
            step: step.clone(),
            command,
            status,
            elapsed_ms,
            summary: summary.clone(),
            outcome: head.clone().map(Box::new),
        });
        if let Some(o) = head {
            self.push_row(HistoryItem::FinalTable(Box::new(o)));
        }
        let more = u64::try_from(outcomes.len()).unwrap_or(u64::MAX) + loops_dropped;
        if more > 0 {
            self.push_row(HistoryItem::MoreLoops(more));
        }
        for (s, d) in std::mem::take(&mut self.held) {
            if s != step {
                self.held.push((s, d));
            } else if self.history.len() < MAX_PENDING {
                self.history.push_back(HistoryItem::Diag(d));
            } else {
                self.diags_dropped += 1;
            }
        }
        if let Some(fold) = self.folds.remove(&step) {
            self.push_folded(&fold);
        }
        if self.running.as_ref().is_some_and(|r| r.step == step) {
            self.running = None;
            self.spans.clear();
            self.open_phases.clear();
        }
        self.status.step = step;
        self.status.command = status_command;
        self.status.elapsed_ms = elapsed_ms;
        self.status.values = summary;
    }

    fn summary_of(&self, st: &StepState) -> Vec<(String, f64)> {
        self.meta.get(&st.command).map_or_else(Vec::new, |m| {
            m.summary
                .iter()
                .filter_map(|n| {
                    st.metrics
                        .get(n)
                        .map(|v| (stage_metric(&st.command, n), *v))
                })
                .collect()
        })
    }

    fn refresh_status(&mut self, t_ms: u64) {
        let Some((step, st)) = &self.cur else { return };
        let values = self.summary_of(st);
        self.status.step.clone_from(step);
        self.status.command.clone_from(&st.command);
        self.status.elapsed_ms = st.began_ms.map(|b| t_ms.saturating_sub(b));
        self.status.values = values;
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::manual_assert_eq,
    reason = "test code"
)]
mod tests {
    use super::*;
    use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use craft_api::diag::{API0001, API0005};
    use craft_api::event::{Metric, TaskKey};
    use craft_kernel::Ctx;
    use schemars::JsonSchema;
    use serde::Deserialize;

    #[derive(Deserialize, JsonSchema)]
    struct NoParams {}

    struct Cmd;

    impl Command<Ctx> for Cmd {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "t.cmd",
                "A test command.",
                CommandKind::Mutation,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
            .with_phases(&["init", "solve", "write"])
            .with_optional_phases(&["extra"])
            .with_summary(&["hpwl", "overflow"])
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    fn view() -> View {
        let mut reg = Registry::new();
        reg.add(Box::new(Cmd));
        View::new(&reg)
    }

    fn begin(step: &str) -> Event {
        Event {
            step: step.into(),
            body: EventBody::StepBegin {
                command: "t.cmd".into(),
                pipeline: None,
            },
        }
    }

    fn end(step: &str) -> Event {
        Event {
            step: step.into(),
            body: EventBody::StepEnd {
                status: StepStatus::Ok,
                backends: BTreeMap::new(),
            },
        }
    }

    fn diag(step: &str, d: Diagnostic) -> Event {
        Event {
            step: step.into(),
            body: EventBody::Diagnostic {
                task: Some(TaskKey(1)),
                seq: 0,
                diagnostic: Box::new(d),
            },
        }
    }

    fn lbegin(step: &str) -> StreamEvent {
        StreamEvent::StepBegin {
            step: step.into(),
            command: "t.cmd".into(),
        }
    }

    fn metric(step: &str, iter: Option<u32>, name: &str, value: f64) -> StreamEvent {
        StreamEvent::Metric(Metric {
            step: step.into(),
            seq: 0,
            iter,
            name: name.into(),
            value,
        })
    }

    /// A stable id for a phase path, so a test can open and close it by name.
    fn pid(path: &[&str]) -> u64 {
        path.iter().fold(7, |h, p| {
            p.bytes().fold(h.wrapping_mul(31).wrapping_add(1), |h, b| {
                h.wrapping_mul(131).wrapping_add(u64::from(b))
            })
        })
    }

    /// The open or close of the phase `path`; its parent is the phase one level up.
    fn phase(step: &str, path: &[&str], begin: bool) -> StreamEvent {
        let id = pid(path);
        if begin {
            StreamEvent::Open {
                step: step.into(),
                id,
                parent: (path.len() > 1).then(|| pid(&path[..path.len() - 1])),
                span: SpanKind::Phase {
                    name: (*path.last().unwrap()).into(),
                    unit: String::new(),
                    total: 0,
                },
            }
        } else {
            StreamEvent::Close {
                step: step.into(),
                id,
            }
        }
    }

    fn phase_unit(step: &str, id: u64, unit: &str) -> StreamEvent {
        StreamEvent::Open {
            step: step.into(),
            id,
            parent: None,
            span: SpanKind::Phase {
                name: "p".into(),
                unit: unit.into(),
                total: 0,
            },
        }
    }

    fn unit(step: &str, id: u64, parent: Option<u64>, key: &str) -> StreamEvent {
        StreamEvent::Open {
            step: step.into(),
            id,
            parent,
            span: SpanKind::Unit { key: key.into() },
        }
    }

    fn close(step: &str, id: u64) -> StreamEvent {
        StreamEvent::Close {
            step: step.into(),
            id,
        }
    }

    fn keys(v: &View) -> Vec<(Vec<String>, Vec<String>, u64)> {
        v.running()
            .unwrap()
            .units
            .iter()
            .map(|u| (u.path.clone(), u.keys.clone(), u.more))
            .collect()
    }

    #[test]
    fn running_units_are_the_open_unit_spans() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&phase("s1", &["init"], true), 1);
        let init = pid(&["init"]);
        for (id, k) in [(100, "a"), (101, "b"), (102, "c")] {
            v.live(&unit("s1", id, Some(init), k), 2);
        }
        let ks = |v: &View| keys(v)[0].1.clone();
        assert_eq!(ks(&v), ["a", "b", "c"]);
        v.live(&close("s1", 101), 3);
        assert_eq!(
            keys(&v),
            [(
                vec!["init".to_owned()],
                vec!["a".to_owned(), "c".to_owned()],
                0
            )]
        );
        v.live(&close("s1", 100), 4);
        v.live(&close("s1", 102), 4);
        assert_eq!(keys(&v).len(), 0, "no unit open, no row");
    }

    #[test]
    fn running_units_keep_max_running_keys_and_count_the_rest() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&phase("s1", &["init"], true), 1);
        let init = pid(&["init"]);
        for i in 0..(MAX_RUNNING as u64 + 5) {
            v.live(&unit("s1", 1000 + i, Some(init), &format!("k{i}")), 2);
        }
        let k = keys(&v);
        assert_eq!(k[0].1.len(), MAX_RUNNING);
        assert_eq!(k[0].2, 5);
        // A counted unit closes: the count goes down, the keys stay.
        v.live(&close("s1", 1000 + MAX_RUNNING as u64 + 2), 3);
        let k = keys(&v);
        assert_eq!((k[0].1.len(), k[0].2), (MAX_RUNNING, 4));
        // A kept unit closes: its key goes.
        v.live(&close("s1", 1000), 3);
        let k = keys(&v);
        assert_eq!((k[0].1.len(), k[0].2), (MAX_RUNNING - 1, 4));
        assert!(!k[0].1.contains(&"k0".to_owned()));
    }

    #[test]
    fn a_closed_phase_drops_its_units_and_open_spans_are_bounded() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&phase("s1", &["init"], true), 1);
        v.live(&unit("s1", 100, Some(pid(&["init"])), "a"), 2);
        v.live(&phase("s1", &["init"], false), 3);
        assert_eq!(keys(&v).len(), 0);
        v.live(&close("s1", 100), 4);
        for i in 0..(MAX_OPEN_SPANS as u64 + 50) {
            v.live(&unit("s1", 10_000 + i, None, "u"), 5);
        }
        assert!(v.open_spans() <= MAX_OPEN_SPANS);
    }

    #[test]
    fn a_unit_close_after_its_phase_close_leaves_the_root_row_alone() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&unit("s1", 50, None, "a"), 1);
        v.live(&unit("s1", 51, None, "x"), 1);
        v.live(&phase("s1", &["init"], true), 2);
        v.live(&unit("s1", 100, Some(pid(&["init"])), "a"), 3);
        v.live(&phase("s1", &["init"], false), 4);
        v.live(&close("s1", 100), 5);
        assert_eq!(
            keys(&v),
            [(
                Vec::<String>::new(),
                vec!["a".to_owned(), "x".to_owned()],
                0
            )]
        );
    }

    #[test]
    fn a_close_without_an_open_is_a_no_op() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&unit("s1", 50, None, "a"), 1);
        v.live(&close("s1", 999), 2);
        assert_eq!(keys(&v), [(Vec::<String>::new(), vec!["a".to_owned()], 0)]);
    }

    #[test]
    fn a_unit_with_an_unseen_parent_is_not_listed() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&unit("s1", 100, Some(4242), "a"), 1);
        assert_eq!(keys(&v).len(), 0);
        assert_eq!(v.open_spans(), 0, "it is not followed either");
        v.live(&close("s1", 100), 2);
        assert_eq!(keys(&v).len(), 0);
    }

    #[test]
    fn a_duplicate_id_replaces_the_old_span() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&unit("s1", 7, None, "a"), 1);
        v.live(&unit("s1", 7, None, "b"), 2);
        assert_eq!(keys(&v), [(Vec::<String>::new(), vec!["b".to_owned()], 0)]);
        v.live(&close("s1", 7), 3);
        assert_eq!(keys(&v).len(), 0, "nothing leaks");
    }

    #[test]
    fn a_count_belongs_to_the_innermost_open_phase() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&phase_unit("s1", 9, "modules"), 1);
        v.live(&phase_unit("s1", 10, "nets"), 2);
        v.live(
            &StreamEvent::Count {
                span: None,
                step: "s1".into(),
                done: 1,
                total: 2,
            },
            3,
        );
        assert_eq!(v.running().unwrap().progress.as_ref().unwrap().unit, "nets");
        v.live(&close("s1", 10), 4);
        v.live(
            &StreamEvent::Count {
                span: None,
                step: "s1".into(),
                done: 1,
                total: 2,
            },
            5,
        );
        assert_eq!(
            v.running().unwrap().progress.as_ref().unwrap().unit,
            "modules",
            "the phase that is still open"
        );
    }

    #[test]
    fn units_of_another_step_are_ignored() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&unit("other", 5, None, "a"), 1);
        assert_eq!(keys(&v).len(), 0);
    }

    #[test]
    fn a_phase_opens_under_its_parent_by_id() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&phase("s1", &["solve"], true), 1);
        v.live(&phase("s1", &["solve", "cg"], true), 2);
        let paths: Vec<String> = v
            .running()
            .unwrap()
            .phases
            .iter()
            .map(|p| p.path.join("/"))
            .collect();
        assert!(paths.contains(&"solve/cg".to_owned()), "{paths:?}");
    }

    #[test]
    fn rows_stops_and_work_do_not_change_the_view() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        let before = v.running().cloned();
        v.live(
            &StreamEvent::Row {
                step: "s1".into(),
                kind: "k".into(),
                iter: 0,
                limit: None,
                target: None,
                values: vec![1.0],
                depth: 0,
            },
            1,
        );
        v.live(
            &StreamEvent::Stop {
                step: "s1".into(),
                kind: "k".into(),
                code: "done".into(),
                depth: 0,
            },
            1,
        );
        v.live(
            &StreamEvent::Work {
                step: "s1".into(),
                done: 1,
                total: 2,
            },
            1,
        );
        assert_eq!(v.running().cloned(), before);
    }

    #[test]
    fn step_collapses_into_result_line_on_end() {
        let mut v = view();
        v.live(&lbegin("s1"), 100);
        assert_eq!(v.running().unwrap().step, "s1");
        assert!(v.take_history().is_empty(), "a running step is not history");
        v.record(&end("s1"), 1600);
        assert!(v.running().is_none());
        let h = v.take_history();
        assert_eq!(
            h,
            [HistoryItem::StepResult {
                step: "s1".into(),
                command: "t.cmd".into(),
                status: StepStatus::Ok,
                elapsed_ms: Some(1500),
                summary: vec![],
                outcome: None,
            }]
        );
        assert!(v.take_history().is_empty(), "history is taken once");
    }

    #[test]
    fn summary_uses_the_commands_summary_metrics() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&metric("s1", Some(0), "other", 9.0), 1);
        v.live(&metric("s1", None, "overflow", 0.5), 2);
        v.live(&metric("s1", Some(0), "hpwl", 10.0), 3);
        v.record(&end("s1"), 10);
        let HistoryItem::StepResult { summary, .. } = &v.take_history()[0] else {
            panic!("no result");
        };
        // The order of the meta, not of arrival; `other` is not listed.
        assert_eq!(
            summary,
            &[("hpwl".to_owned(), 10.0), ("overflow".to_owned(), 0.5)]
        );
    }

    #[test]
    fn a_metric_of_a_stage_loses_its_namespace_and_the_others_keep_theirs() {
        assert_eq!(stage_metric("synthesize", "synth.lower.flops"), "flops");
        assert_eq!(stage_metric("synthesize", "synth.map.area_um2"), "area_um2");
        assert_eq!(
            stage_metric("place.global", "place.global.hpwl"),
            "place.global.hpwl"
        );
        assert_eq!(
            stage_metric("place.legalize", "place.lg.disp.max"),
            "place.lg.disp.max"
        );
        assert_eq!(stage_metric("t.cmd", "hpwl"), "hpwl");
    }

    #[test]
    fn status_shows_newest_summary_values() {
        let mut v = view();
        v.plan(3);
        v.live(&lbegin("s1"), 0);
        v.live(&metric("s1", Some(0), "hpwl", 10.0), 5);
        v.live(&metric("s1", Some(1), "hpwl", 7.0), 9);
        let s = v.status();
        assert_eq!((s.k, s.n), (1, 3));
        assert_eq!(s.step, "s1");
        assert_eq!(s.elapsed_ms, Some(9));
        assert_eq!(s.values, [("hpwl".to_owned(), 7.0)]);
        assert_eq!(s.command, "t.cmd");
        v.record(&end("s1"), 20);
        assert_eq!(v.status().values, [("hpwl".to_owned(), 7.0)], "last step");
        assert_eq!(
            v.status().command,
            "t.cmd",
            "the command stays after the end"
        );
        assert_eq!(v.status().elapsed_ms, Some(20));
    }

    #[test]
    fn untimed_record_has_no_elapsed_time() {
        let mut v = view();
        v.record_untimed(&begin("s1"), 500);
        assert_eq!(v.running().unwrap().began_ms, 500, "placed on the screen");
        assert_eq!(v.status().elapsed_ms, None);
        v.record_untimed(&end("s1"), 900);
        assert!(matches!(
            v.take_history().as_slice(),
            [HistoryItem::StepResult {
                elapsed_ms: None,
                ..
            }]
        ));
        assert_eq!(v.status().elapsed_ms, None, "not a false zero");
    }

    #[test]
    fn record_only_input_still_builds_results() {
        let mut v = view();
        v.record(&begin("s1"), 0);
        assert_eq!(v.running().unwrap().command, "t.cmd");
        v.record(&end("s1"), 40);
        v.record(&end("s2"), 50);
        let h = v.take_history();
        assert_eq!(h.len(), 2);
        assert!(matches!(
            &h[0],
            HistoryItem::StepResult {
                elapsed_ms: Some(40),
                ..
            }
        ));
        assert!(matches!(
            &h[1],
            HistoryItem::StepResult { step, elapsed_ms: None, .. } if step == "s2"
        ));
        assert_eq!(v.status().k, 2);
    }

    #[test]
    fn diagnostics_are_printed_once() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.record(&begin("s1"), 0);
        v.record(&diag("s1", Diagnostic::new(API0001, "bad")), 1);
        v.record(&end("s1"), 2);
        let h = v.take_history();
        let diags: Vec<_> = h
            .iter()
            .filter_map(|i| match i {
                HistoryItem::Diag(d) => Some(d.message.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(diags, ["bad"]);
        assert!(matches!(h[0], HistoryItem::StepResult { .. }));
        assert_eq!((v.status().errors, v.status().warnings), (1, 0));
        assert_eq!(v.take_history().len(), 0);
    }

    #[test]
    fn thousands_of_diagnostics_are_capped_but_counted() {
        let mut v = view();
        v.record(&begin("s1"), 0);
        let n = MAX_PENDING + 2_000;
        for i in 0..n {
            // distinct kinds, so none folds
            let d = Diagnostic::new(API0005, format!("m{i}"))
                .with_payload(serde_json::json!({ "slang": format!("k{i}") }));
            v.record(&diag("s1", d), 1);
        }
        v.record(&end("s1"), 2);
        let h = v.take_history();
        assert!(h.len() <= MAX_PENDING, "history is bounded: {}", h.len());
        assert_eq!(v.status().warnings, n as u64);
        assert_eq!(v.diags_dropped() + h.len() as u64 - 1, n as u64);
        assert!(
            matches!(h[0], HistoryItem::StepResult { .. }),
            "the result survives"
        );
        assert!(v.running().is_none());
    }

    #[test]
    fn an_optional_phase_is_never_pending_and_shows_once_opened() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        let rows = |v: &View| -> Vec<(String, PhaseState)> {
            v.running()
                .unwrap()
                .phases
                .iter()
                .map(|p| (p.path.join("/"), p.state))
                .collect()
        };
        assert!(rows(&v).iter().all(|(n, _)| n != "extra"), "{:?}", rows(&v));
        v.live(&phase("s1", &["init"], true), 5);
        v.live(&phase("s1", &["init"], false), 6);
        v.live(&phase("s1", &["extra"], true), 7);
        let n = rows(&v);
        assert_eq!(n[1], ("extra".to_owned(), PhaseState::Running), "{n:?}");
        assert_eq!(n[2].1, PhaseState::Pending, "solve stays after it: {n:?}");
        v.live(&phase("s1", &["extra"], false), 9);
        assert_eq!(rows(&v)[1].1, PhaseState::Done);
    }

    #[test]
    fn phase_tree_lists_pending_phases_from_meta() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        let names = |v: &View| -> Vec<(String, PhaseState)> {
            v.running()
                .unwrap()
                .phases
                .iter()
                .map(|p| (p.path.join("/"), p.state))
                .collect()
        };
        assert_eq!(
            names(&v),
            [
                ("init".to_owned(), PhaseState::Pending),
                ("solve".to_owned(), PhaseState::Pending),
                ("write".to_owned(), PhaseState::Pending),
            ]
        );
        v.live(&phase("s1", &["init"], true), 10);
        v.live(&phase("s1", &["init"], false), 30);
        v.live(&phase("s1", &["solve"], true), 30);
        v.live(&phase("s1", &["solve", "cg"], true), 31);
        let n = names(&v);
        assert_eq!(n[0].1, PhaseState::Done);
        assert_eq!(v.running().unwrap().phases[0].elapsed_ms, Some(20));
        assert_eq!(n[1], ("solve".to_owned(), PhaseState::Running));
        assert_eq!(
            n[2],
            ("solve/cg".to_owned(), PhaseState::Running),
            "child follows parent"
        );
        assert_eq!(n[3], ("write".to_owned(), PhaseState::Pending));
    }

    #[test]
    fn late_live_events_do_not_restart_an_ended_step() {
        let mut v = view();
        v.record(&begin("s1"), 0);
        v.record(&end("s1"), 10);
        v.take_history();
        v.live(&lbegin("s1"), 20);
        v.live(&phase("s1", &["init"], true), 21);
        v.live(&metric("s1", Some(0), "hpwl", 99.0), 22);
        assert!(v.running().is_none(), "an ended step stays ended");
        assert_eq!(v.status().k, 1, "counted once");
        assert!(v.status().values.is_empty(), "no late metric after the end");
        assert_eq!(v.status().elapsed_ms, Some(10));
        v.record(&end("s1"), 30);
        assert!(v.take_history().is_empty(), "no second result");
    }

    #[test]
    fn metric_names_are_capped() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        for i in 0..(MAX_METRICS + 500) {
            v.live(&metric("s1", Some(0), &format!("n{i}"), 1.0), 1);
        }
        // A listed summary metric is accepted after the cap.
        v.live(&metric("s1", None, "hpwl", 5.0), 2);
        assert_eq!(v.status().values, [("hpwl".to_owned(), 5.0)]);
    }

    #[test]
    fn full_history_keeps_the_newest_rows_and_counts_the_rest() {
        let mut v = view();
        for i in 0..(MAX_PENDING + 7) {
            v.typed(&format!("l{i}"));
        }
        v.record(&begin("s1"), 0);
        v.record(&end("s1"), 1);
        assert_eq!(v.rows_dropped(), 8);
        let h = v.take_history();
        assert_eq!(h.len(), MAX_PENDING);
        assert!(
            matches!(h.last(), Some(HistoryItem::StepResult { .. })),
            "the result is kept"
        );
        assert!(matches!(&h[0], HistoryItem::Typed(t) if t == "l8"));
    }

    #[test]
    fn phases_past_the_cap_are_counted_and_depth_is_cut() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        for i in 0..(MAX_PHASES + 5) {
            v.live(&phase("s1", &[&format!("p{i}")], true), 1);
        }
        let r = v.running().unwrap();
        assert_eq!(r.phases.len(), MAX_PHASES);
        assert_eq!(
            r.phases_dropped, 8,
            "three listed phases exist, five more dropped"
        );
        let deep: Vec<&str> = vec!["d"; 30];
        for n in 1..=deep.len() {
            v.live(&phase("s1", &deep[..n], true), 2);
        }
        assert!(
            v.running()
                .unwrap()
                .phases
                .iter()
                .all(|p| p.path.len() <= MAX_PHASE_DEPTH)
        );
    }

    #[test]
    fn flush_held_moves_diagnostics_of_an_unfinished_step() {
        let mut v = view();
        v.record(&begin("s1"), 0);
        v.record(&diag("s1", Diagnostic::new(API0001, "stuck")), 1);
        assert!(v.take_history().is_empty(), "held until the step ends");
        v.flush_held();
        let h = v.take_history();
        assert!(matches!(&h[..], [HistoryItem::Diag(d)] if d.message == "stuck"));
        v.flush_held();
        assert!(v.take_history().is_empty(), "flushed once");
    }

    #[test]
    fn work_and_typed_and_header() {
        let mut v = view();
        v.header("b1", "run", 4);
        v.typed(&"x".repeat(1000));
        v.live(&lbegin("s1"), 0);
        let progress = |step: &str, done, total| StreamEvent::Count {
            span: None,
            step: step.to_owned(),
            done,
            total,
        };
        v.live(&phase_unit("s1", 9, "modules"), 1);
        v.live(&progress("s1", 3, 9), 2);
        v.live(&progress("other", 1, 1), 2);
        assert_eq!(
            v.running().unwrap().progress,
            Some(NamedProgress {
                unit: "modules".to_owned(),
                done: 3,
                total: 9
            })
        );
        v.live(&progress("s1", 20, 9), 3);
        assert_eq!(v.running().unwrap().progress.as_ref().unwrap().done, 9);
        v.live(&progress("s1", 1, 0), 3);
        assert_eq!(v.running().unwrap().progress.as_ref().unwrap().total, 9);
        v.live(&close("s1", 9), 4);
        assert_eq!(v.running().unwrap().progress, None, "a phase end clears it");
        let h = v.take_history();
        assert!(matches!(&h[0], HistoryItem::Header { threads: 4, .. }));
        assert!(matches!(&h[1], HistoryItem::Typed(t) if t.chars().count() == MAX_TEXT + 3));
    }

    const WNS: craft_api::progress::Field = craft_api::progress::Field {
        name: "wns",
        label: "WNS",
        unit: "ps",
        shown_unit: "ps",
        scale: 1.0,
        good: craft_api::progress::Good::Up,
        bad_if_below: Some(0.0),
        bad_if_above: None,
        decimals: 1,
        change: craft_api::progress::Change::Absolute,
        group: None,
        final_table: true,
        sci: false,
    };
    const STOPS: [craft_api::progress::Stop; 1] = [craft_api::progress::Stop {
        code: "met",
        text: "met",
        class: craft_api::progress::StopClass::Reached,
    }];
    const fn kind(name: &'static str) -> Kind {
        Kind {
            name,
            fields: &[WNS],
            headline: &["wns"],
            cadence: craft_api::progress::Cadence {
                every: 1,
                headline_change: None,
            },
            stops: &STOPS,
            detail: craft_api::progress::Detail::None,
            target: None,
        }
    }
    static OUTER: Kind = kind("test.outer");
    static INNER: Kind = kind("test.inner");

    fn lrow(kind: &str, iter: u32, v: f64) -> StreamEvent {
        StreamEvent::Row {
            step: "s1".into(),
            kind: kind.into(),
            iter,
            limit: Some(9),
            target: None,
            values: vec![v],
            depth: 0,
        }
    }

    fn lstop(kind: &str, code: &str) -> StreamEvent {
        StreamEvent::Stop {
            step: "s1".into(),
            kind: kind.into(),
            code: code.into(),
            depth: 0,
        }
    }

    fn frame(v: &View) -> Option<(&'static str, usize)> {
        v.running()
            .unwrap()
            .loops
            .frame()
            .map(|l| (l.kind.name, l.newest.len()))
    }

    #[test]
    fn a_count_names_its_phase() {
        let mut v = view();
        v.live(&lbegin("s1"), 0);
        v.live(&phase_unit("s1", 9, "modules"), 1);
        v.live(&phase_unit("s1", 10, "nets"), 2);
        let count = |span| StreamEvent::Count {
            step: "s1".into(),
            span,
            done: 1,
            total: 2,
        };
        v.live(&count(Some(9)), 3);
        assert_eq!(
            v.running().unwrap().progress.as_ref().unwrap().unit,
            "modules",
            "the named phase, not the innermost"
        );
        v.live(&count(Some(10)), 4);
        assert_eq!(v.running().unwrap().progress.as_ref().unwrap().unit, "nets");
        v.live(&count(None), 5);
        assert_eq!(
            v.running().unwrap().progress.as_ref().unwrap().unit,
            "nets",
            "no span: the innermost open phase"
        );
    }

    #[test]
    fn the_inner_open_loop_owns_the_frame() {
        let mut v = view().with_kinds(&[&OUTER, &INNER]);
        v.live(&lbegin("s1"), 0);
        assert_eq!(frame(&v), None);
        v.live(&lrow("test.outer", 0, 1.0), 1);
        v.live(&lrow("test.inner", 0, 2.0), 2);
        v.live(&lrow("test.inner", 1, 3.0), 3);
        assert_eq!(frame(&v), Some(("test.inner", 2)));
        v.live(&lstop("test.inner", "met"), 4);
        assert_eq!(frame(&v), Some(("test.outer", 1)), "back to the outer loop");
        let l = &v.running().unwrap().loops;
        assert_eq!(
            l.all()[1].stop,
            Some(crate::loopview::StopReason::Known(&STOPS[0]))
        );
        assert_eq!(l.all()[1].limit, Some(9));
    }

    #[test]
    fn an_unknown_kind_is_ignored() {
        let mut v = view().with_kinds(&[&OUTER]);
        v.live(&lbegin("s1"), 0);
        v.live(&lrow("test.nobody", 0, 1.0), 1);
        v.live(&lstop("test.nobody", "met"), 1);
        v.live(&lstop("test.outer", "met"), 1);
        v.live(
            &StreamEvent::Detail {
                step: "s1".into(),
                kind: "test.nobody".into(),
                iter: 0,
                labels: Vec::new(),
                values: vec![1.0],
            },
            1,
        );
        assert_eq!(v.running().unwrap().loops.all().len(), 0);
        let mut plain = view();
        plain.live(&lbegin("s1"), 0);
        plain.live(&lrow("test.outer", 0, 1.0), 1);
        assert!(
            plain.running().unwrap().loops.all().is_empty(),
            "not given to the view"
        );
    }

    #[test]
    fn an_unknown_stop_code_closes_the_loop() {
        let mut v = view().with_kinds(&[&OUTER, &INNER]);
        v.live(&lbegin("s1"), 0);
        v.live(&lrow("test.outer", 0, 1.0), 1);
        v.live(&lrow("test.inner", 0, 2.0), 2);
        v.live(&lstop("test.inner", &"n".repeat(50)), 3);
        assert_eq!(
            frame(&v),
            Some(("test.outer", 1)),
            "the outer owns the frame"
        );
        let l = &v.running().unwrap().loops;
        assert_eq!(
            l.all()[1].stop,
            Some(crate::loopview::StopReason::Unknown("n".repeat(32)))
        );
        v.live(&lstop("test.inner", "met"), 4);
        assert_eq!(
            v.running().unwrap().loops.all().len(),
            2,
            "no open loop: ignored"
        );
    }

    #[test]
    fn a_loop_keeps_the_newest_detail_and_a_new_step_clears_the_loops() {
        let mut v = view().with_kinds(&[&OUTER]);
        v.live(&lbegin("s1"), 0);
        v.live(&lrow("test.outer", 0, 1.0), 1);
        for i in 0..3 {
            v.live(
                &StreamEvent::Detail {
                    step: "s1".into(),
                    kind: "test.outer".into(),
                    iter: i,
                    labels: vec![format!("l{i}"), "m".into()],
                    values: vec![f64::from(i)],
                },
                2,
            );
        }
        let d = v.running().unwrap().loops.frame().unwrap().detail.clone();
        let d = d.unwrap();
        assert_eq!(
            (d.iter, d.labels, d.values),
            (2, vec!["l2".to_owned(), "m".to_owned()], vec![2.0])
        );
        v.live(&StreamEvent::StepEnd { step: "s1".into() }, 3);
        v.record(&end("s1"), 3);
        v.live(&lbegin("s2"), 4);
        assert_eq!(v.running().unwrap().loops.all().len(), 0);
    }

    #[test]
    fn the_threads_come_from_the_header() {
        let mut v = view();
        assert_eq!(v.threads(), None, "siliconcraft watch has no header");
        v.header("b", "dir", 6);
        assert_eq!(v.threads(), Some(6));
    }

    #[test]
    fn the_end_of_a_loop_uses_the_rows_of_the_record_not_those_of_the_live_view() {
        use crate::endview::End;
        static KIND: Kind = Kind {
            cadence: craft_api::progress::Cadence {
                every: 100,
                headline_change: None,
            },
            ..kind("test.rec")
        };
        let mut v = view().with_kinds(&[&KIND]);
        v.record(&begin("s1"), 0);
        for i in 1..=300 {
            // The live view sees the same rows, only the newest window of them.
            v.live(&lrow("test.rec", i, f64::from(i)), 0);
            v.record(
                &Event {
                    step: "s1".into(),
                    body: EventBody::Row {
                        kind: "test.rec".into(),
                        iter: i,
                        limit: None,
                        target: None,
                        values: vec![f64::from(i)],
                        depth: 0,
                    },
                },
                0,
            );
        }
        v.record(
            &Event {
                step: "s1".into(),
                body: EventBody::Stop {
                    kind: "test.rec".into(),
                    code: "met".into(),
                    depth: 0,
                },
            },
            0,
        );
        v.record(&end("s1"), 0);
        let h = v.take_history();
        let [
            HistoryItem::StepResult { outcome, .. },
            HistoryItem::FinalTable(table),
        ] = &h[..]
        else {
            panic!("{h:?}");
        };
        assert_eq!(outcome.as_deref(), Some(&**table));
        assert_eq!(
            table.total, 300,
            "all rows, not the window of the live view"
        );
        assert_eq!(table.first.iter, 1);
        assert_eq!(table.last.iter, 300);
        let iters: Vec<u32> = table.rows.iter().map(|r| r.iter).collect();
        assert_eq!(iters, [1, 100, 200, 300]);
        assert!(matches!(&table.end, End::Stop(_)));
    }

    #[test]
    fn rows_of_an_unknown_kind_or_of_the_wrong_length_leave_no_table() {
        let mut v = view().with_kinds(&[&OUTER]);
        v.record(&begin("s1"), 0);
        let row = |kind: &str, values: Vec<f64>| Event {
            step: "s1".into(),
            body: EventBody::Row {
                kind: kind.into(),
                iter: 1,
                limit: None,
                target: None,
                values,
                depth: 0,
            },
        };
        v.record(&row("nope", vec![1.0]), 0);
        v.record(&row("test.outer", vec![1.0, 2.0]), 0);
        v.record(&end("s1"), 0);
        let h = v.take_history();
        assert!(
            matches!(&h[..], [HistoryItem::StepResult { outcome: None, .. }]),
            "{h:?}"
        );
    }

    fn rec_row(kind: &str, iter: u32, depth: u8) -> Event {
        Event {
            step: "s1".into(),
            body: EventBody::Row {
                kind: kind.into(),
                iter,
                limit: None,
                target: None,
                values: vec![f64::from(iter)],
                depth,
            },
        }
    }

    fn rec_stop(kind: &str, depth: u8) -> Event {
        Event {
            step: "s1".into(),
            body: EventBody::Stop {
                kind: kind.into(),
                code: "met".into(),
                depth,
            },
        }
    }

    fn end_with(step: &str, status: StepStatus) -> Event {
        Event {
            step: step.into(),
            body: EventBody::StepEnd {
                status,
                backends: BTreeMap::new(),
            },
        }
    }

    /// The loops of three outer iterations that each run an inner loop, in the order of the
    /// record: the first inner loop (it ends before the outer loop has a row, so its depth is
    /// 0), the outer loop, the second and the third inner loop (depth 1).
    fn three_outer_iterations(stop_outer: bool) -> Vec<Event> {
        let mut ev = vec![
            rec_row("test.inner", 1, 0),
            rec_row("test.inner", 2, 0),
            rec_stop("test.inner", 0),
            rec_row("test.outer", 1, 0),
            rec_row("test.outer", 2, 0),
            rec_row("test.outer", 3, 0),
        ];
        if stop_outer {
            ev.push(rec_stop("test.outer", 0));
        }
        for _ in 0..2 {
            ev.extend([
                rec_row("test.inner", 1, 1),
                rec_row("test.inner", 2, 1),
                rec_stop("test.inner", 1),
            ]);
        }
        ev
    }

    #[test]
    fn the_result_line_names_the_outer_loop_and_only_its_table_is_printed() {
        let mut v = view().with_kinds(&[&OUTER, &INNER]);
        v.record(&begin("s1"), 0);
        for e in three_outer_iterations(true) {
            v.record(&e, 0);
        }
        v.record(&end("s1"), 0);
        let h = v.take_history();
        let [
            HistoryItem::StepResult { outcome, .. },
            HistoryItem::FinalTable(table),
            HistoryItem::MoreLoops(more),
        ] = &h[..]
        else {
            panic!("{h:?}");
        };
        let o = outcome.as_ref().unwrap();
        assert_eq!(o.kind.name, "test.outer");
        assert_eq!(table.kind.name, "test.outer");
        assert_eq!(o.total, 3, "the rows of the outer loop");
        assert_eq!(*more, 3, "the three inner loops");
        assert_eq!(
            crate::plain::history_text(&h[2], false),
            ["    3 more loops in the run record"]
        );
    }

    #[test]
    fn one_other_loop_is_a_singular_note() {
        let mut v = view().with_kinds(&[&OUTER, &INNER]);
        v.record(&begin("s1"), 0);
        for e in [
            rec_row("test.inner", 1, 0),
            rec_stop("test.inner", 0),
            rec_row("test.outer", 1, 0),
            rec_stop("test.outer", 0),
        ] {
            v.record(&e, 0);
        }
        v.record(&end("s1"), 0);
        let h = v.take_history();
        assert_eq!(
            crate::plain::history_text(h.last().unwrap(), false),
            ["    1 more loop in the run record"]
        );
    }

    #[test]
    fn a_step_cancelled_inside_the_outer_loop_shows_the_outer_figures_and_cancelled() {
        let mut v = view().with_kinds(&[&OUTER, &INNER]);
        v.record(&begin("s1"), 0);
        v.record(
            &diag(
                "s1",
                Diagnostic::new(craft_kernel::codes::CANCELLED, "cancelled"),
            ),
            0,
        );
        // The outer loop has rows and no stop; the inner loops stopped.
        for e in three_outer_iterations(false) {
            v.record(&e, 0);
        }
        v.record(&end_with("s1", StepStatus::Failed), 0);
        let h = v.take_history();
        let Some(HistoryItem::StepResult { outcome, .. }) = h.first() else {
            panic!("{h:?}");
        };
        let o = outcome.as_ref().unwrap();
        assert_eq!(o.kind.name, "test.outer");
        assert_eq!(o.end, crate::endview::End::Cancelled);
        let segs = crate::endview::result_segs("s1", "t.cmd", StepStatus::Failed, o);
        let text = crate::endview::segs_text(&segs);
        assert!(
            text.ends_with("3 iterations \u{b7} stopped: cancelled"),
            "{text}"
        );
        assert!(text.contains("WNS 1.0 \u{2192} 3.0 ps"), "{text}");
    }

    #[test]
    fn loops_beyond_the_bound_are_counted_in_a_note() {
        let mut v = view().with_kinds(&[&OUTER]);
        v.record(&begin("s1"), 0);
        for _ in 0..MAX_LOOPS + 2 {
            v.record(&rec_row("test.outer", 1, 0), 0);
            v.record(&rec_row("test.outer", 2, 0), 0);
            v.record(&rec_stop("test.outer", 0), 0);
        }
        v.record(&end("s1"), 0);
        let h = v.take_history();
        assert_eq!(h.len(), 3, "{h:?}");
        // The kept loops but the headline, and the two that were not kept.
        assert_eq!(
            crate::plain::history_text(h.last().unwrap(), false),
            [format!(
                "    {} more loops in the run record",
                MAX_LOOPS + 1
            )]
        );
    }

    #[test]
    fn no_note_when_every_loop_fits() {
        let mut v = view().with_kinds(&[&OUTER]);
        v.record(&begin("s1"), 0);
        v.record(&rec_row("test.outer", 1, 0), 0);
        v.record(&end("s1"), 0);
        assert_eq!(v.take_history().len(), 2);
    }
}
