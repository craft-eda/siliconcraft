//! `cargo xtask bench ispd2005`: check the ISPD 2005 inputs and the pinned reference table,
//! and optionally load every benchmark through `io.read_bookshelf`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use sc_api::knob::Knobs as _;
use sc_app::{BuildId, Registry};
use sc_db::Db;
use sc_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use serde::Deserialize;
use serde_json::json;

/// The ISPD 2005 benchmarks.
const NAMES: [&str; 8] = [
    "adaptec1", "adaptec2", "adaptec3", "adaptec4", "bigblue1", "bigblue2", "bigblue3", "bigblue4",
];

/// The pinned reference table, relative to the workspace root.
const REFERENCE: &str = "bench/reference/ispd2005.toml";

#[derive(Subcommand)]
pub enum Suite {
    /// Check the ISPD 2005 benchmarks and the reference table. Finds the benchmarks in
    /// `SC_ISPD2005`, or builds them with nix.
    Ispd2005 {
        /// Also load every benchmark with `io.read_bookshelf` and print counts and time.
        #[arg(long)]
        load: bool,
    },
}

/// Where the reference numbers come from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub citation: String,
    pub doi: String,
    pub table: String,
    pub metric: String,
    pub unit: String,
}

/// The reference value of one benchmark.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub hpwl: f64,
}

/// The pinned reference table.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub source: Source,
    pub benchmark: BTreeMap<String, Entry>,
}

/// Parses and checks a reference table.
fn parse_reference(text: &str) -> Result<Reference> {
    let r: Reference = toml::from_str(text).context("bad reference table")?;
    let s = &r.source;
    for (key, v) in [
        ("citation", &s.citation),
        ("doi", &s.doi),
        ("table", &s.table),
        ("metric", &s.metric),
        ("unit", &s.unit),
    ] {
        if v.trim().is_empty() {
            bail!("reference table: source.{key} is empty");
        }
    }
    for name in NAMES {
        let e = r
            .benchmark
            .get(name)
            .with_context(|| format!("reference table: benchmark {name} is missing"))?;
        if !(e.hpwl.is_finite() && e.hpwl > 0.0) {
            bail!("reference table: {name} hpwl {} is not positive", e.hpwl);
        }
    }
    if let Some(extra) = r.benchmark.keys().find(|k| !NAMES.contains(&k.as_str())) {
        bail!("reference table: unknown benchmark {extra}");
    }
    Ok(r)
}

/// The reference table, or `None` (with a printed note) when the file is missing.
fn load_reference(root: &Path) -> Result<Option<Reference>> {
    let path = root.join(REFERENCE);
    if !path.exists() {
        println!("note: {REFERENCE} does not exist; no reference HPWL to compare with");
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    parse_reference(&text)
        .with_context(|| path.display().to_string())
        .map(Some)
}

/// The files of the benchmark `name` in `dir`: the `.aux` and every file it names.
fn benchmark_files(dir: &Path, name: &str) -> Result<Vec<PathBuf>> {
    let bench = dir.join(name);
    let aux = bench.join(format!("{name}.aux"));
    let text =
        std::fs::read_to_string(&aux).with_context(|| format!("cannot read {}", aux.display()))?;
    let (_, names) = text
        .split_once(':')
        .with_context(|| format!("{}: no `:` in the aux file", aux.display()))?;
    let mut files = vec![aux];
    for f in names.split_whitespace() {
        let p = bench.join(f);
        if !p.is_file() {
            bail!("{name}: {} is missing", p.display());
        }
        files.push(p);
    }
    Ok(files)
}

/// The directory with the benchmarks: `SC_ISPD2005`, or the result of a nix build.
fn find_benchmarks(root: &Path) -> Result<PathBuf> {
    if let Some(d) = std::env::var_os("SC_ISPD2005") {
        return Ok(PathBuf::from(d));
    }
    let out = std::process::Command::new("nix")
        .args(["build", ".#ispd2005", "--no-link", "--print-out-paths"])
        .current_dir(root)
        .output()
        .context("cannot run `nix build .#ispd2005`")?;
    if !out.status.success() {
        bail!(
            "`nix build .#ispd2005` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let path = String::from_utf8_lossy(&out.stdout);
    let line = path.lines().next().context("nix printed no output path")?;
    Ok(PathBuf::from(line.trim()))
}

/// The peak resident set size in KiB from `/proc/self/status`, where available.
fn peak_rss_kib() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = text.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Loads the benchmark `name` through `io.read_bookshelf` and prints its counts and load time.
fn load_one(reg: &Registry, dir: &Path, name: &str) -> Result<()> {
    let tmp = tempfile::tempdir().context("cannot make a temporary directory")?;
    let f = |ext: &str| dir.join(name).join(format!("{name}.{ext}"));
    let params = json!({
        "nodes": f("nodes"), "nets": f("nets"), "pl": f("pl"), "scl": f("scl"),
        "wts": f("wts"), "sclib": tmp.path().join(format!("{name}.sclib")),
    });
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    #[allow(
        clippy::disallowed_methods,
        reason = "the load time is a printed measurement, not a result"
    )]
    let start = Instant::now();
    let out = reg
        .command("io.read_bookshelf")
        .context("io.read_bookshelf is not registered")?
        .run_json(&mut ctx, params)
        .map_err(|d| anyhow::anyhow!("{name}: {}", d.message))?;
    let secs = start.elapsed().as_secs_f64();
    let n = |k: &str| out[k].as_u64().unwrap_or(0);
    println!(
        "{name}: nodes {} terminals {} nets {} pins {} rows {} load {secs:.2} s",
        n("nodes"),
        n("terminals"),
        n("nets"),
        n("pins"),
        n("rows"),
    );
    Ok(())
}

pub fn run(root: &Path, suite: &Suite) -> Result<()> {
    let Suite::Ispd2005 { load } = suite;
    let dir = find_benchmarks(root)?;
    let reference = load_reference(root)?;
    for name in NAMES {
        let files = benchmark_files(&dir, name)?;
        match reference.as_ref().and_then(|r| r.benchmark.get(name)) {
            Some(e) => println!(
                "{name}: {} files present, reference HPWL {}",
                files.len(),
                e.hpwl
            ),
            None => println!("{name}: {} files present", files.len()),
        }
    }
    if let Some(r) = &reference {
        println!(
            "reference: {}, {} ({})",
            r.source.citation, r.source.table, r.source.unit
        );
    }
    if *load {
        let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false))
            .map_err(|d| anyhow::anyhow!("registry: {}", d.message))?;
        for name in NAMES {
            load_one(&reg, &dir, name)?;
        }
        if let Some(kib) = peak_rss_kib() {
            println!("peak resident set size {kib} KiB");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    fn sample() -> String {
        let mut s = String::from(
            "[source]\ncitation = \"c\"\ndoi = \"d\"\ntable = \"t\"\nmetric = \"m\"\nunit = \"u\"\n",
        );
        for n in NAMES {
            let _ = writeln!(s, "[benchmark.{n}]\nhpwl = 1.5");
        }
        s
    }

    #[test]
    fn reference_table_parses() {
        let r = parse_reference(&sample()).unwrap();
        assert_eq!(r.benchmark.len(), 8);
        assert_eq!(r.source.citation, "c");
    }

    #[test]
    fn reference_rejects_missing_benchmark() {
        let text = sample().replace("[benchmark.bigblue4]\nhpwl = 1.5\n", "");
        let e = parse_reference(&text).unwrap_err().to_string();
        assert!(e.contains("bigblue4"), "{e}");
    }

    #[test]
    fn reference_rejects_bad_values() {
        let empty = sample().replace("citation = \"c\"", "citation = \"\"");
        assert!(parse_reference(&empty).is_err());
        let neg = sample().replacen("hpwl = 1.5", "hpwl = -1.0", 1);
        assert!(parse_reference(&neg).is_err());
        let nan = sample().replacen("hpwl = 1.5", "hpwl = nan", 1);
        assert!(parse_reference(&nan).is_err());
        let extra = format!("{}[benchmark.other]\nhpwl = 1.0\n", sample());
        assert!(parse_reference(&extra).is_err());
    }

    #[test]
    fn reference_missing_is_noted() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_reference(dir.path()).unwrap().is_none());
    }

    #[test]
    fn checked_in_table_parses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        if root.join(REFERENCE).exists() {
            let r = load_reference(root).unwrap().unwrap();
            assert_eq!(r.benchmark.len(), 8);
        }
    }

    #[test]
    fn finds_files_from_aux() {
        let tiny = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("crates/sc-io/testdata/bookshelf/tiny");
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("tiny");
        std::fs::create_dir(&sub).unwrap();
        for e in std::fs::read_dir(tiny).unwrap() {
            let p = e.unwrap().path();
            std::fs::copy(&p, sub.join(p.file_name().unwrap())).unwrap();
        }
        let files = benchmark_files(dir.path(), "tiny").unwrap();
        assert_eq!(files.len(), 6);
        std::fs::remove_file(sub.join("tiny.scl")).unwrap();
        let e = benchmark_files(dir.path(), "tiny").unwrap_err().to_string();
        assert!(e.contains("tiny.scl"), "{e}");
    }
}
