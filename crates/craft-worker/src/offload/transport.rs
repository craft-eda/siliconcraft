//! How the runner reaches the far side: run a command, copy a file each way, start a detached
//! process, and check a copy against its hash.
//!
//! [`Local`] reaches this machine (paths are local paths); [`Ssh`] reaches another host through
//! the system `ssh` and `rsync`. Every command is a child of [`Process`] under [`watch`], so it
//! has a time limit and stops on cancellation. A command on the far side is an argument vector;
//! [`Ssh`] quotes each argument for the remote shell (a POSIX shell), so no file name or
//! parameter is parsed by it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;

use crate::codes;
use crate::offload::job::Hash;
use crate::proc::{Process, Watch, Watched, capture, watch};

/// The most bytes of standard output a transport command keeps.
const STDOUT_CAP: usize = 4 * 1024 * 1024;
/// The most bytes of standard error a transport command keeps, and a diagnostic quotes.
const STDERR_CAP: usize = 64 * 1024;
/// How much of standard error a diagnostic quotes.
const STDERR_TAIL: usize = 2048;
/// How much of standard output a diagnostic quotes.
const STDOUT_TAIL: usize = 256;
/// The time limits of the commands of a transport, from the host configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// A command that moves no file.
    pub command: Duration,
    /// One copy of a file.
    pub copy: Duration,
}

/// What a command printed and how it ended.
#[derive(Clone, Debug, Default)]
pub struct Output {
    /// The exit status, `None` when it ended on a signal.
    pub code: Option<i32>,
    /// Standard output, at most a cap.
    pub stdout: Vec<u8>,
    /// Standard error, at most a cap.
    pub stderr: Vec<u8>,
    /// True when standard output was longer than the cap.
    pub truncated: bool,
}

impl Output {
    /// True when it exited with status 0.
    #[must_use]
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// The last bytes of standard output, as text with control characters escaped.
    #[must_use]
    pub fn stdout_tail(&self) -> String {
        crate::offload::job::printable(&tail_text(&self.stdout, STDOUT_TAIL))
    }

    /// The last bytes of standard error, as text with control characters escaped.
    #[must_use]
    pub fn stderr_tail(&self) -> String {
        crate::offload::job::printable(&tail_text(&self.stderr, STDERR_TAIL))
    }
}

/// The last `n` bytes of `bytes`, as text.
pub(crate) fn tail_text(bytes: &[u8], n: usize) -> String {
    let from = bytes.len().saturating_sub(n);
    String::from_utf8_lossy(&bytes[from..]).into_owned()
}

/// The far side of an offload.
pub trait Transport: Send + Sync {
    /// A short name for messages: `local` or `ssh <alias>`.
    fn describe(&self) -> String;

    /// Runs `argv` on the far side with `input` as its standard input and returns what it
    /// printed, also when it fails. Text of any size goes to a command as its input, never as
    /// an argument (the argument list of a command is limited).
    ///
    /// # Errors
    ///
    /// `WRK0205` when it cannot run, `WRK0230` past its time limit, `WRK0206` when the host
    /// cannot be reached, `KRN0003` on cancellation.
    fn exec_input(&self, argv: &[&str], input: &[u8]) -> Result<Output, Diagnostic>;

    /// [`Transport::exec_input`] with no input.
    ///
    /// # Errors
    ///
    /// As [`Transport::exec_input`].
    fn exec(&self, argv: &[&str]) -> Result<Output, Diagnostic> {
        self.exec_input(argv, &[])
    }

    /// Copies the local file `local` to the path `remote` of the far side.
    ///
    /// # Errors
    ///
    /// As [`Transport::exec`].
    fn put(&self, local: &Path, remote: &str) -> Result<(), Diagnostic>;

    /// Copies the path `remote` of the far side to the local file `local`, at most `max_bytes`
    /// bytes: a larger file is not copied (the caller then finds no file or a short one).
    ///
    /// # Errors
    ///
    /// As [`Transport::exec`].
    fn get(&self, remote: &str, local: &Path, max_bytes: u64) -> Result<(), Diagnostic>;

    /// Starts `argv` on the far side in a session of its own (`setsid nohup`), detached from
    /// this connection, under a shell whose pid (also the process group of the engine) goes to
    /// `pid` next to `log`, with standard output and error appended to `log`. Returns the pid,
    /// or `None` without starting anything when the `nonce` of the folder of `log` is not
    /// `token`.
    ///
    /// # Errors
    ///
    /// As [`Transport::exec`]; `WRK0205` when no pid shows up.
    fn spawn_detached(
        &self,
        argv: &[&str],
        log: &str,
        token: &str,
    ) -> Result<Option<u32>, Diagnostic>;

    /// True when the file `remote` of the far side has the content of `local`, whose hash is
    /// `hash`. The check reads the copy on the far side.
    ///
    /// # Errors
    ///
    /// As [`Transport::exec`].
    fn verify(&self, local: &Path, remote: &str, hash: &Hash) -> Result<bool, Diagnostic>;
}

/// The shell script of [`Transport::spawn_detached`]:
/// `sh -c SPAWN sh <log> <pid file> <token> argv...`. It starts nothing and prints `token` when
/// the `nonce` of the folder of `log` is not `token` (another submit replaced the folder).
/// Else the inner shell (the session leader after `setsid`, so its pid is the process group)
/// writes its pid by rename and runs the engine as its child, in its own process group (the
/// engine is started with `timeout --foreground`, which keeps it there). It catches `SIGTERM`
/// with a handler that does nothing, so a cancel, which signals the whole group, ends the
/// engine and the shell still writes `end` next to the pid file by rename: the exit status of
/// the engine and the time by the clock of the host, in seconds since the epoch. Only a
/// `SIGKILL` of the shell leaves no `end`. The script waits up to 30 s for the pid file.
const SPAWN: &str = r#"log=$1; pidf=$2; tok=$3; shift 3; d=${log%/*}; if [ "$(head -c 64 "$d/nonce" 2>/dev/null)" != "$tok" ]; then echo token; exit 0; fi; rm -f "$pidf"; setsid nohup sh -c 'trap : TERM; echo $$ > "$0.tmp" && mv -f "$0.tmp" "$0" || exit 1; "$@"; s=$?; e=${0%/*}/end; echo "$s $(date +%s)" > "$e.tmp" && mv -f "$e.tmp" "$e"; exit $s' "$pidf" "$@" >>"$log" 2>&1 </dev/null & i=0; while [ ! -s "$pidf" ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done; cat "$pidf" 2>/dev/null"#;

/// The directory part of a path on the far side (`/` separated).
pub(crate) fn remote_parent(p: &str) -> &str {
    match p.rfind('/') {
        Some(0) => "/",
        Some(i) => &p[..i],
        None => ".",
    }
}

fn spawn_with(
    t: &dyn Transport,
    argv: &[&str],
    log: &str,
    token: &str,
) -> Result<Option<u32>, Diagnostic> {
    let pidf = format!("{}/pid", remote_parent(log));
    let mut full: Vec<&str> = vec!["sh", "-c", SPAWN, "sh", log, pidf.as_str(), token];
    full.extend_from_slice(argv);
    let out = t.exec(&full)?;
    let text = String::from_utf8_lossy(&out.stdout);
    if out.success() && text.trim() == "token" {
        return Ok(None);
    }
    match text.trim().parse::<u32>() {
        Ok(pid) if out.success() && pid > 0 => Ok(Some(pid)),
        _ => Err(Diagnostic::new(
            codes::OFFLOAD_TRANSPORT,
            format!(
                "the engine did not start on {}: no pid in `{pidf}` (exit {:?}, output `{}`): {}",
                t.describe(),
                out.code,
                out.stdout_tail().trim(),
                out.stderr_tail().trim()
            ),
        )),
    }
}

/// The absolute path of `name` in the `PATH` of this process.
fn which(name: &str) -> Result<PathBuf, Diagnostic> {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            Diagnostic::new(
                codes::OFFLOAD_TOOL_MISSING,
                format!("`{name}` is not on PATH"),
            )
        })
}

/// The variables a transport command keeps from this process: the search path, the home
/// directory and the user (ssh reads its files from there) and the ssh agent.
fn kept_env() -> Vec<(OsString, OsString)> {
    ["PATH", "HOME", "USER", "LOGNAME", "SSH_AUTH_SOCK"]
        .iter()
        .filter_map(|k| std::env::var_os(k).map(|v| (OsString::from(k), v)))
        .collect()
}

/// A file that holds `input`, open for reading from its start, with no name left on disk.
fn input_file(input: &[u8]) -> std::io::Result<std::fs::File> {
    use std::io::{Seek, Write};
    let path = std::env::temp_dir().join(format!(
        "sc-offload-input-{}",
        crate::offload::store::nonce()
    ));
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    let _ = std::fs::remove_file(&path);
    f.write_all(input)?;
    f.rewind()?;
    Ok(f)
}

/// Runs `program` with `args` and `input` on its standard input under [`watch`], in the folder
/// `/` (so every local path a caller gives it must be absolute), and returns what it printed.
fn run_tool(
    program: &Path,
    args: &[OsString],
    input: &[u8],
    env: &[(OsString, OsString)],
    job: &Job,
    wall: Duration,
) -> Result<Output, Diagnostic> {
    let fail = |what: String| Diagnostic::new(codes::OFFLOAD_TRANSPORT, what);
    let name = program.file_name().map_or_else(
        || program.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let (out_w, out_c) =
        capture(STDOUT_CAP).map_err(|e| fail(format!("pipe for `{name}`: {e}")))?;
    let (err_w, err_c) =
        capture(STDERR_CAP).map_err(|e| fail(format!("pipe for `{name}`: {e}")))?;
    let stdin = if input.is_empty() {
        None
    } else {
        Some(input_file(input).map_err(|e| fail(format!("input file for `{name}`: {e}")))?)
    };
    let mut p = Process::spawn_env(program, args, env, Path::new("/"), stdin, out_w, err_w)
        .map_err(|e| fail(format!("`{name}` cannot start: {e}")))?;
    let w = watch(
        &mut p,
        &Watch {
            job,
            wall,
            memory_bytes: None,
            // A detached engine must outlive the command that started it.
            kill_leftovers: false,
        },
    )
    .map_err(|e| fail(format!("waiting for `{name}`: {e}")))?;
    drop(p);
    let (stdout, truncated) = out_c.finish();
    let (stderr, _) = err_c.finish();
    match w.ended {
        Watched::Exited(status) => Ok(Output {
            code: status.code(),
            stdout,
            stderr,
            truncated,
        }),
        Watched::TimedOut => Err(Diagnostic::new(
            codes::OFFLOAD_TIMEOUT,
            format!(
                "`{name}` ran longer than {} s and was stopped",
                wall.as_secs()
            ),
        )),
        Watched::OverMemory => Err(fail(format!("`{name}` used too much memory"))),
        Watched::Cancelled(d) => Err(*d),
    }
}

/// This machine as the far side: paths are local paths.
#[derive(Debug)]
pub struct Local {
    job: Job,
    env: Vec<(OsString, OsString)>,
    limits: Limits,
}

impl Local {
    /// The local transport; `job` cancels its commands.
    #[must_use]
    pub fn new(job: Job, limits: Limits) -> Local {
        Local {
            job,
            env: kept_env(),
            limits,
        }
    }
}

fn copy_file(from: &Path, to: &Path) -> Result<(), Diagnostic> {
    std::fs::copy(from, to).map(|_| ()).map_err(|e| {
        Diagnostic::new(
            codes::OFFLOAD_TRANSPORT,
            format!("copy {} to {}: {e}", from.display(), to.display()),
        )
    })
}

impl Transport for Local {
    fn describe(&self) -> String {
        "local".to_owned()
    }

    fn exec_input(&self, argv: &[&str], input: &[u8]) -> Result<Output, Diagnostic> {
        let Some((first, rest)) = argv.split_first() else {
            return Err(Diagnostic::new(codes::OFFLOAD_TRANSPORT, "empty command"));
        };
        let program = if first.contains('/') {
            PathBuf::from(first)
        } else {
            which(first)?
        };
        let rest: Vec<OsString> = rest.iter().map(OsString::from).collect();
        run_tool(
            &program,
            &rest,
            input,
            &self.env,
            &self.job,
            self.limits.command,
        )
    }

    fn put(&self, local: &Path, remote: &str) -> Result<(), Diagnostic> {
        copy_file(local, Path::new(remote))
    }

    fn get(&self, remote: &str, local: &Path, max_bytes: u64) -> Result<(), Diagnostic> {
        let size = std::fs::metadata(remote).map_or(0, |m| m.len());
        if size > max_bytes {
            // Not copied: the caller finds no file and says so.
            return Ok(());
        }
        copy_file(Path::new(remote), local)
    }

    fn spawn_detached(
        &self,
        argv: &[&str],
        log: &str,
        token: &str,
    ) -> Result<Option<u32>, Diagnostic> {
        spawn_with(self, argv, log, token)
    }

    fn verify(&self, _local: &Path, remote: &str, hash: &Hash) -> Result<bool, Diagnostic> {
        let (h, _) = crate::offload::store::hash_file(Path::new(remote)).map_err(|e| {
            Diagnostic::new(codes::OFFLOAD_TRANSPORT, format!("read {remote}: {e}"))
        })?;
        Ok(&h == hash)
    }
}

/// The settings of an [`Ssh`] transport, from the host configuration.
#[derive(Clone, Debug)]
pub struct SshConfig {
    /// `user@host` or `host`.
    pub target: String,
    /// The private key, given to ssh with `-i` and `IdentitiesOnly=yes`.
    pub identity: Option<PathBuf>,
    /// More ssh arguments, for example `-o UserKnownHostsFile=<file>`.
    pub options: Vec<String>,
    /// The ssh connect timeout in seconds.
    pub connect_timeout_s: u32,
}

/// Another host through the system `ssh` and `rsync`. Connections are non-interactive
/// (`BatchMode=yes`) with a connect timeout and keep-alives, so a lost host ends a command
/// with exit status 255 (`WRK0206`) instead of a hang.
#[derive(Debug)]
pub struct Ssh {
    cfg: SshConfig,
    client: PathBuf,
    rsync_client: PathBuf,
    env: Vec<(OsString, OsString)>,
    job: Job,
    limits: Limits,
}

/// `s` quoted for a POSIX shell: in single quotes, with each `'` written `'\''`.
#[must_use]
pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// `s` quoted for the `-e` argument of rsync: in single quotes, each `'` doubled.
#[must_use]
pub fn rsync_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// `p` as an absolute path: the tools run in the folder `/`, so a relative path would name
/// another file (and one whose first part holds a `:` would read as a host).
fn absolute(p: &Path) -> Result<PathBuf, Diagnostic> {
    std::path::absolute(p).map_err(|e| {
        Diagnostic::new(
            codes::OFFLOAD_TRANSPORT,
            format!("cannot make {} absolute: {e}", p.display()),
        )
    })
}

impl Ssh {
    /// The ssh transport; `job` cancels its commands.
    ///
    /// # Errors
    ///
    /// `WRK0231` when `ssh` or `rsync` is not on `PATH`.
    pub fn new(cfg: SshConfig, job: Job, limits: Limits) -> Result<Ssh, Diagnostic> {
        Ok(Ssh::with_programs(
            cfg,
            job,
            limits,
            which("ssh")?,
            which("rsync")?,
        ))
    }

    /// The ssh transport with the given `ssh` and `rsync` programs (absolute paths).
    #[must_use]
    pub fn with_programs(
        cfg: SshConfig,
        job: Job,
        limits: Limits,
        ssh: PathBuf,
        rsync: PathBuf,
    ) -> Ssh {
        Ssh {
            cfg,
            client: ssh,
            rsync_client: rsync,
            env: kept_env(),
            job,
            limits,
        }
    }

    /// The options of every ssh call, before the target: the options of the host first, so
    /// they win over ours (ssh takes the first value of an option).
    #[must_use]
    pub fn ssh_options(&self) -> Vec<String> {
        let mut o = self.cfg.options.clone();
        o.extend([
            "-o".to_owned(),
            "BatchMode=yes".to_owned(),
            "-o".to_owned(),
            format!("ConnectTimeout={}", self.cfg.connect_timeout_s),
            "-o".to_owned(),
            "ServerAliveInterval=15".to_owned(),
            "-o".to_owned(),
            "ServerAliveCountMax=4".to_owned(),
        ]);
        if let Some(id) = &self.cfg.identity {
            o.push("-i".to_owned());
            o.push(id.display().to_string());
            o.push("-o".to_owned());
            o.push("IdentitiesOnly=yes".to_owned());
        }
        o
    }

    /// The `-e` argument of rsync: the ssh command with its options, each quoted as rsync
    /// reads that argument (it splits on spaces, keeps the text inside single quotes as one
    /// word, and reads a doubled single quote inside them as one quote; a backslash is no
    /// escape).
    #[must_use]
    pub fn rsync_shell(&self) -> String {
        std::iter::once(self.client.display().to_string())
            .chain(self.ssh_options())
            .map(|a| rsync_quote(&a))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn remote_spec(&self, remote: &str) -> String {
        format!("{}:{remote}", self.cfg.target)
    }

    /// Maps exit status 255 (ssh's own failure) to `WRK0206`.
    fn checked(&self, out: Output, what: &str) -> Result<Output, Diagnostic> {
        if out.code == Some(255) {
            return Err(Diagnostic::new(
                codes::OFFLOAD_UNREACHABLE,
                format!(
                    "{what}: ssh to {} failed: {}",
                    self.cfg.target,
                    out.stderr_tail().trim()
                ),
            ));
        }
        Ok(out)
    }

    /// Runs rsync with `args` after the shell option.
    fn rsync(&self, args: &[OsString], what: &str) -> Result<Output, Diagnostic> {
        let mut all: Vec<OsString> = vec![
            // Arguments are sent to the far side without its shell (`--protect-args`).
            "-s".into(),
            "-e".into(),
            self.rsync_shell().into(),
        ];
        all.extend_from_slice(args);
        let out = run_tool(
            &self.rsync_client,
            &all,
            &[],
            &self.env,
            &self.job,
            self.limits.copy,
        )?;
        // rsync passes on ssh's 255; its own codes 10, 12, 30 and 35 are connection and I/O
        // errors of the remote side.
        if matches!(out.code, Some(255 | 10 | 12 | 30 | 35)) {
            return Err(Diagnostic::new(
                codes::OFFLOAD_UNREACHABLE,
                format!(
                    "{what}: rsync to {} lost the connection (exit {:?}): {}",
                    self.cfg.target,
                    out.code,
                    out.stderr_tail().trim()
                ),
            ));
        }
        Ok(out)
    }
}

impl Transport for Ssh {
    fn describe(&self) -> String {
        format!("ssh {}", self.cfg.target)
    }

    fn exec_input(&self, argv: &[&str], input: &[u8]) -> Result<Output, Diagnostic> {
        let remote = argv
            .iter()
            .map(|a| shell_quote(a))
            .collect::<Vec<_>>()
            .join(" ");
        let mut call: Vec<OsString> = self.ssh_options().into_iter().map(OsString::from).collect();
        call.push("--".into());
        call.push(self.cfg.target.clone().into());
        call.push(remote.into());
        let out = run_tool(
            &self.client,
            &call,
            input,
            &self.env,
            &self.job,
            self.limits.command,
        )?;
        self.checked(out, argv.first().copied().unwrap_or("ssh"))
    }

    fn put(&self, local: &Path, remote: &str) -> Result<(), Diagnostic> {
        let local = &absolute(local)?;
        let out = self.rsync(
            &[
                // A link is copied as the file it points to.
                "-L".into(),
                "--chmod=F444".into(),
                "--".into(),
                local.as_os_str().to_owned(),
                self.remote_spec(remote).into(),
            ],
            "put",
        )?;
        if out.success() {
            Ok(())
        } else {
            Err(Diagnostic::new(
                codes::OFFLOAD_TRANSPORT,
                format!(
                    "rsync of {} to {remote} failed (exit {:?}): {}",
                    local.display(),
                    out.code,
                    out.stderr_tail().trim()
                ),
            ))
        }
    }

    fn get(&self, remote: &str, local: &Path, max_bytes: u64) -> Result<(), Diagnostic> {
        let local = &absolute(local)?;
        let out = self.rsync(
            &[
                // A larger file is not copied.
                format!("--max-size={max_bytes}").into(),
                "--".into(),
                self.remote_spec(remote).into(),
                local.as_os_str().to_owned(),
            ],
            "get",
        )?;
        if out.success() {
            Ok(())
        } else {
            Err(Diagnostic::new(
                codes::OFFLOAD_TRANSPORT,
                format!(
                    "rsync of {remote} to {} failed (exit {:?}): {}",
                    local.display(),
                    out.code,
                    out.stderr_tail().trim()
                ),
            ))
        }
    }

    fn spawn_detached(
        &self,
        argv: &[&str],
        log: &str,
        token: &str,
    ) -> Result<Option<u32>, Diagnostic> {
        spawn_with(self, argv, log, token)
    }

    /// A dry run of rsync with whole-file checksums (`-c -n`): the far side reads its copy
    /// and compares the checksum with the local file, whose blake3 hash the caller computed.
    /// No name in the output means the two are equal.
    fn verify(&self, local: &Path, remote: &str, _hash: &Hash) -> Result<bool, Diagnostic> {
        let local = &absolute(local)?;
        let out = self.rsync(
            &[
                "-L".into(),
                "-c".into(),
                "-n".into(),
                "--out-format=%n".into(),
                "--".into(),
                local.as_os_str().to_owned(),
                self.remote_spec(remote).into(),
            ],
            "verify",
        )?;
        if !out.success() {
            return Err(Diagnostic::new(
                codes::OFFLOAD_TRANSPORT,
                format!(
                    "checksum check of {remote} failed (exit {:?}): {}",
                    out.code,
                    out.stderr_tail().trim()
                ),
            ));
        }
        Ok(out.stdout.iter().all(u8::is_ascii_whitespace))
    }
}
