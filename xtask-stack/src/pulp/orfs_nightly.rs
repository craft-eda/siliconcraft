//! `bench corpus orfs-nightly`: the recorded runs of the reference flow that the nightly makes.
//!
//! `bench corpus stale` writes the ORFS targets that are out of date (`orfs=<targets>`). This
//! command takes that list, finds the variants of each target in the tables `[orfs.<kit>]` of
//! `bench/corpus/nightly.toml` and runs `bench corpus pnr --flow orfs --record` for it, one
//! process for each target (the shell `.#ref` has the flow, see the page
//! `design/platform/scheduled-benchmarks`). A target that fails does not stop the others; the
//! command fails after the last one.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::kit::Kit;
use super::nightly::{self, OrfsLists};
use super::pnr::{self, Flow, FrontMode};

/// One run of `bench corpus pnr --flow orfs` for a target.
#[derive(Debug, PartialEq, Eq)]
struct Call {
    /// The result target (`orfs-pnr-<kit>` or `orfs-front-<kit>`).
    target: &'static str,
    /// The arguments after the program name.
    args: Vec<String>,
}

/// The runs of the `targets` (empty entries are no target) for the lists of the kits, in the
/// order of `targets`.
///
/// # Errors
/// A target that no list gives, or twice in `targets`.
fn calls(lists: &BTreeMap<String, OrfsLists>, targets: &[String]) -> Result<Vec<Call>> {
    let mut known: Vec<(&'static str, Kit, FrontMode, &[String])> = Vec::new();
    for (name, l) in lists {
        let kit = Kit::named(name)?;
        for (mode, ids) in [(FrontMode::Off, &l.pnr), (FrontMode::Front, &l.front)] {
            if !ids.is_empty() {
                known.push((pnr::target_for(Flow::Orfs, kit, mode), kit, mode, ids));
            }
        }
    }
    let mut out: Vec<Call> = Vec::new();
    for t in targets.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        let Some((target, kit, mode, ids)) = known.iter().find(|k| k.0 == t) else {
            let names: Vec<&str> = known.iter().map(|k| k.0).collect();
            bail!(
                "{t} is no target of the tables [orfs.<kit>] of {}; they give {}",
                nightly::NIGHTLY,
                names.join(", ")
            );
        };
        if out.iter().any(|c| c.target == *target) {
            bail!("{t} is listed twice");
        }
        let mut args: Vec<String> = ["bench", "corpus", "pnr", "--flow", "orfs", "--kit"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        args.push(kit.id().to_owned());
        if *mode == FrontMode::Front {
            args.push("--front".to_owned());
        }
        for id in *ids {
            args.push("--variant".to_owned());
            args.push(id.clone());
        }
        args.push("--record".to_owned());
        out.push(Call { target, args });
    }
    Ok(out)
}

/// Runs the `targets` (a comma separated list, as `stale` writes it; empty runs nothing). With
/// `dry` it prints the commands only.
///
/// # Errors
/// An unknown target, a list that does not match the manifest, or a run that failed (after the
/// others ran).
pub(crate) fn run(root: &Path, targets: &[String], dry: bool) -> Result<()> {
    let plan = calls(&nightly::orfs_lists(root)?, targets)?;
    if plan.is_empty() {
        println!("no ORFS target to run");
        return Ok(());
    }
    let exe = std::env::current_exe().context("the xtask binary")?;
    let mut failed = Vec::new();
    for c in &plan {
        println!("{}: bench {}", c.target, c.args[1..].join(" "));
        if dry {
            continue;
        }
        let status = Command::new(&exe)
            .args(&c.args)
            .current_dir(root)
            .status()
            .with_context(|| format!("cannot run {}", exe.display()))?;
        if !status.success() {
            println!("{}: failed ({status})", c.target);
            failed.push(c.target);
        }
    }
    if !failed.is_empty() {
        bail!("the runs of {} failed", failed.join(", "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists() -> BTreeMap<String, OrfsLists> {
        let one = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
        BTreeMap::from([(
            "sky130".to_owned(),
            OrfsLists {
                pnr: one(&["a.x", "b.y"]),
                front: one(&["a.x"]),
            },
        )])
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_target_becomes_the_flags_of_its_run() {
        let c = calls(&lists(), &names(&["orfs-pnr-sky130", "orfs-front-sky130"])).unwrap();
        assert_eq!(c[0].target, "orfs-pnr-sky130");
        assert_eq!(
            c[0].args.join(" "),
            "bench corpus pnr --flow orfs --kit sky130 --variant a.x --variant b.y --record"
        );
        assert_eq!(c[1].target, "orfs-front-sky130");
        assert_eq!(
            c[1].args.join(" "),
            "bench corpus pnr --flow orfs --kit sky130 --front --variant a.x --record"
        );
    }

    #[test]
    fn an_empty_list_runs_nothing() {
        assert_eq!(calls(&lists(), &[]).unwrap().len(), 0);
        assert_eq!(calls(&lists(), &names(&[""])).unwrap().len(), 0);
        // The text `stale` writes for no stale target, split on the commas.
        let from_output: Vec<String> = "".split(',').map(str::to_owned).collect();
        assert_eq!(calls(&lists(), &from_output).unwrap().len(), 0);
    }

    #[test]
    fn a_target_without_a_list_or_twice_is_an_error() {
        let e = calls(&lists(), &names(&["orfs-frontat-sky130"])).unwrap_err();
        assert!(
            e.to_string()
                .starts_with("orfs-frontat-sky130 is no target of the tables [orfs.<kit>]")
                && e.to_string().contains("orfs-pnr-sky130, orfs-front-sky130"),
            "{e}"
        );
        // A kit with a `pnr` list only has no front target.
        let mut l = lists();
        l.get_mut("sky130").unwrap().front.clear();
        let e = calls(&l, &names(&["orfs-front-sky130"])).unwrap_err();
        assert!(e.to_string().contains("is no target"), "{e}");
        let e = calls(&lists(), &names(&["orfs-pnr-sky130", "orfs-pnr-sky130"])).unwrap_err();
        assert_eq!(e.to_string(), "orfs-pnr-sky130 is listed twice");
    }

    #[test]
    fn the_committed_lists_give_the_targets_that_stale_plans() {
        let root = crate::xtask_dir().join("..");
        let lists = nightly::orfs_lists(&root).unwrap();
        let planned: Vec<String> = super::super::stale::orfs::targets()
            .unwrap()
            .into_iter()
            .map(|(_, t)| t.to_owned())
            .collect();
        let c = calls(&lists, &planned).unwrap();
        assert_eq!(c.len(), planned.len());
        assert_ne!(c.len(), 0);
    }

    #[test]
    fn an_empty_target_list_runs_no_process() {
        let root = crate::xtask_dir().join("..");
        run(&root, &[], false).unwrap();
        run(&root, &names(&[""]), false).unwrap();
        // An unknown target fails before any run, dry or not.
        assert!(run(&root, &names(&["orfs-pnr-nowhere"]), true).is_err());
    }
}
