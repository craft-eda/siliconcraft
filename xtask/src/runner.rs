//! The self-hosted GitHub Actions runner for this repository.
//!
//! The runner runs natively on the host as a systemd user unit, next to the
//! runners of other repositories. Caches persist between runs:
//! `CARGO_HOME` (registry), `CARGO_TARGET_DIR` (build output) and the sccache
//! of the host (its user service `sccache.service`, page `contributing`).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use sha2::{Digest, Sha256};

use crate::cmd;

/// The version of the Actions runner.
pub const VERSION: &str = "2.339.1";
/// The SHA-256 of `actions-runner-linux-x64-{VERSION}.tar.gz`.
pub const SHA256_LINUX_X64: &str =
    "54f810059f43463d2caf9d57fec2fc04fab8f57fd207c6d77be57ff7f07ba11f";
const NAME: &str = "siliconcraft";
const LABEL: &str = "siliconcraft-nix";
/// The target folder of the jobs when `install` names none.
const TARGET_DIR: &str = "%h/.cache/siliconcraft-ci/target";
/// The runner is a .NET program that checks host libraries with `ldd`; inside
/// `nix develop` that finds the wrong `ldd`, so it runs with the host `PATH`.
const HOST_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

#[derive(Subcommand)]
pub enum Action {
    /// Download, register and start the runner (idempotent).
    Install {
        /// The cargo target folder of the jobs (`CARGO_TARGET_DIR`); `%h` is the home
        /// folder. It lies outside the checkout, so `install` names the runner's checkout in
        /// it when it names no tree yet (`sc-source-tree`).
        #[arg(long, default_value = TARGET_DIR)]
        target_dir: String,
    },
    /// Show the service state and the registration on GitHub.
    Status,
    /// Stop the runner and remove its registration.
    Uninstall,
}

pub fn run(action: &Action) -> Result<()> {
    let home = PathBuf::from(std::env::var("HOME").context("HOME is not set")?);
    let paths = Paths::new(&home);
    match action {
        Action::Install { target_dir } => install(&paths, &home, target_dir),
        Action::Status => status(),
        Action::Uninstall => uninstall(&paths),
    }
}

struct Paths {
    dir: PathBuf,
    unit: PathBuf,
}

impl Paths {
    fn new(home: &Path) -> Self {
        Self {
            dir: home.join(format!("actions-runner-{NAME}")),
            unit: home.join(format!(".config/systemd/user/{}", unit_name())),
        }
    }
}

fn unit_name() -> String {
    format!("actions-runner-{NAME}.service")
}

/// The `owner/name` of the repository of the current checkout.
pub(crate) fn repo() -> Result<String> {
    Ok(cmd::output(
        "gh",
        &[
            "repo",
            "view",
            "--json",
            "nameWithOwner",
            "--jq",
            ".nameWithOwner",
        ],
    )?
    .trim()
    .to_owned())
}

fn token(repo: &str, kind: &str) -> Result<String> {
    let path = format!("repos/{repo}/actions/runners/{kind}");
    Ok(
        cmd::output("gh", &["api", "-X", "POST", &path, "--jq", ".token"])?
            .trim()
            .to_owned(),
    )
}

fn install(p: &Paths, home: &Path, target_dir: &str) -> Result<()> {
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != "x86_64" {
        bail!("the runner install supports linux x86_64 only");
    }
    let repo = repo()?;
    fs::create_dir_all(&p.dir)?;
    let dir = path_str(&p.dir)?;
    if p.dir.join(".runner").exists() {
        eprintln!("runner: already registered, keeping the registration");
    } else {
        download(&p.dir)?;
        let token = token(&repo, "registration-token")?;
        let url = format!("https://github.com/{repo}");
        let host = cmd::output("hostname", &[])?;
        let name = format!("{}-{NAME}", host.trim());
        cmd::run_with(
            &format!("{dir}/config.sh"),
            &[
                "--unattended",
                "--url",
                &url,
                "--token",
                &token,
                "--name",
                &name,
                "--labels",
                LABEL,
                "--work",
                "_work",
                "--replace",
            ],
            Some(&token),
            &[("PATH", HOST_PATH)],
        )?;
    }
    if let Some(parent) = p.unit.parent() {
        fs::create_dir_all(parent)?;
    }
    let unit = unit_file(target_dir);
    name_checkout(p, home, target_dir, &repo)?;
    let changed = fs::read_to_string(&p.unit).ok().as_deref() != Some(unit.as_str());
    fs::write(&p.unit, &unit)?;
    cmd::run("systemctl", &["--user", "daemon-reload"])?;
    cmd::run("systemctl", &["--user", "enable", "--now", &unit_name()])?;
    if changed {
        // `enable --now` leaves a running unit alone; apply the new unit file.
        cmd::run("systemctl", &["--user", "restart", &unit_name()])?;
    }
    status()
}

/// The checkout of the jobs: `actions/checkout` puts it at `_work/<name>/<name>` in the
/// runner folder and checks every run out into it.
fn checkout(p: &Paths, repo: &str) -> PathBuf {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    p.dir.join("_work").join(name).join(name)
}

/// `target_dir` with `%h` replaced by the home folder.
fn expand(target_dir: &str, home: &Path) -> PathBuf {
    PathBuf::from(target_dir.replace("%h", &home.display().to_string()))
}

/// Names the runner's checkout in its target folder, so that the claim of `cargo xtask ci`
/// accepts a folder that holds a build made before it was claimed (`claim::name_unclaimed`).
fn name_checkout(p: &Paths, home: &Path, target_dir: &str, repo: &str) -> Result<()> {
    let target = expand(target_dir, home);
    let tree = checkout(p, repo);
    let ours = crate::claim::resolved(&tree).display().to_string();
    match crate::claim::name_unclaimed(&target, &tree)? {
        None => eprintln!("runner: {} names the checkout {ours}", target.display()),
        Some(named) if named == ours => {
            eprintln!("runner: {} names the checkout {ours}", target.display());
        }
        Some(named) => eprintln!(
            "runner: warning: {} names the source tree {named}, not the runner checkout {ours}: \
             every job will fail the target claim of `cargo xtask ci`; remove {} if no other \
             tree builds there, or pass another --target-dir",
            target.display(),
            target.join(crate::claim::TARGET_OWNER).display()
        ),
    }
    Ok(())
}

fn download(dir: &Path) -> Result<()> {
    let file = format!("actions-runner-linux-x64-{VERSION}.tar.gz");
    let url = format!("https://github.com/actions/runner/releases/download/v{VERSION}/{file}");
    let tarball = dir.join(&file);
    let tarball_s = path_str(&tarball)?;
    cmd::run("curl", &["-fsSL", "-o", tarball_s, &url])?;
    let digest = Sha256::digest(fs::read(&tarball)?);
    let hex = digest.iter().fold(String::new(), |mut acc, b| {
        let _ = write!(acc, "{b:02x}");
        acc
    });
    if hex != SHA256_LINUX_X64 {
        fs::remove_file(&tarball)?;
        bail!("checksum mismatch for {file}: got {hex}");
    }
    cmd::run("tar", &["xzf", tarball_s, "-C", path_str(dir)?])?;
    fs::remove_file(&tarball)?;
    Ok(())
}

fn status() -> Result<()> {
    // `is-active` exits non-zero unless the unit is active; print its answer anyway.
    let state = cmd::output_any("systemctl", &["--user", "is-active", &unit_name()])?;
    eprintln!("service {}: {}", unit_name(), state.trim());
    let path = format!("repos/{}/actions/runners", repo()?);
    let runners = cmd::output(
        "gh",
        &[
            "api",
            &path,
            "--jq",
            ".runners[] | \"\\(.name) \\(.status) busy=\\(.busy)\"",
        ],
    )?;
    eprintln!("registered runners:\n{}", runners.trim_end());
    Ok(())
}

fn uninstall(p: &Paths) -> Result<()> {
    if p.unit.exists() {
        cmd::run("systemctl", &["--user", "disable", "--now", &unit_name()])?;
    }
    if p.dir.join(".runner").exists() {
        let token = token(&repo()?, "remove-token")?;
        cmd::run_with(
            &format!("{}/config.sh", path_str(&p.dir)?),
            &["remove", "--token", &token],
            Some(&token),
            &[("PATH", HOST_PATH)],
        )?;
    }
    if p.unit.exists() {
        fs::remove_file(&p.unit)?;
    }
    cmd::run("systemctl", &["--user", "daemon-reload"])?;
    eprintln!("runner removed; {} is kept (caches)", p.dir.display());
    Ok(())
}

fn unit_file(target_dir: &str) -> String {
    format!(
        "[Unit]
Description=GitHub Actions runner for {NAME}
After=network-online.target
# The jobs compile through the sccache server of the host (page `contributing`).
Wants=sccache.service
After=sccache.service

[Service]
WorkingDirectory=%h/actions-runner-{NAME}
Environment=PATH=/nix/var/nix/profiles/default/bin:/usr/local/bin:/usr/bin:/bin
Environment=LANG=C.UTF-8
Environment=CARGO_HOME=%h/actions-runner-{NAME}/cargo-home
Environment=CARGO_TARGET_DIR={target_dir}
Environment=npm_config_store_dir=%h/.cache/{NAME}-ci/pnpm-store
ExecStart=%h/actions-runner-{NAME}/run.sh
# A hard limit only. A job above `MemoryHigh` is throttled, not stopped: the runner then
# stops answering GitHub (\"lost communication\") and systemd-oomd kills the whole unit. At
# `MemoryMax` the kernel kills the largest process, the job fails with that and the runner
# goes on (`OOMPolicy=continue`).
MemoryMax=20G
MemorySwapMax=0
OOMPolicy=continue
Restart=always
RestartSec=10
# Jobs run as the owner. Hide credentials and the other runners from them.
NoNewPrivileges=yes
PrivateTmp=yes
InaccessiblePaths=-%h/.ssh -%h/.config/gh -%h/actions-runner -%h/dobby-runner -%h/homelab-runner
KillMode=mixed
KillSignal=SIGTERM
TimeoutStopSec=5min

[Install]
WantedBy=default.target
"
    )
}

fn path_str(p: &Path) -> Result<&str> {
    p.to_str()
        .with_context(|| format!("path is not UTF-8: {}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The unit sets the target folder it is given, uses the sccache service of the host (no
    /// port, folder or size of its own) and has a hard memory limit only. Mutation: putting
    /// `MemoryHigh` back fails the last check.
    #[test]
    fn the_unit_uses_the_given_target_and_the_host_sccache() {
        let unit = unit_file("/build/ci/target");
        assert!(unit.contains("Environment=CARGO_TARGET_DIR=/build/ci/target\n"));
        assert!(unit.contains("Wants=sccache.service\n"));
        assert!(unit.contains("After=sccache.service\n"));
        assert!(!unit.contains("SCCACHE_"), "{unit}");
        assert!(unit.contains("MemoryMax=20G\n"));
        assert!(unit.contains("OOMPolicy=continue\n"));
        assert!(!unit.contains("MemoryHigh="), "{unit}");
    }

    /// The checkout of the jobs is `_work/<name>/<name>`, and `install` names it in a target
    /// folder given with `%h`, which `claim` then accepts with an old build in it.
    #[test]
    fn install_names_the_checkout_in_the_target_folder() {
        let home = tempfile::tempdir().unwrap();
        let p = Paths::new(home.path());
        let tree = checkout(&p, "owner/siliconcraft");
        assert_eq!(
            tree,
            home.path()
                .join("actions-runner-siliconcraft/_work/siliconcraft/siliconcraft")
        );
        std::fs::create_dir_all(&tree).unwrap();
        let target = home.path().join(".cache/ci/target");
        std::fs::create_dir_all(target.join("debug/.fingerprint/craft-core-0123456789abcdef"))
            .unwrap();
        name_checkout(&p, home.path(), "%h/.cache/ci/target", "owner/siliconcraft").unwrap();
        crate::claim::claim(&tree, &target, &["craft-core".to_owned()]).unwrap();
    }
}
