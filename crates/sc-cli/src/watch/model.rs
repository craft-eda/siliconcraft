//! The state of the dashboard: what the events of a run say so far.
//!
//! No terminal code lives here, so tests feed lines and read the state. Every collection is
//! capped, so a long or hostile file cannot grow memory without bound.

use std::collections::{BTreeMap, VecDeque};

use sc_api::diag::Severity;
use sc_api::event::{Event, EventBody, StepStatus};

use super::tail::{Line, Poll};

/// The most diagnostics kept. The oldest are dropped; the counters keep counting.
pub const MAX_DIAGS: usize = 10_000;
/// The most steps listed. Later steps are counted in [`State::steps_dropped`].
pub const MAX_STEPS: usize = 10_000;
/// The longest text kept for a message, a step path or a command, in characters.
pub const MAX_TEXT: usize = 400;

/// Where a row of the diagnostics list comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A diagnostic event of the run.
    Run,
    /// The dashboard itself: a line it could not read, or a file problem.
    Watch,
}

/// A row of the diagnostics list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagRow {
    /// Who raised it.
    pub origin: Origin,
    /// How serious it is.
    pub severity: Severity,
    /// The diagnostic code. Empty for a row of the dashboard.
    pub code: String,
    /// The step path. Empty if none.
    pub step: String,
    /// The message.
    pub message: String,
}

/// The progress of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Started and not ended.
    Running,
    /// Ended with the given status.
    Ended(StepStatus),
}

/// A row of the step list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRow {
    /// The step path.
    pub path: String,
    /// The command it runs. Empty until its start event is seen.
    pub command: String,
    /// Where it is.
    pub progress: Progress,
    /// Diagnostics seen for it: errors, warnings and notes.
    pub counts: [u64; 3],
    /// The backends that ran, as `kernel=backend` pairs. Empty until the step ends.
    pub backends: String,
}

/// Which diagnostics the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// All severities.
    All,
    /// Warnings and errors.
    Warnings,
    /// Errors only.
    Errors,
}

impl Filter {
    /// The next filter in the cycle `All`, `Warnings`, `Errors`.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Warnings,
            Self::Warnings => Self::Errors,
            Self::Errors => Self::All,
        }
    }

    /// Whether a row of `severity` passes.
    #[must_use]
    pub fn allows(self, severity: Severity) -> bool {
        match self {
            Self::All => true,
            Self::Warnings => severity != Severity::Note,
            Self::Errors => severity == Severity::Error,
        }
    }

    /// The name shown in the title.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Warnings => "warnings and errors",
            Self::Errors => "errors",
        }
    }
}

/// The state of the file being followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `events.jsonl` does not exist yet.
    Waiting,
    /// The file is being read.
    Following,
    /// The last read failed. The text is the cause.
    Failed(String),
}

/// Everything the dashboard shows.
#[derive(Debug)]
pub struct State {
    /// The run directory, for the title.
    pub run: String,
    /// Whether the file is there.
    pub source: Source,
    /// The steps in the order their first event appeared.
    pub steps: Vec<StepRow>,
    index: BTreeMap<String, usize>,
    /// Steps not listed because [`MAX_STEPS`] was reached.
    pub steps_dropped: u64,
    /// The newest [`MAX_DIAGS`] diagnostics.
    pub diags: VecDeque<DiagRow>,
    /// Diagnostics seen in all: errors, warnings and notes (rows of the dashboard excluded).
    pub totals: [u64; 3],
    /// Event lines read.
    pub events: u64,
    /// Lines that were not events.
    pub malformed: u64,
    /// Lines seen in all, good or bad.
    pub lines: u64,
    /// The diagnostics filter.
    pub filter: Filter,
    /// How many visible rows the list is scrolled back from the newest. 0 follows the tail.
    pub scroll_back: usize,
}

fn clip(s: &str) -> String {
    match s.char_indices().nth(MAX_TEXT) {
        Some((end, _)) => format!("{}...", &s[..end]),
        None => s.to_owned(),
    }
}

const fn slot(s: Severity) -> usize {
    match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Note => 2,
    }
}

impl State {
    /// An empty state for the run directory `run`.
    #[must_use]
    pub fn new(run: &str) -> Self {
        Self {
            run: run.to_owned(),
            source: Source::Waiting,
            steps: Vec::new(),
            index: BTreeMap::new(),
            steps_dropped: 0,
            diags: VecDeque::new(),
            totals: [0; 3],
            events: 0,
            malformed: 0,
            lines: 0,
            filter: Filter::All,
            scroll_back: 0,
        }
    }

    fn push_diag(&mut self, row: DiagRow) {
        if self.diags.len() == MAX_DIAGS {
            self.diags.pop_front();
        }
        self.diags.push_back(row);
    }

    fn watch_diag(&mut self, severity: Severity, message: String) {
        self.push_diag(DiagRow {
            origin: Origin::Watch,
            severity,
            code: String::new(),
            step: String::new(),
            message,
        });
    }

    /// Takes one line of `events.jsonl`. A line that is not an event adds a row of the
    /// dashboard to the diagnostics and is counted; nothing panics.
    pub fn feed(&mut self, line: &Line<'_>) {
        self.lines += 1;
        match line {
            Line::TooLong => {
                self.malformed += 1;
                let n = self.lines;
                self.watch_diag(
                    Severity::Warning,
                    format!("line {n} is longer than the limit and was skipped"),
                );
            }
            Line::Text(bytes) => match serde_json::from_slice::<Event>(bytes) {
                Ok(event) => {
                    self.events += 1;
                    self.apply(event);
                }
                Err(e) => {
                    self.malformed += 1;
                    let n = self.lines;
                    self.watch_diag(
                        Severity::Warning,
                        clip(&format!("line {n} is not an event: {e}")),
                    );
                }
            },
        }
    }

    /// Notes what a poll of the file saw.
    pub fn poll_result(&mut self, result: &std::io::Result<Poll>) {
        match result {
            Ok(Poll::Missing) => self.source = Source::Waiting,
            Ok(Poll::Read(_)) => self.source = Source::Following,
            Ok(Poll::Truncated) => {
                // The counters belong to one file, so a new file starts them over.
                self.source = Source::Following;
                self.steps.clear();
                self.index.clear();
                self.steps_dropped = 0;
                self.totals = [0; 3];
                self.diags.clear();
                self.lines = 0;
                self.events = 0;
                self.malformed = 0;
                self.scroll_back = 0;
                self.watch_diag(
                    Severity::Warning,
                    "events.jsonl was replaced or became shorter; reading it again from the start"
                        .into(),
                );
            }
            Err(e) => {
                let text = clip(&e.to_string());
                if self.source != Source::Failed(text.clone()) {
                    self.watch_diag(Severity::Error, format!("cannot read events.jsonl: {text}"));
                }
                self.source = Source::Failed(text);
            }
        }
    }

    fn step_row(&mut self, path: &str) -> Option<usize> {
        let path = clip(path);
        if let Some(&i) = self.index.get(&path) {
            return Some(i);
        }
        if self.steps.len() >= MAX_STEPS {
            self.steps_dropped += 1;
            return None;
        }
        self.steps.push(StepRow {
            path: path.clone(),
            command: String::new(),
            progress: Progress::Running,
            counts: [0; 3],
            backends: String::new(),
        });
        self.index.insert(path, self.steps.len() - 1);
        Some(self.steps.len() - 1)
    }

    fn apply(&mut self, event: Event) {
        let row = self.step_row(&event.step);
        match event.body {
            EventBody::StepBegin { command } => {
                if let Some(i) = row {
                    self.steps[i].command = clip(&command);
                    self.steps[i].progress = Progress::Running;
                    self.steps[i].backends.clear();
                }
            }
            EventBody::Diagnostic { diagnostic, .. } => {
                let severity = diagnostic.severity();
                self.totals[slot(severity)] += 1;
                if let Some(i) = row {
                    self.steps[i].counts[slot(severity)] += 1;
                }
                self.push_diag(DiagRow {
                    origin: Origin::Run,
                    severity,
                    code: clip(diagnostic.code().as_str()),
                    step: clip(&event.step),
                    message: clip(&diagnostic.message),
                });
            }
            EventBody::StepEnd { status, backends } => {
                if let Some(i) = row {
                    self.steps[i].progress = Progress::Ended(status);
                    let pairs: Vec<String> =
                        backends.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    self.steps[i].backends = clip(&pairs.join(" "));
                }
            }
        }
    }

    /// The rows that pass the filter, oldest first.
    pub fn visible(&self) -> impl Iterator<Item = &DiagRow> {
        self.diags.iter().filter(|d| self.filter.allows(d.severity))
    }

    /// Steps that ended with each status, and steps still running: `(ok, failed, disabled,
    /// running)`.
    #[must_use]
    pub fn progress_counts(&self) -> (usize, usize, usize, usize) {
        let mut c = (0, 0, 0, 0);
        for s in &self.steps {
            match s.progress {
                Progress::Ended(StepStatus::Ok) => c.0 += 1,
                Progress::Ended(StepStatus::Failed) => c.1 += 1,
                Progress::Ended(StepStatus::Disabled) => c.2 += 1,
                Progress::Running => c.3 += 1,
            }
        }
        c
    }

    /// Scrolls the list towards older rows by `n` rows.
    pub fn scroll_up(&mut self, n: usize) {
        let max = self.visible().count().saturating_sub(1);
        self.scroll_back = self.scroll_back.saturating_add(n).min(max);
    }

    /// Scrolls the list towards the newest row by `n` rows.
    pub fn scroll_down(&mut self, n: usize) {
        self.scroll_back = self.scroll_back.saturating_sub(n);
    }

    /// Changes the filter and follows the tail again.
    pub fn cycle_filter(&mut self) {
        self.filter = self.filter.next();
        self.scroll_back = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::tail::LineSplitter;
    use sc_api::diag::{API0001, API0005, Diagnostic};
    use sc_api::event::TaskKey;

    fn json(e: &Event) -> String {
        serde_json::to_string(e).unwrap()
    }

    fn begin(step: &str, command: &str) -> Event {
        Event {
            step: step.into(),
            body: EventBody::StepBegin {
                command: command.into(),
            },
        }
    }

    fn end(step: &str, status: StepStatus) -> Event {
        Event {
            step: step.into(),
            body: EventBody::StepEnd {
                status,
                backends: BTreeMap::from([("legalize".to_owned(), "cpu".to_owned())]),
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

    fn feed_bytes(state: &mut State, splitter: &mut LineSplitter, bytes: &[u8]) {
        splitter.push(bytes, &mut |l| state.feed(&l));
    }

    #[test]
    fn steps_follow_the_events() {
        let mut s = State::new("run");
        let lines = [
            json(&begin("a", "io.read")),
            json(&diag("a", Diagnostic::new(API0001, "hello"))),
            json(&end("a", StepStatus::Ok)),
            json(&begin("b", "place.run")),
        ];
        for l in &lines {
            s.feed(&Line::Text(l.as_bytes()));
        }
        assert_eq!(s.events, 4);
        assert_eq!(s.malformed, 0);
        assert_eq!(s.steps.len(), 2);
        assert_eq!(s.steps[0].command, "io.read");
        assert_eq!(s.steps[0].progress, Progress::Ended(StepStatus::Ok));
        assert_eq!(s.steps[0].backends, "legalize=cpu");
        assert_eq!(s.steps[1].progress, Progress::Running);
        assert_eq!(s.progress_counts(), (1, 0, 0, 1));
        let d = &s.diags[0];
        assert_eq!(d.code, "API0001");
        assert_eq!(d.step, "a");
        assert_eq!(d.message, "hello");
        assert_eq!(d.origin, Origin::Run);
        // The severity is the one of the code.
        assert_eq!(d.severity, Diagnostic::new(API0001, "x").severity());
        assert_eq!(s.totals.iter().sum::<u64>(), 1);
        assert_eq!(s.steps[0].counts.iter().sum::<u64>(), 1);
    }

    #[test]
    fn partial_lines_join_across_reads() {
        let mut s = State::new("run");
        let mut sp = LineSplitter::default();
        let line = json(&begin("a", "io.read"));
        let (head, tail) = line.as_bytes().split_at(10);
        feed_bytes(&mut s, &mut sp, head);
        assert_eq!(s.lines, 0, "an unfinished line is not read");
        assert!(s.diags.is_empty());
        feed_bytes(&mut s, &mut sp, tail);
        assert_eq!(s.lines, 0);
        feed_bytes(&mut s, &mut sp, b"\n");
        assert_eq!(s.events, 1);
        assert_eq!(s.steps[0].path, "a");
        assert_eq!(s.malformed, 0);
    }

    #[test]
    fn malformed_line_is_a_visible_diagnostic() {
        let mut s = State::new("run");
        s.feed(&Line::Text(b"{\"step\":\"a\",\"kind\":\"no_such\"}"));
        s.feed(&Line::Text(b"not json"));
        s.feed(&Line::Text(&[0xff, 0xfe, b'{']));
        s.feed(&Line::TooLong);
        s.feed(&Line::Text(json(&begin("a", "c")).as_bytes()));
        assert_eq!(s.malformed, 4);
        assert_eq!(s.events, 1);
        assert_eq!(s.diags.len(), 4);
        for d in &s.diags {
            assert_eq!(d.origin, Origin::Watch);
            assert_eq!(d.severity, Severity::Warning);
            assert_eq!(d.code, "");
        }
        assert!(s.diags[0].message.starts_with("line 1 is not an event"));
        assert!(s.diags[1].message.starts_with("line 2 is not an event"));
        assert!(
            s.diags[3]
                .message
                .contains("line 4 is longer than the limit")
        );
        // The good line after the bad ones still counts.
        assert_eq!(s.steps.len(), 1);
        // A row of the dashboard is not a diagnostic of the run.
        assert_eq!(s.totals, [0; 3]);
    }

    #[test]
    fn diagnostics_are_capped_but_counted() {
        let mut s = State::new("run");
        for i in 0..(MAX_DIAGS + 5) {
            let e = diag("a", Diagnostic::new(API0005, format!("m{i}")));
            s.feed(&Line::Text(json(&e).as_bytes()));
        }
        assert_eq!(s.diags.len(), MAX_DIAGS);
        assert_eq!(s.diags[0].message, "m5");
        assert_eq!(s.totals[1], (MAX_DIAGS + 5) as u64);
    }

    #[test]
    fn steps_are_capped_but_counted() {
        let mut s = State::new("run");
        for i in 0..(MAX_STEPS + 3) {
            let e = begin(&format!("s{i}"), "c");
            s.feed(&Line::Text(json(&e).as_bytes()));
        }
        assert_eq!(s.steps.len(), MAX_STEPS);
        assert_eq!(s.steps_dropped, 3);
    }

    #[test]
    fn long_step_path_has_one_row() {
        let mut s = State::new("run");
        let path = "p".repeat(1000);
        for e in [begin(&path, "c"), end(&path, StepStatus::Ok)] {
            s.feed(&Line::Text(json(&e).as_bytes()));
        }
        assert_eq!(s.steps.len(), 1, "the clipped key is used for lookup too");
        assert_eq!(s.steps[0].path.chars().count(), MAX_TEXT + 3);
        assert_eq!(s.steps[0].progress, Progress::Ended(StepStatus::Ok));
    }

    #[test]
    fn long_text_is_clipped() {
        let mut s = State::new("run");
        let e = diag("a", Diagnostic::new(API0001, "m".repeat(10 * MAX_TEXT)));
        s.feed(&Line::Text(json(&e).as_bytes()));
        assert_eq!(s.diags[0].message.chars().count(), MAX_TEXT + 3);
        assert!(s.diags[0].message.ends_with("..."));
    }

    #[test]
    fn filter_and_scroll() {
        let mut s = State::new("run");
        s.watch_diag(Severity::Warning, "w".into());
        s.watch_diag(Severity::Error, "e".into());
        s.watch_diag(Severity::Note, "n".into());
        assert_eq!(s.visible().count(), 3);
        s.cycle_filter();
        assert_eq!(s.filter, Filter::Warnings);
        assert_eq!(
            s.visible().map(|d| d.message.as_str()).collect::<Vec<_>>(),
            ["w", "e"]
        );
        s.cycle_filter();
        assert_eq!(
            s.visible().map(|d| d.message.as_str()).collect::<Vec<_>>(),
            ["e"]
        );
        s.cycle_filter();
        assert_eq!(s.filter, Filter::All);
        s.scroll_up(10);
        assert_eq!(s.scroll_back, 2, "scrolling stops at the oldest row");
        s.scroll_down(1);
        assert_eq!(s.scroll_back, 1);
        s.cycle_filter();
        assert_eq!(s.scroll_back, 0, "a new filter follows the tail");
    }

    #[test]
    fn file_problems_are_shown() {
        let mut s = State::new("run");
        s.poll_result(&Ok(Poll::Missing));
        assert_eq!(s.source, Source::Waiting);
        s.poll_result(&Ok(Poll::Read(3)));
        assert_eq!(s.source, Source::Following);
        s.feed(&Line::Text(json(&begin("a", "c")).as_bytes()));
        s.feed(&Line::Text(b"junk"));
        s.poll_result(&Ok(Poll::Truncated));
        assert!(s.steps.is_empty(), "a restarted file starts the list over");
        assert_eq!(s.diags.len(), 1, "the old rows are gone");
        assert!(
            s.diags[0]
                .message
                .contains("was replaced or became shorter")
        );
        assert_eq!((s.lines, s.events, s.malformed), (0, 0, 0));
        let err = std::io::Error::other("boom");
        s.poll_result(&Err(err));
        s.poll_result(&Err(std::io::Error::other("boom")));
        assert_eq!(s.source, Source::Failed("boom".into()));
        assert_eq!(s.diags.len(), 2, "the same error is shown once");
        assert_eq!(s.diags[1].severity, Severity::Error);
        assert!(s.diags[1].message.contains("boom"));
    }
}
