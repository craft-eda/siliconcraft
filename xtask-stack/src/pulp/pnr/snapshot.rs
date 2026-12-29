//! The snapshot of a design that is running, so a machine that is lost goes on after the last long
//! step of the design and not from its start (`bench corpus pnr --snapshots COMMAND`).
//!
//! After a step the harness sums the wall time of the steps since the last snapshot ([`EVERY_S`]);
//! when it is long enough it stages a folder (the run folder of that step linked, `out/`, the
//! logs and the small files copied, and [`META`] with the identity of the sweep and what the
//! rest of the flow needs of the steps before: the rows of the steps, their outputs, the CPU
//! and wall time spent in each stage) and starts `COMMAND put DESIGN FOLDER` as a child process,
//! beside the flow. At most one child runs per design: while one runs, no new snapshot is
//! staged. The child never fails the design: a failure is a count, shown at the end like the
//! failed `--after-row` hooks. The run folder of a step is written once, so the staged links
//! stay what they were when the next step runs; the sizes and times of the linked files are
//! compared after the upload and a snapshot that changed in between is dropped.
//!
//! The next attempt of the same commit calls `COMMAND get DESIGN FOLDER` after the variant is
//! prepared and, when the snapshot is of this sweep (commit, tree state, target, thread count,
//! tool, the flow file and knobs, the list of steps), moves its files into the run folder and
//! goes on after the step. Any other outcome starts the design from its first step with a
//! note. The row of a resumed design has every step, the sums of the times of both parts and
//! `resumed`; the time between the snapshot and the loss of the machine is in no row.
//! `COMMAND drop DESIGN` runs after the row is stored out of the machine.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, SystemTime};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{AntennaRow, CtsRow, DetailedRow, RouteRow, StepRow, sha256_hex};

/// The file of the staged folder with the identity and the carried state.
pub(crate) const META: &str = "snapshot.json";

/// The wall time of the steps since the last snapshot after which the next step end takes one.
/// An upload costs CPU time, disk and network on a machine that runs the flow; a lost machine
/// costs at most this much time of one design plus the step that was running.
pub(crate) const EVERY_S: f64 = 900.0;

/// The longest an upload may run before it is stopped and counted as failed.
const UPLOAD_LIMIT_S: u64 = 3600;

/// The format of [`META`].
const FORMAT: u32 = 1;

/// The staging folder below the folder of a design.
const STAGE: &str = ".snapshot-stage";

/// The folder a snapshot is taken into before it is checked.
const RESTORE: &str = ".snapshot-restore";

/// What the sweep counts: the uploads started and failed, the snapshots taken, and the commands
/// that failed.
#[derive(Debug, Default)]
pub(crate) struct Counts {
    pub started: AtomicUsize,
    pub failed: AtomicUsize,
    pub restored: AtomicUsize,
}

/// The command of `--snapshots` and the counts of the sweep.
#[derive(Debug, Clone)]
pub(crate) struct Hook {
    pub command: String,
    /// The wall time of the steps since the last snapshot after which the next step takes one.
    pub every_s: f64,
    pub counts: Arc<Counts>,
}

impl Hook {
    pub(crate) fn new(command: &str, every_s: Option<f64>) -> Hook {
        Hook {
            command: command.to_owned(),
            every_s: every_s.unwrap_or(EVERY_S),
            counts: Arc::new(Counts::default()),
        }
    }

    /// The command with `way`, `design` and `dir` as its last arguments.
    fn command(&self, root: &Path, way: &str, design: &str, dir: Option<&Path>) -> Command {
        let mut c = Command::new("sh");
        c.arg("-c")
            .arg(format!("{} \"$@\"", self.command))
            .arg("sh")
            .arg(way)
            .arg(design);
        if let Some(d) = dir {
            c.arg(d);
        }
        c.current_dir(root);
        c
    }

    /// `drop` for the design: its snapshots are no longer needed. A failure is a note and a count.
    pub(crate) fn drop_design(&self, root: &Path, design: &str) {
        let st = self.command(root, "drop", design, None).status();
        if !matches!(&st, Ok(s) if s.success()) {
            self.counts.started.fetch_add(1, Ordering::SeqCst);
            self.counts.failed.fetch_add(1, Ordering::SeqCst);
            println!("note: --snapshots drop for {design} ended with {st:?}");
        }
    }

    /// The note of the summary when a snapshot command failed, `None` when none did.
    pub(crate) fn note(&self) -> Option<String> {
        let failed = self.counts.failed.load(Ordering::SeqCst);
        let all = self.counts.started.load(Ordering::SeqCst);
        (failed > 0).then(|| {
            format!(
                "--snapshots failed for {failed} of {all} commands: a design that was lost would have started again from its first step"
            )
        })
    }
}

/// What a snapshot is of: the same in every design of the sweep.
#[derive(Debug, Clone)]
pub(crate) struct Session {
    pub hook: Hook,
    pub commit: String,
    pub dirty: bool,
    pub target: String,
    pub threads: u32,
    /// The workers and the lock file of the tools of the run.
    pub tool: String,
}

/// What a snapshot must have in common with the run that takes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    pub format: u32,
    pub design: String,
    pub commit: String,
    pub dirty: bool,
    pub target: String,
    pub threads: u32,
    pub tool: String,
    /// The SHA-256 of the flow file and the knobs of the design.
    pub inputs: String,
    /// The SHA-256 of the steps of the flow, one per line.
    pub steps: String,
}

impl Identity {
    /// What differs from `other`, `None` when nothing does.
    pub(crate) fn difference(&self, other: &Identity) -> Option<String> {
        let d = |what: &str, a: &str, b: &str| {
            (a != b).then(|| format!("{what} differs ({a} then, {b} now)"))
        };
        [
            (self.format != other.format).then(|| "the format differs".to_owned()),
            d("the design", &self.design, &other.design),
            d("the commit", &self.commit, &other.commit),
            (self.dirty != other.dirty).then(|| "the tree state differs".to_owned()),
            d("the target", &self.target, &other.target),
            d(
                "the thread count",
                &self.threads.to_string(),
                &other.threads.to_string(),
            ),
            d("the tool", &self.tool, &other.tool),
            d("the flow file and knobs", &self.inputs, &other.inputs),
            d("the steps", &self.steps, &other.steps),
        ]
        .into_iter()
        .flatten()
        .next()
    }
}

/// What the loop over the steps carries from the steps before: everything a step adds to the
/// row besides the files of the run folder.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Carry {
    pub steps: Vec<StepRow>,
    /// The CPU time spent in each stage of the plan, unrounded: it counts against the budgets.
    pub cpu_spent: Vec<f64>,
    pub wall_spent: Vec<f64>,
    pub overflow: Option<f64>,
    pub hpwl_dbu: Option<f64>,
    pub hpwl_after_repair_dbu: Option<f64>,
    pub hpwl_after_cts_dbu: Option<f64>,
    pub cts: Option<CtsRow>,
    pub route: Option<RouteRow>,
    pub detailed: Option<DetailedRow>,
    pub antenna: Option<AntennaRow>,
    pub outputs: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Carry {
    /// The CPU and wall time spent in each of `stages` stages by the steps before the snapshot;
    /// zeros when the carry is of a plan of another size. They count against the budgets of the
    /// stages as if the steps had run here.
    pub(crate) fn spent(&self, stages: usize) -> (Vec<f64>, Vec<f64>) {
        if self.cpu_spent.len() == stages && self.wall_spent.len() == stages {
            (self.cpu_spent.clone(), self.wall_spent.clone())
        } else {
            (vec![0.0; stages], vec![0.0; stages])
        }
    }
}

/// The content of [`META`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Meta {
    pub identity: Identity,
    /// The last step the snapshot has: the flow goes on with the step after it.
    pub step: String,
    pub carry: Carry,
}

/// The identity of a design of a sweep: `inputs` are the texts of the flow file and the knobs.
pub(crate) fn identity(s: &Session, design: &str, inputs: &[&str], steps: &[&str]) -> Identity {
    Identity {
        format: FORMAT,
        design: design.to_owned(),
        commit: s.commit.clone(),
        dirty: s.dirty,
        target: s.target.clone(),
        threads: s.threads,
        tool: s.tool.clone(),
        inputs: sha256_hex(inputs.join("\u{1}").as_bytes()),
        steps: sha256_hex(steps.join("\n").as_bytes()),
    }
}

/// One file the stage linked and what it was then.
struct Linked {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl Linked {
    fn unchanged(&self) -> bool {
        std::fs::metadata(&self.path)
            .is_ok_and(|m| m.len() == self.len && m.modified().ok() == self.modified)
    }
}

/// Stages `run_dir` into `stage`: the run folder `run-<last>` is linked (copied where a link is
/// not possible), every other `run-*` folder is left out, everything else is copied. A link or
/// another entry that is no file is an error.
fn stage(run_dir: &Path, last: &str, stage: &Path) -> Result<Vec<Linked>> {
    let keep = format!("run-{last}");
    let mut linked = Vec::new();
    let mut todo = vec![PathBuf::new()];
    std::fs::create_dir_all(stage)?;
    while let Some(rel) = todo.pop() {
        for e in std::fs::read_dir(run_dir.join(&rel))? {
            let e = e?;
            let name = e.file_name();
            let r = rel.join(&name);
            if rel.as_os_str().is_empty()
                && name.to_string_lossy().starts_with("run-")
                && *name != *keep
            {
                continue;
            }
            let t = e.file_type()?;
            if t.is_dir() {
                std::fs::create_dir_all(stage.join(&r))?;
                todo.push(r);
            } else if t.is_file() {
                let from = run_dir.join(&r);
                let to = stage.join(&r);
                let in_keep = r.starts_with(&keep);
                if in_keep && std::fs::hard_link(&from, &to).is_ok() {
                    let m = std::fs::metadata(&from)?;
                    linked.push(Linked {
                        path: from,
                        len: m.len(),
                        modified: m.modified().ok(),
                    });
                } else {
                    std::fs::copy(&from, &to)
                        .with_context(|| format!("copying {}", from.display()))?;
                }
            } else {
                bail!("{} is neither a file nor a folder", r.display());
            }
        }
    }
    Ok(linked)
}

/// The upload of one snapshot that is running.
struct Job {
    child: Child,
    started: Instant,
    stage: PathBuf,
    linked: Vec<Linked>,
}

/// The snapshots of one run of one design.
pub(crate) struct Run<'a> {
    session: &'a Session,
    root: &'a Path,
    design: String,
    work: PathBuf,
    folder: PathBuf,
    identity: Identity,
    since_s: f64,
    job: Option<Job>,
}

impl<'a> Run<'a> {
    pub(crate) fn new(
        session: &'a Session,
        root: &'a Path,
        work: &Path,
        run_dir: &Path,
        identity: Identity,
    ) -> Run<'a> {
        Run {
            session,
            root,
            design: identity.design.clone(),
            work: work.to_path_buf(),
            folder: run_dir.to_path_buf(),
            identity,
            since_s: 0.0,
            job: None,
        }
    }

    fn counts(&self) -> &Counts {
        &self.session.hook.counts
    }

    fn fail(&self, why: &str) {
        self.counts().failed.fetch_add(1, Ordering::SeqCst);
        println!("note: the snapshot of {} failed: {why}", self.design);
    }

    /// Looks at the upload that runs: when it ended, counts it and removes the stage; when it ran
    /// too long, stops it. Returns whether one still runs.
    fn reap(&mut self) -> bool {
        let Some(job) = self.job.as_mut() else {
            return false;
        };
        match job.child.try_wait() {
            Ok(None) if job.started.elapsed().as_secs() < UPLOAD_LIMIT_S => return true,
            Ok(None) => {
                let _ = job.child.kill();
                let _ = job.child.wait();
                self.finish_job(Err("the upload ran past its limit".to_owned()));
            }
            Ok(Some(st)) => {
                let r = if !st.success() {
                    Err(format!("the upload ended with {st}"))
                } else if job.linked.iter().any(|l| !l.unchanged()) {
                    Err("a staged file changed while it was uploaded".to_owned())
                } else {
                    Ok(())
                };
                self.finish_job(r);
            }
            Err(e) => {
                let _ = job.child.kill();
                self.finish_job(Err(format!("{e}")));
            }
        }
        false
    }

    fn finish_job(&mut self, r: Result<(), String>) {
        if let Some(job) = self.job.take() {
            let _ = std::fs::remove_dir_all(&job.stage);
        }
        if let Err(why) = r {
            self.fail(&why);
            // What is in the bucket may be of a file that changed: no snapshot is better.
            if why.contains("changed") {
                self.session.hook.drop_design(self.root, &self.design);
            }
        }
    }

    /// Called after a step ended well. `step_wall_s` is its wall time; `carry` makes the state
    /// to carry, only called when a snapshot is staged.
    #[allow(
        clippy::disallowed_methods,
        reason = "the time an upload has run is a limit on it, never a result"
    )]
    pub(crate) fn after_step(
        &mut self,
        step: &str,
        step_wall_s: f64,
        carry: impl FnOnce() -> Carry,
    ) {
        self.since_s += step_wall_s;
        // An upload that ended is counted and its stage removed at every step, not only when the
        // next snapshot is due.
        let running = self.reap();
        if self.since_s < self.session.hook.every_s || running {
            return;
        }
        let staging = Instant::now();
        let stage_dir = self.work.join(STAGE);
        let _ = std::fs::remove_dir_all(&stage_dir);
        let staged = stage(&self.folder, step, &stage_dir).and_then(|linked| {
            let meta = Meta {
                identity: self.identity.clone(),
                step: step.to_owned(),
                carry: carry(),
            };
            std::fs::write(stage_dir.join(META), serde_json::to_string(&meta)?)?;
            Ok(linked)
        });
        let linked = match staged {
            Ok(l) => l,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&stage_dir);
                self.fail(&format!("{e:#}"));
                return;
            }
        };
        println!(
            "{}: snapshot after `{step}` staged in {:.2} s",
            self.design,
            staging.elapsed().as_secs_f64()
        );
        let log = std::fs::File::create(self.work.join("snapshot.log")).ok();
        let mut cmd = self
            .session
            .hook
            .command(self.root, "put", &self.design, Some(&stage_dir));
        cmd.stdin(Stdio::null());
        if let Some(l) = log.and_then(|l| l.try_clone().ok().map(|c| (l, c))) {
            cmd.stdout(l.0).stderr(l.1);
        }
        self.counts().started.fetch_add(1, Ordering::SeqCst);
        match cmd.spawn() {
            Ok(child) => {
                self.since_s = 0.0;
                self.job = Some(Job {
                    child,
                    started: Instant::now(),
                    stage: stage_dir,
                    linked,
                });
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&stage_dir);
                self.fail(&format!("the command did not start: {e}"));
            }
        }
    }

    /// The design ended: an upload that still runs is of no use and is stopped.
    pub(crate) fn finish(&mut self) {
        if self.reap()
            && let Some(mut job) = self.job.take()
        {
            let _ = job.child.kill();
            let _ = job.child.wait();
            let _ = std::fs::remove_dir_all(&job.stage);
        }
    }
}

/// Takes the snapshot of the design into `run_dir`, when there is one of this sweep. Returns what
/// it carries. Anything else (no command, no snapshot, a failed command, another identity, a
/// folder that is not whole) is a note and `None`: the design starts from its first step.
pub(crate) fn restore(
    session: &Session,
    root: &Path,
    work: &Path,
    run_dir: &Path,
    expected: &Identity,
) -> Option<Meta> {
    let design = &expected.design;
    let tmp = work.join(RESTORE);
    let _ = std::fs::remove_dir_all(&tmp);
    let counts = &session.hook.counts;
    let fail = |why: String| {
        counts.failed.fetch_add(1, Ordering::SeqCst);
        println!("{design}: no snapshot is used: {why}");
    };
    if std::fs::create_dir_all(&tmp).is_err() {
        return None;
    }
    counts.started.fetch_add(1, Ordering::SeqCst);
    let st = session
        .hook
        .command(root, "get", design, Some(&tmp))
        .stdin(Stdio::null())
        .status();
    let result = (|| -> std::result::Result<Meta, String> {
        match st {
            Ok(s) if s.success() => {}
            other => return Err(format!("the command ended with {other:?}")),
        }
        let text = match std::fs::read_to_string(tmp.join(META)) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(String::new()),
            Err(e) => return Err(format!("{META} is not readable: {e}")),
        };
        let meta: Meta = serde_json::from_str(&text).map_err(|e| format!("{META}: {e}"))?;
        if let Some(d) = meta.identity.difference(expected) {
            return Err(format!("it is of another run: {d}"));
        }
        if !tmp.join(format!("run-{}", meta.step)).is_dir() {
            return Err(format!("it has no run folder of `{}`", meta.step));
        }
        if run_dir.exists() && std::fs::read_dir(run_dir).is_ok_and(|mut d| d.next().is_some()) {
            return Err("the run folder is not empty".to_owned());
        }
        std::fs::create_dir_all(run_dir).map_err(|e| e.to_string())?;
        for e in std::fs::read_dir(&tmp).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            if e.file_name() == META {
                continue;
            }
            std::fs::rename(e.path(), run_dir.join(e.file_name())).map_err(|e| e.to_string())?;
        }
        Ok(meta)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    match result {
        Ok(m) => {
            counts.restored.fetch_add(1, Ordering::SeqCst);
            println!("{design}: resumed after `{}` from a snapshot", m.step);
            Some(m)
        }
        Err(why) if why.is_empty() => {
            println!("{design}: no snapshot, the design starts from its first step");
            None
        }
        Err(why) => {
            fail(why);
            // Files of a failed take must not stay.
            let _ = std::fs::remove_dir_all(run_dir);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(store: &Path) -> Session {
        // A store that is a folder: `put` replaces its content, `get` fills the folder.
        let script = store.join("store.sh");
        std::fs::write(
            &script,
            "set -e\ncase \"$1\" in\n put) rm -rf \"$STORE/$2\"; cp -r \"$3\" \"$STORE/$2\";;\n get) if [ -d \"$STORE/$2\" ]; then cp -r \"$STORE/$2/.\" \"$3\"; fi;;\n drop) rm -rf \"$STORE/$2\";;\nesac\n",
        )
        .unwrap();
        Session {
            hook: Hook::new(
                &format!("STORE={} sh {}", store.display(), script.display()),
                None,
            ),
            commit: "c0ffee".into(),
            dirty: false,
            target: "sc-pnr-sky130".into(),
            threads: 4,
            tool: "workers w1".into(),
        }
    }

    fn ident(s: &Session) -> Identity {
        identity(s, "ibex.minimal", &["flow", "sets"], &["a", "b", "c"])
    }

    fn run_dir(root: &Path) -> PathBuf {
        let d = root.join("work/t4");
        for (p, b) in [
            ("run-a/checkpoints/a.sckpt", "A"),
            ("run-b/checkpoints/b.sckpt", "BBBB"),
            ("out/netlist.v", "module m;"),
            ("a.log", "log a"),
            ("b.log", "log b"),
            ("flow-floorplan.toml", "x"),
        ] {
            std::fs::create_dir_all(d.join(p).parent().unwrap()).unwrap();
            std::fs::write(d.join(p), b).unwrap();
        }
        d
    }

    fn carry() -> Carry {
        Carry {
            cpu_spent: vec![12.5, 3.0],
            wall_spent: vec![1.0, 2.0],
            overflow: Some(0.25),
            ..Carry::default()
        }
    }

    fn take(s: &Session, root: &Path, step: &str, wall: f64) -> Run<'static> {
        // Leaked: the tests are short and `Run` borrows.
        let s: &'static Session = Box::leak(Box::new(s.clone()));
        let root: &'static Path = Box::leak(root.to_path_buf().into_boxed_path());
        let rd = root.join("work/t4");
        let mut r = Run::new(s, root, &root.join("work"), &rd, ident(s));
        r.after_step(step, wall, carry);
        r
    }

    fn wait(r: &mut Run) {
        while r.reap() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn a_short_step_takes_no_snapshot_and_a_long_one_does_and_the_stage_is_removed() {
        let t = tempfile::tempdir().unwrap();
        let store = t.path().join("store");
        std::fs::create_dir_all(&store).unwrap();
        let s = session(&store);
        run_dir(t.path());
        let mut r = take(&s, t.path(), "a", 10.0);
        assert!(r.job.is_none());
        r.after_step("b", EVERY_S, carry);
        assert!(r.job.is_some());
        wait(&mut r);
        assert!(!t.path().join("work").join(STAGE).exists());
        // Only the run folder of the step, `out/` and the loose files.
        let kept = store.join("ibex.minimal");
        assert!(kept.join("run-b/checkpoints/b.sckpt").is_file());
        assert!(!kept.join("run-a").exists());
        assert!(kept.join("out/netlist.v").is_file() && kept.join("a.log").is_file());
        assert_eq!(s.hook.counts.failed.load(Ordering::SeqCst), 0);
        // The time since the snapshot starts again.
        assert!(r.since_s < 1.0);
    }

    #[test]
    fn a_snapshot_is_restored_into_an_empty_folder_with_its_carry() {
        let t = tempfile::tempdir().unwrap();
        let store = t.path().join("store");
        std::fs::create_dir_all(&store).unwrap();
        let s = session(&store);
        let rd = run_dir(t.path());
        let mut r = take(&s, t.path(), "b", EVERY_S);
        wait(&mut r);
        std::fs::remove_dir_all(t.path().join("work")).unwrap();
        let m = restore(&s, t.path(), &t.path().join("work"), &rd, &ident(&s)).unwrap();
        assert_eq!(m.step, "b");
        assert_eq!(m.carry, carry());
        assert_eq!(
            std::fs::read(rd.join("run-b/checkpoints/b.sckpt")).unwrap(),
            b"BBBB"
        );
        assert_eq!(
            std::fs::read(rd.join("out/netlist.v")).unwrap(),
            b"module m;"
        );
        assert!(!rd.join(META).exists());
        assert!(!t.path().join("work").join(RESTORE).exists());
    }

    #[test]
    fn a_snapshot_of_another_run_is_not_used_and_leaves_no_file() {
        let t = tempfile::tempdir().unwrap();
        let store = t.path().join("store");
        std::fs::create_dir_all(&store).unwrap();
        let s = session(&store);
        let rd = run_dir(t.path());
        let mut r = take(&s, t.path(), "b", EVERY_S);
        wait(&mut r);
        let work = t.path().join("work");
        std::fs::remove_dir_all(&work).unwrap();
        let mut cases: Vec<(&str, Identity)> = Vec::new();
        for (what, f) in [
            (
                "commit",
                (|i: &mut Identity| i.commit = "other".into()) as fn(&mut Identity),
            ),
            ("tree state", |i| i.dirty = true),
            ("target", |i| i.target = "orfs".into()),
            ("thread count", |i| i.threads = 8),
            ("tool", |i| i.tool = "workers w2".into()),
            ("flow file and knobs", |i| i.inputs = "x".into()),
            ("steps", |i| i.steps = "x".into()),
        ] {
            let mut i = ident(&s);
            f(&mut i);
            cases.push((what, i));
        }
        for (what, i) in cases {
            let before = s.hook.counts.failed.load(Ordering::SeqCst);
            assert!(restore(&s, t.path(), &work, &rd, &i).is_none(), "{what}");
            assert_eq!(
                s.hook.counts.failed.load(Ordering::SeqCst),
                before + 1,
                "{what}"
            );
            assert!(!rd.exists(), "{what}");
        }
    }

    #[test]
    fn no_snapshot_a_failed_command_and_a_snapshot_without_its_run_folder_start_from_the_beginning()
    {
        let t = tempfile::tempdir().unwrap();
        let store = t.path().join("store");
        std::fs::create_dir_all(&store).unwrap();
        let s = session(&store);
        let rd = t.path().join("work/t4");
        let work = t.path().join("work");
        assert!(restore(&s, t.path(), &work, &rd, &ident(&s)).is_none());
        assert_eq!(s.hook.counts.failed.load(Ordering::SeqCst), 0);
        let mut bad = s.clone();
        bad.hook = Hook::new("false", None);
        assert!(restore(&bad, t.path(), &work, &rd, &ident(&s)).is_none());
        assert_eq!(bad.hook.counts.failed.load(Ordering::SeqCst), 1);
        // A META without the folder of its step.
        let meta = Meta {
            identity: ident(&s),
            step: "b".into(),
            carry: carry(),
        };
        std::fs::create_dir_all(store.join("ibex.minimal")).unwrap();
        std::fs::write(
            store.join("ibex.minimal").join(META),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();
        assert!(restore(&s, t.path(), &work, &rd, &ident(&s)).is_none());
        // A META that is cut off.
        std::fs::write(store.join("ibex.minimal").join(META), "{\"identity\":").unwrap();
        assert!(restore(&s, t.path(), &work, &rd, &ident(&s)).is_none());
    }

    #[test]
    fn a_failing_upload_is_counted_and_never_stops_the_design() {
        let t = tempfile::tempdir().unwrap();
        run_dir(t.path());
        let mut s = session(t.path());
        s.hook = Hook::new("exit 7 #", None);
        let mut r = take(&s, t.path(), "b", EVERY_S);
        wait(&mut r);
        assert_eq!(s.hook.counts.started.load(Ordering::SeqCst), 1);
        assert_eq!(s.hook.counts.failed.load(Ordering::SeqCst), 1);
        assert!(s.hook.note().unwrap().contains("1 of 1"));
        assert!(!t.path().join("work").join(STAGE).exists());
    }

    #[test]
    fn one_upload_runs_at_a_time_and_a_design_that_ends_stops_it() {
        let t = tempfile::tempdir().unwrap();
        run_dir(t.path());
        let mut s = session(t.path());
        s.hook = Hook::new("sleep 30 #", None);
        let mut r = take(&s, t.path(), "a", EVERY_S);
        assert!(r.job.is_some());
        // Another long step while the first runs: no second command.
        r.after_step("b", EVERY_S, carry);
        assert_eq!(s.hook.counts.started.load(Ordering::SeqCst), 1);
        r.finish();
        assert!(r.job.is_none());
        assert!(!t.path().join("work").join(STAGE).exists());
        assert_eq!(s.hook.counts.failed.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_staged_file_that_changes_during_the_upload_drops_the_snapshot() {
        let t = tempfile::tempdir().unwrap();
        let store = t.path().join("store");
        std::fs::create_dir_all(&store).unwrap();
        let s = session(&store);
        let rd = run_dir(t.path());
        let mut r = take(&s, t.path(), "b", EVERY_S);
        // The next step writes into the linked file.
        std::fs::write(rd.join("run-b/checkpoints/b.sckpt"), "CHANGED").unwrap();
        wait(&mut r);
        assert_eq!(s.hook.counts.failed.load(Ordering::SeqCst), 1);
        assert!(!store.join("ibex.minimal").exists());
    }

    #[test]
    fn a_link_in_the_run_folder_stops_the_stage_and_counts() {
        let t = tempfile::tempdir().unwrap();
        let rd = run_dir(t.path());
        std::os::unix::fs::symlink("/etc/hostname", rd.join("l")).unwrap();
        let s = session(t.path());
        let r = take(&s, t.path(), "b", EVERY_S);
        assert!(r.job.is_none());
        assert_eq!(s.hook.counts.failed.load(Ordering::SeqCst), 1);
        assert!(!t.path().join("work").join(STAGE).exists());
    }

    #[test]
    fn the_time_of_the_first_part_counts_against_the_budget_of_the_second() {
        let c = Carry {
            cpu_spent: vec![90.0, 0.0],
            wall_spent: vec![50.0, 0.0],
            ..Carry::default()
        };
        let (cpu, wall) = c.spent(2);
        assert_eq!((cpu[0], wall[0]), (90.0, 50.0));
        // A budget of 100 s of CPU time has 10 s left for the steps after the snapshot, where a
        // design that started from its first step has all of it.
        assert_eq!(super::super::seconds_left(100, cpu[0]), Some(10));
        assert_eq!(
            super::super::seconds_left(100, Carry::default().spent(2).0[0]),
            Some(100)
        );
        assert_eq!(super::super::seconds_left(100, cpu[0] + 20.0), None);
        // A carry of another plan is not used.
        assert_eq!(c.spent(3), (vec![0.0; 3], vec![0.0; 3]));
    }

    #[test]
    fn drop_runs_the_command_and_a_failure_is_a_count() {
        let t = tempfile::tempdir().unwrap();
        let store = t.path().join("store");
        std::fs::create_dir_all(store.join("ibex.minimal")).unwrap();
        let s = session(&store);
        s.hook.drop_design(t.path(), "ibex.minimal");
        assert!(!store.join("ibex.minimal").exists());
        let bad = Hook::new("false", None);
        bad.drop_design(t.path(), "x");
        assert_eq!(bad.counts.failed.load(Ordering::SeqCst), 1);
    }

    /// The "machine" of the kill test: a process that runs steps, takes a snapshot after each and
    /// is killed from outside in the middle of a step. It is this test binary run with
    /// `SC_SNAPSHOT_KILL_ROOT` set; without it the test does nothing.
    #[test]
    fn the_machine_of_the_kill_test() {
        let Some(root) = std::env::var_os("SC_SNAPSHOT_KILL_ROOT").map(PathBuf::from) else {
            return;
        };
        let mut s = session(&root.join("store"));
        s.hook.every_s = 0.0;
        let rd = root.join("work/t4");
        std::fs::create_dir_all(rd.join("out")).unwrap();
        let mut r = Run::new(
            Box::leak(Box::new(s.clone())),
            Box::leak(root.clone().into_boxed_path()),
            &root.join("work"),
            &rd,
            ident(&s),
        );
        let mut steps = Vec::new();
        for (i, name) in ["a", "b", "c", "d"].iter().enumerate() {
            std::fs::create_dir_all(rd.join(format!("run-{name}"))).unwrap();
            std::fs::write(
                rd.join(format!("run-{name}/ck")),
                vec![u8::try_from(i).unwrap(); 10_000],
            )
            .unwrap();
            std::fs::write(rd.join("out/netlist.v"), format!("after {name}")).unwrap();
            let mut c = carry();
            c.steps = steps.clone();
            steps.push(step_row(name));
            // `every_s` is 0 in this session: each step ends with a snapshot unless one runs.
            r.after_step(name, 0.0, || c);
            wait(&mut r);
            std::fs::write(root.join(format!("reached-{name}")), "").unwrap();
            if *name == "c" {
                // The step after `c` is running when the machine is lost.
                std::thread::sleep(std::time::Duration::from_secs(600));
            }
        }
    }

    fn step_row(name: &str) -> StepRow {
        serde_json::from_value(serde_json::json!({
            "step": name, "status": "ok", "wall_s": 1.0, "cpu_s": 2.0, "max_rss_mib": 1,
            "sampled_peak_mib": 1, "exit_code": 0, "signal": null, "first_error": null
        }))
        .unwrap()
    }

    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "a test waits for a process with a time limit"
    )]
    fn a_machine_killed_in_the_middle_of_a_step_goes_on_after_its_last_snapshot() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_path_buf();
        std::fs::create_dir_all(root.join("store")).unwrap();
        let exe = std::env::current_exe().unwrap();
        let mut child = Command::new(exe)
            .args([
                "--exact",
                "pulp::pnr::snapshot::tests::the_machine_of_the_kill_test",
                "--nocapture",
            ])
            .env("SC_SNAPSHOT_KILL_ROOT", &root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let t0 = Instant::now();
        while !root.join("reached-c").exists() {
            assert!(
                t0.elapsed().as_secs() < 60,
                "the machine did not reach step c"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        let before = std::fs::read(root.join("work/t4/run-c/ck")).unwrap();
        // The machine is gone with its disk.
        std::fs::remove_dir_all(root.join("work")).unwrap();
        let s = session(&root.join("store"));
        let rd = root.join("work/t4");
        let m = restore(&s, &root, &root.join("work"), &rd, &ident(&s)).unwrap();
        assert_eq!(m.step, "c");
        assert_eq!(
            m.carry.steps.len(),
            2,
            "the rows of the steps before the snapshot"
        );
        assert_eq!(std::fs::read(rd.join("run-c/ck")).unwrap(), before);
        assert_eq!(
            std::fs::read_to_string(rd.join("out/netlist.v")).unwrap(),
            "after c"
        );
        assert!(!rd.join("run-a").exists() && !rd.join("run-b").exists());
    }
}
