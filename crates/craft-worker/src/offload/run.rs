//! Submit, poll, wait, cancel, fetch and clean an offload job.
//!
//! The job directory `<root>/jobs/<job id>/` is the whole state: the runner keeps nothing
//! between calls, so any process can attach to a job by its id, and a lost connection loses
//! nothing. The engine runs in a session of its own and survives the connection.
//!
//! One probe ([`status`]) reads everything in one remote command: whether the engine process
//! still lives (its pid, checked against the job directory in its command line, so a reused
//! pid is not taken for it), `request.json`, `status.json`, `result.json` (each at most
//! [`JOB_FILE_CAP`] bytes) and the tail of `log.txt`. The process is checked before the
//! result is read, and the engine writes the result by rename before it exits, so "not
//! alive and no result" means the engine died without one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use serde_json::Value;

use crate::codes;
use crate::offload::config::{Engine, Host};
use crate::offload::input::Prepared;
use crate::offload::job::{
    FileRef, Hash, JOB_FILE_CAP, JobId, JobResult, Request, State, Status, clip,
};
use crate::offload::store::{Staged, Store, hash_file};
use crate::offload::transport::tail_text;

/// How many bytes of `log.txt` a probe reads.
pub const LOG_TAIL: usize = 4096;

/// The grace a cancelled engine gets after `SIGTERM`, before `SIGKILL`, in seconds; also the
/// grace of the wall-clock limit.
pub const CANCEL_GRACE_S: u32 = 10;

/// Where a job is, as the runner sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Created; the engine has not reported running yet.
    Queued,
    /// The engine runs.
    Running,
    /// The engine wrote a result with state `done`.
    Done,
    /// The engine wrote a result with state `failed`.
    Failed,
    /// Cancelled by the runner or the engine.
    Cancelled,
    /// The engine is gone without a result.
    Died,
    /// The far side stopped the engine at the wall-clock limit, without a result.
    WallLimit,
}

impl Phase {
    /// The name of the phase.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Queued => "queued",
            Phase::Running => "running",
            Phase::Done => "done",
            Phase::Failed => "failed",
            Phase::Cancelled => "cancelled",
            Phase::Died => "died",
            Phase::WallLimit => "wall_limit",
        }
    }

    /// True when the job has ended.
    #[must_use]
    pub fn ended(self) -> bool {
        !matches!(self, Phase::Queued | Phase::Running)
    }
}

/// What one probe of a job found.
#[derive(Clone, Debug)]
pub struct JobState {
    /// The job.
    pub id: JobId,
    /// Where it is.
    pub phase: Phase,
    /// True when the shell that runs the engine lives.
    pub alive: bool,
    /// The pid of the shell that runs the engine (the leader of its process group, so not the
    /// pid of the engine itself), from the pid file.
    pub pid: Option<u32>,
    /// Seconds the engine has run, by the clock of the far side: up to now while it runs, up to
    /// its recorded end once it ended (fixed from then on); `None` when neither is known.
    pub elapsed_s: Option<u64>,
    /// The token of the job folder (`nonce`), which a rerun checks before it moves the folder.
    pub nonce: Option<String>,
    /// The request.
    pub request: Option<Request>,
    /// The status the engine (or the runner) wrote last.
    pub status: Option<Status>,
    /// The result.
    pub result: Option<JobResult>,
    /// The last [`LOG_TAIL`] bytes of `log.txt`.
    pub log_tail: String,
}

/// How [`submit`] got its job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submission {
    /// A new job was started.
    Started,
    /// An equal request was done: its result is used (`WRK0219`).
    Reused,
    /// An equal request was still queued or running (`WRK0220`).
    Attached,
    /// An equal request had ended without success and was started again (`WRK0221`).
    Rerun,
    /// Another submit of an equal request made or replaced the job while this one ran, and that
    /// job has ended; its outcome is used (`WRK0239`).
    Ended,
}

impl Submission {
    /// The name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Submission::Started => "started",
            Submission::Reused => "reused",
            Submission::Attached => "attached",
            Submission::Rerun => "rerun",
            Submission::Ended => "ended",
        }
    }

    /// The note of the submission, if it has one.
    #[must_use]
    pub fn note(self, id: &JobId) -> Option<Diagnostic> {
        let (code, text) = match self {
            Submission::Started => return None,
            Submission::Reused => (codes::OFFLOAD_REUSED, "is done; its result is used"),
            Submission::Attached => (codes::OFFLOAD_ATTACHED, "still runs; waiting for it"),
            Submission::Rerun => (
                codes::OFFLOAD_RERUN,
                "had ended without success; it was started again",
            ),
            Submission::Ended => (
                codes::OFFLOAD_ENDED_MEANWHILE,
                "was made by another submit while this one ran and has ended; its outcome is used",
            ),
        };
        Some(Diagnostic::new(
            code,
            format!("job {id} of an equal request {text}"),
        ))
    }
}

/// What [`submit`] did.
#[derive(Clone, Debug)]
pub struct Submitted {
    /// The job.
    pub id: JobId,
    /// How.
    pub how: Submission,
    /// The staging of the inputs (empty for a reused or attached job).
    pub staged: Staged,
    /// The engine pid of a started job.
    pub pid: Option<u32>,
}

/// One fetched output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    /// The output name.
    pub name: String,
    /// The local file.
    pub path: PathBuf,
    /// Its reference.
    pub file: FileRef,
    /// False when the local file already had this content and nothing was copied.
    pub copied: bool,
}

pub(crate) fn bad_request(msg: String) -> Diagnostic {
    Diagnostic::new(codes::OFFLOAD_BAD_REQUEST, msg)
}

pub(crate) fn transport_error(
    host: &Host,
    what: &str,
    out: &crate::offload::transport::Output,
) -> Diagnostic {
    Diagnostic::new(
        codes::OFFLOAD_TRANSPORT,
        format!(
            "{what} on {} failed (exit {:?}): {}",
            host.transport.describe(),
            out.code,
            out.stderr_tail().trim()
        ),
    )
}

/// The directory of the jobs of `host`.
#[must_use]
pub fn jobs_dir(host: &Host) -> String {
    format!("{}/jobs", host.root)
}

/// The directory of job `id` on `host`.
#[must_use]
pub fn job_dir(host: &Host, id: &JobId) -> String {
    format!("{}/{id}", jobs_dir(host))
}

/// The probe script: `sh -c PROBE sh <job dir> <cap>`. Prints `missing`, or the lines
/// `now <s>`, `pid <pid> <alive 0|1> <start s>`, `made <s> <token or ->` (the time of
/// `request.json` and the content of `nonce`), `end <status> <s>` or `end none` (the content
/// of `end`), then for each job file `file <name> <n>` and `n` bytes and a line break (or
/// `none <name>`), then `log <n>`, `n` bytes and a line break. A file is read once into a
/// variable (`LC_ALL=C`, so the length is in bytes), so a rename between two reads cannot shift
/// the output. A missing folder while `<dir>.lock` exists (a swap of a rerun or a clean is
/// under way) is looked at again for up to 5 s before it reads as missing.
const PROBE: &str = r#"LC_ALL=C; export LC_ALL; d=$1; cap=$2; i=0; while [ ! -d "$d" ] && [ -d "$d.lock" ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i+1)); done; if [ ! -d "$d" ]; then echo missing; exit 0; fi; echo "now $(date +%s)"; p=0; alive=0; start=0; if [ -s "$d/pid" ]; then p=$(head -c 32 "$d/pid"); start=$(stat -c %Y "$d/pid" 2>/dev/null || echo 0); case $p in ''|*[!0-9]*) p=0;; *) if kill -0 "$p" 2>/dev/null && tr '\0' '\n' < "/proc/$p/cmdline" 2>/dev/null | grep -qxF -- "$d"; then alive=1; fi;; esac; fi; echo "pid $p $alive $start"; m=$(stat -c %Y "$d/request.json" 2>/dev/null || echo 0); n=$(head -c 64 "$d/nonce" 2>/dev/null | tr -cd '0-9a-f'); echo "made $m ${n:--}"; e=$(head -c 64 "$d/end" 2>/dev/null | tr -cd '0-9 '); echo "end ${e:-none}"; for f in request.json status.json result.json; do if [ -f "$d/$f" ]; then c=$(head -c "$((cap+1))" "$d/$f" 2>/dev/null; echo x); c=${c%x}; echo "file $f ${#c}"; printf '%s\n' "$c"; else echo "none $f"; fi; done; c=$(tail -c 4096 "$d/log.txt" 2>/dev/null; echo x); c=${c%x}; echo "log ${#c}"; printf '%s\n' "$c""#;

/// The exit statuses of `timeout` when it stopped the engine at the wall-clock limit: 124
/// after `SIGTERM`, 137 after the `SIGKILL` of its grace. A job ended at the limit only when it
/// also ran at least that long: an engine killed by signal 9 early also exits 137.
const WALL_STATUSES: [i64; 2] = [124, 137];

/// The shell function `lock` of the scripts that change a job folder (`d`, `n` a token, `to` the
/// start timeout): it makes `<d>.lock` (one `mkdir` wins); a lock older than the start timeout is
/// taken over by renaming it away first, which only one process can do, then made again.
const LOCK: &str = r#"lock() { l="$d.lock"; mkdir -- "$l" 2>/dev/null && return 0; a=$(( $(date +%s) - $(stat -c %Y -- "$l" 2>/dev/null || echo 0) )); [ "$a" -ge "$to" ] || return 1; mv -T -- "$l" "$l.stale-$n" 2>/dev/null || return 1; rm -rf -- "$l.stale-$n"; mkdir -- "$l" 2>/dev/null; }; "#;

/// A reader of the output of a remote script: lines, and byte runs of a stated length.
pub(crate) struct Cursor<'a> {
    pub(crate) b: &'a [u8],
    pub(crate) at: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn line(&mut self) -> Option<&'a str> {
        let rest = self.b.get(self.at..)?;
        let end = rest.iter().position(|&c| c == b'\n')?;
        self.at += end + 1;
        std::str::from_utf8(&rest[..end]).ok()
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        // The line break after the bytes.
        (self.b.get(self.at) == Some(&b'\n')).then(|| {
            self.at += 1;
            s
        })
    }
}

fn probe_error(host: &Host, what: &str) -> Diagnostic {
    Diagnostic::new(
        codes::OFFLOAD_TRANSPORT,
        format!(
            "the probe of a job on {} printed something unexpected: {}",
            host.transport.describe(),
            clip(what)
        ),
    )
}

/// What the folder of a job states, for [`phase_of`].
struct Facts<'a> {
    result: Option<&'a JobResult>,
    status: Option<&'a Status>,
    alive: bool,
    /// No pid file yet, and the folder is younger than the start timeout.
    starting: bool,
    wall_s: Option<u64>,
    end: Option<(i64, u64)>,
    /// The run time from the pid file to `end`.
    ran_s: Option<u64>,
}

/// The phase of a job from its folder: a result decides; else a `cancelled` status; else a
/// live engine; else a folder without `pid` younger than the start timeout (starting); else an
/// `end` with the exit status of `timeout` at the limit (wall limit); else died. It never
/// changes once the job ended.
fn phase_of(f: &Facts<'_>) -> Phase {
    if let Some(r) = f.result {
        return match r.state {
            State::Done => Phase::Done,
            State::Cancelled => Phase::Cancelled,
            _ => Phase::Failed,
        };
    }
    if f.status.is_some_and(|s| s.state == State::Cancelled) {
        Phase::Cancelled
    } else if f.alive {
        match f.status.map(|s| s.state) {
            None | Some(State::Queued) => Phase::Queued,
            Some(_) => Phase::Running,
        }
    } else if f.starting {
        // Made by a submit that has not started the engine yet.
        Phase::Queued
    } else if f.wall_s.is_some_and(|w| f.ran_s.is_some_and(|r| r >= w))
        && f.end.is_some_and(|(st, _)| WALL_STATUSES.contains(&st))
    {
        Phase::WallLimit
    } else {
        Phase::Died
    }
}

/// The `made` and `end` lines of the probe: the time of `request.json`, the token of the
/// folder, and the exit status and time of the end of the engine.
type MadeEnd = (u64, Option<String>, Option<(i64, u64)>);

fn made_and_end(host: &Host, c: &mut Cursor<'_>) -> Result<MadeEnd, Diagnostic> {
    let made_line = c.line().ok_or_else(|| probe_error(host, "no made line"))?;
    let (made, nonce) = match made_line.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["made", m, n] => (
            m.parse::<u64>().map_err(|_| probe_error(host, made_line))?,
            (*n != "-").then(|| (*n).to_owned()),
        ),
        _ => return Err(probe_error(host, made_line)),
    };
    let end_line = c.line().ok_or_else(|| probe_error(host, "no end line"))?;
    let end = match end_line.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["end", "none"] => None,
        ["end", st, t] => match (st.parse::<i64>(), t.parse::<u64>()) {
            (Ok(st), Ok(t)) => Some((st, t)),
            _ => return Err(probe_error(host, end_line)),
        },
        _ => return Err(probe_error(host, end_line)),
    };
    Ok((made, nonce, end))
}

/// Reads the state of job `id`. `None` when the host has no such job.
///
/// # Errors
///
/// `WRK0214` when a job file is malformed or too large, and the errors of the transport.
#[allow(
    clippy::many_single_char_names,
    reason = "the fields of the lines of the probe output"
)]
pub fn probe(host: &Host, id: &JobId) -> Result<Option<JobState>, Diagnostic> {
    let dir = job_dir(host, id);
    let cap = JOB_FILE_CAP.to_string();
    let out = host
        .transport
        .exec(&["sh", "-c", PROBE, "sh", &dir, &cap])?;
    if !out.success() || out.truncated {
        return Err(transport_error(host, "the probe of a job", &out));
    }
    let mut c = Cursor {
        b: &out.stdout,
        at: 0,
    };
    let first = c.line().ok_or_else(|| probe_error(host, "no output"))?;
    if first == "missing" {
        return Ok(None);
    }
    let num = |s: Option<&str>| s.and_then(|x| x.parse::<u64>().ok());
    let now = num(first.strip_prefix("now ")).ok_or_else(|| probe_error(host, first))?;
    let pid_line = c.line().ok_or_else(|| probe_error(host, "no pid line"))?;
    let f: Vec<&str> = pid_line.split_whitespace().collect();
    let (pid, alive, start) = match f.as_slice() {
        ["pid", p, a, s] => (
            num(Some(*p)).ok_or_else(|| probe_error(host, pid_line))?,
            *a == "1",
            num(Some(*s)).ok_or_else(|| probe_error(host, pid_line))?,
        ),
        _ => return Err(probe_error(host, pid_line)),
    };
    let (made, nonce, end) = made_and_end(host, &mut c)?;
    let mut files: [Option<&[u8]>; 3] = [None, None, None];
    for (i, name) in ["request.json", "status.json", "result.json"]
        .iter()
        .enumerate()
    {
        let l = c
            .line()
            .ok_or_else(|| probe_error(host, "a file line is missing"))?;
        if l == format!("none {name}") {
            continue;
        }
        let n = l
            .strip_prefix(&format!("file {name} "))
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| probe_error(host, l))?;
        files[i] = Some(
            c.bytes(n)
                .ok_or_else(|| probe_error(host, "a file is cut short"))?,
        );
    }
    let l = c.line().ok_or_else(|| probe_error(host, "no log line"))?;
    let n = l
        .strip_prefix("log ")
        .and_then(|n| n.parse::<usize>().ok())
        .ok_or_else(|| probe_error(host, l))?;
    let log = c
        .bytes(n)
        .ok_or_else(|| probe_error(host, "the log is cut short"))?;
    let request = files[0].map(Request::parse).transpose()?;
    let status = files[1].map(Status::parse).transpose()?;
    let result = files[2].map(JobResult::parse).transpose()?;
    let pid = u32::try_from(pid).ok().filter(|p| *p > 0);
    // The run time: up to now while the engine lives, up to its recorded end after; an engine
    // gone without an end record (killed with its shell) has none, so it never grows.
    let elapsed_s = match (pid.is_some() && start > 0, alive, end) {
        (true, true, _) => Some(now.saturating_sub(start)),
        (true, false, Some((_, t))) => Some(t.saturating_sub(start)),
        _ => None,
    };
    let phase = phase_of(&Facts {
        result: result.as_ref(),
        status: status.as_ref(),
        alive,
        starting: pid.is_none() && now.saturating_sub(made) < host.start_timeout_s,
        wall_s: request.as_ref().and_then(|r| r.limits.wall_s),
        end,
        ran_s: if alive { None } else { elapsed_s },
    });
    Ok(Some(JobState {
        id: id.clone(),
        phase,
        alive,
        pid,
        elapsed_s,
        nonce,
        request,
        status,
        result,
        log_tail: tail_text(log, LOG_TAIL),
    }))
}

/// Reads the state of job `id`.
///
/// # Errors
///
/// `WRK0215` when the host has no such job, and the errors of [`probe`].
pub fn status(host: &Host, id: &JobId) -> Result<JobState, Diagnostic> {
    probe(host, id)?.ok_or_else(|| unknown_job(host, id))
}

fn unknown_job(host: &Host, id: &JobId) -> Diagnostic {
    Diagnostic::new(
        codes::OFFLOAD_UNKNOWN_JOB,
        format!("host `{}` has no job {id}", host.alias),
    )
}

/// The script that makes a job folder: `sh -c MKJOB sh <dir> <status> <rerun 0|1> <token>
/// <token of the folder it replaces, or empty> <start timeout s>`, with `request.json` on its
/// standard input. The files are written in a temporary folder that is renamed into place, so
/// a job folder always has its request and its token, and the rename fails when another submit
/// made the folder first. A rerun takes the lock `<dir>.lock` (made with `mkdir`, so one
/// process holds it; one older than the start timeout is taken over), checks that the folder
/// still has the token the caller saw, and keeps the old folder as `<dir>.prev`. Exit status 3:
/// another submit made or replaced the folder first, so the caller attaches to it.
const MKJOB: &str = r#"d=$1; st=$2; rerun=$3; n=$4; old=$5; to=$6; tmp="$d.tmp-$n"; mkdir -p "${d%/*}" || exit 1; if ! { mkdir -- "$tmp" && mkdir -- "$tmp/out" && cat > "$tmp/request.json" && printf '%s' "$st" > "$tmp/status.json" && printf '%s' "$n" > "$tmp/nonce"; }; then rm -rf -- "$tmp"; exit 1; fi; if [ "$rerun" = 1 ]; then if ! lock; then rm -rf -- "$tmp"; exit 3; fi; l="$d.lock"; cur=$(head -c 64 "$d/nonce" 2>/dev/null | tr -cd '0-9a-f'); if [ "$cur" != "$old" ]; then rmdir -- "$l"; rm -rf -- "$tmp"; exit 3; fi; rm -rf -- "$d.prev" && mv -T -- "$d" "$d.prev" && mv -T -- "$tmp" "$d"; r=$?; rmdir -- "$l"; if [ $r != 0 ]; then rm -rf -- "$tmp"; exit 1; fi; exit 0; fi; if mv -T -- "$tmp" "$d" 2>/dev/null; then exit 0; fi; rm -rf -- "$tmp"; if [ -d "$d" ]; then exit 3; fi; exit 1"#;

/// Submits the prepared request `p` to `engine` on `host` (from
/// [`prepare`](crate::offload::input::prepare)). An equal request that is done is reused, one that runs is attached to, one
/// that ended without success is run again; otherwise the inputs are staged, the job
/// directory is made and the engine is started detached:
/// `[timeout -s TERM -k <grace> <wall_s>] <entry> --job <dir> --cas <dir>`.
///
/// # Errors
///
/// `WRK0218` when the request is too large, `WRK0235` when it does not fit the engine or its
/// files; the errors of the store and the transport.
pub fn submit(host: &Host, engine: &Engine, p: &Prepared) -> Result<Submitted, Diagnostic> {
    let req = &p.request;
    if req.engine.name != engine.name || req.engine.version != engine.version {
        return Err(Diagnostic::new(
            codes::OFFLOAD_PREPARED_MISMATCH,
            format!(
                "the request is for engine `{}` {}, the manifest is `{}` {}",
                req.engine.name, req.engine.version, engine.name, engine.version
            ),
        ));
    }
    for (name, f) in &req.inputs {
        let h = f.hash()?;
        if !p.files.iter().any(|(g, _)| *g == h) && !p.stored.contains(&h) {
            return Err(Diagnostic::new(
                codes::OFFLOAD_PREPARED_MISMATCH,
                format!("input `{name}` has neither a local file nor an object in the store"),
            ));
        }
    }
    let bytes = req.canonical();
    if bytes.len() > JOB_FILE_CAP {
        return Err(bad_request(format!(
            "the request has {} bytes, more than the cap of {JOB_FILE_CAP}",
            bytes.len()
        )));
    }
    let id = req.id();
    // `Some(token)`: a rerun that replaces the folder with that token (empty: none).
    let rerun = match probe(host, &id)? {
        None => None,
        Some(s) => match existing(&id, &s) {
            Some(done) => return Ok(done),
            None => Some(s.nonce.unwrap_or_default()),
        },
    };
    let store = Store::new(&host.root);
    let files: Vec<(Hash, &Path)> = p.files.iter().map(|(h, f)| (*h, f.as_path())).collect();
    let staged = store.ensure(host.transport.as_ref(), &files, &p.stored)?;
    let dir = job_dir(host, &id);
    let queued = Status {
        state: State::Queued,
        pid: None,
        started: None,
        updated: None,
        progress: None,
        message: Some("submitted".to_owned()),
    };
    let st = canonical_text(&queued);
    let nonce = crate::offload::store::nonce();
    let timeout = host.start_timeout_s.to_string();
    let script = format!("{LOCK}{MKJOB}");
    let mk = host.transport.exec_input(
        &[
            "sh",
            "-c",
            &script,
            "sh",
            &dir,
            &st,
            if rerun.is_some() { "1" } else { "0" },
            &nonce,
            rerun.as_deref().unwrap_or(""),
            &timeout,
        ],
        &bytes,
    )?;
    if mk.code == Some(3) {
        // Another submit made or replaced the folder first: follow its job.
        return followed(host, &id, staged);
    }
    if !mk.success() {
        return Err(transport_error(host, "making the job directory", &mk));
    }
    let argv = engine_argv(engine, req.limits.wall_s, &dir, store.dir());
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let log = format!("{dir}/log.txt");
    let Some(pid) = host.transport.spawn_detached(&argv, &log, &nonce)? else {
        // Another submit replaced the folder before the engine started: follow its job.
        return followed(host, &id, staged);
    };
    Ok(Submitted {
        id,
        how: if rerun.is_some() {
            Submission::Rerun
        } else {
            Submission::Started
        },
        staged,
        pid: Some(pid),
    })
}

/// The command line of the engine: its entry with `--job` and `--cas`, under a wall-clock limit
/// `timeout --foreground` first. `--foreground` keeps the engine in the process group of the
/// shell, so a cancel reaches it; without it GNU `timeout` makes a group of its own.
fn engine_argv(engine: &Engine, wall_s: Option<u64>, dir: &str, cas: &str) -> Vec<String> {
    let mut argv: Vec<String> = Vec::new();
    if let Some(w) = wall_s {
        argv.extend(
            ["timeout", "--foreground", "-s", "TERM", "-k"]
                .iter()
                .map(|a| (*a).to_owned()),
        );
        argv.extend([CANCEL_GRACE_S.to_string(), w.to_string()]);
    }
    argv.extend(engine.argv());
    argv.extend([
        "--job".to_owned(),
        dir.to_owned(),
        "--cas".to_owned(),
        cas.to_owned(),
    ]);
    argv
}

/// The submission of a job that another submit made or replaced first: what it is now.
fn followed(host: &Host, id: &JobId, staged: Staged) -> Result<Submitted, Diagnostic> {
    let s = status(host, id)?;
    Ok(existing(id, &s).unwrap_or(Submitted {
        id: id.clone(),
        how: Submission::Ended,
        staged,
        pid: s.pid,
    }))
}

/// The submission of a job that exists: reused when done, attached when it runs or starts or
/// its engine still lives; `None` when it ended without success and may run again.
fn existing(id: &JobId, s: &JobState) -> Option<Submitted> {
    let how = match s.phase {
        Phase::Done => Submission::Reused,
        Phase::Queued | Phase::Running => Submission::Attached,
        _ if s.alive => Submission::Attached,
        Phase::Failed | Phase::Cancelled | Phase::Died | Phase::WallLimit => return None,
    };
    Some(Submitted {
        id: id.clone(),
        how,
        staged: Staged::default(),
        pid: if how == Submission::Reused {
            None
        } else {
            s.pid
        },
    })
}

/// Compact JSON with sorted keys.
fn canonical_text<T: serde::Serialize>(v: &T) -> String {
    let v = serde_json::to_value(v).unwrap_or(Value::Null);
    String::from_utf8_lossy(&craft_api::json::canonical_bytes(&v)).into_owned()
}

/// The result of an ended job, or the diagnostic of how it ended: `WRK0208` (version),
/// `WRK0209` (failed), `WRK0210` (died), `WRK0211` (wall limit), `WRK0212` (cancelled),
/// `WRK0213` (no free GPU), `WRK0217` when it has not ended.
///
/// # Errors
///
/// As listed.
pub fn outcome(s: &JobState) -> Result<JobResult, Diagnostic> {
    let err = |code, m: String, ec: Option<&str>, em: Option<&str>| ended(s, code, m, ec, em);
    match s.phase {
        Phase::Queued | Phase::Running => Err(Diagnostic::new(
            codes::OFFLOAD_NOT_DONE,
            format!("job {} is {}", s.id, s.phase.as_str()),
        )),
        Phase::Done => {
            let Some(r) = &s.result else {
                return Err(Diagnostic::new(
                    codes::OFFLOAD_BAD_JOB_FILE,
                    format!("job {} is done without a result", s.id),
                ));
            };
            if let Some(req) = &s.request
                && (r.engine.version != req.engine.version || r.engine.name != req.engine.name)
            {
                return Err(err(
                    codes::OFFLOAD_VERSION_MISMATCH,
                    format!(
                        "job {}: the engine reports `{}` {}, the request pins `{}` {}",
                        s.id,
                        clip(&r.engine.name),
                        clip(&r.engine.version),
                        req.engine.name,
                        req.engine.version
                    ),
                    None,
                    None,
                ));
            }
            Ok(r.clone())
        }
        Phase::Failed => {
            let r = s.result.as_ref();
            let ec = r.and_then(|r| r.code.as_deref());
            let em = r.and_then(|r| r.message.as_deref());
            Err(err(
                failure_code(ec),
                format!(
                    "job {} failed: code `{}`: {}",
                    s.id,
                    clip(ec.unwrap_or("none")),
                    clip(em.unwrap_or(""))
                ),
                ec,
                em,
            ))
        }
        Phase::Cancelled => {
            let em = s
                .result
                .as_ref()
                .and_then(|r| r.message.as_deref())
                .or_else(|| s.status.as_ref().and_then(|st| st.message.as_deref()));
            Err(err(
                codes::OFFLOAD_CANCELLED,
                format!("job {} was cancelled: {}", s.id, clip(em.unwrap_or(""))),
                None,
                em,
            ))
        }
        Phase::Died => Err(err(
            codes::OFFLOAD_ENGINE_DIED,
            format!("job {}: the engine ended without writing result.json", s.id),
            None,
            None,
        )),
        Phase::WallLimit => Err(err(
            codes::OFFLOAD_WALL_LIMIT,
            format!(
                "job {} ran {} s, past its wall-clock limit of {} s, and was stopped",
                s.id,
                s.elapsed_s.unwrap_or(0),
                s.request
                    .as_ref()
                    .and_then(|r| r.limits.wall_s)
                    .unwrap_or(0)
            ),
            None,
            None,
        )),
    }
}

/// The code of a failed result by its failure code: `version`, `gpu` or `gpu_busy`, `wall`, or
/// any other.
fn failure_code(code: Option<&str>) -> craft_api::diag::Code {
    match code {
        Some("version") => codes::OFFLOAD_VERSION_MISMATCH,
        Some("gpu" | "gpu_busy") => codes::OFFLOAD_GPU_BUSY,
        Some("wall") => codes::OFFLOAD_WALL_LIMIT,
        _ => codes::OFFLOAD_ENGINE_FAILED,
    }
}

/// The diagnostic of a job that ended without a usable result: `message` with the last line
/// of its log, and a payload with the job, its phase, the failure code and message of the
/// engine and the log tail.
fn ended(
    s: &JobState,
    code: craft_api::diag::Code,
    message: String,
    engine_code: Option<&str>,
    engine_message: Option<&str>,
) -> Diagnostic {
    let last = s.log_tail.trim_end().lines().last().unwrap_or("");
    let message = if last.is_empty() {
        message
    } else {
        format!("{message}; last log line: {}", clip(last))
    };
    Diagnostic::new(code, message).with_payload(serde_json::json!({
        "job": s.id.as_str(),
        "phase": s.phase.as_str(),
        "code": engine_code,
        "message": engine_message,
        "log_tail": s.log_tail,
    }))
}

/// Waits for job `id` to end, probing every `poll`, and calls `on_progress` with each state
/// that differs from the last one. Cancelling `job` stops the wait (`KRN0003`), never the
/// remote job.
///
/// # Errors
///
/// The errors of [`status`] and [`outcome`].
pub fn wait(
    host: &Host,
    id: &JobId,
    poll: Duration,
    job: &Job,
    on_progress: &mut dyn FnMut(&JobState),
) -> Result<JobResult, Diagnostic> {
    let mut last: Option<(Phase, Option<u64>, Option<u64>)> = None;
    loop {
        let s = status(host, id)?;
        let key = (
            s.phase,
            s.status
                .as_ref()
                .and_then(|st| st.progress.as_ref())
                .map(|p| p.step),
            s.status
                .as_ref()
                .and_then(|st| st.updated)
                .map(f64::to_bits),
        );
        if last != Some(key) {
            on_progress(&s);
            last = Some(key);
        }
        if s.phase.ended() {
            return outcome(&s);
        }
        // Sleep in slices, so a cancellation is seen soon.
        let mut left = poll;
        while !left.is_zero() {
            job.check()?;
            let d = left.min(Duration::from_millis(100));
            std::thread::sleep(d);
            left -= d;
        }
        job.check()?;
    }
}

/// The script of a clean: `sh -c LOCK+CLEAN sh <dir> <token> <own token> <start timeout s>`.
/// Under the lock of the folder, it removes the folder and `<dir>.prev` only when the folder
/// still has the token the caller looked at. Exit status 3: the lock is held; 4: the token
/// differs.
const CLEAN: &str = r#"d=$1; tok=$2; n=$3; to=$4; lock || exit 3; cur=$(head -c 64 "$d/nonce" 2>/dev/null | tr -cd '0-9a-f'); if [ "$cur" != "$tok" ]; then rmdir -- "$d.lock"; exit 4; fi; rm -rf -- "$d" "$d.prev"; r=$?; rmdir -- "$d.lock"; exit $r"#;

/// The script of a cancel: `sh -c CANCEL sh <dir> <pid> <status>`. Sends `SIGTERM` to the
/// process group, waits up to the grace, sends `SIGKILL`, then writes the status (by rename)
/// unless the engine wrote a result.
const CANCEL: &str = r#"d=$1; p=$2; g=$3; cat > "$d/status.json.new" || exit 1; if tr '\0' '\n' < "/proc/$p/cmdline" 2>/dev/null | grep -qxF -- "$d"; then kill -TERM -"$p" 2>/dev/null; i=0; while kill -0 -"$p" 2>/dev/null && [ $i -lt $((g*10)) ]; do sleep 0.1; i=$((i+1)); done; kill -KILL -"$p" 2>/dev/null; fi; if [ ! -f "$d/result.json" ]; then mv -f "$d/status.json.new" "$d/status.json"; else rm -f "$d/status.json.new"; fi"#;

/// Cancels job `id`: kills the process group of its engine (`SIGTERM`, then `SIGKILL` after
/// [`CANCEL_GRACE_S`]) and writes state `cancelled`. A job that has ended is left as it is.
/// Returns the state after.
///
/// # Errors
///
/// `WRK0215` when there is no such job, `WRK0237` when it is starting (no pid yet), and the
/// errors of the transport.
pub fn cancel(host: &Host, id: &JobId) -> Result<JobState, Diagnostic> {
    let s = status(host, id)?;
    if s.phase == Phase::Queued && !s.alive {
        return Err(Diagnostic::new(
            codes::OFFLOAD_STARTING,
            format!(
                "job {id} is starting: its engine has no pid yet; cancel it again once it runs"
            ),
        ));
    }
    if let (true, Some(pid)) = (s.alive, s.pid) {
        let st = Status {
            state: State::Cancelled,
            pid: Some(pid),
            started: s.status.as_ref().and_then(|x| x.started),
            updated: None,
            progress: s.status.as_ref().and_then(|x| x.progress.clone()),
            message: Some("cancelled by offload.cancel".to_owned()),
        };
        let dir = job_dir(host, id);
        let out = host.transport.exec_input(
            &[
                "sh",
                "-c",
                CANCEL,
                "sh",
                &dir,
                &pid.to_string(),
                &CANCEL_GRACE_S.to_string(),
            ],
            canonical_text(&st).as_bytes(),
        )?;
        if !out.success() {
            return Err(transport_error(host, "the cancel", &out));
        }
    }
    status(host, id)
}

/// Copies the outputs `names` of the done job `id` (all when empty) into the local directory
/// `into`, checks each against its hash and writes the result as `into/result.json`. An
/// output whose local file already has its content is not copied again.
///
/// # Errors
///
/// `WRK0224` for a name the result does not have, `WRK0207` for a copy that does not match or
/// is larger than its result states, the errors of [`outcome`] for a job that is not done, and the errors of the transport.
#[allow(
    clippy::many_single_char_names,
    reason = "hash, size and file of one output"
)]
pub fn fetch(
    host: &Host,
    id: &JobId,
    names: &[String],
    into: &Path,
) -> Result<Vec<Fetched>, Diagnostic> {
    let s = status(host, id)?;
    let r = outcome(&s)?;
    let local_err = |p: &Path, e: std::io::Error| bad_request(format!("{}: {e}", p.display()));
    std::fs::create_dir_all(into).map_err(|e| local_err(into, e))?;
    let wanted: Vec<String> = if names.is_empty() {
        r.outputs.keys().cloned().collect()
    } else {
        names.to_vec()
    };
    let store = Store::new(&host.root);
    let mut out = Vec::with_capacity(wanted.len());
    for name in wanted {
        let f = r.outputs.get(&name).ok_or_else(|| {
            Diagnostic::new(
                codes::OFFLOAD_NO_SUCH_OUTPUT,
                format!(
                    "job {id} has no output `{}`; it has: {}",
                    clip(&name),
                    r.outputs.keys().cloned().collect::<Vec<_>>().join(", ")
                ),
            )
        })?;
        let h = f.hash()?;
        let dst = into.join(&name);
        if let Ok((g, n)) = hash_file(&dst)
            && g == h
            && n == f.bytes
        {
            out.push(Fetched {
                name,
                path: dst,
                file: f.clone(),
                copied: false,
            });
            continue;
        }
        let tmp = into.join(format!(".{name}.partial"));
        // The copy is bounded by the size the result states; a larger object is not copied.
        let _ = std::fs::remove_file(&tmp);
        host.transport.get(&store.path(&h), &tmp, f.bytes)?;
        let (g, n) = hash_file(&tmp).map_err(|e| {
            Diagnostic::new(
                codes::OFFLOAD_STAGING_MISMATCH,
                format!(
                    "output `{name}` of job {id} was not copied (larger than the {} bytes its result states, or missing): {e}",
                    f.bytes
                ),
            )
        })?;
        if g != h || n != f.bytes {
            let _ = std::fs::remove_file(&tmp);
            return Err(Diagnostic::new(
                codes::OFFLOAD_STAGING_MISMATCH,
                format!(
                    "output `{name}` of job {id} has {n} bytes and blake3 {}, the result names {} bytes and {}",
                    g.to_hex(),
                    f.bytes,
                    f.blake3
                ),
            ));
        }
        std::fs::rename(&tmp, &dst).map_err(|e| local_err(&dst, e))?;
        out.push(Fetched {
            name,
            path: dst,
            file: f.clone(),
            copied: true,
        });
    }
    let rp = into.join("result.json");
    std::fs::write(&rp, canonical_text(&r)).map_err(|e| local_err(&rp, e))?;
    Ok(out)
}

/// Removes the directory of job `id` (and `<id>.prev`) from `host`, under the lock of the folder
/// and only when the folder still has the token it was looked at with. The store keeps its
/// files: other jobs may name them.
///
/// # Errors
///
/// `WRK0215` when there is no such job, `WRK0216` when it runs or starts, `WRK0238` when the
/// lock is held or another submit replaced the folder, and the errors of the transport.
pub fn clean(host: &Host, id: &JobId) -> Result<JobState, Diagnostic> {
    let s = status(host, id)?;
    if s.alive || !s.phase.ended() {
        return Err(Diagnostic::new(
            codes::OFFLOAD_JOB_RUNNING,
            if s.alive {
                format!(
                    "job {id} still runs (pid {}); cancel it first",
                    s.pid.unwrap_or(0)
                )
            } else {
                format!(
                    "job {id} is starting (its engine has no pid yet); wait until it runs, then cancel it"
                )
            },
        ));
    }
    let dir = job_dir(host, id);
    let script = format!("{LOCK}{CLEAN}");
    let token = s.nonce.clone().unwrap_or_default();
    let n = crate::offload::store::nonce();
    let to = host.start_timeout_s.to_string();
    let out = host
        .transport
        .exec(&["sh", "-c", &script, "sh", &dir, &token, &n, &to])?;
    if matches!(out.code, Some(3 | 4)) {
        return Err(Diagnostic::new(
            codes::OFFLOAD_FOLDER_CHANGED,
            format!(
                "job {id}: {}; nothing was removed",
                if out.code == Some(3) {
                    "another command holds the lock of its folder"
                } else {
                    "another submit replaced its folder after it was looked at"
                }
            ),
        ));
    }
    if !out.success() {
        return Err(transport_error(host, "removing the job directory", &out));
    }
    Ok(s)
}
