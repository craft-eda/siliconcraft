//! `cargo xtask build-time`: the rebuild time of a one-line edit.
//!
//! For each point (a function in a command body of `sc-app`, or in a domain crate) the tool
//! inserts `std::hint::black_box(<n>);` as the first statement of the function, builds `siliconcraft`
//! (`cargo build -p siliconcraft --bin siliconcraft`, which includes the `sc-server` and `craft-tcl` tail) and the
//! test binaries of the crate that holds the function (`cargo nextest run -p <crate> --no-run`),
//! and restores the file. `<n>` is new on every run, so the edit changes the code generation.
//!
//! Rules (plan `.scratch/infra/plan-pass-infrastructure.md`, 10.5): the tool refuses to start
//! when a file it edits is not clean; it builds in a target folder of its own (`--target-dir`,
//! dev profile, incremental on, no `RUSTC_WRAPPER`, so the numbers do not come from a cache); a
//! warm-up build without an edit runs first and again after each restore; the median of `--runs`
//! runs is the figure and every run is in the record, with the load average at its start and
//! end. The record is JSON rows on stdout; with `--out` also in a file.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::Serialize;

/// One point: where the edit goes.
pub struct Point {
    /// The name printed in the record.
    pub name: &'static str,
    /// The crate whose test binaries are built.
    pub krate: &'static str,
    /// The file, from the workspace root.
    pub file: &'static str,
    /// Text that precedes the function in the file (an `impl` line), or `""` for the first
    /// occurrence of `func`.
    pub after: &'static str,
    /// The start of the function signature.
    pub func: &'static str,
}

/// The points: one command body per large group of `sc-app`, and one function each in the domain
/// crates `sc-timing`, `craft-db` and `sc-synth`. Each slice that moves a file rewrites its row.
pub const POINTS: &[Point] = &[
    Point {
        name: "optimize",
        krate: "sc-cmd-timing",
        file: "crates/sc-cmd-timing/src/optimize.rs",
        after: "impl Command<Ctx> for OptimizeCmd",
        func: "fn run(",
    },
    Point {
        name: "synthesize.map",
        krate: "sc-cmd-synth",
        file: "crates/sc-cmd-synth/src/map.rs",
        after: "impl Command<Ctx> for MapCmd",
        func: "fn run(",
    },
    Point {
        name: "cts.refine",
        krate: "sc-app",
        file: "crates/sc-app/src/cts/refine.rs",
        after: "impl Command<Ctx> for RefineCmd",
        func: "fn run(",
    },
    Point {
        name: "route.detailed",
        krate: "sc-app",
        file: "crates/sc-app/src/route/detailed.rs",
        after: "impl Command<Ctx> for RouteDetailedCmd",
        func: "fn run(",
    },
    Point {
        name: "place.global",
        krate: "sc-app",
        file: "crates/sc-app/src/place/global.rs",
        after: "impl Command<Ctx> for PlaceGlobalCmd",
        func: "fn run(",
    },
    Point {
        name: "timing.report",
        krate: "sc-app",
        file: "crates/sc-app/src/timing/report.rs",
        after: "impl Command<Ctx> for ReportCmd",
        func: "fn run(",
    },
    Point {
        name: "io.write_verilog",
        krate: "sc-cmd-io",
        file: "crates/sc-cmd-io/src/verilog.rs",
        after: "impl Command<Ctx> for WriteVerilogCmd",
        func: "fn run(",
    },
    Point {
        name: "design.find",
        krate: "sc-cmd-view",
        file: "crates/sc-cmd-view/src/inspect/commands.rs",
        after: "impl Command<Ctx> for FindCmd",
        func: "fn run(",
    },
    Point {
        name: "domain:sc-timing",
        krate: "sc-timing",
        file: "crates/sc-timing/src/graph/mod.rs",
        after: "",
        func: "pub fn level_verts(",
    },
    Point {
        name: "domain:craft-db",
        krate: "craft-db",
        file: "crates/craft-db/src/design.rs",
        after: "",
        func: "pub fn content_eq(",
    },
    Point {
        name: "domain:sc-synth",
        krate: "sc-synth",
        file: "crates/sc-synth/src/map/net_region.rs",
        after: "",
        func: "pub fn cover_is_current(",
    },
];

/// The text with the edit: `std::hint::black_box(n);` right after the `{` that opens the body of
/// the function of `point`.
///
/// # Errors
/// The anchor or the function is not in the text, or the function has no body.
pub fn edited(text: &str, point: &Point, n: u64) -> Result<String> {
    let start = if point.after.is_empty() {
        0
    } else {
        text.find(point.after).with_context(|| {
            format!(
                "{}: `{}` not found in {}",
                point.name, point.after, point.file
            )
        })?
    };
    let f = start
        + text[start..].find(point.func).with_context(|| {
            format!(
                "{}: `{}` not found in {}",
                point.name, point.func, point.file
            )
        })?;
    // The body opens with the first `{` at the end of a line after the signature.
    let open = f
        + text[f..]
            .find(" {\n")
            .with_context(|| format!("{}: no function body after `{}`", point.name, point.func))?
        + 2;
    let mut out = String::with_capacity(text.len() + 40);
    out.push_str(&text[..open]);
    let _ = write!(out, " std::hint::black_box({n}u64);");
    out.push_str(&text[open..]);
    Ok(out)
}

/// The median of a list of seconds (the upper middle for an even count).
#[must_use]
pub fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s.get(s.len() / 2).copied().unwrap_or(0.0)
}

#[derive(Serialize)]
struct Run {
    build_s: f64,
    test_build_s: f64,
    loadavg_start: f64,
    loadavg_end: f64,
}

#[derive(Serialize)]
pub struct Row {
    point: String,
    krate: String,
    build_s: f64,
    test_build_s: f64,
    runs: Vec<Run>,
}

fn loadavg() -> f64 {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok()))
        .unwrap_or(0.0)
}

#[allow(
    clippy::disallowed_methods,
    reason = "the time of a build is the measurement of this command"
)]
fn cargo(root: &Path, target: &Path, args: &[&str]) -> Result<f64> {
    let t = Instant::now();
    let status = Process::new("cargo")
        .args(args)
        .current_dir(root)
        .env("CARGO_TARGET_DIR", target)
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .env("CARGO_INCREMENTAL", "1")
        .status()
        .with_context(|| format!("cannot run cargo {args:?}"))?;
    if !status.success() {
        bail!("cargo {args:?} failed: {status}");
    }
    Ok(t.elapsed().as_secs_f64())
}

fn clean(root: &Path, file: &str) -> Result<bool> {
    let out = Process::new("git")
        .args(["diff", "--quiet", "--", file])
        .current_dir(root)
        .status()?;
    Ok(out.success())
}

/// Options of the command.
pub struct Options {
    pub target_dir: PathBuf,
    pub runs: usize,
    pub only: Vec<String>,
    pub out: Option<PathBuf>,
    /// The cost record (`bench/corpus/identity-cost.json`) that takes the base as `build_time`.
    pub record: Option<PathBuf>,
}

/// Runs the points.
///
/// # Errors
/// A file that is not clean, a build that fails, or an edit that does not apply.
pub fn run(root: &Path, opts: &Options) -> Result<()> {
    let points: Vec<&Point> = POINTS
        .iter()
        .filter(|p| opts.only.is_empty() || opts.only.iter().any(|o| o == p.name))
        .collect();
    if points.is_empty() {
        bail!(
            "no point matches; the points are: {}",
            POINTS.iter().map(|p| p.name).collect::<Vec<_>>().join(", ")
        );
    }
    for p in &points {
        if !clean(root, p.file)? {
            bail!("{} is not clean; commit or stash it first", p.file);
        }
    }
    std::fs::create_dir_all(&opts.target_dir)?;
    crate::claim::claim_target(root, &opts.target_dir)?;
    let target = opts.target_dir.as_path();
    let build = [
        "build",
        "-p",
        "siliconcraft",
        "--bin",
        "siliconcraft",
        "--locked",
    ];
    let mut rows = Vec::new();
    cargo(root, target, &build)?;
    let mut counter = u64::from(std::process::id()) * 1000;
    let mut warmed: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for p in points {
        let path = root.join(p.file);
        let original = std::fs::read_to_string(&path)?;
        let mut runs = Vec::new();
        // The test build of a crate starts warm: its test profile is built once, untimed.
        if warmed.insert(p.krate) {
            cargo(
                root,
                target,
                &["nextest", "run", "-p", p.krate, "--no-run", "--locked"],
            )?;
        }
        for _ in 0..opts.runs {
            counter += 1;
            let new = edited(&original, p, counter)?;
            let result = (|| -> Result<Run> {
                let loadavg_start = loadavg();
                std::fs::write(&path, &new)?;
                let build_s = cargo(root, target, &build)?;
                let test_build_s = cargo(
                    root,
                    target,
                    &["nextest", "run", "-p", p.krate, "--no-run", "--locked"],
                )?;
                Ok(Run {
                    build_s,
                    test_build_s,
                    loadavg_start,
                    loadavg_end: loadavg(),
                })
            })();
            std::fs::write(&path, &original)?;
            runs.push(result?);
            // Warm again on the restored file, untimed, so the next edit starts from a warm state.
            cargo(root, target, &build)?;
            cargo(
                root,
                target,
                &["nextest", "run", "-p", p.krate, "--no-run", "--locked"],
            )?;
        }
        let build_s = median(&runs.iter().map(|r| r.build_s).collect::<Vec<_>>());
        let test_build_s = median(&runs.iter().map(|r| r.test_build_s).collect::<Vec<_>>());
        eprintln!(
            "build-time: {}: build {build_s:.1} s, test build {test_build_s:.1} s",
            p.name
        );
        rows.push(Row {
            point: p.name.to_owned(),
            krate: p.krate.to_owned(),
            build_s,
            test_build_s,
            runs,
        });
    }
    let json = serde_json::to_string_pretty(&rows)?;
    println!("{json}");
    if let Some(out) = &opts.out {
        std::fs::write(out, format!("{json}\n"))?;
    }
    if let Some(record) = &opts.record {
        let text = std::fs::read_to_string(record)
            .with_context(|| format!("cannot read {}", record.display()))?;
        let build = base(&rows, root, &commit_of(root)?)?;
        std::fs::write(record, merged(&text, build)?)?;
        eprintln!("build-time: base written to {}", record.display());
    }
    Ok(())
}

fn commit_of(root: &Path) -> Result<String> {
    let out = Process::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The lines of the `.rs` files under `dir` (0 when the folder is missing).
fn rs_lines(dir: &Path) -> Result<u64> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(0);
    };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    let mut n = 0;
    for p in paths {
        if p.is_dir() {
            n += rs_lines(&p)?;
        } else if p.extension().is_some_and(|e| e == "rs") {
            n += std::fs::read_to_string(&p)?.lines().count() as u64;
        }
    }
    Ok(n)
}

/// The base for the cost record: the rows of the points, the median test build of the `sc-app`
/// points (`app_test_build_s`) and the lines of `sc-app` (`src` and `tests`).
fn base(rows: &[Row], root: &Path, commit: &str) -> Result<serde_json::Value> {
    let app: Vec<f64> = rows
        .iter()
        .filter(|r| r.krate == "sc-app")
        .map(|r| r.test_build_s)
        .collect();
    let lines = serde_json::json!({
        "sc_app_src": rs_lines(&root.join("crates/sc-app/src"))?,
        "sc_app_tests": rs_lines(&root.join("crates/sc-app/tests"))?,
    });
    let rows: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "point": r.point, "krate": r.krate,
                "build_s": r.build_s, "test_build_s": r.test_build_s,
                "loadavg_start": r.runs.first().map(|x| x.loadavg_start),
                "loadavg_end": r.runs.last().map(|x| x.loadavg_end),
            })
        })
        .collect();
    Ok(serde_json::json!({
        "commit": commit,
        "rows": rows,
        "app_test_build_s": median(&app),
        "lines": lines,
    }))
}

/// The text of a cost record with `build_time` set to `build`; every other key stays.
///
/// # Errors
/// The text is not a JSON object.
pub fn merged(text: &str, build: serde_json::Value) -> Result<String> {
    let mut v: serde_json::Value = serde_json::from_str(text)?;
    let Some(o) = v.as_object_mut() else {
        bail!("the cost record is not a JSON object");
    };
    o.insert("build_time".to_owned(), build);
    Ok(serde_json::to_string_pretty(&v)? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "struct A;\nimpl Command for A {\n    fn run(&self, x: u8)\n        -> Result<u8> {\n        body();\n    }\n}\nimpl Command for B {\n    fn run(&self) {\n        other();\n    }\n}\n";

    fn point(after: &'static str) -> Point {
        Point {
            name: "t",
            krate: "c",
            file: "f.rs",
            after,
            func: "fn run(",
        }
    }

    #[test]
    fn the_edit_is_the_first_statement_of_the_named_function() {
        let out = edited(TEXT, &point("impl Command for B"), 7).unwrap();
        assert!(
            out.contains("fn run(&self) { std::hint::black_box(7u64);\n        other();"),
            "{out}"
        );
        assert!(out.contains("body();"), "the other function is untouched");
        assert!(!out.contains("black_box(7u64);\n        body"), "{out}");
        let out = edited(TEXT, &point("impl Command for A"), 9).unwrap();
        assert!(
            out.contains("-> Result<u8> { std::hint::black_box(9u64);\n        body();"),
            "{out}"
        );
        // Restoring is writing the original back; the edit adds exactly one line's worth.
        assert_eq!(out.len(), TEXT.len() + " std::hint::black_box(9u64);".len());
    }

    #[test]
    fn a_missing_anchor_or_function_is_an_error() {
        assert!(edited(TEXT, &point("impl Command for C"), 1).is_err());
        let p = Point {
            func: "fn nothing(",
            ..point("")
        };
        assert!(edited(TEXT, &p, 1).is_err());
    }

    #[test]
    fn every_point_of_the_table_applies_to_its_file() {
        let root = crate::xtask_dir().parent().unwrap().to_path_buf();
        for p in POINTS {
            let text = std::fs::read_to_string(root.join(p.file))
                .unwrap_or_else(|e| panic!("{}: {e}", p.file));
            let out = edited(&text, p, 1).unwrap_or_else(|e| panic!("{e}"));
            assert!(out.len() > text.len(), "{}", p.name);
        }
    }

    #[test]
    fn merging_sets_build_time_and_keeps_the_other_keys() {
        let out = merged(
            r#"{"version":1,"rows":[{"point":"p"}]}"#,
            serde_json::json!({"app_test_build_s": 12.5}),
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["rows"][0]["point"], "p");
        assert!((v["build_time"]["app_test_build_s"].as_f64().unwrap() - 12.5).abs() < 1e-9);
        // A second merge replaces, not appends.
        let again = merged(&out, serde_json::json!({"app_test_build_s": 1.0})).unwrap();
        let v: serde_json::Value = serde_json::from_str(&again).unwrap();
        assert!((v["build_time"]["app_test_build_s"].as_f64().unwrap() - 1.0).abs() < 1e-9);
        assert!(merged("[]", serde_json::json!({})).is_err());
    }

    #[test]
    fn the_base_has_the_rows_and_the_lines_of_sc_app() {
        let root = crate::xtask_dir().parent().unwrap().to_path_buf();
        let row = |krate: &str, t: f64| Row {
            point: "p".into(),
            krate: krate.into(),
            build_s: 1.0,
            test_build_s: t,
            runs: vec![],
        };
        let rows = [
            row("sc-app", 10.0),
            row("craft-db", 99.0),
            row("sc-app", 30.0),
        ];
        let b = base(&rows, &root, "c").unwrap();
        assert!((b["app_test_build_s"].as_f64().unwrap() - 30.0).abs() < 1e-9);
        assert!(b["lines"]["sc_app_src"].as_u64().unwrap() > 1000);
        assert_eq!(b["rows"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn the_median_is_the_middle_run() {
        assert!((median(&[3.0, 1.0, 2.0]) - 2.0).abs() < f64::EPSILON);
        assert!((median(&[]) - 0.0).abs() < f64::EPSILON);
    }
}
