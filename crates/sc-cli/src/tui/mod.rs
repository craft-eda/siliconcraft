//! The inline terminal of the terminal UI.
//!
//! A pinned area at the bottom of the screen (the viewport: live view, input) is redrawn in
//! place, and finished lines are written into the real scrollback above it. The code is
//! adapted from the Codex terminal UI, `codex-rs/tui` (Apache-2.0); see `THIRD-PARTY-NOTICES`.
//! It reads the terminal-free model of [`crate::view`].

mod composer;
mod draw;
mod footer;
mod frame;
mod guard;
mod insert_history;
mod popup;
mod probe;
mod shimmer;
mod terminal;
#[cfg(test)]
mod test_screen;
mod trace_pane;

pub use composer::{Candidate, Completer, Composer, ComposerAction};
pub use draw::{Motion, draw_live, draw_status, history_lines, live_height};
pub use frame::FrameClock;
pub use guard::{Guard, Sink, stdout_sink};
pub use probe::scroll_regions_work;
pub use terminal::{Frame, InlineTerminal};
pub use trace_pane::{TracePane, TraceSink};
