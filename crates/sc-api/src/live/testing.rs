//! Test layers for the crates below `sc-app`: the phase paths a [`Live`](super::Live) handle
//! opens and the loop rows it emits. `sc-app` has the full layer (`sc_app::stream::RunLayer`).

use std::sync::{Arc, Mutex, PoisonError};

use tracing::span::{Attributes, Id};
use tracing::{Subscriber, field};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;

/// The phase paths (`induct/prune`) in the order they open.
#[derive(Clone, Default)]
pub struct PhaseLog(Arc<Mutex<Vec<String>>>);

/// The name of a phase span, kept on the span.
struct Name(String);

#[derive(Default)]
struct Pick(String);

impl field::Visit for Pick {
    fn record_str(&mut self, f: &field::Field, v: &str) {
        if f.name() == "name" {
            v.clone_into(&mut self.0);
        }
    }
    fn record_debug(&mut self, f: &field::Field, v: &dyn std::fmt::Debug) {
        if f.name() == "name" {
            self.0 = format!("{v:?}");
        }
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for PhaseLog {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let meta = attrs.metadata();
        if meta.target() != "sc::run" || meta.name() != "phase" {
            return;
        }
        let Some(span) = ctx.span(id) else { return };
        let mut pick = Pick::default();
        attrs.record(&mut pick);
        let mut names = vec![pick.0.clone()];
        for parent in span.scope().skip(1) {
            match parent.extensions().get::<Name>() {
                Some(n) => names.push(n.0.clone()),
                None => break,
            }
        }
        names.reverse();
        span.extensions_mut().insert(Name(pick.0));
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(names.join("/"));
    }
}

impl PhaseLog {
    /// Runs `f` with this layer as the subscriber of the calling thread and returns its
    /// result. Phases open at serial points, so the calling thread sees them all.
    pub fn record<T>(&self, f: impl FnOnce() -> T) -> T {
        let sub = tracing_subscriber::registry().with(self.clone());
        tracing::subscriber::with_default(sub, f)
    }

    /// The paths so far.
    #[must_use]
    pub fn paths(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// One row or stop of a loop, as a [`RowLog`] saw it.
#[derive(Debug, Clone, PartialEq)]
pub enum Logged {
    /// A row.
    Row {
        /// The iteration.
        iter: u64,
        /// The iteration limit, 0 for none.
        limit: u64,
        /// The target of the run, NaN for none.
        goal: f64,
        /// The values, one per field.
        values: Vec<f64>,
    },
    /// A stop, with its code.
    Stop(String),
    /// The detail of an iteration: the labels (empty when the kind has its own) and the values.
    Detail {
        /// The iteration.
        iter: u64,
        /// The labels.
        labels: Vec<String>,
        /// The values.
        values: Vec<f64>,
    },
}

/// The rows and stops of the loops a [`Live`](super::Live) handle sends, in order.
#[derive(Clone, Default)]
pub struct RowLog(Arc<Mutex<Vec<Logged>>>);

#[derive(Default)]
struct RowPick {
    iter: u64,
    limit: u64,
    n: usize,
    goal: f64,
    v: [f64; crate::progress::MAX_FIELDS],
    stop: Option<String>,
    labels: String,
}

impl field::Visit for RowPick {
    fn record_u64(&mut self, f: &field::Field, v: u64) {
        match f.name() {
            "iter" => self.iter = v,
            "limit" => self.limit = v,
            "n" => self.n = usize::try_from(v).unwrap_or(0),
            _ => {}
        }
    }
    fn record_f64(&mut self, f: &field::Field, v: f64) {
        if f.name() == "goal" {
            self.goal = v;
        } else if let Some(i) = f
            .name()
            .strip_prefix('v')
            .and_then(|i| i.parse::<usize>().ok())
            && let Some(slot) = self.v.get_mut(i)
        {
            *slot = v;
        }
    }
    fn record_str(&mut self, f: &field::Field, v: &str) {
        if f.name() == "stop" {
            self.stop = Some(v.to_owned());
        } else if f.name() == "labels" {
            v.clone_into(&mut self.labels);
        }
    }
    fn record_debug(&mut self, _: &field::Field, _: &dyn std::fmt::Debug) {}
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for RowLog {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let detail = event.metadata().target() == "sc::detail";
        if event.metadata().target() != "sc::row" && !detail {
            return;
        }
        let mut pick = RowPick::default();
        event.record(&mut pick);
        let values = pick.v[..pick.n.min(pick.v.len())].to_vec();
        let item = if detail {
            Logged::Detail {
                iter: pick.iter,
                labels: pick
                    .labels
                    .split(',')
                    .filter(|l| !l.is_empty())
                    .map(str::to_owned)
                    .collect(),
                values,
            }
        } else {
            match pick.stop {
                Some(code) => Logged::Stop(code),
                None => Logged::Row {
                    iter: pick.iter,
                    limit: pick.limit,
                    goal: pick.goal,
                    values,
                },
            }
        };
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(item);
    }
}

impl RowLog {
    /// Runs `f` with this layer as the subscriber of the calling thread and returns its
    /// result. Make the [`Live`](super::Live) handle inside `f`.
    pub fn record<T>(&self, f: impl FnOnce() -> T) -> T {
        let sub = tracing_subscriber::registry().with(self.clone());
        tracing::subscriber::with_default(sub, f)
    }

    /// The rows and stops so far.
    #[must_use]
    pub fn items(&self) -> Vec<Logged> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}
