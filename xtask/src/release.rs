//! The slang worker of a release archive.
//!
//! `cargo xtask release-worker build` builds the worker with the `CMake` recipe of
//! `workers/slang/CMakeLists.txt` (static libraries, no Nix), and stages the files that dist puts
//! into the archive (`include` of `dist-workspace.toml`) below the workspace root:
//!
//! - `libexec/siliconcraft/sc-slang-worker`, the worker,
//! - `libexec/siliconcraft/workers.json`, the manifest with the path relative to the manifest
//!   and the blake3 digest of the worker (`sc_worker::Workers::locate` finds it next to the
//!   executable),
//! - `share/doc/siliconcraft/licenses/`, the licence texts of slang and of the libraries that
//!   are linked into the worker, taken from the sources that `CMake` fetched.
//!
//! `cargo xtask release-worker check <archive>` unpacks a release archive and runs a flow that
//! reads and elaborates a small `SystemVerilog` module with `env -i`, so the worker must come
//! from the archive and nothing from the environment. `cargo xtask release-worker install
//! <archive>` does the same through `installer/install.sh` and the link it makes.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::cmd;

/// The directory of the worker and its manifest, below the root of the archive.
const LIBEXEC: &str = "libexec/siliconcraft";
/// The directory of the licence texts, below the root of the archive.
const LICENSES: &str = "share/doc/siliconcraft/licenses";
/// The files of the smoke test, relative to the workspace root.
const SMOKE_DIR: &str = "workers/slang/smoke";

/// What the sources of a dependency call their licence files, by the name `FetchContent` gives the
/// dependency (`<build>/_deps/<name>-src`), with the name of the copy in the archive.
const LICENSE_FILES: [(&str, &[&str], &str); 5] = [
    ("slang", &["LICENSE"], "slang"),
    ("fmt", &["LICENSE"], "fmt"),
    ("tomlplusplus", &["LICENSE"], "tomlplusplus"),
    ("mimalloc", &["LICENSE"], "mimalloc"),
    // The repository of boost regex has no licence file; the text is the one that slang carries.
    ("slang", &["LICENSES/BSL-1.0.txt"], "boost-regex"),
];

/// The manifest text: the worker `slang` at `path` (relative to the manifest), with its version
/// and the blake3 digest of its binary.
pub(crate) fn manifest_text(version: &str, digest: &str) -> String {
    let v = serde_json::json!({
        "format": 1,
        "workers": {
            "slang": {
                "path": "sc-slang-worker",
                "version": version,
                "blake3": digest,
            }
        }
    });
    format!("{v}\n")
}

/// The blake3 digest of a file as 64 lower-case hex digits.
fn digest(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// The number of compile jobs: the one asked for, else one per hardware thread, at least one.
fn build_jobs(asked: Option<usize>, threads: usize) -> usize {
    asked.unwrap_or(threads).max(1)
}

/// Builds the worker and stages the files of the archive below `root`.
#[allow(
    clippy::disallowed_methods,
    reason = "tooling: the job count of the C++ build changes no output"
)]
pub fn build(root: &Path, build_dir: &Path, jobs: Option<usize>) -> Result<()> {
    let version = std::fs::read_to_string(root.join("workers/slang/VERSION"))
        .context("cannot read workers/slang/VERSION")?
        .trim()
        .to_owned();
    let src = root.join("workers/slang");
    cmd::run(
        "cmake",
        &[
            "-S",
            &src.to_string_lossy(),
            "-B",
            &build_dir.to_string_lossy(),
            "-DCMAKE_BUILD_TYPE=Release",
            "-DSC_STATIC_RUNTIME=ON",
        ],
    )?;
    // `--parallel` without a number gives `make -j` without a limit: on a hosted runner that
    // starts every file of slang at once and runs out of memory.
    let jobs = build_jobs(
        jobs,
        std::thread::available_parallelism().map_or(1, usize::from),
    );
    let args = [
        "--build".to_owned(),
        build_dir.to_string_lossy().into_owned(),
        "--parallel".to_owned(),
        jobs.to_string(),
    ];
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    cmd::run("cmake", &refs)?;

    let libexec = root.join(LIBEXEC);
    std::fs::create_dir_all(&libexec)?;
    let worker = libexec.join("sc-slang-worker");
    std::fs::copy(build_dir.join("sc-slang-worker"), &worker)
        .context("the build wrote no sc-slang-worker")?;
    std::fs::write(
        libexec.join("workers.json"),
        manifest_text(&version, &digest(&worker)?),
    )?;

    let licenses = root.join(LICENSES);
    if licenses.exists() {
        std::fs::remove_dir_all(&licenses)?;
    }
    for (dep, names, to) in LICENSE_FILES {
        let dir = build_dir.join("_deps").join(format!("{dep}-src"));
        let Some(file) = names.iter().map(|n| dir.join(n)).find(|f| f.is_file()) else {
            bail!("no licence file {names:?} in {}", dir.display());
        };
        let dest = licenses.join(to);
        std::fs::create_dir_all(&dest)?;
        std::fs::copy(&file, dest.join("LICENSE"))?;
        if to == "slang" {
            copy_dir(&dir.join("LICENSES"), &dest.join("LICENSES"))?;
        }
    }
    eprintln!("staged {} and {}", libexec.display(), licenses.display());
    Ok(())
}

/// Stages a note instead of a worker, for a platform whose archive carries none.
pub fn no_worker(root: &Path) -> Result<()> {
    let libexec = root.join(LIBEXEC);
    std::fs::create_dir_all(&libexec)?;
    std::fs::write(
        libexec.join("README"),
        "This archive carries no worker. Set SC_WORKERS to a workers.json to read RTL.\n",
    )?;
    // dist copies every folder of `include` (`libexec` and `share`), so both must exist.
    let licenses = root.join(LICENSES);
    std::fs::create_dir_all(&licenses)?;
    std::fs::write(
        licenses.join("README"),
        "This archive carries no third-party program, so it carries no third-party licence.\n",
    )?;
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from).with_context(|| format!("cannot read {}", from.display()))? {
        let e = e?;
        let dest = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else {
            std::fs::copy(e.path(), dest)?;
        }
    }
    Ok(())
}

/// Unpacks `archive` (`.tar.xz`) into a new folder below `work` and returns the folder that
/// holds `siliconcraft`.
pub(crate) fn unpack(archive: &Path, work: &Path) -> Result<PathBuf> {
    let status = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(work)
        .status()
        .context("cannot start tar")?;
    if !status.success() {
        bail!("cannot unpack {}", archive.display());
    }
    if work.join("siliconcraft").is_file() {
        return Ok(work.to_owned());
    }
    for e in std::fs::read_dir(work)? {
        let p = e?.path();
        if p.join("siliconcraft").is_file() {
            return Ok(p);
        }
    }
    bail!("{} holds no `siliconcraft`", archive.display())
}

/// The line of the report that says the `elaborate` step ran.
const SMOKE_EXPECT: &str = "✓ elaborate";

/// Runs the flow of `workers/slang/smoke` with `siliconcraft` (an empty environment) in a new
/// folder below `work` and checks that it elaborates the module.
fn run_smoke(root: &Path, work: &Path, siliconcraft: &Path) -> Result<()> {
    let run_dir = work.join("run");
    std::fs::create_dir(&run_dir)?;
    for f in ["release_smoke.sv", "flow.toml"] {
        std::fs::copy(root.join(SMOKE_DIR).join(f), run_dir.join(f))?;
    }
    let out = Command::new("env")
        .arg("-i")
        .arg(siliconcraft)
        .args(["run", "flow.toml"])
        .current_dir(&run_dir)
        .stdin(Stdio::null())
        .output()
        .context("cannot start env")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("the flow failed with {}:\n{text}", out.status);
    }
    if !text.contains(SMOKE_EXPECT) {
        bail!("the output does not name `{SMOKE_EXPECT}`:\n{text}");
    }
    Ok(())
}

/// Unpacks `archive`, runs the flow of `workers/slang/smoke` with an empty environment and
/// checks that it elaborates the module.
pub fn check(root: &Path, archive: &Path) -> Result<()> {
    let work = tempfile::tempdir()?;
    let unpacked = work.path().join("archive");
    std::fs::create_dir(&unpacked)?;
    let dir = unpack(archive, &unpacked)?;
    for needed in [
        format!("{LIBEXEC}/sc-slang-worker"),
        format!("{LIBEXEC}/workers.json"),
        format!("{LICENSES}/slang/LICENSE"),
    ] {
        if !dir.join(&needed).is_file() {
            bail!("the archive has no {needed}");
        }
    }
    run_smoke(root, work.path(), &dir.join("siliconcraft"))?;
    eprintln!("ok: {} elaborates with an empty environment", dir.display());
    Ok(())
}

/// Runs `installer/install.sh` on `archive` into a temporary home and checks that the linked
/// `siliconcraft` elaborates the smoke module with an empty environment. A second run must
/// upgrade in place.
pub fn install(root: &Path, archive: &Path) -> Result<()> {
    let work = tempfile::tempdir()?;
    let home = work.path().join("home");
    let bin = work.path().join("bin");
    let archive = archive.canonicalize().context("no such archive")?;
    let run = || -> Result<()> {
        let status = Command::new("env")
            .arg("-i")
            .arg(format!("HOME={}", home.display()))
            .arg(format!(
                "PATH={}",
                std::env::var("PATH").unwrap_or_default()
            ))
            .arg(format!("SILICONCRAFT_ARCHIVE={}", archive.display()))
            .arg(format!("SILICONCRAFT_BIN_DIR={}", bin.display()))
            .arg("sh")
            .arg(root.join("installer/install.sh"))
            .stdin(Stdio::null())
            .status()
            .context("cannot start sh")?;
        if !status.success() {
            bail!("install.sh failed with {status}");
        }
        Ok(())
    };
    std::fs::create_dir(&home)?;
    run()?;
    run()?;
    let link = bin.join("siliconcraft");
    if !link.is_symlink() {
        bail!("{} is not a link", link.display());
    }
    if !home
        .join(".local/share/siliconcraft/current/libexec/siliconcraft/workers.json")
        .is_file()
    {
        bail!("the install has no worker manifest below `current`");
    }
    run_smoke(root, work.path(), &link)?;
    eprintln!("ok: the installed siliconcraft elaborates with an empty environment");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_archive_without_a_worker_has_every_included_folder() {
        let d = tempfile::tempdir().unwrap();
        super::no_worker(d.path()).unwrap();
        assert!(d.path().join("libexec").is_dir());
        assert!(d.path().join("share").is_dir());
    }

    #[test]
    fn the_worker_build_always_has_a_job_limit() {
        assert_eq!(super::build_jobs(None, 4), 4);
        assert_eq!(super::build_jobs(Some(2), 4), 2);
        assert_eq!(super::build_jobs(Some(0), 4), 1);
        assert_eq!(super::build_jobs(None, 0), 1);
    }

    use super::*;

    #[test]
    fn manifest_has_a_relative_path_and_the_digest() {
        let d = "ab".repeat(32);
        let text = manifest_text("slang-1 worker-2", &d);
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["format"], 1);
        let w = &v["workers"]["slang"];
        assert_eq!(w["path"], "sc-slang-worker");
        assert_eq!(w["version"], "slang-1 worker-2");
        assert_eq!(w["blake3"], d.as_str());
    }

    #[test]
    fn digest_is_blake3_of_the_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("w");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(
            digest(&f).unwrap(),
            blake3::hash(b"abc").to_hex().to_string()
        );
        assert!(digest(&dir.path().join("none")).is_err());
    }
}
