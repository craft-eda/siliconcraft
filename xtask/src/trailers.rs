//! AI attribution check: no commit message reachable from HEAD may carry a
//! `Co-Authored-By` trailer naming Claude or Anthropic, or a `Claude-Session` trailer.
//!
//! One `git log` call lists all commits. In a shallow clone only the fetched commits exist;
//! the check reports how many it scanned and does not fail because of the missing history.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Record separator and field separator of the log format.
const RS: char = '\x1e';
const FS: char = '\x1f';

/// One commit with an attribution line.
#[derive(Debug, PartialEq, Eq)]
struct Hit {
    hash: String,
    subject: String,
    line: String,
}

/// Whether `line` is an AI attribution trailer.
fn is_attribution(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    l.starts_with("claude-session:")
        || (l.starts_with("co-authored-by:") && (l.contains("claude") || l.contains("anthropic")))
}

/// The commits of `log` (format `RS hash FS subject FS body`) and their attribution lines.
/// Returns the number of commits scanned and the hits.
fn scan(log: &str) -> (usize, Vec<Hit>) {
    let mut count = 0;
    let mut hits = Vec::new();
    for rec in log.split(RS).filter(|r| !r.trim().is_empty()) {
        let mut f = rec.splitn(3, FS);
        let hash = f.next().unwrap_or("").trim();
        let subject = f.next().unwrap_or("");
        let body = f.next().unwrap_or("");
        count += 1;
        for line in body.lines().filter(|l| is_attribution(l)) {
            hits.push(Hit {
                hash: hash.to_owned(),
                subject: subject.to_owned(),
                line: line.to_owned(),
            });
        }
    }
    (count, hits)
}

pub fn check(root: &Path) -> Result<()> {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .context("cannot run git")
    };
    let out = git(&["log", "--format=%x1e%h%x1f%s%x1f%b", "HEAD"])?;
    if !out.status.success() {
        bail!("git log failed");
    }
    let (count, hits) = scan(&String::from_utf8_lossy(&out.stdout));
    let shallow = git(&["rev-parse", "--is-shallow-repository"])?;
    let note = if String::from_utf8_lossy(&shallow.stdout).trim() == "true" {
        " (shallow clone, older history not available)"
    } else {
        ""
    };
    for h in &hits {
        eprintln!("trailers: {} {}: {}", h.hash, h.subject, h.line);
    }
    if !hits.is_empty() {
        bail!("{} AI attribution line(s) in commit messages", hits.len());
    }
    eprintln!("trailers: ok ({count} commits checked{note})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(subject: &str, body: &str) -> String {
        format!("{RS}abc1234{FS}{subject}{FS}{body}")
    }

    #[test]
    fn claude_co_author_fails() {
        let (n, hits) = scan(&log("feat: x", "Text\n\nCo-Authored-By: Claude <a@b.c>\n"));
        assert_eq!(n, 1);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].hash, "abc1234");
        assert_eq!(hits[0].subject, "feat: x");
        assert_eq!(hits[0].line, "Co-Authored-By: Claude <a@b.c>");
    }

    #[test]
    fn anthropic_co_author_fails_in_any_case() {
        let (_, hits) = scan(&log("s", "co-authored-by: Bot <noreply@anthropic.com>"));
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn session_trailer_fails() {
        let (_, hits) = scan(&log("s", "Claude-Session: https://claude.ai/code/x"));
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn human_co_author_passes() {
        let (_, hits) = scan(&log("s", "Co-Authored-By: Jane Doe <jane@example.org>"));
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn claude_word_outside_trailer_passes() {
        let (n, hits) = scan(&log(
            "docs: mention Claude",
            "We ask claude to review.\nThanks to Anthropic for the idea.",
        ));
        assert_eq!(n, 1);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn counts_every_commit() {
        let text = format!("{}{}", log("a", "x\n"), log("b", "Claude-Session: y\n"));
        let (n, hits) = scan(&text);
        assert_eq!((n, hits.len()), (2, 1));
    }
}
