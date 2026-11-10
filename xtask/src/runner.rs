//! The self-hosted GitHub Actions runner for this repository.
//!
//! The runner runs natively on the host as a systemd user unit, next to the
//! runners of other repositories. Caches persist between runs:
//! `CARGO_HOME` (registry), `CARGO_TARGET_DIR` (build output) and sccache.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use sha2::{Digest, Sha256};

use crate::cmd;

/// The version of the Actions runner.
pub const VERSION: &str = "2.338.1";
/// The SHA-256 of `actions-runner-linux-x64-{VERSION}.tar.gz`.
pub const SHA256_LINUX_X64: &str =
    "08e9ccb3604d2462c24b5e33604dc30810296ca15cc65f23cffd4317eb144c37";
const NAME: &str = "siliconcraft";
const LABEL: &str = "siliconcraft-nix";
const SCCACHE_SIZE: &str = "50G";
const SCCACHE_PORT: u16 = 4237;
/// The runner is a .NET program that checks host libraries with `ldd`; inside
/// `nix develop` that finds the wrong `ldd`, so it runs with the host `PATH`.
const HOST_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

#[derive(Subcommand)]
pub enum Action {
    /// Download, register and start the runner (idempotent).
    Install,
    /// Show the service state and the registration on GitHub.
    Status,
    /// Stop the runner and remove its registration.
    Uninstall,
}

pub fn run(action: &Action) -> Result<()> {
    let home = PathBuf::from(std::env::var("HOME").context("HOME is not set")?);
    let paths = Paths::new(&home);
    match action {
        Action::Install => install(&paths),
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

fn install(p: &Paths) -> Result<()> {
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
    let unit = unit_file();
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

fn unit_file() -> String {
    format!(
        "[Unit]
Description=GitHub Actions runner for {NAME}
After=network-online.target

[Service]
WorkingDirectory=%h/actions-runner-{NAME}
Environment=PATH=/nix/var/nix/profiles/default/bin:/usr/local/bin:/usr/bin:/bin
Environment=LANG=C.UTF-8
Environment=CARGO_HOME=%h/actions-runner-{NAME}/cargo-home
Environment=CARGO_TARGET_DIR=%h/.cache/{NAME}-ci/target
Environment=SCCACHE_DIR=%h/.cache/{NAME}-ci/sccache
Environment=npm_config_store_dir=%h/.cache/{NAME}-ci/pnpm-store
Environment=SCCACHE_CACHE_SIZE={SCCACHE_SIZE}
# sccache runs one server per user; a separate port keeps this cache apart
# from the other runners and interactive shells.
Environment=SCCACHE_SERVER_PORT={SCCACHE_PORT}
ExecStart=%h/actions-runner-{NAME}/run.sh
MemoryHigh=16G
MemoryMax=20G
MemorySwapMax=0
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
