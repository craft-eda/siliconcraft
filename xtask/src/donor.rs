//! The donor worktree: `cargo xtask donor refresh|install`.
//!
//! The donor is the worktree named by the git config key `sc.targetDonor`. It stays clean at
//! `origin/main` with a finished build, and `cargo xtask worktree create|clone` clones its
//! `target/` into new worktrees. `refresh` moves it to the new `origin/main` and builds;
//! `install` runs `refresh` from a systemd user timer.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::Subcommand;

use crate::cmd;
use crate::targetsize::{self, GIB};
use crate::worktree::{self, Lock, REFRESH_LOCK, git};

const UNIT: &str = "siliconcraft-donor";
const MINUTES: u32 = 10;

#[derive(Subcommand)]
pub enum Action {
    /// Fetch `origin/main`; if it moved, check it out in the donor worktree (which must be
    /// clean) and run `cargo build --workspace --all-targets` there. A clone that starts while
    /// this runs finds the donor locked and skips.
    Refresh,
    /// Write a systemd user service and timer that run `refresh` every ten minutes at low
    /// priority, and start the timer.
    Install,
}

/// Runs the command.
///
/// # Errors
/// No donor is configured, it is not clean, or a command fails.
pub fn run(action: &Action) -> Result<()> {
    let donor = donor()?;
    match action {
        Action::Refresh => refresh(&donor),
        Action::Install => install(&donor),
    }
}

fn donor() -> Result<PathBuf> {
    worktree::donor_of(&crate::workspace_root())?.with_context(|| {
        format!(
            "git config {} is unset; set it to the donor worktree",
            worktree::DONOR_KEY
        )
    })
}

/// The commit of the last green build, in `target/`.
const BUILT_MARKER: &str = ".donor-built";
/// The seconds the fetch and the build may take.
const FETCH_SECONDS: u64 = 20;
const BUILD_SECONDS: u64 = 30 * 60;
/// The size of the donor `target/` above which `refresh` empties it before the build, in GiB.
/// Every refresh to a new `origin/main` adds the artifacts of the changed crates and cargo
/// removes none, so the folder only grows (432 GB measured). A worktree clone copies every
/// file, so a big donor makes the clone slower than the 300 s of the worktree hook and fills
/// the metadata of the file system. A finished build with its incremental folders (see
/// `.cargo/config.toml`) is about 20 GiB, half of it incremental; 40 GiB leaves room for the
/// changes of a few days, and the rebuild after a trim takes the dependencies from sccache and compiles the workspace crates
/// in full.
pub const TARGET_LIMIT_GIB: u64 = 40;

fn refresh(donor: &Path) -> Result<()> {
    refresh_with_limit(donor, TARGET_LIMIT_GIB * GIB)
}

fn refresh_with_limit(donor: &Path, limit: u64) -> Result<()> {
    let target = donor.join("target");
    fs::create_dir_all(&target)?;
    let Some(_lock) = worktree::try_lock(&target.join(REFRESH_LOCK), Lock::Exclusive)? else {
        eprintln!("donor: another refresh is running");
        return Ok(());
    };
    if !worktree::fetch_origin_main(donor, FETCH_SECONDS) {
        bail!("the fetch of origin/main failed or took more than {FETCH_SECONDS} s");
    }
    let want = git(donor, &["rev-parse", "origin/main"])?.trim().to_owned();
    let have = git(donor, &["rev-parse", "HEAD"])?.trim().to_owned();
    let marker = target.join(BUILT_MARKER);
    let green = fs::read_to_string(&marker).is_ok_and(|m| m.trim() == want);
    let short = &want[..want.len().min(9)];
    if green && have == want {
        eprintln!("donor: up to date at {short}");
        return Ok(());
    }
    if have != want {
        if !git(donor, &["status", "--porcelain"])?.trim().is_empty() {
            bail!(
                "the donor {} has local changes; it must stay clean",
                donor.display()
            );
        }
        git(donor, &["checkout", "--quiet", "--detach", &want])?;
    }
    // The lock file stays: this process holds it, and clones skip while they find it held.
    if let Some(size) = targetsize::trim(&target, limit, &[REFRESH_LOCK])? {
        eprintln!(
            "donor: emptied target/ ({} GiB, above the limit of {} GiB)",
            size / GIB,
            limit / GIB
        );
    }
    // A failed or interrupted build leaves no marker, so the next run builds again.
    let _ = fs::remove_file(&marker);
    eprintln!("donor: building {short}");
    let mut build = Command::new("nix");
    build
        .args([
            "develop",
            "-c",
            "cargo",
            "build",
            "--workspace",
            "--all-targets",
        ])
        .current_dir(donor);
    if !worktree::run_limited(&mut build, BUILD_SECONDS) {
        bail!("the donor build failed or took more than {BUILD_SECONDS} s");
    }
    fs::write(&marker, format!("{want}\n"))?;
    Ok(())
}

fn install(donor: &Path) -> Result<()> {
    let home = PathBuf::from(std::env::var("HOME").context("HOME is not set")?);
    let dir = home.join(".config/systemd/user");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join(format!("{UNIT}.service")), service_file(donor))?;
    fs::write(dir.join(format!("{UNIT}.timer")), timer_file())?;
    cmd::run("systemctl", &["--user", "daemon-reload"])?;
    cmd::run(
        "systemctl",
        &["--user", "enable", "--now", &format!("{UNIT}.timer")],
    )?;
    cmd::run(
        "systemctl",
        &["--user", "list-timers", &format!("{UNIT}.timer")],
    )
}

fn service_file(donor: &Path) -> String {
    format!(
        "[Unit]
Description=Refresh the donor worktree of siliconcraft

[Service]
Type=oneshot
WorkingDirectory={}
Environment=PATH=%h/.nix-profile/bin:/nix/var/nix/profiles/default/bin:/usr/local/bin:/usr/bin:/bin
Environment=LANG=C.UTF-8
ExecStart=/usr/bin/env nix develop -c cargo xtask donor refresh
Nice=10
CPUWeight=20
MemoryMax=16G
MemorySwapMax=0
TimeoutStartSec=45min
",
        donor.display()
    )
}

fn timer_file() -> String {
    format!(
        "[Unit]
Description=Refresh the donor worktree of siliconcraft every {MINUTES} minutes

[Timer]
OnBootSec=2min
OnUnitInactiveSec={MINUTES}min

[Install]
WantedBy=timers.target
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An origin with one commit and a donor clone of it.
    fn pair(root: &Path) -> (PathBuf, PathBuf) {
        let origin = root.join("origin");
        fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]).unwrap();
        fs::write(origin.join("f"), "1\n").unwrap();
        git(&origin, &["add", "."]).unwrap();
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "init",
        ];
        git(&origin, &commit).unwrap();
        git(root, &["clone", "-q", "origin", "donor"]).unwrap();
        (origin, root.join("donor"))
    }

    #[test]
    fn refresh_does_nothing_when_the_marker_names_origin_main() {
        let tmp = tempfile::tempdir().unwrap();
        let (_origin, donor) = pair(tmp.path());
        let head = git(&donor, &["rev-parse", "HEAD"]).unwrap();
        fs::create_dir_all(donor.join("target")).unwrap();
        fs::write(donor.join("target").join(BUILT_MARKER), head).unwrap();
        // A build would need nix; returning Ok shows that none started.
        refresh(&donor).unwrap();
    }

    #[test]
    fn refresh_refuses_a_donor_with_local_changes_once_origin_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let (origin, donor) = pair(tmp.path());
        fs::write(origin.join("f"), "2\n").unwrap();
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-am",
            "next",
        ];
        git(&origin, &commit).unwrap();
        fs::write(donor.join("f"), "local\n").unwrap();
        let err = refresh(&donor).unwrap_err();
        assert!(err.to_string().contains("must stay clean"), "{err}");
        // The edit is still there and no marker was written.
        assert_eq!(fs::read_to_string(donor.join("f")).unwrap(), "local\n");
        assert!(!donor.join("target").join(BUILT_MARKER).exists());
    }

    #[test]
    fn refresh_empties_a_target_above_the_limit_but_keeps_the_lock_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (origin, donor) = pair(tmp.path());
        fs::write(origin.join("f"), "2\n").unwrap();
        git(
            &origin,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-am",
                "next",
            ],
        )
        .unwrap();
        fs::write(donor.join(".git/info/exclude"), "target/\n").unwrap();
        let deps = donor.join("target/debug/deps");
        fs::create_dir_all(&deps).unwrap();
        fs::write(deps.join("old.rlib"), vec![1u8; 64 * 1024]).unwrap();
        // The build cannot succeed here (no flake), which is fine: the trim comes before it.
        let _ = refresh_with_limit(&donor, 1024);
        assert!(
            !donor.join("target/debug").exists(),
            "old artifacts are gone"
        );
        assert!(
            donor.join("target").join(REFRESH_LOCK).exists(),
            "lock file stays"
        );
    }

    #[test]
    fn refresh_keeps_a_target_below_the_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let (origin, donor) = pair(tmp.path());
        fs::write(origin.join("f"), "2\n").unwrap();
        git(
            &origin,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-am",
                "next",
            ],
        )
        .unwrap();
        fs::write(donor.join(".git/info/exclude"), "target/\n").unwrap();
        let deps = donor.join("target/debug/deps");
        fs::create_dir_all(&deps).unwrap();
        fs::write(deps.join("old.rlib"), vec![1u8; 64 * 1024]).unwrap();
        let _ = refresh_with_limit(&donor, 10 * GIB);
        assert!(deps.join("old.rlib").exists());
    }

    #[test]
    fn the_service_runs_refresh_in_the_donor_at_low_priority() {
        let unit = service_file(Path::new("/w/donor"));
        assert!(unit.contains("WorkingDirectory=/w/donor"));
        assert!(unit.contains("ExecStart=/usr/bin/env nix develop -c cargo xtask donor refresh"));
        assert!(unit.contains("TimeoutStartSec=45min"));
        assert!(unit.contains("%h/.nix-profile/bin"));
        for line in ["Nice=10", "CPUWeight=20", "MemoryMax=16G"] {
            assert!(unit.contains(line), "{line}");
        }
        assert!(timer_file().contains("OnUnitInactiveSec=10min"));
    }
}
