//! The terminal UI: `siliconcraft run` and the inline terminal that `siliconcraft watch` shares.
//!
//! A pinned area at the bottom of the screen (the viewport: live view, input) is redrawn in
//! place, and finished lines are written into the real scrollback above it. The terminal
//! code is adapted from the Codex terminal UI, `codex-rs/tui` (Apache-2.0); see
//! `THIRD-PARTY-NOTICES`. It reads the terminal-free model of [`crate::view`]. The line
//! parser, the completer and the engine of the interactive session (`catalog.rs`,
//! `complete.rs`, `lex.rs`, `line.rs`, `engine.rs`) know nothing about the terminal.

pub(crate) mod app;
pub(crate) mod catalog;
pub(crate) mod complete;
mod composer;
mod draw;
pub(crate) mod engine;
mod footer;
mod frame;
mod guard;
mod helpview;
mod insert_history;
pub(crate) mod lex;
pub(crate) mod line;
mod popup;
mod probe;
#[cfg(test)]
mod props;
mod runframe;
mod sgr;
mod shimmer;
mod terminal;
#[cfg(test)]
mod test_screen;
mod trace_pane;

pub use draw::{Motion, draw_live, draw_status, history_lines_with, live_height};
pub use frame::FrameClock;
pub use guard::{Guard, Sink, stdout_sink};
#[cfg(unix)]
pub use probe::{Input, wait_input};
pub use probe::{braille_works, query_background_and_row, scroll_regions_work};
pub use runframe::set_look;
pub use terminal::InlineTerminal;
