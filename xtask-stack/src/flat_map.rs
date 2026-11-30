//! `bench flat-map`: our mapper against ABC's `&nf` on the identical cut, at the map output.
//!
//! The cut is what the stage `map` covers: after `map_seq`, the literals that
//! `sc_synth::map::netlist::demands` lists (flop pins, ports, cell inputs) are the outputs of one
//! AIG per module in that order, and the sources that logic does not compute are its inputs
//! (`sc_synth::cut_dump`; an xor node is three ANDs). The AIGs are written as binary AIGER to
//! `target/bench/flat-map/<design>/cuts/m<k>.aig` (`m<k>.sinks.txt` names what reads each output).
//!
//! Ours is the netlist of the `map` step of the corpus flow (the area map, as the stage `map` makes
//! it with its defaults), unchanged. ABC's side is the pinned `yosys-abc` next to `SC_YOSYS` on each
//! AIG, with a Liberty file cut down to the cells our mapper may use (`MatchLib::comb_cells`: the
//! same `dont_use`, flag and special-purpose rules, written in library order so the file is
//! deterministic):
//!
//! ```text
//! read_lib <usable.lib>; read_aiger <cut>; &get; <mapper>; &put; write_verilog <out>
//! ```
//!
//! with the mapper of each arm below. Every process runs under `ref_pnr::measure` with a time limit
//! and a memory cap. The counts are over every module once (the modules of the netlist, not their
//! instances), on both sides, so ours and ABC's cover the same logic. Classes come from the
//! Liberty function (`cell_class`). Ours counts the combinational cells only in the table; the
//! flops are a line of their own and are not in ABC's output.
//!
//! Bias to read with every number: ours maps an XAG (XOR nodes are kept as such in the cuts and the
//! cover), while ABC gets each XOR as three ANDs and has to find the XOR cells again.
//!
//! The inverters of our netlist are attributed by what they read: a flop output, a module input
//! port, a gate whose own phase is also read by something other than an inverter (the node is used
//! in both phases, or is a leaf that the inverter turns for another cell), a gate read only through
//! inverters, another inverter, or another source. The netlist does not tell a leaf inverter from a
//! phase inverter of a node that is read in both phases, so the two are one row.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_bit::{BIT, BitIr};
use sc_db::LibSet;
use sc_synth::{CutDump, DontUse, MapOpts, MatchLib, cut_dump};
use serde_json::json;

use crate::aig_stats::{Limit, Runner};
mod ours;

use crate::cell_class::{Class, ClassMap, Classes, Kind, Tally, kind_of};
use ours::{Attribution, ModuleSide, instance_counts, ours};

/// The options of the command.
pub struct Opts {
    pub designs: Vec<String>,
    pub kit: crate::pulp::kit::Kit,
    pub threads: usize,
    pub out: Option<PathBuf>,
}

/// The mapper of the area arm. From `&nf -h` of the pinned `yosys-abc` (Yosys 0.70): `-a` the
/// SAT-based exact area rounds (`-A` of them, default 2), `-p` pin permutation (more matches),
/// `-R` the delay relaxation ratio (0 is the best possible delay), `-D` a delay constraint; `-F`
/// the area flow rounds (default 4) and `-C` the priority cuts (default 16). An area map must not
/// hold the best delay, so the delay is relaxed with `-R 1000000`.
pub const NF_AREA: &str = "&nf -p -a -R 1000000";

/// The arms: name, the commands between `&get` and `&put`.
/// The second arm puts `&dch -f` (the lighter logic synthesis of `&dch -h`) before the same mapper.
pub const ARMS: [(&str, &str); 2] = [
    ("abc_area", NF_AREA),
    ("abc_area_dch", "&dch -f; &nf -p -a -R 1000000"),
];

/// One ABC run on one AIG. Source: the first runs on `ibex.minimal` and `cv32e40p.default` (the
/// largest, one module of `ibex.full`); the limits are far above them and a run that reaches one
/// is an error, never a reason to raise it.
const MAP_LIMIT: Limit = Limit {
    timeout_s: 3600,
    mem_gib: 16,
};

/// The Liberty text with only the `cell` groups of `keep` (and everything else as it was).
///
/// # Errors
/// A text with no `library` group or with unbalanced braces.
pub(crate) fn filter_liberty(text: &str, keep: &BTreeSet<String>) -> Result<String> {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len() / 2);
    let (mut copied, mut depth, mut i) = (0usize, 0usize, 0usize);
    let mut item: Option<usize> = None;
    let mut seen_library = false;
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            c if c.is_ascii_whitespace() || c == b'\\' => {}
            c => {
                if depth == 1 && item.is_none() {
                    item = Some(i);
                }
                let ends = match c {
                    b'{' => {
                        depth += 1;
                        seen_library = true;
                        false
                    }
                    b'}' => {
                        depth = depth
                            .checked_sub(1)
                            .context("unbalanced braces in Liberty")?;
                        depth == 1
                    }
                    b';' => depth == 1,
                    _ => false,
                };
                if ends
                    && let Some(start) = item.take()
                    && let Some(name) = cell_name(&text[start..=i])
                    && !keep.contains(name)
                {
                    out.push_str(&text[copied..start]);
                    copied = i + 1;
                }
            }
        }
        i += 1;
    }
    if depth != 0 || !seen_library {
        bail!("the Liberty text has no balanced `library` group");
    }
    out.push_str(&text[copied..]);
    Ok(out)
}

/// The name of the cell of an item `cell (name) { ... }`, or `None` for any other item.
fn cell_name(item: &str) -> Option<&str> {
    let rest = item.strip_prefix("cell")?.trim_start();
    let rest = rest.strip_prefix('(')?;
    let name = rest[..rest.find(')')?].trim();
    Some(name.trim_matches('"').trim())
}

/// What ABC wrote for one module: the output ports in order and the cells (cell name, the nets
/// on its pins).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AbcNet {
    pub outputs: Vec<String>,
    pub cells: Vec<(String, Vec<String>)>,
}

/// Reads the structural Verilog of `write_verilog`: the ports of `output` declarations in order
/// and every statement that instantiates one of `cells` with its `.pin(net)` connections.
///
/// # Errors
/// A text with no module.
pub(crate) fn parse_abc_netlist(text: &str, cells: &BTreeSet<String>) -> Result<AbcNet> {
    let mut clean = String::with_capacity(text.len());
    for line in text.lines() {
        clean.push_str(line.split("//").next().unwrap_or(""));
        clean.push('\n');
    }
    let mut net = AbcNet {
        outputs: Vec::new(),
        cells: Vec::new(),
    };
    let mut modules = 0;
    for stmt in clean.split(';') {
        let s = stmt.trim();
        let first = s.split_whitespace().next().unwrap_or("");
        if first == "module" {
            modules += 1;
        } else if first == "output" {
            let list = s["output".len()..].trim();
            net.outputs.extend(
                list.split(',')
                    .map(|n| n.trim().to_owned())
                    .filter(|n| !n.is_empty()),
            );
        } else if cells.contains(first) {
            // The nets of the `.pin(net)` connections.
            let nets = s
                .split('.')
                .skip(1)
                .filter_map(|c| {
                    let open = c.find('(')?;
                    let close = c.find(')')?;
                    Some(c[open + 1..close].trim().to_owned())
                })
                .collect();
            net.cells.push((first.to_owned(), nets));
        }
    }
    if modules == 0 {
        bail!("no module in the netlist");
    }
    Ok(net)
}

/// The cells of the library by name with their kind and area: for the ABC side, where the
/// netlist names a master.
struct Catalogue<'a> {
    libs: &'a LibSet,
    map: &'static ClassMap,
}

impl Catalogue<'_> {
    fn names(&self, usable: &MatchLib) -> BTreeSet<String> {
        usable
            .comb_cells()
            .map(|c| self.libs.master(c).name.clone())
            .collect()
    }

    /// The classes of the cells ABC wrote, and the buffers it left out: ABC puts a buffer on an
    /// output that is an input (or that another output already reads), where our netlist has a
    /// wire. Only a buffer whose net is a primary output is left out; any other buffer is
    /// counted as a buffer.
    fn classes(&self, net: &AbcNet) -> Result<(Classes, Tally)> {
        let outputs: BTreeSet<&str> = net.outputs.iter().map(String::as_str).collect();
        let mut c = Classes::default();
        let mut buffers = Tally::default();
        for (name, nets) in &net.cells {
            let id = self
                .libs
                .cell(name)
                .with_context(|| format!("ABC wrote the unknown cell {name}"))?;
            let m = self.libs.master(id);
            let kind = kind_of(m, self.map);
            let pins = nets.len() as u64;
            if kind == Kind::Comb(Class::Buffer)
                && nets.iter().any(|n| outputs.contains(n.as_str()))
            {
                buffers.count += 1;
                buffers.area_um2 += m.area_um2.unwrap_or(0.0);
                buffers.pins += pins;
            } else {
                c.add(kind, m.area_um2.unwrap_or(0.0), pins);
            }
        }
        Ok((c, buffers))
    }
}

/// Writes the AIGs and sidecars of the cuts into `dir`.
fn write_cuts(dir: &Path, cuts: &[CutDump]) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut paths = Vec::new();
    for (k, c) in cuts.iter().enumerate() {
        let bytes = sc_aiger::write(&c.aig, sc_aiger::Format::Binary)
            .map_err(|d| anyhow::anyhow!("{}: {}", c.name, d.message))?;
        let p = dir.join(format!("m{k}.aig"));
        std::fs::write(&p, bytes)?;
        std::fs::write(
            dir.join(format!("m{k}.sinks.txt")),
            format!("# module {}\n{}\n", c.name, c.sinks.join("\n")),
        )?;
        paths.push(p);
    }
    Ok(paths)
}

/// The ABC script of one arm on one cut.
fn script(libs: &[PathBuf], aig: &Path, mapper: &str, out: &Path) -> String {
    // The first file is read, the others merged into it (`read_lib -m`).
    let reads: Vec<String> = libs
        .iter()
        .enumerate()
        .map(|(i, l)| {
            format!(
                "read_lib{} {}",
                if i == 0 { "" } else { " -m" },
                l.display()
            )
        })
        .collect();
    format!(
        "{}; read_aiger {}; &get; {mapper}; &put; write_verilog {}",
        reads.join("; "),
        aig.display(),
        out.display()
    )
}

/// Runs one arm on every cut (one task per module on `threads` workers, results in module order)
/// and returns the parsed netlists.
#[allow(
    clippy::too_many_arguments,
    reason = "the runner, the arm, its files and the cut"
)]
fn run_arm(
    runner: &Runner,
    arm: &str,
    mapper: &str,
    libs: &[PathBuf],
    cuts: &[PathBuf],
    dumps: &[CutDump],
    names: &BTreeSet<String>,
    dir: &Path,
    threads: usize,
) -> Result<Vec<AbcNet>> {
    std::fs::create_dir_all(dir)?;
    let results: Vec<Result<AbcNet>> = sc_kernel::run_at(threads, || {
        sc_kernel::map_range(cuts.len(), |k| {
            let out = dir.join(format!("m{k}.v"));
            let argv = [
                runner.abc().display().to_string(),
                "-c".to_owned(),
                script(libs, &cuts[k], mapper, &out),
            ];
            runner.run(
                "abc",
                MAP_LIMIT,
                dir,
                &format!("{arm}-m{k}"),
                &format!("{arm} on module {}", dumps[k].name),
                &argv,
            )?;
            let text = std::fs::read_to_string(&out)
                .with_context(|| format!("{arm}: abc wrote no {}", out.display()))?;
            let net = parse_abc_netlist(&text, names)?;
            pair_by_index(&net, &dumps[k])?;
            Ok(net)
        })
    })
    .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    results.into_iter().collect()
}

/// ABC's primary outputs are the outputs of the cut, in order: as many as the demands, named
/// `po<i>` for output `i`.
///
/// # Errors
/// A count or a name that differs.
pub(crate) fn pair_by_index(net: &AbcNet, cut: &CutDump) -> Result<()> {
    if net.outputs.len() != cut.aig.outputs.len() {
        bail!(
            "module {}: ABC wrote {} outputs for {} demands",
            cut.name,
            net.outputs.len(),
            cut.aig.outputs.len()
        );
    }
    for (i, o) in net.outputs.iter().enumerate() {
        // ABC pads the number with zeros to the width of the largest (`po00` .. `po12`).
        let number = o.strip_prefix("po").and_then(|n| n.parse::<usize>().ok());
        if number != Some(i) {
            bail!(
                "module {}: output {i} of ABC is `{o}`, not `po{i}`; the pairing by index fails",
                cut.name
            );
        }
    }
    Ok(())
}

/// One printed table of the sides.
fn table(title: &str, sides: &[(&str, &Classes)]) -> String {
    use std::fmt::Write as _;
    let mut t = format!("\n{title}: count / area um2 / pins\n{:<27}", "class");
    for (n, _) in sides {
        let _ = write!(t, " {n:>26}");
    }
    t.push('\n');
    let cell = |x: Tally| format!("{:>6} / {:>9.1} / {:>6}", x.count, x.area_um2, x.pins);
    let row = |t: &mut String, label: &str, f: &dyn Fn(&Classes) -> Tally| {
        let _ = write!(t, "{label:<27}");
        for (_, s) in sides {
            let _ = write!(t, " {:>26}", cell(f(s)));
        }
        t.push('\n');
    };
    for c in Class::ALL {
        row(&mut t, c.name(), &|s| s.of(c));
    }
    row(&mut t, "combinational total", &Classes::comb_total);
    row(&mut t, "(not gates of the map)", &|_| Tally::default());
    row(&mut t, "flops, latches, clock gates", &|s| s.seq);
    row(&mut t, "RTL library cells", &|s| s.fixed);
    row(&mut t, "tri-state, tie cells", &|s| s.other_cells);
    t
}

/// The attribution of the inverters, as printed.
fn attribution_text(title: &str, attr: &Attribution) -> String {
    format!(
        "\n{title}, by what they read:\n{}",
        attr.iter()
            .map(|(k, v)| format!("  {k}: {v}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

/// The path and the version line of the `yosys-abc` that runs.
fn abc_identity(abc: &Path) -> Result<String> {
    let real = std::fs::canonicalize(abc).unwrap_or_else(|_| abc.to_path_buf());
    let out = std::process::Command::new(abc)
        .args(["-c", "version"])
        .output()
        .with_context(|| format!("cannot run {}", abc.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let version = text.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("?");
    Ok(format!("{} ({})", real.display(), version.trim()))
}

/// Runs the command.
///
/// # Errors
/// A missing tool, the flow, a checkpoint, the cut, a limit of ABC or the output folder.
#[allow(
    clippy::too_many_lines,
    reason = "one pass per design: the flow, the cut, ours, the arms, the files"
)]
pub fn run(root: &Path, o: &Opts) -> Result<()> {
    if o.designs.is_empty() {
        bail!("name a design with --design (for example ibex.full or cv32e40p.default)");
    }
    let yosys_root = std::env::var_os("SC_YOSYS")
        .context("SC_YOSYS is not set (run inside `nix develop .#ref`)")?;
    let abc = Path::new(&yosys_root).join("bin/yosys-abc");
    if !abc.is_file() {
        bail!("{} does not exist", abc.display());
    }
    let abc_id = abc_identity(&abc)?;
    println!("yosys-abc: {abc_id}");
    println!(
        "not implemented: the delay arm (our scoped remap against `&nf` in delay mode); this is the area map only"
    );
    let out_dir = o
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/flat-map"));
    std::fs::create_dir_all(&out_dir)?;
    let runner = Runner::new(abc)?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    if kit.libertys.is_empty() {
        bail!("the kit has no Liberty file");
    }
    let liberty_texts: Vec<String> = kit
        .libertys
        .iter()
        .map(|p| std::fs::read_to_string(p).with_context(|| format!("cannot read {}", p.display())))
        .collect::<Result<_>>()?;
    let dont_use = DontUse::new(&kit.dont_use).map_err(|d| anyhow::anyhow!("{d:?}"))?;
    let table_text = crate::pulp::synth::equiv_table(&std::fs::read_to_string(
        root.join(crate::pulp::synth::EQUIV_TABLE),
    )?)?;
    // The map of the flow runs with the defaults of the `map.*` knobs: the flow gets no knob of
    // that namespace here (the sets are the equivalence knobs only), so `MapOpts::default()` is
    // what the stage `map` ran with. A set that touched `map.*` would make the cut differ.
    let opts = MapOpts::default();
    for d in &o.designs {
        let entry = table_text.get(d).with_context(|| {
            format!(
                "{} has no clock and resets for {d}",
                crate::pulp::synth::EQUIV_TABLE
            )
        })?;
        let sets = crate::pulp::synth::equiv_sets(entry)?;
        if let Some(s) = sets.iter().find(|s| s.contains("map.")) {
            bail!("{d}: the flow set `{s}` touches the map; the cut is made with the map defaults");
        }
        let logs = crate::footprint::run_flow_to(
            root,
            &crate::footprint::FlowRun {
                kit: o.kit,
                sets: &sets,
                threads: o.threads,
                stop: "map",
                keep: &["constraints", "map"],
            },
            d,
        )?;
        let dir = out_dir.join(d);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let open = |step: &str| -> Result<(tempfile::TempDir, sc_db::Db)> {
            let cp = crate::footprint::find(&logs, d, step)
                .with_context(|| format!("{d}: no checkpoint of {step}"))?;
            let scratch = tempfile::tempdir()?;
            let db = crate::footprint::open_db(&cp, scratch.path())?;
            Ok((scratch, db))
        };
        // The cut, at the input of the map.
        let (_s1, db) = open("constraints")?;
        let snap = db.snapshot();
        let ir = snap
            .design
            .ext::<BitIr>(&BIT)
            .with_context(|| format!("{d}: the checkpoint has no Bit IR"))?;
        let libs = snap
            .design
            .libs
            .as_deref()
            .with_context(|| format!("{d}: no library set"))?;
        let usable = MatchLib::new(libs, &dont_use).map_err(|x| anyhow::anyhow!("{x:?}"))?;
        let cuts = sc_kernel::run_at(o.threads, || cut_dump(ir, &usable, libs, &opts))
            .map_err(|e| anyhow::anyhow!("{e:?}"))?
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let paths = write_cuts(&dir.join("cuts"), &cuts)?;
        let cat = Catalogue {
            libs,
            map: ClassMap::standard(),
        };
        let names = cat.names(&usable);
        let mut lib_paths = Vec::new();
        for (i, text) in liberty_texts.iter().enumerate() {
            let p = dir.join(format!("usable{i}.lib"));
            std::fs::write(&p, filter_liberty(text, &names)?)?;
            lib_paths.push(p);
        }
        // Ours, per module, and the weight of each module.
        let (_s2, mdb) = open("map")?;
        let msnap = mdb.snapshot();
        let sides_ours: Vec<ModuleSide> = ours(&msnap.design, libs);
        let weight = instance_counts(&msnap.design);
        let w_of = |name: &str| weight.get(name).copied().unwrap_or(0);
        let mut per_def: Vec<(String, Classes, Classes)> = Vec::new();
        let (mut c_def, mut c_w) = (Classes::default(), Classes::default());
        let (mut a_def, mut a_w) = (Attribution::new(), Attribution::new());
        for m in &sides_ours {
            c_def.merge(&m.classes);
            c_w.merge_scaled(&m.classes, w_of(&m.name));
            for (k, v) in &m.attr {
                *a_def.entry(k).or_default() += v;
                *a_w.entry(k).or_default() += v * w_of(&m.name);
            }
        }
        per_def.push(("ours".to_owned(), c_def, c_w));
        let mut rows = vec![json!({
            "side": "ours", "per_definition": per_def[0].1, "instance_weighted": per_def[0].2,
            "inverter_attribution_per_definition": a_def,
            "inverter_attribution_instance_weighted": a_w,
        })];
        // ABC.
        for (arm, mapper) in ARMS {
            let nets = run_arm(
                &runner,
                arm,
                mapper,
                &lib_paths,
                &paths,
                &cuts,
                &names,
                &dir.join(arm),
                o.threads,
            )?;
            let (mut c_def, mut c_w, mut dropped) =
                (Classes::default(), Classes::default(), Tally::default());
            for (n, cut) in nets.iter().zip(&cuts) {
                let (x, b) = cat.classes(n)?;
                c_def.merge(&x);
                c_w.merge_scaled(&x, w_of(&cut.name));
                dropped.count += b.count;
                dropped.area_um2 += b.area_um2;
                dropped.pins += b.pins;
            }
            println!(
                "{arm}: {} buffers on primary outputs left out ({:.1} um2, per definition)",
                dropped.count, dropped.area_um2
            );
            rows.push(json!({
                "side": arm, "mapper": mapper,
                "per_definition": c_def, "instance_weighted": c_w,
                "output_buffers_left_out_per_definition": dropped,
            }));
            per_def.push((arm.to_owned(), c_def, c_w));
        }
        let view_def: Vec<(&str, &Classes)> =
            per_def.iter().map(|(n, c, _)| (n.as_str(), c)).collect();
        let view_w: Vec<(&str, &Classes)> =
            per_def.iter().map(|(n, _, c)| (n.as_str(), c)).collect();
        print!(
            "{}",
            table(
                &format!("{d}, per definition ({} modules, each once)", cuts.len()),
                &view_def
            )
        );
        print!(
            "{}",
            table(
                &format!("{d}, instance-weighted (each module times its instances)"),
                &view_w
            )
        );
        println!(
            "{}",
            attribution_text(&format!("{d}: our inverters per definition"), &a_def)
        );
        println!(
            "{}",
            attribution_text(&format!("{d}: our inverters instance-weighted"), &a_w)
        );
        println!(
            "bias: ours maps an XAG (XOR nodes), ABC gets each XOR as three ANDs; area map only, no delay arm"
        );
        let doc = json!({
            "design": d, "threads": o.threads, "flow_sets": sets,
            "view": "V1: counts at the map output, area map",
            "yosys_abc": abc_id,
            "not_implemented": "the delay arm (the scoped remap against &nf in delay mode)",
            "modules": cuts.len(),
            "instance_counts": weight,
            "cut_outputs": cuts.iter().map(|c| c.aig.outputs.len()).sum::<usize>(),
            "cut_demands": cuts.iter().map(|c| c.sinks.len()).sum::<usize>(),
            "cut_ands": cuts.iter().map(|c| c.aig.ands.len()).sum::<usize>(),
            "map_options": {"cut_size": opts.cut_size, "priority_cuts": opts.priority_cuts, "multi_output": opts.multi_output},
            "usable_cells": names.len(),
            "bias": "ours maps an XAG (XOR nodes); ABC gets each XOR as three ANDs",
            "commit": crate::pulp::elaborate::git(root, &["rev-parse", "HEAD"]),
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
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    const LIB: &str = r#"library (x) {
  time_unit : "1ns";
  /* cell (gone) { */
  lu_table_template (t) { variable_1 : a; }
  cell ("c_a") { area : 1.0; pin (A) { function : "{x}"; } }
  cell (c_b) { area : 2.0; }
  cell (c_c) { area : 3.0; }
}
"#;

    #[test]
    fn the_filter_keeps_the_named_cells_and_all_the_rest() {
        let keep: BTreeSet<String> = ["c_a", "c_c"].iter().map(|s| (*s).to_owned()).collect();
        let out = filter_liberty(LIB, &keep).unwrap();
        assert!(
            out.contains("c_a") && out.contains("c_c") && !out.contains("c_b"),
            "{out}"
        );
        assert!(
            out.contains("lu_table_template") && out.contains("time_unit"),
            "{out}"
        );
        assert!(out.contains("/* cell (gone) { */"), "{out}");
        // The braces in the comment and in the string stay: 7 opening and 6 closing in all.
        assert_eq!(
            (out.matches('{').count(), out.matches('}').count()),
            (7, 6),
            "{out}"
        );
        assert!(filter_liberty("cell (a) ;", &keep).is_err());
    }

    #[test]
    fn the_abc_netlist_is_read_by_cell_and_output_order() {
        let text = "module top ( pi0, po0, po1 );\n  input pi0;\n  output po0, po1;\n  wire n1;\n  c_a g0 ( .A(pi0), .Y(n1) );\n  c_b g1 ( .A(n1), .B(pi0), .Y(po0) );\n  assign po1 = 1'b0;\nendmodule\n";
        let cells: BTreeSet<String> = ["c_a", "c_b"].iter().map(|s| (*s).to_owned()).collect();
        let n = parse_abc_netlist(text, &cells).unwrap();
        assert_eq!(n.outputs, vec!["po0", "po1"]);
        assert_eq!(
            n.cells,
            vec![
                ("c_a".to_owned(), vec!["pi0".to_owned(), "n1".to_owned()]),
                (
                    "c_b".to_owned(),
                    vec!["n1".to_owned(), "pi0".to_owned(), "po0".to_owned()]
                )
            ]
        );
    }

    #[test]
    fn the_pairing_by_index_fails_on_a_count_or_a_name() {
        let cut = CutDump {
            module: sc_bit::BitIr::new().add_module("m"),
            name: "m".to_owned(),
            aig: sc_aiger::Aig {
                max_var: 1,
                inputs: vec![2],
                outputs: vec![2, 3],
                ..sc_aiger::Aig::default()
            },
            sinks: vec!["a".to_owned(), "b".to_owned()],
            demand_po: vec![0, 1],
        };
        let net = |o: &[&str]| AbcNet {
            outputs: o.iter().map(|s| (*s).to_owned()).collect(),
            cells: Vec::new(),
        };
        pair_by_index(&net(&["po0", "po1"]), &cut).unwrap();
        // ABC pads the numbers to a common width.
        pair_by_index(&net(&["po00", "po01"]), &cut).unwrap();
        assert!(pair_by_index(&net(&["po0"]), &cut).is_err());
        assert!(pair_by_index(&net(&["po1", "po0"]), &cut).is_err());
    }
}
