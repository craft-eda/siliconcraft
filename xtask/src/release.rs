//! The slang worker of a release archive.
//!
//! `cargo xtask release-worker build` builds the worker with the `CMake` recipe of
//! `workers/slang/CMakeLists.txt` (static libraries, no Nix), and stages the files that dist puts
//! into the archive (`include` of `dist-workspace.toml`) below the workspace root:
//!
//! - `libexec/siliconcraft/sc-slang-worker`, the worker,
//! - `libexec/siliconcraft/workers.json`, the manifest with the path relative to the manifest
//!   and the blake3 digest of the worker (`craft_worker::Workers::locate` finds it next to the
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

/// The installer against a fake release: a `curl` and a `wget` that serve files of a folder and log
/// the addresses they are asked for, so no test reaches the network. The installer runs with a
/// path that holds links to the tools it needs and one of the two fakes, never the real `curl`
/// or `wget`.
#[cfg(test)]
mod installer_tests {
    use std::path::Path;
    use std::process::{Command, Output};

    const TARGET: &str = "x86_64-unknown-linux-gnu";
    const BASE: &str = "https://github.com/craft-eda/siliconcraft/releases/download/v9.9.9/";
    const LATEST: &str = "https://github.com/craft-eda/siliconcraft/releases/latest";
    /// The tools that `installer/install.sh` starts (the rest are shell built-ins).
    const TOOLS: [&str; 16] = [
        "cat",
        "uname",
        "tar",
        "xz",
        "sha256sum",
        "shasum",
        "cut",
        "sed",
        "tr",
        "tail",
        "mktemp",
        "rm",
        "cp",
        "mv",
        "mkdir",
        "ln",
    ];

    /// `curl`: a download is `-o FILE -w %{http_code} URL` (the answer code on standard output,
    /// a network error is an exit code with a text on standard error); the header request
    /// `-I` prints the headers of `latest`. `$FAKE_NET_ERROR` makes every download fail.
    const FAKE_CURL: &str = r#"#!/bin/sh
head=; out=; url=
while [ $# -gt 0 ]; do
  case "$1" in
    --proto | -w) shift 2 ;;
    -o) out=$2; shift 2 ;;
    -*I*) head=1; shift ;;
    -*) shift ;;
    *) url=$1; shift ;;
  esac
done
echo "$url" >> "$FAKE_LOG"
if [ -n "$head" ]; then
  printf 'HTTP/2 302\r\nlocation: %s\r\n\r\n' "$(cat "$FAKE_LATEST" 2>/dev/null || echo https://github.com/craft-eda/siliconcraft/releases)"
  exit 0
fi
if [ -n "${FAKE_NET_ERROR:-}" ]; then
  echo "curl: (6) Could not resolve host: github.com" >&2
  exit 6
fi
case "$url" in
  "https://github.com/craft-eda/siliconcraft/releases/download/v9.9.9/"*) ;;
  *) echo 404; exit 0 ;;
esac
f="$FAKE_RELEASE/${url##*/}"
if [ -f "$f" ]; then cp "$f" "$out"; echo 200; else rm -f "$out"; echo 404; fi
"#;

    /// `wget`: the same release, with the messages of wget: `-S` prints the answer headers on
    /// standard error, a 404 is exit 8, a network error is exit 4, and a redirect that is not
    /// followed shows its `Location` twice (the header and `Location: URL [following]`).
    const FAKE_WGET: &str = r#"#!/bin/sh
spider=; out=; url=
while [ $# -gt 0 ]; do
  case "$1" in
    -O) out=$2; shift 2 ;;
    --spider) spider=1; shift ;;
    -*) shift ;;
    *) url=$1; shift ;;
  esac
done
echo "$url" >> "$FAKE_LOG"
if [ -n "$spider" ]; then
  l=$(cat "$FAKE_LATEST" 2>/dev/null || echo https://github.com/craft-eda/siliconcraft/releases)
  printf '  HTTP/1.1 302 Found\r\n  Location: %s\r\nLocation: %s [following]\r\n0 redirections exceeded.\r\n' "$l" "$l" >&2
  exit 8
fi
if [ -n "${FAKE_NET_ERROR:-}" ]; then
  echo "wget: unable to resolve host address 'github.com'" >&2
  exit 4
fi
f="$FAKE_RELEASE/${url##*/}"
case "$url" in
  "https://github.com/craft-eda/siliconcraft/releases/download/v9.9.9/"*) ;;
  *) f=/nonexistent ;;
esac
if [ -f "$f" ]; then
  printf '  HTTP/1.1 200 OK\n' >&2
  cp "$f" "$out"
else
  printf '  HTTP/1.1 404 Not Found\nERROR 404: Not Found.\n' >&2
  exit 8
fi
"#;

    const FAKE_UNAME: &str = "#!/bin/sh\ncase \"$1\" in -s) echo Linux ;; *) echo x86_64 ;; esac\n";

    #[derive(Clone, Copy, PartialEq)]
    enum Tool {
        Curl,
        Wget,
    }

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        /// A release that holds one archive for each `(archive stem, marker)`: the program of
        /// the archive prints its marker.
        fn new(archives: &[(&str, &str)]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let release = dir.path().join("release");
            let bin = dir.path().join("fakebin");
            std::fs::create_dir_all(&release).unwrap();
            std::fs::create_dir_all(&bin).unwrap();
            let path = std::env::var("PATH").unwrap_or_default();
            for tool in TOOLS {
                if let Some(real) = std::env::split_paths(&path)
                    .map(|d| d.join(tool))
                    .find(|p| p.is_file())
                {
                    std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
                }
            }
            std::fs::remove_file(bin.join("uname")).unwrap();
            for (name, body) in [
                ("uname", FAKE_UNAME),
                ("curl-fake", FAKE_CURL),
                ("wget-fake", FAKE_WGET),
            ] {
                let p = bin.join(name);
                std::fs::write(&p, body).unwrap();
                make_executable(&p);
            }
            for (stem, marker) in archives {
                let top = format!("{stem}-{TARGET}");
                let tree = dir.path().join("tree").join(&top);
                std::fs::create_dir_all(&tree).unwrap();
                let exe = tree.join("siliconcraft");
                std::fs::write(&exe, format!("#!/bin/sh\necho {marker}\n")).unwrap();
                make_executable(&exe);
                let archive = release.join(format!("{top}.tar.xz"));
                let st = Command::new("tar")
                    .arg("-cJf")
                    .arg(&archive)
                    .arg("-C")
                    .arg(dir.path().join("tree"))
                    .arg(&top)
                    .status()
                    .unwrap();
                assert!(st.success(), "tar");
                let sum = checksum(&archive);
                std::fs::write(
                    release.join(format!("{top}.tar.xz.sha256")),
                    format!("{sum}  {top}.tar.xz\n"),
                )
                .unwrap();
            }
            Self { dir }
        }

        /// The redirect that `releases/latest` answers with.
        fn latest(&self, location: &str) {
            std::fs::write(self.dir.path().join("latest"), location).unwrap();
        }

        fn log(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.path().join("log"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        /// Runs the installer. `version` is `SILICONCRAFT_VERSION` (none: the latest release),
        /// `net_error` makes every download fail with a network error.
        fn run(&self, tool: Tool, version: Option<&str>, net_error: bool) -> Output {
            let bin = self.dir.path().join("fakebin");
            let name = if tool == Tool::Curl { "curl" } else { "wget" };
            let link = bin.join(name);
            if !link.exists() {
                std::os::unix::fs::symlink(bin.join(format!("{name}-fake")), link).unwrap();
            }
            let mut c = Command::new("/bin/sh");
            c.arg(crate::workspace_root().join("installer/install.sh"))
                .env_clear()
                .env("PATH", &bin)
                .env("HOME", self.dir.path().join("home"))
                .env("SILICONCRAFT_BIN_DIR", self.dir.path().join("bin"))
                .env("FAKE_RELEASE", self.dir.path().join("release"))
                .env("FAKE_LOG", self.dir.path().join("log"))
                .env("FAKE_LATEST", self.dir.path().join("latest"))
                .stdin(std::process::Stdio::null());
            if let Some(v) = version {
                c.env("SILICONCRAFT_VERSION", v);
            }
            if net_error {
                c.env("FAKE_NET_ERROR", "1");
            }
            c.output().unwrap()
        }

        fn install(&self) -> Output {
            self.run(Tool::Curl, Some("v9.9.9"), false)
        }

        /// The marker printed by the installed program.
        fn installed(&self) -> String {
            let out = Command::new(self.dir.path().join("bin/siliconcraft"))
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        }

        fn is_installed(&self) -> bool {
            self.dir.path().join("bin/siliconcraft").exists()
        }
    }

    fn make_executable(p: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn checksum(p: &Path) -> String {
        let out = Command::new("sha256sum")
            .arg(p)
            .output()
            .or_else(|_| Command::new("shasum").args(["-a", "256"]).arg(p).output())
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned()
    }

    fn text(out: &Output) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    fn old_url() -> String {
        format!("{BASE}sc-cli-{TARGET}.tar.xz")
    }

    #[test]
    fn a_release_with_the_old_archive_name_installs() {
        for tool in [Tool::Curl, Tool::Wget] {
            let f = Fixture::new(&[("sc-cli", "from-old")]);
            let out = f.run(tool, Some("v9.9.9"), false);
            assert!(out.status.success(), "{}", text(&out));
            assert_eq!(f.installed(), "from-old");
            assert!(f.log().contains(&old_url()), "{:?}", f.log());
            assert!(
                !text(&out).contains("404"),
                "a missing file that the old name answers is not worth a word: {}",
                text(&out)
            );
        }
    }

    #[test]
    fn a_release_with_the_new_archive_name_installs() {
        for tool in [Tool::Curl, Tool::Wget] {
            let f = Fixture::new(&[("siliconcraft", "from-new")]);
            let out = f.run(tool, Some("v9.9.9"), false);
            assert!(out.status.success(), "{}", text(&out));
            assert_eq!(f.installed(), "from-new");
            let log = f.log();
            assert!(
                !log.iter().any(|u| u.contains("sc-cli")),
                "the old name is not asked for when the new one is offered: {log:?}"
            );
        }
    }

    #[test]
    fn a_release_with_both_names_installs_the_new_archive() {
        let f = Fixture::new(&[("sc-cli", "from-old"), ("siliconcraft", "from-new")]);
        let out = f.install();
        assert!(out.status.success(), "{}", text(&out));
        assert_eq!(f.installed(), "from-new");
    }

    #[test]
    fn a_release_with_neither_name_is_an_error_that_names_both() {
        for tool in [Tool::Curl, Tool::Wget] {
            let f = Fixture::new(&[("other", "from-other")]);
            let out = f.run(tool, Some("v9.9.9"), false);
            assert!(!out.status.success());
            let msg = text(&out);
            assert!(
                msg.contains(&format!("siliconcraft-{TARGET}.tar.xz"))
                    && msg.contains(&format!("sc-cli-{TARGET}.tar.xz"))
                    && msg.contains("v9.9.9"),
                "{msg}"
            );
            assert!(!f.is_installed());
        }
    }

    #[test]
    fn a_network_error_is_not_a_missing_file_and_says_what_failed() {
        for (tool, cause) in [
            (Tool::Curl, "Could not resolve host"),
            (Tool::Wget, "unable to resolve host"),
        ] {
            let f = Fixture::new(&[("sc-cli", "from-old"), ("siliconcraft", "from-new")]);
            let out = f.run(tool, Some("v9.9.9"), true);
            assert!(!out.status.success());
            let msg = text(&out);
            assert!(msg.contains(cause), "the cause of the tool is shown: {msg}");
            assert!(
                !f.log().contains(&old_url()),
                "no other name after a network error: {:?}",
                f.log()
            );
            assert!(!f.is_installed());
        }
    }

    #[test]
    fn a_damaged_archive_of_the_new_name_is_not_replaced_by_the_old_one() {
        let f = Fixture::new(&[("sc-cli", "from-old"), ("siliconcraft", "from-new")]);
        let sum = f
            .dir
            .path()
            .join(format!("release/siliconcraft-{TARGET}.tar.xz.sha256"));
        std::fs::write(&sum, format!("{}  x\n", "0".repeat(64))).unwrap();
        let out = f.install();
        assert!(!out.status.success());
        assert!(text(&out).contains("checksum"), "{}", text(&out));
        assert!(!f.is_installed());
    }

    #[test]
    fn the_latest_release_is_the_one_its_redirect_names() {
        for tool in [Tool::Curl, Tool::Wget] {
            let f = Fixture::new(&[("siliconcraft", "from-new")]);
            f.latest("https://github.com/craft-eda/siliconcraft/releases/tag/v9.9.9");
            let out = f.run(tool, None, false);
            assert!(out.status.success(), "{}", text(&out));
            assert_eq!(f.installed(), "from-new");
            assert!(f.log().contains(&LATEST.to_owned()), "{:?}", f.log());
        }
    }

    #[test]
    fn a_latest_redirect_that_names_no_release_is_an_error_and_installs_nothing() {
        for tool in [Tool::Curl, Tool::Wget] {
            let f = Fixture::new(&[("siliconcraft", "from-new")]);
            f.latest("https://github.com/craft-eda/siliconcraft/releases");
            let out = f.run(tool, None, false);
            assert!(!out.status.success());
            let msg = text(&out);
            assert!(
                msg.contains("no full release") && msg.contains("SILICONCRAFT_VERSION"),
                "{msg}"
            );
            assert!(!f.is_installed());
            assert!(
                !f.log().iter().any(|u| u.contains("/download/")),
                "{:?}",
                f.log()
            );
        }
    }
}
