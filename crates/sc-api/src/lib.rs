//! Typed interface shared by the registry, the CLI, bindings and the GUI.
//!
//! Serialised enums use `snake_case` names.

pub mod command;
#[cfg(feature = "command_line")]
pub mod command_line;
pub mod coverage;
pub mod diag;
pub mod event;
pub mod fact;
pub mod json;
pub mod knob;
pub mod knob_macro;
pub mod live;
pub mod pipeline;
pub mod progress;
