//! `bench corpus synth --windows N`: how far the logic of a row is from the exact optimum,
//! window by window (`sc_synth::exact::windows`, plan slice B2b).
//!
//! After the flow, the row opens the checkpoint of the stage `logic_opt` (the Bit IR) and, when the
//! flow went past the stage `map`, the checkpoint of the stage `map` (the netlist, read back as a Bit IR
//! by `sc_synth::map::import`, so every cell is expanded to its XAG gates). On each, `N` logic
//! nodes are drawn from `--window-seed` and every kept cut of 4 to 6 leaves of each is a window:
//! the cone that only the root reads, in XAG gates, against the exact optimum of its table
//! (SAT, conflict budget `--window-conflicts` per size). The output `windows` of the row has, per
//! stage and per leaf count, the rows (one per root: its window of the largest proven gain),
//! those at gain 0, 1 and 2 or more, the undecided ones, and the proven gain in nodes.
//!
//! A positive gain is a proven missed improvement of that window; the sum of the best gain of
//! each root is not what a rewrite would save together (windows overlap), so it is called an
//! estimate and scaled by the share of nodes sampled.

#![allow(
    clippy::cast_precision_loss,
    reason = "counts of nodes are far below 2^52; the estimate is printed rounded"
)]

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use sc_bit::{BIT, BitIr};
use sc_kernel::Job;
use sc_synth::exact::ExactOpts;
use sc_synth::exact::windows::{Report, WindowOpts, analyse};
use serde_json::{Value, json};

/// The settings of `--windows`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowsRun {
    /// The roots drawn per stage.
    pub count: usize,
    /// The seed of the draw.
    pub seed: u64,
    /// The conflict budget of one SAT call.
    pub conflicts: u64,
}

/// The first checkpoint file of the step `step` under `work`.
fn checkpoint(work: &Path, step: &str) -> Option<std::path::PathBuf> {
    std::fs::read_dir(work.join(format!("run-{step}")).join("checkpoints"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "sckpt"))
}

/// The output `windows` of a row: the stage `opt`, and `map` when the flow made a netlist.
pub(crate) fn outputs(work: &Path, top: &str, run: &WindowsRun) -> Result<Value> {
    let mut out = serde_json::Map::new();
    let cp = checkpoint(work, "opt")
        .with_context(|| format!("no checkpoint of the step opt under {}", work.display()))?;
    let scratch = tempfile::tempdir()?;
    let db = crate::footprint::open_db(&cp, scratch.path())?;
    let snap = db.snapshot();
    let ir = snap
        .design
        .ext::<BitIr>(&BIT)
        .context("the checkpoint of the step opt has no Bit IR")?;
    let m = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == top)
        .with_context(|| format!("no module `{top}` in the Bit IR"))?;
    out.insert("opt".to_owned(), stage(ir, m, run)?);
    if let Some(cp) = checkpoint(work, "map") {
        let db = crate::footprint::open_db(&cp, scratch.path())?;
        let snap = db.snapshot();
        let d = &snap.design;
        let t = d.top.context("the design of the step map has no top")?;
        let (ir, m) = sc_synth::map::import::import(d, t, true)
            .map_err(|e| anyhow::anyhow!("reading the netlist back: {e:?}"))?;
        out.insert("map".to_owned(), stage(&ir, m, run)?);
    }
    Ok(Value::Object(out))
}

/// One stage: the windows of module `m` and their distribution.
fn stage(ir: &BitIr, m: sc_bit::BModuleId, run: &WindowsRun) -> Result<Value> {
    let o = WindowOpts {
        count: run.count,
        seed: run.seed,
        ..WindowOpts::default()
    };
    let ex = ExactOpts {
        conflicts: run.conflicts,
        ..ExactOpts::default()
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "a measured wall time of the bench"
    )]
    let t = std::time::Instant::now();
    let report =
        analyse(ir, m, &o, &ex, &Job::new(None)).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let seconds = t.elapsed().as_secs_f64();
    let logic = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| {
            matches!(
                ir.node_kind(n),
                sc_bit::NodeKind::And | sc_bit::NodeKind::Xor
            )
        })
        .count();
    Ok(distribution(&report, logic, seconds))
}

/// The distribution of a report as the output of a stage.
pub(crate) fn distribution(r: &Report, logic_nodes: usize, seconds: f64) -> Value {
    let mut v = serde_json::Map::new();
    v.insert("logic_nodes".to_owned(), json!(logic_nodes));
    v.insert("sampled".to_owned(), json!(r.roots));
    v.insert("classes".to_owned(), json!(r.classes));
    v.insert("open_classes".to_owned(), json!(r.open_classes));
    v.insert("seconds".to_owned(), json!(seconds));
    for k in 4..=6u8 {
        let rows: Vec<_> = r.rows.iter().filter(|x| x.k == k).collect();
        let (mut g0, mut g1, mut g2, mut und, mut nodes) = (0u64, 0u64, 0u64, 0u64, 0u64);
        for x in &rows {
            nodes += u64::from(x.gain);
            if x.open {
                und += 1;
            } else {
                match x.gain {
                    0 => g0 += 1,
                    1 => g1 += 1,
                    _ => g2 += 1,
                }
            }
        }
        v.insert(
            format!("k{k}"),
            json!({"rows": rows.len(), "gap0": g0, "gap1": g1, "gap2": g2,
                   "undecided": und, "nodes": nodes}),
        );
    }
    // Per root, the best proven gain over the leaf counts.
    let mut best: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    for x in &r.rows {
        let e = best.entry(x.root.raw()).or_insert(0);
        *e = (*e).max(x.gain);
    }
    let improvable = best.values().filter(|&&g| g > 0).count();
    let recoverable: u64 = best.values().map(|&g| u64::from(g)).sum();
    v.insert("improvable_roots".to_owned(), json!(improvable));
    v.insert("recoverable".to_owned(), json!(recoverable));
    Value::Object(v)
}

fn num(v: &Value, path: &[&str]) -> u64 {
    let mut cur = v;
    for p in path {
        match cur.get(p) {
            Some(x) => cur = x,
            None => return 0,
        }
    }
    cur.as_u64().unwrap_or(0)
}

/// The table printed after the sweep: per design and stage, the distribution of the gap of the
/// best window of each sampled root, by leaf count, and the estimate of the recoverable nodes.
pub(crate) fn report(rows: &[(String, Value)]) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "windows: gap = cone gates minus the exact XAG optimum, best window per root and leaf count"
    );
    let _ = writeln!(
        s,
        "{:<22} {:<4} {:>3} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7} {:>8} {:>10} {:>5}",
        "design",
        "at",
        "k",
        "rows",
        "gap0",
        "gap1",
        "gap2+",
        "undec",
        "nodes",
        "roots>0",
        "est.recov",
        "open"
    );
    for (id, w) in rows {
        for st in ["opt", "map"] {
            let Some(sv) = w.get(st) else { continue };
            let sampled = num(sv, &["sampled"]).max(1);
            let logic = num(sv, &["logic_nodes"]);
            for k in 4..=6 {
                let key = format!("k{k}");
                let _ = writeln!(
                    s,
                    "{:<22} {:<4} {:>3} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7}",
                    id,
                    st,
                    k,
                    num(sv, &[&key, "rows"]),
                    num(sv, &[&key, "gap0"]),
                    num(sv, &[&key, "gap1"]),
                    num(sv, &[&key, "gap2"]),
                    num(sv, &[&key, "undecided"]),
                    num(sv, &[&key, "nodes"]),
                );
            }
            let rec = num(sv, &["recoverable"]);
            let est = rec as f64 * logic as f64 / sampled as f64;
            let _ = writeln!(
                s,
                "{:<22} {:<4} {:>3} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7} {:>8} {:>10.0} {:>5}",
                id,
                st,
                "all",
                sampled,
                "",
                "",
                "",
                "",
                rec,
                num(sv, &["improvable_roots"]),
                est,
                num(sv, &["open_classes"]),
            );
        }
    }
    let _ = writeln!(
        s,
        "nodes: proven gain summed over the rows of that leaf count; all: the best gain of each \
         sampled root, summed; est.recov: that sum scaled to all logic nodes of the module (windows \
         overlap, so not a total); open: NPN classes whose optimum the budget left open."
    );
    s
}
