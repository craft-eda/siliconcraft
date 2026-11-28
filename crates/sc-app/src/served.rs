//! The jobs of a served view: the computations a viewer server runs once per content id in the
//! background and keeps for the requests of the view. A job has a key (`timing`, or `drc:<scope>`
//! for the rule check of one scope), a build that makes its model from the snapshot, and a model
//! that the commands of the view read (`Env::provided`, by type: the timer model, and the rule check
//! of each scope by key).
//!
//! Nothing here reads a clock or starts a thread: the server owns the state machine around a job
//! (`sc-server::job`), the same for every key. A build is cancelled through its [`Job`].

use std::any::Any;
use std::sync::Arc;

use sc_api::diag::{Code, Diagnostic};
use sc_api::knob::KnobValues;
use sc_db::Snapshot;
use sc_kernel::Job;
use serde_json::{Map, Value};

use crate::route::ScopeParam;

/// Why a job has no model.
#[derive(Debug)]
pub enum BuildError {
    /// The design cannot give one: no library set, or no constraints for the timer.
    Unavailable(Diagnostic),
    /// The build failed.
    Failed(Diagnostic),
    /// The job was cancelled.
    Cancelled,
}

/// A model that a panic left unusable: its code and the line of the state.
#[derive(Debug, Clone)]
pub struct Lost {
    /// The code of the state.
    pub code: Code,
    /// The line of the state.
    pub line: &'static str,
}

/// The model of a finished job.
pub trait ServedModel: Send + Sync + 'static {
    /// The fields the `ready` state adds for this kind of job.
    fn ready_fields(&self) -> Map<String, Value>;
    /// Whether the model became unusable after it was built.
    fn lost(&self) -> Option<Lost> {
        None
    }
    /// The model as `Any`, for the host that holds it by its concrete type.
    fn into_any(self: Arc<Self>) -> Arc<dyn Any + Send + Sync>;
    /// Puts the model into the provided values of a command under its own type and `key` (the
    /// text of its [`JobKey`]): the commands of the view read it by that type.
    fn provide(self: Arc<Self>, key: &str, into: &mut sc_kernel::provided::Provided);
}

/// The key of a served job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JobKey {
    /// The timer of the view.
    Timing,
    /// The rule check of the view in one scope.
    Drc(ScopeParam),
}

impl JobKey {
    /// Every key, in order: a view has one job of each.
    pub const ALL: [JobKey; 4] = [
        JobKey::Timing,
        JobKey::Drc(ScopeParam::Routed),
        JobKey::Drc(ScopeParam::Wiring),
        JobKey::Drc(ScopeParam::All),
    ];

    /// The key as it is written in a route: `timing` or `drc:<scope>`.
    #[must_use]
    pub fn text(self) -> String {
        match self {
            JobKey::Timing => "timing".to_owned(),
            JobKey::Drc(s) => format!("drc:{}", s.name()),
        }
    }

    /// The key written as `text`, if it is one.
    #[must_use]
    pub fn parse(text: &str) -> Option<JobKey> {
        JobKey::ALL.into_iter().find(|k| k.text() == text)
    }

    /// What the job makes, for the lines of the state: `timer` or `rule check`.
    #[must_use]
    pub fn what(self) -> &'static str {
        match self {
            JobKey::Timing => "timer",
            JobKey::Drc(_) => "rule check",
        }
    }

    /// Builds the model of the job for `snap`. The timer is built with `knobs`; `step` is told
    /// the name of each phase before it starts.
    ///
    /// # Errors
    /// The [`BuildError`] of the build.
    pub fn build(
        self,
        snap: &Snapshot,
        knobs: &KnobValues,
        job: &Job,
        step: &dyn Fn(&str),
    ) -> Result<Arc<dyn ServedModel>, BuildError> {
        match self {
            JobKey::Timing => crate::served_timing::build(snap, knobs, job, step)
                .map(|m| Arc::new(m) as Arc<dyn ServedModel>),
            JobKey::Drc(scope) => crate::route::served::build(snap, scope, job, step)
                .map(|m| Arc::new(m) as Arc<dyn ServedModel>),
        }
    }
}
