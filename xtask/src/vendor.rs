//! Vendor name check: no tracked file may contain a vendor product name or proprietary term.
//!
//! The word list is the `tokens` list of the Vale rule `docs/vale/SC/Vendor.yml`, which is the
//! one source of truth. Every tracked text file is scanned (binary files, with a NUL byte or
//! not UTF-8, are skipped), case-insensitively and for whole words: a hit is a match whose
//! neighbours are not letters or digits, so a short name does not hit inside a longer word.
//!
//! A hit that must stay is listed in `xtask/data/vendor-allow.toml` with a path glob, the word
//! and the reason. The word `*` allows every word, for the files that hold the list itself.
//! An entry that allows nothing is an error, so the list does not grow stale.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The rule file that holds the word list.
const WORDS: &str = "docs/vale/SC/Vendor.yml";
/// The allowlist.
const ALLOW: &str = "xtask/data/vendor-allow.toml";

/// One allowlist entry.
#[derive(Debug, Deserialize)]
struct Allow {
    path: String,
    word: String,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct AllowFile {
    #[serde(default)]
    allow: Vec<Allow>,
}

/// One hit: a word at a line of a file.
#[derive(Debug, PartialEq, Eq)]
struct Hit {
    /// 1-based line number.
    line: usize,
    /// The word of the list that matched.
    word: String,
    /// The text around the match.
    excerpt: String,
}

/// The words of the `tokens:` list of a Vale rule, in order.
fn parse_words(rule: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut in_tokens = false;
    for line in rule.lines() {
        if line.trim_end() == "tokens:" {
            in_tokens = true;
        } else if in_tokens {
            let Some(item) = line.trim_start().strip_prefix("- ") else {
                break;
            };
            let w = item.trim().trim_matches(|c| c == '"' || c == '\'');
            if !w.is_empty() {
                words.push(w.to_owned());
            }
        }
    }
    if words.is_empty() {
        bail!("{WORDS} has no `tokens:` list");
    }
    Ok(words)
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// The hits of `words` in `text`, in line order.
fn find(text: &str, words: &[String]) -> Vec<Hit> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let starts: Vec<usize> = std::iter::once(0)
        .chain(
            bytes
                .iter()
                .enumerate()
                .filter(|(_, b)| **b == b'\n')
                .map(|(i, _)| i + 1),
        )
        .collect();
    let mut hits = Vec::new();
    for word in words {
        let needle = word.to_ascii_lowercase();
        let mut from = 0;
        while let Some(i) = lower[from..].find(&needle) {
            let start = from + i;
            let end = start + needle.len();
            from = start + 1;
            while !lower.is_char_boundary(from) {
                from += 1;
            }
            let before = start > 0 && is_word_byte(bytes[start - 1]);
            let after = end < bytes.len() && is_word_byte(bytes[end]);
            if before || after {
                continue;
            }
            let line = starts.partition_point(|&s| s <= start);
            hits.push(Hit {
                line,
                word: word.clone(),
                excerpt: excerpt(text, start, end),
            });
        }
    }
    hits.sort_by(|a, b| (a.line, &a.word).cmp(&(b.line, &b.word)));
    hits
}

/// The match with up to 30 bytes of context on each side, on its own line, cut at characters.
fn excerpt(text: &str, start: usize, end: usize) -> String {
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i);
    let mut a = start.saturating_sub(30).max(line_start);
    while !text.is_char_boundary(a) {
        a += 1;
    }
    let mut b = (end + 30).min(line_end);
    while !text.is_char_boundary(b) {
        b -= 1;
    }
    text[a..b].trim().to_owned()
}

/// Whether the glob `pat` matches the path `text`. `*` matches within one path segment, `**`
/// any run of characters including `/`, and `**/` also matches nothing.
fn glob(pat: &[u8], text: &[u8]) -> bool {
    match pat.first() {
        None => text.is_empty(),
        Some(b'*') if pat.starts_with(b"**") => {
            let rest = &pat[2..];
            let rest_slash = rest.strip_prefix(b"/");
            (0..=text.len())
                .any(|i| glob(rest, &text[i..]) || rest_slash.is_some_and(|r| glob(r, &text[i..])))
        }
        Some(b'*') => {
            let rest = &pat[1..];
            let seg = text.iter().position(|&b| b == b'/').unwrap_or(text.len());
            (0..=seg).any(|i| glob(rest, &text[i..]))
        }
        Some(&c) => text.first() == Some(&c) && glob(&pat[1..], &text[1..]),
    }
}

impl Allow {
    fn covers(&self, path: &str, word: &str) -> bool {
        (self.word == "*" || self.word.eq_ignore_ascii_case(word))
            && glob(self.path.as_bytes(), path.as_bytes())
    }
}

/// The hits of one file that no allowlist entry covers; `used` marks the entries that did.
fn unallowed(path: &str, hits: Vec<Hit>, allow: &[Allow], used: &mut [bool]) -> Vec<Hit> {
    let mut out = Vec::new();
    for h in hits {
        let mut covered = false;
        for (i, a) in allow.iter().enumerate() {
            if a.covers(path, &h.word) {
                used[i] = true;
                covered = true;
            }
        }
        if !covered {
            out.push(h);
        }
    }
    out
}

pub fn check(root: &Path) -> Result<()> {
    let words = parse_words(
        &std::fs::read_to_string(root.join(WORDS))
            .with_context(|| format!("cannot read {WORDS}"))?,
    )?;
    let allow: AllowFile = toml::from_str(
        &std::fs::read_to_string(root.join(ALLOW))
            .with_context(|| format!("cannot read {ALLOW}"))?,
    )
    .with_context(|| format!("invalid {ALLOW}"))?;
    if let Some(a) = allow.allow.iter().find(|a| a.reason.trim().is_empty()) {
        bail!("{ALLOW}: the entry for {} {} has no reason", a.path, a.word);
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .context("cannot run git ls-files")?;
    if !out.status.success() {
        bail!("git ls-files failed");
    }
    let mut used = vec![false; allow.allow.len()];
    let mut total = 0;
    let mut files = 0;
    for name in out.stdout.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        let name = String::from_utf8_lossy(name);
        // Symbolic links to folders, submodules and files deleted in the work tree have
        // nothing to read.
        let Ok(bytes) = std::fs::read(root.join(name.as_ref())) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        files += 1;
        for h in unallowed(&name, find(&text, &words), &allow.allow, &mut used) {
            eprintln!("vendor: {name}:{}: `{}` in `{}`", h.line, h.word, h.excerpt);
            total += 1;
        }
    }
    let mut stale = 0;
    for (a, u) in allow.allow.iter().zip(&used) {
        if !u {
            eprintln!(
                "vendor: {ALLOW}: the entry `{}` for `{}` allows nothing; remove it",
                a.path, a.word
            );
            stale += 1;
        }
    }
    if total > 0 {
        bail!(
            "{total} vendor name(s) in tracked files: reword the text or rename the identifier; \
             a name that must stay (a pragma users write, a third-party flag) goes into {ALLOW} \
             with a path glob, the word and the reason"
        );
    }
    if stale > 0 {
        bail!("{stale} stale entry(ies) in {ALLOW}");
    }
    eprintln!("vendor: ok ({files} files, {} words)", words.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words() -> Vec<String> {
        vec!["Acme".into(), "Ver di".into(), "Verdi".into()]
    }

    fn found(text: &str) -> Vec<(usize, String)> {
        find(text, &words())
            .into_iter()
            .map(|h| (h.line, h.word))
            .collect()
    }

    fn allow(path: &str, word: &str) -> Allow {
        Allow {
            path: path.into(),
            word: word.into(),
            reason: "r".into(),
        }
    }

    fn pair(line: usize, word: &str) -> (usize, String) {
        (line, word.into())
    }

    #[test]
    fn a_word_hits_with_its_line_and_any_case() {
        assert_eq!(
            found("a\nuse ACME here\nacme"),
            [pair(2, "Acme"), pair(3, "Acme")]
        );
    }

    #[test]
    fn a_word_inside_a_longer_word_does_not_hit() {
        assert_eq!(found("the verdict, acmes, xacme, acme2"), []);
        assert_eq!(found("verdict"), []);
    }

    #[test]
    fn a_word_next_to_punctuation_hits() {
        assert_eq!(
            found("(Verdi), `acme`; acme_x"),
            [pair(1, "Acme"), pair(1, "Acme"), pair(1, "Verdi")]
        );
    }

    #[test]
    fn a_phrase_hits_as_one_word() {
        assert_eq!(found("run ver di now"), [pair(1, "Ver di")]);
    }

    #[test]
    fn an_allowlisted_hit_passes_and_marks_its_entry() {
        let list = [allow("a/*.sv", "acme"), allow("b/**", "*")];
        let mut used = [false; 2];
        let hits = find("acme", &words());
        assert_eq!(unallowed("a/x.sv", hits, &list, &mut used).len(), 0);
        assert_eq!(used, [true, false]);
        let hits = find("acme", &words());
        assert_eq!(unallowed("a/sub/x.sv", hits, &list, &mut used).len(), 1);
        let hits = find("verdi", &words());
        assert_eq!(unallowed("a/x.sv", hits, &list, &mut used).len(), 1);
        let hits = find("verdi", &words());
        assert_eq!(unallowed("b/c/d.txt", hits, &list, &mut used).len(), 0);
        assert_eq!(used, [true, true]);
    }

    #[test]
    fn globs() {
        assert!(glob(b"a/**/c.rs", b"a/c.rs"));
        assert!(glob(b"a/**/c.rs", b"a/b/d/c.rs"));
        assert!(glob(b"a/*.rs", b"a/c.rs"));
        assert!(!glob(b"a/*.rs", b"a/b/c.rs"));
        assert!(glob(b"**", b"a/b"));
        assert!(!glob(b"a/c.rs", b"a/c.rsx"));
    }

    #[test]
    fn the_word_list_is_read_from_the_rule() {
        let rule = "extends: existence\ntokens:\n  - Acme\n  - 'Two Words'\nother: 1\n";
        assert_eq!(parse_words(rule).unwrap(), ["Acme", "Two Words"]);
        assert!(parse_words("extends: existence\n").is_err());
    }

    #[test]
    fn the_repository_passes() {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        check(Path::new(&dir).parent().unwrap()).unwrap();
    }
}
