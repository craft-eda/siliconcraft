//! The jobs of a served view: the computations a viewer server runs once per content id in the
//! background and keeps for the requests of the view. A job has a key (`timing`, or `drc:<scope>`
//! for the rule check of one scope), a build that makes its model from the snapshot, and a model
//! that the commands of the view read (`Env::provided`, by type: the timer model, and the rule check
//! of each scope by key).
//!
//! Nothing here reads a clock or starts a thread: the server owns the state machine around a job
//! (`sc-server::job`), the same for every key. A build is cancelled through its [`Job`].

use std::sync::Arc;

use craft_api::knob::KnobValues;
use craft_cmd_base::served::{BuildError, ServedModel};
use craft_db::Snapshot;
use craft_kernel::Job;

use crate::route::ScopeParam;

/// The key of a served job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JobKey {
    /// The timer of the view.
    Timing,
    /// The rule check of the view in one scope.
    Drc(ScopeParam),
    /// The demand and the capacity of the routing grid of the stored global route.
    RouteMap,
}

impl JobKey {
    /// Every key, in order: a view has one job of each.
    pub const ALL: [JobKey; 5] = [
        JobKey::Timing,
        JobKey::Drc(ScopeParam::Routed),
        JobKey::Drc(ScopeParam::Wiring),
        JobKey::Drc(ScopeParam::All),
        JobKey::RouteMap,
    ];

    /// The key as it is written in a route: `timing` or `drc:<scope>`.
    #[must_use]
    pub fn text(self) -> String {
        match self {
            JobKey::Timing => "timing".to_owned(),
            JobKey::Drc(s) => format!("drc:{}", s.name()),
            JobKey::RouteMap => "route".to_owned(),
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
            JobKey::RouteMap => "route map",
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
            JobKey::RouteMap => crate::route::map::build(snap, job, step)
                .map(|m| Arc::new(m) as Arc<dyn ServedModel>),
        }
    }
}
