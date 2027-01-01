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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use super::{Row, Sweep};
use crate::sec::proc;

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
/// that fails or cannot start is a note, never an error: the sweep goes on. Returns whether it
/// succeeded, so the sweep can count the failures and show them at the end.
pub(crate) fn after_row(command: &str, cwd: &Path, dir: &Path) -> bool {
    match Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .env("SC_ROWS_DIR", dir)
        .status()
    {
        Ok(s) if s.success() => true,
        Ok(s) => {
            println!("note: --after-row ended with {s}");
            false
        }
        Err(e) => {
            println!("note: --after-row did not start: {e}");
            false
        }
    }
}

/// The note of the summary when `failed` of `total` hooks failed: the rows that did not reach the
/// bucket are lost with the machine. `None` when none failed.
pub(crate) fn hook_note(failed: usize, total: usize) -> Option<String> {
    (failed > 0).then(|| {
        format!(
            "--after-row failed for {failed} of {total} rows: those rows were not copied out of the machine"
        )
    })
}

/// The wall time one design hook may take (`--after-design`); a hook past it is killed with its
/// process group and counted as failed.
pub(crate) const DESIGN_HOOK_LIMIT: Duration = Duration::from_mins(20);

/// The time the end of the sweep waits for the queue of design hooks after the result file and
/// its summary are written; the hooks that are left are dropped with a note. Short, because it
/// runs inside the time limit of the step that runs the sweep.
pub(crate) const DESIGN_HOOK_FINISH: Duration = Duration::from_mins(5);

/// The sleep between two looks at a running hook.
const POLL: Duration = Duration::from_millis(20);

#[derive(Default)]
struct HookState {
    submitted: AtomicUsize,
    failed: AtomicUsize,
    ran: AtomicUsize,
    stop: AtomicBool,
}

/// The design hooks (`--after-design`) of a sweep: one worker thread takes the designs from a
/// queue in the order they ended and runs the command for each, one at a time, so the work beside
/// the flow is one command and the last copy is the freshest. Each hook has a wall-time limit.
pub(crate) struct DesignHooks {
    tx: Option<mpsc::Sender<String>>,
    worker: Option<std::thread::JoinHandle<()>>,
    state: Arc<HookState>,
}

/// A sweep that ends early (an error, a panic) stops the running hook and the queue, so no hook
/// outlives it.
impl Drop for DesignHooks {
    fn drop(&mut self) {
        drop(self.tx.take());
        self.state.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl DesignHooks {
    /// Starts the worker for `command`, run in `cwd` with `dir` as `SC_ROWS_DIR`.
    pub(crate) fn start(command: &str, cwd: &Path, dir: &Path, limit: Duration) -> Self {
        let (tx, rx) = mpsc::channel::<String>();
        let state = Arc::new(HookState::default());
        let (cmd, cwd, dir, st) = (
            command.to_owned(),
            cwd.to_owned(),
            dir.to_owned(),
            Arc::clone(&state),
        );
        #[allow(
            clippy::disallowed_methods,
            reason = "one worker of a command of the harness; the order of the hooks is the queue order"
        )]
        let worker = std::thread::spawn(move || {
            for design in rx {
                if st.stop.load(Ordering::SeqCst) {
                    break;
                }
                let ok = run_bounded(&cmd, &cwd, &dir, &design, limit, &st.stop);
                st.ran.fetch_add(1, Ordering::SeqCst);
                if !ok {
                    st.failed.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        Self {
            tx: Some(tx),
            worker: Some(worker),
            state,
        }
    }

    /// Queues the design that just ended.
    pub(crate) fn submit(&self, design: &str) {
        if let Some(tx) = &self.tx {
            self.state.submitted.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(design.to_owned());
        }
    }

    /// Waits at most `wait` for the queue, then stops the running hook (its process group is
    /// killed) and drops the designs that are left. Returns the note for the summary when a hook
    /// failed or was dropped.
    pub(crate) fn finish(mut self, wait: Duration) -> Option<String> {
        drop(self.tx.take());
        #[allow(clippy::disallowed_methods, reason = "a time limit, not a result")]
        let t0 = std::time::Instant::now();
        if let Some(w) = self.worker.take() {
            while !w.is_finished() && t0.elapsed() < wait {
                std::thread::sleep(POLL);
            }
            self.state.stop.store(true, Ordering::SeqCst);
            let _ = w.join();
        }
        let total = self.state.submitted.load(Ordering::SeqCst);
        let ran = self.state.ran.load(Ordering::SeqCst);
        design_hook_note(self.state.failed.load(Ordering::SeqCst), total - ran, total)
    }
}

/// Runs `command` for `design` (`SC_ROWS_DESIGN`) in its own process group (`proc::run_group`);
/// past `limit` or with `stop` set the group is killed and the hook failed.
fn run_bounded(
    command: &str,
    cwd: &Path,
    dir: &Path,
    design: &str,
    limit: Duration,
    stop: &AtomicBool,
) -> bool {
    let mut c = Command::new("sh");
    c.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .env("SC_ROWS_DIR", dir)
        .env("SC_ROWS_DESIGN", design);
    match proc::run_group(c, limit, Some(stop)) {
        Ok(proc::Exit::Done(Some(0))) => true,
        Ok(proc::Exit::Done(code)) => {
            println!("note: --after-design for {design} ended with {code:?}");
            false
        }
        Ok(proc::Exit::TimedOut) => {
            println!(
                "note: --after-design for {design} passed its limit or was stopped; its process group is killed"
            );
            false
        }
        Err(e) => {
            println!("note: --after-design did not start: {e:#}");
            false
        }
    }
}

/// What happens to a row that a design just finished, in this order: the row is appended to
/// `rows.jsonl` of `logs`; the row hook (`--after-row`) runs and is counted in `counts`
/// (total, failed); the design is queued for the design hook. Returns whether the row reached the
/// bucket (no row hook, or it succeeded), which decides whether the snapshot of the design is
/// dropped.
pub(crate) fn row_done(
    row: &Row,
    logs: &Path,
    root: &Path,
    after_row_command: Option<&str>,
    design_hooks: Option<&DesignHooks>,
    counts: (&AtomicUsize, &AtomicUsize),
) -> bool {
    if let Err(e) = append_row(logs, row) {
        println!("note: the row of {} is not written: {e:#}", row.design_id);
    }
    let mut stored = true;
    if let Some(cmd) = after_row_command {
        counts.0.fetch_add(1, Ordering::SeqCst);
        if !after_row(cmd, root, logs) {
            counts.1.fetch_add(1, Ordering::SeqCst);
            stored = false;
        }
    }
    if let Some(h) = design_hooks {
        h.submit(&row.design_id);
    }
    stored
}

/// The end of a sweep: `write` makes the result file and its summary, and only then the queue of
/// design hooks is waited for (`wait`, see [`DESIGN_HOOK_FINISH`]); a hook that failed or was
/// dropped is a warning and a line in the job summary, never an error. The queue is waited for
/// whether `write` failed or not.
///
/// # Errors
/// The error of `write`.
pub(crate) fn write_then_finish<T>(
    design_hooks: Option<DesignHooks>,
    wait: Duration,
    write: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let written = write();
    if let Some(n) = design_hooks.and_then(|h| h.finish(wait)) {
        show_hook_note(&n);
    }
    written
}

/// The note of the summary when `failed` of `total` design hooks failed and `dropped` did not
/// run: the run folders of those designs were not copied out of the machine while it ran.
/// `None` when all ran and none failed.
pub(crate) fn design_hook_note(failed: usize, dropped: usize, total: usize) -> Option<String> {
    (failed + dropped > 0).then(|| {
        format!(
            "--after-design failed for {failed} and did not run for {dropped} of {total} designs: their run folders were not copied out of the machine while it ran"
        )
    })
}

/// Shows `note` where the job shows it: a `::warning::` line in the log and, when the runner has a
/// job summary file (`GITHUB_STEP_SUMMARY`), a line in it.
pub(crate) fn show_hook_note(note: &str) {
    println!("::warning::{note}");
    if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
    {
        let _ = writeln!(f, "{note}");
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
        append_row(t.path(), &row("b.y")).unwrap();
        append_row(t.path(), &row("a.x")).unwrap();
        let got = read_rows(t.path()).unwrap();
        assert_eq!(
            got.iter().map(|r| r.design_id.as_str()).collect::<Vec<_>>(),
            ["b.y", "a.x"]
        );
        assert_eq!(got[0].until.as_deref(), Some("synth"));
    }

    #[test]
    fn a_cut_off_last_line_is_left_out_and_a_bad_middle_line_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        append_row(t.path(), &row("a.x")).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(t.path().join(ROWS))
            .unwrap();
        f.write_all(b"{\"design_id\": \"b.y\", \"cel").unwrap();
        assert_eq!(read_rows(t.path()).unwrap().len(), 1);
        f.write_all(b"\n").unwrap();
        append_row(t.path(), &row("c.z")).unwrap();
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
        head.missing = ["a.x", "b.y", "c.z"].map(str::to_owned).to_vec();
        write_head(t.path(), &head).unwrap();
        // Finished out of the plan order, as with two jobs at once.
        append_row(t.path(), &row("c.z")).unwrap();
        append_row(t.path(), &row("a.x")).unwrap();
        let s = assemble(t.path()).unwrap();
        assert_eq!(
            s.rows
                .iter()
                .map(|r| r.design_id.as_str())
                .collect::<Vec<_>>(),
            ["a.x", "c.z"]
        );
        assert_eq!(s.missing, ["b.y"]);
        // The head file never holds rows.
        assert_eq!(read_head(t.path()).unwrap().unwrap().rows, []);
        let e = assemble(&t.path().join("none")).unwrap_err().to_string();
        assert!(e.contains("did not start"), "{e}");
    }

    #[test]
    fn a_restart_runs_the_designs_without_a_row_and_keeps_the_order_of_the_plan() {
        let planned: Vec<String> = ["a.x", "b.y", "c.z", "d.w"].map(str::to_owned).to_vec();
        // The first attempt finished the third and the first design before the machine was lost.
        let first = vec![row("c.z"), row("a.x")];
        let todo = unfinished(&planned, &first);
        assert_eq!(todo, ["b.y", "d.w"]);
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
    fn design_hooks_run_one_at_a_time_in_the_order_the_designs_ended() {
        let t = tempfile::tempdir().unwrap();
        // A second hook running beside the first would interleave `start` and `end` lines.
        let h = DesignHooks::start(
            "echo \"start $SC_ROWS_DESIGN $SC_ROWS_DIR\" >> order.txt; sleep 0.05; echo \"end $SC_ROWS_DESIGN\" >> order.txt",
            t.path(),
            Path::new("/run/x"),
            Duration::from_secs(30),
        );
        for d in ["c", "a", "b"] {
            h.submit(d);
        }
        assert_eq!(h.finish(Duration::from_secs(30)), None);
        assert_eq!(
            std::fs::read_to_string(t.path().join("order.txt")).unwrap(),
            "start c /run/x\nend c\nstart a /run/x\nend a\nstart b /run/x\nend b\n"
        );
    }

    #[test]
    fn a_design_hook_past_its_limit_is_killed_with_its_children_and_counted() {
        let t = tempfile::tempdir().unwrap();
        let h = DesignHooks::start(
            "(sleep 3; touch child-done) & sleep 3; touch done",
            t.path(),
            Path::new("/run/x"),
            Duration::from_millis(100),
        );
        h.submit("d");
        let n = h.finish(Duration::from_secs(30)).unwrap();
        assert!(
            n.contains("failed for 1 and did not run for 0 of 1 designs"),
            "{n}"
        );
        std::thread::sleep(Duration::from_millis(3300));
        assert!(!t.path().join("done").exists());
        assert!(!t.path().join("child-done").exists());
    }

    #[test]
    fn the_end_of_the_sweep_drops_the_hooks_left_in_the_queue() {
        let t = tempfile::tempdir().unwrap();
        let h = DesignHooks::start(
            "touch started; sleep 60",
            t.path(),
            Path::new("/run/x"),
            Duration::from_secs(120),
        );
        for d in ["a", "b", "c"] {
            h.submit(d);
        }
        // The first hook runs; the wait is bounded by a count of looks, not by time.
        for _ in 0..500 {
            if t.path().join("started").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(t.path().join("started").exists());
        // No time to wait: the running hook is stopped and the others never start.
        let n = h.finish(Duration::ZERO).unwrap();
        assert!(
            n.contains("failed for 1 and did not run for 2 of 3 designs"),
            "{n}"
        );
    }

    #[test]
    fn dropping_the_hooks_kills_the_running_hook() {
        let t = tempfile::tempdir().unwrap();
        let h = DesignHooks::start(
            "(sleep 3; touch child-done) & touch started; sleep 3; touch done",
            t.path(),
            Path::new("/run/x"),
            Duration::from_secs(120),
        );
        h.submit("a");
        for _ in 0..500 {
            if t.path().join("started").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(t.path().join("started").exists());
        drop(h);
        std::thread::sleep(Duration::from_millis(3300));
        assert!(!t.path().join("done").exists());
        assert!(!t.path().join("child-done").exists());
    }

    /// The layout of a line of `rows.jsonl` that the step `Build the demo page` of
    /// `.github/workflows/bench-nightly.yml` reads with `grep` and `sed`: the fields `design_id`,
    /// `cells_estimate` and `status` open the row, and `kept_step` is a top-level field with no
    /// space after the colon.
    #[test]
    fn a_row_line_has_the_layout_the_demo_step_greps() {
        let mut r = Row::blank("ibex.minimal", 7);
        r.kept_step = Some("place_check".to_owned());
        let line = serde_json::to_string(&r).unwrap();
        assert!(
            line.starts_with(r#"{"design_id":"ibex.minimal","cells_estimate":7,"status":"ok""#),
            "{line}"
        );
        assert!(line.contains(r#""kept_step":"place_check""#), "{line}");
    }

    #[test]
    fn a_row_is_written_then_the_row_hook_runs_then_the_design_is_queued() {
        let t = tempfile::tempdir().unwrap();
        let logs = t.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        // Both hooks read `rows.jsonl`: the design hook must find its design's row there.
        let design = DesignHooks::start(
            "grep -q \"\\\"design_id\\\":\\\"$SC_ROWS_DESIGN\\\"\" \"$SC_ROWS_DIR/rows.jsonl\" && echo \"$SC_ROWS_DESIGN\" >> \"$SC_ROWS_DIR/design-hook.txt\"",
            t.path(),
            &logs,
            Duration::from_secs(30),
        );
        let (total, failed) = (AtomicUsize::new(0), AtomicUsize::new(0));
        for id in ["a", "b"] {
            let stored = row_done(
                &row(id),
                &logs,
                t.path(),
                Some("grep -q . \"$SC_ROWS_DIR/rows.jsonl\""),
                Some(&design),
                (&total, &failed),
            );
            assert!(stored);
        }
        assert_eq!(design.finish(Duration::from_secs(30)), None);
        assert_eq!(total.load(Ordering::SeqCst), 2);
        assert_eq!(failed.load(Ordering::SeqCst), 0);
        assert_eq!(
            std::fs::read_to_string(logs.join("design-hook.txt")).unwrap(),
            "a\nb\n"
        );
    }

    #[test]
    fn the_queue_is_waited_for_after_the_result_is_written_and_even_when_writing_fails() {
        for fail in [false, true] {
            let t = tempfile::tempdir().unwrap();
            // The hook waits for `go`, which the write creates after the result file: a queue
            // that is waited for before the write would see the limit of the wait first.
            let h = DesignHooks::start(
                "while [ ! -f go ]; do sleep 0.02; done; test -f result.json && echo after > seen.txt",
                t.path(),
                t.path(),
                Duration::from_secs(60),
            );
            h.submit("a");
            let dir = t.path().to_owned();
            let r = write_then_finish(Some(h), Duration::from_secs(3), || {
                std::fs::write(dir.join("result.json"), "{}").unwrap();
                std::fs::write(dir.join("go"), "").unwrap();
                if fail {
                    anyhow::bail!("write failed")
                }
                Ok(())
            });
            assert_eq!(r.is_err(), fail);
            assert_eq!(
                std::fs::read_to_string(t.path().join("seen.txt")).unwrap(),
                "after\n"
            );
        }
    }

    #[test]
    fn the_design_hook_note_names_failed_and_dropped() {
        assert_eq!(design_hook_note(0, 0, 3), None);
        let n = design_hook_note(1, 2, 5).unwrap();
        assert!(
            n.contains("failed for 1 and did not run for 2 of 5 designs"),
            "{n}"
        );
    }

    #[test]
    fn the_hook_runs_in_the_folder_with_the_run_folder_in_its_environment_and_may_fail() {
        let t = tempfile::tempdir().unwrap();
        assert!(after_row(
            "echo \"$SC_ROWS_DIR\" >> hook.txt",
            t.path(),
            Path::new("/run/x"),
        ));
        assert!(!after_row("exit 3", t.path(), Path::new("/run/x")));
        assert!(!after_row(
            "no-such-program-here",
            t.path(),
            Path::new("/run/x")
        ));
        assert_eq!(
            std::fs::read_to_string(t.path().join("hook.txt")).unwrap(),
            "/run/x\n"
        );
    }

    #[test]
    fn failed_hooks_are_counted_in_a_note_and_none_is_no_note() {
        assert_eq!(hook_note(0, 5), None);
        let n = hook_note(2, 5).unwrap();
        assert!(n.contains("failed for 2 of 5 rows"), "{n}");
    }
}
