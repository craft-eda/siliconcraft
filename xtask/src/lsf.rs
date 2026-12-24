//! Batch jobs on a pool of build hosts: `cargo xtask lsf [options] -- <command>`.
//!
//! The command runs in this checkout inside the dev shell, in a job of the LSF batch scheduler
//! that may land on any host of a small pool. Each host keeps its own mbx store and target
//! folders on its local disk, so a job on a host that built the same crates before restores
//! them instead of compiling (page `contributing`, design page `build-cache`). The site values
//! are local git config, never committed:
//!
//! - `sc.lsf.profile` (required): the shell file of the site that puts the LSF commands on `PATH`
//!   and sets `LSF_ENVDIR`.
//! - `sc.lsf.hosts` (required): the pool, host names separated by spaces.
//! - `sc.lsf.scratch` (required): the folder on the local disk of every pool host for the job's
//!   `TMPDIR`, target folders and mbx store, e.g. `/local/<user>`.
//! - `sc.lsf.setup`: a shell file the job sources first (for example one that puts `nix` on
//!   `PATH`).
//! - `sc.lsf.queue`: the queue; unset means the default queue of the site.
//! - `sc.lsf.cacheSize`: the budget of the mbx store of each host (default [`CACHE_SIZE`]).
//! - `sc.lsf.remoteEnv`: a private shell file (mode 600, outside the repository) with the address
//!   and the key of a shared S3 cache; unset means the store of the host only. Its values reach
//!   neither the job script nor the log (`lsf_remote.sh`).
//!
//! The job script and the log go to `target/lsf/` of the checkout, which every host sees. The
//! memory request is given in GiB and converted to the unit of the site (`LSF_UNIT_FOR_LIMITS`
//! in `$LSF_ENVDIR/lsf.conf`).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Args;
use sha2::{Digest, Sha256};

/// The budget of the mbx store of a host when `sc.lsf.cacheSize` is unset.
pub const CACHE_SIZE: &str = "300GiB";

/// The bash program that runs the command of a job with the shared remote cache.
const REMOTE: &str = include_str!("lsf_remote.sh");

/// The seconds between two looks at a job that `--wait` follows.
const POLL_SECONDS: u64 = 30;

/// The options of `cargo xtask lsf`.
#[derive(Args)]
pub struct Options {
    /// The dev shell of the flake the command runs in (`default`, `synth`, `bench`, `ref`).
    #[arg(long, default_value = "default")]
    pub shell: String,
    /// The cores of the job.
    #[arg(long, default_value_t = 32)]
    pub cores: u32,
    /// The memory of the job in GiB.
    #[arg(long, default_value_t = 96)]
    pub mem_gib: u64,
    /// The job name (default: `sc-` and the first word of the command).
    #[arg(long)]
    pub name: Option<String>,
    /// Wait for the job, polling every 30 s, print the end of its log and exit with its result.
    #[arg(long)]
    pub wait: bool,
    /// The command, run in this checkout inside the dev shell.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
    pub command: Vec<String>,
}

/// The site values from the git config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub profile: PathBuf,
    pub hosts: Vec<String>,
    pub scratch: PathBuf,
    pub setup: Option<PathBuf>,
    pub queue: Option<String>,
    pub cache_size: String,
    pub remote_env: Option<PathBuf>,
}

impl Site {
    /// Reads the values through `get` (a git config key to its value).
    ///
    /// # Errors
    /// A required value is missing, or a path is not absolute.
    pub fn read(get: &dyn Fn(&str) -> Option<String>) -> Result<Self> {
        let need = |key: &str| {
            get(key).with_context(|| {
                format!(
                    "git config {key} is unset (see `cargo xtask lsf --help` and page contributing)"
                )
            })
        };
        let absolute = |key: &str, v: String| -> Result<PathBuf> {
            let p = PathBuf::from(v);
            if !p.is_absolute() {
                bail!(
                    "git config {key} must be an absolute path, not {}",
                    p.display()
                );
            }
            Ok(p)
        };
        let hosts: Vec<String> = need("sc.lsf.hosts")?
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        if hosts.is_empty() {
            bail!("git config sc.lsf.hosts names no host");
        }
        Ok(Self {
            profile: absolute("sc.lsf.profile", need("sc.lsf.profile")?)?,
            hosts,
            scratch: absolute("sc.lsf.scratch", need("sc.lsf.scratch")?)?,
            setup: get("sc.lsf.setup")
                .map(|v| absolute("sc.lsf.setup", v))
                .transpose()?,
            queue: get("sc.lsf.queue"),
            cache_size: get("sc.lsf.cacheSize").unwrap_or_else(|| CACHE_SIZE.to_owned()),
            remote_env: get("sc.lsf.remoteEnv")
                .map(|v| absolute("sc.lsf.remoteEnv", v))
                .transpose()?,
        })
    }
}

/// The unit of memory limits of the site: the value of `LSF_UNIT_FOR_LIMITS` in the text of
/// `lsf.conf` (quotes removed, case ignored). LSF reads limits in KB when the key is unset.
pub fn limit_unit(conf: &str) -> String {
    conf.lines()
        .filter_map(|l| l.trim().strip_prefix("LSF_UNIT_FOR_LIMITS"))
        .filter_map(|r| r.trim_start().strip_prefix('='))
        .map(|v| {
            v.trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_ascii_uppercase()
        })
        .next_back()
        .unwrap_or_else(|| "KB".to_owned())
}

/// `gib` GiB in the memory unit `unit` of LSF (which counts in powers of 1024).
///
/// # Errors
/// The unit is not one LSF knows.
pub fn mem_in_unit(gib: u64, unit: &str) -> Result<u64> {
    Ok(match unit {
        "KB" => gib << 20,
        "MB" => gib << 10,
        "GB" => gib,
        "TB" => gib.div_ceil(1024),
        other => bail!("unknown LSF_UNIT_FOR_LIMITS `{other}`"),
    })
}

/// The target folder of the checkout `root` on a host: its folder name and a short hash of its
/// path, so two checkouts never share one and a later job of the same checkout finds it.
pub fn target_tag(root: &Path) -> String {
    let name = root
        .file_name()
        .map_or_else(|| "root".to_owned(), |n| n.to_string_lossy().into_owned());
    let hash = Sha256::digest(root.as_os_str().as_encoded_bytes());
    let short: String = hash.iter().take(4).fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    format!("{name}-{short}")
}

/// `s` quoted for a POSIX shell.
fn quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c))
    {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The job script: it drops the `MBX_*` values of the submit host, sources the setup file, puts
/// `TMPDIR`, the target folder and the mbx store on the local disk, names the checkout in a new target folder (the claim file of
/// `src/claim.rs`, with `owner`, the resolved path of `root`, so that a build before `ci` does
/// not make `ci` refuse the folder), turns mbx on (`SILICONCRAFT_BUILD_CACHE=mbx`, read by the
/// dev shell) and runs the command in the dev shell `shell` of the checkout `root`. With a shared
/// remote cache the command runs through [`REMOTE`]; the script then holds the path of the
/// settings file and none of its values.
pub fn job_script(
    site: &Site,
    root: &Path,
    owner: &str,
    shell: &str,
    command: &[String],
) -> String {
    let scratch = site.scratch.display().to_string();
    let mut s = String::from("#!/usr/bin/env bash\n# Written by `cargo xtask lsf`.\nset -u\n");
    // LSF copies the environment of the submit host, and with it the state of the mbx run that
    // started this command (note file, socket, build slots): none of it holds on another host.
    s.push_str("unset ${!MBX_@}\n");
    if let Some(setup) = &site.setup {
        // A setup file may end with a non-zero status; the job goes on.
        let _ = writeln!(s, "source {} || true", quote(&setup.display().to_string()));
    }
    let _ = writeln!(s, "export TMPDIR={}", quote(&format!("{scratch}/TMPDIR")));
    s.push_str("mkdir -p \"$TMPDIR\"\n");
    let _ = writeln!(
        s,
        "export CARGO_TARGET_DIR={}",
        quote(&format!("{scratch}/target/{}", target_tag(root)))
    );
    let _ = writeln!(
        s,
        "mkdir -p \"$CARGO_TARGET_DIR\"\n[ -s \"$CARGO_TARGET_DIR/{owner_file}\" ] || printf '%s\\n' {} > \"$CARGO_TARGET_DIR/{owner_file}\"",
        quote(owner),
        owner_file = crate::claim::TARGET_OWNER,
    );
    let _ = writeln!(
        s,
        "export MBX_CACHE_DIR={}",
        quote(&format!("{scratch}/mbx-store"))
    );
    let _ = writeln!(
        s,
        "export MBX_GC_MAX_TOTAL_SIZE={}",
        quote(&site.cache_size)
    );
    s.push_str("export SILICONCRAFT_BUILD_CACHE=mbx MBX_DISPLAY=plain\n");
    let _ = writeln!(s, "cd {} || exit 1", quote(&root.display().to_string()));
    s.push_str("echo \"lsf: host $(hostname), target $CARGO_TARGET_DIR, store $MBX_CACHE_DIR\"\n");
    let remote = site.remote_env.as_ref().map_or_else(String::new, |file| {
        format!(
            "bash -c {} lsf-remote {} ",
            quote(REMOTE),
            quote(&file.display().to_string())
        )
    });
    let words: Vec<String> = command.iter().map(|w| quote(w)).collect();
    let _ = writeln!(
        s,
        "exec nix develop {} -c {remote}{}",
        quote(&format!(".#{shell}")),
        words.join(" ")
    );
    s
}

/// The arguments of `bsub` for the job script `script` with the log `log`.
pub fn bsub_args(
    site: &Site,
    name: &str,
    cores: u32,
    mem: u64,
    log: &Path,
    script: &Path,
) -> Vec<String> {
    let mut a = vec![
        "-n".to_owned(),
        cores.to_string(),
        "-M".to_owned(),
        mem.to_string(),
        "-R".to_owned(),
        format!("rusage[mem={mem}] span[hosts=1]"),
        "-m".to_owned(),
        site.hosts.join(" "),
        "-J".to_owned(),
        name.to_owned(),
        "-o".to_owned(),
        log.display().to_string(),
    ];
    if let Some(q) = &site.queue {
        a.extend(["-q".to_owned(), q.clone()]);
    }
    a.extend(["bash".to_owned(), script.display().to_string()]);
    a
}

/// The job id in the answer of `bsub` (`Job <123> is submitted to ...`).
pub fn job_id(answer: &str) -> Option<String> {
    let rest = answer.split("Job <").nth(1)?;
    let id = rest.split('>').next()?;
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then(|| id.to_owned())
}

/// How a job ended, from the summary that LSF appends to its log.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Done,
    /// The exit code, or `None` when a signal ended it.
    Failed(Option<i32>),
}

/// The end of the job in the text of its log; `None` while LSF has not written the summary.
pub fn job_end(log: &str) -> Option<End> {
    for line in log.lines().rev() {
        let line = line.trim();
        if line == "Successfully completed." {
            return Some(End::Done);
        }
        if let Some(rest) = line.strip_prefix("Exited with exit code ") {
            return Some(End::Failed(rest.trim_end_matches('.').parse().ok()));
        }
        if line.starts_with("Exited with signal") || line == "Exited." {
            return Some(End::Failed(None));
        }
    }
    None
}

/// A job name LSF accepts: `sc-` and the first word of the command, file name only.
fn default_name(command: &[String]) -> String {
    let first = command.first().map_or("job", String::as_str);
    let base = Path::new(first)
        .file_name()
        .map_or_else(|| first.to_owned(), |n| n.to_string_lossy().into_owned());
    let clean: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("sc-{clean}")
}

/// Runs `program args` after sourcing the LSF profile, and returns its standard output.
fn lsf(profile: &Path, program: &str, args: &[String]) -> Result<std::process::Output> {
    Command::new("bash")
        .arg("-c")
        .arg("source \"$1\" >/dev/null 2>&1; shift; exec \"$@\"")
        .arg("lsf")
        .arg(profile)
        .arg(program)
        .args(args)
        .output()
        .with_context(|| format!("cannot run {program} after sourcing {}", profile.display()))
}

fn git_config(root: &Path, key: &str) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["config", "--get", key])
        .output()
        .ok()?;
    let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !v.is_empty()).then_some(v)
}

/// Runs the command.
///
/// # Errors
/// The site config is incomplete, `bsub` refuses the job, or the job fails (with `--wait`).
pub fn run(root: &Path, opts: &Options) -> Result<()> {
    let site = Site::read(&|k| git_config(root, k))?;
    let envdir = lsf(&site.profile, "printenv", &["LSF_ENVDIR".to_owned()])?;
    let envdir = String::from_utf8_lossy(&envdir.stdout).trim().to_owned();
    if envdir.is_empty() {
        bail!("{} sets no LSF_ENVDIR", site.profile.display());
    }
    let conf = fs::read_to_string(Path::new(&envdir).join("lsf.conf"))
        .with_context(|| format!("cannot read {envdir}/lsf.conf"))?;
    let mem = mem_in_unit(opts.mem_gib, &limit_unit(&conf))?;

    let name = opts
        .name
        .clone()
        .unwrap_or_else(|| default_name(&opts.command));
    let dir = root.join("target/lsf");
    fs::create_dir_all(&dir)?;
    let script = dir.join(format!("{name}.{}.sh", std::process::id()));
    let owner = crate::claim::resolved(root).display().to_string();
    fs::write(
        &script,
        job_script(&site, root, &owner, &opts.shell, &opts.command),
    )?;
    let log_pattern = dir.join(format!("{name}.%J.log"));
    let out = lsf(
        &site.profile,
        "bsub",
        &bsub_args(&site, &name, opts.cores, mem, &log_pattern, &script),
    )?;
    let answer = String::from_utf8_lossy(&out.stdout).into_owned();
    let Some(id) = job_id(&answer) else {
        bail!(
            "bsub did not submit the job: {}{}",
            answer.trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    };
    let log = dir.join(format!("{name}.{id}.log"));
    println!("lsf: job {id} submitted, log {}", log.display());
    if !opts.wait {
        return Ok(());
    }
    wait(&site, &id, &log)
}

/// Follows job `id` until its log has the summary of LSF, polling every [`POLL_SECONDS`].
fn wait(site: &Site, id: &str, log: &Path) -> Result<()> {
    let mut last = String::new();
    loop {
        if let Some(end) = fs::read_to_string(log).ok().as_deref().and_then(job_end) {
            let text = fs::read_to_string(log).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            for l in &lines[lines.len().saturating_sub(40)..] {
                println!("{l}");
            }
            return match end {
                End::Done => {
                    println!("lsf: job {id} done, log {}", log.display());
                    Ok(())
                }
                End::Failed(code) => bail!(
                    "lsf: job {id} failed ({}), log {}",
                    code.map_or_else(|| "signal".to_owned(), |c| format!("exit code {c}")),
                    log.display()
                ),
            };
        }
        let state = lsf(
            &site.profile,
            "bjobs",
            &[
                "-noheader".to_owned(),
                "-o".to_owned(),
                "stat exec_host".to_owned(),
                id.to_owned(),
            ],
        )
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
        let short: String = state.split(':').next().unwrap_or("").to_owned();
        if short != last {
            eprintln!("lsf: job {id}: {short}");
            last = short;
        }
        std::thread::sleep(Duration::from_secs(POLL_SECONDS));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> Site {
        Site {
            profile: "/site/profile.lsf".into(),
            hosts: vec!["h1".into(), "h2".into()],
            scratch: "/local/me".into(),
            setup: Some("/home/me/env.sh".into()),
            queue: None,
            cache_size: CACHE_SIZE.into(),
            remote_env: None,
        }
    }

    #[test]
    fn the_site_comes_from_the_git_config() {
        let get = |k: &str| {
            match k {
                "sc.lsf.profile" => Some("/site/profile.lsf"),
                "sc.lsf.hosts" => Some(" h1  h2 "),
                "sc.lsf.scratch" => Some("/local/me"),
                "sc.lsf.setup" => Some("/home/me/env.sh"),
                _ => None,
            }
            .map(str::to_owned)
        };
        assert_eq!(Site::read(&get).unwrap(), site());
        let missing = |k: &str| (k != "sc.lsf.hosts").then(|| "/x".to_owned());
        let err = Site::read(&missing).unwrap_err().to_string();
        assert!(err.contains("git config sc.lsf.hosts is unset"), "{err}");
        let relative =
            |k: &str| Some(if k == "sc.lsf.scratch" { "local" } else { "/x" }.to_owned());
        let err = Site::read(&relative).unwrap_err().to_string();
        assert!(
            err.contains("sc.lsf.scratch must be an absolute path"),
            "{err}"
        );
    }

    #[test]
    fn the_memory_unit_comes_from_lsf_conf() {
        assert_eq!(limit_unit("A=1\nLSF_UNIT_FOR_LIMITS=\"GB\"\n"), "GB");
        assert_eq!(limit_unit("LSF_UNIT_FOR_LIMITS = mb\n"), "MB");
        assert_eq!(limit_unit("# nothing\n"), "KB");
        assert_eq!(mem_in_unit(96, "GB").unwrap(), 96);
        assert_eq!(mem_in_unit(96, "MB").unwrap(), 96 * 1024);
        assert_eq!(mem_in_unit(2, "KB").unwrap(), 2 * 1024 * 1024);
        assert_eq!(mem_in_unit(1500, "TB").unwrap(), 2);
        assert!(mem_in_unit(1, "PB").is_err());
    }

    #[test]
    fn the_job_script_puts_the_build_on_the_local_disk_and_turns_mbx_on() {
        let root = Path::new("/nfs/wt/my tree");
        let cmd = vec![
            "cargo".to_owned(),
            "xtask".to_owned(),
            "ci".to_owned(),
            "it's".to_owned(),
        ];
        let s = job_script(&site(), root, "/nfs/wt/my tree", "synth", &cmd);
        let tag = target_tag(root);
        assert!(
            tag.starts_with("my tree-") && tag.len() == "my tree-".len() + 8,
            "{tag}"
        );
        for want in [
            "source /home/me/env.sh || true\n",
            "export TMPDIR=/local/me/TMPDIR\n",
            &format!("export CARGO_TARGET_DIR='/local/me/target/{tag}'\n"),
            "mkdir -p \"$CARGO_TARGET_DIR\"\n",
            "[ -s \"$CARGO_TARGET_DIR/sc-source-tree\" ] || printf '%s\\n' '/nfs/wt/my tree' > \"$CARGO_TARGET_DIR/sc-source-tree\"\n",
            "export MBX_CACHE_DIR=/local/me/mbx-store\n",
            "export MBX_GC_MAX_TOTAL_SIZE=300GiB\n",
            "export SILICONCRAFT_BUILD_CACHE=mbx MBX_DISPLAY=plain\n",
            "cd '/nfs/wt/my tree' || exit 1\n",
            "exec nix develop '.#synth' -c cargo xtask ci 'it'\\''s'\n",
        ] {
            assert!(s.contains(want), "{want:?} not in\n{s}");
        }
        let plain = Site {
            setup: None,
            ..site()
        };
        assert!(!job_script(&plain, root, "/r", "default", &cmd).contains("source "));
        assert_ne!(target_tag(Path::new("/a/x")), target_tag(Path::new("/b/x")));
    }

    /// LSF gives a job the environment of `bsub`. There mbx has left the state of its own run: a
    /// note file and a socket of the submit host, and the build slots of that host.
    #[test]
    fn a_job_does_not_take_over_the_mbx_run_of_the_submit_host() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let nix = dir.path().join("nix");
        fs::write(&nix, "#!/bin/sh\nenv\n").unwrap();
        fs::set_permissions(&nix, fs::Permissions::from_mode(0o755)).unwrap();
        let setup = dir.path().join("env.sh");
        let path = dir.path().display();
        fs::write(
            &setup,
            format!("export PATH={path}:$PATH MBX_FROM_SETUP=kept\n"),
        )
        .unwrap();
        let site = Site {
            scratch: dir.path().join("scratch"),
            setup: Some(setup),
            ..site()
        };
        let script = job_script(&site, dir.path(), "/r", "default", &["true".to_owned()]);
        let out = Command::new("bash")
            .args(["-c", &script])
            .env("MBX_CARGO_SHIM_DEPTH", "1")
            .env("MBX_CARGO_SHIM_NOTE", "/submit/host/note")
            .env("MBX_SCHED_SLOTS", "3")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{out:?}");
        for gone in [
            "MBX_CARGO_SHIM_DEPTH",
            "MBX_CARGO_SHIM_NOTE",
            "MBX_SCHED_SLOTS",
        ] {
            assert!(!text.contains(gone), "{gone} in\n{text}");
        }
        for want in ["MBX_FROM_SETUP=kept\n", "MBX_DISPLAY=plain\n"] {
            assert!(text.contains(want), "{want:?} not in\n{text}");
        }
    }

    #[test]
    fn bsub_gets_the_pool_the_memory_and_the_log() {
        let a = bsub_args(
            &site(),
            "sc-cargo",
            32,
            96,
            Path::new("/l/%J.log"),
            Path::new("/l/s.sh"),
        );
        assert_eq!(
            a,
            [
                "-n",
                "32",
                "-M",
                "96",
                "-R",
                "rusage[mem=96] span[hosts=1]",
                "-m",
                "h1 h2",
                "-J",
                "sc-cargo",
                "-o",
                "/l/%J.log",
                "bash",
                "/l/s.sh"
            ]
        );
        let q = Site {
            queue: Some("long".into()),
            ..site()
        };
        let a = bsub_args(&q, "n", 1, 1, Path::new("/l"), Path::new("/s"));
        assert_eq!(&a[a.len() - 4..], ["-q", "long", "bash", "/s"]);
    }

    #[test]
    fn the_job_id_and_the_end_are_read() {
        assert_eq!(
            job_id("Job <24299373> is submitted to default queue <normal>.\n").as_deref(),
            Some("24299373")
        );
        assert_eq!(
            job_id("Queue only accepts interactive jobs. Job not submitted."),
            None
        );
        assert_eq!(job_end("out\n"), None);
        assert_eq!(
            job_end("x\nSuccessfully completed.\n\nResource usage summary:\n"),
            Some(End::Done)
        );
        assert_eq!(
            job_end("Exited with exit code 3.\n"),
            Some(End::Failed(Some(3)))
        );
        assert_eq!(
            job_end("Exited with signal termination: Killed.\n"),
            Some(End::Failed(None))
        );
        assert_eq!(default_name(&["./target/x y".to_owned()]), "sc-x_y");
        assert_eq!(default_name(&[]), "sc-job");
    }

    #[test]
    fn the_remote_cache_file_comes_from_the_git_config() {
        let with = |v: &'static str| {
            move |k: &str| Some(if k == "sc.lsf.remoteEnv" { v } else { "/x" }.to_owned())
        };
        let site = Site::read(&with("/home/me/remote.env")).unwrap();
        assert_eq!(site.remote_env, Some("/home/me/remote.env".into()));
        let err = Site::read(&with("remote.env")).unwrap_err().to_string();
        assert!(
            err.contains("sc.lsf.remoteEnv must be an absolute path"),
            "{err}"
        );
    }

    #[test]
    fn the_job_script_names_only_the_remote_cache_file() {
        let remote = Site {
            remote_env: Some("/home/me/remote.env".into()),
            ..site()
        };
        let cmd = ["cargo".to_owned(), "a b".to_owned()];
        let s = job_script(&remote, Path::new("/r"), "/r", "synth", &cmd);
        assert!(
            s.ends_with(" lsf-remote /home/me/remote.env cargo 'a b'\n"),
            "{s}"
        );
        assert!(s.contains("exec nix develop '.#synth' -c bash -c '"), "{s}");
        let off = job_script(&site(), Path::new("/r"), "/r", "synth", &cmd);
        assert!(!off.contains("remote"), "{off}");
    }

    /// Runs [`REMOTE`] with a settings file of mode `mode` and the text `settings`, with fake
    /// `stunnel` (writes its pid, then runs `stunnel`) and `curl` (runs `curl`) first on `PATH`.
    fn remote(
        dir: &Path,
        mode: u32,
        settings: &str,
        stunnel: &str,
        curl: &str,
        command: &str,
    ) -> (i32, String) {
        use std::os::unix::fs::PermissionsExt as _;
        let write = |name: &str, text: &str, mode: u32| {
            let p = dir.join(name);
            fs::write(&p, text).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
            p
        };
        let pid = dir.join("pid");
        write(
            "stunnel",
            &format!(
                "#!/usr/bin/env bash\ncat > {}\necho $$ > {}\n{stunnel}\n",
                dir.join("conf").display(),
                pid.display()
            ),
            0o700,
        );
        write("curl", &format!("#!/usr/bin/env bash\n{curl}\n"), 0o700);
        let env = write("remote.env", settings, mode);
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
        let out = Command::new("bash")
            .args(["-c", REMOTE, "lsf-remote"])
            .arg(env)
            .args(["bash", "-c", command])
            .env("PATH", path)
            // Values of the caller (a job in a job, a personal key) must not fill a gap of the file.
            .env("AWS_ACCESS_KEY_ID", "INHERITED")
            .env("SC_REMOTE_PIN_CERT", "/inherited.pem")
            .output()
            .unwrap();
        let text = [out.stdout, out.stderr].concat();
        (
            out.status.code().unwrap(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    }

    /// Made-up settings; the secret has the characters that are special in a sed pattern.
    const SETTINGS: &str = "MBX_REMOTE_URL=s3://example-bucket/pre\n\
        MBX_REMOTE_NAMESPACE=ns\n\
        MBX_REMOTE_S3_ENDPOINT=https://s3.example.com\n\
        AWS_ACCESS_KEY_ID=EXAMPLEID\n\
        AWS_SECRET_ACCESS_KEY='a/b+c.d*[e]&f\\g$h^'\n";

    #[test]
    fn the_log_masks_every_remote_cache_setting() {
        let dir = tempfile::tempdir().unwrap();
        let (code, text) = remote(
            dir.path(),
            0o600,
            SETTINGS,
            "exit 1",
            "exit 0",
            "printenv; exit 7",
        );
        assert_eq!(code, 7, "{text}");
        for secret in ["example-bucket", "s3.example.com", "EXAMPLEID", "a/b+c"] {
            assert!(!text.contains(secret), "{secret} in\n{text}");
        }
        for want in [
            "lsf: remote cache on\n",
            "AWS_SECRET_ACCESS_KEY=<masked>\n",
            "MBX_REMOTE_URL=s3://<masked>/pre\n",
            "MBX_REMOTE_S3_ENDPOINT=https://<masked>\n",
            "MBX_REMOTE_TRUST_WRITES=true\n",
        ] {
            assert!(text.contains(want), "{want:?} not in\n{text}");
        }
        assert!(
            !dir.path().join("pid").exists(),
            "a tunnel without a certificate"
        );
    }

    #[test]
    fn a_pinned_certificate_goes_through_a_tunnel_that_ends_with_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let settings = format!("{SETTINGS}SC_REMOTE_PIN_CERT=/home/me/pin.pem\n");
        let (code, text) = remote(
            dir.path(),
            0o600,
            &settings,
            "exec sleep 300",
            &format!("test -s {}", dir.path().join("pid").display()),
            "printenv MBX_REMOTE_S3_ENDPOINT MBX_REMOTE_S3_FORCE_PATH_STYLE NO_PROXY",
        );
        assert_eq!(code, 0, "{text}");
        assert!(text.contains("\nhttp://127.0.0.1:"), "{text}");
        assert!(text.contains("\ntrue\n127.0.0.1"), "{text}");
        let conf = fs::read_to_string(dir.path().join("conf")).unwrap();
        for want in [
            "connect = s3.example.com:443\n",
            "CAfile = /home/me/pin.pem\n",
            "verifyPeer = yes\n",
            "accept = 127.0.0.1:",
        ] {
            assert!(conf.contains(want), "{want:?} not in\n{conf}");
        }
        let pid = fs::read_to_string(dir.path().join("pid")).unwrap();
        let alive = Command::new("bash")
            .args(["-c", &format!("kill -0 {}", pid.trim())])
            .output()
            .unwrap();
        assert!(!alive.status.success(), "the tunnel still runs");
    }

    #[test]
    fn a_remote_cache_that_does_not_answer_is_named_and_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let settings = format!("{SETTINGS}SC_REMOTE_PIN_CERT=/home/me/pin.pem\n");
        let (code, text) = remote(
            dir.path(),
            0o600,
            &settings,
            "exit 1",
            "exit 7",
            "echo \"url=${MBX_REMOTE_URL-unset}\"",
        );
        assert_eq!(code, 0, "{text}");
        assert!(
            text.contains("lsf: remote cache off: it does not answer; the build uses the store of this host only\n"),
            "{text}"
        );
        assert!(text.contains("url=unset\n"), "{text}");
    }

    #[test]
    fn a_remote_cache_file_that_others_read_or_that_lacks_a_value_fails_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let (code, text) = remote(dir.path(), 0o640, SETTINGS, "", "", "echo ran");
        assert_eq!(code, 1, "{text}");
        assert!(
            text.contains("chmod 600") && !text.contains("ran\n"),
            "{text}"
        );
        let partial = SETTINGS.replace("AWS_ACCESS_KEY_ID=EXAMPLEID\n", "");
        let (code, text) = remote(dir.path(), 0o600, &partial, "", "", "echo ran");
        assert_eq!(code, 1, "{text}");
        assert!(
            text.contains("sets no AWS_ACCESS_KEY_ID") && !text.contains("ran\n"),
            "{text}"
        );
    }
}
