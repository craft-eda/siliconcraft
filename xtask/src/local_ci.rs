//! The `Local-CI` trailer: `cargo xtask merge` writes `Local-CI: <tree>` on the head commit of a
//! batch that it pushes without `[skip ci]` (the batch changes docs inputs), after its own CI
//! run passed on exactly that tree. `cargo xtask local-ci` exits 0 when the head commit carries
//! a valid trailer for its own tree; the push workflow then skips the repeated CI run and
//! only builds the docs.
//!
//! The tree hash does not change when the message is amended, so the trailer can name it. The
//! trailer is not access control: anyone who can push to `main` can write it. It saves a
//! redundant run among trusted pushers; the nightly full run is the backstop.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The trailer key.
pub const KEY: &str = "Local-CI";

/// Whether `line` looks like a trailer (`Key: value`).
fn is_trailer(line: &str) -> bool {
    match line.split_once(':') {
        Some((k, v)) => {
            !k.is_empty()
                && k.starts_with(|c: char| c.is_ascii_alphabetic())
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && v.starts_with(' ')
                && !v.trim().is_empty()
        }
        None => false,
    }
}

/// Splits a message into its text and its last paragraph, when that is a trailer block:
/// not the subject paragraph, and every line a trailer.
fn split_trailer_block(msg: &str) -> (String, Vec<String>) {
    let text = msg.trim_end();
    let Some((head, last)) = text.rsplit_once("\n\n") else {
        return (text.to_owned(), Vec::new());
    };
    let lines: Vec<String> = last.lines().map(str::to_owned).collect();
    if !lines.is_empty() && lines.iter().all(|l| is_trailer(l)) {
        (head.to_owned(), lines)
    } else {
        (text.to_owned(), Vec::new())
    }
}

/// `msg` with the trailer `Local-CI: <tree>` as the last trailer; an earlier `Local-CI` line is
/// replaced. The text and the other trailers are kept as written.
#[must_use]
pub fn with_trailer(msg: &str, tree: &str) -> String {
    let (head, mut trailers) = split_trailer_block(msg);
    let prefix = format!("{KEY}:");
    trailers.retain(|l| !l.starts_with(&prefix));
    trailers.push(format!("{KEY}: {tree}"));
    format!("{head}\n\n{}\n", trailers.join("\n"))
}

/// Whether the trailer of `msg` names `tree`; the reason when it does not.
///
/// # Errors
/// There is no trailer, more than one, a malformed one, or one for another tree.
pub fn verify(msg: &str, tree: &str) -> std::result::Result<(), String> {
    let (_, trailers) = split_trailer_block(msg);
    let prefix = format!("{KEY}:");
    let mine: Vec<&String> = trailers.iter().filter(|l| l.starts_with(&prefix)).collect();
    let line = match mine.as_slice() {
        [] => return Err(format!("no {KEY} trailer in the last paragraph")),
        [one] => one,
        _ => return Err(format!("more than one {KEY} trailer")),
    };
    let value = line[prefix.len()..].trim();
    let hex = matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !hex {
        return Err(format!("the {KEY} value `{value}` is not a tree hash"));
    }
    if value != tree {
        return Err(format!("{KEY} names tree {value}, the commit has {tree}"));
    }
    Ok(())
}

/// `cargo xtask local-ci [--rev REV]`: fails unless `rev` carries a valid trailer for its tree.
///
/// # Errors
/// Git fails, or the trailer is missing or wrong.
pub fn run(dir: &Path, rev: &str) -> Result<()> {
    let git = |args: &[&str]| -> Result<String> {
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .context("cannot run git")?;
        if !o.status.success() {
            bail!("git {} failed", args.join(" "));
        }
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let tree = git(&["rev-parse", &format!("{rev}^{{tree}}")])?;
    let msg = git(&["log", "-1", "--format=%B", rev])?;
    match verify(&msg, tree.trim()) {
        Ok(()) => {
            eprintln!("local-ci: {rev} was checked locally (tree {})", tree.trim());
            Ok(())
        }
        Err(why) => bail!("local-ci: {rev} is not checked locally: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "ffffffffffffffffffffffffffffffffffffffff";

    fn git(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}");
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn writes_after_a_blank_line_below_the_subject() {
        assert_eq!(
            with_trailer("fix: x\n", T),
            format!("fix: x\n\n{KEY}: {T}\n")
        );
    }

    #[test]
    fn writes_after_the_body() {
        assert_eq!(
            with_trailer("fix: x\n\nbody: not a trailer block\ntext\n", T),
            format!("fix: x\n\nbody: not a trailer block\ntext\n\n{KEY}: {T}\n")
        );
    }

    #[test]
    fn joins_an_existing_trailer_block_and_replaces_an_old_trailer() {
        let m = with_trailer("fix: x\n\nbody\n\nSigned-off-by: A <a@b.c>\n", OTHER);
        let m = with_trailer(&m, T);
        assert_eq!(
            m,
            format!("fix: x\n\nbody\n\nSigned-off-by: A <a@b.c>\n{KEY}: {T}\n")
        );
        assert_eq!(verify(&m, T), Ok(()));
    }

    #[test]
    fn a_written_trailer_verifies_for_its_tree_only() {
        let m = with_trailer("feat: y\n\nbody\n", T);
        assert_eq!(verify(&m, T), Ok(()));
        assert!(verify(&m, OTHER).unwrap_err().contains("names tree"));
    }

    #[test]
    fn missing_malformed_and_misplaced_trailers_fail() {
        assert!(
            verify("fix: x\n\nbody\n", T)
                .unwrap_err()
                .contains("no Local-CI")
        );
        // In the subject paragraph or in the middle of the text: not a trailer.
        let none = |m: String| verify(&m, T).unwrap_err();
        assert!(none(format!("{KEY}: {T}\n")).contains("no Local-CI"));
        assert!(none(format!("fix: x\n\n{KEY}: {T}\n\nmore text\n")).contains("no Local-CI"));
        assert!(none(format!("fix: x\n\ntext {KEY}: {T}\n")).contains("no Local-CI"));
        // Malformed values.
        for bad in ["", "abc", "XYZ", &T.to_uppercase(), &format!("{T}0")] {
            let m = format!("fix: x\n\n{KEY}: {bad}\n");
            let e = verify(&m, T).unwrap_err();
            assert!(
                e.contains("is not a tree hash") || e.contains("no Local-CI"),
                "{bad:?}: {e}"
            );
        }
        for bad in ["abc", "XYZ", T.to_uppercase().as_str()] {
            let m = format!("fix: x\n\n{KEY}: {bad}\n");
            assert!(
                verify(&m, T).unwrap_err().contains("is not a tree hash"),
                "{bad:?}"
            );
        }
        let e = verify(&format!("fix: x\n\n{KEY}:{T}\n"), T).unwrap_err();
        assert!(e.contains("no Local-CI"), "{e}");
        // Two trailers.
        let two = format!("fix: x\n\n{KEY}: {T}\n{KEY}: {T}\n");
        assert!(verify(&two, T).unwrap_err().contains("more than one"));
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        git(d.path(), &["init", "-q", "-b", "main"]);
        git(d.path(), &["config", "user.name", "t"]);
        git(d.path(), &["config", "user.email", "t@t"]);
        d
    }

    fn commit(d: &Path, file: &str, msg: &str) {
        std::fs::write(d.join(file), msg).unwrap();
        git(d, &["add", "."]);
        git(d, &["commit", "-q", "--allow-empty", "-m", msg]);
    }

    #[test]
    fn the_head_commit_is_judged_by_its_own_tree() {
        let d = repo();
        let p = d.path();
        commit(p, "a", "feat: a");
        // A valid trailer on a commit that is not the head does not carry over.
        let tree = git(p, &["rev-parse", "HEAD^{tree}"]);
        git(
            p,
            &[
                "commit",
                "-q",
                "--amend",
                "-m",
                &with_trailer("feat: a", &tree),
            ],
        );
        assert!(run(p, "HEAD").is_ok());
        commit(p, "b", "feat: b");
        let err = run(p, "HEAD").unwrap_err().to_string();
        assert!(err.contains("no Local-CI"), "{err}");
        assert!(run(p, "HEAD~1").is_ok());
        // A trailer for another tree fails.
        git(
            p,
            &[
                "commit",
                "-q",
                "--amend",
                "-m",
                &with_trailer("feat: b", &tree),
            ],
        );
        let err = run(p, "HEAD").unwrap_err().to_string();
        assert!(err.contains("names tree"), "{err}");
        // Amending the message to the right tree passes: the tree is unchanged by the amend.
        let tree2 = git(p, &["rev-parse", "HEAD^{tree}"]);
        git(
            p,
            &[
                "commit",
                "-q",
                "--amend",
                "-m",
                &with_trailer("feat: b", &tree2),
            ],
        );
        assert!(run(p, "HEAD").is_ok());
        // A new tree under the same message fails.
        std::fs::write(p.join("c"), "c").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "--amend", "--no-edit"]);
        assert!(run(p, "HEAD").is_err());
    }
}
