//! `cargo xtask merge <branch>...`: land a batch of green agent branches with about one CI run.
//!
//! The work happens in a dedicated worktree (git config `sc.mergeWorktree`, default
//! `<main checkout>/.claude/worktrees/merge`), so its `target/` stays warm between merges. The
//! branches are cherry-picked on `origin/main` one after the other; a branch that conflicts is
//! dropped from the batch. `cargo xtask ci --quick` (the cheap checks, clippy and rustdoc of the
//! workspace, the tests of the changed crates) runs once over the stack. On a failure
//! the batch is halved until the failing branches are found (the test-result cache makes the
//! reruns cheap); they are dropped and the rest lands. If `origin/main` did not move, the head
//! commit gets `[skip ci]` (the tree is the tested tree; left out when the batch changes docs
//! inputs, so the GitHub run publishes the docs site) and is pushed; otherwise the stack is
//! rebuilt on the new `origin/main`. When every branch still picks cleanly, the stack gets only
//! `cargo xtask ci --recheck` (clippy and rustdoc of the workspace and the cheap checks, no
//! tests) and is pushed; a branch that conflicts is dropped, and a failing recheck sends the batch through the
//! quick gate again. This is bounded by a number of rebuilds.
//!
//! One merge runs at a time per user and host. The run takes two exclusive `File::lock`s on a
//! file `sc-merge.lock`, always in this order: in the common git directory (every worktree of the
//! clone shares it, so it guards the merge worktree), then in [`host_lock_dir`], which all clones
//! share: without it a merge from another clone moves `origin/main` under a running one, which
//! then tests again. A second run prints who holds the lock and blocks until the kernel releases
//! it (also on a crash), or fails with `--no-wait`. `sc-merge.info` (branches, pid, start time)
//! is only for the message.
//!
//! The CI step is injected ([`Ci`]) so the tests do not run real CI. Commit messages are kept as
//! the agents wrote them.

use std::fs::{File, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::affected;
use crate::local_ci;
use crate::targetsize::{self, GIB};

/// The reason of a drop when the gate fails on `origin/main` without any branch.
const RED_MAIN: &str = "origin/main itself fails the gate";

/// How often the stack is rebuilt because `origin/main` moved before the push.
const MAX_RETRIES: usize = 3;

/// Which checks the CI step runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// `cargo xtask ci --quick`: the gate of a batch.
    Quick,
    /// `cargo xtask ci --recheck`: after a clean rebase onto a moved `origin/main`.
    Recheck,
}

/// The CI step: runs the gate in the given worktree, returns whether the checks passed.
pub type Ci<'a> = &'a mut dyn FnMut(&Path, Gate) -> Result<bool>;

/// The docs-input check: given the stack's worktree and the files it changes against
/// `origin/main`, returns whether they are inputs of the docs build.
pub type DocsInputs<'a> = &'a mut dyn FnMut(&Path, &[String]) -> Result<bool>;

/// What the command was asked to do.
pub struct Options {
    /// The main checkout (where the config lives and `main` is fast-forwarded).
    pub repo: PathBuf,
    pub branches: Vec<String>,
    /// Stack and test, but neither push nor touch the main checkout.
    pub dry_run: bool,
    /// Block while another merge runs; if false, fail at once naming the holder.
    pub wait: bool,
    /// The folder of the lock that all clones share.
    pub host_lock: PathBuf,
    /// Never remove `target/` of the merge worktree after the run.
    pub keep_target: bool,
    /// Remove `target/` after the run when it is larger than this (bytes on disk).
    pub target_limit: u64,
}

/// The outcome.
#[derive(Debug, Default)]
pub struct Report {
    pub landed: Vec<String>,
    /// Branch and a one-line reason.
    pub dropped: Vec<(String, String)>,
    /// The pushed commit.
    pub pushed: Option<String>,
    /// Whether the pushed message carries `[skip ci]`.
    pub skip_ci: bool,
    /// How many times CI ran.
    pub ci_runs: usize,
}

#[derive(Clone, Debug)]
struct Branch {
    name: String,
    /// Commits not yet upstream, oldest first.
    commits: Vec<String>,
    /// Whether the commits include merge commits (cherry-picking would lose their content).
    merges: bool,
}

struct Conflict {
    branch: String,
    commit: String,
}

/// Config of every git call of the merge: no background `gc --auto` or `maintenance run --auto`
/// (a fetch starts one). Its `rerere gc` holds `MERGE_RR.lock` and fails the amend of `publish`.
const NO_MAINTENANCE: [&str; 4] = ["-c", "gc.auto=0", "-c", "maintenance.auto=false"];

#[derive(Clone)]
struct Git {
    dir: PathBuf,
}

impl Git {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.args(NO_MAINTENANCE).arg("-C").arg(&self.dir).args(args);
        c
    }

    /// Trimmed standard output; an error with git's message on failure.
    fn out(&self, args: &[&str]) -> Result<String> {
        let o = self
            .cmd(args)
            .stdin(Stdio::null())
            .output()
            .context("cannot start git")?;
        if !o.status.success() {
            bail!(
                "`git {}` failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&o.stderr).trim()
            );
        }
        Ok(String::from_utf8(o.stdout)?.trim().to_owned())
    }

    fn ok(&self, args: &[&str]) -> bool {
        self.cmd(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn rev(&self, spec: &str) -> Result<String> {
        self.out(&["rev-parse", "--verify", spec])
    }
}

/// The merge worktree path from `sc.mergeWorktree`, or the default below `repo`.
fn worktree_path(repo: &Git) -> PathBuf {
    match repo.out(&["config", "--get", "sc.mergeWorktree"]) {
        Ok(p) if !p.is_empty() => {
            let p = PathBuf::from(p);
            if p.is_absolute() { p } else { repo.dir.join(p) }
        }
        _ => repo.dir.join(".claude/worktrees/merge"),
    }
}

/// Who holds the merge lock, from the info file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pid: u32,
    /// `hh:mm:ss`, UTC.
    started: String,
    branches: Vec<String>,
}

impl std::fmt::Display for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} (pid {}, started {} UTC)",
            self.branches.join(" "),
            self.pid,
            self.started
        )
    }
}

impl Holder {
    fn parse(text: &str) -> Option<Self> {
        let mut l = text.lines();
        Some(Self {
            pid: l.next()?.parse().ok()?,
            started: l.next()?.to_owned(),
            branches: l.next()?.split(' ').map(str::to_owned).collect(),
        })
    }
}

/// The start time is only shown to a waiting run; it never reaches a result.
#[allow(clippy::disallowed_methods)]
fn now_hms() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        % 86400;
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

/// Held while a merge runs; the OS releases the lock when the process ends.
#[derive(Debug)]
pub struct MergeLock {
    _file: File,
    info: PathBuf,
}

impl Drop for MergeLock {
    fn drop(&mut self) {
        // Best effort, and before the file closes (and so before the lock goes).
        let _ = std::fs::remove_file(&self.info);
    }
}

fn lock_files(git_dir: &Path) -> (PathBuf, PathBuf) {
    (git_dir.join("sc-merge.lock"), git_dir.join("sc-merge.info"))
}

fn open_lock(path: &Path) -> Result<File> {
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))
}

/// The holder from the info file; `None` while it is missing or unreadable (the holder has the
/// lock but has not written it yet).
fn read_holder(info: &Path) -> Option<Holder> {
    Holder::parse(&std::fs::read_to_string(info).ok()?)
}

fn describe(h: Option<&Holder>) -> String {
    h.map_or_else(|| "(holder not known yet)".to_owned(), ToString::to_string)
}

/// Takes the exclusive merge lock in `git_dir`. If another run holds it, `on_wait` is called with
/// the holder and then the call blocks until the lock is free; with `wait` false it fails instead.
fn acquire(
    git_dir: &Path,
    branches: &[String],
    wait: bool,
    on_wait: &mut dyn FnMut(Option<&Holder>),
) -> Result<MergeLock> {
    let (lock, info) = lock_files(git_dir);
    let file = open_lock(&lock)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let holder = read_holder(&info);
            if !wait {
                bail!("a merge is already running: {}", describe(holder.as_ref()));
            }
            on_wait(holder.as_ref());
            file.lock().context("cannot lock the merge lock")?;
        }
        Err(TryLockError::Error(e)) => return Err(e).context("cannot lock the merge lock"),
    }
    // Write the info file whole (temporary file, then rename) so a reader never sees half of it.
    let tmp = info.with_extension("tmp");
    let mut f = File::create(&tmp)?;
    writeln!(
        f,
        "{}\n{}\n{}",
        std::process::id(),
        now_hms(),
        branches.join(" ")
    )?;
    std::fs::rename(&tmp, &info)?;
    Ok(MergeLock { _file: file, info })
}

/// Whether a merge holds the lock.
#[derive(Debug, PartialEq, Eq)]
enum Status {
    Free,
    /// The holder; `None` while its info is not written yet.
    Held(Option<Holder>),
}

fn status(git_dir: &Path) -> Result<Status> {
    let (lock, info) = lock_files(git_dir);
    let file = open_lock(&lock)?;
    match file.try_lock() {
        Ok(()) => Ok(Status::Free),
        Err(TryLockError::WouldBlock) => Ok(Status::Held(read_holder(&info))),
        Err(TryLockError::Error(e)) => Err(e).context("cannot test the merge lock"),
    }
}

/// The folder of the lock that every clone of the user on this host shares.
fn host_lock_dir() -> Result<PathBuf> {
    let home = std::env::home_dir().context("no home folder for the merge lock")?;
    let dir = home.join(".cache/siliconcraft/merge");
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    Ok(dir)
}

fn common_git_dir(repo: &Git) -> Result<PathBuf> {
    Ok(PathBuf::from(repo.out(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-common-dir",
    ])?))
}

struct Merger<'a> {
    wt: Git,
    ci: Ci<'a>,
    tested_tree: Option<String>,
    ci_runs: usize,
    dropped: Vec<(String, String)>,
}

impl Merger<'_> {
    fn reset_to(&self, rev: &str) -> Result<()> {
        self.wt.out(&["reset", "--hard", "-q", rev])?;
        self.wt.out(&["clean", "-fdq"])?;
        Ok(())
    }

    /// Cherry-picks `b` on HEAD. On a conflict the pick is aborted and HEAD is as before.
    fn pick(&self, b: &Branch) -> Result<Option<Conflict>> {
        let before = self.wt.rev("HEAD")?;
        for c in &b.commits {
            if !self.wt.ok(&[
                "cherry-pick",
                "--allow-empty",
                "--keep-redundant-commits",
                c,
            ]) {
                let _ = self.wt.ok(&["cherry-pick", "--abort"]);
                self.reset_to(&before)?;
                return Ok(Some(Conflict {
                    branch: b.name.clone(),
                    commit: self.wt.out(&["log", "-1", "--format=%h %s", c])?,
                }));
            }
        }
        Ok(None)
    }

    /// Resets to `base` and picks all `branches`; the first conflict ends it.
    fn stack_strict(&self, base: &str, branches: &[Branch]) -> Result<Option<Conflict>> {
        self.reset_to(base)?;
        for b in branches {
            if let Some(c) = self.pick(b)? {
                return Ok(Some(c));
            }
        }
        Ok(None)
    }

    /// Resets to `base`, picks the branches in turn and drops each one that conflicts.
    fn stack_dropping(&mut self, base: &str, branches: Vec<Branch>) -> Result<Vec<Branch>> {
        self.reset_to(base)?;
        let mut kept = Vec::new();
        for b in branches {
            match self.pick(&b)? {
                None => kept.push(b),
                Some(c) => self
                    .dropped
                    .push((c.branch, format!("conflict at {}", c.commit))),
            }
        }
        Ok(kept)
    }

    /// When no branch of a batch of two or more passed and each was dropped by the gate alone,
    /// runs the gate once on bare `base`; if that fails too, the reason of those drops is that
    /// `origin/main` itself fails, not the branches. `first` is the index in `dropped` of the
    /// first drop of this batch.
    fn confirm_red_main(&mut self, base: &str, batch: usize, first: usize) -> Result<()> {
        let all_gate = self.dropped.len() - first == batch
            && self.dropped[first..]
                .iter()
                .all(|(_, why)| why == "ci failed");
        if batch < 2 || !all_gate {
            return Ok(());
        }
        self.reset_to(base)?;
        if !self.run_ci()? {
            for d in &mut self.dropped[first..] {
                RED_MAIN.clone_into(&mut d.1);
            }
        }
        Ok(())
    }

    fn run_ci(&mut self) -> Result<bool> {
        self.run_gate(Gate::Quick)
    }

    fn run_gate(&mut self, gate: Gate) -> Result<bool> {
        self.ci_runs += 1;
        let dir = self.wt.dir.clone();
        (self.ci)(&dir, gate)
    }

    /// The branches of `batch` that pass on top of `prefix` (already known good). Tests the
    /// stack; on a failure (or a conflict) halves the batch.
    fn resolve(&mut self, base: &str, prefix: &[Branch], batch: &[Branch]) -> Result<Vec<Branch>> {
        if batch.is_empty() {
            return Ok(Vec::new());
        }
        let all: Vec<Branch> = prefix.iter().chain(batch).cloned().collect();
        let why = match self.stack_strict(base, &all)? {
            Some(c) => format!("conflict at {} with the other branches", c.commit),
            None if self.run_ci()? => {
                self.tested_tree = Some(self.wt.rev("HEAD^{tree}")?);
                return Ok(batch.to_vec());
            }
            None => "ci failed".to_owned(),
        };
        if batch.len() == 1 {
            self.dropped.push((batch[0].name.clone(), why));
            return Ok(Vec::new());
        }
        let (l, r) = batch.split_at(batch.len() / 2);
        let mut good = self.resolve(base, prefix, l)?;
        let with_l: Vec<Branch> = prefix.iter().chain(&good).cloned().collect();
        good.extend(self.resolve(base, &with_l, r)?);
        Ok(good)
    }

    /// The commits of `name` that are not upstream of `base`; `None` for an unknown branch.
    fn branch(&self, base: &str, name: &str) -> Result<Option<Branch>> {
        let tip = if self.wt.rev(&format!("{name}^{{commit}}")).is_ok() {
            name.to_owned()
        } else if self.wt.rev(&format!("origin/{name}^{{commit}}")).is_ok() {
            format!("origin/{name}")
        } else {
            return Ok(None);
        };
        let cherry = self.wt.out(&["cherry", base, &tip])?;
        let commits = cherry
            .lines()
            .filter_map(|l| l.strip_prefix("+ "))
            .map(str::to_owned)
            .collect();
        let merges = !self
            .wt
            .out(&["rev-list", "--merges", &format!("{base}..{tip}")])?
            .is_empty();
        Ok(Some(Branch {
            name: name.to_owned(),
            commits,
            merges,
        }))
    }
}

fn skip_ci_message(msg: &str) -> String {
    let mut lines = msg.trim_end().lines();
    let subject = lines.next().unwrap_or_default();
    let rest: Vec<&str> = lines.collect();
    let mut out = format!("{subject} [skip ci]");
    if !rest.is_empty() {
        out.push('\n');
        out.push_str(&rest.join("\n"));
    }
    out.push('\n');
    out
}

/// Lands the branches. See the module documentation.
///
/// # Errors
/// Git fails, CI cannot run, or `origin/main` keeps moving.
pub fn merge(opts: &Options, ci: Ci<'_>, docs: DocsInputs<'_>) -> Result<Report> {
    let repo = Git {
        dir: opts.repo.clone(),
    };
    let lock = |dir: &Path| {
        acquire(dir, &opts.branches, opts.wait, &mut |h| {
            eprintln!("merge: waiting for the merge of {}", describe(h));
        })
    };
    let _clone = lock(&common_git_dir(&repo)?)?;
    let _host = lock(&opts.host_lock)?;
    let result = merge_locked(&repo, opts, ci, docs);
    // Landed or not, and while the lock is held: no other merge uses the worktree meanwhile.
    if let Err(e) = trim_target(&worktree_path(&repo), opts) {
        eprintln!("merge: cannot trim target/: {e:#}");
    }
    result
}

fn merge_locked(repo: &Git, opts: &Options, ci: Ci<'_>, docs: DocsInputs<'_>) -> Result<Report> {
    let wt_path = worktree_path(repo);
    repo.out(&["fetch", "-q", "origin"])?;
    if !wt_path.join(".git").exists() {
        if let Some(p) = wt_path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let p = wt_path.to_string_lossy();
        repo.out(&["worktree", "add", "-q", "--detach", &p, "origin/main"])?;
    }
    check_merge_worktree(repo, &wt_path)?;
    let wt = Git { dir: wt_path };
    let mut m = Merger {
        wt: wt.clone(),
        ci,
        tested_tree: None,
        ci_runs: 0,
        dropped: Vec::new(),
    };
    let mut live = opts.branches.clone();
    let mut report = Report::default();
    let mut good: Vec<Branch> = Vec::new();
    for attempt in 0..=MAX_RETRIES {
        if attempt > 0 {
            eprintln!("merge: origin/main moved, rebuilding the stack (retry {attempt})");
        }
        wt.out(&["fetch", "-q", "origin"])?;
        let base = wt.rev("origin/main")?;
        m.tested_tree = None;
        let dropped_before = m.dropped.len();
        let mut batch = Vec::new();
        for name in std::mem::take(&mut live) {
            match m.branch(&base, &name)? {
                None => m.dropped.push((name, "unknown branch".to_owned())),
                Some(b) if b.commits.is_empty() => m
                    .dropped
                    .push((name, "nothing to land (already upstream)".to_owned())),
                Some(b) if b.merges => m
                    .dropped
                    .push((name, "contains merge commits; rebase it".to_owned())),
                Some(b) => batch.push(b),
            }
        }
        let kept = m.stack_dropping(&base, batch)?;
        let dropped_after_stack = m.dropped.len();
        let kept_len = kept.len();
        // After a move of `origin/main` that every branch survives, the tests of the batch
        // stand: only the check and the cheap checks run on the new tree.
        let clean_rebase = attempt > 0 && m.dropped.len() == dropped_before && !kept.is_empty();
        good = if clean_rebase && m.run_gate(Gate::Recheck)? {
            m.tested_tree = Some(wt.rev("HEAD^{tree}")?);
            kept
        } else {
            m.resolve(&base, &[], &kept)?
        };
        m.confirm_red_main(&base, kept_len, dropped_after_stack)?;
        live = good.iter().map(|b| b.name.clone()).collect();
        if good.is_empty() {
            break;
        }
        // Rebuild the final stack. Its tree is the tested one unless dropping a branch changed
        // what the others were tested with; then CI runs once more.
        if let Some(c) = m.stack_strict(&base, &good)? {
            bail!(
                "branch {} conflicts at {} on a stack that passed",
                c.branch,
                c.commit
            );
        }
        let head_tree = wt.rev("HEAD^{tree}")?;
        if m.tested_tree.as_deref() != Some(head_tree.as_str()) {
            if !m.run_ci()? {
                bail!("ci failed on the final stack of the surviving branches");
            }
            m.tested_tree = Some(head_tree.clone());
        }
        if opts.dry_run {
            break;
        }
        let skip_ci = !docs_changed(&wt, &base, docs)?;
        if !publish(&wt, &base, &head_tree, skip_ci)? {
            continue;
        }
        report.skip_ci = skip_ci;
        report.pushed = Some(wt.rev("HEAD")?);
        break;
    }
    if !opts.dry_run && !good.is_empty() && report.pushed.is_none() {
        bail!("origin/main kept moving; nothing was pushed (run again)");
    }
    report.landed = good.iter().map(|b| b.name.clone()).collect();
    report.dropped = m.dropped;
    report.ci_runs = m.ci_runs;
    if report.pushed.is_some() {
        wt.out(&["fetch", "-q", "origin"])?;
        fast_forward_main(repo);
    }
    Ok(report)
}

/// Default limit for `target/` of the merge worktree, in GiB. Measured: one worktree grew to
/// 416 GB through debug, release, doc and bench builds of many gate runs on a 945 GB disk, and
/// filled it twice (links and rustdoc failed with "Disk full"). Above the limit the incremental
/// folders go first (about two thirds of a grown `target/`; the next build keeps every compiled
/// unit); only if that is not enough does the whole folder go, and the next run rebuilds.
pub const DEFAULT_TARGET_LIMIT_GIB: u64 = 150;

/// Trims `target/` of the worktree when it is above the limit (`targetsize::trim`); prints one line.
fn trim_target(wt: &Path, opts: &Options) -> Result<()> {
    let target = wt.join("target");
    if opts.keep_target || !target.is_dir() {
        return Ok(());
    }
    if let Some(t) = targetsize::trim(&target, opts.target_limit)? {
        println!(
            "{}",
            targetsize::describe("merge", &target, t, opts.target_limit)
        );
    }
    Ok(())
}

/// Whether the stack changes docs inputs; if so, prints why `[skip ci]` is left out.
fn docs_changed(wt: &Git, base: &str, docs: DocsInputs<'_>) -> Result<bool> {
    let changed: Vec<String> = wt
        .out(&["diff", "--name-only", "--no-renames", base, "HEAD"])?
        .lines()
        .map(str::to_owned)
        .collect();
    let yes = docs(&wt.dir, &changed)?;
    if yes {
        eprintln!(
            "merge: [skip ci] left out: the batch changes docs inputs, so the GitHub run publishes the docs site (the head commit gets a Local-CI trailer, so that run skips the repeated check)"
        );
    }
    Ok(yes)
}

/// Amends the head commit with `[skip ci]` (or, when `skip_ci` is false, with the `Local-CI`
/// trailer for `head_tree`: the GitHub run then only publishes the docs) and pushes it. CI
/// passed on exactly this tree and the push fast-forwards an unchanged main, so the message may
/// say so; the amend keeps the tree.
/// Returns `false` when `origin/main` moved (the caller rebuilds the stack).
fn publish(wt: &Git, base: &str, head_tree: &str, skip_ci: bool) -> Result<bool> {
    wt.out(&["fetch", "-q", "origin"])?;
    if wt.rev("origin/main")? != base {
        return Ok(false);
    }
    // `[skip ci]` when nothing needs the GitHub run; else the trailer that lets that run skip
    // the repeated check and only build the docs. Either way the tree is the tested tree.
    let msg = wt.out(&["log", "-1", "--format=%B"])?;
    let file = tempfile::NamedTempFile::new()?;
    let text = if skip_ci {
        skip_ci_message(&msg)
    } else {
        local_ci::with_trailer(&msg, head_tree)
    };
    std::fs::write(file.path(), text)?;
    let f = file.path().to_string_lossy();
    wt.out(&["commit", "-q", "--amend", "--allow-empty", "-F", &f])?;
    if wt.rev("HEAD^{tree}")? != head_tree {
        bail!("the tree changed while amending the head commit");
    }
    if let Err(e) = wt.out(&["push", "-q", "origin", "HEAD:main"]) {
        eprintln!("merge: {e}");
        wt.out(&["fetch", "-q", "origin"])?;
        if wt.rev("origin/main")? != base {
            return Ok(false);
        }
        bail!("push failed and origin/main did not move; nothing was pushed");
    }
    Ok(true)
}

/// Refuses a merge worktree that is not a detached worktree of this repository: the merge
/// resets it hard, so it must never be the main checkout or a worktree with a branch.
fn check_merge_worktree(repo: &Git, path: &Path) -> Result<()> {
    let want = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let list = repo.out(&["worktree", "list", "--porcelain"])?;
    for (i, block) in list.split("\n\n").enumerate() {
        let Some(dir) = block.lines().find_map(|l| l.strip_prefix("worktree ")) else {
            continue;
        };
        let dir = PathBuf::from(dir);
        if dir.canonicalize().unwrap_or(dir) != want {
            continue;
        }
        if i == 0 {
            bail!(
                "{} is the main checkout, not a merge worktree",
                want.display()
            );
        }
        if let Some(b) = block.lines().find_map(|l| l.strip_prefix("branch ")) {
            bail!(
                "{} has {b} checked out, not a merge worktree",
                want.display()
            );
        }
        return Ok(());
    }
    bail!("{} is not a worktree of this repository", want.display())
}

/// Fast-forwards the main checkout's `main` if it is on `main` and has no changes to tracked
/// files; otherwise prints one line.
fn fast_forward_main(repo: &Git) {
    let on_main = repo
        .out(&["symbolic-ref", "--short", "-q", "HEAD"])
        .is_ok_and(|b| b == "main");
    let clean = repo
        .out(&["status", "--porcelain", "--untracked-files=no"])
        .is_ok_and(|s| s.is_empty());
    if on_main && clean && repo.ok(&["merge", "--ff-only", "-q", "origin/main"]) {
        println!("main checkout fast-forwarded");
    } else {
        println!(
            "note: main checkout not updated (not on a clean main); run `git merge --ff-only origin/main`"
        );
    }
}

/// The main checkout: the first entry of `git worktree list`.
fn main_checkout(from: &Path) -> Result<PathBuf> {
    let g = Git {
        dir: from.to_owned(),
    };
    let list = g.out(&["worktree", "list", "--porcelain"])?;
    list.lines()
        .find_map(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .context("no worktree listed")
}

/// The command of the CI step: `cargo xtask ci --quick --base origin/main` (`--recheck` for
/// [`Gate::Recheck`]) in the dev shell of the merge
/// worktree (`<worktree>/dev`), so that the merged tree is tested as it will be used: its
/// flake, not that of the checkout that started the merge, gives the tools and the environment
/// (a change of the flake is tested by the merge that lands it).
fn ci_command(dir: &Path, gate: Gate) -> (String, Vec<String>) {
    let mut args = vec!["cargo", "xtask", "ci"];
    match gate {
        Gate::Quick => args.extend(["--quick", "--base", "origin/main"]),
        Gate::Recheck => args.push("--recheck"),
    }
    (
        dir.join("dev").display().to_string(),
        args.iter().map(|s| (*s).to_owned()).collect(),
    )
}

/// The real CI step: the gate in the dev shell of the merge worktree.
fn real_ci(dir: &Path, gate: Gate) -> Result<bool> {
    // A stale `target/doc` once made rustdoc grow past 11 GB and get killed.
    let doc = dir.join("target").join("doc");
    if doc.is_dir() {
        std::fs::remove_dir_all(&doc).context("cannot remove target/doc")?;
    }
    let (program, args) = ci_command(dir, gate);
    let s = Command::new(&program)
        .args(&args)
        .current_dir(dir)
        .status()
        .context("cannot start the CI command")?;
    Ok(s.success())
}

/// The real docs-input check: the docs flag of the selection `cargo xtask ci` makes
/// (`affected::select`) for the changed files, loaded in the stack's worktree.
fn real_docs(dir: &Path, changed: &[String]) -> Result<bool> {
    let prev = std::env::current_dir()?;
    // The canonical path: `cargo metadata` reports paths under the resolved current directory.
    let root = dir.canonicalize()?;
    std::env::set_current_dir(&root)?;
    let sel = affected::load(&root).map(|ws| affected::select(&ws, changed));
    std::env::set_current_dir(prev)?;
    Ok(sel?.docs)
}

/// `cargo xtask merge --status`: prints the holder of the merge lock, or `free`.
///
/// # Errors
/// Git or the lock file fails.
pub fn print_status(from: &Path) -> Result<()> {
    let repo = Git {
        dir: main_checkout(from)?,
    };
    let held = match status(&host_lock_dir()?)? {
        Status::Free => status(&common_git_dir(&repo)?)?,
        held @ Status::Held(_) => held,
    };
    match held {
        Status::Free => println!("free"),
        Status::Held(h) => println!("{}", describe(h.as_ref())),
    }
    Ok(())
}

/// The command: prints one line per branch and the pushed commit.
///
/// # Errors
/// See [`merge`].
pub fn run(
    from: &Path,
    branches: Vec<String>,
    dry_run: bool,
    wait: bool,
    keep_target: bool,
    target_limit_gib: u64,
) -> Result<()> {
    let opts = Options {
        repo: main_checkout(from)?,
        branches,
        dry_run,
        wait,
        host_lock: host_lock_dir()?,
        keep_target,
        target_limit: target_limit_gib.saturating_mul(GIB),
    };
    let r = merge(&opts, &mut real_ci, &mut real_docs)?;
    for b in &r.landed {
        println!("{} {b}", if dry_run { "would land" } else { "landed" });
    }
    for (b, why) in &r.dropped {
        println!("dropped {b}: {why}");
    }
    match &r.pushed {
        Some(sha) => println!("pushed {sha}"),
        None if dry_run => println!("dry run: nothing pushed"),
        None => println!("nothing to push"),
    }
    exit_status(&r)
}

/// A merge that dropped a branch fails, so a script or a job sees it; the branches that
/// passed are pushed all the same.
fn exit_status(r: &Report) -> Result<()> {
    if r.dropped.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = r.dropped.iter().map(|(b, _)| b.as_str()).collect();
    bail!(
        "{} of {} branch(es) dropped: {}",
        names.len(),
        names.len() + r.landed.len(),
        names.join(", ")
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn git_calls_start_no_background_maintenance() {
        let g = Git {
            dir: PathBuf::from("/x"),
        };
        let args: Vec<String> = g
            .cmd(&["fetch", "-q", "origin"])
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let at = |a: &str| args.iter().position(|x| x == a);
        assert_eq!(
            args[..4],
            ["-c", "gc.auto=0", "-c", "maintenance.auto=false"]
        );
        assert!(at("-C") > at("maintenance.auto=false"));
        assert_eq!(args[args.len() - 3..], ["fetch", "-q", "origin"]);
    }

    use std::cell::Cell;
    /// The CI of a merge runs in the dev shell of the merge worktree, not of the checkout that
    /// started the merge.
    #[test]
    fn the_merge_ci_runs_in_the_dev_shell_of_the_merged_tree() {
        let (program, args) = super::ci_command(Path::new("/w/merge"), Gate::Quick);
        assert_eq!(program, "/w/merge/dev");
        assert_eq!(
            args,
            ["cargo", "xtask", "ci", "--quick", "--base", "origin/main"]
        );
    }

    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        Git {
            dir: dir.to_owned(),
        }
        .out(args)
        .unwrap()
    }

    fn identity(dir: &Path) {
        for (k, v) in [("user.name", "t"), ("user.email", "t@example.org")] {
            git(dir, &["config", k, v]);
        }
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        remote: PathBuf,
        work: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let remote = root.join("remote.git");
        let work = root.join("work");
        git(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        git(&root, &["clone", "-q", "remote.git", "work"]);
        identity(&work);
        git(
            &work,
            &[
                "config",
                "sc.mergeWorktree",
                root.join("mwt").to_str().unwrap(),
            ],
        );
        git(&work, &["checkout", "-q", "-b", "main"]);
        for f in ["a.txt", "b.txt", "c.txt", "shared.txt"] {
            std::fs::write(work.join(f), "base\n").unwrap();
        }
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", "base"]);
        git(&work, &["push", "-q", "-u", "origin", "main"]);
        Fixture {
            _tmp: tmp,
            root,
            remote,
            work,
        }
    }

    impl Fixture {
        /// A branch from main with one commit that writes `content` to `file`.
        fn branch(&self, name: &str, file: &str, content: &str) {
            git(&self.work, &["checkout", "-q", "-b", name, "main"]);
            let path = self.work.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
            git(&self.work, &["add", "."]);
            git(
                &self.work,
                &["commit", "-q", "-m", &format!("feat: {name}")],
            );
            git(&self.work, &["checkout", "-q", "main"]);
        }

        fn opts(&self, branches: &[&str], dry_run: bool) -> Options {
            Options {
                repo: self.work.clone(),
                branches: branches.iter().map(|s| (*s).to_owned()).collect(),
                dry_run,
                wait: true,
                host_lock: self.root.clone(),
                keep_target: true,
                target_limit: DEFAULT_TARGET_LIMIT_GIB * GIB,
            }
        }

        fn remote_log(&self) -> String {
            git(&self.remote, &["log", "--format=%s", "main"])
        }
    }

    #[test]
    fn three_independent_branches_land_with_one_ci_run() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        f.branch("two", "b.txt", "2\n");
        f.branch("three", "c.txt", "3\n");
        let r = merge(
            &f.opts(&["one", "two", "three"], false),
            &mut |_, _| Ok(true),
            &mut |_, _| Ok(false),
        )
        .unwrap();
        assert_eq!(r.ci_runs, 1);
        assert_eq!(r.landed, ["one", "two", "three"]);
        assert_eq!(r.dropped.len(), 0);
        assert!(r.skip_ci);
        let log = f.remote_log();
        assert!(
            log.starts_with("feat: three [skip ci]\nfeat: two\nfeat: one\nbase"),
            "{log}"
        );
        // The `[skip ci]` path writes no trailer.
        let body = git(&f.remote, &["log", "-1", "--format=%B", "main"]);
        assert!(!body.contains("Local-CI"), "{body}");
        // The clean main checkout followed.
        let head = git(&f.remote, &["rev-parse", "main"]);
        assert_eq!(git(&f.work, &["rev-parse", "HEAD"]), head);
        assert_eq!(r.pushed.as_deref(), Some(head.as_str()));
    }

    #[test]
    fn conflicting_branch_is_dropped_without_blocking_the_others() {
        let f = fixture();
        f.branch("one", "shared.txt", "one\n");
        f.branch("clash", "shared.txt", "clash\n");
        f.branch("two", "b.txt", "2\n");
        let r = merge(
            &f.opts(&["one", "clash", "two"], false),
            &mut |_, _| Ok(true),
            &mut |_, _| Ok(false),
        )
        .unwrap();
        assert_eq!(r.landed, ["one", "two"]);
        assert_eq!(r.dropped.len(), 1);
        assert_eq!(r.dropped[0].0, "clash");
        assert!(
            r.dropped[0].1.starts_with("conflict at "),
            "{:?}",
            r.dropped
        );
        assert_eq!(r.ci_runs, 1);
        assert!(!f.remote_log().contains("clash"));
    }

    #[test]
    fn failing_branch_is_bisected_out() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        f.branch("bad", "b.txt", "BAD\n");
        f.branch("two", "c.txt", "2\n");
        let mut ci =
            |dir: &Path, _| Ok(std::fs::read_to_string(dir.join("b.txt")).unwrap() != "BAD\n");
        let r = merge(
            &f.opts(&["one", "bad", "two"], false),
            &mut ci,
            &mut |_, _| Ok(false),
        )
        .unwrap();
        assert_eq!(r.landed, ["one", "two"]);
        assert_eq!(r.dropped, [("bad".to_owned(), "ci failed".to_owned())]);
        assert!(r.ci_runs > 1);
        assert!(r.skip_ci);
        let log = f.remote_log();
        assert!(log.contains("feat: one") && log.contains("feat: two") && !log.contains("bad"));
        let err = exit_status(&r).unwrap_err().to_string();
        assert_eq!(err, "1 of 3 branch(es) dropped: bad");
    }

    #[test]
    fn a_merge_that_drops_nothing_exits_zero_and_one_that_drops_all_fails() {
        let clean = Report {
            landed: vec!["one".to_owned()],
            ..Report::default()
        };
        assert!(exit_status(&clean).is_ok());
        let all = Report {
            dropped: vec![
                ("a".to_owned(), "ci failed".to_owned()),
                ("b".to_owned(), "conflict at 123 x".to_owned()),
            ],
            ..Report::default()
        };
        assert_eq!(
            exit_status(&all).unwrap_err().to_string(),
            "2 of 2 branch(es) dropped: a, b"
        );
    }

    #[test]
    fn a_failed_ci_run_leaves_no_trailer_and_pushes_nothing() {
        let f = fixture();
        f.branch("page", "docs/page.md", "text\n");
        let r = merge(
            &f.opts(&["page"], false),
            &mut |_, _| Ok(false),
            &mut |_, files| Ok(files.iter().any(|p| p.starts_with("docs/"))),
        )
        .unwrap();
        assert!(r.landed.is_empty() && r.pushed.is_none());
        assert_eq!(f.remote_log(), "base");
        let wt = f.root.join("mwt");
        let body = git(&wt, &["log", "-1", "--format=%B"]);
        assert!(!body.contains("Local-CI"), "{body}");
        assert!(local_ci::run(&f.remote, "main").is_err());
    }

    #[test]
    fn a_batch_with_docs_inputs_is_pushed_without_skip_ci() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        f.branch("page", "docs/page.md", "text\n");
        let mut seen = Vec::new();
        let mut docs = |_: &Path, files: &[String]| {
            seen = files.to_vec();
            Ok(files.iter().any(|p| p.starts_with("docs/")))
        };
        let r = merge(
            &f.opts(&["one", "page"], false),
            &mut |_, _| Ok(true),
            &mut docs,
        )
        .unwrap();
        assert_eq!(seen, ["a.txt", "docs/page.md"]);
        assert!(!r.skip_ci);
        assert_eq!(r.landed, ["one", "page"]);
        let log = f.remote_log();
        assert!(
            log.starts_with("feat: page\nfeat: one\nbase") && !log.contains("skip ci"),
            "{log}"
        );
        // The head commit names the tested tree; the other commit has no trailer.
        let tree = git(&f.remote, &["rev-parse", "main^{tree}"]);
        let body = git(&f.remote, &["log", "-1", "--format=%B", "main"]);
        assert_eq!(body, format!("feat: page\n\nLocal-CI: {tree}"));
        assert!(local_ci::run(&f.remote, "main").is_ok());
        assert!(local_ci::run(&f.remote, "main~1").is_err());
        let head = git(&f.remote, &["rev-parse", "main"]);
        assert_eq!(r.pushed.as_deref(), Some(head.as_str()));
    }

    /// A merge whose `origin/main` moves while gates run: the n-th gate pushes a change of
    /// `moves[n]` from a second clone (none once the list is used up). The recheck passes when
    /// `recheck_passes`; the docs check answers `docs`. Returns the report and the gates that ran.
    fn merge_with_moves(
        f: &Fixture,
        branches: &[&str],
        moves: &[&str],
        recheck_passes: bool,
        docs: bool,
    ) -> (Result<Report>, Vec<Gate>) {
        let other = f.root.join("other");
        git(&f.root, &["clone", "-q", "remote.git", "other"]);
        identity(&other);
        let gates = std::cell::RefCell::new(Vec::new());
        let mut ci = |_: &Path, gate: Gate| {
            let n = gates.borrow().len();
            gates.borrow_mut().push(gate);
            if let Some(file) = moves.get(n) {
                std::fs::write(other.join(file), format!("moved {n}\n")).unwrap();
                git(&other, &["commit", "-q", "-am", "chore: someone else"]);
                git(&other, &["push", "-q", "origin", "main"]);
            }
            Ok(gate == Gate::Quick || recheck_passes)
        };
        let r = merge(&f.opts(branches, false), &mut ci, &mut |_, _| Ok(docs));
        (r, gates.into_inner())
    }

    fn merge_with_move(
        f: &Fixture,
        branches: &[&str],
        file: &str,
        recheck_passes: bool,
    ) -> (Result<Report>, Vec<Gate>) {
        merge_with_moves(f, branches, &[file], recheck_passes, false)
    }

    #[test]
    fn a_clean_rebase_onto_a_moved_main_runs_the_recheck_only() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        let (r, gates) = merge_with_move(&f, &["one"], "c.txt", true);
        let r = r.unwrap();
        assert_eq!(gates, [Gate::Quick, Gate::Recheck]);
        assert_eq!(r.ci_runs, 2);
        assert_eq!(r.landed, ["one"]);
        let log = f.remote_log();
        assert!(
            log.starts_with("feat: one [skip ci]\nchore: someone else\nbase"),
            "{log}"
        );
    }

    #[test]
    fn a_conflicting_rebase_drops_the_branch_and_pushes_nothing() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        let (r, gates) = merge_with_move(&f, &["one"], "a.txt", true);
        let r = r.unwrap();
        assert_eq!(
            gates,
            [Gate::Quick],
            "no gate runs for a branch that conflicts"
        );
        assert!(r.landed.is_empty() && r.pushed.is_none());
        assert_eq!(r.dropped.len(), 1);
        assert!(
            r.dropped[0].1.starts_with("conflict at "),
            "{:?}",
            r.dropped
        );
        assert!(f.remote_log().starts_with("chore: someone else\nbase"));
    }

    #[test]
    fn a_failing_recheck_sends_the_batch_through_the_quick_gate_again() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        let (r, gates) = merge_with_move(&f, &["one"], "c.txt", false);
        let r = r.unwrap();
        assert_eq!(gates, [Gate::Quick, Gate::Recheck, Gate::Quick]);
        assert_eq!(r.landed, ["one"]);
        assert!(r.pushed.is_some());
    }

    #[test]
    fn a_conflicting_branch_leaves_the_rest_to_the_quick_gate() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        f.branch("two", "b.txt", "2\n");
        let (r, gates) = merge_with_move(&f, &["one", "two"], "b.txt", true);
        let r = r.unwrap();
        assert_eq!(gates, [Gate::Quick, Gate::Quick], "no recheck with a drop");
        assert_eq!(r.landed, ["one"]);
        assert_eq!(r.dropped.len(), 1);
        assert_eq!(r.dropped[0].0, "two");
        assert!(
            r.dropped[0].1.starts_with("conflict at "),
            "{:?}",
            r.dropped
        );
    }

    #[test]
    fn a_second_move_during_the_recheck_rechecks_again_and_pushes_the_trailer() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        let (r, gates) = merge_with_moves(&f, &["one"], &["c.txt", "shared.txt"], true, true);
        let r = r.unwrap();
        assert_eq!(gates, [Gate::Quick, Gate::Recheck, Gate::Recheck]);
        assert_eq!(r.landed, ["one"]);
        assert!(!r.skip_ci);
        let tree = git(&f.remote, &["rev-parse", "main^{tree}"]);
        let body = git(&f.remote, &["log", "-1", "--format=%B", "main"]);
        assert_eq!(
            body.trim_end(),
            format!("feat: one\n\nLocal-CI: {}", tree.trim())
        );
        assert!(local_ci::run(&f.remote, "main").is_ok());
        let log = f.remote_log();
        assert!(
            log.starts_with("feat: one\nchore: someone else\nchore: someone else\nbase"),
            "{log}"
        );
    }

    #[test]
    fn a_red_main_is_reported_and_not_blamed_on_the_branches() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        f.branch("two", "b.txt", "2\n");
        let runs = Cell::new(0);
        let mut ci = |_: &Path, _| {
            runs.set(runs.get() + 1);
            Ok(false)
        };
        let r = merge(&f.opts(&["one", "two"], false), &mut ci, &mut |_, _| {
            Ok(false)
        })
        .unwrap();
        assert!(r.landed.is_empty() && r.pushed.is_none());
        let why: Vec<&str> = r.dropped.iter().map(|(_, w)| w.as_str()).collect();
        assert_eq!(why, [RED_MAIN, RED_MAIN]);
        assert_eq!(
            runs.get(),
            4,
            "the stack, each branch, then bare origin/main"
        );
    }

    #[test]
    fn bad_branches_on_a_green_main_keep_their_own_reason() {
        let f = fixture();
        f.branch("one", "a.txt", "BAD\n");
        f.branch("two", "b.txt", "BAD\n");
        let mut ci = |dir: &Path, _| {
            Ok(!["a.txt", "b.txt"]
                .iter()
                .any(|n| std::fs::read_to_string(dir.join(n)).unwrap() == "BAD\n"))
        };
        let r = merge(&f.opts(&["one", "two"], false), &mut ci, &mut |_, _| {
            Ok(false)
        })
        .unwrap();
        let why: Vec<&str> = r.dropped.iter().map(|(_, w)| w.as_str()).collect();
        assert_eq!(why, ["ci failed", "ci failed"]);
    }

    #[test]
    fn the_recheck_command_runs_no_tests() {
        let (_, args) = ci_command(Path::new("/w"), Gate::Recheck);
        assert_eq!(args, ["cargo", "xtask", "ci", "--recheck"]);
    }

    #[test]
    fn branch_with_merge_commits_is_dropped() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        f.branch("side", "b.txt", "2\n");
        git(&f.work, &["checkout", "-q", "one"]);
        git(
            &f.work,
            &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
        );
        git(&f.work, &["checkout", "-q", "main"]);
        let r = merge(
            &f.opts(&["one"], false),
            &mut |_, _| Ok(true),
            &mut |_, _| Ok(false),
        )
        .unwrap();
        assert_eq!(r.landed.len(), 0);
        assert_eq!(
            r.dropped,
            [(
                "one".to_owned(),
                "contains merge commits; rebase it".to_owned()
            )]
        );
        assert_eq!(r.ci_runs, 0);
    }

    #[test]
    fn main_checkout_is_refused_as_merge_worktree() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        git(
            &f.work,
            &["config", "sc.mergeWorktree", f.work.to_str().unwrap()],
        );
        let e = merge(
            &f.opts(&["one"], false),
            &mut |_, _| Ok(true),
            &mut |_, _| Ok(false),
        )
        .unwrap_err();
        assert!(e.to_string().contains("main checkout"), "{e}");
        assert_eq!(git(&f.work, &["branch", "--show-current"]), "main");
    }

    #[test]
    fn dry_run_pushes_nothing() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        let before = git(&f.remote, &["rev-parse", "main"]);
        let r = merge(
            &f.opts(&["one"], true),
            &mut |_, _| Ok(true),
            &mut |_, _| Ok(false),
        )
        .unwrap();
        assert_eq!(r.landed, ["one"]);
        assert!(r.pushed.is_none());
        assert_eq!(git(&f.remote, &["rev-parse", "main"]), before);
    }

    #[test]
    fn dirty_main_checkout_is_left_alone() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        std::fs::write(f.work.join("b.txt"), "local edit\n").unwrap();
        let before = git(&f.work, &["rev-parse", "HEAD"]);
        merge(
            &f.opts(&["one"], false),
            &mut |_, _| Ok(true),
            &mut |_, _| Ok(false),
        )
        .unwrap();
        assert_eq!(git(&f.work, &["rev-parse", "HEAD"]), before);
    }

    #[test]
    fn unknown_and_upstream_branches_are_dropped() {
        let f = fixture();
        git(&f.work, &["branch", "same", "main"]);
        let r = merge(
            &f.opts(&["nope", "same"], false),
            &mut |_, _| Ok(true),
            &mut |_, _| Ok(false),
        )
        .unwrap();
        assert_eq!(r.landed.len(), 0);
        assert_eq!(r.dropped.len(), 2);
        assert_eq!(r.ci_runs, 0);
        assert!(r.pushed.is_none());
    }

    fn branches(b: &[&str]) -> Vec<String> {
        b.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // scoped thread: the test joins it, order is by lock
    fn second_lock_blocks_until_the_first_is_released() {
        use std::sync::mpsc::{TryRecvError, channel};
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_owned();
        let first = acquire(&dir, &branches(&["a", "b"]), true, &mut |_| {
            panic!("free lock")
        })
        .unwrap();
        let (waiting_tx, waiting_rx) = channel();
        let (done_tx, done_rx) = channel();
        std::thread::scope(|sc| {
            sc.spawn(|| {
                let l = acquire(&dir, &branches(&["c"]), true, &mut |h| {
                    waiting_tx.send(h.cloned()).unwrap();
                })
                .unwrap();
                done_tx.send(()).unwrap();
                drop(l);
            });
            // The second run reports the holder before it blocks (the timeout only bounds a
            // failure).
            let h = waiting_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("the second run did not wait")
                .expect("holder missing");
            assert_eq!(h.branches, ["a", "b"]);
            assert_eq!(h.pid, std::process::id());
            // Still blocked: only the lock can release it.
            assert_eq!(done_rx.try_recv().unwrap_err(), TryRecvError::Empty);
            drop(first);
            done_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("the second run did not get the lock");
        });
    }

    #[test]
    fn no_wait_fails_naming_the_holder() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        let git_dir = common_git_dir(&Git {
            dir: f.work.clone(),
        })
        .unwrap();
        let held = acquire(&git_dir, &branches(&["x", "y"]), true, &mut |_| {}).unwrap();
        let mut o = f.opts(&["one"], false);
        o.wait = false;
        let e = merge(&o, &mut |_, _| panic!("ci must not run"), &mut |_, _| {
            Ok(false)
        })
        .unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("already running"), "{msg}");
        assert!(msg.contains("x y"), "{msg}");
        assert!(
            msg.contains(&format!("pid {}", std::process::id())),
            "{msg}"
        );
        // Nothing was fetched, picked or pushed.
        assert!(!f.root.join("mwt").exists());
        drop(held);
        // Once free, the same call lands the branch.
        let r = merge(&o, &mut |_, _| Ok(true), &mut |_, _| Ok(false)).unwrap();
        assert_eq!(r.landed, ["one"]);
    }

    /// A merge of another clone holds only the lock of the host.
    #[test]
    fn a_merge_of_another_clone_holds_this_one_back() {
        let f = fixture();
        f.branch("one", "a.txt", "1\n");
        let other = acquire(&f.root, &branches(&["theirs"]), true, &mut |_| {}).unwrap();
        let mut o = f.opts(&["one"], false);
        o.wait = false;
        let e = merge(&o, &mut |_, _| panic!("ci must not run"), &mut |_, _| {
            Ok(false)
        })
        .unwrap_err();
        assert!(e.to_string().contains("already running: theirs"), "{e}");
        drop(other);
        let r = merge(&o, &mut |_, _| Ok(true), &mut |_, _| Ok(false)).unwrap();
        assert_eq!(r.landed, ["one"]);
    }

    #[test]
    fn status_shows_the_holder_then_free() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(status(tmp.path()).unwrap(), Status::Free);
        let l = acquire(tmp.path(), &branches(&["one", "two"]), true, &mut |_| {}).unwrap();
        let Status::Held(Some(h)) = status(tmp.path()).unwrap() else {
            panic!("not held")
        };
        assert_eq!(h.branches, ["one", "two"]);
        assert_eq!(h.pid, std::process::id());
        assert_eq!(h.started.len(), 8);
        drop(l);
        assert_eq!(status(tmp.path()).unwrap(), Status::Free);
    }

    fn opts_with(keep: bool, limit: u64) -> Options {
        Options {
            repo: PathBuf::new(),
            branches: Vec::new(),
            dry_run: false,
            wait: true,
            host_lock: PathBuf::new(),
            keep_target: keep,
            target_limit: limit,
        }
    }

    fn fake_target(wt: &Path) {
        let deep = wt.join("target/debug/deps");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("big.rlib"), vec![1u8; 64 * 1024]).unwrap();
    }

    #[test]
    fn target_above_the_limit_is_trimmed_and_below_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        fake_target(tmp.path());
        let inc = tmp.path().join("target/debug/incremental/c");
        std::fs::create_dir_all(&inc).unwrap();
        std::fs::write(inc.join("g.bin"), vec![1u8; 256 * 1024]).unwrap();
        trim_target(tmp.path(), &opts_with(false, GIB)).unwrap();
        assert!(inc.is_dir(), "below the limit");
        let limit = targetsize::disk_size(&tmp.path().join("target")).unwrap() - 128 * 1024;
        trim_target(tmp.path(), &opts_with(false, limit)).unwrap();
        assert!(!inc.exists(), "incremental goes first");
        assert!(tmp.path().join("target/debug/deps/big.rlib").exists());
        trim_target(tmp.path(), &opts_with(false, 1024)).unwrap();
        assert!(!tmp.path().join("target").exists(), "above the limit");
    }

    #[test]
    fn keep_target_keeps_a_huge_target() {
        let tmp = tempfile::tempdir().unwrap();
        fake_target(tmp.path());
        trim_target(tmp.path(), &opts_with(true, 0)).unwrap();
        assert!(tmp.path().join("target").is_dir());
    }

    #[test]
    fn skip_ci_goes_on_the_subject_only() {
        assert_eq!(
            skip_ci_message("fix: x\n\nbody\nmore\n"),
            "fix: x [skip ci]\n\nbody\nmore\n"
        );
        assert_eq!(skip_ci_message("fix: x\n"), "fix: x [skip ci]\n");
    }
}
