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

/// The systemd user unit of the refresh; `worktree create` reads its last result.
pub const UNIT: &str = "siliconcraft-donor";
/// The `PATH` of the unit. `nix` is in `/run/current-system/sw/bin` on NixOS, in the profiles
/// elsewhere; `%h` is the home folder.
const UNIT_PATH: &str = "%h/.nix-profile/bin:/nix/var/nix/profiles/default/bin:\
                         /run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin";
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
        Action::Refresh => {
            // Before the fetch and the build, whatever their outcome. Not in `refresh`, so
            // the tests of `refresh` never touch the real /tmp.
            sweep_tmp();
            refresh(&donor)
        }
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
pub const BUILT_MARKER: &str = ".donor-built";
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

/// The parent of the folders that `nix develop` makes (`nix-shell.XXXXXX`).
const TMP_ROOT: &str = "/tmp";
const TMP_PREFIX: &str = "nix-shell.";
/// A folder with an entry modified more recently than this many seconds is kept.
const TMP_MIN_AGE_SECONDS: u64 = 60 * 60;

/// The paths that live processes of the current user hold: TMPDIR, working directory and open
/// files. A folder with one of them inside is in use.
trait Processes {
    fn held_paths(&self) -> Vec<PathBuf>;
}

/// Reads `/proc`. A process or entry that cannot be read is skipped.
struct Proc;

impl Processes for Proc {
    fn held_paths(&self) -> Vec<PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::MetadataExt;
        let Some(me) = current_uid() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let Ok(dir) = fs::read_dir("/proc") else {
            return out;
        };
        for entry in dir.flatten() {
            let name = entry.file_name();
            if !name.as_bytes().iter().all(u8::is_ascii_digit) {
                continue;
            }
            let path = entry.path();
            if fs::metadata(&path).map(|m| m.uid()).ok() != Some(me) {
                continue;
            }
            if let Ok(env) = fs::read(path.join("environ")) {
                for var in env.split(|b| *b == 0) {
                    if let Some(v) = var.strip_prefix(b"TMPDIR=") {
                        out.push(PathBuf::from(std::ffi::OsStr::from_bytes(v)));
                    }
                }
            }
            if let Ok(cwd) = fs::read_link(path.join("cwd")) {
                out.push(cwd);
            }
            if let Ok(fds) = fs::read_dir(path.join("fd")) {
                out.extend(fds.flatten().filter_map(|fd| fs::read_link(fd.path()).ok()));
            }
        }
        out
    }
}

fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// What a sweep decides with. The tests inject all of it.
struct Sweep<'a> {
    root: &'a Path,
    procs: &'a dyn Processes,
    /// Whether the folder belongs to the current user.
    is_mine: &'a dyn Fn(&fs::Metadata) -> bool,
    now: std::time::SystemTime,
    min_age: std::time::Duration,
    /// Paths that are always kept (the own TMPDIR chain).
    own: Vec<PathBuf>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SweepReport {
    removed: u64,
    bytes: u64,
    kept_in_use: u64,
}

// File ages are wall-clock by nature; the time never reaches a result.
#[allow(clippy::disallowed_methods)]
fn sweep_tmp() {
    let own: Vec<PathBuf> = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    let sweep = Sweep {
        root: Path::new(TMP_ROOT),
        procs: &Proc,
        is_mine: &|m| {
            use std::os::unix::fs::MetadataExt;
            current_uid() == Some(m.uid())
        },
        now: std::time::SystemTime::now(),
        min_age: std::time::Duration::from_secs(TMP_MIN_AGE_SECONDS),
        own,
    };
    let r = sweep.run();
    eprintln!(
        "donor: tmp sweep: removed {} folders, {} bytes freed, {} kept in use",
        r.removed, r.bytes, r.kept_in_use
    );
}

impl Sweep<'_> {
    /// Removes the stale `nix-shell.*` folders of the current user below the root. An error on
    /// one folder is reported and skipped.
    fn run(&self) -> SweepReport {
        let mut report = SweepReport::default();
        let Ok(dir) = fs::read_dir(self.root) else {
            return report;
        };
        let mut folders: Vec<PathBuf> = dir
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(TMP_PREFIX))
            .map(|e| e.path())
            .collect();
        folders.sort();
        let held = self.procs.held_paths();
        for folder in folders {
            // symlink_metadata: a link named nix-shell.* is never followed or removed.
            let Ok(meta) = fs::symlink_metadata(&folder) else {
                continue;
            };
            if !meta.is_dir() || !(self.is_mine)(&meta) {
                continue;
            }
            let inside = |p: &PathBuf| p.starts_with(&folder);
            // The own chain: the folder holds our TMPDIR, or our TMPDIR holds it.
            if self.own.iter().any(|o| inside(o) || folder.starts_with(o)) {
                report.kept_in_use += 1;
                continue;
            }
            if held.iter().any(inside) {
                report.kept_in_use += 1;
                continue;
            }
            match self.has_recent(&folder, &meta) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    eprintln!("donor: tmp sweep: {}: {e}", folder.display());
                    continue;
                }
            }
            let bytes = tree_bytes(&folder);
            match fs::remove_dir_all(&folder) {
                Ok(()) => {
                    report.removed += 1;
                    report.bytes += bytes;
                }
                Err(e) => eprintln!("donor: tmp sweep: {}: {e}", folder.display()),
            }
        }
        report
    }

    /// Whether the folder or anything in it changed within the minimum age. Symlinks are not
    /// followed; the walk stops at the first recent entry.
    fn has_recent(&self, path: &Path, meta: &fs::Metadata) -> std::io::Result<bool> {
        let recent = |m: &fs::Metadata| {
            m.modified().is_ok_and(|t| {
                self.now
                    .duration_since(t)
                    .is_ok_and(|age| age < self.min_age)
            })
        };
        if recent(meta) {
            return Ok(true);
        }
        if !meta.is_dir() {
            return Ok(false);
        }
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let m = fs::symlink_metadata(entry.path())?;
            if self.has_recent(&entry.path(), &m)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The sum of the file sizes in a tree, without following symlinks. Unreadable parts count 0.
fn tree_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path).map_or(0, |d| d.flatten().map(|e| tree_bytes(&e.path())).sum())
}

/// The folder of the `PATH` value `path` (with `%h` as `home`) that holds `nix`, if any.
fn nix_dir(path: &str, home: &Path) -> Option<PathBuf> {
    path.split(':')
        .map(|d| PathBuf::from(d.replace("%h", &home.display().to_string())))
        .find(|d| d.join("nix").is_file())
}

fn install(donor: &Path) -> Result<()> {
    let home = PathBuf::from(std::env::var("HOME").context("HOME is not set")?);
    // A unit that cannot start `nix` fails every ten minutes with exit 127 and the donor stays
    // at its old commit; refuse to install it.
    let Some(nix) = nix_dir(UNIT_PATH, &home) else {
        let searched = UNIT_PATH.replace("%h", &home.display().to_string());
        bail!(
            "no `nix` in the folders of the unit's PATH ({searched}), so the refresh could not \
             start; put `nix` in one of them, or add its folder to `UNIT_PATH` in \
             xtask/src/donor.rs"
        );
    };
    eprintln!("donor: the unit runs nix from {}", nix.display());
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
Environment=PATH={UNIT_PATH}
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
#[allow(clippy::disallowed_methods)] // file ages in the sweep tests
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

    struct Table(Vec<PathBuf>);
    impl Processes for Table {
        fn held_paths(&self) -> Vec<PathBuf> {
            self.0.clone()
        }
    }

    fn age(path: &Path, seconds: u64) {
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds);
        let f = fs::File::open(path).unwrap();
        f.set_modified(t).unwrap();
    }

    /// A folder with a file in a subfolder, all `seconds` old.
    fn folder(root: &Path, name: &str, seconds: u64, size: usize) -> PathBuf {
        let d = root.join(name);
        fs::create_dir_all(d.join("sub")).unwrap();
        let f = d.join("sub/f");
        fs::write(&f, vec![0u8; size]).unwrap();
        for p in [f, d.join("sub"), d.clone()] {
            age(&p, seconds);
        }
        d
    }

    fn sweep<'a>(
        root: &'a Path,
        procs: &'a dyn Processes,
        mine: &'a dyn Fn(&fs::Metadata) -> bool,
        own: Vec<PathBuf>,
    ) -> Sweep<'a> {
        Sweep {
            root,
            procs,
            is_mine: mine,
            now: std::time::SystemTime::now(),
            min_age: std::time::Duration::from_secs(TMP_MIN_AGE_SECONDS),
            own,
        }
    }

    const DAY: u64 = 24 * 3600;

    #[test]
    fn the_sweep_removes_only_the_stale_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let recent = folder(root, "nix-shell.recent", 10, 10);
        let used = folder(root, "nix-shell.used", DAY, 10);
        let stale = folder(root, "nix-shell.stale", DAY, 100);
        let other = folder(root, "other", DAY, 10);
        // A nested TMPDIR inside the used folder.
        let procs = Table(vec![
            used.join("nix-shell.inner"),
            PathBuf::from("/elsewhere"),
        ]);
        let r = sweep(root, &procs, &|_| true, Vec::new()).run();
        assert_eq!(
            r,
            SweepReport {
                removed: 1,
                bytes: 100,
                kept_in_use: 1
            }
        );
        assert!(recent.exists() && used.exists() && other.exists());
        assert!(!stale.exists());
    }

    #[test]
    fn a_recent_file_deep_in_the_tree_keeps_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let d = folder(tmp.path(), "nix-shell.a", DAY, 5);
        age(&d.join("sub/f"), 30);
        let r = sweep(tmp.path(), &Table(vec![]), &|_| true, Vec::new()).run();
        assert_eq!(r.removed, 0);
        assert!(d.exists());
    }

    #[test]
    fn a_folder_of_another_user_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let d = folder(tmp.path(), "nix-shell.a", DAY, 5);
        let r = sweep(tmp.path(), &Table(vec![]), &|_| false, Vec::new()).run();
        assert_eq!(r, SweepReport::default());
        assert!(d.exists());
    }

    #[test]
    fn the_own_tmpdir_chain_is_kept_and_symlinks_are_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mine = folder(root, "nix-shell.mine", DAY, 5);
        let outside = folder(root, "outside", DAY, 5);
        std::os::unix::fs::symlink(&outside, root.join("nix-shell.link")).unwrap();
        std::os::unix::fs::symlink(&outside, mine.join("sub/link")).unwrap();
        // The new link changed the folder times; make them old again.
        age(&mine.join("sub"), DAY);
        let old = filetime::FileTime::from_system_time(
            std::time::SystemTime::now() - std::time::Duration::from_secs(DAY),
        );
        filetime::set_symlink_file_times(mine.join("sub/link"), old, old).unwrap();
        let own = vec![mine.join("nix-shell.inner")];
        let r = sweep(root, &Table(vec![]), &|_| true, own).run();
        assert_eq!(r.kept_in_use, 1);
        assert!(mine.exists() && outside.exists());
        // Without the own chain the folder goes, the link target stays.
        let r = sweep(root, &Table(vec![]), &|_| true, Vec::new()).run();
        assert_eq!(r.removed, 1);
        assert!(!mine.exists() && outside.join("sub/f").exists());
        assert!(root.join("nix-shell.link").symlink_metadata().is_ok());
    }

    #[test]
    fn the_real_process_table_holds_the_own_working_directory() {
        let cwd = std::env::current_dir().unwrap();
        assert!(Proc.held_paths().iter().any(|p| p == &cwd));
    }

    /// `nix` is found in a folder of the `PATH`, `%h` included, and not in a folder that the
    /// `PATH` does not name.
    #[test]
    fn install_finds_nix_only_in_the_path_of_the_unit() {
        let home = tempfile::tempdir().unwrap();
        let path = "/nonexistent/bin:%h/.nix-profile/bin";
        assert_eq!(nix_dir(path, home.path()), None);
        let other = home.path().join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("nix"), "").unwrap();
        assert_eq!(nix_dir(path, home.path()), None);
        let bin = home.path().join(".nix-profile/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("nix"), "").unwrap();
        assert_eq!(nix_dir(path, home.path()), Some(bin));
    }

    #[test]
    fn the_service_runs_refresh_in_the_donor_at_low_priority() {
        let unit = service_file(Path::new("/w/donor"));
        assert!(unit.contains("WorkingDirectory=/w/donor"));
        assert!(unit.contains("ExecStart=/usr/bin/env nix develop -c cargo xtask donor refresh"));
        assert!(unit.contains("TimeoutStartSec=45min"));
        assert!(unit.contains("%h/.nix-profile/bin"));
        // NixOS keeps `nix` there; without it the unit failed with exit 127.
        assert!(unit.contains(":/run/current-system/sw/bin:"), "{unit}");
        for line in ["Nice=10", "CPUWeight=20", "MemoryMax=16G"] {
            assert!(unit.contains(line), "{line}");
        }
        assert!(timer_file().contains("OnUnitInactiveSec=10min"));
    }
}
