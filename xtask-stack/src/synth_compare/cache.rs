//! The cache of the reference side of `bench synth-compare`: the netlist, area, timing and wall
//! time of one Yosys and ABC run, one file per key under `out/synth-compare-cache/`.
//!
//! The key is the design, the target period, the pins of Yosys and ABC, a hash of the filled
//! script (with the run folder and the repository root replaced, so the same inputs give the
//! same hash anywhere) together with the contents of every file the script reads (sources,
//! constraint file, golden map), a hash of the Liberty files and a hash of what judges the
//! netlist (constraint text, `OpenSTA` pin, [`VERSION`]). A corrupt, foreign or oversized entry
//! is a miss with a printed note. An entry is written to a temporary file and renamed.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::Side;
use crate::place_eval::sha256_hex;

/// The version of the entry layout and of the measures that fill it; bump it when either changes.
pub(crate) const VERSION: u32 = 1;
/// The folder of the entries under the workspace root.
pub(crate) const DIR: &str = "out/synth-compare-cache";
/// An entry above this size is treated as corrupt, and is not read.
const MAX_ENTRY_BYTES: u64 = 1 << 30;

/// What the reference result depends on.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Key {
    pub design: String,
    pub target_ps: u64,
    /// The Yosys and ABC pins (their resolved paths).
    pub yosys: String,
    /// Hash of the filled script and the files it reads.
    pub script: String,
    /// Hash of the Liberty files.
    pub liberty: String,
    /// Hash of the judge: constraint text and timer pin.
    pub judge: String,
}

impl Key {
    /// The canonical text of the key; stored in the entry and checked on a read.
    pub(crate) fn text(&self) -> String {
        format!(
            "v{VERSION}\ndesign={}\ntarget_ps={}\nyosys={}\nscript={}\nliberty={}\njudge={}\n",
            self.design, self.target_ps, self.yosys, self.script, self.liberty, self.judge
        )
    }

    /// The file name stem of the entry.
    pub(crate) fn id(&self) -> String {
        sha256_hex(self.text().as_bytes())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    key: String,
    side: Side,
    netlist: String,
}

/// How a result came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Reused from an entry.
    Hit,
    /// No usable entry; the reference ran.
    Miss,
    /// `--fresh`; the reference ran and the entry was rewritten.
    Fresh,
}

fn path_of(dir: &Path, key: &Key) -> PathBuf {
    dir.join(format!("{}.json", key.id()))
}

/// The entry of `key`; `None` when there is none, an error when it cannot be used.
fn load(dir: &Path, key: &Key) -> Result<Option<Entry>> {
    let path = path_of(dir, key);
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| path.display().to_string()),
    };
    if meta.len() > MAX_ENTRY_BYTES {
        anyhow::bail!("{}: {} bytes, above the limit", path.display(), meta.len());
    }
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let entry: Entry =
        serde_json::from_str(&text).with_context(|| format!("{}: not an entry", path.display()))?;
    if entry.key != key.text() {
        anyhow::bail!("{}: the entry is for another key", path.display());
    }
    Ok(Some(entry))
}

/// Writes the entry atomically (temporary file in the folder, then rename).
fn store(dir: &Path, key: &Key, entry: &Entry) -> Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(serde_json::to_string(entry)?.as_bytes())?;
    tmp.persist(path_of(dir, key))
        .map_err(|e| e.error)
        .context("cannot write the cache entry")?;
    Ok(())
}

/// The reference result of `key`: the entry when there is one (and `fresh` is off), else the
/// result of `run` (a side that measured without a failure and its netlist text), which is
/// stored. A hit marks the wall time as cached. A cache that cannot be read or written never
/// fails the run; it prints a note.
///
/// # Errors
/// Those of `run`.
pub(crate) fn get_or_run(
    dir: &Path,
    key: &Key,
    fresh: bool,
    run: impl FnOnce() -> Result<(Side, String)>,
) -> Result<(Side, String, Outcome)> {
    if !fresh {
        match load(dir, key) {
            Ok(Some(e)) => {
                let mut side = e.side;
                side.wall_cached = true;
                return Ok((side, e.netlist, Outcome::Hit));
            }
            Ok(None) => {}
            Err(e) => println!("note: reference cache entry ignored, running again: {e:#}"),
        }
    }
    let (side, netlist) = run()?;
    // A side that failed is not worth keeping.
    if side.failed.is_empty() {
        let entry = Entry {
            key: key.text(),
            side: side.clone(),
            netlist: netlist.clone(),
        };
        if let Err(e) = store(dir, key, &entry) {
            println!("note: reference cache entry not written: {e:#}");
        }
    }
    let outcome = if fresh { Outcome::Fresh } else { Outcome::Miss };
    Ok((side, netlist, outcome))
}

/// Hash of the file contents, in order.
///
/// # Errors
/// A file that cannot be read.
pub(crate) fn files_hash(files: &[PathBuf]) -> Result<String> {
    let mut all = String::new();
    for f in files {
        let bytes = std::fs::read(f).with_context(|| format!("cannot read {}", f.display()))?;
        all.push_str(&sha256_hex(&bytes));
        all.push('\n');
    }
    Ok(sha256_hex(all.as_bytes()))
}

/// Hash of the filled script and of every file it reads. The run folder and the root are
/// replaced in the text, so the hash does not depend on where the run is.
///
/// # Errors
/// A source file that cannot be read.
pub(crate) fn script_hash(
    p: &crate::ref_synth::Prepared,
    root: &Path,
    dir: &Path,
) -> Result<String> {
    let text = p
        .script
        .replace(&dir.display().to_string(), "<dir>")
        .replace(&root.display().to_string(), "<root>");
    let mut files = p.sources.clone();
    files.push(p.golden_map.clone());
    Ok(sha256_hex(
        format!("{text}\n{}\n{}", p.constr, files_hash(&files)?).as_bytes(),
    ))
}

/// The pin of a tool: its resolved path (the nix store path holds the version).
pub(crate) fn pin(bin: &Path) -> String {
    std::fs::canonicalize(bin)
        .unwrap_or_else(|_| bin.to_path_buf())
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn key() -> Key {
        Key {
            design: "d".into(),
            target_ps: 9000,
            yosys: "/nix/store/y".into(),
            script: "s1".into(),
            liberty: "l1".into(),
            judge: "j1".into(),
        }
    }

    fn side(area: f64) -> Side {
        Side {
            area_um2: Some(area),
            wall_s: Some(12.5),
            ..Side::default()
        }
    }

    /// Runs `get_or_run` with a stub that counts its calls.
    fn go(dir: &Path, k: &Key, fresh: bool, runs: &Cell<u32>) -> (Side, String, Outcome) {
        get_or_run(dir, k, fresh, || {
            runs.set(runs.get() + 1);
            Ok((side(100.0), "netlist".to_owned()))
        })
        .unwrap()
    }

    #[test]
    fn a_hit_reuses_the_entry_and_marks_the_wall_time_cached() {
        let d = tempfile::tempdir().unwrap();
        let runs = Cell::new(0);
        let (s1, _, o1) = go(d.path(), &key(), false, &runs);
        assert_eq!(o1, Outcome::Miss);
        assert!(!s1.wall_cached);
        let (s2, n2, o2) = go(d.path(), &key(), false, &runs);
        assert_eq!(o2, Outcome::Hit);
        assert_eq!(runs.get(), 1);
        assert_eq!(n2, "netlist");
        assert_eq!(s2.area_um2, Some(100.0));
        assert_eq!(s2.wall_s, Some(12.5));
        assert!(s2.wall_cached);
    }

    #[test]
    fn a_changed_pin_script_liberty_judge_period_or_design_misses() {
        let d = tempfile::tempdir().unwrap();
        let runs = Cell::new(0);
        go(d.path(), &key(), false, &runs);
        let changed = [
            Key {
                yosys: "/nix/store/y2".into(),
                ..key()
            },
            Key {
                script: "s2".into(),
                ..key()
            },
            Key {
                liberty: "l2".into(),
                ..key()
            },
            Key {
                judge: "j2".into(),
                ..key()
            },
            Key {
                target_ps: 9001,
                ..key()
            },
            Key {
                design: "e".into(),
                ..key()
            },
        ];
        for (i, k) in changed.iter().enumerate() {
            let (_, _, o) = go(d.path(), k, false, &runs);
            assert_eq!(o, Outcome::Miss, "change {i}");
        }
        assert_eq!(runs.get(), 1 + u32::try_from(changed.len()).unwrap());
    }

    #[test]
    fn fresh_runs_again_and_rewrites_the_entry() {
        let d = tempfile::tempdir().unwrap();
        let runs = Cell::new(0);
        go(d.path(), &key(), false, &runs);
        let (s, _, o) = go(d.path(), &key(), true, &runs);
        assert_eq!(o, Outcome::Fresh);
        assert!(!s.wall_cached);
        assert_eq!(runs.get(), 2);
        // The rewritten entry is a hit again.
        assert_eq!(go(d.path(), &key(), false, &runs).2, Outcome::Hit);
        assert_eq!(runs.get(), 2);
    }

    #[test]
    fn a_corrupt_or_foreign_entry_is_a_miss_that_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        let runs = Cell::new(0);
        std::fs::write(path_of(d.path(), &key()), "{ not json").unwrap();
        assert!(load(d.path(), &key()).is_err());
        let (_, _, o) = go(d.path(), &key(), false, &runs);
        assert_eq!(o, Outcome::Miss);
        assert_eq!(go(d.path(), &key(), false, &runs).2, Outcome::Hit);
        // An entry under the name of this key that holds another key.
        let other = Key {
            script: "x".into(),
            ..key()
        };
        std::fs::copy(path_of(d.path(), &key()), path_of(d.path(), &other)).unwrap();
        let e = format!("{:#}", load(d.path(), &other).err().unwrap());
        assert!(e.contains("another key"), "{e}");
        assert_eq!(go(d.path(), &other, false, &runs).2, Outcome::Miss);
    }

    #[test]
    fn a_failed_side_is_not_stored() {
        let d = tempfile::tempdir().unwrap();
        let runs = Cell::new(0);
        for _ in 0..2 {
            get_or_run(d.path(), &key(), false, || {
                runs.set(runs.get() + 1);
                let mut s = side(1.0);
                s.failed.push("timing: x".into());
                Ok((s, String::new()))
            })
            .unwrap();
        }
        assert_eq!(runs.get(), 2);
    }

    #[test]
    fn the_files_hash_follows_the_contents_of_the_files() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a.sv"), d.path().join("b.v"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "m").unwrap();
        let h1 = files_hash(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(h1, files_hash(&[a.clone(), b.clone()]).unwrap());
        std::fs::write(&a, "y").unwrap();
        assert_ne!(h1, files_hash(&[a, b]).unwrap());
        assert!(files_hash(&[d.path().join("missing")]).is_err());
    }
}
