//! `cargo xtask equiv gold-size`: where the AND gates of the two sides of a netlist run come from.
//!
//! Maps the gold RTL (an AST JSON from `equiv survey --save-ast`) and a netlist as the netlist
//! run does, encodes each side alone with `sc_equiv_model::profile::profile` (gold dual, impl
//! two-valued) and prints: the totals of each side (all gates, the gates in the cone of the
//! roots, the live gates after structural hashing, the next-state logic, the rail cones, the
//! latches, the register bits an x source reaches), the top instances of each side (a library
//! cell instance counts for the module instance that holds it), the gold gates by op, the x
//! sources of gold, the largest gold nodes and, on both sides, the instances of the modules whose
//! name starts with `--focus` (the register file by default). The reduced counts are those of
//! the search AIG: the latches that `sc_equiv_search::prune::zero_latches` shows 0 taken as 0,
//! then structural hashing, constant folding and the cone; a test checks them against
//! `sc_equiv_search::prune::Reduced` on a small model. With `--gold-two` it adds the gold side
//! encoded two-valued, the what-if of every x latch at 0 is always printed. `--x-sources`
//! prints instead the gold x sources that something reads, the registers each reaches alone
//! and a simulation of the dual encoding from reset. A measurement: it fails only when a side
//! does not map.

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
    pub x_sources: bool,
    pub pair_drops: Option<usize>,
    pub rows: usize,
    /// The module name prefix of the instances whose table is printed at the end.
    pub focus: &'a str,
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
    let (lib, _) = sc_liberty::read(&lib_bytes, "lib").map_err(|d| diags(&d))?;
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
    // These measurements encode the model without a miter, which would lower the side conditions.
    if !gold.side_conditions.is_empty() {
        return Err(anyhow!(
            "gold has side conditions, which this measurement ignores"
        ));
    }
    let src = std::fs::read(o.netlist).with_context(|| o.netlist.display().to_string())?;
    let (nl, _) = sc_verilog::read(&src, "netlist.v").map_err(|d| diags(&d))?;
    let deps = sc_equiv_net::CellDeps::from_liberty(&lib);
    let imp =
        sc_equiv_net::map_netlist_with(&nl, o.top, &cells, &deps, &rules).map_err(|d| diags(&d))?;
    let clock = ClockSpec::One {
        port: o.clock.to_owned(),
        edge: Edge::Pos,
    };
    if let Some(n) = o.pair_drops {
        return super::pair_drops::run(&gold, &imp, &clock, rules, n);
    }
    if o.x_sources {
        let (mut r, spec) = sc_equiv_rtl::model::profile::x_sources(&gold, &clock, &rules)
            .map_err(|d| diags(&d))?;
        // `rst_ni` low for one step, 400 steps, 64 lanes, seed 7.
        let sim = sc_equiv_search::xsim::x_simulate(
            &spec.aig,
            &spec.watch,
            &spec.x_latches,
            &[("rst_ni".to_owned(), false)],
            1,
            400,
            7,
        );
        r.apply_sim(&spec, &sim.row_steps, &sim.x_ever);
        print_x_sources(&r);
        return Ok(());
    }
    // What-if: every x latch 0, as if an invariant proved it.
    let all_x = |_: &Aig, x: &[u32]| -> Vec<u32> { x.to_vec() };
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
    focus(&g, &i, &cells, o.focus);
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

/// Prints the report of `--x-sources`.
fn print_x_sources(r: &sc_equiv_rtl::model::profile::XSourceReport) {
    println!(
        "gold x sources with a reader: {}; registers {} ({} bits); simulation: {} of {} x latches were 1 after reset",
        r.rows.len(),
        r.regs.0,
        r.regs.1,
        r.sim_x_reg_bits.0,
        r.sim_x_reg_bits.1
    );
    println!(
        "path\tmodule\tkind\twidth\tx-bits\treader\tregs-reached\treg-bits-reached\tsim-x-steps\tsim-steps\tnamed downstream"
    );
    for x in &r.rows {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            x.path,
            x.module,
            x.kind,
            x.width,
            x.x_bits,
            x.reader,
            x.regs_reached.0,
            x.regs_reached.1,
            x.sim_x_steps.0,
            x.sim_x_steps.1,
            x.named.join(" ")
        );
    }
    println!("registers with an x latch at 1 in simulation\tbits");
    for (name, k) in &r.sim_x_regs {
        println!("{name}\t{k}");
    }
}

/// The latches that `sc_equiv_search::prune::zero_latches` shows 0, by variable.
fn zeros(a: &Aig, _x: &[u32]) -> Vec<u32> {
    sc_equiv_search::prune::zero_latches(a)
        .into_iter()
        .filter_map(|id| a.latch(id).map(|l| l.var))
        .collect()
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

fn focus(g: &Profile, i: &Profile, cells: &CellLib, prefix: &str) {
    for (side, p) in [("gold", g), ("impl", i)] {
        let mut s = Sum::default();
        let mut ops: BTreeMap<String, Sum> = BTreeMap::new();
        for r in &p.rows {
            let (_, m) = owner(r, cells);
            if m.starts_with(prefix) {
                s.add(r);
                ops.entry(r.op.clone()).or_default().add(r);
            }
        }
        println!("{side} {prefix}*\t{HEAD}\n\t{}", s.cols());
        let mut v: Vec<_> = ops.into_iter().collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1.reduced));
        for (op, s) in v.iter().take(8) {
            println!("  {op}\t{}", s.cols());
        }
    }
}

#[cfg(test)]
mod tests {
    use sc_equiv_rtl::model::aig::{Lit, NameTable, RailMap};
    use sc_equiv_rtl::model::blast::Encoding;
    use sc_equiv_rtl::model::ir::{
        Base, Bit4, Bits4, Dir, Edge, Model, Module, ModuleId, Node, Op, Port, Reg, RegName,
        SelectForm, Sig, SigId,
    };
    use sc_equiv_rtl::model::profile::profile;
    use sc_equiv_rtl::model::rules::Rules;
    use sc_equiv_rtl::model::seq::ClockSpec;
    use sc_equiv_search::prune::{Reduced, zero_latches};

    /// Inputs `clk`, `a[3:0]`, `s`; `r <= s ? a : 4'bxx01`; `y = r & a`, and a second register
    /// that only a constant feeds.
    fn model() -> Model {
        let sig = |w: u32| Sig {
            width: w,
            name: None,
        };
        let node = |op: Op, args: &[u32], out: u32| Node {
            op,
            args: args.iter().map(|a| SigId(*a)).collect(),
            out: SigId(out),
        };
        let port = |n: &str, dir: Dir, s: u32| Port {
            name: n.parse().unwrap_or_else(|e| panic!("{e:?}")),
            dir,
            sig: SigId(s),
        };
        let reg = |d: u32, q: u32| Reg {
            name: RegName(Vec::new()),
            clk: SigId(0),
            edge: Edge::Pos,
            d: SigId(d),
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q: SigId(q),
        };
        let m = Module {
            name: "top".to_owned(),
            ports: vec![
                port("clk", Dir::In, 0),
                port("a", Dir::In, 1),
                port("s", Dir::In, 2),
                port("y", Dir::Out, 6),
                port("z", Dir::Out, 8),
            ],
            sigs: vec![
                sig(1),
                sig(4),
                sig(1),
                sig(4),
                sig(4),
                sig(4),
                sig(4),
                sig(4),
                sig(4),
            ],
            nodes: vec![
                node(
                    Op::Const(Bits4::new(vec![Bit4::One, Bit4::Zero, Bit4::X, Bit4::X])),
                    &[],
                    3,
                ),
                node(
                    Op::Mux {
                        form: SelectForm::Cond,
                    },
                    &[2, 1, 3],
                    4,
                ),
                node(Op::And, &[5, 1], 6),
                node(Op::Const(Bits4::from_u64(4, 5)), &[], 7),
            ],
            regs: vec![reg(4, 5), reg(7, 8)],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        };
        Model {
            modules: vec![m],
            top: ModuleId(0),
            side_conditions: Vec::new(),
            wires: std::collections::BTreeMap::new(),
        }
    }

    /// Registers of `a`, `s` and `i`, read by a dynamic slice whose index covers the value, a
    /// logical not and and, a conditional and a case, into three more registers.
    fn x_free_model() -> Model {
        let sig = |w: u32| Sig {
            width: w,
            name: None,
        };
        let node = |op: Op, args: &[u32], out: u32| Node {
            op,
            args: args.iter().map(|a| SigId(*a)).collect(),
            out: SigId(out),
        };
        let port = |n: &str, dir: Dir, s: u32| Port {
            name: n.parse().unwrap_or_else(|e| panic!("{e:?}")),
            dir,
            sig: SigId(s),
        };
        let reg = |d: u32, q: u32| Reg {
            name: RegName(Vec::new()),
            clk: SigId(0),
            edge: Edge::Pos,
            d: SigId(d),
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q: SigId(q),
        };
        let widths = [1, 4, 1, 2, 4, 1, 2, 1, 1, 1, 4, 4, 2, 2, 3, 4, 4, 3];
        let m = Module {
            name: "top".to_owned(),
            ports: vec![
                port("clk", Dir::In, 0),
                port("a", Dir::In, 1),
                port("s", Dir::In, 2),
                port("i", Dir::In, 3),
                port("y1", Dir::Out, 15),
                port("y2", Dir::Out, 16),
                port("y3", Dir::Out, 17),
            ],
            sigs: widths.iter().map(|w| sig(*w)).collect(),
            nodes: vec![
                node(
                    Op::DynSlice {
                        width: 1,
                        base: Base::Up,
                    },
                    &[4, 6],
                    7,
                ),
                node(Op::LogNot, &[4], 8),
                node(Op::LogAnd, &[5, 4], 9),
                node(
                    Op::Mux {
                        form: SelectForm::Cond,
                    },
                    &[5, 4, 1],
                    10,
                ),
                node(Op::Const(Bits4::from_u64(2, 0)), &[], 12),
                node(Op::Const(Bits4::from_u64(2, 1)), &[], 13),
                node(
                    Op::Select {
                        form: SelectForm::Case,
                        wild: vec![],
                    },
                    &[6, 12, 4, 13, 1, 4],
                    11,
                ),
                node(Op::Concat, &[7, 8, 9], 14),
            ],
            regs: vec![
                reg(1, 4),
                reg(2, 5),
                reg(3, 6),
                reg(10, 15),
                reg(11, 16),
                reg(14, 17),
            ],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        };
        Model {
            modules: vec![m],
            top: ModuleId(0),
            side_conditions: Vec::new(),
            wires: std::collections::BTreeMap::new(),
        }
    }

    /// Without an x source every x latch is 0 for the structural prune of the search: the x
    /// rails of the blasters are structurally 0 when the x rails they read are.
    #[test]
    fn x_latches_without_an_x_source_are_pruned() {
        let clock = ClockSpec::One {
            port: "clk".to_owned(),
            edge: Edge::Pos,
        };
        let p = profile(
            &x_free_model(),
            &clock,
            Encoding::Dual,
            &Rules::exact(),
            &super::zeros,
        )
        .unwrap_or_else(|d| panic!("{d:?}"));
        assert_eq!(p.latches.1, 18);
        assert_eq!(p.zero_latches.1, p.latches.1);
    }

    #[test]
    fn profile_counts_add_up_and_match_the_search_reduction() {
        let clock = ClockSpec::One {
            port: "clk".to_owned(),
            edge: Edge::Pos,
        };
        for enc in [Encoding::Dual, Encoding::Two] {
            let p = profile(&model(), &clock, enc, &Rules::exact(), &super::zeros)
                .unwrap_or_else(|d| panic!("{d:?}"));
            let nodes: u64 = p.rows.iter().map(|r| u64::from(r.ands)).sum();
            assert_eq!(nodes + p.next.0 + p.other.0, p.ands, "{enc:?}");
            assert!(p.ands > 0, "{enc:?}");
            let aig = p.aig.as_ref().unwrap_or_else(|| panic!("no graph"));
            let red = Reduced::with_zeros(
                aig,
                &RailMap::default(),
                &NameTable::default(),
                Lit::FALSE,
                &zero_latches(aig),
            );
            assert_eq!(p.reduced, red.aig.num_ands() as u64, "{enc:?}");
            let rows: u64 = p.rows.iter().map(|r| u64::from(r.reduced)).sum();
            assert_eq!(rows + p.next_reduced, p.reduced, "{enc:?}");
        }
    }
}
