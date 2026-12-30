//! The result file of a corpus sweep: one JSON file per sweep and target, never rewritten.
//!
//! The fields follow the result schema of the corpus proposal (identity, versions, outcome,
//! size, cost, machine). Results are tracking only: there is no expected status. Every row
//! carries the load average before and after it, so runtimes can be compared fairly. The
//! output is deterministic for equal rows: maps are sorted and floats are written by
//! `serde_json`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// The arguments that ask the version control whether the tree has changes. The result files are
/// left out, so the runs of one session can be recorded one after the other before they are
/// committed.
pub(crate) const DIRTY_ARGS: [&str; 5] = [
    "status",
    "--porcelain",
    "--",
    ".",
    ":(exclude)bench/results",
];

/// The directory that the result file of a run goes to: `bench/results/` with
/// `--record` (after the check of `benchmarks::require_recordable`), else
/// `target/bench/corpus/`. A dry run writes nothing (`None`).
pub(crate) fn output_dir_of(root: &Path, dry: bool, record: bool) -> Result<Option<PathBuf>> {
    if dry {
        return Ok(None);
    }
    if record {
        crate::benchmarks::require_recordable(root)?;
        return Ok(Some(root.join(super::set::RESULTS_DIR)));
    }
    Ok(Some(root.join(super::set::SCRATCH_DIR)))
}

/// The outcome of one variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    /// Elaborated without an error.
    Ok,
    /// An error of the design or of the frontend.
    Error,
    /// The elaboration worker failed (crash, hang guard, output missing).
    WorkerError,
    /// Killed at the time limit.
    Timeout,
    /// Killed at the memory cap.
    MemoryCap,
    /// The measured process ended without a result: a crash, or a signal from outside the
    /// harness.
    Crash,
}

impl Status {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Error => "error",
            Status::WorkerError => "worker_error",
            Status::Timeout => "timeout",
            Status::MemoryCap => "memory_cap",
            Status::Crash => "crash",
        }
    }
}

/// A variant that the sweep did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Skipped {
    pub design_id: String,
    pub reason: String,
}

/// The machine of a sweep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Machine {
    /// The first 16 hex digits of the SHA-256 of `/etc/machine-id` (on macOS, of the host name).
    pub host_id: String,
    pub cpu_model: String,
    pub cores: u64,
    pub mem_total_mib: u64,
    pub kernel: String,
}

impl Machine {
    /// The host that times and memory compare on: the first 16 hex digits of the SHA-256 of the CPU
    /// model, the core count and the memory in whole GiB. Not `host_id`: each nightly run gets a
    /// fresh VM with a new machine id on the same hardware. Whole GiB, so a kernel that reserves a
    /// few MiB more does not make a new host.
    pub fn host_key(&self) -> String {
        let text = format!(
            "{}\n{}\n{}",
            self.cpu_model,
            self.cores,
            self.mem_total_mib / 1024
        );
        sha256_hex(text.as_bytes())[..16].to_owned()
    }
}

/// Writes `<dir>/<target>/<id>.json`; an existing file is an error, so a result is never
/// rewritten.
pub(crate) fn write_new(dir: &Path, target: &str, id: &str, text: &str) -> Result<PathBuf> {
    let dir = dir.join(target);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = dir.join(format!("{id}.json"));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| {
            format!(
                "cannot create {} (results are never rewritten)",
                path.display()
            )
        })?;
    std::io::Write::write_all(&mut f, text.as_bytes())?;
    Ok(path)
}

/// The UTC time of `secs` since 1970 as `YYYYMMDDTHHMMSSZ` (the civil calendar algorithm of
/// H. Hinnant, "chrono-Compatible Low-Level Date Algorithms").
pub(crate) fn utc_stamp(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Reads the `issues` map of a result file.
pub(crate) type IssueReader = fn(&str) -> Result<BTreeMap<String, u64>>;

/// The `issues` of the newest stamped file of `<dir>/<target>` (the greatest file name other than
/// `except`) that parses, cut to the keys in `classes`. A file that does not parse is skipped
/// with a note. No such file: an empty map.
pub(crate) fn carried_issues(
    dir: &Path,
    target: &str,
    except: &str,
    classes: &BTreeSet<String>,
    read: IssueReader,
) -> BTreeMap<String, u64> {
    let dir = dir.join(target);
    // An entry that does not read is a note; the other runs of the folder still give their issues.
    let mut runs = crate::result_store::runs_in(&dir);
    runs.retain(|r| super::stale::is_stamped(&r.name()) && r.name() != except);
    runs.sort_unstable_by_key(|r| std::cmp::Reverse(r.name()));
    for run in runs {
        // The map of an entry is the one in force: no object is read for it.
        let prev = match run.entry() {
            Some(e) => Ok(e.issues.clone().unwrap_or_default()),
            None => std::fs::read_to_string(&run.path)
                .map_err(anyhow::Error::from)
                .and_then(|t| read(&t)),
        };
        match prev {
            Ok(issues) => {
                return issues
                    .into_iter()
                    .filter(|(k, _)| classes.contains(k))
                    .collect();
            }
            Err(e) => println!(
                "note: {} is skipped for the issues: {e:#}",
                run.path.display()
            ),
        }
    }
    BTreeMap::new()
}

/// Prints the carried keys and the classes that still have no issue, one line each.
pub(crate) fn print_issues(classes: &BTreeSet<String>, issues: &BTreeMap<String, u64>) {
    let carried: Vec<String> = issues.iter().map(|(k, n)| format!("{k} #{n}")).collect();
    let open: Vec<&str> = classes
        .iter()
        .filter(|c| !issues.contains_key(*c))
        .map(String::as_str)
        .collect();
    let list = |v: &[String]| {
        if v.is_empty() {
            "-".to_owned()
        } else {
            v.join(", ")
        }
    };
    println!(
        "issues carried from the last recorded file: {}",
        list(&carried)
    );
    println!(
        "failure classes without an issue: {}",
        list(&open.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    );
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// The UTC time of now, as the result files name it.
#[allow(
    clippy::disallowed_methods,
    reason = "the time stamp of the result file name, not a result"
)]
pub(crate) fn now_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    crate::pulp::results::utc_stamp(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vm(host_id: &str, cpu_model: &str, mem_total_mib: u64) -> Machine {
        Machine {
            host_id: host_id.into(),
            cpu_model: cpu_model.into(),
            cores: 16,
            mem_total_mib,
            kernel: "6.12".into(),
        }
    }

    #[test]
    fn the_host_key_is_the_hardware_and_not_the_machine_id() {
        let a = vm("675184d491ba3c43", "AMD EPYC 9B45", 64305);
        assert_eq!(
            a.host_key(),
            vm("c9ebf6f4d1dc909a", "AMD EPYC 9B45", 64305).host_key()
        );
        assert_eq!(a.host_key(), vm("x", "AMD EPYC 9B45", 63999).host_key());
        assert_ne!(a.host_key(), vm("x", "AMD EPYC 9B45", 65536).host_key());
        assert_ne!(
            a.host_key(),
            vm("x", "Intel(R) Core(TM) i7-14700", 64305).host_key()
        );
        let more_cores = Machine {
            cores: 28,
            ..a.clone()
        };
        assert_ne!(a.host_key(), more_cores.host_key());
        let key = a.host_key();
        assert_eq!(key.len(), 16);
        assert_eq!(key, sha256_hex(b"AMD EPYC 9B45\n16\n62")[..16]);
    }

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn map(v: &[(&str, u64)]) -> BTreeMap<String, u64> {
        v.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect()
    }

    fn reader(t: &str) -> Result<BTreeMap<String, u64>> {
        Ok(serde_json::from_str(t)?)
    }

    fn put(dir: &Path, name: &str, text: &str) {
        let d = dir.join("t");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(name), text).unwrap();
    }

    #[test]
    fn only_the_issues_of_classes_that_occur_are_carried() {
        let tmp = tempfile::tempdir().unwrap();
        put(
            tmp.path(),
            "20261101T000000Z-t.json",
            r#"{"a/timeout": 1, "b/error": 2}"#,
        );
        let got = carried_issues(
            tmp.path(),
            "t",
            "20261102T000000Z-t.json",
            &set(&["a/timeout", "c/new"]),
            reader,
        );
        assert_eq!(got, map(&[("a/timeout", 1)]));
    }

    #[test]
    fn the_newest_earlier_file_is_used_and_the_file_itself_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        put(tmp.path(), "20261101T000000Z-t.json", r#"{"a/timeout": 1}"#);
        put(tmp.path(), "20261102T000000Z-t.json", r#"{"a/timeout": 2}"#);
        put(tmp.path(), "20261103T000000Z-t.json", r#"{"a/timeout": 3}"#);
        let got = carried_issues(
            tmp.path(),
            "t",
            "20261103T000000Z-t.json",
            &set(&["a/timeout"]),
            reader,
        );
        assert_eq!(got, map(&[("a/timeout", 2)]));
    }

    #[test]
    fn a_file_that_does_not_parse_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        put(tmp.path(), "20261101T000000Z-t.json", r#"{"a/timeout": 1}"#);
        put(tmp.path(), "20261102T000000Z-t.json", "not json");
        let got = carried_issues(
            tmp.path(),
            "t",
            "20261103T000000Z-t.json",
            &set(&["a/timeout"]),
            reader,
        );
        assert_eq!(got, map(&[("a/timeout", 1)]));
    }

    #[test]
    fn a_bad_entry_does_not_drop_the_issues_of_the_other_runs_of_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        put(tmp.path(), "20261101T000000Z-t.json", r#"{"a/timeout": 1}"#);
        put(
            tmp.path(),
            "20261102T000000Z-t.toml",
            "this is not an entry",
        );
        let got = carried_issues(
            tmp.path(),
            "t",
            "20261103T000000Z-t.json",
            &set(&["a/timeout"]),
            reader,
        );
        assert_eq!(got, map(&[("a/timeout", 1)]));
    }

    #[test]
    fn no_earlier_file_carries_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let got = carried_issues(tmp.path(), "t", "x.json", &set(&["a/timeout"]), reader);
        assert_eq!(got, BTreeMap::new());
    }

    #[test]
    fn a_result_file_is_never_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        let p = write_new(
            tmp.path(),
            "sc-pnr-sky130",
            "20261028T120000Z-sc-pnr-sky130",
            "{}\n",
        )
        .unwrap();
        assert_eq!(
            p,
            tmp.path()
                .join("sc-pnr-sky130/20261028T120000Z-sc-pnr-sky130.json")
        );
        let e = write_new(
            tmp.path(),
            "sc-pnr-sky130",
            "20261028T120000Z-sc-pnr-sky130",
            "{}\n",
        )
        .unwrap_err();
        assert!(e.to_string().contains("results are never rewritten"), "{e}");
    }

    #[test]
    fn utc_stamps_follow_the_calendar() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(951_782_400), "20000229T000000Z");
        assert_eq!(utc_stamp(1_798_502_400 + 3_661), "20261229T010101Z");
    }
}
