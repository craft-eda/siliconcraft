//! Completion, highlighting and inline help as plain functions of a line.
//!
//! The composer (`composer.rs`) only wraps these, so they are tested without a
//! terminal. Candidates come from the [`Catalog`], which is read from the registry.

use super::catalog::{Catalog, CmdInfo};
use super::lex::{Word, lex, quote};
use super::line::BUILTINS;

/// One completion: the text that replaces `start..` up to the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cand {
    pub value: String,
    pub description: String,
    pub start: usize,
    /// True if the editor should add a space after it.
    pub space: bool,
}

/// The most entries read from one folder for a path completion.
const MAX_DIR_ENTRIES: usize = 500;

fn cand(value: impl Into<String>, description: impl Into<String>, start: usize) -> Cand {
    Cand {
        value: value.into(),
        description: description.into(),
        start,
        space: true,
    }
}

/// The words before the cursor, the text typed of the word under it, and where that word
/// starts.
fn split_at_cursor(line: &str, pos: usize) -> (Vec<Word>, String, usize) {
    let mut pos = pos.min(line.len());
    while !line.is_char_boundary(pos) {
        pos -= 1;
    }
    let mut words = lex(&line[..pos]).words;
    match words.pop_if(|w| w.end == pos) {
        Some(w) => (words, w.text, w.start),
        None => (words, String::new(), pos),
    }
}

fn starts(prefix: &str) -> impl Fn(&str) -> bool + '_ {
    move |s| s.starts_with(prefix)
}

fn builtin_cands(prefix: &str, start: usize) -> Vec<Cand> {
    BUILTINS
        .iter()
        .filter(|(n, _, _)| starts(prefix)(n))
        .map(|(n, _, d)| cand(*n, *d, start))
        .collect()
}

fn id_cands(cat: &Catalog, prefix: &str, start: usize) -> Vec<Cand> {
    cat.cmds()
        .filter(|c| starts(prefix)(&c.id))
        .map(|c| cand(c.id.clone(), c.summary.clone(), start))
        .collect()
}

fn knob_cands(cat: &Catalog, prefix: &str, start: usize, eq: bool) -> Vec<Cand> {
    cat.knobs()
        .iter()
        .filter(|k| starts(prefix)(&k.name))
        .map(|k| {
            let mut c = cand(
                if eq {
                    format!("{}=", k.name)
                } else {
                    k.name.clone()
                },
                k.doc.clone(),
                start,
            );
            c.space = !eq;
            c
        })
        .collect()
}

/// File names that start with `prefix`, folders with a trailing `/`.
fn path_cands(prefix: &str, start: usize) -> Vec<Cand> {
    let (dir, name) = match prefix.rfind('/') {
        Some(i) => (&prefix[..=i], &prefix[i + 1..]),
        None => ("", prefix),
    };
    let Ok(rd) = std::fs::read_dir(if dir.is_empty() { "." } else { dir }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten().take(MAX_DIR_ENTRIES) {
        let file = e.file_name().to_string_lossy().into_owned();
        if !file.starts_with(name) || (file.starts_with('.') && !name.starts_with('.')) {
            continue;
        }
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
        let full = format!("{dir}{file}{}", if is_dir { "/" } else { "" });
        let mut c = cand(quote(&full), if is_dir { "folder" } else { "file" }, start);
        c.space = !is_dir;
        out.push(c);
    }
    out.sort_by(|a, b| a.value.cmp(&b.value));
    out
}

fn arg_cands(cmd: &CmdInfo, args: &[Word], prefix: &str, start: usize) -> Vec<Cand> {
    let pending = args.last().and_then(|w| {
        cmd.params
            .iter()
            .find(|p| p.flag == w.text && p.takes_value)
    });
    if let Some(p) = pending {
        if !p.values.is_empty() {
            return p
                .values
                .iter()
                .filter(|v| starts(prefix)(v))
                .map(|v| cand(v.clone(), "", start))
                .collect();
        }
        return if p.path {
            path_cands(prefix, start)
        } else {
            Vec::new()
        };
    }
    if !prefix.is_empty() && !prefix.starts_with('-') {
        return Vec::new();
    }
    let mut out: Vec<Cand> = cmd
        .params
        .iter()
        .filter(|p| p.flag.starts_with(prefix) && !args.iter().any(|w| w.text == p.flag))
        .map(|p| {
            let note = if p.required { " (required)" } else { "" };
            cand(p.flag.clone(), format!("{}{note}", p.help), start)
        })
        .collect();
    if "--help".starts_with(prefix) {
        out.push(cand("--help", "show the options of the command", start));
    }
    out
}

/// The completions for the word under the cursor at byte `pos` of `line`.
pub(crate) fn complete(cat: &Catalog, line: &str, pos: usize) -> Vec<Cand> {
    let (before, prefix, start) = split_at_cursor(line, pos);
    let Some(head) = before.first() else {
        let mut out = builtin_cands(&prefix, start);
        out.extend(id_cands(cat, &prefix, start));
        return out;
    };
    let args = &before[1..];
    if BUILTINS.iter().any(|(n, _, _)| *n == head.text) {
        if !args.is_empty() {
            return Vec::new();
        }
        return match head.text.as_str() {
            "help" => {
                let mut out = builtin_cands(&prefix, start);
                out.extend(id_cands(cat, &prefix, start));
                out
            }
            "commands" => id_cands(cat, &prefix, start),
            "knobs" | "unset" => knob_cands(cat, &prefix, start, false),
            "set" => knob_cands(cat, &prefix, start, true),
            "save" => path_cands(&prefix, start),
            _ => Vec::new(),
        };
    }
    match cat.find(&before) {
        Some((cmd, used)) => arg_cands(cmd, &before[used..], &prefix, start),
        None if before.len() == 1 => cat
            .children(&head.text)
            .filter(|(rest, _)| starts(&prefix)(rest))
            .map(|(rest, c)| cand(rest, c.summary.clone(), start))
            .collect(),
        None => Vec::new(),
    }
}

/// What a piece of a highlighted line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the composer completes only; tested in `props.rs`"
    )
)]
pub(crate) enum Kind {
    Plain,
    Builtin,
    Command,
    BadCommand,
    Flag,
    BadFlag,
}

/// The line cut into pieces that cover it exactly, each with its kind.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the composer completes only; tested in `props.rs`"
    )
)]
pub(crate) fn highlight(cat: &Catalog, line: &str) -> Vec<(Kind, String)> {
    let words = lex(line).words;
    let mut kinds = vec![Kind::Plain; words.len()];
    if let Some(head) = words.first() {
        if BUILTINS.iter().any(|(n, _, _)| *n == head.text) {
            kinds[0] = Kind::Builtin;
        } else if let Some((cmd, used)) = cat.find(&words) {
            for k in &mut kinds[..used] {
                *k = Kind::Command;
            }
            for (i, w) in words.iter().enumerate().skip(used) {
                if w.text.starts_with("--") {
                    let known = w.text == "--help" || cmd.params.iter().any(|p| p.flag == w.text);
                    kinds[i] = if known { Kind::Flag } else { Kind::BadFlag };
                }
            }
        } else {
            let partial = cat.cmds().any(|c| c.id.starts_with(&head.text))
                || cat.children(&head.text).next().is_some();
            kinds[0] = if partial {
                Kind::Plain
            } else {
                Kind::BadCommand
            };
        }
    }
    let mut out = Vec::new();
    let mut at = 0;
    for (w, k) in words.iter().zip(kinds) {
        if w.start > at {
            out.push((Kind::Plain, line[at..w.start].to_owned()));
        }
        out.push((k, line[w.start..w.end].to_owned()));
        at = w.end;
    }
    if at < line.len() {
        out.push((Kind::Plain, line[at..].to_owned()));
    }
    out
}

/// The help shown after the cursor at the end of `line`, or an empty string.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the composer completes only; tested in `props.rs`"
    )
)]
pub(crate) fn hint(cat: &Catalog, line: &str) -> String {
    let lexed = lex(line);
    if lexed.open {
        return String::new();
    }
    let Some(head) = lexed.words.first() else {
        return String::new();
    };
    let at_word_end = lexed.words.last().is_some_and(|w| w.end == line.len());
    if let Some((_, usage, summary)) = BUILTINS.iter().find(|(n, _, _)| *n == head.text) {
        return if lexed.words.len() == 1 {
            format!("  -- {summary} ({usage})")
        } else {
            String::new()
        };
    }
    let Some((cmd, used)) = cat.find(&lexed.words) else {
        return String::new();
    };
    let args = &lexed.words[used..];
    if args.is_empty() && at_word_end {
        return format!("  -- {}", cmd.summary);
    }
    if let Some(last) = args.last()
        && !at_word_end
        && let Some(p) = cmd.params.iter().find(|p| p.flag == last.text)
        && !p.values.is_empty()
    {
        return format!("  one of {}", p.values.join(" | "));
    }
    let missing: Vec<&str> = cmd
        .params
        .iter()
        .filter(|p| p.required && !args.iter().any(|w| w.text == p.flag))
        .map(|p| p.flag.as_str())
        .collect();
    if missing.is_empty() {
        String::new()
    } else {
        format!("  needs {}", missing.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::super::line::tests::catalog;
    use super::*;

    fn values(line: &str) -> Vec<String> {
        complete(&catalog(), line, line.len())
            .into_iter()
            .map(|c| c.value)
            .collect()
    }

    #[test]
    fn empty_line_offers_builtins_and_commands() {
        let v = values("");
        assert!(v.contains(&"undo".to_owned()));
        assert!(v.contains(&"db.stats".to_owned()));
        assert!(v.contains(&"io.read_bookshelf".to_owned()));
    }

    #[test]
    fn command_ids_complete_by_prefix_with_a_description() {
        let c = catalog();
        let got = complete(&c, "db.s", 4);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].value, "db.stats");
        assert_eq!(got[0].start, 0);
        assert!(
            got[0].description.starts_with("Count the live objects"),
            "{}",
            got[0].description
        );
        assert_eq!(values("zz"), Vec::<String>::new());
    }

    #[test]
    fn group_name_completes_its_children_in_the_space_form() {
        assert_eq!(values("db "), ["migrate", "stats"]);
        assert_eq!(values("db st"), ["stats"]);
    }

    #[test]
    fn param_names_come_from_the_schema_and_skip_given_ones() {
        let v = values("io.read_bookshelf --nodes a.nodes ");
        assert!(v.contains(&"--nets".to_owned()), "{v:?}");
        assert!(v.contains(&"--sclib".to_owned()), "{v:?}");
        assert!(!v.contains(&"--nodes".to_owned()), "{v:?}");
        assert_eq!(values("io.read_bookshelf --pl"), ["--pl"]);
        let c = complete(&catalog(), "io.read_bookshelf --sc", 22);
        assert!(c[0].description.contains("(required)"), "{:?}", c[0]);
    }

    #[test]
    fn enumerated_values_complete() {
        assert_eq!(values("io.write_def --def-version "), ["5.8", "6.0"]);
        assert_eq!(values("io.write_def --def-version 6"), ["6.0"]);
    }

    #[test]
    fn knob_names_complete_for_set_and_knobs() {
        let v = values("set run.see");
        assert_eq!(v, ["run.seed="]);
        let c = complete(&catalog(), "set run.see", 11);
        assert!(!c[0].space, "a name ends in `=` and the value follows");
        assert!(values("knobs diag.").iter().all(|k| k.starts_with("diag.")));
        assert_ne!(values("knobs diag.").len(), 0);
        assert_eq!(values("unset run.see"), ["run.seed"]);
    }

    #[test]
    fn the_cursor_in_the_middle_completes_the_word_before_it() {
        let c = catalog();
        let line = "db.s --x";
        let got = complete(&c, line, 4);
        assert_eq!(
            got.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(),
            ["db.stats"]
        );
    }

    #[test]
    fn paths_complete_from_the_file_system() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("one.nodes"), "").unwrap();
        std::fs::write(d.path().join("two.nets"), "").unwrap();
        std::fs::create_dir(d.path().join("sub dir")).unwrap();
        let base = format!("{}/", d.path().display());
        let v = values(&format!("io.read_bookshelf --nodes {base}o"));
        assert_eq!(v, [format!("{base}one.nodes")]);
        let v = values(&format!("save {base}s"));
        assert_eq!(v, [format!("'{base}sub dir/'")]);
    }

    #[test]
    fn highlight_covers_the_line_and_marks_kinds() {
        let c = catalog();
        let line = "io.read_bookshelf  --nodes x --bogus";
        let pieces = highlight(&c, line);
        let joined: String = pieces.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(joined, line);
        let kinds: Vec<Kind> = pieces
            .iter()
            .filter(|(_, s)| !s.trim().is_empty())
            .map(|(k, _)| *k)
            .collect();
        assert_eq!(
            kinds,
            [Kind::Command, Kind::Flag, Kind::Plain, Kind::BadFlag]
        );
        assert_eq!(highlight(&c, "undo")[0].0, Kind::Builtin);
        assert_eq!(highlight(&c, "nope")[0].0, Kind::BadCommand);
        assert_eq!(highlight(&c, "db.st")[0].0, Kind::Plain);
        assert_eq!(highlight(&c, "db stats")[2].0, Kind::Command);
        assert_eq!(highlight(&c, "").len(), 0);
    }

    #[test]
    fn hints_describe_the_command_and_what_is_missing() {
        let c = catalog();
        assert!(hint(&c, "db.stats").starts_with("  -- Count the live objects"));
        assert_eq!(hint(&c, "db.stats "), "");
        assert_eq!(
            hint(&c, "io.write_def --def-version "),
            "  one of 5.8 | 6.0"
        );
        let h = hint(&c, "io.read_bookshelf --nodes a ");
        assert!(h.starts_with("  needs "), "{h}");
        assert!(h.contains("--nets") && !h.contains("--nodes"), "{h}");
        assert!(hint(&c, "undo").contains("take back the last step"));
        assert_eq!(hint(&c, "zz"), "");
        assert_eq!(hint(&c, "db.stats \"open"), "");
        assert_eq!(hint(&c, ""), "");
    }
}
