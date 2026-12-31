//! The staleness of the recorded ORFS targets (`orfs-pnr-<kit>`, `orfs-front-<kit>`): the targets
//! that the tables `[orfs.<kit>]` of `bench/corpus/nightly.toml` list.
//!
//! A target is out of date when, between the commit of its newest result and `main`, a path of
//! `ORFS_INPUTS` changed (`git diff`: the pins and builds of `nix/`, `flake.lock`, the corpus
//! tables and the code that runs and judges the flow), or one of two inputs that is narrowed to
//! the kit changed: its table in `bench/reference/synth.toml` (with the table it extends and its
//! library table), or the period rows of the kit in `bench/corpus/rtl-bench-periods.toml`. The
//! paths are wide on purpose: `xtask-stack/src/pulp/` is all of the code that writes ORFS rows.

use std::path::Path;

use anyhow::{Context, Result};

use super::super::kit::Kit;
use super::super::nightly;
use super::super::pnr::orfs::ORFS_INPUTS;
use super::super::pnr::{self, Flow, FrontMode};
use super::super::results::sha256_hex;

/// The file of the kit tables.
const KITS: &str = "bench/reference/synth.toml";
/// The file of the periods.
const PERIODS: &str = "bench/corpus/rtl-bench-periods.toml";
/// The keys of a period row that hold one value for each kit.
const PER_KIT: &[&str] = &["period_ps", "clock_ps", "kit_period_source"];
/// The other keys of a period row that the ORFS job reads: the size filter, the place-and-route
/// flag and the periods of the competitor flow and of the placed fronts. The sources, the minima
/// and best periods of our flow are not read.
const SHARED: &[&str] = &[
    "variant",
    "cells",
    "pnr",
    "orfs_min_ps",
    "orfs_best_ps",
    "pnr_relaxed_ps",
];

/// The ORFS targets that the nightly runs, with their kit: `orfs-pnr-<kit>` for a kit with a
/// `pnr` list and `orfs-front-<kit>` for one with a `front` list in `bench/corpus/nightly.toml`.
/// The runs of `--front-at` have no list: nothing records them.
///
/// # Errors
/// The tables of the list do not parse or name an unknown kit.
pub(crate) fn targets() -> Result<Vec<(Kit, &'static str)>> {
    let mut v = Vec::new();
    for (name, lists) in nightly::orfs_tables_built_in()? {
        let kit = Kit::named(&name)?;
        for (list, mode) in [
            (&lists.pnr, FrontMode::Off),
            (&lists.front, FrontMode::Front),
        ] {
            if !list.is_empty() {
                v.push((kit, pnr::target_for(Flow::Orfs, kit, mode)));
            }
        }
    }
    Ok(v)
}

/// The text of `path` at `rev`; empty when the commit has no such file.
fn show(root: &Path, rev: &str, path: &str) -> Result<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["show", &format!("{rev}:{path}")])
        .output()
        .context("cannot run git")?;
    Ok(if out.status.success() {
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        String::new()
    })
}

/// The tables of `kit` in the text of the kit file: its entry (with the one it extends) and its
/// library table. Text of what the runner reads: the platform, the corner, the site, the pin
/// layers and the libraries.
fn kit_text(kits: &str, kit: Kit) -> Result<String> {
    let Ok(t) = toml::from_str::<toml::Table>(kits) else {
        // A file that does not parse differs from every one that does.
        return Ok(kits.to_owned());
    };
    let table = |section: &str, name: &str| {
        t.get(section)
            .and_then(|s| s.get(name))
            .cloned()
            .unwrap_or(toml::Value::Table(toml::Table::new()))
    };
    let entry = table("kit", kit.entry_name());
    let mut parts = vec![entry.clone()];
    if let Some(base) = entry.get("extends").and_then(toml::Value::as_str) {
        parts.push(table("kit", base));
    }
    if let Some(lib) = &kit.facts().library {
        parts.push(table("library", lib));
    }
    parts
        .iter()
        .map(|p| toml::to_string(p).context("cannot write a kit table"))
        .collect()
}

/// The period rows of `kit`: its values of the per-kit keys, its own clock groups
/// (`<kit>_clock_groups`) and the shared keys the ORFS job reads.
fn periods_text(periods: &str, kit: Kit) -> String {
    let Ok(t) = toml::from_str::<toml::Table>(periods) else {
        return periods.to_owned();
    };
    let groups = format!("{}_clock_groups", kit.id());
    let mut out = String::new();
    let rows = t.get("period").and_then(toml::Value::as_array);
    for row in rows.into_iter().flatten().filter_map(toml::Value::as_table) {
        let mut kept = toml::Table::new();
        for (k, v) in row {
            if PER_KIT.contains(&k.as_str()) {
                if let Some(mine) = v.get(kit.id()) {
                    kept.insert(k.clone(), mine.clone());
                }
            } else if SHARED.contains(&k.as_str()) || *k == groups {
                kept.insert(k.clone(), v.clone());
            }
        }
        out.push_str(&toml::to_string(&kept).unwrap_or_default());
        out.push('\n');
    }
    out
}

/// The inputs of the ORFS targets of `kit` that differ between the commits `from` and `to`.
pub(super) fn changed(root: &Path, from: &str, to: &str, kit: Kit) -> Result<Vec<String>> {
    let mut out = super::changed_files(root, to, from, ORFS_INPUTS)?;
    let digest = |rev: &str, path: &str, f: &dyn Fn(&str) -> Result<String>| -> Result<String> {
        Ok(sha256_hex(f(&show(root, rev, path)?)?.as_bytes()))
    };
    let kit_of = |t: &str| kit_text(t, kit);
    let period_of = |t: &str| Ok(periods_text(t, kit));
    if digest(from, KITS, &kit_of)? != digest(to, KITS, &kit_of)? {
        out.push(format!("{KITS} ({})", kit.id()));
    }
    if digest(from, PERIODS, &period_of)? != digest(to, PERIODS, &period_of)? {
        out.push(format!("{PERIODS} ({})", kit.id()));
    }
    Ok(out)
}
