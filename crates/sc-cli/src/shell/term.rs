//! The terminal side of the shell: the reedline editor with thin adapters around the pure
//! functions of `complete.rs`. Everything with logic is tested there, not here.

use std::path::PathBuf;
use std::sync::Arc;

use reedline::{
    Color, ColumnarMenu, Completer, CompletionResult, DefaultPrompt, DefaultPromptSegment, Emacs,
    FileBackedHistory, Highlighter, Hinter, History, KeyCode, KeyModifiers, MenuBuilder, Reedline,
    ReedlineEvent, ReedlineMenu, Signal, Span, StyledText, Suggestion, default_emacs_keybindings,
};
use sc_api::diag::Diagnostic;

use super::catalog::Catalog;
use super::complete::{Kind, complete, highlight, hint};
use super::engine::{Control, Engine};
use crate::Io;

/// The most lines the history file keeps.
const HISTORY_LINES: usize = 1000;

const MENU: &str = "completion_menu";

struct ShellCompleter(Arc<Catalog>);

impl Completer for ShellCompleter {
    fn complete(&mut self, line: &str, pos: usize) -> CompletionResult {
        let found: Vec<Suggestion> = complete(&self.0, line, pos)
            .into_iter()
            .map(|c| Suggestion {
                span: Span::new(c.start, pos.max(c.start)),
                value: c.value,
                description: (!c.description.is_empty()).then_some(c.description),
                append_whitespace: c.space,
                ..Suggestion::default()
            })
            .collect();
        CompletionResult::fresh(found)
    }
}

struct ShellHighlighter(Arc<Catalog>);

impl Highlighter for ShellHighlighter {
    fn highlight(&self, line: &str, _cursor: usize) -> StyledText {
        let mut out = StyledText::new();
        for (kind, text) in highlight(&self.0, line) {
            let style = match kind {
                Kind::Plain => Color::Default.normal(),
                Kind::Builtin => Color::Cyan.bold(),
                Kind::Command => Color::Green.bold(),
                Kind::BadCommand | Kind::BadFlag => Color::LightRed.normal(),
                Kind::Flag => Color::Yellow.normal(),
            };
            out.push((style, text));
        }
        out
    }
}

struct ShellHinter(Arc<Catalog>);

impl Hinter for ShellHinter {
    fn handle(
        &mut self,
        line: &str,
        pos: usize,
        _history: &dyn History,
        use_ansi_coloring: bool,
        _cwd: &str,
    ) -> String {
        if pos != line.len() {
            return String::new();
        }
        let text = hint(&self.0, line);
        if text.is_empty() || !use_ansi_coloring {
            text
        } else {
            Color::DarkGray.italic().paint(text).to_string()
        }
    }

    fn complete_hint(&self) -> String {
        String::new()
    }

    fn next_hint_token(&self) -> String {
        String::new()
    }
}

fn io_error(what: &str, e: &dyn std::fmt::Display) -> Diagnostic {
    Diagnostic::new(sc_io::IO0002, format!("{what}: {e}"))
}

/// Reads lines until `quit` or end of input. History goes to `history` if given.
///
/// # Errors
/// `IO0002` if the terminal fails.
pub(crate) fn run(
    mut engine: Engine,
    io: &mut Io,
    history: Option<PathBuf>,
) -> Result<(), Diagnostic> {
    let cat = engine.catalog();
    let mut keys = default_emacs_keybindings();
    keys.add_binding(
        KeyModifiers::NONE,
        KeyCode::Tab,
        ReedlineEvent::UntilFound(vec![
            ReedlineEvent::Menu(MENU.to_owned()),
            ReedlineEvent::MenuNext,
        ]),
    );
    let mut editor = Reedline::create()
        .with_completer(Box::new(ShellCompleter(Arc::clone(&cat))))
        .with_highlighter(Box::new(ShellHighlighter(Arc::clone(&cat))))
        .with_hinter(Box::new(ShellHinter(cat)))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(
            ColumnarMenu::default().with_name(MENU),
        )))
        .with_edit_mode(Box::new(Emacs::new(keys)));
    if let Some(path) = history {
        let opened = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|e| e.to_string())
            .and_then(|()| {
                FileBackedHistory::with_file(HISTORY_LINES, path.clone()).map_err(|e| e.to_string())
            });
        match opened {
            Ok(h) => editor = editor.with_history(Box::new(h)),
            // The history is a convenience: say so and go on without it.
            Err(e) => io.print(io_error(&format!("no history in `{}`", path.display()), &e)),
        }
    }
    loop {
        let prompt = DefaultPrompt::new(
            DefaultPromptSegment::Basic(format!("sc[{}]", engine.len())),
            DefaultPromptSegment::Empty,
        );
        match editor.read_line(&prompt) {
            Ok(Signal::Success(line)) => {
                if engine.exec(&line, io) == Control::Quit {
                    return Ok(());
                }
            }
            Ok(Signal::CtrlD) => return Ok(()),
            Ok(_) => {}
            Err(e) => return Err(io_error("terminal error", &e)),
        }
    }
}
