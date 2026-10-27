//! Draws the dashboard from a [`State`]. It reads the state and changes nothing.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};

use sc_api::diag::Severity;
use sc_api::event::StepStatus;

use super::model::{DiagRow, Origin, Progress, Source, State, StepRow};

fn severity_style(s: Severity) -> (&'static str, Style) {
    match s {
        Severity::Error => (
            "E",
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
        Severity::Warning => ("W", Style::new().fg(Color::Yellow)),
        Severity::Note => ("N", Style::new().fg(Color::Cyan)),
    }
}

fn step_line(s: &StepRow) -> Line<'static> {
    let (mark, style) = match s.progress {
        Progress::Running => ("running ", Style::new().fg(Color::Blue)),
        Progress::Ended(StepStatus::Ok) => ("ok      ", Style::new().fg(Color::Green)),
        Progress::Ended(StepStatus::Failed) => (
            "FAILED  ",
            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
        Progress::Ended(StepStatus::Disabled) => ("disabled", Style::new().fg(Color::DarkGray)),
    };
    let [e, w, n] = s.counts;
    let mut spans = vec![
        Span::styled(mark, style),
        Span::raw(format!(" {:<8} ", s.path)),
        Span::styled(s.command.clone(), Style::new().fg(Color::DarkGray)),
    ];
    if e + w + n > 0 {
        spans.push(Span::raw(format!("  E{e} W{w} N{n}")));
    }
    if !s.backends.is_empty() {
        spans.push(Span::styled(
            format!("  [{}]", s.backends),
            Style::new().fg(Color::DarkGray),
        ));
    }
    Line::from(spans)
}

fn diag_line(d: &DiagRow) -> Line<'static> {
    let (letter, style) = severity_style(d.severity);
    let mut spans = vec![Span::styled(format!("[{letter}] "), style)];
    match d.origin {
        Origin::Run => {
            spans.push(Span::styled(format!("{} ", d.code), style));
            if !d.step.is_empty() {
                spans.push(Span::styled(
                    format!("{}: ", d.step),
                    Style::new().fg(Color::DarkGray),
                ));
            }
        }
        Origin::Watch => spans.push(Span::styled(
            "watch: ",
            Style::new().add_modifier(Modifier::ITALIC),
        )),
    }
    spans.push(Span::raw(d.message.clone()));
    Line::from(spans)
}

fn header(state: &State) -> Paragraph<'static> {
    let (ok, failed, disabled, running) = state.progress_counts();
    let source = match &state.source {
        Source::Waiting => "waiting for events.jsonl".to_owned(),
        Source::Following => "following events.jsonl".to_owned(),
        Source::Failed(e) => format!("read error: {e}"),
    };
    let [e, w, n] = state.totals;
    let mut tail = String::new();
    if state.steps_dropped > 0 {
        tail = format!("  +{} steps not listed", state.steps_dropped);
    }
    Paragraph::new(vec![
        Line::from(format!(
            "steps: {ok} ok, {failed} failed, {disabled} disabled, {running} running{tail}"
        )),
        Line::from(format!(
            "diagnostics: {e} errors, {w} warnings, {n} notes   lines: {} ({} malformed)   {source}",
            state.lines, state.malformed
        )),
    ])
    .block(
        Block::new()
            .borders(Borders::ALL)
            .title(format!(" sc watch {} ", state.run)),
    )
}

fn diag_list(state: &State, area: Rect) -> List<'static> {
    let rows = area.height.saturating_sub(2) as usize;
    let all: Vec<&DiagRow> = state.visible().collect();
    let end = all.len().saturating_sub(state.scroll_back);
    let start = end.saturating_sub(rows);
    let items: Vec<ListItem<'static>> = all[start..end]
        .iter()
        .map(|d| ListItem::new(diag_line(d)))
        .collect();
    let follow = if state.scroll_back == 0 {
        "following".to_owned()
    } else {
        format!("{} back", state.scroll_back)
    };
    List::new(items).block(Block::new().borders(Borders::ALL).title(format!(
        " diagnostics: {} ({}/{}, {follow}) ",
        state.filter.label(),
        end,
        all.len()
    )))
}

/// Draws the whole dashboard into `frame`.
pub fn draw(frame: &mut Frame<'_>, state: &State) {
    let [head, steps, diags, keys] = Layout::vertical([
        Constraint::Length(4),
        Constraint::Percentage(35),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    frame.render_widget(header(state), head);
    // Show the newest steps if they do not all fit.
    let step_rows = steps.height.saturating_sub(2) as usize;
    let skip = state.steps.len().saturating_sub(step_rows);
    let items: Vec<ListItem<'static>> = state.steps[skip..]
        .iter()
        .map(|s| ListItem::new(step_line(s)))
        .collect();
    frame.render_widget(
        List::new(items).block(Block::new().borders(Borders::ALL).title(" steps ")),
        steps,
    );
    frame.render_widget(diag_list(state, diags), diags);
    frame.render_widget(
        Paragraph::new("q quit   f filter   up/down/PgUp/PgDn scroll   End follow")
            .style(Style::new().fg(Color::DarkGray)),
        keys,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::tail::Line as Input;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use sc_api::diag::{API0001, API0005, Diagnostic};
    use sc_api::event::{Event, EventBody};
    use std::collections::BTreeMap;

    fn render(state: &State, w: u16, h: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, state)).unwrap();
        let buf = terminal.backend().buffer();
        (0..h)
            .map(|y| {
                let line: String = (0..w).map(|x| buf[(x, y)].symbol()).collect();
                line.trim_end().to_owned()
            })
            .collect()
    }

    fn feed(state: &mut State, e: &Event) {
        state.feed(&Input::Text(serde_json::to_string(e).unwrap().as_bytes()));
    }

    fn sample() -> State {
        let mut s = State::new("out/run1");
        let ev = |step: &str, body| Event {
            step: step.into(),
            body,
        };
        feed(
            &mut s,
            &ev(
                "load",
                EventBody::StepBegin {
                    command: "lib.load".into(),
                },
            ),
        );
        feed(
            &mut s,
            &ev(
                "load",
                EventBody::StepEnd {
                    status: StepStatus::Ok,
                    backends: BTreeMap::new(),
                },
            ),
        );
        feed(
            &mut s,
            &ev(
                "place",
                EventBody::StepBegin {
                    command: "place.run".into(),
                },
            ),
        );
        feed(
            &mut s,
            &ev(
                "place",
                EventBody::Diagnostic {
                    task: None,
                    seq: 0,
                    diagnostic: Box::new(Diagnostic::new(API0005, "metric value not finite")),
                },
            ),
        );
        feed(
            &mut s,
            &ev(
                "place",
                EventBody::Diagnostic {
                    task: None,
                    seq: 1,
                    diagnostic: Box::new(Diagnostic::new(API0001, "second")),
                },
            ),
        );
        s.feed(&Input::TooLong);
        s.poll_result(&Ok(crate::watch::tail::Poll::Read(1)));
        s
    }

    #[test]
    fn dashboard_snapshot() {
        let got = render(&sample(), 72, 18).join("\n");
        let want = include_str!("snapshot.txt").trim_end_matches('\n');
        assert_eq!(got, want, "rendered:\n{got}");
    }

    #[test]
    fn filter_hides_rows_in_the_drawing() {
        let mut s = sample();
        let all = render(&s, 72, 18).join("\n");
        assert!(all.contains("metric value not finite"), "{all}");
        assert!(
            all.contains("watch: line 6 is longer than the limit"),
            "{all}"
        );
        s.filter = crate::watch::model::Filter::Errors;
        let errors = render(&s, 72, 18).join("\n");
        assert!(!errors.contains("metric value not finite"), "{errors}");
        assert!(!errors.contains("watch:"), "{errors}");
    }

    #[test]
    fn tiny_terminal_does_not_panic() {
        let s = sample();
        for (w, h) in [(0, 0), (1, 1), (10, 3), (200, 4)] {
            let _ = render(&s, w, h);
        }
    }
}
