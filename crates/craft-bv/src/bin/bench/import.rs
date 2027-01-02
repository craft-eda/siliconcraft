//! `bench import DIR`: copies the files of the regression suite of Bitwuzla that this crate can
//! read into `DIR`, as a second set. Nothing of them is recorded in the repository.

use std::path::{Path, PathBuf};

use craft_bv::parse::parse;

use crate::args::Args;

/// Text of files that only Bitwuzla reads: options and operators that the other solver refuses, so
/// that a failure of the run means a wrong answer and not a foreign file.
const BITWUZLA_ONLY: [&str; 4] = ["interpolant", "limit-per", "limit_per", "bvred"];

/// Files above this size are left out: the set is for a few seconds each.
const MAX_BYTES: u64 = 1 << 20;

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().is_some_and(|e| e == "smt2") {
            out.push(p);
        }
    }
}

/// The number of `(check-sat)` commands outside of comments and strings.
fn check_sats(text: &str) -> usize {
    text.lines()
        .map(|l| l.split(';').next().unwrap_or(""))
        .map(|l| l.matches("(check-sat").count() + l.matches("(check-sat-assuming").count())
        .sum::<usize>()
}

/// True when `text` is a file of this set: the logic `QF_BV`, one `check-sat`, and a script that
/// the parser of this crate reads.
pub(crate) fn selected(text: &str) -> bool {
    let nocomment: String = text
        .lines()
        .map(|l| l.split(';').next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    nocomment.contains("(set-logic QF_BV)")
        && check_sats(text) == 1
        && !nocomment.contains("(check-sat-assuming")
        && !BITWUZLA_ONLY.iter().any(|k| nocomment.contains(k))
        && parse(text).is_ok()
}

pub(crate) fn main(args: &[String]) -> Result<bool, String> {
    let a = Args::new(args, &["from"])?;
    let [dir] = &a.plain[..] else {
        return Err("usage: bench import DIR [--from SOURCE]".into());
    };
    let from = a
        .get("from")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("SC_BITWUZLA_TESTS").map(PathBuf::from))
        .ok_or("SC_BITWUZLA_TESTS is not set; use the shell `smt`")?;
    let mut files = Vec::new();
    walk(&from, &mut files);
    std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
    let (mut taken, mut total) = (0, 0);
    for p in &files {
        total += 1;
        // `perr` files are scripts that a parser must refuse.
        let refused = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.contains("perr"));
        if refused || p.metadata().is_ok_and(|m| m.len() > MAX_BYTES) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(p) else {
            continue;
        };
        if !selected(&text) {
            continue;
        }
        let rel = p.strip_prefix(&from).unwrap_or(p);
        let parent = rel
            .parent()
            .and_then(|d| d.to_str())
            .unwrap_or("")
            .replace(['/', '_', ' '], "-");
        let stem = rel
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("f")
            .replace('_', "-");
        let family = if parent.is_empty() {
            "top".into()
        } else {
            parent
        };
        let dest = Path::new(dir).join(format!("import-{family}_{stem}.smt2"));
        std::fs::write(&dest, text).map_err(|e| format!("{}: {e}", dest.display()))?;
        taken += 1;
    }
    println!("{taken} of {total} files in {dir}");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "(set-logic QF_BV)(declare-const x (_ BitVec 4))(assert (= x #x1))(check-sat)";

    #[test]
    fn a_file_needs_the_logic_one_check_and_a_readable_script() {
        assert!(selected(OK));
        assert!(!selected(&OK.replace("QF_BV", "QF_ABV")));
        assert!(!selected(&format!("{OK}(check-sat)")));
        assert!(!selected(&OK.replace("(check-sat)", "")));
        assert!(!selected(&OK.replace("(assert", "(push 1)(assert")));
        assert!(!selected(&format!(
            "(set-option :produce-interpolants true)\n{OK}"
        )));
        assert!(!selected(
            &format!("{OK}; x\n(get-interpolant)")
                .replace("(check-sat)", "(get-interpolant) (check-sat)")
        ));
        // A check-sat in a comment is not one.
        assert!(selected(&format!("; (check-sat)\n{OK}")));
    }
}
