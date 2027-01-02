//! `bench corpus identity --equiv`: the byte identity check of the equivalence check.
//!
//! Crates are renamed and moved without a change of behaviour. `identity` proves that for the
//! synthesis flow; this module proves it for the equivalence check: what `equiv.netlist` and
//! `equiv.frontend` write is the same in two builds.
//!
//! One run of a variant (`ibex.minimal`, `ibex.full`) is the synthesis flow of `bench corpus
//! synth` to the netlist and then these checks, each in its own step and folder below `out/`:
//!
//! | check         | step                | folder                   | must end            |
//! |---------------|---------------------|--------------------------|---------------------|
//! | `netlist`     | `equiv`             | `out/equiv`              | `equivalent`        |
//! | `frontend`    | `equiv_frontend`    | `out/equiv-frontend`     | `equivalent`        |
//! | `fault`       | `equiv_fault`       | `out/equiv-fault`        | `different`         |
//! | `cross`       | `equiv_cross`       | `out/equiv-cross`        | `equivalent`        |
//! | `cross_fault` | `equiv_cross_fault` | `out/equiv-cross-fault`  | `different`         |
//!
//! `fault` is the negative control: the netlist with one gate function changed ([`seed_fault`]: the
//! first gate of [`SWAPS`] in file order whose output drives a bit of an output port, so it is in
//! a cone that matters, takes its complementary function), which must be `different`; a check that
//! says `equivalent` there fails the command. (The first `xor2_1` of the file, as `bench sec
//! --negative-control` takes it, is no choice for this: in `ibex.full` it is in the lockstep
//! shadow core, no output depends on it and the check rightly says `equivalent`.) `cross` and `cross_fault` (with `--cross RECORD`) run the check of this build on the
//! netlist, the register record and the faulty netlist that the build of `RECORD` wrote.
//!
//! Every file below the folder of a check is digested (SHA-256 of its text with the paths of
//! [`Folders`] normalised), except the parts of [`EXCLUDED_KEYS`] and the files of [`EXCLUDED_FILES`]. The files of [`REQUIRED`] and, by status, of [`REQUIRED_EQUIVALENT`]
//! and [`REQUIRED_DIFFERENT`] must exist: a missing file fails the run. A status other than the one
//! a check must end with is a failure; `undecided` is never counted as equal.
//!
//! The record (`--out FILE`) holds the digests; its normalised files are in the folder
//! `FILE.files/`, so a comparison (`--against FILE`) names every file that differs and every
//! difference in it (a line, a key of a one-line JSON file with its column and a window around it,
//! or a run of bytes). `--cross FILE` also requires that the `cross` check of this build equals the
//! `netlist` check of `FILE` (same inputs, so the same bytes), and `cross_fault` equals `fault`.
//!
//! Besides the folder of a check, the events, the metrics and the printed JSON of its step are
//! digested as the files `run/events.txt`, `run/metrics.txt` and `run/output.json`. The exit
//! status of the step is judged too: `equivalent` needs a step that ended `ok`, `different` needs
//! the plain error `EQV0002` and nothing else, so a step that wrote its files and then crashed
//! fails the run.
//!
//! The record names the build: the commit, the SHA-256 of `siliconcraft`, of the xtask binary and
//! of each worker. A comparison prints both sides and refuses a tree with changes, the same
//! commit and the same `siliconcraft` binary, unless `--allow-dirty` or `--allow-same-build` names
//! the exception, so a run that compares a build with itself cannot pass for a comparison of two.
//! `--replace FILE` is an explicit list of old-to-new strings; the comparison is made again with
//! them put in the record of the other build, and the uses of each row are printed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::host::{load_average, sha256_hex};
use super::identity::{Folders, SameBuild, replace_all};
use super::synth::EQUIV_RECORD_FILE;

/// The version of the record text.
const VERSION: u32 = 2;

/// The variants the command takes: the ones that have a clock and resets in `equiv.toml` and a
/// flow that reaches a sky130 netlist without macros.
pub(crate) const VARIANTS: [&str; 2] = ["ibex.minimal", "ibex.full"];

/// The variant that runs when none is named.
pub(crate) const DEFAULT_VARIANT: &str = "ibex.minimal";

/// The CPU limit of the flow of a variant, in seconds. The limits of `bench corpus` (2200 s for
/// the whole flow) are time limits that would stop the check and change its output; the checks
/// have their own wall-clock guard (`equiv.time_s`, reported by the command).
pub(super) const CPU_LIMIT_S: u64 = 1_000_000;

/// One check of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Check {
    /// The name in the record.
    pub name: &'static str,
    /// The step of the flow.
    pub step: &'static str,
    /// The folder below `out/` (the `out_dir` of the command).
    pub dir: &'static str,
    /// The status the check must end with.
    pub expect: &'static str,
    /// Only with `--cross`.
    pub cross: bool,
}

/// The checks, in the order of the steps.
pub(crate) const CHECKS: [Check; 5] = [
    Check {
        name: "netlist",
        step: "equiv",
        dir: "equiv",
        expect: "equivalent",
        cross: false,
    },
    Check {
        name: "frontend",
        step: "equiv_frontend",
        dir: "equiv-frontend",
        expect: "equivalent",
        cross: false,
    },
    Check {
        name: "fault",
        step: "equiv_fault",
        dir: "equiv-fault",
        expect: "different",
        cross: false,
    },
    Check {
        name: "cross",
        step: "equiv_cross",
        dir: "equiv-cross",
        expect: "equivalent",
        cross: true,
    },
    Check {
        name: "cross_fault",
        step: "equiv_cross_fault",
        dir: "equiv-cross-fault",
        expect: "different",
        cross: true,
    },
];

/// The files the flow keeps next to the checks, for `--cross` and the negative control: the
/// netlist, the faulty netlist and the register record.
const NETLIST: &str = "netlist.v";
const FAULT_NETLIST: &str = "netlist-fault.v";

/// The file name of the register record that `synth` writes below `out/`.
fn record_name() -> &'static str {
    Path::new(EQUIV_RECORD_FILE)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(EQUIV_RECORD_FILE)
}
/// What the seeded fault is, in the record and next to the netlists.
const FAULT_TEXT: &str = "netlist-fault.txt";

/// Files that every check writes. A missing one fails the run.
pub(crate) const REQUIRED: [&str; 7] = [
    "bundle.json",
    "equiv/verdict.json",
    "equiv/stats.json",
    "equiv/report.txt",
    "equiv/points.tsv",
    "equiv/cert/checker.log",
    "equiv/cover/run0.witness",
];

/// Files of the step of a check, digested with it (see [`step_files`]): the events and the
/// metrics always, the printed JSON when the check ends `equivalent`.
pub(crate) const REQUIRED_STEP: [&str; 2] = ["run/events.txt", "run/metrics.txt"];

/// The printed JSON of the step, digested as this file.
pub(crate) const STEP_OUTPUT: &str = "run/output.json";

/// Files that a check that ends `equivalent` also writes: the certificate, the step and its
/// claims, and the cover model.
pub(crate) const REQUIRED_EQUIVALENT: [&str; 4] = [
    "equiv/cert/step.aig",
    "equiv/cert/step.claims",
    "equiv/cert/cones.cert",
    "equiv/cover/cover.aig",
];

/// Files of a check that ends `different`: the miter that the replay of the run from reset
/// built.
pub(crate) const REQUIRED_DIFFERENT_FILES: [&str; 1] = ["equiv/cert/model.aig"];

/// The files that `equiv.frontend` writes besides the others.
pub(crate) const REQUIRED_FRONTEND: [&str; 1] = ["word.golden.txt"];

/// What a check that ends `different` writes for each counterexample `cex/b<i>.witness`: its
/// trace, what the check of the gold start said about it and the edges of each step. At least one
/// counterexample must be there.
pub(crate) const REQUIRED_DIFFERENT: [&str; 3] = [".vcd", ".confirm", ".clocks"];

/// Keys left out of the JSON files, by file, with the reason. A key that is not listed is
/// digested.
pub(crate) const EXCLUDED_KEYS: [(&str, &str, &str); 2] = [
    (
        "equiv/stats.json",
        "peak_rss_bytes",
        "memory of the run: a host measurement",
    ),
    (
        "equiv/stats.json",
        "load_average",
        "load of the host when the run started",
    ),
];

/// Files left out whole, with the reason: none yet; a file that is left out must be named here.
pub(crate) const EXCLUDED_FILES: [(&str, &str); 0] = [];

/// The gates whose function the negative control changes: each becomes its complement, with the
/// same input pins. The output pin is `X` for the non-inverting cell and `Y` for the inverting
/// one.
pub(crate) const SWAPS: [(&str, &str, &str, &str); 14] = [
    ("nand2_1", "Y", "and2_1", "X"),
    ("and2_1", "X", "nand2_1", "Y"),
    ("nor2_1", "Y", "or2_1", "X"),
    ("or2_1", "X", "nor2_1", "Y"),
    ("xor2_1", "X", "xnor2_1", "Y"),
    ("xnor2_1", "Y", "xor2_1", "X"),
    ("nand3_1", "Y", "and3_1", "X"),
    ("and3_1", "X", "nand3_1", "Y"),
    ("a21oi_1", "Y", "a21o_1", "X"),
    ("a21o_1", "X", "a21oi_1", "Y"),
    ("o21ai_1", "Y", "o21a_1", "X"),
    ("o21a_1", "X", "o21ai_1", "Y"),
    ("buf_1", "X", "inv_1", "Y"),
    ("inv_1", "Y", "buf_1", "X"),
];

/// The prefix of the cells of the kit.
const CELL_PREFIX: &str = "sky130_fd_sc_hd__";

/// The netlist with the function of one gate changed, and what was changed. The gate is the first
/// instance in file order of a cell of [`SWAPS`] whose output pin is connected to a bit of an
/// output port (`outputs_o[..]`): its output is inverted for every input value, so the change
/// shows at a port in every reachable state, and the choice depends on the text only.
///
/// # Errors
/// A netlist with no such gate.
pub(crate) fn seed_fault(netlist: &str) -> Result<(String, String)> {
    let lines: Vec<&str> = netlist.split_inclusive('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let head = lines[i].trim_end();
        // `  sky130_fd_sc_hd__nand2_1 NAME  (` starts an instance, `  );` ends it.
        let Some(rest) = head
            .strip_prefix("  ")
            .and_then(|h| h.strip_prefix(CELL_PREFIX))
        else {
            i += 1;
            continue;
        };
        if !head.ends_with('(') {
            i += 1;
            continue;
        }
        let (cell, name) = rest.split_once(' ').unwrap_or((rest, ""));
        let name = name.trim_end_matches('(').trim();
        let end = lines[i..]
            .iter()
            .position(|l| l.trim_end() == "  );")
            .map_or(lines.len(), |n| i + n);
        if let Some((_, pin, to, to_pin)) = SWAPS.iter().find(|s| s.0 == cell) {
            let want = format!(".{pin}(outputs_o[");
            if let Some(at) = (i + 1..end).find(|&k| lines[k].trim_start().starts_with(&want)) {
                let port = lines[at].trim().trim_end_matches(',').to_owned();
                let mut out = String::with_capacity(netlist.len());
                for (k, l) in lines.iter().enumerate() {
                    if k == i {
                        out.push_str(&l.replacen(cell, to, 1));
                    } else if k == at {
                        out.push_str(&l.replacen(&format!(".{pin}("), &format!(".{to_pin}("), 1));
                    } else {
                        out.push_str(l);
                    }
                }
                let what = format!(
                    "{name}: {cell} -> {to}, output pin {pin} -> {to_pin}, connection {port}"
                );
                return Ok((out, what.trim().to_owned()));
            }
        }
        i = end + 1;
    }
    bail!("the netlist has no gate of {SWAPS:?} that drives a bit of an output port")
}

/// The digest of one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileDigest {
    pub sha256: String,
    pub bytes: u64,
}

/// What one check wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CheckDigest {
    /// The status of `verdict.json`.
    pub status: String,
    /// Its counts (outputs, proved, different, vacuous, undecided, internal errors, refusals).
    pub counts: BTreeMap<String, u64>,
    /// Every file below the folder, by path, as a digest.
    pub files: BTreeMap<String, FileDigest>,
}

/// The digests of one variant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct VariantRecord {
    /// The seeded fault of the negative control ([`seed_fault`]).
    #[serde(default)]
    pub fault: String,
    pub checks: BTreeMap<String, CheckDigest>,
}

/// The binaries of the build that wrote a record, by SHA-256.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Build {
    /// The release `siliconcraft` that cargo built.
    pub siliconcraft: String,
    /// The xtask binary that ran the command.
    pub xtask: String,
    /// Each worker that `SC_WORKERS` names, by name.
    pub workers: BTreeMap<String, String>,
}

/// The record of a run: the digests of every variant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EquivRecord {
    pub version: u32,
    /// The commit, with `.dirty` for a tree with changes to tracked files.
    pub commit: String,
    pub threads: u32,
    /// The binaries that ran.
    #[serde(default)]
    pub build: Build,
    pub variants: BTreeMap<String, VariantRecord>,
}

/// The folder with the normalised files of the record at `file`.
pub(crate) fn files_dir(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".files");
    PathBuf::from(s)
}

/// The text of a file as digested: the paths of `folders` and of `extra` (path, canonical name)
/// normalised, and the parts of [`EXCLUDED_KEYS`] of a JSON file removed.
pub(crate) fn normalise(
    rel: &str,
    bytes: &[u8],
    folders: &Folders,
    extra: &[(PathBuf, &str)],
) -> Result<Vec<u8>> {
    let mut out = folders.bytes(bytes);
    for (from, to) in extra {
        let from = from.to_string_lossy();
        if !from.is_empty() {
            out = replace_all(&out, from.as_bytes(), to.as_bytes());
        }
    }
    let keys: Vec<&str> = EXCLUDED_KEYS
        .iter()
        .filter(|(f, _, _)| *f == rel)
        .map(|(_, k, _)| *k)
        .collect();
    if keys.is_empty() {
        return Ok(out);
    }
    let mut v: Value = serde_json::from_slice(&out).with_context(|| format!("{rel} is no JSON"))?;
    if let Some(o) = v.as_object_mut() {
        for k in keys {
            o.remove(k);
        }
    }
    let mut text = serde_json::to_vec_pretty(&v)?;
    text.push(b'\n');
    Ok(text)
}

/// Every file below `dir`, by path relative to it.
fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for e in std::fs::read_dir(dir).with_context(|| dir.display().to_string())? {
        let p = e?.path();
        if p.is_dir() {
            walk(base, &p, out)?;
        } else {
            out.push(
                p.strip_prefix(base)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    Ok(())
}

/// The digest of the folder `dir` of `check`. The normalised files are written to `keep/<rel>`
/// when given.
///
/// # Errors
/// A folder that is missing, a file that cannot be read, a file of the required lists that is
/// missing, a `verdict.json` that cannot be read.
pub(crate) fn digest_dir(
    check: &Check,
    dir: &Path,
    folders: &Folders,
    extra: &[(PathBuf, &str)],
    keep: Option<&Path>,
) -> Result<CheckDigest> {
    let mut names = Vec::new();
    if !dir.is_dir() {
        bail!(
            "{}: the folder {} does not exist",
            check.name,
            dir.display()
        );
    }
    walk(dir, dir, &mut names)?;
    names.sort();
    names.retain(|n| !EXCLUDED_FILES.iter().any(|(f, _)| f == n));
    let mut files = BTreeMap::new();
    for rel in &names {
        let path = dir.join(rel);
        let bytes = std::fs::read(&path).with_context(|| path.display().to_string())?;
        let norm = normalise(rel, &bytes, folders, extra)
            .with_context(|| format!("{}: {rel}", check.name))?;
        if let Some(keep) = keep {
            let to = keep.join(rel);
            if let Some(d) = to.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(&to, &norm).with_context(|| to.display().to_string())?;
        }
        files.insert(
            rel.clone(),
            FileDigest {
                sha256: sha256_hex(&norm),
                bytes: norm.len() as u64,
            },
        );
    }
    let verdict_bytes = std::fs::read(dir.join("equiv/verdict.json")).with_context(|| {
        format!(
            "{}: equiv/verdict.json was not written in {}",
            check.name,
            dir.display()
        )
    })?;
    let v: Value = serde_json::from_slice(&verdict_bytes)
        .with_context(|| format!("{}: equiv/verdict.json", check.name))?;
    let status = v["status"]
        .as_str()
        .with_context(|| format!("{}: verdict.json has no status", check.name))?
        .to_owned();
    let counts = v["counts"]
        .as_object()
        .with_context(|| format!("{}: verdict.json has no counts", check.name))?
        .iter()
        .filter_map(|(k, n)| Some((k.clone(), n.as_u64()?)))
        .collect();
    let d = CheckDigest {
        status,
        counts,
        files,
    };
    required(check, &d)?;
    Ok(d)
}

/// Fails when a file that the check must have written is missing.
fn required(check: &Check, d: &CheckDigest) -> Result<()> {
    let mut want: Vec<&str> = REQUIRED.to_vec();
    if check.name == "frontend" {
        want.extend(REQUIRED_FRONTEND);
    }
    if d.status == "equivalent" {
        want.extend(REQUIRED_EQUIVALENT);
    }
    if d.status == "different" {
        want.extend(REQUIRED_DIFFERENT_FILES);
    }
    let missing: Vec<&str> = want
        .iter()
        .copied()
        .filter(|f| !d.files.contains_key(*f))
        .collect();
    if !missing.is_empty() {
        bail!(
            "{}: the check (status {}) did not write {}",
            check.name,
            d.status,
            missing.join(", ")
        );
    }
    if d.status == "different" {
        let stems: Vec<&str> = d
            .files
            .keys()
            .filter(|f| f.starts_with("equiv/cex/"))
            .filter_map(|f| f.strip_suffix(".witness"))
            .collect();
        if stems.is_empty() {
            bail!(
                "{}: the check ended `different` and wrote no `equiv/cex/*.witness` trace",
                check.name
            );
        }
        for stem in stems {
            for suffix in REQUIRED_DIFFERENT {
                if !d.files.contains_key(&format!("{stem}{suffix}")) {
                    bail!(
                        "{}: the check ended `different` and wrote no `{stem}{suffix}`",
                        check.name
                    );
                }
            }
        }
    }
    Ok(())
}

/// Fails when a file of the step of the check (events, metrics, printed JSON) is missing.
fn required_step(check: &Check, d: &CheckDigest) -> Result<()> {
    let mut want: Vec<&str> = REQUIRED_STEP.to_vec();
    if d.status == "equivalent" {
        want.push(STEP_OUTPUT);
    }
    let missing: Vec<&str> = want
        .iter()
        .copied()
        .filter(|f| !d.files.contains_key(*f))
        .collect();
    if !missing.is_empty() {
        bail!(
            "{}: the step (status {}) did not leave {}",
            check.name,
            d.status,
            missing.join(", ")
        );
    }
    Ok(())
}

/// How a check step ended: the status of the step row, and its first error with its code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub status: String,
    pub code: Option<String>,
    pub first_error: Option<String>,
}

/// The code of the error of a check that finds a difference: the plain failure of
/// `equiv.netlist` and `equiv.frontend` for the answer `different`.
pub(crate) const DIFFERENT_CODE: &str = "EQV0002";

/// Whether the check ended the way it must: the step (`equivalent` needs `ok`; `different` needs
/// exactly the plain error [`DIFFERENT_CODE`], so a crash, a limit or another error after the
/// files were written is no `different`) and the verdict of the files (`undecided` and the others
/// that say the check did not decide are never equal to `equivalent`).
pub(crate) fn judge(check: &Check, d: &CheckDigest, outcome: Option<&Outcome>) -> Result<()> {
    let Some(o) = outcome else {
        bail!("{} ({}): the step did not run", check.name, check.step);
    };
    let step_ok = if check.expect == "different" {
        o.status == "error" && o.code.as_deref() == Some(DIFFERENT_CODE)
    } else {
        o.status == "ok"
    };
    if !step_ok {
        let want = if check.expect == "different" {
            format!("the plain error {DIFFERENT_CODE}")
        } else {
            "`ok`".to_owned()
        };
        bail!(
            "{} ({}): the step ended `{}` with {} and must end with {want}",
            check.name,
            check.step,
            o.status,
            o.first_error
                .as_deref()
                .map_or_else(|| "no error".to_owned(), |e| format!("`{e}`")),
        );
    }
    if d.status == check.expect {
        return Ok(());
    }
    let why = match (check.expect, d.status.as_str()) {
        ("different", "equivalent") => {
            "the negative control was not found: a check that says `equivalent` for a netlist with \
             a seeded fault proves nothing"
                .to_owned()
        }
        (_, "undecided" | "refused" | "vacuous" | "internal_error") => format!(
            "the check did not decide (`{}`); an undecided or timed out result is never counted \
             as equal",
            d.status
        ),
        (want, got) => format!("it must end `{want}` and ended `{got}`"),
    };
    bail!("{} ({}): {why}", check.name, check.step)
}

/// The text of `s` cut to 160 characters.
fn cut(s: &str) -> String {
    s.chars().take(160).collect()
}

/// The characters of `s` around the byte `at`: 24 before and 36 from it.
fn window(s: &str, at: usize) -> String {
    let c = s[..at].chars().count();
    s.chars().skip(c.saturating_sub(24)).take(60).collect()
}

/// Every leaf of `v` by its path (`a.b[2]`), as its text.
fn leaves(path: &str, v: &Value, out: &mut BTreeMap<String, String>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                leaves(&p, x, out);
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                leaves(&format!("{path}[{i}]"), x, out);
            }
        }
        other => {
            out.insert(path.to_owned(), other.to_string());
        }
    }
}

/// The differences of two one-line JSON texts, by key. `None` for anything else.
#[allow(
    clippy::many_single_char_names,
    reason = "the two sides of a comparison: a and b, x and y, l and r, p and q"
)]
fn json_differences(a: &str, b: &str) -> Option<(usize, Vec<String>)> {
    let (a, b) = (a.trim_end_matches('\n'), b.trim_end_matches('\n'));
    if a.contains('\n') || b.contains('\n') {
        return None;
    }
    let (x, y): (Value, Value) = (serde_json::from_str(a).ok()?, serde_json::from_str(b).ok()?);
    let (mut lx, mut ly) = (BTreeMap::new(), BTreeMap::new());
    leaves("", &x, &mut lx);
    leaves("", &y, &mut ly);
    let keys: BTreeSet<&String> = lx.keys().chain(ly.keys()).collect();
    let mut out = Vec::new();
    for k in keys {
        let (p, q) = (lx.get(k), ly.get(k));
        if p == q {
            continue;
        }
        let leaf = k
            .rsplit(['.', '['])
            .next()
            .unwrap_or(k)
            .trim_end_matches(']');
        let needle = format!("\"{leaf}\":");
        let place = match (a.find(&needle), b.find(&needle)) {
            (Some(i), Some(j)) => format!(
                ", column {} of {}: `{}` and `{}`",
                j + 1,
                b.len(),
                window(a, i),
                window(b, j)
            ),
            _ => String::new(),
        };
        out.push(format!(
            "key `{k}`: {} and {}{place}",
            p.map_or_else(|| "<absent>".to_owned(), |s| cut(s)),
            q.map_or_else(|| "<absent>".to_owned(), |s| cut(s)),
        ));
    }
    Some((out.len(), out))
}

/// Every line that differs, as `line n: old and new`.
#[allow(
    clippy::many_single_char_names,
    reason = "the two sides of a comparison: a and b, x and y, l and r, p and q"
)]
fn line_differences(a: &str, b: &str) -> (usize, Vec<String>) {
    let (mut l, mut r) = (a.lines(), b.lines());
    let mut out = Vec::new();
    let mut n = 0;
    loop {
        n += 1;
        match (l.next(), r.next()) {
            (Some(p), Some(q)) if p == q => {}
            (None, None) => break,
            (p, q) => {
                let show = |s: Option<&str>| s.map_or_else(|| "<end>".to_owned(), cut);
                out.push(format!("line {n}: `{}` and `{}`", show(p), show(q)));
            }
        }
    }
    if out.is_empty() {
        out.push("the same lines, other line ends".to_owned());
    }
    (out.len(), out)
}

/// Every run of bytes that differs, with the first eight bytes of each side.
fn byte_differences(a: &[u8], b: &[u8]) -> (usize, Vec<String>) {
    let n = a.len().max(b.len());
    let hex = |s: &[u8], at: usize| {
        s.iter()
            .skip(at)
            .take(8)
            .map(|x| format!("{x:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let differs = |i: usize| a.get(i) != b.get(i);
    let mut out = Vec::new();
    let mut count = 0;
    let mut i = 0;
    while i < n {
        if differs(i) {
            let start = i;
            while i < n && differs(i) {
                count += 1;
                i += 1;
            }
            out.push(format!(
                "bytes {start}..{} of {} and {}: `{}` and `{}`",
                i - 1,
                a.len(),
                b.len(),
                hex(a, start),
                hex(b, start)
            ));
        } else {
            i += 1;
        }
    }
    (count, out)
}

/// Every difference between two normalised files: how many, and the lines that show them. A
/// one-line JSON text is compared by key, another text by line, anything else by byte.
pub(crate) fn differences(a: &[u8], b: &[u8]) -> (usize, Vec<String>) {
    if let (Ok(x), Ok(y)) = (std::str::from_utf8(a), std::str::from_utf8(b)) {
        return json_differences(x, y)
            .filter(|d| d.0 > 0)
            .unwrap_or_else(|| line_differences(x, y));
    }
    byte_differences(a, b)
}

/// The old-to-new strings of `--replace`, applied to the record of the other build before the
/// comparison; the uses of each row are counted.
#[derive(Debug, Default)]
pub(crate) struct Replacements {
    rows: Vec<Replacement>,
    used: std::cell::RefCell<Vec<usize>>,
}

/// One row of the file of [`Replacements`].
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replacement {
    pub old: String,
    pub new: String,
    /// Why the text changes.
    pub reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplacementFile {
    replace: Vec<Replacement>,
}

impl Replacements {
    /// No replacement: nothing is put in place of anything.
    pub(crate) fn none() -> Self {
        Self::default()
    }

    /// The rows of a TOML text of `[[replace]]` tables (`old`, `new`, `reason`).
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let f: ReplacementFile = toml::from_str(text).context("the replacement file")?;
        for (i, r) in f.replace.iter().enumerate() {
            if r.old.is_empty() || r.reason.trim().is_empty() {
                bail!("replace row {}: `old` and `reason` may not be empty", i + 1);
            }
        }
        let n = f.replace.len();
        Ok(Self {
            rows: f.replace,
            used: std::cell::RefCell::new(vec![0; n]),
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// `data` with every row applied in order; counts the uses.
    pub(crate) fn apply(&self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        let mut used = self.used.borrow_mut();
        for (i, r) in self.rows.iter().enumerate() {
            let from = r.old.as_bytes();
            used[i] += out.windows(from.len()).filter(|w| *w == from).count();
            out = replace_all(&out, from, r.new.as_bytes());
        }
        out
    }

    /// One line per row: the row and how often it was used.
    pub(crate) fn report(&self) -> Vec<String> {
        let used = self.used.borrow();
        self.rows
            .iter()
            .zip(used.iter())
            .map(|(r, n)| {
                format!(
                    "replace `{}` -> `{}` ({}): used {n} times",
                    r.old, r.new, r.reason
                )
            })
            .collect()
    }
}

/// The lines that show the differences of one file: the first this many; the number of
/// differences is always given whole. A certificate of megabytes that differs in every byte
/// would otherwise print a line per run of bytes.
pub(crate) const SHOWN_PER_FILE: usize = 50;

/// The differences between the digest `a` of the check `name_a` (normalised files in `dir_a`) and
/// `b` of `name_b` (in `dir_b`), as lines; empty when equal. Every file that differs is named
/// with its number of differences and each of them when both texts are there. With
/// replacements, the record side `a` is compared after them.
#[allow(
    clippy::many_single_char_names,
    reason = "the two sides of a comparison: a and b, x and y"
)]
pub(crate) fn compare_checks(
    (name_a, a, dir_a): (&str, &CheckDigest, &Path),
    (name_b, b, dir_b): (&str, &CheckDigest, &Path),
    rep: &Replacements,
) -> Vec<String> {
    let mut out = Vec::new();
    if a.status != b.status {
        out.push(format!(
            "{name_b}: the status is `{}` and was `{}` in `{name_a}` of the record",
            b.status, a.status
        ));
    }
    if a.counts != b.counts {
        out.push(format!(
            "{name_b}: the counts are {:?} and were {:?}",
            b.counts, a.counts
        ));
    }
    let names: BTreeSet<&String> = a.files.keys().chain(b.files.keys()).collect();
    for f in names {
        match (a.files.get(f), b.files.get(f)) {
            (Some(_), None) => out.push(format!("{name_b}: the file `{f}` is missing")),
            (None, Some(_)) => out.push(format!("{name_b}: the file `{f}` is new")),
            (Some(x), Some(y)) if x != y => {
                let (n, lines) = match (std::fs::read(dir_a.join(f)), std::fs::read(dir_b.join(f)))
                {
                    (Ok(p), Ok(q)) => {
                        let p = rep.apply(&p);
                        if p == q {
                            (0, Vec::new())
                        } else {
                            differences(&p, &q)
                        }
                    }
                    _ => (1, vec!["the texts are not kept".to_owned()]),
                };
                if n == 0 {
                    // Equal once the replacements are made.
                    continue;
                }
                out.push(format!(
                    "{name_b}: the file `{f}` differs: {n} differences ({} bytes, record {})",
                    y.bytes, x.bytes
                ));
                let more = lines.len().saturating_sub(SHOWN_PER_FILE);
                out.extend(
                    lines
                        .into_iter()
                        .take(SHOWN_PER_FILE)
                        .map(|l| format!("{name_b}:   {l}")),
                );
                if more > 0 {
                    out.push(format!(
                        "{name_b}:   ... and {more} more lines of differences in `{f}` (the count above is complete; the texts are in the record folders)"
                    ));
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether `name` is a check that runs with `--cross` only.
fn is_cross(name: &str) -> bool {
    CHECKS.iter().any(|c| c.cross && c.name == name)
}

/// The differences between a stored record and a new one: every check of both, by name.
pub(crate) fn compare(
    (base, base_files): (&EquivRecord, &Path),
    (new, new_files): (&EquivRecord, &Path),
    rep: &Replacements,
) -> Vec<String> {
    let mut out = Vec::new();
    for (variant, b) in &base.variants {
        let Some(n) = new.variants.get(variant) else {
            out.push(format!("{variant}: not run"));
            continue;
        };
        let old_fault = String::from_utf8_lossy(&rep.apply(b.fault.as_bytes())).into_owned();
        if old_fault != n.fault {
            out.push(format!(
                "{variant}: the seeded fault is `{}` and was `{}` in the record",
                n.fault, b.fault
            ));
        }
        for (name, cb) in &b.checks {
            let Some(cn) = n.checks.get(name) else {
                // A crossed check runs only with `--cross`.
                if !is_cross(name) {
                    out.push(format!("{variant}/{name}: not run"));
                }
                continue;
            };
            out.extend(
                compare_checks(
                    (name, cb, &base_files.join(variant).join(name)),
                    (name, cn, &new_files.join(variant).join(name)),
                    rep,
                )
                .into_iter()
                .map(|l| format!("{variant}/{l}")),
            );
        }
        for name in n
            .checks
            .keys()
            .filter(|k| !b.checks.contains_key(*k) && !is_cross(k))
        {
            out.push(format!("{variant}/{name}: not in the record"));
        }
    }
    for variant in new
        .variants
        .keys()
        .filter(|v| !base.variants.contains_key(*v))
    {
        out.push(format!("{variant}: not in the record"));
    }
    out
}

/// The crossed checks and the checks of the other build that they must equal: the same inputs,
/// so the same bytes.
const CROSSED: [(&str, &str); 2] = [("netlist", "cross"), ("fault", "cross_fault")];

/// The `cross` checks of `new` against the checks of the build that wrote `base`, which ran the
/// same inputs: `cross` equals `netlist` and `cross_fault` equals `fault`.
pub(crate) fn compare_cross(
    (base, base_files): (&EquivRecord, &Path),
    (new, new_files): (&EquivRecord, &Path),
    rep: &Replacements,
) -> Vec<String> {
    let mut out = Vec::new();
    for (variant, n) in &new.variants {
        let Some(b) = base.variants.get(variant) else {
            out.push(format!("{variant}: not in the record of the other build"));
            continue;
        };
        for (from, to) in CROSSED {
            let (Some(x), Some(y)) = (b.checks.get(from), n.checks.get(to)) else {
                out.push(format!("{variant}/{to}: no `{from}` or `{to}` digest"));
                continue;
            };
            out.extend(
                compare_checks(
                    (from, x, &base_files.join(variant).join(from)),
                    (to, y, &new_files.join(variant).join(to)),
                    rep,
                )
                .into_iter()
                .map(|l| format!("{variant}/{l} (crossed)")),
            );
        }
    }
    out
}

/// What the run has to know while the flow runs.
struct Sink {
    /// The folder of the run: `out/identity-<random>`, the canonical `logs` of [`Folders`].
    folders: Folders,
    /// The normalised files of the variant being run.
    keep: PathBuf,
    /// With `--cross`: the folder `FILE.files/<variant>` of the other build.
    cross: Option<PathBuf>,
    /// The digests of the checks of the variant being run.
    checks: BTreeMap<String, CheckDigest>,
    /// The seeded fault of the variant being run.
    fault: String,
    /// The failures, as lines.
    errors: Vec<String>,
    /// The steps that ran: name, wall seconds, CPU seconds, peak resident set in MiB.
    steps: Vec<(String, f64, f64, (u64, u64))>,
    /// How each step ended, by step.
    outcomes: BTreeMap<String, Outcome>,
}

impl Sink {
    fn new(folders: Folders, keep: PathBuf, cross: Option<PathBuf>) -> Self {
        Self {
            folders,
            keep,
            cross,
            checks: BTreeMap::new(),
            fault: String::new(),
            errors: Vec::new(),
            steps: Vec::new(),
            outcomes: BTreeMap::new(),
        }
    }
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

fn with_sink<T>(f: impl FnOnce(&mut Sink) -> T) -> Option<T> {
    SINK.lock().ok()?.as_mut().map(f)
}

/// The checks that run: the cross ones only with `--cross`.
fn active(cross: bool) -> impl Iterator<Item = &'static Check> {
    CHECKS.iter().filter(move |c| cross || !c.cross)
}

/// The names of the steps after `equiv`. Empty unless the sink is set.
pub(crate) fn extra_step_names() -> Vec<&'static str> {
    with_sink(|s| {
        active(s.cross.is_some())
            .filter(|c| c.step != "equiv")
            .map(|c| c.step)
            .collect()
    })
    .unwrap_or_default()
}

/// Whether the step is a check that the flow goes on after, whatever its result: the result is
/// judged from the files at the end of the run ([`capture`]).
pub(crate) fn keeps_going(step: &str) -> bool {
    with_sink(|_| CHECKS.iter().any(|c| c.step == step)).unwrap_or(false)
}

/// The flow file of a check. A check that ends `different` stores no checkpoint, so no check
/// can resume from another: each has a flow file of its own (`flow-<step>.toml` in `work`) with
/// the steps of the flow up to the check (the name of the step before it is given too), and
/// resumes from the run folder of that step. `None` for a step that is no extra check (`equiv` stays in `flow.toml`).
pub(crate) fn own_flow(step: &str, work: &Path) -> Option<(String, String)> {
    with_sink(|_| ()).filter(|()| CHECKS.iter().any(|c| c.step == step && c.step != "equiv"))?;
    let name = format!("flow-{step}.toml");
    let result = (|| -> Result<String> {
        let text = std::fs::read_to_string(work.join("flow.toml")).context("flow.toml")?;
        let (flow, pred) = flow_of(&text, step)?;
        std::fs::write(work.join(&name), flow)?;
        Ok(pred)
    })();
    let pred = result.unwrap_or_else(|e| {
        with_sink(|s| s.errors.push(format!("the flow of {step}: {e:#}")));
        String::new()
    });
    Some((name, pred))
}

/// `flow` without the steps of the checks (`equiv` too) but `keep`, and the step before `keep`.
fn flow_of(flow: &str, keep: &str) -> Result<(String, String)> {
    let mut parts = flow.split(
        "[[step]]
",
    );
    let mut out = parts.next().unwrap_or_default().to_owned();
    let others: Vec<&str> = CHECKS
        .iter()
        .filter(|c| c.step != keep)
        .map(|c| c.step)
        .collect();
    let mut found = false;
    let mut before = "";
    let mut last = "";
    for block in parts {
        let path = block
            .lines()
            .find_map(|l| l.strip_prefix("path = \""))
            .and_then(|l| l.strip_suffix('"'))
            .context("a step without a path")?;
        if path == keep {
            found = true;
            before = last;
        }
        if !others.contains(&path) {
            last = path;
            out.push_str("[[step]]\n");
            out.push_str(block);
        }
    }
    if !found {
        bail!("the flow has no step `{keep}`");
    }
    Ok((out, before.to_owned()))
}

/// The `[[step]]` texts of the steps after `equiv`. Empty unless the sink is set.
pub(crate) fn extra_steps_text(
    top: &str,
    libertys: &[PathBuf],
    black_boxes: Option<&Value>,
) -> Result<String> {
    let Some(cross) = with_sink(|s| s.cross.clone()) else {
        return Ok(String::new());
    };
    let liberty: Vec<String> = libertys
        .iter()
        .map(|l| l.to_string_lossy().into_owned())
        .collect();
    let mut text = String::new();
    for c in active(cross.is_some()).filter(|c| c.step != "equiv") {
        let out_dir = format!("out/{}", c.dir);
        let (command, mut params) = if c.name == "frontend" {
            (
                "equiv.frontend",
                serde_json::json!({
                    "top": top, "liberty": liberty, "out_dir": out_dir,
                }),
            )
        } else {
            let (netlist, record) = match (c.name, &cross) {
                ("fault", _) => (format!("out/{FAULT_NETLIST}"), EQUIV_RECORD_FILE.to_owned()),
                ("cross", Some(d)) => (
                    d.join(NETLIST).to_string_lossy().into_owned(),
                    d.join(record_name()).to_string_lossy().into_owned(),
                ),
                ("cross_fault", Some(d)) => (
                    d.join(FAULT_NETLIST).to_string_lossy().into_owned(),
                    d.join(record_name()).to_string_lossy().into_owned(),
                ),
                _ => bail!("the check {} has no inputs", c.name),
            };
            (
                "equiv.netlist",
                serde_json::json!({
                    "top": top, "netlist": netlist, "record": record,
                    "liberty": liberty, "out_dir": out_dir,
                }),
            )
        };
        if let Some(b) = black_boxes {
            params["black_boxes"] = b.clone();
        }
        text += &crate::corpus::step_text(c.step, command, &params)?;
        text.push('\n');
    }
    Ok(text)
}

/// Called before each step of the flow: the step `equiv_fault` gets the netlist with its seeded
/// fault. A failure is kept and ends the run at [`take`].
pub(crate) fn before_step(step: &str, work: &Path) {
    if step != "equiv_fault" {
        return;
    }
    let result = (|| -> Result<()> {
        let from = work.join("out").join(NETLIST);
        let text = std::fs::read_to_string(&from)
            .with_context(|| format!("no netlist to seed the fault in: {}", from.display()))?;
        let (faulty, what) = seed_fault(&text)?;
        std::fs::write(work.join("out").join(FAULT_NETLIST), faulty)?;
        std::fs::write(work.join("out").join(FAULT_TEXT), format!("{what}\n"))?;
        Ok(())
    })();
    if let Err(e) = result {
        with_sink(|s| s.errors.push(format!("the seeded fault: {e:#}")));
    }
}

/// Called after each step: wall and CPU seconds, the largest resident set of one process and
/// the largest sum over the tree of the step in MiB, for the cost table, and how the step ended.
pub(crate) fn step_done(step: &str, times: (f64, f64), mib: (u64, u64), outcome: Outcome) {
    with_sink(|s| {
        s.steps.push((step.to_owned(), times.0, times.1, mib));
        s.outcomes.insert(step.to_owned(), outcome);
    });
}

/// `text` of a crossed check with the names of its step and folder put as the check of the other
/// build has them (`equiv_cross` as `equiv`, `out/equiv-cross-fault` as `out/equiv-fault`), so
/// the two compare. Other checks are as they are.
fn as_base(check: &Check, text: &[u8]) -> Vec<u8> {
    let Some(base) = CROSSED
        .iter()
        .find(|(_, to)| *to == check.name)
        .and_then(|(from, _)| CHECKS.iter().find(|c| c.name == *from))
    else {
        return text.to_vec();
    };
    let text = replace_all(text, check.dir.as_bytes(), base.dir.as_bytes());
    replace_all(&text, check.step.as_bytes(), base.step.as_bytes())
}

/// The events, the metrics and the printed JSON of the step of `check`, as the text that is
/// digested (paths normalised): `(name, bytes)` with the names of [`REQUIRED_STEP`] and
/// [`STEP_OUTPUT`]. The metrics that exist above one thread only are left out, so 1 and N threads
/// compare (`identity::THREAD_DEPENDENT_METRIC_PREFIXES`).
fn step_files(
    check: &Check,
    work: &Path,
    (folders, extra): (&Folders, &[(PathBuf, &str)]),
    metrics: &dyn Fn(&Path) -> Result<Vec<crate::place::ispd::Row>>,
) -> Result<Vec<(String, Vec<u8>)>> {
    let run = work.join(format!("run-{}", check.step));
    let events_path = run.join("events.jsonl");
    let raw = std::fs::read(&events_path).with_context(|| events_path.display().to_string())?;
    let events = as_base(check, &normalise("run/events.txt", &raw, folders, extra)?);
    let events = super::identity::events_lines(&String::from_utf8_lossy(&events))
        .with_context(|| events_path.display().to_string())?;
    let rows = metrics(&run).with_context(|| format!("metrics of {}", run.display()))?;
    let mut out = vec![
        ("run/events.txt".to_owned(), events.into_bytes()),
        (
            "run/metrics.txt".to_owned(),
            super::identity::metrics_lines(&rows).into_bytes(),
        ),
    ];
    // The printed JSON of the step; a step that ended with an error prints none.
    let log = std::fs::read_to_string(work.join(format!("{}.log", check.step)))
        .with_context(|| format!("the log of {}", check.step))?;
    if let Ok(tail) = super::timing::first_json(&log)
        && let Some(Ok(v)) = serde_json::Deserializer::from_str(tail)
            .into_iter::<Value>()
            .next()
    {
        let mut text = serde_json::to_vec_pretty(&v)?;
        text.push(b'\n');
        out.push((
            STEP_OUTPUT.to_owned(),
            as_base(check, &normalise(STEP_OUTPUT, &text, folders, extra)?),
        ));
    }
    Ok(out)
}

/// Adds `files` to the digest `d` and writes them below `keep`.
fn add_files(d: &mut CheckDigest, keep: &Path, files: &[(String, Vec<u8>)]) -> Result<()> {
    for (rel, bytes) in files {
        let to = keep.join(rel);
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&to, bytes).with_context(|| to.display().to_string())?;
        d.files.insert(
            rel.clone(),
            FileDigest {
                sha256: sha256_hex(bytes),
                bytes: bytes.len() as u64,
            },
        );
    }
    Ok(())
}

/// Called by the flow before it deletes the folders of the variant: digests the checks and keeps
/// the files of the record.
pub(crate) fn capture(work: &Path) {
    capture_with(work, &crate::place::ispd::metrics);
}

/// [`capture`] with the reader of `metrics.parquet` given.
fn capture_with(work: &Path, metrics: &dyn Fn(&Path) -> Result<Vec<crate::place::ispd::Row>>) {
    let Some((folders, keep, cross, outcomes)) = with_sink(|s| {
        (
            s.folders.clone(),
            s.keep.clone(),
            s.cross.clone(),
            s.outcomes.clone(),
        )
    }) else {
        return;
    };
    let extra: Vec<(PathBuf, &str)> = cross.iter().map(|d| (d.clone(), "/sc-cross")).collect();
    let mut checks = BTreeMap::new();
    let mut errors = Vec::new();
    for c in active(cross.is_some()) {
        let dir = work.join("out").join(c.dir);
        let keep_dir = keep.join(c.name);
        let result = digest_dir(c, &dir, &folders, &extra, Some(&keep_dir)).and_then(|mut d| {
            let files = step_files(c, work, (&folders, &extra), metrics)?;
            add_files(&mut d, &keep_dir, &files)?;
            required_step(c, &d)?;
            Ok(d)
        });
        match result {
            Ok(d) => {
                if let Err(e) = judge(c, &d, outcomes.get(c.step)) {
                    errors.push(format!("{e:#}"));
                }
                checks.insert(c.name.to_owned(), d);
            }
            Err(e) => errors.push(format!("{e:#}")),
        }
    }
    // The inputs of a crossed check of another build.
    for name in [NETLIST, FAULT_NETLIST, record_name()] {
        let src = work.join("out").join(name);
        if let Err(e) = std::fs::create_dir_all(&keep)
            .and_then(|()| std::fs::copy(&src, keep.join(name)).map(|_| ()))
        {
            errors.push(format!("cannot keep {}: {e}", src.display()));
        }
    }
    let fault = std::fs::read_to_string(work.join("out").join(FAULT_TEXT))
        .map(|t| t.trim().to_owned())
        .unwrap_or_default();
    with_sink(|s| {
        s.checks = checks;
        s.fault = fault;
        s.errors.extend(errors);
    });
}

/// What [`run`] takes from the flow.
struct Taken {
    checks: BTreeMap<String, CheckDigest>,
    fault: String,
    errors: Vec<String>,
    steps: Vec<(String, f64, f64, (u64, u64))>,
}

fn take() -> Option<Taken> {
    SINK.lock().ok()?.take().map(|s| Taken {
        checks: s.checks,
        fault: s.fault,
        errors: s.errors,
        steps: s.steps,
    })
}

/// The cost table of the steps of a run.
fn cost_table(variant: &str, threads: u32, steps: &[(String, f64, f64, (u64, u64))]) -> String {
    use std::fmt::Write as _;
    let mut s =
        format!("{variant} at {threads} threads: step wall_s cpu_s max_rss_mib sampled_peak_mib\n");
    for (step, w, c, (m, p)) in steps {
        let _ = writeln!(s, "  {step} {w:.1} {c:.1} {m} {p}");
    }
    let _ = writeln!(
        s,
        "  total {:.1} {:.1} {} {}",
        steps.iter().fold(0.0, |a, x| a + x.1),
        steps.iter().fold(0.0, |a, x| a + x.2),
        steps.iter().map(|x| x.3.0).max().unwrap_or(0),
        steps.iter().map(|x| x.3.1).max().unwrap_or(0)
    );
    s
}

/// Runs the flow of `variant` with the checks and gives what they wrote.
fn run_variant(
    root: &Path,
    variant: &str,
    threads: u32,
    folders: &Folders,
    keep: &Path,
    cross: Option<PathBuf>,
) -> Result<(VariantRecord, Vec<String>)> {
    let table = super::synth::equiv_table(
        &std::fs::read_to_string(root.join(super::synth::EQUIV_TABLE))
            .context("bench/corpus/equiv.toml")?,
    )?;
    let _ = std::fs::remove_dir_all(keep);
    std::fs::create_dir_all(keep)?;
    let last = CHECKS
        .iter()
        .rfind(|c| cross.is_some() || !c.cross)
        .map(|c| c.step.to_owned());
    *SINK.lock().map_err(|e| anyhow::anyhow!("{e}"))? =
        Some(Sink::new(folders.clone(), keep.to_owned(), cross));
    let o = super::synth::Options {
        variants: vec![variant.to_owned()],
        max_cells: u64::MAX,
        max_size: "no limit".to_owned(),
        cpu_limit_s: Some(CPU_LIMIT_S),
        to: last,
        profile: None,
        equiv: Some(super::synth::EquivRun {
            time_s: None,
            table,
        }),
        kit: super::kit::Kit::SKY130,
        threads,
        buffering: super::synth::Buffering::Full,
        extra_sets: Vec::new(),
        period_ps: None,
        signoff: false,
    };
    let load = load_average();
    let logs = super::synth::run(root, &o);
    let taken = take().context("the sink of the run is gone")?;
    if let Ok(l) = &logs {
        let _ = std::fs::remove_dir_all(l);
    }
    logs.with_context(|| format!("{variant}: the flow"))?;
    print!("{}", cost_table(variant, threads, &taken.steps));
    println!("  load average at the start: {load}");
    Ok((
        VariantRecord {
            fault: taken.fault,
            checks: taken.checks,
        },
        taken.errors,
    ))
}

/// The arguments of the command.
pub(crate) struct Args<'a> {
    pub threads: u32,
    pub variants: &'a [String],
    pub out: Option<&'a Path>,
    pub against: Option<&'a Path>,
    pub cross: Option<&'a Path>,
    pub same_build: super::identity::SameBuild,
    pub replace: Option<&'a Path>,
}

/// Fails for an option of the flow points that `--equiv` does not use: it would do nothing, and
/// a run that looks as if it had compared more than it did is worse than an error.
pub(crate) fn refuse_other_options(a: &super::identity::Args) -> Result<()> {
    let mut bad = Vec::new();
    for (given, name) in [
        (a.full, "--full"),
        (a.details.is_some(), "--details"),
        (a.cost_out.is_some(), "--cost-out"),
        (!a.help_examples, "--skip-help-examples"),
        (a.with_ibex_full, "--with-ibex-full"),
    ] {
        if given {
            bad.push(name);
        }
    }
    if !bad.is_empty() {
        bail!(
            "--equiv does not take {}: it runs the variants named by --variant (ibex.minimal or \
             ibex.full) and writes no flow record",
            bad.join(", ")
        );
    }
    Ok(())
}

/// The workers that the manifest `SC_WORKERS` (`workers.json`) names, as (name, path).
fn workers_of(manifest: &str) -> Result<Vec<(String, PathBuf)>> {
    let v: Value = serde_json::from_str(manifest).context("SC_WORKERS is no JSON")?;
    let workers = v["workers"]
        .as_object()
        .context("SC_WORKERS has no `workers`")?;
    workers
        .iter()
        .map(|(name, w)| {
            let path = w["path"]
                .as_str()
                .with_context(|| format!("worker `{name}` has no path"))?;
            Ok((name.clone(), PathBuf::from(path)))
        })
        .collect()
}

/// The binaries that this run uses: the release `siliconcraft` that cargo names, this xtask
/// binary and the workers that `SC_WORKERS` names.
fn build_of(root: &Path) -> Result<Build> {
    let hash = |p: &Path| -> Result<String> {
        Ok(sha256_hex(
            &std::fs::read(p).with_context(|| p.display().to_string())?,
        ))
    };
    let sc = crate::sc_tools::sc_binary(root)?;
    let manifest =
        std::env::var_os("SC_WORKERS").context("SC_WORKERS is not set (nix develop .#ref)")?;
    let text = std::fs::read_to_string(&manifest)
        .with_context(|| format!("{}", Path::new(&manifest).display()))?;
    let mut workers = BTreeMap::new();
    for (name, path) in workers_of(&text)? {
        workers.insert(name, hash(&path)?);
    }
    Ok(Build {
        siliconcraft: hash(&sc)?,
        xtask: hash(&std::env::current_exe().context("the path of this binary")?)?,
        workers,
    })
}

/// A record as one line per part, for the two sides of a comparison.
pub(crate) fn describe(label: &str, r: &EquivRecord) -> String {
    let workers: Vec<String> = r
        .build
        .workers
        .iter()
        .map(|(k, v)| format!("{k}={}", &v[..v.len().min(12)]))
        .collect();
    format!(
        "{label}: commit {}, {} threads, siliconcraft {}, xtask {}, workers {}",
        r.commit,
        r.threads,
        r.build.siliconcraft,
        r.build.xtask,
        workers.join(" ")
    )
}

/// The reasons why `this` and the record `other` (`label`: `--against` or `--cross`) are not two
/// builds, unless the exception is named.
pub(crate) fn not_two_builds(
    this: &EquivRecord,
    (label, other): (&str, &EquivRecord),
    allow: super::identity::SameBuild,
) -> Vec<String> {
    let mut out = Vec::new();
    for (who, r) in [("this tree", this), (label, other)] {
        if r.version != VERSION {
            out.push(format!(
                "{who}: the record has version {} and this command writes {VERSION}",
                r.version
            ));
        }
        if r.build.siliconcraft.is_empty() {
            out.push(format!("{who}: the record names no binary"));
        }
        if r.commit.strip_suffix(".dirty").is_some() && !allow.dirty {
            out.push(format!(
                "{who}: the tree has changes to tracked files (`{}`), so the build cannot be found \
                 again (--allow-dirty)",
                r.commit
            ));
        }
    }
    let plain = |c: &str| c.trim_end_matches(".dirty").to_owned();
    if plain(&this.commit) == plain(&other.commit) && !allow.same {
        out.push(format!(
            "{label}: the same commit `{}` as this tree (--allow-same-build)",
            plain(&this.commit)
        ));
    }
    if this.build.siliconcraft == other.build.siliconcraft && !allow.same {
        out.push(format!(
            "{label}: the same `siliconcraft` binary ({}) as this build (--allow-same-build)",
            this.build.siliconcraft
        ));
    }
    out
}

/// The same folder or file, by path or by what the path names.
fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// Fails when `--out` is the record of `--against` or `--cross` (or its folder of files): the run
/// would replace what it is compared with.
fn refuse_out_of_the_inputs(args: &Args<'_>) -> Result<()> {
    let Some(out) = args.out else {
        return Ok(());
    };
    for (other, name) in [(args.against, "--against"), (args.cross, "--cross")] {
        if other.is_some_and(|o| same_path(o, out) || same_path(&files_dir(o), &files_dir(out))) {
            bail!(
                "--out is the file of {name}: the record would replace the one it is compared with"
            );
        }
    }
    Ok(())
}

/// The folders of a run, made: a temporary folder below `root/out` (it goes away with the run),
/// the folder of the normalised files (`FILE.files`, or a folder in the temporary one) and the
/// run folder of the flow.
fn make_folders(
    root: &Path,
    out: Option<&Path>,
) -> Result<(tempfile::TempDir, PathBuf, tempfile::TempDir)> {
    std::fs::create_dir_all(root.join("out")).context("the folder out")?;
    let temp = tempfile::Builder::new()
        .prefix("identity-equiv-")
        .tempdir_in(root.join("out"))
        .context("the folder of the files of the run")?;
    let files = out.map_or_else(|| temp.path().join("record.files"), files_dir);
    std::fs::create_dir_all(&files).with_context(|| files.display().to_string())?;
    let run = tempfile::Builder::new()
        .prefix("identity-")
        .tempdir_in(root.join("out"))
        .context("the run folder")?;
    Ok((temp, files, run))
}

/// The records of the other builds and the folders of their files.
type Side = Option<(EquivRecord, PathBuf)>;

/// The differences of the new record from `--against` and `--cross`. With replacements the
/// comparison is printed without them, then made again with them and the uses are printed.
fn differences_of(
    (against, cross): (&Side, &Side),
    (record, files): (&EquivRecord, &Path),
    rep: &Replacements,
) -> Vec<String> {
    let compared = |rep: &Replacements| -> Vec<String> {
        let mut d = Vec::new();
        if let Some((base, base_files)) = against {
            d.extend(compare((base, base_files), (record, files), rep));
        }
        if let Some((base, base_files)) = cross {
            d.extend(compare_cross((base, base_files), (record, files), rep));
        }
        d
    };
    if rep.is_empty() {
        return compared(rep);
    }
    let raw = compared(&Replacements::none());
    println!(
        "without the replacements: {} lines of differences",
        raw.len()
    );
    for l in &raw {
        println!("  {l}");
    }
    let after = compared(rep);
    for l in rep.report() {
        println!("{l}");
    }
    println!(
        "after the replacements: {} lines of differences",
        after.len()
    );
    after
}

/// The variants to run (the default one when none is named), checked against the known ones, and
/// the checks of the other arguments.
fn checked_variants(args: &Args<'_>) -> Result<Vec<String>> {
    let variants: Vec<String> = if args.variants.is_empty() {
        vec![DEFAULT_VARIANT.to_owned()]
    } else {
        args.variants.to_vec()
    };
    for v in &variants {
        if !VARIANTS.contains(&v.as_str()) {
            bail!("--equiv takes {} and not `{v}`", VARIANTS.join(" or "));
        }
    }
    if args.threads == 0 {
        bail!("--threads must be 1 or more");
    }
    refuse_out_of_the_inputs(args)?;
    Ok(variants)
}

/// The records of `--against` and `--cross` and the replacements of `--replace`.
fn load_inputs(args: &Args<'_>) -> Result<(Side, Side, Replacements)> {
    let side = |p: Option<&Path>| -> Result<Side> {
        p.map(|p| super::identity::load(p).map(|r| (r, files_dir(p))))
            .transpose()
    };
    let against = side(args.against)?;
    let cross = side(args.cross)?;
    let rep = match args.replace {
        Some(p) => Replacements::parse(
            &std::fs::read_to_string(p).with_context(|| p.display().to_string())?,
        )?,
        None => Replacements::none(),
    };
    Ok((against, cross, rep))
}

/// Prints this build and the other ones, and fails when one of them is not another build.
fn describe_builds(
    record: &EquivRecord,
    (against, cross): (&Side, &Side),
    same: SameBuild,
) -> Result<()> {
    println!("{}", describe("this build", record));
    let mut refused = Vec::new();
    for (other, label) in [(against, "--against"), (cross, "--cross")] {
        if let Some((r, _)) = other {
            println!("{}", describe(label, r));
            refused.extend(not_two_builds(record, (label, r), same));
        }
    }
    super::identity::fail_on(&refused, "these are not two builds")
}

/// The closing line of a run that found no difference.
fn print_summary(record: &EquivRecord, against: &Side, cross: &Side) {
    println!(
        "identity --equiv: {} variants, every check decided as required{}{}",
        record.variants.len(),
        if against.is_some() {
            ", digests equal to the record"
        } else {
            ""
        },
        if cross.is_some() {
            ", crossed checks equal"
        } else {
            ""
        },
    );
}

/// Runs the flow and the checks for each variant, and stores and compares what they wrote.
pub(crate) fn run(root: &Path, args: &Args<'_>) -> Result<()> {
    let variants = checked_variants(args)?;
    let (against, cross, rep) = load_inputs(args)?;
    let mut record = EquivRecord {
        version: VERSION,
        commit: super::identity::commit(root),
        threads: args.threads,
        build: build_of(root)?,
        variants: BTreeMap::new(),
    };
    describe_builds(&record, (&against, &cross), args.same_build)?;
    let (_temp, files, run) = make_folders(root, args.out)?;
    let folders = Folders::of(run.path(), root);
    let mut diffs = Vec::new();
    for variant in &variants {
        let cross_dir = cross.as_ref().map(|(_, d)| d.join(variant));
        let keep = files.join(variant);
        let (rec, errors) = run_variant(root, variant, args.threads, &folders, &keep, cross_dir)?;
        diffs.extend(errors.into_iter().map(|e| format!("{variant}: {e}")));
        record.variants.insert(variant.clone(), rec);
    }
    if let Some(p) = args.out {
        super::identity::store(p, &record)?;
        println!("wrote {} (files in {})", p.display(), files.display());
    }
    diffs.extend(differences_of((&against, &cross), (&record, &files), &rep));
    super::identity::fail_on(&diffs, "the equivalence identity check found differences")?;
    print_summary(&record, &against, &cross);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    fn netlist_check() -> &'static Check {
        &CHECKS[0]
    }

    fn fault_check() -> &'static Check {
        &CHECKS[2]
    }

    /// The files of a check folder that ends `status`, each with its own text.
    fn write_check(dir: &Path, status: &str, frontend: bool) {
        let put = |rel: &str, text: &[u8]| {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        put(
            "equiv/verdict.json",
            format!(
                r#"{{"status":"{status}","counts":{{"outputs":4,"proved":4,"different":0}},"input_hashes":{{"ast":"a1","bundle":"b1","netlist":"n1"}}}}"#
            )
            .as_bytes(),
        );
        put(
            "equiv/stats.json",
            br#"{"counts":[{"n":3,"name":"bads"}],"load_average":"1.0 2.0 3.0","peak_rss_bytes":123,"sat_calls":7}"#,
        );
        put("bundle.json", b"{\"files\":[]}\n");
        put("equiv/report.txt", b"the report\nsecond line\n");
        put("equiv/points.tsv", b"a\t1\nb\t2\n");
        put("equiv/cert/checker.log", b"checked\n");
        put("equiv/cover/run0.witness", b"0\n");
        if frontend {
            put("word.golden.txt", b"module top\n  x = y\n");
        }
        if status == "equivalent" {
            put("equiv/cert/step.aig", b"aig 3 1 0 1 2\n\x01\x02\x03\x04");
            put("equiv/cert/step.claims", b"claim 1\nclaim 2\n");
            put("equiv/cert/cones.cert", b"cert\x00\x01\x02\n");
            put("equiv/cover/cover.aig", b"aag 1 0 0 0 0\n");
        } else {
            put("equiv/cert/model.aig", b"aag 2 0 0 0 0\n");
            put("equiv/cex/b0.clocks", b"posedge\n");
            put("equiv/cex/b0.witness", b"0\n1\n");
            put("equiv/cex/b0.vcd", b"$timescale 1ns $end\n#0\n");
            put("equiv/cex/b0.confirm", b"confirmed\n");
        }
    }

    fn digest(check: &Check, dir: &Path) -> Result<CheckDigest> {
        digest_dir(check, dir, &Folders::default(), &[], None)
    }

    fn ok_dir(status: &str) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        write_check(t.path(), status, false);
        t
    }

    #[test]
    fn a_changed_byte_in_each_kind_of_file_is_found_and_named() {
        let base = ok_dir("equivalent");
        let a = digest(netlist_check(), base.path()).unwrap();
        // Every file of the folder, text or binary, JSON or not.
        for rel in a.files.keys() {
            let other = ok_dir("equivalent");
            let p = other.path().join(rel);
            let mut bytes = std::fs::read(&p).unwrap();
            // A JSON file keeps its syntax: its values change, not a byte.
            let json = [
                ("equiv/verdict.json", "\"proved\":4", "\"proved\":5"),
                ("equiv/stats.json", "\"sat_calls\":7", "\"sat_calls\":8"),
                ("bundle.json", "files", "filez"),
            ];
            if let Some((_, from, to)) = json.iter().find(|j| j.0 == rel) {
                let text = String::from_utf8(bytes).unwrap();
                assert!(text.contains(from), "{rel}");
                bytes = text.replacen(from, to, 1).into_bytes();
            } else {
                let last = bytes.len() - 2;
                bytes[last] ^= 0x01;
            }
            std::fs::write(&p, bytes).unwrap();
            let b = digest(netlist_check(), other.path()).unwrap();
            let lines = compare_checks(
                ("netlist", &a, base.path()),
                ("netlist", &b, other.path()),
                &Replacements::none(),
            );
            assert!(
                lines
                    .iter()
                    .any(|l| l.contains(&format!("`{rel}` differs"))),
                "{rel}: {lines:?}"
            );
            // One file is named (the counts of a verdict are named too).
            assert_eq!(
                lines.iter().filter(|l| l.contains("the file")).count(),
                1,
                "{rel}: {lines:?}"
            );
        }
        // The files of a check that ends `different`, the traces included.
        let base = ok_dir("different");
        let a = digest(fault_check(), base.path()).unwrap();
        for rel in a.files.keys().filter(|f| f.starts_with("equiv/cex/")) {
            let other = ok_dir("different");
            std::fs::write(other.path().join(rel), b"changed\n").unwrap();
            let b = digest(fault_check(), other.path()).unwrap();
            let lines = compare_checks(
                ("fault", &a, base.path()),
                ("fault", &b, other.path()),
                &Replacements::none(),
            );
            assert!(lines.iter().any(|l| l.contains(rel)), "{rel}: {lines:?}");
        }
    }

    #[test]
    fn every_difference_of_a_file_is_shown_by_line_key_or_byte() {
        // Every line, not the first only.
        let (n, l) = differences(b"a\nb\nc\nd\n", b"a\nx\nc\ny\nz\n");
        assert_eq!(n, 3);
        assert_eq!(
            l,
            [
                "line 2: `b` and `x`",
                "line 4: `d` and `y`",
                "line 5: `<end>` and `z`"
            ]
        );
        // A one-line JSON text by key, with the column and a window around it.
        let a = br#"{"input_hashes":{"ast":"aaaa","bundle":"bbbb"},"n":1}"#;
        let b = br#"{"input_hashes":{"ast":"cccc","bundle":"bbbb"},"n":2}"#;
        let (n, l) = differences(a, b);
        assert_eq!(n, 2, "{l:?}");
        assert!(
            l[0].starts_with("key `input_hashes.ast`: \"aaaa\" and \"cccc\", column 18 of 53:"),
            "{l:?}"
        );
        assert!(
            l[0].contains("`{\"input_hashes\":{\"ast\":\"aaaa\""),
            "{l:?}"
        );
        assert!(l[1].starts_with("key `n`: 1 and 2"), "{l:?}");
        // A key that only one side has.
        let (n, l) = differences(br#"{"a":1}"#, br#"{"a":1,"b":2}"#);
        assert_eq!((n, l[0].as_str()), (1, "key `b`: <absent> and 2"));
        // Bytes: every run, with the first eight bytes of each side.
        let (n, l) = differences(&[0, 1, 2, 0xff, 4, 5], &[0, 1, 3, 0xff, 9, 9]);
        assert_eq!(n, 3);
        assert_eq!(
            l,
            [
                "bytes 2..2 of 6 and 6: `02 ff 04 05` and `03 ff 09 09`",
                "bytes 4..5 of 6 and 6: `04 05` and `09 09`"
            ]
        );
    }

    #[test]
    fn the_difference_shows_the_line_from_the_kept_texts() {
        let (a_dir, b_dir) = (ok_dir("equivalent"), ok_dir("equivalent"));
        std::fs::write(b_dir.path().join("equiv/points.tsv"), b"a\t1\nb\t9\n").unwrap();
        let a = digest(netlist_check(), a_dir.path()).unwrap();
        let b = digest(netlist_check(), b_dir.path()).unwrap();
        let lines = compare_checks(
            ("n", &a, a_dir.path()),
            ("n", &b, b_dir.path()),
            &Replacements::none(),
        );
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].contains("`equiv/points.tsv` differs: 1 differences"),
            "{lines:?}"
        );
        assert!(lines[1].contains("line 2: `b\t2` and `b\t9`"), "{lines:?}");
    }

    #[test]
    fn a_crossed_check_that_only_one_record_has_is_no_difference_but_another_check_is() {
        let d = digest(netlist_check(), ok_dir("equivalent").path()).unwrap();
        let rec = |names: &[&str]| EquivRecord {
            version: VERSION,
            commit: String::new(),
            threads: 1,
            build: Build::default(),
            variants: BTreeMap::from([(
                "v".to_owned(),
                VariantRecord {
                    fault: String::new(),
                    checks: names.iter().map(|k| ((*k).to_owned(), d.clone())).collect(),
                },
            )]),
        };
        let t = tempfile::tempdir().unwrap();
        let (plain, crossed) = (rec(&["netlist"]), rec(&["netlist", "cross"]));
        assert_eq!(
            compare(
                (&plain, t.path()),
                (&crossed, t.path()),
                &Replacements::none()
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            compare(
                (&crossed, t.path()),
                (&plain, t.path()),
                &Replacements::none()
            ),
            Vec::<String>::new()
        );
        let other = rec(&["netlist", "frontend"]);
        assert_eq!(
            compare(
                (&plain, t.path()),
                (&other, t.path()),
                &Replacements::none()
            ),
            ["v/frontend: not in the record"]
        );
    }

    #[test]
    fn a_file_that_is_missing_or_new_is_a_difference() {
        let (a_dir, b_dir) = (ok_dir("equivalent"), ok_dir("equivalent"));
        std::fs::write(b_dir.path().join("equiv/extra.txt"), "x").unwrap();
        let a = digest(netlist_check(), a_dir.path()).unwrap();
        let b = digest(netlist_check(), b_dir.path()).unwrap();
        let l = compare_checks(
            ("n", &a, a_dir.path()),
            ("n", &b, b_dir.path()),
            &Replacements::none(),
        );
        assert_eq!(l, ["n: the file `equiv/extra.txt` is new"]);
        let l = compare_checks(
            ("n", &b, b_dir.path()),
            ("n", &a, a_dir.path()),
            &Replacements::none(),
        );
        assert_eq!(l, ["n: the file `equiv/extra.txt` is missing"]);
    }

    #[test]
    fn a_missing_file_fails_the_run() {
        // Each required file, for each status of the check.
        for (status, frontend) in [
            ("equivalent", false),
            ("equivalent", true),
            ("different", false),
        ] {
            let t = tempfile::tempdir().unwrap();
            write_check(t.path(), status, frontend);
            let check = if frontend {
                &CHECKS[1]
            } else {
                netlist_check()
            };
            let mut names = Vec::new();
            walk(t.path(), t.path(), &mut names).unwrap();
            let needed: Vec<&str> = REQUIRED
                .iter()
                .copied()
                .chain(if status == "equivalent" {
                    REQUIRED_EQUIVALENT.to_vec()
                } else {
                    vec![
                        "equiv/cert/model.aig",
                        "equiv/cex/b0.witness",
                        "equiv/cex/b0.vcd",
                        "equiv/cex/b0.confirm",
                        "equiv/cex/b0.clocks",
                    ]
                })
                .chain(if frontend {
                    REQUIRED_FRONTEND.to_vec()
                } else {
                    vec![]
                })
                .collect();
            for rel in needed {
                let u = tempfile::tempdir().unwrap();
                write_check(u.path(), status, frontend);
                std::fs::remove_file(u.path().join(rel)).unwrap();
                let e = digest(check, u.path());
                if rel == "equiv/verdict.json" {
                    assert!(format!("{:#}", e.unwrap_err()).contains("verdict.json"));
                } else {
                    let e = format!("{:#}", e.unwrap_err());
                    assert!(
                        e.contains("did not write") || e.contains("wrote no"),
                        "{status} {rel}: {e}"
                    );
                }
            }
        }
        assert!(digest(netlist_check(), Path::new("/nonexistent/x")).is_err());
    }

    #[test]
    fn an_excluded_field_does_not_matter_and_any_other_does() {
        let (a_dir, b_dir) = (ok_dir("equivalent"), ok_dir("equivalent"));
        std::fs::write(
            b_dir.path().join("equiv/stats.json"),
            br#"{"counts":[{"n":3,"name":"bads"}],"load_average":"9.0 9.0 9.0","peak_rss_bytes":999999,"sat_calls":7}"#,
        )
        .unwrap();
        let a = digest(netlist_check(), a_dir.path()).unwrap();
        let b = digest(netlist_check(), b_dir.path()).unwrap();
        assert_eq!(a, b);
        std::fs::write(
            b_dir.path().join("equiv/stats.json"),
            br#"{"counts":[{"n":3,"name":"bads"}],"load_average":"9.0 9.0 9.0","peak_rss_bytes":1,"sat_calls":8}"#,
        )
        .unwrap();
        let b = digest(netlist_check(), b_dir.path()).unwrap();
        assert_ne!(a, b);
        // Every entry of the list names a reason.
        assert!(EXCLUDED_KEYS.iter().all(|(_, _, why)| !why.is_empty()));
    }

    #[test]
    fn the_paths_of_a_run_do_not_change_the_digest() {
        let digest_in = |logs: &str| {
            let t = ok_dir("equivalent");
            std::fs::write(
                t.path().join("equiv/report.txt"),
                format!("read {logs}/ibex/flow.sdc\n"),
            )
            .unwrap();
            let f = Folders {
                logs: PathBuf::from(logs),
                root: PathBuf::from("/w"),
                ..Folders::default()
            };
            digest_dir(netlist_check(), t.path(), &f, &[], None).unwrap()
        };
        assert_eq!(
            digest_in("/a/out/identity-x"),
            digest_in("/longer/out/identity-yy")
        );
    }

    fn ended(status: &str, code: Option<&str>) -> Outcome {
        Outcome {
            status: status.to_owned(),
            code: code.map(str::to_owned),
            first_error: code.map(|c| format!("error[{c}]: the check said so")),
        }
    }

    fn ok() -> Outcome {
        ended("ok", None)
    }

    fn different() -> Outcome {
        ended("error", Some(DIFFERENT_CODE))
    }

    #[test]
    fn the_negative_control_fails_when_the_verdict_is_equivalent() {
        let eq = digest(netlist_check(), ok_dir("equivalent").path()).unwrap();
        let e = judge(fault_check(), &eq, Some(&different()))
            .unwrap_err()
            .to_string();
        assert!(e.contains("negative control was not found"), "{e}");
        let diff = digest(fault_check(), ok_dir("different").path()).unwrap();
        judge(fault_check(), &diff, Some(&different())).unwrap();
        // And the other way: a real check that finds a difference fails.
        let e = judge(netlist_check(), &diff, Some(&ok()))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("must end `equivalent` and ended `different`"),
            "{e}"
        );
    }

    #[test]
    fn an_undecided_result_is_never_equal() {
        let t = tempfile::tempdir().unwrap();
        write_check(t.path(), "undecided", false);
        // Its files are the ones of a check that ends equivalent but for the certificate.
        let d = digest(netlist_check(), t.path()).unwrap();
        for (c, o) in [(netlist_check(), ok()), (fault_check(), different())] {
            let e = judge(c, &d, Some(&o)).unwrap_err().to_string();
            assert!(
                e.contains("never counted as equal") && e.contains("undecided"),
                "{e}"
            );
        }
    }

    #[test]
    fn a_step_that_wrote_good_files_and_then_failed_fails_the_run() {
        let eq = digest(netlist_check(), ok_dir("equivalent").path()).unwrap();
        let diff = digest(fault_check(), ok_dir("different").path()).unwrap();
        // `equivalent` needs a step that ended `ok`.
        for bad in [
            ended("crash", None),
            ended("timeout", None),
            ended("memory_cap", None),
            ended("error", Some("EQV0001")),
        ] {
            let e = judge(netlist_check(), &eq, Some(&bad))
                .unwrap_err()
                .to_string();
            assert!(e.contains("must end with `ok`"), "{bad:?}: {e}");
        }
        // `different` needs exactly the plain error EQV0002: not a crash, a limit, another code
        // or a step that ended `ok`.
        for bad in [
            ended("crash", None),
            ended("timeout", None),
            ended("error", Some("EQV0001")),
            ended("error", None),
            ok(),
        ] {
            let e = judge(fault_check(), &diff, Some(&bad))
                .unwrap_err()
                .to_string();
            assert!(e.contains("the plain error EQV0002"), "{bad:?}: {e}");
        }
        judge(netlist_check(), &eq, Some(&ok())).unwrap();
        judge(fault_check(), &diff, Some(&different())).unwrap();
        // A step that never ran.
        let e = judge(netlist_check(), &eq, None).unwrap_err().to_string();
        assert!(e.contains("the step did not run"), "{e}");
    }

    const NETLIST_TEXT: &str = concat!(
        "module m (a, b, outputs_o);\n",
        "  input a;\n",
        "  output [1:0] outputs_o;\n",
        "  sky130_fd_sc_hd__xor2_1 u0  (\n    .A(a),\n    .B(b),\n    .X(n1)\n  );\n",
        "  sky130_fd_sc_hd__dfxtp_1 u1  (\n    .D(n1),\n    .Q(outputs_o[1])\n  );\n",
        "  sky130_fd_sc_hd__nand2_1 u2  (\n    .A(a),\n    .B(n1),\n    .Y(outputs_o[0])\n  );\n",
        "  sky130_fd_sc_hd__nor2_1 u3  (\n    .A(a),\n    .B(b),\n    .Y(outputs_o[2])\n  );\n",
        "endmodule\n",
    );

    #[test]
    fn the_seeded_fault_is_the_first_gate_that_drives_an_output_and_is_chosen_by_the_text() {
        let (text, what) = seed_fault(NETLIST_TEXT).unwrap();
        // Not the `xor2_1` that feeds no port, not the flop: the first `nand2_1` at a port.
        assert!(text.contains(
            "sky130_fd_sc_hd__and2_1 u2  (\n    .A(a),\n    .B(n1),\n    .X(outputs_o[0])\n  );"
        ));
        assert!(text.contains("sky130_fd_sc_hd__xor2_1 u0") && text.contains("nor2_1 u3"));
        assert_eq!(text.len(), NETLIST_TEXT.len() - 1, "{text}");
        assert_eq!(
            what,
            "u2: nand2_1 -> and2_1, output pin Y -> X, connection .Y(outputs_o[0])"
        );
        assert_eq!(seed_fault(NETLIST_TEXT).unwrap(), (text, what));
        // A netlist whose gates drive no port has no fault to seed.
        let e = seed_fault("  sky130_fd_sc_hd__xor2_1 u0  (\n    .X(n1)\n  );\n").unwrap_err();
        assert!(
            e.to_string().contains("drives a bit of an output port"),
            "{e}"
        );
    }

    #[test]
    fn the_flow_gets_a_step_for_each_check_with_the_inputs_of_the_other_build() {
        let t = tempfile::tempdir().unwrap();
        let sink = |cross: Option<PathBuf>| {
            *SINK.lock().unwrap() =
                Some(Sink::new(Folders::default(), t.path().join("keep"), cross));
        };
        sink(None);
        let libs = [PathBuf::from("/lib/a.lib")];
        let text = extra_steps_text("top", &libs, None).unwrap();
        assert_eq!(text.matches("[[step]]").count(), 2, "{text}");
        assert!(text.contains("command = \"equiv.frontend\""), "{text}");
        assert!(text.contains("netlist = \"out/netlist-fault.v\""), "{text}");
        assert!(!text.contains("/other"), "{text}");
        assert!(keeps_going("equiv_fault") && !keeps_going("verilog"));
        assert_eq!(extra_step_names(), ["equiv_frontend", "equiv_fault"]);
        sink(Some(PathBuf::from("/other/files/v")));
        let text = extra_steps_text("top", &libs, None).unwrap();
        assert_eq!(text.matches("[[step]]").count(), 4, "{text}");
        assert!(
            text.contains("netlist = \"/other/files/v/netlist.v\""),
            "{text}"
        );
        assert!(
            text.contains("netlist = \"/other/files/v/netlist-fault.v\""),
            "{text}"
        );
        assert!(
            text.contains("record = \"/other/files/v/equiv-record\""),
            "{text}"
        );
        take();
    }

    #[test]
    fn a_fault_that_is_not_seeded_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("out")).unwrap();
        std::fs::write(t.path().join("out").join(NETLIST), "module m; endmodule\n").unwrap();
        *SINK.lock().unwrap() = Some(Sink::new(Folders::default(), t.path().join("keep"), None));
        before_step("equiv_fault", t.path());
        let taken = take().unwrap();
        assert!(
            taken
                .errors
                .iter()
                .any(|e| e.contains("drives a bit of an output port")),
            "{:?}",
            taken.errors
        );
        assert!(!t.path().join("out").join(FAULT_NETLIST).exists());
    }

    #[test]
    fn the_steps_of_the_checks_follow_equiv_and_the_cross_ones_need_a_record() {
        let names = |cross: bool| -> Vec<&str> { active(cross).map(|c| c.step).collect() };
        assert_eq!(names(false), ["equiv", "equiv_frontend", "equiv_fault"]);
        assert_eq!(names(true).len(), 5);
        // No sink, no extra step and no keeping going.
        assert_eq!(extra_step_names(), Vec::<&str>::new());
        assert!(own_flow("equiv_fault", Path::new("/nonexistent")).is_none());
        assert!(!keeps_going("equiv"));
    }

    #[test]
    fn the_flow_of_a_check_has_the_steps_before_it_and_no_other_check() {
        let flow = "knob = 1\n[[step]]\npath = \"a\"\n\n[[step]]\npath = \"equiv\"\n\n\
                    [[step]]\npath = \"equiv_frontend\"\n\n[[step]]\npath = \"equiv_fault\"\n";
        let (got, pred) = flow_of(flow, "equiv_fault").unwrap();
        assert_eq!(pred, "a");
        assert!(got.starts_with("knob = 1\n"));
        assert!(got.contains("\"a\"") && got.contains("\"equiv_fault\""));
        assert!(!got.contains("equiv_frontend") && !got.contains("\"equiv\""));
        assert!(flow_of(flow, "equiv_cross").is_err());
    }

    #[test]
    fn the_crossed_checks_are_compared_with_the_netlist_and_the_fault_of_the_other_build() {
        let (n, f) = (ok_dir("equivalent"), ok_dir("different"));
        let (dn, df) = (
            digest(netlist_check(), n.path()).unwrap(),
            digest(fault_check(), f.path()).unwrap(),
        );
        let mk = |names: [(&str, &CheckDigest); 2]| EquivRecord {
            version: VERSION,
            commit: String::new(),
            threads: 1,
            build: Build::default(),
            variants: BTreeMap::from([(
                "v".to_owned(),
                VariantRecord {
                    fault: String::new(),
                    checks: names.map(|(k, d)| (k.to_owned(), d.clone())).into(),
                },
            )]),
        };
        let base = mk([("netlist", &dn), ("fault", &df)]);
        let new = mk([("cross", &dn), ("cross_fault", &df)]);
        let t = tempfile::tempdir().unwrap();
        let files = t.path();
        for (src, name) in [
            (n.path(), "netlist"),
            (f.path(), "fault"),
            (n.path(), "cross"),
            (f.path(), "cross_fault"),
        ] {
            copy_dir(src, &files.join("v").join(name));
        }
        assert_eq!(
            compare_cross((&base, files), (&new, files), &Replacements::none()),
            Vec::<String>::new()
        );
        // A crossed check that ends with other bytes is found.
        std::fs::write(files.join("v/cross/equiv/points.tsv"), b"a\t1\nb\t3\n").unwrap();
        let mut other = dn.clone();
        other.files.get_mut("equiv/points.tsv").unwrap().sha256 = "x".into();
        let new = mk([("cross", &other), ("cross_fault", &df)]);
        let l = compare_cross((&base, files), (&new, files), &Replacements::none());
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(
            l[0].contains("v/cross: the file `equiv/points.tsv` differs"),
            "{l:?}"
        );
        assert!(l[1].contains("line 2: `b\t2` and `b\t3`"), "{l:?}");
    }

    /// A record with one variant `v` and the given checks and fault text.
    fn record_of(fault: &str, checks: &[(&str, &CheckDigest)]) -> EquivRecord {
        EquivRecord {
            version: VERSION,
            commit: "a".repeat(40),
            threads: 1,
            build: Build {
                siliconcraft: "sc-a".to_owned(),
                xtask: "x-a".to_owned(),
                workers: BTreeMap::new(),
            },
            variants: BTreeMap::from([(
                "v".to_owned(),
                VariantRecord {
                    fault: fault.to_owned(),
                    checks: checks
                        .iter()
                        .map(|(k, d)| ((*k).to_owned(), (*d).clone()))
                        .collect(),
                },
            )]),
        }
    }

    #[test]
    fn a_changed_fault_text_and_a_variant_that_did_not_run_are_differences() {
        let d = digest(netlist_check(), ok_dir("equivalent").path()).unwrap();
        let t = tempfile::tempdir().unwrap();
        let none = Replacements::none();
        let base = record_of("u2: nand2_1 -> and2_1", &[("netlist", &d)]);
        let same = record_of("u2: nand2_1 -> and2_1", &[("netlist", &d)]);
        assert_eq!(
            compare((&base, t.path()), (&same, t.path()), &none),
            Vec::<String>::new()
        );
        let other = record_of("u7: nor2_1 -> or2_1", &[("netlist", &d)]);
        let l = compare((&base, t.path()), (&other, t.path()), &none);
        assert_eq!(
            l,
            [
                "v: the seeded fault is `u7: nor2_1 -> or2_1` and was `u2: nand2_1 -> and2_1` in the record"
            ]
        );
        // A variant of the record that this run did not run; and one that the record lacks.
        let mut empty = record_of("", &[]);
        empty.variants.clear();
        assert_eq!(
            compare((&base, t.path()), (&empty, t.path()), &none),
            ["v: not run"]
        );
        assert_eq!(
            compare((&empty, t.path()), (&base, t.path()), &none),
            ["v: not in the record"]
        );
        // A check of the record that this run did not run.
        let fewer = record_of("u2: nand2_1 -> and2_1", &[]);
        assert_eq!(
            compare((&base, t.path()), (&fewer, t.path()), &none),
            ["v/netlist: not run"]
        );
    }

    #[test]
    fn a_changed_input_hash_of_the_verdict_is_named_by_its_key() {
        let (a_dir, b_dir) = (ok_dir("equivalent"), ok_dir("equivalent"));
        let text = std::fs::read_to_string(b_dir.path().join("equiv/verdict.json")).unwrap();
        assert!(text.contains("\"ast\":\"a1\""));
        std::fs::write(
            b_dir.path().join("equiv/verdict.json"),
            text.replace("\"ast\":\"a1\"", "\"ast\":\"a2\""),
        )
        .unwrap();
        let a = digest(netlist_check(), a_dir.path()).unwrap();
        let b = digest(netlist_check(), b_dir.path()).unwrap();
        let l = compare_checks(
            ("n", &a, a_dir.path()),
            ("n", &b, b_dir.path()),
            &Replacements::none(),
        );
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(
            l[0].contains("`equiv/verdict.json` differs: 1 differences"),
            "{l:?}"
        );
        assert!(
            l[1].contains("key `input_hashes.ast`: \"a1\" and \"a2\", column "),
            "{l:?}"
        );
    }

    #[test]
    fn replacements_are_applied_only_from_the_file_and_their_uses_are_counted() {
        let (a_dir, b_dir) = (ok_dir("equivalent"), ok_dir("equivalent"));
        std::fs::write(
            a_dir.path().join("equiv/report.txt"),
            "old_name a\nold_name b\nkept\n",
        )
        .unwrap();
        std::fs::write(
            b_dir.path().join("equiv/report.txt"),
            "new_name a\nnew_name b\nkept\n",
        )
        .unwrap();
        let a = digest(netlist_check(), a_dir.path()).unwrap();
        let b = digest(netlist_check(), b_dir.path()).unwrap();
        let args = |rep: &Replacements| {
            compare_checks(("n", &a, a_dir.path()), ("n", &b, b_dir.path()), rep)
        };
        // Without the file nothing is replaced: both lines differ.
        assert_eq!(args(&Replacements::none()).len(), 3);
        let rep = Replacements::parse(
            "[[replace]]\nold = \"old_name\"\nnew = \"new_name\"\nreason = \"renamed\"\n\
             [[replace]]\nold = \"never\"\nnew = \"x\"\nreason = \"unused\"\n",
        )
        .unwrap();
        assert_eq!(args(&rep), Vec::<String>::new());
        let report = rep.report();
        assert!(report[0].contains("used 2 times"), "{report:?}");
        assert!(report[1].contains("used 0 times"), "{report:?}");
        // A replacement that does not make them equal leaves the rest.
        let part = Replacements::parse(
            "[[replace]]\nold = \"old_name a\"\nnew = \"new_name a\"\nreason = \"one\"\n",
        )
        .unwrap();
        let l = args(&part);
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(
            l[1].contains("line 2: `old_name b` and `new_name b`"),
            "{l:?}"
        );
        // A row without a reason or with an empty `old`, and an unknown key, are refused.
        for bad in [
            "[[replace]]\nold = \"a\"\nnew = \"b\"\nreason = \"\"\n",
            "[[replace]]\nold = \"\"\nnew = \"b\"\nreason = \"r\"\n",
            "[[replace]]\nold = \"a\"\nnew = \"b\"\nreason = \"r\"\nmore = 1\n",
        ] {
            assert!(Replacements::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_workers_are_read_from_the_manifest_by_name_and_path() {
        let w = workers_of(
            r#"{"format":1,"workers":{"abc":{"path":"/s/abc","version":"1"},"slang":{"path":"/s/slang"}}}"#,
        )
        .unwrap();
        assert_eq!(
            w,
            [
                ("abc".to_owned(), PathBuf::from("/s/abc")),
                ("slang".to_owned(), PathBuf::from("/s/slang"))
            ]
        );
        assert!(workers_of("{}").is_err());
        assert!(workers_of(r#"{"workers":{"abc":{}}}"#).is_err());
        assert!(workers_of("no").is_err());
    }

    #[test]
    fn a_crossed_check_has_the_step_and_folder_names_of_the_check_it_is_compared_with() {
        let t = tempfile::tempdir().unwrap();
        let events = |step: &str, dir: &str| {
            format!(
                "{{\"step\":\"{step}\",\"kind\":\"x\",\"out\":\"/w/out/{dir}/equiv/report.txt\"}}\n"
            )
        };
        let mut texts = Vec::new();
        for c in [&CHECKS[2], &CHECKS[4]] {
            let run = t.path().join(format!("run-{}", c.step));
            std::fs::create_dir_all(&run).unwrap();
            std::fs::write(run.join("events.jsonl"), events(c.step, c.dir)).unwrap();
            std::fs::write(
                t.path().join(format!("{}.log", c.step)),
                format!("{{\n  \"out_dir\": \"out/{}\"\n}}\n", c.dir),
            )
            .unwrap();
            let f = Folders::default();
            texts.push(step_files(c, t.path(), (&f, &[]), &rows).unwrap());
        }
        // `equiv_fault` and `equiv_cross_fault` give the same texts; the metrics do not carry
        // names, the events and the printed JSON do.
        assert_eq!(texts[0], texts[1]);
        assert!(String::from_utf8_lossy(&texts[1][0].1).contains("\"step\":\"equiv_fault\""));
        assert!(String::from_utf8_lossy(&texts[1][2].1).contains("out/equiv-fault\""));
        // A check that is not crossed keeps its names.
        assert_eq!(as_base(&CHECKS[1], b"equiv_frontend"), b"equiv_frontend");
    }

    #[test]
    fn a_file_with_very_many_differences_shows_the_first_ones_and_the_whole_count() {
        let (a_dir, b_dir) = (ok_dir("equivalent"), ok_dir("equivalent"));
        let lines = |n: usize, tag: &str| -> String {
            let mut t = String::new();
            for i in 0..n {
                let _ = writeln!(t, "{tag}{i}");
            }
            t
        };
        std::fs::write(
            a_dir.path().join("equiv/report.txt"),
            lines(SHOWN_PER_FILE + 7, "a"),
        )
        .unwrap();
        std::fs::write(
            b_dir.path().join("equiv/report.txt"),
            lines(SHOWN_PER_FILE + 7, "b"),
        )
        .unwrap();
        let a = digest(netlist_check(), a_dir.path()).unwrap();
        let b = digest(netlist_check(), b_dir.path()).unwrap();
        let l = compare_checks(
            ("n", &a, a_dir.path()),
            ("n", &b, b_dir.path()),
            &Replacements::none(),
        );
        assert!(
            l[0].contains(&format!("{} differences", SHOWN_PER_FILE + 7)),
            "{l:?}"
        );
        assert_eq!(l.len(), 1 + SHOWN_PER_FILE + 1, "{}", l.len());
        assert!(l.last().unwrap().contains("and 7 more lines"), "{l:?}");
    }

    fn build_record(commit: &str, sc: &str) -> EquivRecord {
        let mut r = record_of("", &[]);
        r.commit = commit.to_owned();
        r.build.siliconcraft = sc.to_owned();
        r
    }

    #[test]
    fn two_builds_are_two_different_commits_and_binaries_in_clean_trees() {
        let none = super::super::identity::SameBuild::default();
        let this = build_record("aaa", "sc-1");
        let other = build_record("bbb", "sc-2");
        assert_eq!(
            not_two_builds(&this, ("--against", &other), none),
            Vec::<String>::new()
        );
        // The same commit, with or without a dirty tree.
        let l = not_two_builds(
            &this,
            ("--against", &build_record("aaa.dirty", "sc-2")),
            none,
        );
        assert!(
            l.iter().any(|m| m.contains("the same commit `aaa`")),
            "{l:?}"
        );
        assert!(
            l.iter()
                .any(|m| m.contains("--against: the tree has changes")),
            "{l:?}"
        );
        // The same binary.
        let l = not_two_builds(&this, ("--cross", &build_record("bbb", "sc-1")), none);
        assert_eq!(l.len(), 1, "{l:?}");
        assert!(l[0].contains("the same `siliconcraft` binary"), "{l:?}");
        // This tree may not have changes either; and a record without a binary says nothing.
        let l = not_two_builds(
            &build_record("aaa.dirty", "sc-1"),
            ("--against", &other),
            none,
        );
        assert!(
            l.iter()
                .any(|m| m.starts_with("this tree: the tree has changes")),
            "{l:?}"
        );
        let l = not_two_builds(&this, ("--against", &build_record("bbb", "")), none);
        assert!(l.iter().any(|m| m.contains("names no binary")), "{l:?}");
        // The exceptions are named by the flags, one each.
        let dirty = super::super::identity::SameBuild {
            dirty: true,
            same: false,
        };
        let same = super::super::identity::SameBuild {
            dirty: false,
            same: true,
        };
        let d = build_record("bbb.dirty", "sc-2");
        assert_eq!(
            not_two_builds(&this, ("--against", &d), dirty),
            Vec::<String>::new()
        );
        assert_eq!(not_two_builds(&this, ("--against", &d), same).len(), 1);
        let s = build_record("aaa", "sc-1");
        assert_eq!(
            not_two_builds(&this, ("--against", &s), same),
            Vec::<String>::new()
        );
        assert_eq!(not_two_builds(&this, ("--against", &s), dirty).len(), 2);
        // The description names both sides with the binaries.
        let text = describe("--against", &other);
        assert!(
            text.contains("commit bbb") && text.contains("siliconcraft sc-2"),
            "{text}"
        );
    }

    type Setter = fn(&mut super::super::identity::Args);

    fn identity_args() -> super::super::identity::Args {
        super::super::identity::Args {
            threads: 8,
            variants: Vec::new(),
            full: false,
            out: None,
            against: None,
            cost_out: None,
            help_examples: true,
            equiv: true,
            cross: None,
            details: None,
            with_ibex_full: false,
            same_build: super::super::identity::SameBuild::default(),
            replace: None,
        }
    }

    #[test]
    fn the_options_of_the_flow_points_are_refused_with_equiv() {
        refuse_other_options(&identity_args()).unwrap();
        let cases: [(&str, Setter); 5] = [
            ("--full", |a| a.full = true),
            ("--details", |a| a.details = Some(PathBuf::from("d"))),
            ("--cost-out", |a| a.cost_out = Some(PathBuf::from("c"))),
            ("--skip-help-examples", |a| a.help_examples = false),
            ("--with-ibex-full", |a| a.with_ibex_full = true),
        ];
        for (name, set) in cases {
            let mut a = identity_args();
            set(&mut a);
            let e = refuse_other_options(&a).unwrap_err().to_string();
            assert!(
                e.contains(name) && e.contains("--equiv does not take"),
                "{name}: {e}"
            );
        }
    }

    fn args<'a>(out: &'a Path, against: Option<&'a Path>, cross: Option<&'a Path>) -> Args<'a> {
        Args {
            threads: 1,
            variants: &[],
            out: Some(out),
            against,
            cross,
            same_build: super::super::identity::SameBuild::default(),
            replace: None,
        }
    }

    #[test]
    fn out_may_not_be_an_input_and_its_folder_is_made() {
        let t = tempfile::tempdir().unwrap();
        let (rec, other) = (t.path().join("a.json"), t.path().join("b.json"));
        std::fs::write(&rec, "{}").unwrap();
        // The same file, by another spelling of the path too.
        let spelled = t.path().join("x/../a.json");
        std::fs::create_dir(t.path().join("x")).unwrap();
        for (against, cross) in [
            (Some(&rec), None),
            (Some(&spelled), None),
            (None, Some(&rec)),
        ] {
            let e = refuse_out_of_the_inputs(&args(
                &rec,
                against.map(PathBuf::as_path),
                cross.map(PathBuf::as_path),
            ))
            .unwrap_err()
            .to_string();
            assert!(e.contains("--out is the file of"), "{e}");
        }
        refuse_out_of_the_inputs(&args(&other, Some(&rec), Some(&rec))).unwrap();
        // The folders are made below a root that has no `out` yet, and below a record folder
        // that does not exist.
        let root = t.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let out = t.path().join("new/dir/rec.json");
        let (_temp, files, run) = make_folders(&root, Some(&out)).unwrap();
        assert_eq!(files, t.path().join("new/dir/rec.json.files"));
        assert!(files.is_dir() && run.path().is_dir());
    }

    /// The folder of a flow run that has run every check: files and the outputs of the steps.
    fn flow_work(statuses: &[(&str, &str)]) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for c in &CHECKS[..3] {
            let status = statuses
                .iter()
                .find(|s| s.0 == c.name)
                .map_or(c.expect, |s| s.1);
            write_check(
                &t.path().join("out").join(c.dir),
                status,
                c.name == "frontend",
            );
            let run = t.path().join(format!("run-{}", c.step));
            std::fs::create_dir_all(&run).unwrap();
            std::fs::write(run.join("events.jsonl"), "{\"step\":\"x\",\"meter\":1}\n").unwrap();
            std::fs::write(
                t.path().join(format!("{}.log", c.step)),
                "note: 1 line\n{\n  \"verdict\": \"x\"\n}\ndone in 3 s\n",
            )
            .unwrap();
        }
        for n in [NETLIST, FAULT_NETLIST, record_name()] {
            std::fs::write(t.path().join("out").join(n), format!("{n}\n")).unwrap();
        }
        std::fs::write(
            t.path().join("out").join(FAULT_TEXT),
            "u2: nand2_1 -> and2_1\n",
        )
        .unwrap();
        t
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "the signature of the reader of metrics.parquet"
    )]
    fn rows(_: &Path) -> Result<Vec<crate::place::ispd::Row>> {
        Ok(vec![
            ("synth.x".to_owned(), None, 1.5),
            ("analysis.timer".to_owned(), Some(2), 2.0),
        ])
    }

    fn finished(outcomes: &[(&str, Outcome)]) -> tempfile::TempDir {
        let keep = tempfile::tempdir().unwrap();
        let mut sink = Sink::new(Folders::default(), keep.path().to_owned(), None);
        for (step, o) in outcomes {
            sink.outcomes.insert((*step).to_owned(), o.clone());
        }
        *SINK.lock().unwrap() = Some(sink);
        keep
    }

    #[test]
    fn capture_digests_the_files_the_step_outputs_and_the_inputs_of_the_other_build() {
        let work = flow_work(&[]);
        let keep = finished(&[
            ("equiv", ok()),
            ("equiv_frontend", ok()),
            ("equiv_fault", different()),
        ]);
        capture_with(work.path(), &rows);
        let taken = take().unwrap();
        assert_eq!(taken.errors, Vec::<String>::new());
        assert_eq!(taken.fault, "u2: nand2_1 -> and2_1");
        assert_eq!(
            taken.checks.keys().map(String::as_str).collect::<Vec<_>>(),
            ["fault", "frontend", "netlist"]
        );
        let n = &taken.checks["netlist"];
        // The folder, the events without the meter, the metrics (the timer metric of a step
        // that crosses steps is excluded) and the printed JSON without the lines around it.
        assert!(n.files.contains_key("equiv/verdict.json"));
        let kept =
            |rel: &str| std::fs::read_to_string(keep.path().join("netlist").join(rel)).unwrap();
        assert_eq!(kept("run/events.txt"), "{\"step\":\"x\",\"meter\":1}\n");
        assert!(
            kept("run/metrics.txt").starts_with("synth.x\t-\t"),
            "{}",
            kept("run/metrics.txt")
        );
        assert!(!kept("run/metrics.txt").contains("analysis.timer"));
        assert_eq!(kept("run/output.json"), "{\n  \"verdict\": \"x\"\n}\n");
        assert_eq!(
            n.files["run/output.json"].sha256,
            sha256_hex(kept("run/output.json").as_bytes())
        );
        for f in [NETLIST, FAULT_NETLIST, record_name()] {
            assert_eq!(
                std::fs::read_to_string(keep.path().join(f)).unwrap(),
                format!("{f}\n")
            );
        }
    }

    #[test]
    fn capture_fails_a_step_that_wrote_good_files_and_crashed_or_did_not_run() {
        let work = flow_work(&[]);
        let keep = finished(&[
            ("equiv", ended("crash", None)),
            ("equiv_frontend", ok()),
            // `equiv_fault` has no outcome: it did not run.
        ]);
        capture_with(work.path(), &rows);
        let taken = take().unwrap();
        drop(keep);
        assert_eq!(taken.errors.len(), 2, "{:?}", taken.errors);
        assert!(
            taken.errors[0].contains("netlist (equiv): the step ended `crash`"),
            "{:?}",
            taken.errors
        );
        assert!(
            taken.errors[1].contains("fault (equiv_fault): the step did not run"),
            "{:?}",
            taken.errors
        );
    }

    #[test]
    fn capture_fails_a_step_without_events_and_a_wrong_verdict() {
        let work = flow_work(&[("fault", "equivalent")]);
        std::fs::remove_file(work.path().join("run-equiv_frontend/events.jsonl")).unwrap();
        let keep = finished(&[
            ("equiv", ok()),
            ("equiv_frontend", ok()),
            ("equiv_fault", different()),
        ]);
        capture_with(work.path(), &rows);
        let taken = take().unwrap();
        drop(keep);
        assert_eq!(taken.errors.len(), 2, "{:?}", taken.errors);
        assert!(
            taken.errors.iter().any(|e| e.contains("events.jsonl")),
            "{:?}",
            taken.errors
        );
        assert!(
            taken
                .errors
                .iter()
                .any(|e| e.contains("negative control was not found")),
            "{:?}",
            taken.errors
        );
    }

    fn copy_dir(from: &Path, to: &Path) {
        let mut names = Vec::new();
        walk(from, from, &mut names).unwrap();
        for n in names {
            let p = to.join(&n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::copy(from.join(&n), p).unwrap();
        }
    }
}
