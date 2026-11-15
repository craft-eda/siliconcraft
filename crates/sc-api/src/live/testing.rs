//! A test layer for the crates below `sc-app`: the phase paths a [`Live`](super::Live) handle
//! opens. `sc-app` has the full layer (`sc_app::stream::RunLayer`); this one sees phases only.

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
