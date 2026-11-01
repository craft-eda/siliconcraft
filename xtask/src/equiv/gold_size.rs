//! `cargo xtask equiv gold-size`: where the AND gates of the two sides of a netlist run come from.
//!
//! Maps the gold RTL (an AST JSON from `equiv survey --save-ast`) and a netlist as the netlist
//! run does, encodes each side alone with `sc_equiv_model::profile::profile` (gold dual, impl
//! two-valued) and prints: the totals of each side (all gates, the gates in the cone of the
//! roots, the live gates after structural hashing, the next-state logic, the rail cones, the
//! latches, the register bits an x source reaches), the top instances of each side (a library
//! cell instance counts for the module instance that holds it), the gold gates by op, the x
//! sources of gold, the largest gold nodes and the register file on both sides. The reduced
//! counts are those of the search AIG: the latches that `sc_equiv_search::prune::zero_latches`
//! shows 0 taken as 0, then structural hashing, constant folding and the cone. With
//! `--gold-two` it adds the gold side encoded two-valued. A measurement: it fails only when a
//! side does not map.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use sc_equiv_rtl::model::aig::Aig;
use sc_equiv_rtl::model::blast::Encoding;
use sc_equiv_rtl::model::cells::{CellLib, from_liberty};
use sc_equiv_rtl::model::ir::Edge;
use sc_equiv_rtl::model::profile::{NodeRow, Profile, profile};
use sc_equiv_rtl::model::rules::Rules;
use sc_equiv_rtl::model::seq::ClockSpec;

/// The options of the command.
pub struct Opts<'a> {
    pub ast: &'a Path,
    pub netlist: &'a Path,
    pub liberty: Option<&'a Path>,
    pub top: &'a str,
    pub clock: &'a str,
    pub gold_two: bool,
    pub rows: usize,
}

fn diags(ds: &[sc_api::diag::Diagnostic]) -> anyhow::Error {
    let text: Vec<String> = ds
        .iter()
        .take(8)
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect();
    anyhow!("{}", text.join("\n"))
}

/// Runs the command.
///
/// # Errors
///
/// When an input cannot be read or a side does not map or encode.
pub fn run(o: &Opts<'_>) -> Result<()> {
    let lib_path: PathBuf = match o.liberty {
        Some(p) => p.to_owned(),
        None => PathBuf::from(
            std::env::var("SC_SKY130_HD").context("SC_SKY130_HD (run inside nix develop)")?,
        )
        .join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
    };
    let lib_bytes = std::fs::read(&lib_path).with_context(|| lib_path.display().to_string())?;
    let (lib, _) = sc_io::liberty::read(&lib_bytes, "lib").map_err(|d| diags(&d))?;
    let cells = from_liberty(&lib).map_err(|d| diags(&d))?;
    let rules = Rules::exact();
    let ast_bytes = std::fs::read(o.ast).with_context(|| o.ast.display().to_string())?;
    let (ast, _) = sc_equiv_rtl::json::read(&ast_bytes).map_err(|d| diags(&d))?;
    let gold = sc_equiv_rtl::map::map_with(
        &ast,
        o.top,
        Some(&cells),
        &rules,
        &sc_equiv_rtl::map::MapOptions::default(),
    )
    .map_err(|d| diags(&d))?;
    let src = std::fs::read(o.netlist).with_context(|| o.netlist.display().to_string())?;
    let (nl, _) = sc_io::verilog::read(&src, "netlist.v").map_err(|d| diags(&d))?;
    let deps = sc_equiv_net::CellDeps::from_liberty(&lib);
    let imp =
        sc_equiv_net::map_netlist_with(&nl, o.top, &cells, &deps, &rules).map_err(|d| diags(&d))?;
    let clock = ClockSpec::One {
        port: o.clock.to_owned(),
        edge: Edge::Pos,
    };
    let zeros = |a: &Aig| -> Vec<u32> {
        sc_equiv_search::prune::zero_latches(a)
            .into_iter()
            .filter_map(|id| a.latch(id).map(|l| l.var))
            .collect()
    };
    // What-if: every x latch 0, as if an invariant proved it.
    let all_x = |a: &Aig| -> Vec<u32> {
        a.latches()
            .iter()
            .filter(|l| l.name.rsplit_once('.').is_some_and(|(_, t)| t == "x"))
            .map(|l| l.var)
            .collect()
    };
    let g = profile(&gold, &clock, Encoding::Dual, &rules, &zeros).map_err(|d| diags(&d))?;
    let i = profile(&imp, &clock, Encoding::Two, &rules, &zeros).map_err(|d| diags(&d))?;
    let gx = profile(&gold, &clock, Encoding::Dual, &rules, &all_x).map_err(|d| diags(&d))?;
    let mut sides = vec![("gold", &g), ("impl", &i), ("gold x-latches 0", &gx)];
    let two;
    if o.gold_two {
        two = profile(&gold, &clock, Encoding::Two, &rules, &zeros).map_err(|d| diags(&d))?;
        sides.push(("gold two", &two));
    }
    totals(&sides);
    println!();
    instances("gold", &g, &cells, o.rows);
    println!();
    instances("impl", &i, &cells, o.rows);
    println!();
    instances("gold x-latches 0", &gx, &cells, o.rows);
    println!();
    if let Some((_, t)) = sides.iter().find(|(n, _)| *n == "gold two") {
        instances("gold two", t, &cells, o.rows);
        println!();
    }
    by_op("gold", &g);
    println!();
    x_sources(&g, o.rows);
    println!();
    largest(&g, o.rows);
    println!();
    regfile(&g, &i, &cells);
    Ok(())
}

fn totals(sides: &[(&str, &Profile)]) {
    println!(
        "side\tands\tlive\tstrashed\treduced\tnext\tnext-live\tnext-reduced\tother\tv-cone-only\tx-cone-only\tboth-cones\tred-v-only\tred-x-only\tred-both\tv-latches\tx-latches\tzero-v\tzero-x\tx-reach-reg-bits\treg-bits"
    );
    for (name, p) in sides {
        println!(
            "{name}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            p.ands,
            p.live,
            p.strashed,
            p.reduced,
            p.next.0,
            p.next.1,
            p.next_reduced,
            p.other.0,
            p.rail_cones.0,
            p.rail_cones.1,
            p.rail_cones.2,
            p.reduced_cones.0,
            p.reduced_cones.1,
            p.reduced_cones.2,
            p.latches.0,
            p.latches.1,
            p.zero_latches.0,
            p.zero_latches.1,
            p.x_reach_reg_bits.0,
            p.x_reach_reg_bits.1
        );
    }
}

/// The instance a node counts for: its path without the trailing library cell instances.
fn owner(r: &NodeRow, cells: &CellLib) -> (String, String) {
    let mut k = r.path.len();
    while k > 0 && cells.get(&r.path_modules[k]).is_some() {
        k -= 1;
    }
    (r.path[..k].join("/"), r.path_modules[k].clone())
}

#[derive(Default)]
struct Sum {
    nodes: u64,
    ands: u64,
    live: u64,
    reduced: u64,
    v: u64,
    x: u64,
    both: u64,
    dead: u64,
    xbits: u64,
    reach: u64,
    bits: u64,
}

impl Sum {
    fn add(&mut self, r: &NodeRow) {
        self.nodes += 1;
        self.ands += u64::from(r.ands);
        self.live += u64::from(r.live);
        self.reduced += u64::from(r.reduced);
        self.v += u64::from(r.v_only);
        self.x += u64::from(r.x_only);
        self.both += u64::from(r.both);
        self.dead += u64::from(r.dead);
        self.xbits += u64::from(r.x_bits);
        self.reach += u64::from(r.x_reach_bits);
        self.bits += u64::from(r.width);
    }

    fn cols(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.nodes,
            self.ands,
            self.live,
            self.reduced,
            self.v,
            self.x,
            self.both,
            self.dead,
            self.bits,
            self.xbits,
            self.reach
        )
    }
}

const HEAD: &str =
    "nodes\tands\tlive\treduced\tv-only\tx-only\tboth\tdead\tout-bits\tx-rail-bits\tx-reach-bits";

fn instances(side: &str, p: &Profile, cells: &CellLib, rows: usize) {
    let mut by: BTreeMap<(String, String), Sum> = BTreeMap::new();
    for r in &p.rows {
        by.entry(owner(r, cells)).or_default().add(r);
    }
    let mut v: Vec<_> = by.into_iter().collect();
    v.sort_by(|a, b| b.1.reduced.cmp(&a.1.reduced).then_with(|| a.0.cmp(&b.0)));
    println!("{side} by instance\tmodule\t{HEAD}");
    for ((path, module), s) in v.iter().take(rows) {
        let path = if path.is_empty() { "<top>" } else { path };
        println!("{path}\t{module}\t{}", s.cols());
    }
}

fn by_op(side: &str, p: &Profile) {
    let mut by: BTreeMap<String, Sum> = BTreeMap::new();
    for r in &p.rows {
        by.entry(r.op.clone()).or_default().add(r);
    }
    let mut v: Vec<_> = by.into_iter().collect();
    v.sort_by(|a, b| b.1.reduced.cmp(&a.1.reduced).then_with(|| a.0.cmp(&b.0)));
    println!("{side} by op\t{HEAD}");
    for (op, s) in &v {
        println!("{op}\t{}", s.cols());
    }
}

fn x_sources(p: &Profile, rows: usize) {
    let mut by: BTreeMap<(&str, String, String), u64> = BTreeMap::new();
    for r in &p.rows {
        if let Some(k) = r.x_source {
            let m = r.path_modules.last().cloned().unwrap_or_default();
            let read = r.x_reader.as_ref().map_or_else(String::new, |(op, n)| {
                format!("{op} -> {}", n.clone().unwrap_or_default())
            });
            *by.entry((k, m, read)).or_default() += 1;
        }
    }
    let mut v: Vec<_> = by.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    println!(
        "gold x sources: {} nodes",
        v.iter().map(|e| e.1).sum::<u64>()
    );
    println!("kind\tmodule\tread by\tcount");
    for ((k, m, n), c) in v.iter().take(rows) {
        println!("{k}\t{m}\t{n}\t{c}");
    }
    let mut regs: Vec<_> = p.regs.iter().filter(|r| r.3 > 0).collect();
    regs.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.cmp(b)));
    println!(
        "gold registers an x source reaches: {} of {}",
        regs.len(),
        p.regs.len()
    );
    println!("path\tregister\twidth\tx-reach-bits");
    for (path, name, w, k) in regs.iter().take(rows) {
        println!("{path}\t{name}\t{w}\t{k}");
    }
}

fn largest(p: &Profile, rows: usize) {
    let mut v: Vec<&NodeRow> = p.rows.iter().collect();
    v.sort_by_key(|r| std::cmp::Reverse(r.reduced));
    println!(
        "largest gold nodes\nmodule\tpath\top\tdriving\twidth\titems\targ-widths\tands\tlive\treduced\tv-only\tx-only\tboth\tdead"
    );
    for r in v.iter().take(rows) {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{:?}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.path_modules.last().cloned().unwrap_or_default(),
            r.path.join("/"),
            r.op,
            r.out_name.clone().unwrap_or_default(),
            r.width,
            r.arg_widths.len(),
            r.arg_widths.iter().take(4).collect::<Vec<_>>(),
            r.ands,
            r.live,
            r.reduced,
            r.v_only,
            r.x_only,
            r.both,
            r.dead
        );
    }
}

fn regfile(g: &Profile, i: &Profile, cells: &CellLib) {
    for (side, p) in [("gold", g), ("impl", i)] {
        let mut s = Sum::default();
        let mut ops: BTreeMap<String, Sum> = BTreeMap::new();
        for r in &p.rows {
            let (_, m) = owner(r, cells);
            if m.starts_with("ibex_register_file") {
                s.add(r);
                ops.entry(r.op.clone()).or_default().add(r);
            }
        }
        println!("{side} register file\t{HEAD}\n\t{}", s.cols());
        let mut v: Vec<_> = ops.into_iter().collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1.reduced));
        for (op, s) in v.iter().take(8) {
            println!("  {op}\t{}", s.cols());
        }
    }
}
