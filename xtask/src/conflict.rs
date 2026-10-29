//! Merge conflict marker check: no tracked text file may contain the marker lines that git
//! writes into a file with an unresolved merge.
//!
//! A line is a marker when it starts with `<<<<<<< `, `>>>>>>> ` or `||||||| ` (seven characters
//! and a space). A line that is exactly `=======` is also a Markdown and reStructuredText
//! heading underline, so it counts only in a file that has a `<<<<<<<` or `>>>>>>>` marker line
//! as well. Binary files (a NUL byte, or not UTF-8) are skipped. No tracked file needs an
//! exclusion.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// One marker line.
#[derive(Debug, PartialEq, Eq)]
struct Hit {
    /// 1-based line number.
    line: usize,
    text: String,
}

/// The marker lines of `text`, in order.
fn find(text: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut bare = Vec::new();
    let mut open_or_close = false;
    for (i, line) in text.lines().enumerate() {
        let hit = Hit {
            line: i + 1,
            text: line.to_owned(),
        };
        if line.starts_with("<<<<<<< ") || line.starts_with(">>>>>>> ") {
            open_or_close = true;
            hits.push(hit);
        } else if line.starts_with("||||||| ") {
            hits.push(hit);
        } else if line == "=======" {
            bare.push(hit);
        }
    }
    if open_or_close {
        hits.extend(bare);
        hits.sort_by_key(|h| h.line);
    }
    hits
}

pub fn check(root: &Path) -> Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .context("cannot run git ls-files")?;
    if !out.status.success() {
        bail!("git ls-files failed");
    }
    let mut total = 0;
    let mut files = 0;
    for name in out.stdout.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        let name = String::from_utf8_lossy(name);
        let path = root.join(name.as_ref());
        // Symbolic links to folders, submodules and files deleted in the work tree have
        // nothing to read.
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        files += 1;
        for h in find(&text) {
            eprintln!("conflict: {name}:{}: {}", h.line, h.text);
            total += 1;
        }
    }
    if total > 0 {
        bail!("{total} merge conflict marker line(s) in tracked files");
    }
    eprintln!("conflict: ok ({files} files)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<usize> {
        find(text).iter().map(|h| h.line).collect()
    }

    #[test]
    fn full_block_is_caught() {
        let text = [
            "before",
            "<<<<<<< HEAD",
            "ours",
            "=======",
            "theirs",
            ">>>>>>> branch",
            "after",
        ]
        .join("\n");
        assert_eq!(lines(&text), [2, 4, 6]);
    }

    #[test]
    fn diff3_block_is_caught() {
        let text = [
            "<<<<<<< HEAD",
            "ours",
            "||||||| parent of abc (subject)",
            "base",
            "=======",
            "theirs",
            ">>>>>>> abc (subject)",
        ]
        .join("\n");
        assert_eq!(lines(&text), [1, 3, 5, 7]);
        assert_eq!(lines("x\n||||||| base\ny"), [2]);
    }

    #[test]
    fn setext_underline_passes() {
        assert_eq!(lines("Title\n=======\n\ntext\n"), Vec::<usize>::new());
        assert_eq!(lines("Title\n=======\n\nSub\n---\n"), Vec::<usize>::new());
    }

    #[test]
    fn near_misses_pass() {
        // Indented, too short, no space after the marker, or longer than seven characters.
        for l in [
            " <<<<<<< x",
            "<<<<<< x",
            "<<<<<<<x",
            "<<<<<<<< x",
            "======== ",
            " =======",
        ] {
            assert_eq!(lines(l), Vec::<usize>::new(), "{l:?}");
        }
    }
}
