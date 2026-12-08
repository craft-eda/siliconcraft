//! The example kit of the user guide: `cargo xtask example-kit build|pin|smoke`.
//!
//! The kit is the folder `siliconcraft-example-kit/` that a user downloads as the release asset
//! `siliconcraft-example-kit.tar.xz`: the sky130 HD files, the RTL of an open design, the
//! constraints and the Tcl flow scripts of the guide. It holds:
//!
//! - every file of `example-kit/` in the repository (the scripts, the README, our own designs and
//!   constraints) but `sources.toml` and `pins.toml`, copied as they are;
//! - every file that `example-kit/pins.toml` names, fetched from its pinned source and checked
//!   against its SHA-256;
//! - the generated files: `sky130hd/cell_lefs.tcl` (the cell LEF files, for `lib.build`),
//!   `<design folder>/files.tcl` (the sources in file list order, the headers, the include
//!   folders and the macro definitions of the design), `LICENSES/Apache-2.0.txt` (the licence
//!   text of the repository), `SOURCES.toml` (every fetched file with its source, commit, licence,
//!   URL and SHA-256) and the empty folder `out/` that the scripts write to.
//!
//! `example-kit/sources.toml` names the sources (repository, commit, licence, an optional release
//! archive with its published SHA-256) and the design (a variant of a benchmark package);
//! `example-kit/pins.toml` lists the files, written by `cargo xtask example-kit pin` from the
//! development copies of the sources. A file comes from the first of: the folder that the
//! environment variable of its source names (`SC_SKY130_HD`, `SC_PULP_BENCH`), the output of
//! `nix build .#<attribute>` when `nix` is on the path, or a download with `curl` into
//! `target/example-kit-cache/` (the release job, which has no Nix): the release archive of the
//! source, checked and unpacked, or else each file from
//! `https://raw.githubusercontent.com/<repository>/<commit>/<path>`. Every way checks the SHA-256
//! of every file, so the kit is the same whichever way built it.
//!
//! `--archive FILE` packs the kit as a `.tar.xz` with sorted names, time 0 and owner 0, so the
//! same inputs give the same archive. `smoke` runs the first try of the README with the
//! `siliconcraft` of a release archive and an empty environment but `PATH`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::cmd;

/// The folder of the kit files in the repository.
pub const KIT_DIR: &str = "example-kit";
/// The name of the kit folder and of the archive.
pub const NAME: &str = "siliconcraft-example-kit";
/// The table of the sources, below [`KIT_DIR`].
const SOURCES: &str = "sources.toml";
/// The table of the pinned files, below [`KIT_DIR`].
const PINS: &str = "pins.toml";
/// The files of [`KIT_DIR`] that are not copied into the kit.
const NOT_COPIED: &[&str] = &[SOURCES, PINS];

/// The steps of `example-kit`.
#[derive(clap::Subcommand)]
pub enum Action {
    /// Assemble the kit from the pinned sources.
    Build {
        /// The kit folder to write (default `target/example-kit/siliconcraft-example-kit`). It
        /// must not exist or be empty.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Also pack the kit as this `.tar.xz` file.
        #[arg(long)]
        archive: Option<PathBuf>,
    },
    /// Write `example-kit/pins.toml` from the development copies of the sources.
    Pin,
    /// Run the first try of the kit (`counter.tcl`) with the `siliconcraft` of a release
    /// archive, with an empty environment but `PATH` (the release smoke job).
    Smoke {
        /// The release archive of `siliconcraft` (`.tar.xz`).
        archive: PathBuf,
        /// The kit archive; without it the kit is built.
        #[arg(long)]
        kit: Option<PathBuf>,
    },
}

/// The knob that the scripts of the kit need on the command line: the buffers of the clock
/// trees (a flow script cannot set a knob).
pub const CTS_CELLS: &str =
    r#"cts.cells=["sky130_fd_sc_hd__clkbuf_4","sky130_fd_sc_hd__clkbuf_8"]"#;

/// The line of the first try, as the README of the kit and `counter.tcl` give it.
#[must_use]
pub fn first_try() -> String {
    format!("siliconcraft run counter.tcl --set '{CTS_CELLS}'")
}

/// The lines of the output of the first try that the smoke test requires.
const SMOKE_EXPECT: &[&str] = &["✓ route.detailed", "✓ reports.def"];

/// Unpacks the release archive and the kit (or builds the kit) and runs the first try.
fn smoke(root: &Path, archive: &Path, kit: Option<&Path>) -> Result<()> {
    let work = tempfile::tempdir()?;
    let bin = work.path().join("archive");
    std::fs::create_dir(&bin)?;
    let bin = crate::release::unpack(archive, &bin)?;
    let kit_dir = if let Some(k) = kit {
        let status = std::process::Command::new("tar")
            .arg("-xf")
            .arg(k)
            .arg("-C")
            .arg(work.path())
            .status()
            .context("cannot start tar")?;
        if !status.success() {
            bail!("cannot unpack {}", k.display());
        }
        work.path().join(NAME)
    } else {
        let d = work.path().join(NAME);
        build(root, &d)?;
        d
    };
    let out = std::process::Command::new("env")
        .arg("-i")
        .arg(format!("PATH={}:/usr/bin:/bin", bin.display()))
        .args([
            "siliconcraft",
            "run",
            "counter.tcl",
            "--color",
            "never",
            "--set",
            CTS_CELLS,
        ])
        .current_dir(&kit_dir)
        .stdin(std::process::Stdio::null())
        .output()
        .context("cannot start env")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("the first try failed with {}:\n{text}", out.status);
    }
    for want in SMOKE_EXPECT {
        if !text.contains(want) {
            bail!("the output does not name `{want}`:\n{text}");
        }
    }
    if !kit_dir.join("out/counter.def").is_file() {
        bail!("the first try wrote no out/counter.def:\n{text}");
    }
    eprintln!("ok: the first try of the kit routes the counter with the release siliconcraft");
    Ok(())
}

/// Runs one step of `example-kit`.
///
/// # Errors
/// A source cannot be read or fetched, a checksum differs, or a file cannot be written.
pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::Build { out, archive } => {
            let dir = out
                .clone()
                .unwrap_or_else(|| root.join("target/example-kit").join(NAME));
            if dir.exists() && std::fs::read_dir(&dir)?.next().is_some() {
                if out.is_some() {
                    bail!("{} is not empty", dir.display());
                }
                std::fs::remove_dir_all(&dir)?;
            }
            build(root, &dir)?;
            if let Some(a) = archive {
                pack(&dir, a)?;
                eprintln!("example-kit: wrote {}", a.display());
            }
            eprintln!("example-kit: built {}", dir.display());
            Ok(())
        }
        Action::Pin => pin(root),
        Action::Smoke { archive, kit } => smoke(root, archive, kit.as_deref()),
    }
}

/// `example-kit/sources.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sources {
    /// The sources by name.
    pub source: BTreeMap<String, Source>,
    /// The non-trivial design of the kit.
    pub design: DesignPin,
}

/// One pinned source.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// The GitHub repository, `owner/name`.
    pub repository: String,
    /// The full commit.
    pub commit: String,
    /// The SPDX licence of the files taken from it.
    pub licence: String,
    /// The environment variable that names the development copy.
    pub env: String,
    /// The flake attribute that builds the development copy.
    pub nix: String,
    /// The Nix file that pins the same commit, relative to the repository root.
    pub nix_file: String,
    /// The text of the pin in that file: the commit or the release version.
    pub nix_pin: String,
    /// Where a file of the repository lies in the development copy and in the kit.
    pub layout: Layout,
    /// The folder of the files in the kit, ending in `/`, or empty.
    pub kit_prefix: String,
    /// A release archive (`.tar.gz`) that holds the files, with one top folder, downloaded
    /// instead of the single files of the repository; none: the files of the repository.
    #[serde(default)]
    pub archive: Option<Archive>,
}

/// A release archive of a source.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    /// The URL of the archive.
    pub url: String,
    /// The SHA-256 of the archive, as the release publishes it.
    pub sha256: String,
}

/// How the paths of a source map to its development copy and to the kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    /// The copy holds the repository tree; the kit path is the repository path.
    Tree,
    /// The copy holds the files of the folder `cells/` (any depth) in `cells/` and every other
    /// file at its top, by file name (the output of `nix/sky130.nix`).
    FlatCells,
}

impl Layout {
    /// The path of `path` (a repository path) in the development copy and below the prefix of
    /// the kit.
    #[must_use]
    pub fn local(self, path: &str) -> String {
        match self {
            Layout::Tree => path.to_owned(),
            Layout::FlatCells => {
                let name = path.rsplit('/').next().unwrap_or(path);
                if path.starts_with("cells/") {
                    format!("cells/{name}")
                } else {
                    name.to_owned()
                }
            }
        }
    }
}

/// The design of the kit: a variant of a benchmark package.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesignPin {
    /// The source that holds it.
    pub source: String,
    /// The kind of package, which says where its file lists are.
    pub package: Package,
    /// The variant id, `<design>.<variant>`.
    pub variant: String,
    /// The folder of the design in the kit, which gets its `files.tcl`.
    pub folder: String,
    /// The SPDX licence of the design files.
    pub licence: String,
}

/// The benchmark packages the design can come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Package {
    /// The rtl-bench package: `MANIFEST.toml` and `designs/<design>/`.
    RtlBench,
    /// The PULP benchmark suite: `<design>/variants/<variant>/filelist.f`.
    PulpBench,
}

/// `example-kit/pins.toml`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Pins {
    /// The include folders of the design, paths of its source, in order.
    #[serde(default)]
    pub include_dirs: Vec<String>,
    /// The macro definitions of the design, `NAME` or `NAME=VALUE`, in order.
    #[serde(default)]
    pub defines: Vec<String>,
    /// The files, in order.
    pub file: Vec<Pin>,
}

/// One pinned file.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    /// The source.
    pub source: String,
    /// The path in the repository of the source.
    pub path: String,
    /// The SHA-256 of the file, 64 lower-case hex digits.
    pub sha256: String,
    /// The list of `files.tcl` the file is in: `sources` or `headers`; none for another file.
    #[serde(default)]
    pub list: Option<String>,
}

impl Sources {
    /// The kit path of a pinned file.
    ///
    /// # Errors
    /// The source is not in the table.
    pub fn kit_path(&self, p: &Pin) -> Result<String> {
        let s = self
            .source
            .get(&p.source)
            .with_context(|| format!("{}: unknown source {}", p.path, p.source))?;
        Ok(format!("{}{}", s.kit_prefix, s.layout.local(&p.path)))
    }
}

/// Reads `example-kit/sources.toml`.
///
/// # Errors
/// The file cannot be read or parsed.
pub fn read_sources(root: &Path) -> Result<Sources> {
    let p = root.join(KIT_DIR).join(SOURCES);
    let text =
        std::fs::read_to_string(&p).with_context(|| format!("cannot read {}", p.display()))?;
    toml::from_str(&text).with_context(|| format!("cannot parse {}", p.display()))
}

/// Reads `example-kit/pins.toml`.
///
/// # Errors
/// The file cannot be read or parsed.
pub fn read_pins(root: &Path) -> Result<Pins> {
    let p = root.join(KIT_DIR).join(PINS);
    let text =
        std::fs::read_to_string(&p).with_context(|| format!("cannot read {}", p.display()))?;
    toml::from_str(&text).with_context(|| format!("cannot parse {}", p.display()))
}

/// The SHA-256 of `bytes` as 64 lower-case hex digits.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut acc, b| {
            let _ = write!(acc, "{b:02x}");
            acc
        })
}

/// Checks that a kit path is a plain relative path.
fn plain(path: &str) -> Result<()> {
    let p = Path::new(path);
    if path.is_empty()
        || !p
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        bail!("`{path}` is not a plain relative path");
    }
    Ok(())
}

/// The development copy of a source: the folder of its variable, else the output of `nix
/// build .#<attribute>` when `nix` is on the path; `None` otherwise.
fn dev_copy(root: &Path, s: &Source) -> Option<PathBuf> {
    if let Some(d) = std::env::var_os(&s.env) {
        return Some(PathBuf::from(d));
    }
    if !cmd::exists("nix") {
        return None;
    }
    let flake = format!("{}#{}", root.display(), s.nix);
    match cmd::output(
        "nix",
        &["build", "--no-link", "--print-out-paths", flake.as_str()],
    ) {
        Ok(out) => Some(PathBuf::from(out.trim())),
        Err(e) => {
            eprintln!(
                "example-kit: no development copy of {} ({e:#})",
                s.repository
            );
            None
        }
    }
}

/// The URL of a file of a source: the file of the repository at the commit, or the path in the
/// release archive after a `#`.
#[must_use]
pub fn url(s: &Source, path: &str) -> String {
    match &s.archive {
        Some(a) => format!("{}#{path}", a.url),
        None => format!(
            "https://raw.githubusercontent.com/{}/{}/{path}",
            s.repository, s.commit
        ),
    }
}

/// Downloads the release archive of a source into `cache` (once), checks its digest and unpacks
/// it into `cache/tree` without its top folder; returns that folder.
fn download_archive(a: &Archive, cache: &Path) -> Result<PathBuf> {
    let tree = cache.join("tree");
    let done = cache.join(".unpacked");
    if done.is_file() {
        return Ok(tree);
    }
    std::fs::create_dir_all(cache)?;
    let file = cache.join("archive.tar.gz");
    let file_s = file.to_str().context("the cache path is not UTF-8")?;
    if !std::fs::read(&file).is_ok_and(|b| sha256_hex(&b) == a.sha256) {
        eprintln!("example-kit: downloading {}", a.url);
        cmd::run(
            "curl",
            &[
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--retry",
                "3",
                "--output",
                file_s,
                a.url.as_str(),
            ],
        )?;
    }
    let got = sha256_hex(&std::fs::read(&file)?);
    if got != a.sha256 {
        std::fs::remove_file(&file)?;
        bail!("{}: SHA-256 {got}, pinned {}", a.url, a.sha256);
    }
    if tree.exists() {
        std::fs::remove_dir_all(&tree)?;
    }
    std::fs::create_dir_all(&tree)?;
    let tree_s = tree.to_str().context("the cache path is not UTF-8")?;
    cmd::run(
        "tar",
        &["-xzf", file_s, "-C", tree_s, "--strip-components=1"],
    )?;
    std::fs::write(&done, "")?;
    Ok(tree)
}

/// Downloads the files of `pins` (all of `source`) into `cache` with one `curl` run, skipping
/// those already there with the right digest.
fn download(s: &Source, pins: &[&Pin], cache: &Path) -> Result<()> {
    let mut config = String::new();
    let mut count = 0;
    for p in pins {
        plain(&p.path)?;
        let file = cache.join(&p.path);
        if std::fs::read(&file).is_ok_and(|b| sha256_hex(&b) == p.sha256) {
            continue;
        }
        let _ = writeln!(config, "url = \"{}\"", url(s, &p.path));
        let _ = writeln!(config, "output = \"{}\"", file.display());
        count += 1;
    }
    if count == 0 {
        return Ok(());
    }
    std::fs::create_dir_all(cache)?;
    let list = cache.join(".curl-config");
    std::fs::write(&list, config)?;
    eprintln!("example-kit: downloading {count} files of {}", s.repository);
    let list_s = list.to_str().context("the cache path is not UTF-8")?;
    cmd::run(
        "curl",
        &[
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--retry",
            "3",
            "--create-dirs",
            "--parallel",
            "--parallel-max",
            "16",
            "--config",
            list_s,
        ],
    )?;
    std::fs::remove_file(&list)?;
    Ok(())
}

/// Copies `from` to `to` (parents made) after checking its digest.
fn take(from: &Path, to: &Path, sha256: &str) -> Result<()> {
    let bytes = std::fs::read(from).with_context(|| format!("cannot read {}", from.display()))?;
    let got = sha256_hex(&bytes);
    if got != sha256 {
        bail!(
            "{}: SHA-256 {got}, pinned {sha256}; run `cargo xtask example-kit pin` if the \
             source pin changed",
            from.display()
        );
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(to, bytes)?;
    Ok(())
}

/// The relative paths of the files below `dir`, sorted.
fn walk(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for e in std::fs::read_dir(dir.join(&rel))? {
            let e = e?;
            let r = rel.join(e.file_name());
            let t = e.file_type()?;
            if t.is_dir() {
                stack.push(r);
            } else if t.is_file() {
                out.push(r.to_str().context("a kit path is not UTF-8")?.to_owned());
            } else {
                bail!("{} is not a plain file", dir.join(&r).display());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// A Tcl list of words, one per line.
fn tcl_list(name: &str, items: &[String]) -> String {
    let mut s = format!("set {name} {{\n");
    for i in items {
        let _ = writeln!(s, "    {i}");
    }
    s.push_str("}\n");
    s
}

/// The generated files of the kit, by kit path.
///
/// # Errors
/// A pinned path is not plain, or a source is unknown.
pub fn generated(sources: &Sources, pins: &Pins) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let mut lefs = Vec::new();
    let mut lists: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut table = String::from(
        "# Every file of the kit that comes from another project: its source, the commit, the\n\
         # licence of the source, where it was downloaded from and its SHA-256.\n",
    );
    for p in &pins.file {
        let kit = sources.kit_path(p)?;
        plain(&kit)?;
        let s = &sources.source[&p.source];
        let licence = if p.source == sources.design.source {
            &sources.design.licence
        } else {
            &s.licence
        };
        if s.layout == Layout::FlatCells && p.path.starts_with("cells/") {
            lefs.push(kit.clone());
        }
        match p.list.as_deref() {
            Some(l @ ("sources" | "headers")) => lists.entry(l).or_default().push(kit.clone()),
            Some(l) => bail!("{}: unknown list {l}", p.path),
            None => {}
        }
        let _ = write!(
            table,
            "\n[[file]]\npath = \"{kit}\"\nsource = \"{}\"\ncommit = \"{}\"\nlicence = \"{}\"\nurl = \"{}\"\nsha256 = \"{}\"\n",
            s.repository,
            s.commit,
            licence,
            url(s, &p.path),
            p.sha256
        );
    }
    out.insert(
        "sky130hd/cell_lefs.tcl".to_owned(),
        format!(
            "# The cell LEF files of the sky130 HD library, for lib.build.\n{}",
            tcl_list("cell_lefs", &lefs)
        ),
    );
    let design = &sources.design;
    plain(&design.folder)?;
    let prefix = &sources
        .source
        .get(&design.source)
        .with_context(|| format!("unknown design source {}", design.source))?
        .kit_prefix;
    let include_dirs: Vec<String> = pins
        .include_dirs
        .iter()
        .map(|d| format!("{prefix}{d}"))
        .collect();
    for d in &include_dirs {
        plain(d)?;
    }
    out.insert(
        format!("{}/files.tcl", design.folder),
        format!(
            "# The file list of {}: the sources in order, the headers, the include folders and the\n\
             # macro definitions.\n{}{}{}{}",
            design.variant,
            tcl_list(
                "sources",
                lists.get("sources").map_or(&[][..], Vec::as_slice)
            ),
            tcl_list(
                "headers",
                lists.get("headers").map_or(&[][..], Vec::as_slice)
            ),
            tcl_list("include_dirs", &include_dirs),
            tcl_list("defines", &pins.defines),
        ),
    );
    out.insert("SOURCES.toml".to_owned(), table);
    Ok(out)
}

/// Builds the kit into `dir`.
///
/// # Errors
/// A source cannot be read or fetched, a digest differs, or a file cannot be written.
pub fn build(root: &Path, dir: &Path) -> Result<()> {
    let sources = read_sources(root)?;
    let pins = read_pins(root)?;
    let mut copies = BTreeMap::new();
    for (name, s) in &sources.source {
        let copy = if let Some(d) = dev_copy(root, s) {
            (d, s.layout)
        } else {
            let cache = root
                .join("target/example-kit-cache")
                .join(format!("{name}-{}", s.commit));
            if let Some(a) = &s.archive {
                (download_archive(a, &cache)?, Layout::Tree)
            } else {
                let mine: Vec<&Pin> = pins.file.iter().filter(|p| &p.source == name).collect();
                download(s, &mine, &cache)?;
                (cache, Layout::Tree)
            }
        };
        copies.insert(name.clone(), copy);
    }
    assemble(root, dir, &sources, &pins, &copies)
}

/// Writes the kit into `dir` from the copies of the sources (folder and layout by source name),
/// the files of [`KIT_DIR`] below `root` and the generated files.
///
/// # Errors
/// A copy is missing, a digest differs, or a file cannot be written.
pub fn assemble(
    root: &Path,
    dir: &Path,
    sources: &Sources,
    pins: &Pins,
    copies: &BTreeMap<String, (PathBuf, Layout)>,
) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for p in &pins.file {
        plain(&p.path)?;
        let (base, layout) = copies
            .get(&p.source)
            .with_context(|| format!("no copy of the source {}", p.source))?;
        take(
            &base.join(layout.local(&p.path)),
            &dir.join(sources.kit_path(p)?),
            &p.sha256,
        )?;
    }
    let own = root.join(KIT_DIR);
    for rel in walk(&own)? {
        if NOT_COPIED.contains(&rel.as_str()) {
            continue;
        }
        let to = dir.join(&rel);
        if to.exists() {
            bail!("{rel} of {KIT_DIR} is also a pinned file");
        }
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::copy(own.join(&rel), &to)?;
    }
    for (rel, text) in generated(sources, pins)? {
        let to = dir.join(&rel);
        if to.exists() {
            bail!("the generated file {rel} is also a file of the kit");
        }
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(to, text)?;
    }
    // The writers do not make the folder of their output, and a script cannot, so the kit has
    // the folder `out/` that its scripts write to.
    std::fs::create_dir_all(dir.join("out"))?;
    let licences = dir.join("LICENSES");
    std::fs::create_dir_all(&licences)?;
    std::fs::copy(root.join("LICENSE"), licences.join("Apache-2.0.txt"))?;
    Ok(())
}

/// Packs `dir` as `archive` (`.tar.xz`), the same bytes for the same files.
fn pack(dir: &Path, archive: &Path) -> Result<()> {
    let parent = dir.parent().context("the kit folder has no parent")?;
    let name = dir.file_name().context("the kit folder has no name")?;
    if name != NAME {
        bail!("the kit folder must be named {NAME}");
    }
    let archive = std::path::absolute(archive)?;
    let parent_s = parent.to_str().context("the kit path is not UTF-8")?;
    let archive_s = archive.to_str().context("the archive path is not UTF-8")?;
    cmd::run_with(
        "tar",
        &[
            "--sort=name",
            "--mtime=@0",
            "--owner=0",
            "--group=0",
            "--numeric-owner",
            "--mode=go-w,u+rw,a+rX",
            "-cJf",
            archive_s,
            "-C",
            parent_s,
            NAME,
        ],
        None,
        &[("XZ_OPT", "-9")],
    )
}

/// The licence files that `designs/<design>/design.toml` names.
#[derive(Debug, Deserialize)]
struct DesignToml {
    source: DesignSource,
}

#[derive(Debug, Deserialize)]
struct DesignSource {
    #[serde(default)]
    licence_files: Vec<String>,
    #[serde(default)]
    dependency: Vec<DesignSource>,
}

/// The extensions of the files of an include folder that the pin takes as headers.
const HEADER_EXTENSIONS: &[&str] = &["svh", "vh", "sv", "v", "h", "inc", "vi"];

/// The files, include folders and macro definitions of the design, as paths of its source.
#[derive(Debug, PartialEq)]
pub struct DesignFiles {
    /// The files: the sources of the file list in order, the headers of the include folders by
    /// name, then the licence files and records; with the list of `files.tcl` each is in.
    pub files: Vec<(String, Option<&'static str>)>,
    /// The include folders.
    pub include_dirs: Vec<String>,
    /// The macro definitions, `NAME` or `NAME=VALUE`.
    pub defines: Vec<String>,
}

impl DesignFiles {
    fn push(&mut self, path: String, list: Option<&'static str>) {
        if !self.files.iter().any(|(q, _)| *q == path) {
            self.files.push((path, list));
        }
    }

    /// Adds the files of the include folders that may be headers, by name, after the sources.
    fn headers(&mut self, copy: &Path) -> Result<()> {
        for inc in self.include_dirs.clone() {
            let mut names: Vec<String> = std::fs::read_dir(copy.join(&inc))
                .with_context(|| format!("cannot read the include folder {inc}"))?
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .filter(|n| {
                    n.rsplit_once('.')
                        .is_some_and(|(_, x)| HEADER_EXTENSIONS.contains(&x))
                })
                .collect();
            names.sort();
            for n in names {
                self.push(format!("{inc}/{n}"), Some("headers"));
            }
        }
        Ok(())
    }
}

/// The design files of `variant` of the package of kind `package` in `copy`.
///
/// # Errors
/// A manifest or file list cannot be read, or the variant is missing.
pub fn design_files(copy: &Path, package: Package, variant: &str) -> Result<DesignFiles> {
    match package {
        Package::RtlBench => rtl_bench_files(copy, variant),
        Package::PulpBench => pulp_bench_files(copy, variant),
    }
}

/// The variant record of rtl-bench's `MANIFEST.toml` that the pin reads.
#[derive(Debug, Deserialize)]
struct RtlVariant {
    id: String,
    design: String,
    synthesis_files: String,
    #[serde(default)]
    include_dirs: Vec<String>,
    #[serde(default)]
    defines: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct RtlManifest {
    variant: Vec<RtlVariant>,
}

/// An rtl-bench variant: its synthesis file list, include folders and defines, then its
/// `design.toml` and the licence files it names.
fn rtl_bench_files(copy: &Path, variant: &str) -> Result<DesignFiles> {
    let text = std::fs::read_to_string(copy.join("MANIFEST.toml"))?;
    let m: RtlManifest = toml::from_str(&text).context("cannot parse MANIFEST.toml")?;
    let v = m
        .variant
        .into_iter()
        .find(|v| v.id == variant)
        .with_context(|| format!("no variant {variant} in MANIFEST.toml"))?;
    let base = format!("designs/{}", v.design);
    let mut out = DesignFiles {
        files: Vec::new(),
        include_dirs: v.include_dirs.clone(),
        defines: v
            .defines
            .iter()
            .map(|(k, x)| {
                if x.is_empty() {
                    k.clone()
                } else {
                    format!("{k}={x}")
                }
            })
            .collect(),
    };
    let list = std::fs::read_to_string(copy.join(&v.synthesis_files))?;
    for l in list.lines().map(str::trim) {
        if l.is_empty() || l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        if l.starts_with('+') || l.starts_with('-') {
            bail!("{}: option `{l}` in the file list", v.synthesis_files);
        }
        out.push(format!("{base}/{l}"), Some("sources"));
    }
    out.headers(copy)?;
    let design_toml = format!("{base}/design.toml");
    let d: DesignToml = toml::from_str(&std::fs::read_to_string(copy.join(&design_toml))?)
        .with_context(|| format!("cannot parse {design_toml}"))?;
    out.push(design_toml, None);
    let mut licences: Vec<&String> = d.source.licence_files.iter().collect();
    for dep in &d.source.dependency {
        licences.extend(&dep.licence_files);
    }
    for l in licences {
        out.push(format!("{base}/{l}"), None);
    }
    Ok(out)
}

/// `path` joined to `dir` with `.` and `..` taken out, or an error when it leaves the root.
fn join_lexical(dir: &str, path: &str) -> Result<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for s in path.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                parts
                    .pop()
                    .with_context(|| format!("{path} leaves the package"))?;
            }
            s => parts.push(s),
        }
    }
    Ok(parts.join("/"))
}

/// The licence notices of the PULP package: what it says about the licences of its designs and
/// the two licence texts it names.
const PULP_LICENCES: &[&str] = &["LICENSE", "LICENSE.Apache-2.0", "LICENSE.SHL-0.51"];

/// A variant `<design>.<variant>` of the PULP package: the sources, `+incdir+` folders and
/// `+define+` macros of `<design>/variants/<variant>/filelist.f`, then the licence notices of
/// the package and the `LICENSE` of the design's upstream tree (`<design>/main/`).
fn pulp_bench_files(copy: &Path, variant: &str) -> Result<DesignFiles> {
    let (design, var) = variant
        .split_once('.')
        .with_context(|| format!("{variant} is not <design>.<variant>"))?;
    let dir = format!("{design}/variants/{var}");
    let list_path = format!("{dir}/filelist.f");
    let list = std::fs::read_to_string(copy.join(&list_path))
        .with_context(|| format!("cannot read {list_path}"))?;
    let mut out = DesignFiles {
        files: Vec::new(),
        include_dirs: Vec::new(),
        defines: Vec::new(),
    };
    for l in list.lines().map(str::trim) {
        if l.is_empty() || l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        if let Some(i) = l.strip_prefix("+incdir+") {
            out.include_dirs.push(join_lexical(&dir, i)?);
        } else if let Some(d) = l.strip_prefix("+define+") {
            out.defines.push(d.to_owned());
        } else if l.starts_with('+') || l.starts_with('-') {
            bail!("{list_path}: option `{l}` in the file list");
        } else {
            out.push(join_lexical(&dir, l)?, Some("sources"));
        }
    }
    out.headers(copy)?;
    for l in PULP_LICENCES {
        out.push((*l).to_owned(), None);
    }
    out.push(format!("{design}/main/LICENSE"), None);
    Ok(out)
}

/// The sky130 files of the kit: the Liberty files of the three corners, the technology LEF and
/// the cell LEF files, as repository paths.
fn sky130_files(copy: &Path) -> Result<Vec<String>> {
    let mut out: Vec<String> = [
        "timing/sky130_fd_sc_hd__tt_025C_1v80.lib",
        "timing/sky130_fd_sc_hd__ss_100C_1v60.lib",
        "timing/sky130_fd_sc_hd__ff_n40C_1v95.lib",
        "tech/sky130_fd_sc_hd__nom.tlef",
    ]
    .map(str::to_owned)
    .to_vec();
    let mut cells: Vec<String> = std::fs::read_dir(copy.join("cells"))?
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|n| Path::new(n).extension().is_some_and(|x| x == "lef"))
        .collect();
    cells.sort();
    for c in cells {
        let cell = c
            .strip_prefix("sky130_fd_sc_hd__")
            .and_then(|r| r.strip_suffix(".lef"))
            .with_context(|| format!("unexpected cell LEF name {c}"))?;
        out.push(format!("cells/{}/{c}", cell_folder(cell)));
    }
    Ok(out)
}

/// The folder of a cell in the sky130 repository: the cell name without its drive suffix
/// (`_<digits>`), so `a2111o_1` is in `a2111o` and `macro_sparecell` in `macro_sparecell`.
#[must_use]
pub fn cell_folder(cell: &str) -> &str {
    match cell.rsplit_once('_') {
        Some((f, d)) if !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()) => f,
        _ => cell,
    }
}

/// The text of `pins.toml`: one inline table per file.
#[must_use]
pub fn pins_text(pins: &Pins) -> String {
    let mut s = String::from(
        "# The files of the example kit, written by `cargo xtask example-kit pin`; do not edit.\n\
         # Each file is fetched from its source of sources.toml and checked against its SHA-256.\n",
    );
    for (key, items) in [
        ("include_dirs", &pins.include_dirs),
        ("defines", &pins.defines),
    ] {
        let _ = writeln!(s, "{key} = [");
        for i in items {
            let _ = writeln!(s, "  \"{i}\",");
        }
        s.push_str("]\n");
    }
    s.push_str("file = [\n");
    for p in &pins.file {
        let list = p
            .list
            .as_ref()
            .map_or(String::new(), |l| format!(", list = \"{l}\""));
        let _ = writeln!(
            s,
            "  {{ source = \"{}\", path = \"{}\", sha256 = \"{}\"{list} }},",
            p.source, p.path, p.sha256
        );
    }
    s.push_str("]\n");
    s
}

/// Writes `example-kit/pins.toml` from the development copies.
fn pin(root: &Path) -> Result<()> {
    let sources = read_sources(root)?;
    let mut pins = Pins {
        include_dirs: Vec::new(),
        defines: Vec::new(),
        file: Vec::new(),
    };
    for (name, s) in &sources.source {
        let copy = dev_copy(root, s).with_context(|| {
            format!(
                "no development copy of {name}: set {} or install nix",
                s.env
            )
        })?;
        let files: Vec<(String, Option<&'static str>)> = if *name == sources.design.source {
            let d = design_files(&copy, sources.design.package, &sources.design.variant)?;
            pins.include_dirs = d.include_dirs;
            pins.defines = d.defines;
            d.files
        } else {
            sky130_files(&copy)?
                .into_iter()
                .map(|p| (p, None))
                .collect()
        };
        for (path, list) in files {
            if path.contains(['"', '\\']) || path.chars().any(char::is_control) {
                bail!("{name}: the path {path:?} cannot be written as a plain TOML string");
            }
            let local = copy.join(s.layout.local(&path));
            let bytes = std::fs::read(&local)
                .with_context(|| format!("cannot read {}", local.display()))?;
            pins.file.push(Pin {
                source: name.clone(),
                path,
                sha256: sha256_hex(&bytes),
                list: list.map(str::to_owned),
            });
        }
    }
    let text = pins_text(&pins);
    let p = root.join(KIT_DIR).join(PINS);
    std::fs::write(&p, text)?;
    eprintln!(
        "example-kit: wrote {} files to {}",
        pins.file.len(),
        p.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests;
