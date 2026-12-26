//! The rows of a sweep as they finish: the head and the rows file of the run folder.
//!
//! A sweep writes `sweep-head.json` (the result file without rows, with every planned design in
//! `missing`) when it starts and appends one line to `rows.jsonl` when a design ends. A run of
//! the same commit in the same folder (`--resume`) takes those rows and runs the designs that
//! have none. A sweep that was stopped (the machine was lost, the emergency stop) is turned into
//! its result file by [`assemble`] from the two files alone, with the designs that have no row
//! in `missing`. `--after-row` runs a command after each row, so a machine that is lost has
//! already handed over what it finished.

use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::{Row, Sweep};

/// The head of a sweep: its result file without rows.
pub(crate) const HEAD: &str = "sweep-head.json";

/// The rows of a sweep, one JSON object a line, in the order they finished.
pub(crate) const ROWS: &str = "rows.jsonl";

/// Writes the head of `sweep` into the run folder `dir`; rows and issues are left out.
///
/// # Errors
/// The file cannot be written.
pub(crate) fn write_head(dir: &Path, sweep: &Sweep) -> Result<()> {
    let mut head = sweep.clone();
    head.rows.clear();
    head.issues.clear();
    std::fs::write(dir.join(HEAD), head.text()?).with_context(|| format!("writing {HEAD}"))
}

/// The head of the run folder, `None` when it has none.
///
/// # Errors
/// The file is there and does not parse.
pub(crate) fn read_head(dir: &Path) -> Result<Option<Sweep>> {
    let path = dir.join(HEAD);
    match std::fs::read_to_string(&path) {
        Ok(t) => Ok(Some(
            Sweep::parse(&t).with_context(|| format!("reading {}", path.display()))?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The rows of the run folder in the order they finished. A last line that does not parse is a
/// row cut off by a stop and is left out with a note; any other bad line is an error.
///
/// # Errors
/// The file cannot be read or a line in the middle does not parse.
pub(crate) fn read_rows(dir: &Path) -> Result<Vec<Row>> {
    let path = dir.join(ROWS);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut rows = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        match serde_json::from_str::<Row>(line) {
            Ok(r) => rows.push(r),
            Err(_) if i + 1 == lines.len() => {
                println!(
                    "note: the last line of {} is cut off and is left out",
                    path.display()
                );
            }
            Err(e) => bail!("{} line {}: {e}", path.display(), i + 1),
        }
    }
    Ok(rows)
}

/// Appends a row to the rows file of the run folder.
///
/// # Errors
/// The row cannot be written.
pub(crate) fn append_row(dir: &Path, row: &Row) -> Result<()> {
    let mut line = serde_json::to_string(row).context("writing a row")?;
    line.push('\n');
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(ROWS))
        .with_context(|| format!("opening {ROWS}"))?;
    f.write_all(line.as_bytes())
        .with_context(|| format!("writing {ROWS}"))
}

/// Runs `command` with `sh -c` in `cwd` after a row; `SC_ROWS_DIR` is the run folder. A command
/// that fails or cannot start is a note, never an error: the sweep goes on.
pub(crate) fn after_row(command: &str, cwd: &Path, dir: &Path) {
    match Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .env("SC_ROWS_DIR", dir)
        .status()
    {
        Ok(s) if s.success() => {}
        Ok(s) => println!("note: --after-row ended with {s}"),
        Err(e) => println!("note: --after-row did not start: {e}"),
    }
}

/// Fails unless the run folder with `head` is of the sweep that is about to run: the commit,
/// the tree state, the target and the thread count are the same.
///
/// # Errors
/// The first difference.
pub(crate) fn check_resume(
    head: &Sweep,
    commit: &str,
    dirty: bool,
    target: &str,
    threads: u32,
) -> Result<()> {
    if head.siliconcraft_commit != commit || head.siliconcraft_dirty != dirty {
        bail!(
            "--resume: the rows in the run folder are of commit {}{}, this is {}{}",
            head.siliconcraft_commit,
            if head.siliconcraft_dirty {
                " (dirty)"
            } else {
                ""
            },
            commit,
            if dirty { " (dirty)" } else { "" },
        );
    }
    if head.target_id != target || head.threads != threads {
        bail!(
            "--resume: the rows in the run folder are of the target {} at {} threads, this is {} at {}",
            head.target_id,
            head.threads,
            target,
            threads
        );
    }
    Ok(())
}

/// The rows in the order of `planned` (the design ids of the sweep); a row that is not in the
/// list follows, in the order it came.
pub(crate) fn in_plan_order(mut rows: Vec<Row>, planned: &[String]) -> Vec<Row> {
    rows.sort_by_key(|r| {
        planned
            .iter()
            .position(|p| *p == r.design_id)
            .unwrap_or(usize::MAX)
    });
    rows
}

/// The planned designs that have no row.
pub(crate) fn unfinished(planned: &[String], rows: &[Row]) -> Vec<String> {
    planned
        .iter()
        .filter(|p| !rows.iter().any(|r| r.design_id == **p))
        .cloned()
        .collect()
}

/// The result of a stopped sweep: the head with the rows of the rows file, in plan order, and
/// the planned designs without a row in `missing`.
///
/// # Errors
/// No head in the folder, or an unreadable file.
pub(crate) fn assemble(dir: &Path) -> Result<Sweep> {
    let mut sweep = read_head(dir)?.with_context(|| {
        format!(
            "{} has no {HEAD}: the sweep did not start there",
            dir.display()
        )
    })?;
    let planned = std::mem::take(&mut sweep.missing);
    let rows = in_plan_order(read_rows(dir)?, &planned);
    sweep.missing = unfinished(&planned, &rows);
    sweep.rows = rows;
    Ok(sweep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulp::pnr::Row;

    fn row(id: &str) -> Row {
        let mut r = Row::blank(id, 1);
        r.until = Some("synth".to_owned());
        r
    }

    #[test]
    fn rows_are_read_back_in_the_order_they_finished() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(read_rows(t.path()).unwrap(), []);
        append_row(t.path(), &row("pulp/b.y")).unwrap();
        append_row(t.path(), &row("pulp/a.x")).unwrap();
        let got = read_rows(t.path()).unwrap();
        assert_eq!(
            got.iter().map(|r| r.design_id.as_str()).collect::<Vec<_>>(),
            ["pulp/b.y", "pulp/a.x"]
        );
        assert_eq!(got[0].until.as_deref(), Some("synth"));
    }

    #[test]
    fn a_cut_off_last_line_is_left_out_and_a_bad_middle_line_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        append_row(t.path(), &row("pulp/a.x")).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(t.path().join(ROWS))
            .unwrap();
        f.write_all(b"{\"design_id\": \"pulp/b.y\", \"cel").unwrap();
        assert_eq!(read_rows(t.path()).unwrap().len(), 1);
        f.write_all(b"\n").unwrap();
        append_row(t.path(), &row("pulp/c.z")).unwrap();
        let e = read_rows(t.path()).unwrap_err().to_string();
        assert!(e.contains("rows.jsonl line 2"), "{e}");
    }

    #[test]
    fn the_resume_needs_the_same_commit_tree_target_and_threads() {
        let mut head = crate::pulp::pnr::tests::sweep();
        head.siliconcraft_commit = "abc".to_owned();
        head.siliconcraft_dirty = false;
        head.target_id = "sc-pnr-sky130".to_owned();
        head.threads = 8;
        check_resume(&head, "abc", false, "sc-pnr-sky130", 8).unwrap();
        let e = check_resume(&head, "def", false, "sc-pnr-sky130", 8).unwrap_err();
        assert_eq!(
            e.to_string(),
            "--resume: the rows in the run folder are of commit abc, this is def"
        );
        let e = check_resume(&head, "abc", true, "sc-pnr-sky130", 8).unwrap_err();
        assert!(e.to_string().contains("this is abc (dirty)"), "{e}");
        let e = check_resume(&head, "abc", false, "sc-pnr-sky130", 4).unwrap_err();
        assert!(
            e.to_string()
                .contains("at 8 threads, this is sc-pnr-sky130 at 4"),
            "{e}"
        );
    }

    #[test]
    fn a_stopped_sweep_is_assembled_with_its_missing_designs() {
        let t = tempfile::tempdir().unwrap();
        let mut head = crate::pulp::pnr::tests::sweep();
        head.rows.clear();
        head.missing = ["pulp/a.x", "pulp/b.y", "pulp/c.z"]
            .map(str::to_owned)
            .to_vec();
        write_head(t.path(), &head).unwrap();
        // Finished out of the plan order, as with two jobs at once.
        append_row(t.path(), &row("pulp/c.z")).unwrap();
        append_row(t.path(), &row("pulp/a.x")).unwrap();
        let s = assemble(t.path()).unwrap();
        assert_eq!(
            s.rows
                .iter()
                .map(|r| r.design_id.as_str())
                .collect::<Vec<_>>(),
            ["pulp/a.x", "pulp/c.z"]
        );
        assert_eq!(s.missing, ["pulp/b.y"]);
        // The head file never holds rows.
        assert_eq!(read_head(t.path()).unwrap().unwrap().rows, []);
        let e = assemble(&t.path().join("none")).unwrap_err().to_string();
        assert!(e.contains("did not start"), "{e}");
    }

    #[test]
    fn a_restart_runs_the_designs_without_a_row_and_keeps_the_order_of_the_plan() {
        let planned: Vec<String> = ["pulp/a.x", "pulp/b.y", "pulp/c.z", "pulp/d.w"]
            .map(str::to_owned)
            .to_vec();
        // The first attempt finished the third and the first design before the machine was lost.
        let first = vec![row("pulp/c.z"), row("pulp/a.x")];
        let todo = unfinished(&planned, &first);
        assert_eq!(todo, ["pulp/b.y", "pulp/d.w"]);
        // The second attempt runs those and the result has all four in the order of the plan.
        let second: Vec<Row> = todo.iter().map(|i| row(i)).collect();
        let all = in_plan_order(first.into_iter().chain(second).collect(), &planned);
        assert_eq!(
            all.iter().map(|r| r.design_id.as_str()).collect::<Vec<_>>(),
            planned
        );
        assert_eq!(unfinished(&planned, &all), Vec::<String>::new());
    }

    #[test]
    fn the_hook_runs_in_the_folder_with_the_run_folder_in_its_environment_and_may_fail() {
        let t = tempfile::tempdir().unwrap();
        after_row(
            "echo \"$SC_ROWS_DIR\" >> hook.txt",
            t.path(),
            Path::new("/run/x"),
        );
        after_row("exit 3", t.path(), Path::new("/run/x"));
        after_row("no-such-program-here", t.path(), Path::new("/run/x"));
        assert_eq!(
            std::fs::read_to_string(t.path().join("hook.txt")).unwrap(),
            "/run/x\n"
        );
    }
}
