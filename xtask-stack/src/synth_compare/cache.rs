//! The cache of the reference side of `bench synth-compare`: the netlist, area, timing and wall
//! time of one Yosys and ABC run, one file per key under `out/synth-compare-cache/`.
//!
//! The key is the design, the target period, the pins of Yosys and ABC, a hash of the filled
//! script (with the run folder and the repository root replaced, so the same inputs give the
//! same hash anywhere) together with the contents of every file the script reads (sources,
//! constraint file, golden map), a hash of the Liberty files and a hash of what judges the
//! netlist (constraint text, the timer script, the `OpenSTA` pin, the report path limit). The key
//! text also holds [`VERSION`]. A corrupt, foreign or oversized entry is a miss with a printed
//! note. An entry is written to a temporary file and renamed. A run that fails removes the entry
//! of its key.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[cfg(test)]
use super::MapNetlist;
use super::Side;
use crate::place_eval::sha256_hex;

/// The version of the entry layout and of the measures that fill it; bump it when either changes.
pub(crate) const VERSION: u32 = 3;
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

/// Removes the entry of `key`, if any.
fn remove(dir: &Path, key: &Key) {
    let path = path_of(dir, key);
    if let Err(e) = std::fs::remove_file(&path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        println!("note: cannot remove {}: {e}", path.display());
    }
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
    let (side, netlist) = match run() {
        Ok(x) => x,
        Err(e) => {
            remove(dir, key);
            return Err(e);
        }
    };
    // A side that failed is not worth keeping, and it replaces the entry of an earlier run.
    if side.failed.is_empty() {
        let entry = Entry {
            key: key.text(),
            side: side.clone(),
            netlist: netlist.clone(),
        };
        if let Err(e) = store(dir, key, &entry) {
            println!("note: reference cache entry not written: {e:#}");
        }
    } else {
        remove(dir, key);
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

/// Hash of the filled script text, the constraint text and the contents of every file the script
/// reads. The run folder and the root are replaced in the script text, so the hash does not
/// depend on where the run is.
///
/// # Errors
/// A file that cannot be read.
pub(crate) fn script_hash(
    script: &str,
    constr: &str,
    files: &[PathBuf],
    root: &Path,
    dir: &Path,
) -> Result<String> {
    let text = script
        .replace(&dir.display().to_string(), "<dir>")
        .replace(&root.display().to_string(), "<root>");
    Ok(sha256_hex(
        format!("{text}\n{constr}\n{}", files_hash(files)?).as_bytes(),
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
    fn a_failed_run_removes_the_old_entry_also_with_fresh() {
        let d = tempfile::tempdir().unwrap();
        let runs = Cell::new(0);
        go(d.path(), &key(), false, &runs);
        assert!(path_of(d.path(), &key()).is_file());
        get_or_run(d.path(), &key(), true, || {
            let mut s = side(1.0);
            s.failed.push("timing: x".into());
            Ok((s, String::new()))
        })
        .unwrap();
        assert!(!path_of(d.path(), &key()).exists());
        go(d.path(), &key(), false, &runs);
        assert!(get_or_run(d.path(), &key(), true, || anyhow::bail!("no")).is_err());
        assert!(!path_of(d.path(), &key()).exists());
        assert_eq!(go(d.path(), &key(), false, &runs).2, Outcome::Miss);
    }

    #[test]
    fn the_entry_layout_is_pinned_to_the_version() {
        // Adding a field to a side changes this list, and so fails until VERSION is bumped
        // (and the list updated). The literal has no `..`, so a new field fails to compile.
        let full = Side {
            area_um2: Some(1.0),
            cells: Some(1),
            flops: Some(1),
            map_netlist: Some(MapNetlist::default()),
            critical_path_ns: Some(1.0),
            startpoint: Some("a".into()),
            endpoint: Some("b".into()),
            wall_s: Some(1.0),
            wall_cached: true,
            opensta_warnings: vec!["w".into()],
            notes: vec!["n".into()],
            failed: vec!["f".into()],
            // Set after the cache, from the netlist of the entry: never stored in an entry.
            classes: std::collections::BTreeMap::new(),
        };
        let entry = Entry {
            key: "k".into(),
            side: full,
            netlist: "n".into(),
        };
        let v = serde_json::to_value(&entry).unwrap();
        let mut keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        keys.extend(
            v["side"]
                .as_object()
                .unwrap()
                .keys()
                .map(|k| format!("side.{k}")),
        );
        keys.sort();
        assert_eq!(
            (VERSION, keys.join(",")),
            (
                3,
                "key,netlist,side,side.area_um2,side.cells,side.critical_path_ns,side.endpoint,\
                 side.failed,side.flops,side.map_netlist,side.notes,\
                 side.opensta_warnings,side.startpoint,side.wall_cached,side.wall_s"
                    .to_owned()
            ),
            "the layout of an entry changed: bump cache::VERSION and update this list"
        );
    }

    #[test]
    fn the_script_hash_moves_with_what_the_script_reads_and_not_with_where_it_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let (d1, d2) = (root.join("run1"), root.join("run2"));
        std::fs::create_dir_all(&root).unwrap();
        let src = root.join("a.sv");
        let hdr = root.join("h.svh");
        std::fs::write(&src, "module a; endmodule").unwrap();
        std::fs::write(&hdr, "`define X 1").unwrap();
        let script = |dir: &Path, period: u32| {
            format!(
                "read_slang {}\nabc -D {period} -constr {}/constr.txt\nwrite_verilog {}/out.v\n",
                src.display(),
                dir.display(),
                dir.display()
            )
        };
        let files = [src.clone(), hdr.clone()];
        let h = |dir: &Path, period: u32, constr: &str| {
            script_hash(&script(dir, period), constr, &files, &root, dir).unwrap()
        };
        let base = h(&d1, 9000, "set_load 1\n");
        // The same inputs in another run folder.
        assert_eq!(base, h(&d2, 9000, "set_load 1\n"));
        // A changed abc -D, constraint text, source byte or header byte.
        assert_ne!(base, h(&d1, 9001, "set_load 1\n"));
        assert_ne!(base, h(&d1, 9000, "set_load 2\n"));
        std::fs::write(&src, "module b; endmodule").unwrap();
        let after_src = h(&d1, 9000, "set_load 1\n");
        assert_ne!(base, after_src);
        std::fs::write(&hdr, "`define X 2").unwrap();
        assert_ne!(after_src, h(&d1, 9000, "set_load 1\n"));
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
