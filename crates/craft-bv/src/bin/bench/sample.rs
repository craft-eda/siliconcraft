//! `bench sample DIR OUT --count N --seed S`: copies a deterministic selection of the files of
//! a benchmark release into `OUT`.
//!
//! `DIR` is the folder of one logic of the release; its sub-folders are the families. The
//! selection never looks at a solver: it depends on the seed, the paths, the sizes and the
//! `:status` of the files only. Each family gets an equal share of `N` (a family with fewer
//! files gives all of them and the others share the rest), so a family of thousands of files
//! does not dominate. Inside a family the files are drawn by a seeded shuffle, files with a known
//! `:status` first. Files above `--max-bytes` (default 1 MiB) are left out, and so are the
//! files of a manifest given with `--exclude`, which makes a second set disjoint from a first.
//! `OUT/MANIFEST.tsv` lists name, path below `DIR`, size and status of each file.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::args::Args;
use crate::families::Rng;
use crate::one::status_of;

/// Files above this size are left out by default.
const MAX_BYTES: u64 = 1 << 20;

/// The part of a file in which the `:status` is looked for.
const HEAD: u64 = 64 << 10;

/// A file of the release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    /// The family: the first folder below the root.
    pub(crate) family: String,
    /// The path below the root, with `/`.
    pub(crate) rel: String,
    pub(crate) size: u64,
    pub(crate) status: Option<bool>,
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        // A link is never followed: the release is untrusted data.
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if m.is_dir() {
            walk(&p, out)?;
        } else if m.is_file() && p.extension().is_some_and(|e| e == "smt2") {
            out.push(p);
        }
    }
    Ok(())
}

fn head_status(p: &Path) -> Option<bool> {
    let mut buf = Vec::new();
    std::fs::File::open(p)
        .ok()?
        .take(HEAD)
        .read_to_end(&mut buf)
        .ok()?;
    status_of(&String::from_utf8_lossy(&buf))
}

/// The files of the release below `root`, in path order.
pub(crate) fn scan(root: &Path, max_bytes: u64) -> Result<Vec<Item>, String> {
    let mut files = Vec::new();
    walk(root, &mut files)?;
    let mut items = Vec::new();
    for p in files {
        let Ok(rel) = p.strip_prefix(root) else {
            continue;
        };
        let parts: Vec<&str> = rel.iter().filter_map(|c| c.to_str()).collect();
        // A file directly in the root has no family.
        let (Some(family), true) = (parts.first(), parts.len() > 1) else {
            continue;
        };
        let size = std::fs::metadata(&p).map_err(|e| e.to_string())?.len();
        if size > max_bytes {
            continue;
        }
        items.push(Item {
            family: (*family).to_owned(),
            rel: parts.join("/"),
            size,
            status: head_status(&p),
        });
    }
    Ok(items)
}

/// The number of files of each family, smallest family first: an equal share of `count`, where a
/// family with fewer files gives all of them and the larger ones share the rest.
pub(crate) fn quotas(avail: &[usize], count: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..avail.len()).collect();
    order.sort_by_key(|&i| (avail[i], i));
    let mut q = vec![0; avail.len()];
    let mut left = count;
    for (k, &i) in order.iter().enumerate() {
        let share = left / (order.len() - k);
        q[i] = avail[i].min(share);
        left -= q[i];
    }
    q
}

/// The selection: at most `count` files, equal shares by family, drawn by `seed`. `skip` holds
/// paths that are not eligible.
pub(crate) fn select(
    items: &[Item],
    count: usize,
    seed: u64,
    skip: &BTreeSet<String>,
) -> Vec<Item> {
    let mut fams: Vec<(String, Vec<&Item>)> = Vec::new();
    let mut sorted: Vec<&Item> = items.iter().filter(|i| !skip.contains(&i.rel)).collect();
    sorted.sort_by(|a, b| a.rel.cmp(&b.rel));
    for it in sorted {
        match fams.last_mut() {
            Some((f, v)) if *f == it.family => v.push(it),
            _ => fams.push((it.family.clone(), vec![it])),
        }
    }
    // The families are in path order, but a family is a folder, so they are already grouped.
    let avail: Vec<usize> = fams.iter().map(|(_, v)| v.len()).collect();
    let q = quotas(&avail, count);
    let mut out = Vec::new();
    for ((fam, mut v), n) in fams.into_iter().zip(q) {
        let mut rng = Rng::new(seed, &fam);
        for i in (1..v.len()).rev() {
            let j = rng.below(i as u64 + 1) as usize;
            v.swap(i, j);
        }
        // Known status first; the order inside each part is the shuffle.
        v.sort_by_key(|i| i.status.is_none());
        out.extend(v.into_iter().take(n).cloned());
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

/// The name of a copy: the family without `_` (the run takes the family up to the first `_`),
/// then the file name, made unique by a counter.
fn name_of(it: &Item, used: &mut BTreeSet<String>) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    };
    let stem = Path::new(&it.rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("f");
    let mut stem = clean(stem);
    stem.truncate(80);
    let base = format!("{}_{stem}", clean(&it.family));
    let mut name = base.clone();
    let mut k = 1;
    while !used.insert(name.clone()) {
        k += 1;
        name = format!("{base}-{k}");
    }
    name
}

/// The paths of a manifest.
pub(crate) fn read_manifest(path: &Path) -> Result<BTreeSet<String>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text
        .lines()
        .filter_map(|l| l.split('\t').nth(1))
        .map(str::to_owned)
        .collect())
}

pub(crate) fn main(args: &[String]) -> Result<bool, String> {
    let a = Args::new(args, &["count", "seed", "max-bytes", "exclude"])?;
    let [dir, out] = &a.plain[..] else {
        return Err(
            "usage: bench sample DIR OUT --count N --seed S [--max-bytes B] [--exclude MANIFEST]"
                .into(),
        );
    };
    let count: usize = a.num("count", 250)?;
    let seed: u64 = a
        .need("seed")?
        .parse()
        .map_err(|_| "--seed: not a number")?;
    let max_bytes: u64 = a.num("max-bytes", MAX_BYTES)?;
    let skip = match a.get("exclude") {
        Some(p) => read_manifest(Path::new(p))?,
        None => BTreeSet::new(),
    };
    let root = Path::new(dir);
    let items = scan(root, max_bytes)?;
    let chosen = select(&items, count, seed, &skip);
    let out = Path::new(out);
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let (mut used, mut manifest) = (BTreeSet::new(), String::new());
    for it in &chosen {
        let name = name_of(it, &mut used);
        std::fs::copy(root.join(&it.rel), out.join(format!("{name}.smt2")))
            .map_err(|e| format!("{}: {e}", it.rel))?;
        let st = match it.status {
            Some(true) => "sat",
            Some(false) => "unsat",
            None => "unknown",
        };
        let _ = writeln!(manifest, "{name}\t{}\t{}\t{st}", it.rel, it.size);
    }
    std::fs::write(out.join("MANIFEST.tsv"), manifest).map_err(|e| e.to_string())?;
    let fams: BTreeSet<&str> = chosen.iter().map(|i| i.family.as_str()).collect();
    let known = chosen.iter().filter(|i| i.status.is_some()).count();
    println!(
        "{} of {} eligible files, {} families, {known} with a known status, seed {seed}, in {}",
        chosen.len(),
        items.len() - skip.len().min(items.len()),
        fams.len(),
        out.display()
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        let mut v = Vec::new();
        for (fam, n) in [("big", 400), ("mid", 30), ("small", 3), ("one", 1)] {
            for k in 0..n {
                v.push(Item {
                    family: fam.into(),
                    rel: format!("{fam}/f{k:04}.smt2"),
                    size: 10,
                    status: (k % 3 != 0).then_some(k % 2 == 0),
                });
            }
        }
        v
    }

    #[test]
    fn a_family_of_thousands_does_not_dominate() {
        assert_eq!(quotas(&[400, 30, 3, 1], 100), vec![66, 30, 3, 1]);
        assert_eq!(quotas(&[400, 30, 3, 1], 10), vec![3, 3, 3, 1]);
        assert_eq!(quotas(&[2, 2], 100), vec![2, 2]);
    }

    #[test]
    fn the_same_seed_gives_the_same_list_and_another_seed_another() {
        let all = items();
        let none = BTreeSet::new();
        let a = select(&all, 40, 7, &none);
        assert_eq!(a, select(&all, 40, 7, &none));
        assert_ne!(a, select(&all, 40, 8, &none));
        assert_eq!(a.len(), 40);
        for fam in ["big", "mid", "small", "one"] {
            assert!(a.iter().any(|i| i.family == fam), "{fam}");
        }
    }

    #[test]
    fn an_excluded_set_is_disjoint() {
        let all = items();
        let a = select(&all, 40, 1, &BTreeSet::new());
        let skip: BTreeSet<String> = a.iter().map(|i| i.rel.clone()).collect();
        let b = select(&all, 40, 2, &skip);
        assert!(b.len() > 30);
        assert!(b.iter().all(|i| !skip.contains(&i.rel)));
    }

    #[test]
    fn a_known_status_is_taken_before_an_unknown_one() {
        // "mid" has 30 files, 20 with a known status, and a share of 18.
        let a = select(&items(), 40, 1, &BTreeSet::new());
        let mid: Vec<&Item> = a.iter().filter(|i| i.family == "mid").collect();
        assert_eq!(mid.len(), 18);
        assert!(mid.iter().all(|i| i.status.is_some()));
    }

    #[test]
    fn names_are_unique_and_keep_the_family_before_the_first_underscore() {
        let mut used = BTreeSet::new();
        let it = |r: &str| Item {
            family: "my_fam".into(),
            rel: r.into(),
            size: 1,
            status: None,
        };
        let a = name_of(&it("my_fam/a_b.smt2"), &mut used);
        let b = name_of(&it("my_fam/x/a_b.smt2"), &mut used);
        assert_eq!(a, "my-fam_a-b");
        assert_ne!(a, b);
        assert_eq!(crate::report::family_of(&b), "my-fam");
    }
}
