//! Interface of a served view's background job models (`ServedModel`, `BuildError`, `Lost`).
//!
//! `JobKey`, its list and dispatch stay in `sc-app`; the command crates implement [`ServedModel`]
//! for their own models and read them from `Env::provided`.

use std::any::Any;
use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};
use serde_json::{Map, Value};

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
    /// text of its job key): the commands of the view read it by that type.
    fn provide(self: Arc<Self>, key: &str, into: &mut craft_kernel::provided::Provided);
}
