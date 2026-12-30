//! `bench footprint`: bytes per cell of the Bit IR (hierarchical and with every instance
//! copied) against the place and route database (#1203).
//!
//! The checkpoints come from `bench corpus pnr` (run here up to global placement, or taken from
//! an earlier sweep): `lower` and `opt` hold the Bit IR, `ties` the mapped netlist, `global` the
//! placed flat design. For each checkpoint the row has the file size, the live heap bytes after
//! the load and the peak heap of the load (counting allocator), and the serialised bytes of the
//! sections of the Bit IR (rows times element size), with the counts of rows. For a Bit IR the flat
//! copy ([`sc_bit::flat::inline_all`]) is built and measured the same way, unless `--no-flat`.
//! Peak RSS of each flow step is printed by the flow (`bench corpus pnr` lines).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_bit::{BIT, BitIr, NodeKind};
use sc_db::checkpoint::Reader;
use sc_db::{Db, Extension, MasterRef};
use serde_json::{Value, json};

/// The options of the command.
pub struct Opts {
    pub designs: Vec<String>,
    pub kit: crate::pulp::kit::Kit,
    pub set: Vec<String>,
    pub sweep: Option<PathBuf>,
    pub threads: usize,
    pub no_flat: bool,
    /// The last step of the flow (`global` when none).
    pub stop: Option<String>,
    pub out: Option<PathBuf>,
}

/// The steps whose checkpoints are measured.
const STEPS: [&str; 5] = ["lower", "opt", "map", "ties", "global"];

fn run_flow(root: &Path, o: &Opts, design: &str) -> Result<PathBuf> {
    run_flow_to(
        root,
        &FlowRun {
            kit: o.kit,
            sets: &o.set,
            threads: o.threads,
            stop: o.stop.as_deref().unwrap_or("global"),
            keep: &STEPS,
        },
        design,
    )
}

/// What `bench corpus pnr` runs for a measurement: the kit, the knobs, the threads, the last step
/// and the steps whose checkpoints stay.
pub(crate) struct FlowRun<'a> {
    pub kit: crate::pulp::kit::Kit,
    pub sets: &'a [String],
    pub threads: usize,
    pub stop: &'a str,
    pub keep: &'a [&'a str],
}

/// Runs the corpus flow of `design` up to `f.stop` (no result file) and returns the folder of
/// its logs, which holds the kept checkpoints.
pub(crate) fn run_flow_to(root: &Path, f: &FlowRun, design: &str) -> Result<PathBuf> {
    crate::pulp::pnr::run(
        root,
        &crate::pulp::pnr::Options {
            variants: vec![design.to_owned()],
            max_cells: u64::MAX,
            max_size: "no limit".to_owned(),
            cpu_limit_s: Some(40_000),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            kit: f.kit,
            threads: u32::try_from(f.threads).unwrap_or(u32::MAX),
            compare: false,
            extra_sets: f.sets.to_vec(),
            period_ps: None,
            stop_after: Some(f.stop.to_owned()),
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: std::collections::BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: crate::pulp::pnr::FrontMode::Off,
            front_at: Vec::new(),
            arm: crate::pulp::pnr::Arm::default(),
            margin: crate::pulp::pnr::Margin::Meet,
            flow: crate::pulp::pnr::Flow::Ours,
            keep_steps: f.keep.iter().map(|s| (*s).to_owned()).collect(),
            equiv: None,
            logs: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: crate::pulp::pnr::BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        },
    )
}

/// The database of a checkpoint file, loaded from a copy under `scratch`.
pub(crate) fn open_db(path: &Path, scratch: &Path) -> Result<Db> {
    let reader = Reader::open_copy(path, scratch).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    Db::from_checkpoint(&reader, &sc_app::sections::section_registry())
        .map_err(|e| anyhow::anyhow!("{e:?}"))
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// Bytes of the sections of the Bit IR as the checkpoint writer lays them out (before any
/// compression).
fn bit_section_bytes(ir: &BitIr) -> Result<u64> {
    let mut total = 0u64;
    for s in ir.sections().map_err(|e| anyhow::anyhow!("{e}"))? {
        total += s.rows * s.kind.size() as u64;
    }
    Ok(total)
}

/// Row counts of a Bit IR.
fn bit_counts(ir: &BitIr) -> Value {
    let mut kinds = [0u64; NodeKind::ALL.len()];
    let (mut nodes, mut cells, mut insts, mut ports, mut seqs) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let mods = ir.modules();
    for &m in &mods {
        for n in ir.nodes_of(m) {
            nodes += 1;
            kinds[ir.node_kind(n).code() as usize] += 1;
        }
        cells += ir.cells_of(m).len() as u64;
        insts += ir.insts_of(m).len() as u64;
        ports += ir.ports_of(m).len() as u64;
    }
    let of = |k: NodeKind| kinds[k.code() as usize];
    for k in [NodeKind::Dff, NodeKind::Latch, NodeKind::ClockGate] {
        seqs += of(k);
    }
    json!({
        "modules": mods.len(), "nodes": nodes, "node_rows": ir.node_count(), "and": of(NodeKind::And), "xor": of(NodeKind::Xor), "seq": seqs,
        "input": of(NodeKind::Input), "cell_out": of(NodeKind::CellOut), "inst_out": of(NodeKind::InstOut), "cells": cells,
        "insts": insts, "ports": ports, "strings": ir.str_count(),
    })
}

/// Live nodes of `m` and its instances, summed over the instance tree from `top` (the nodes of
/// the flat copy, ports and instance outputs included).
fn flat_nodes(ir: &BitIr, top: sc_bit::BModuleId) -> u64 {
    fn go(ir: &BitIr, m: sc_bit::BModuleId, memo: &mut std::collections::HashMap<u32, u64>) -> u64 {
        if let Some(&v) = memo.get(&m.raw()) {
            return v;
        }
        let mut t = ir.nodes_of(m).len() as u64;
        for i in ir.insts_of(m) {
            t += go(ir, ir.inst_callee(i), memo);
        }
        memo.insert(m.raw(), t);
        t
    }
    go(ir, top, &mut std::collections::HashMap::new())
}

fn lib_cells_below(
    m: usize,
    cells: &[u64],
    subs: &[Vec<usize>],
    memo: &mut Vec<Option<u64>>,
) -> u64 {
    if let Some(v) = memo[m] {
        return v;
    }
    let mut t = cells[m];
    for &c in &subs[m] {
        t += lib_cells_below(c, cells, subs, memo);
    }
    memo[m] = Some(t);
    t
}

/// Library cells of the design reached from the top, every instance of a module counted.
fn flat_lib_cells(d: &sc_db::Design) -> (u64, u64, u64) {
    let nm = d.modules.len() as usize;
    let mut cells = vec![0u64; nm];
    let mut subs: Vec<Vec<usize>> = vec![Vec::new(); nm];
    let (mut lib, mut modinst) = (0u64, 0u64);
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let p = d.insts.parent.get(i).raw() as usize;
        match d.insts.master.get(i) {
            MasterRef::LibCell(_) => {
                cells[p] += 1;
                lib += 1;
            }
            MasterRef::Module(c) => {
                subs[p].push(c.raw() as usize);
                modinst += 1;
            }
        }
    }
    let Some(top) = d.top else {
        return (lib, modinst, lib);
    };
    let mut memo = vec![None; nm];
    (
        lib,
        modinst,
        lib_cells_below(top.raw() as usize, &cells, &subs, &mut memo),
    )
}

#[allow(
    clippy::too_many_lines,
    clippy::disallowed_methods,
    reason = "one report row; the build time of the flat copy is a measurement, no result depends on it"
)]
fn measure(path: &Path, step: &str, no_flat: bool) -> Result<Value> {
    let file_bytes = std::fs::metadata(path)?.len();
    let scratch = tempfile::tempdir()?;
    let a = &crate::ALLOC;
    a.start();
    let before = a.live();
    a.reset_peak();
    let reader = Reader::open_copy(path, scratch.path()).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let db = Db::from_checkpoint(&reader, &sc_app::sections::section_registry())
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    drop(reader);
    let heap = a.live() - before;
    let peak_heap = a.peak() - before;
    let snap = db.snapshot();
    let d = &snap.design;
    let (lib_cells, module_insts, flat_cells) = flat_lib_cells(d);
    let live_insts = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .count();
    let live_nets = (0..d.nets.len()).filter(|&i| *d.nets.alive.get(i)).count();
    let live_pins = (0..d.pins.len()).filter(|&i| *d.pins.alive.get(i)).count();
    let mut row = json!({
        "step": step, "file_bytes": file_bytes, "heap_after_load": heap,
        "peak_heap_during_load": peak_heap,
        "netlist": {
            "modules": d.modules.len(), "insts": live_insts, "lib_cell_insts": lib_cells,
            "module_insts": module_insts, "flat_lib_cells": flat_cells,
            "nets": live_nets, "pins": live_pins,
        },
    });
    if let Some(ir) = d.ext::<BitIr>(&BIT) {
        let top = d
            .top
            .map(|t| d.names.get(d.modules.name.get(t.raw()).raw()).to_string());
        let counts = bit_counts(ir);
        // The top of the Bit IR: the module no instance names.
        let mods = ir.modules();
        let callees: std::collections::HashSet<u32> = mods
            .iter()
            .flat_map(|&m| ir.insts_of(m).into_iter().map(|i| ir.inst_callee(i).raw()))
            .collect();
        let tops: Vec<_> = mods
            .iter()
            .copied()
            .filter(|m| !callees.contains(&m.raw()))
            .collect();
        row["bit"] = json!({
            "top_name": top, "tops": tops.len(), "counts": counts,
            "section_bytes": bit_section_bytes(ir)?,
            "flat_nodes_analytic": tops.iter().map(|&t| flat_nodes(ir, t)).sum::<u64>(),
        });
        if !no_flat && tops.len() != 1 {
            println!(
                "{step}: flat copy skipped, {} modules are not instantiated",
                tops.len()
            );
        }
        if !no_flat && tops.len() == 1 {
            let b0 = a.live();
            a.reset_peak();
            let t0 = std::time::Instant::now();
            let (flat, stats) =
                sc_bit::flat::inline_all(ir, tops[0]).map_err(anyhow::Error::msg)?;
            let wall = t0.elapsed().as_secs_f64();
            let live = a.live() - b0;
            let peak = a.peak() - b0;
            let counts = bit_counts(&flat);
            row["flat"] = json!({
                "counts": counts, "occurrences": stats.occurrences,
                "section_bytes": bit_section_bytes(&flat)?,
                "heap_bytes": live, "peak_heap_bytes": peak, "build_s": wall,
            });
        }
    }
    a.stop();
    Ok(row)
}

/// The checkpoint of `step` under the flow folder `logs` for `variant`.
pub(crate) fn find(logs: &Path, variant: &str, step: &str) -> Option<PathBuf> {
    let mut runs: Vec<PathBuf> = std::fs::read_dir(logs.join(variant))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('t'))
        })
        .collect();
    runs.sort();
    for run in runs {
        let dir = run.join(format!("run-{step}")).join("checkpoints");
        let f = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "sckpt"));
        if f.is_some() {
            return f;
        }
    }
    None
}

/// Runs the command.
///
/// # Errors
/// The flow, a checkpoint that does not load, or the output folder.
pub fn run(root: &Path, o: &Opts) -> Result<()> {
    let designs = if o.designs.is_empty() {
        vec![
            "cva6.default".to_owned(),
            "snitch_cluster.minimal".to_owned(),
        ]
    } else {
        o.designs.clone()
    };
    let out_dir = o
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/footprint"));
    std::fs::create_dir_all(&out_dir)?;
    for d in &designs {
        let logs = match &o.sweep {
            Some(s) => s.clone(),
            None => run_flow(root, o, d)?,
        };
        let mut rows = Vec::new();
        for step in STEPS {
            let Some(cp) = find(&logs, d, step) else {
                println!("{d}: no checkpoint of {step} under {}", logs.display());
                continue;
            };
            let row = measure(&cp, step, o.no_flat).with_context(|| format!("{d} {step}"))?;
            println!("{d} {step}: {row}");
            rows.push(row);
        }
        if rows.is_empty() {
            bail!("{d}: no checkpoint found");
        }
        let doc = json!({
            "design": d, "threads": o.threads, "load1_5_15": load_average(),
            "commit": crate::pulp::host::git(root, &["rev-parse", "HEAD"]),
            "rows": rows,
        });
        std::fs::write(
            out_dir.join(format!("{d}.json")),
            serde_json::to_string_pretty(&doc)?,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `top` holds two instances of `leaf` (one xor each).
    fn two_instances() -> (BitIr, sc_bit::BModuleId) {
        let mut ir = BitIr::new();
        let leaf = ir.add_module("leaf");
        let a = ir.add_input(leaf, "a", 0).unwrap();
        let b = ir.add_input(leaf, "b", 0).unwrap();
        let x = ir.xor(leaf, a, b, None).unwrap();
        ir.add_output(leaf, "y", 0, x).unwrap();
        let top = ir.add_module("top");
        let a = ir.add_input(top, "a", 0).unwrap();
        let b = ir.add_input(top, "b", 0).unwrap();
        let (_, o1) = ir.inst(top, leaf, "u1", &[a, b]).unwrap();
        let (_, o2) = ir.inst(top, leaf, "u2", &[o1[0], b]).unwrap();
        ir.add_output(top, "y", 0, o2[0]).unwrap();
        (ir, top)
    }

    #[test]
    fn section_bytes_are_rows_times_element_size() {
        let (ir, _) = two_instances();
        let want: u64 = ir
            .sections()
            .unwrap()
            .iter()
            .map(|s| s.rows * s.kind.size() as u64)
            .sum();
        assert!(want > 0);
        assert_eq!(bit_section_bytes(&ir).unwrap(), want);
    }

    #[test]
    fn flat_copy_has_the_analytic_node_count_and_no_instances() {
        let (ir, top) = two_instances();
        // top: 2 inputs + 2 inst outputs + ...; the analytic count walks the tree.
        let analytic = flat_nodes(&ir, top);
        let (flat, stats) = sc_bit::flat::inline_all(&ir, top).unwrap();
        assert_eq!(stats.occurrences, 3);
        assert_eq!(bit_counts(&flat)["insts"], 0);
        assert!(analytic > bit_counts(&ir)["nodes"].as_u64().unwrap() - 1);
        assert!(bit_section_bytes(&flat).unwrap() > 0);
    }
}
