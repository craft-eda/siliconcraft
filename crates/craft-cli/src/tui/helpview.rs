//! The text of the built-in lists of the interactive session: `help`, `commands` and `knobs`.
//!
//! Terminal-free. With `styled` the text has ANSI escapes (bold titles, coloured names, dim
//! secondary text) that the loop turns into styled rows (`sgr.rs`); without it the text has
//! none. Lines are wrapped at the width of the terminal when the text is written, so a
//! resize between two lines is honoured, and never inside a word.

use std::fmt::Write as _;

use sc_app::help::{bold, dim, name, wrap};

use super::catalog::{Catalog, KnobInfo};
use super::line::BUILTINS;

/// The width of the text now.
fn width() -> usize {
    crate::help_width(crate::terminal_width())
}

fn paint(s: &str, styled: bool, f: fn(&str) -> String) -> String {
    if styled { f(s) } else { s.to_owned() }
}

/// `text` padded to `pad` columns, coloured as a name.
fn label(text: &str, pad: usize, styled: bool) -> String {
    let gap = " ".repeat(pad.saturating_sub(text.chars().count()));
    format!("{}{gap}", paint(text, styled, name))
}

/// One row: `first` (with its escapes) and the description wrapped under the same column.
fn row(first: &str, indent: usize, text: &str, width: usize, styled: bool) -> String {
    let wrapped = wrap(text, width, indent, Some(first));
    if !styled {
        return wrapped;
    }
    // The description is dimmed line by line, so a wrapped line keeps the style.
    let mut out = String::new();
    for (i, l) in wrapped.lines().enumerate() {
        if i == 0 {
            let (head, rest) = l.split_at(first.len());
            let _ = writeln!(out, "{head}{}", dim(rest));
        } else {
            let _ = writeln!(out, "{}", dim(l));
        }
    }
    out
}

/// The text of `help` with no topic.
pub(super) fn builtins(styled: bool) -> String {
    let w = width();
    let mut t = format!("{}\n", paint("Built-ins", styled, bold));
    let pad = BUILTINS
        .iter()
        .map(|(_, usage, _)| usage.chars().count())
        .max()
        .unwrap_or(0)
        + 2;
    for (_, usage, summary) in BUILTINS {
        let first = format!("  {}", label(usage, pad, styled));
        t.push_str(&row(&first, 2 + pad, summary, w, styled));
    }
    t.push('\n');
    let more = "Any registry command runs as `db.stats` or `db stats`, with the options of \
                `siliconcraft <command>`. Tab completes. `help <command>` shows the full help of a \
                command and `help knob <name>` that of a knob, as `siliconcraft help` does.";
    t.push_str(&row("", 0, more, w, styled));
    t
}

/// The text of `commands PREFIX`.
pub(super) fn commands(cat: &Catalog, prefix: &str, styled: bool) -> String {
    let w = width();
    let pad = cat
        .cmds()
        .filter(|c| c.id.starts_with(prefix))
        .map(|c| c.id.len())
        .max()
        .unwrap_or(0)
        + 2;
    let mut t = String::new();
    for c in cat.cmds().filter(|c| c.id.starts_with(prefix)) {
        let first = format!("  {}", label(&c.id, pad, styled));
        t.push_str(&row(&first, 2 + pad, &c.summary, w, styled));
    }
    t
}

/// The text of `knobs PREFIX`: name, default, the value set in the session, and the doc.
pub(super) fn knobs(
    knobs: &[KnobInfo],
    staged: &toml::Table,
    prefix: &str,
    styled: bool,
) -> String {
    let w = width();
    let mut t = String::new();
    for k in knobs.iter().filter(|k| k.name.starts_with(prefix)) {
        let set = staged
            .get(&k.name)
            .map_or_else(String::new, |v| format!("  [set: {v}]"));
        let _ = writeln!(
            t,
            "{} = {}{}",
            paint(&k.name, styled, name),
            k.default,
            paint(&set, styled, bold)
        );
        t.push_str(&row("    ", 4, k.doc.trim(), w, styled));
    }
    t
}

/// The knob names with their docs, for `help knob`.
pub(super) fn knob_names(knobs: &[KnobInfo], prefix: &str, styled: bool) -> String {
    let w = width();
    let pad = knobs
        .iter()
        .filter(|k| k.name.starts_with(prefix))
        .map(|k| k.name.len())
        .max()
        .unwrap_or(0)
        + 2;
    let mut t = String::new();
    for k in knobs.iter().filter(|k| k.name.starts_with(prefix)) {
        let first = format!("  {}", label(&k.name, pad, styled));
        t.push_str(&row(&first, 2 + pad, k.doc.trim(), w, styled));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::{Color, Modifier};
    use std::path::PathBuf;

    /// Compares `got` with `snapshots/NAME.txt`. `SC_BLESS=1` writes the file.
    fn snap(name: &str, got: &str) {
        let path = PathBuf::from(crate::manifest_dir())
            .join("src/tui/snapshots")
            .join(format!("{name}.txt"));
        if std::env::var("SC_BLESS").is_ok_and(|v| v == "1") {
            std::fs::write(&path, got).unwrap();
        }
        let want = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("no snapshot {}: {e}", path.display()));
        assert_eq!(got, want, "snapshot {name}");
    }

    #[test]
    fn the_help_page_is_aligned_and_wrapped_at_words() {
        let plain = builtins(false);
        assert!(!plain.contains('\x1b'));
        for l in plain.lines() {
            assert!(l.chars().count() <= 80, "{l}");
        }
        snap("help_builtins", &plain);
    }

    #[test]
    fn the_styled_page_has_bold_title_cyan_names_and_dim_text() {
        let styled = builtins(true);
        let rows = crate::tui::sgr::lines(&styled);
        assert_eq!(rows[0].spans[0].content, "Built-ins");
        assert!(rows[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        let first = &rows[1];
        assert_eq!(first.spans[1].style.fg, Some(Color::Cyan), "{first:?}");
        assert!(first.spans[1].content.starts_with("help [COMMAND]"));
        let text = first.spans.last().unwrap();
        assert!(text.style.add_modifier.contains(Modifier::DIM), "{first:?}");
        // The text is the same as without escapes.
        assert_eq!(crate::tui::sgr::strip(&styled), builtins(false));
    }
}
