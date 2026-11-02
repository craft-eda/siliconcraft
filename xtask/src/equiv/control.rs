//! `cargo xtask equiv control`: the plain slang driver against the worker's `--ast-json` mode.
//!
//! The driver (`slang` of `SC_EQUIV_TOOLS`) runs with the flags of the page
//! `design/equivalence-check/slang-settings`, the worker with the bundle of the case. Both JSON
//! outputs are read by the reader of `sc-equiv-rtl` and their canonical dumps must be equal, so
//! the settings of the page are the settings of the worker as far as the AST shows. The cases
//! are the RTL cases of the frontend (`crates/sc-frontend/tests/rtl`) and the reader cases
//! (`crates/sc-equiv-rtl/tests/rtl`); a case with a header or other slang options than the
//! defaults cannot be read by the driver from the flags and is left out.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::record::{RTL_DIR as EQUIV_RTL_DIR, dump, first_difference_line};
use crate::frontend::ast::{controlled, driver_args, driver_path, without_additions};
use crate::frontend::{Case, Worker, case_bundle, load_cases_in};

/// The frontend cases, relative to the workspace root.
const FRONTEND_RTL_DIR: &str = crate::frontend::RTL_DIR;

/// Runs the plain driver on `case` and returns the text of its `ast.json`, or `None` if the
/// driver wrote none (a file it cannot open).
fn driver_json(driver: &str, case: &Case) -> Result<Option<Vec<u8>>> {
    let dir = tempfile::tempdir()?;
    let mut files = Vec::new();
    for (path, text) in &case.sources {
        if let Some(parent) = Path::new(path).parent() {
            std::fs::create_dir_all(dir.path().join(parent))?;
        }
        std::fs::write(dir.path().join(path), text)?;
        files.push(path.clone());
    }
    // The driver exits non-zero for a design with errors and still writes the JSON.
    Command::new(driver)
        .args(driver_args(&case.name, &files))
        .current_dir(dir.path())
        .env_clear()
        .env("LC_ALL", "C")
        .output()
        .with_context(|| format!("starting {driver}"))?;
    Ok(std::fs::read(dir.path().join("ast.json")).ok())
}

/// Compares the driver with the worker on the cases.
pub fn run(root: &Path, only: Option<&str>, keep: Option<&Path>) -> Result<()> {
    let worker = Worker::from_env()?;
    let driver = driver_path()?;
    let mut cases = load_cases_in(&root.join(FRONTEND_RTL_DIR), None)?;
    cases.extend(load_cases_in(&root.join(EQUIV_RTL_DIR), None)?);
    cases.retain(|c| only.is_none_or(|o| o == c.name));
    let mut failures = Vec::new();
    let mut compared = 0usize;
    let mut skipped = Vec::new();
    for case in cases.iter().filter(|c| controlled(c)) {
        let Some(theirs) = driver_json(&driver, case)? else {
            skipped.push(case.name.clone());
            continue;
        };
        let ours = worker.ast_json(&case_bundle(case, false))?;
        if let Some(dir) = keep {
            std::fs::create_dir_all(dir)?;
            std::fs::write(dir.join(format!("{}.driver.json", case.name)), &theirs)?;
            std::fs::write(dir.join(format!("{}.worker.json", case.name)), &ours.json)?;
        }
        let (theirs, ours) = match (dump(&theirs), dump(&without_additions(&ours.json))) {
            (Ok(t), Ok(o)) => (t, o),
            (t, o) => {
                for (who, r) in [("driver", t), ("worker", o)] {
                    if let Err(e) = r {
                        failures.push(format!("{}: {who}: {e}", case.name));
                    }
                }
                continue;
            }
        };
        compared += 1;
        if let Some(dir) = keep {
            std::fs::write(dir.join(format!("{}.driver.dump", case.name)), &theirs)?;
            std::fs::write(dir.join(format!("{}.worker.dump", case.name)), &ours)?;
        }
        if let Some((line, d, w)) = first_difference_line(&theirs, &ours) {
            failures.push(format!(
                "{}: the dumps differ at line {line}: driver `{d}`, worker `{w}`",
                case.name
            ));
        }
    }
    if compared == 0 {
        bail!("the control found no case to compare");
    }
    if skipped.len() > 3 {
        failures.push(format!("the driver wrote no JSON for {skipped:?}"));
    }
    for f in &failures {
        eprintln!("equiv control: {f}");
    }
    if !failures.is_empty() {
        bail!(
            "{} cases differ between the driver and the worker",
            failures.len()
        );
    }
    println!(
        "equiv control: {compared} cases read to the same dump from the driver and the worker ({} without driver JSON)",
        skipped.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The driver flags (backticked `--flag`) in the tables of the page that are always applied
    /// or are the translate-off formats.
    fn page_flags() -> Vec<String> {
        let text = std::fs::read_to_string(
            crate::workspace_root()
                .join("docs/site/src/content/docs/design/equivalence-check/slang-settings.md"),
        )
        .unwrap();
        let mut flags = Vec::new();
        let mut in_table = false;
        for line in text.lines() {
            if line.starts_with("## ") {
                in_table = line == "## Settings that are always applied";
            }
            // The translate-off table lists the six flags.
            if in_table || line.contains("| `--translate-off-format ") {
                let cols: Vec<&str> = line.split('|').collect();
                if let Some(last) = cols.get(cols.len().saturating_sub(2)) {
                    for part in last.split('`').skip(1).step_by(2) {
                        if part.starts_with("--") || part.starts_with("-D ") {
                            flags.push(part.to_owned());
                        }
                    }
                }
            }
        }
        flags
    }

    #[test]
    fn control_flags_cover_every_settings_row() {
        let flags = page_flags();
        assert!(flags.len() >= 11, "{flags:?}");
        let joined = driver_args("top", &["a.sv".to_owned()]).join(" ");
        for f in &flags {
            assert!(
                joined.contains(f.as_str()),
                "the control lacks `{f}`: {joined}"
            );
        }
    }
}
