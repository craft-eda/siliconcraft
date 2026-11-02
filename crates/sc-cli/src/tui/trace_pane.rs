//! The trace pane: the newest lines of the trace channel.
//!
//! A `tracing` text layer writes into a [`TraceSink`] (it is `io::Write` and `Clone`, so
//! `Mutex<TraceSink>` serves as the layer's writer); the pane reads the same ring.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::terminal::Frame;

/// The lines kept.
pub const MAX_LINES: usize = 200;
/// The longest line kept, in characters.
pub const MAX_LINE_CHARS: usize = 400;

type Ring = Arc<Mutex<VecDeque<String>>>;

/// Where the trace layer writes: a ring of the last [`MAX_LINES`] lines.
#[derive(Clone, Debug, Default)]
pub struct TraceSink {
    ring: Ring,
    partial: Vec<u8>,
}

impl TraceSink {
    fn push(&self, bytes: &[u8]) {
        let text: String = String::from_utf8_lossy(bytes)
            .chars()
            .filter(|c| !crate::plain::is_hidden(*c))
            .take(MAX_LINE_CHARS)
            .collect();
        let mut ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        if ring.len() == MAX_LINES {
            ring.pop_front();
        }
        ring.push_back(text);
    }
}

impl io::Write for TraceSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for &b in buf {
            if b == b'\n' {
                let line = std::mem::take(&mut self.partial);
                self.push(&line);
            } else if self.partial.len() < 4 * MAX_LINE_CHARS {
                self.partial.push(b);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The pane. Cheap to clone; clones share the ring.
#[derive(Clone, Debug, Default)]
pub struct TracePane {
    sink: TraceSink,
}

impl TracePane {
    /// An empty pane.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A writer for the trace layer, into this pane's ring.
    #[must_use]
    pub fn sink(&self) -> TraceSink {
        TraceSink {
            ring: Arc::clone(&self.sink.ring),
            partial: Vec::new(),
        }
    }

    /// The lines now, oldest first.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let ring = self
            .sink
            .ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        ring.iter().cloned().collect()
    }

    /// Draws the newest lines that fit, the newest at the bottom, dimmed.
    pub fn draw(&self, f: &mut Frame, area: Rect) {
        if area.is_empty() {
            return;
        }
        let all = self.lines();
        let keep = all.len().saturating_sub(usize::from(area.height));
        let dim = Style::default().add_modifier(Modifier::DIM);
        let lines: Vec<Line> = all[keep..]
            .iter()
            .map(|l| Line::from(Span::styled(l.clone(), dim)))
            .collect();
        f.render_widget(Paragraph::new(lines), area);
    }
}
