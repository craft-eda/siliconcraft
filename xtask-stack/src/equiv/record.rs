//! `cargo xtask equiv record|check`: the recorded slang AST JSON of the reader cases.
//!
//! The cases are `crates/sc-equiv-rtl/tests/rtl/read_*.sv`, written from the IEEE text; the
//! worker's `--ast-json` mode (one bundle per case, the case name as top) gives the JSON stored
//! in `tests/ast/`. `check` compares the canonical dump of a fresh run with the stored one, not
//! the bytes.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::frontend::{Case, Worker, case_bundle, load_cases_in};

/// The own RTL cases of the reader, relative to the workspace root.
pub const RTL_DIR: &str = "crates/sc-equiv-rtl/tests/rtl";
/// The recorded AST JSON of the cases.
pub const AST_DIR: &str = "crates/sc-equiv-rtl/tests/ast";

/// The cases of which a second run is recorded too (`<case>.again.json`), so a test can show that
/// two runs of the worker read to the same dump.
pub const AGAIN: &[&str] = &["read_comb"];

fn ast_path(root: &Path, case: &str) -> PathBuf {
    root.join(AST_DIR).join(format!("{case}.json"))
}

fn again_path(root: &Path, case: &str) -> PathBuf {
    root.join(AST_DIR).join(format!("{case}.again.json"))
}

/// Runs the worker's `--ast-json` mode on `case` and returns the JSON; a worker error is an error.
pub fn run_case(worker: &Worker, case: &Case) -> Result<Vec<u8>> {
    let run = worker.ast_json(&case_bundle(case, false))?;
    if run.exit != 0 {
        bail!(
            "{}: the worker ended with {}: {}",
            case.name,
            run.exit,
            run.stderr.trim()
        );
    }
    Ok(run.json)
}

/// Writes the JSON of every case (or of `only`), and the second run of the cases of [`AGAIN`].
pub fn record(root: &Path, only: Option<&str>) -> Result<()> {
    let worker = Worker::from_env()?;
    std::fs::create_dir_all(root.join(AST_DIR))?;
    for case in load_cases_in(&root.join(RTL_DIR), only)? {
        let json = run_case(&worker, &case)?;
        let path = ast_path(root, &case.name);
        std::fs::write(&path, &json).with_context(|| format!("writing {}", path.display()))?;
        println!("record: {} ({} bytes)", case.name, json.len());
        if AGAIN.contains(&case.name.as_str()) {
            let again = run_case(&worker, &case)?;
            let path = again_path(root, &case.name);
            std::fs::write(&path, &again).with_context(|| format!("writing {}", path.display()))?;
        }
    }
    Ok(())
}

/// The canonical dump of the AST JSON `json`, or the codes and messages of the reader.
pub fn dump(json: &[u8]) -> Result<String> {
    match sc_equiv_rtl::json::read(json) {
        Ok((ast, _)) => Ok(ast.canonical_dump()),
        Err(diags) => bail!(
            "the reader refuses the JSON: {}",
            diags
                .iter()
                .map(|d| format!("{} {}", d.code().as_str(), d.message))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    }
}

/// The 1-based number and the two texts of the first line in which `left` and `right` differ.
pub fn first_difference_line<'t>(
    left: &'t str,
    right: &'t str,
) -> Option<(usize, &'t str, &'t str)> {
    let mut lines_left = left.lines();
    let mut lines_right = right.lines();
    let mut number = 0;
    loop {
        number += 1;
        match (lines_left.next(), lines_right.next()) {
            (None, None) => return None,
            (l, r) if l == r => {}
            (l, r) => return Some((number, l.unwrap_or("<end>"), r.unwrap_or("<end>"))),
        }
    }
}

/// Runs the worker again on every case and compares the canonical dump of the fresh JSON with
/// the dump of each recorded file. The bytes need not be equal; the dump holds no address.
pub fn check(root: &Path) -> Result<()> {
    let worker = Worker::from_env()?;
    let mut failures = Vec::new();
    let mut compared = 0;
    for case in load_cases_in(&root.join(RTL_DIR), None)? {
        let fresh = dump(&run_case(&worker, &case)?)
            .with_context(|| format!("{}: fresh run", case.name))?;
        let mut files = vec![ast_path(root, &case.name)];
        if AGAIN.contains(&case.name.as_str()) {
            files.push(again_path(root, &case.name));
        }
        for path in files {
            let stored = std::fs::read(&path)
                .with_context(|| format!("reading {} (run `equiv record`)", path.display()))?;
            let stored = dump(&stored).with_context(|| path.display().to_string())?;
            compared += 1;
            if let Some((line, new, old)) = first_difference_line(&fresh, &stored) {
                failures.push(format!(
                    "{}: the fresh dump differs from {} at line {line}: `{new}` against `{old}`",
                    case.name,
                    path.display()
                ));
            }
        }
    }
    for f in &failures {
        eprintln!("equiv check: {f}");
    }
    if !failures.is_empty() {
        bail!("{} recorded files differ", failures.len());
    }
    println!("equiv check: {compared} recorded files read to the dump of a fresh run");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_difference_names_the_line() {
        assert_eq!(first_difference_line("a\nb\n", "a\nb\n"), None);
        assert_eq!(
            first_difference_line("a\nb\n", "a\nc\n"),
            Some((2, "b", "c"))
        );
        assert_eq!(
            first_difference_line("a\n", "a\nb\n"),
            Some((2, "<end>", "b"))
        );
    }

    #[test]
    fn dump_refuses_what_the_reader_refuses() {
        let e = dump(b"[1]").unwrap_err().to_string();
        assert!(e.contains("EQV0104"), "{e}");
    }
}
