//! The cells of a Liberty library and the totals of a written netlist: the area, the cells, the
//! flops, the latches and the clock gates, every module instance counted.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

/// What a library cell is, for the counts of a netlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CellKind {
    Flop,
    Latch,
    ClockGate,
    Other,
}

/// The area and kind of a library cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LibCell {
    pub(crate) area: f64,
    pub(crate) kind: CellKind,
}

/// The cells of the libraries by name.
pub(crate) type LibCells = BTreeMap<String, LibCell>;

/// Adds the cells of a Liberty file to `cells`: the first `area` after each `cell (...)` line,
/// and the kind from the attributes and groups of the cell: a clock gate when it sets
/// `clock_gating_integrated_cell` (Liberty RM, the integrated clock-gating cell), else a flop
/// with an `ff` or `ff_bank` group, a latch with a `latch` or `latch_bank` group. The kind does
/// not depend on the cell name, so every kit counts the same way.
pub(crate) fn liberty_cells(lib: &str, cells: &mut LibCells) {
    let mut current: Option<String> = None;
    let mut area_seen = false;
    for l in lib.lines() {
        let t = l.trim();
        let head = |w: &str| {
            t.strip_prefix(w)
                .is_some_and(|r| r.trim_start().starts_with('('))
        };
        if head("cell") {
            let name = t
                .split_once('(')
                .and_then(|(_, r)| r.split(')').next())
                .map(|n| n.trim().trim_matches('"').to_owned());
            if let Some(n) = &name {
                cells.insert(
                    n.clone(),
                    LibCell {
                        area: 0.0,
                        kind: CellKind::Other,
                    },
                );
            }
            current = name;
            area_seen = false;
            continue;
        }
        let Some(c) = current.as_ref().and_then(|n| cells.get_mut(n)) else {
            continue;
        };
        if let Some(rest) = t.strip_prefix("area :")
            && !area_seen
            && let Ok(a) = rest.trim().trim_end_matches(';').trim().parse::<f64>()
        {
            c.area = a;
            area_seen = true;
        } else if t.starts_with("clock_gating_integrated_cell") {
            c.kind = CellKind::ClockGate;
        } else if (head("ff") || head("ff_bank")) && c.kind == CellKind::Other {
            c.kind = CellKind::Flop;
        } else if (head("latch") || head("latch_bank")) && c.kind == CellKind::Other {
            c.kind = CellKind::Latch;
        }
    }
}

/// The cells of Liberty files.
pub(crate) fn liberty_files_cells(files: &[PathBuf]) -> Result<LibCells> {
    let mut cells = LibCells::new();
    for f in files {
        let text =
            std::fs::read_to_string(f).with_context(|| format!("cannot read {}", f.display()))?;
        liberty_cells(&text, &mut cells);
    }
    Ok(cells)
}

/// The totals of the cells of a netlist (or of the text of one module): the instances whose
/// first word is a library cell.
fn netlist_cells(netlist: &str, cells: &LibCells) -> Totals {
    let mut t = Totals::default();
    for l in netlist.lines() {
        let first = l.split_whitespace().next().unwrap_or("");
        let Some(c) = cells.get(first) else {
            continue;
        };
        t.cells += 1;
        t.area += c.area;
        match c.kind {
            CellKind::Flop => t.flops += 1,
            CellKind::Latch => t.latches += 1,
            CellKind::ClockGate => t.clock_gates += 1,
            CellKind::Other => {}
        }
    }
    t
}

/// Cells, flops, latches, clock gates and area of the design below the top module: a module
/// that is instantiated N times counts N times (the count of the uniquified or flattened design).
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Totals {
    pub(crate) cells: u64,
    pub(crate) flops: u64,
    pub(crate) latches: u64,
    pub(crate) clock_gates: u64,
    pub(crate) area: f64,
}

impl Totals {
    fn add(&mut self, other: &Totals, times: u64) {
        self.cells += other.cells * times;
        self.flops += other.flops * times;
        self.latches += other.latches * times;
        self.clock_gates += other.clock_gates * times;
        #[allow(clippy::cast_precision_loss, reason = "an instance count")]
        let n = times as f64;
        self.area += other.area * n;
    }
}

/// The totals of the design of a hierarchical netlist, from its top (the one module that no
/// module instantiates). An instance is a line that starts with the name of a module of the
/// netlist; the modules are summed callee first with an explicit order, no recursion.
pub(crate) fn design_totals(netlist: &str, cells: &LibCells) -> Result<Totals> {
    // The text of each module, in file order.
    let mut modules: Vec<(String, String)> = Vec::new();
    let mut open: Option<(String, String)> = None;
    for l in netlist.lines() {
        let mut words = l.split_whitespace();
        match (words.next(), &mut open) {
            (Some("module"), None) => {
                let name = words
                    .next()
                    .unwrap_or("")
                    .split(['(', ';'])
                    .next()
                    .unwrap_or("");
                open = Some((name.to_owned(), String::new()));
            }
            (Some("endmodule"), Some(_)) => modules.extend(open.take()),
            (_, Some((_, text))) => {
                text.push_str(l);
                text.push('\n');
            }
            _ => {}
        }
    }
    let names: Vec<&str> = modules.iter().map(|(n, _)| n.as_str()).collect();
    let name_set: BTreeSet<&str> = names.iter().copied().collect();
    // Own totals and instance counts of the children.
    let mut own: BTreeMap<&str, Totals> = BTreeMap::new();
    let mut children: BTreeMap<&str, BTreeMap<&str, u64>> = BTreeMap::new();
    for (name, text) in &modules {
        own.insert(name, netlist_cells(text, cells));
        let kids = children.entry(name).or_default();
        for l in text.lines() {
            let first = l.split_whitespace().next().unwrap_or("");
            if let Some(kid) = name_set.get(first) {
                *kids.entry(kid).or_default() += 1;
            }
        }
    }
    let called: BTreeSet<&str> = children.values().flat_map(|k| k.keys().copied()).collect();
    let tops: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| !called.contains(n))
        .collect();
    let [top] = tops[..] else {
        bail!("the netlist has {} top modules: {tops:?}", tops.len());
    };
    // The modules below the top in topological order (callers before callees, by an explicit
    // depth-first walk and its reverse post-order), so that the count of a module is complete
    // before its callees are counted from it.
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    let mut post: Vec<&str> = Vec::new();
    let mut stack: Vec<(&str, Vec<&str>)> = vec![(top, children[top].keys().copied().collect())];
    state.insert(top, 1);
    while let Some((m, kids)) = stack.last_mut() {
        if let Some(kid) = kids.pop() {
            match state.get(kid) {
                None => {
                    state.insert(kid, 1);
                    let next: Vec<&str> = children[kid].keys().copied().collect();
                    stack.push((kid, next));
                }
                Some(1) => bail!("the netlist hierarchy has a loop at {kid}"),
                Some(_) => {}
            }
        } else {
            let m = *m;
            state.insert(m, 2);
            post.push(m);
            stack.pop();
        }
    }
    let mut times: BTreeMap<&str, u64> = BTreeMap::from([(top, 1)]);
    for m in post.iter().rev() {
        let n = times.get(m).copied().unwrap_or(0);
        for (kid, count) in &children[m] {
            *times.entry(kid).or_default() += n * count;
        }
    }
    let mut total = Totals::default();
    for (m, n) in &times {
        total.add(&own[m], *n);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells_of(lib: &str) -> LibCells {
        let mut c = LibCells::new();
        liberty_cells(lib, &mut c);
        c
    }

    #[test]
    fn design_totals_count_a_module_reached_at_two_depths_once_per_instance() {
        let lib = "cell (\"sky130_fd_sc_hd__inv_1\") {\n  area : 4;\n}\n";
        let areas = cells_of(lib);
        // `top` instantiates `a` and `c`; `a` instantiates `b`, which instantiates `c`; `c`
        // instantiates `d` (one inverter): `c` is reached at depth 1 and at depth 3, so it exists
        // twice and so does `d`.
        let nl = "module d (a);\n  sky130_fd_sc_hd__inv_1 g (.A(a));\nendmodule\n\
                  module c (a);\n  d u (.a(a));\nendmodule\n\
                  module b (a);\n  c u (.a(a));\nendmodule\n\
                  module a (a);\n  b u (.a(a));\nendmodule\n\
                  module top (a);\n  a ua (.a(a));\n  c uc (.a(a));\nendmodule\n";
        let t = design_totals(nl, &areas).unwrap();
        assert_eq!((t.cells, t.area), (2, 8.0));
    }

    #[test]
    fn design_totals_count_every_instance() {
        let lib = "cell (\"sky130_fd_sc_hd__dfxtp_1\") {\n  area : 20;\n  ff (IQ, IQN) {\n  }\n}\ncell (\"sky130_fd_sc_hd__inv_1\") {\n  area : 4;\n}\n";
        let areas = cells_of(lib);
        // `leaf` (a flop and an inverter) is instantiated twice by `mid`, which `top` instantiates
        // three times and which holds one inverter of its own: 3 * (1 + 2 * 2) + 1 = 16 cells.
        let nl = "module leaf (a);\n  sky130_fd_sc_hd__dfxtp_1 q_reg (.D(a));\n  sky130_fd_sc_hd__inv_1 g0 (.A(a));\nendmodule\n\
                  module mid (a);\n  leaf u0 (.a(a));\n  leaf u1 (.a(a));\n  sky130_fd_sc_hd__inv_1 g1 (.A(a));\nendmodule\n\
                  module top (a);\n  mid m0 (.a(a));\n  mid m1 (.a(a));\n  mid m2 (.a(a));\n  sky130_fd_sc_hd__inv_1 g2 (.A(a));\nendmodule\n";
        let t = design_totals(nl, &areas).unwrap();
        assert_eq!((t.cells, t.flops), (16, 6));
        assert!((t.area - (6.0 * 20.0 + 10.0 * 4.0)).abs() < 1e-9, "{t:?}");
        // Two tops are refused, not summed.
        assert!(design_totals("module a;\nendmodule\nmodule b;\nendmodule\n", &areas).is_err());
    }

    #[test]
    fn the_kind_of_a_cell_comes_from_its_liberty_groups() {
        // The ASAP7 forms: an integrated clock gate with a statetable (no latch group), a flop,
        // a latch; and the sky130 clock gate, which also has a latch group.
        let lib = "cell (ICGx1_ASAP7_75t_R) {\n  area : 0.26244;\n  clock_gating_integrated_cell : latch_posedge_precontrol;\n  statetable (\"CLK ENA SE\", \"IQ\") {\n  }\n}\n\
                   cell (DFFHQNx1_ASAP7_75t_R) {\n  area : 0.2916;\n  ff (IQN,IQNN) {\n  }\n}\n\
                   cell (DHLx1_ASAP7_75t_R) {\n  area : 0.2187;\n  latch (IQ,IQN) {\n  }\n}\n\
                   cell (\"sky130_fd_sc_hd__dlclkp_1\") {\n  area : 17.5;\n  latch (\"IQ\", \"IQ_N\") {\n  }\n  clock_gating_integrated_cell : \"latch_posedge\";\n}\n\
                   cell (INVx1_ASAP7_75t_R) {\n  area : 0.04374;\n  pin (A) {\n    area : 9;\n  }\n}\n";
        let c = cells_of(lib);
        let kind = |n: &str| c[n].kind;
        assert_eq!(kind("ICGx1_ASAP7_75t_R"), CellKind::ClockGate);
        assert_eq!(kind("sky130_fd_sc_hd__dlclkp_1"), CellKind::ClockGate);
        assert_eq!(kind("DFFHQNx1_ASAP7_75t_R"), CellKind::Flop);
        assert_eq!(kind("DHLx1_ASAP7_75t_R"), CellKind::Latch);
        assert_eq!(kind("INVx1_ASAP7_75t_R"), CellKind::Other);
        // The first area of the cell, not the one of a later group.
        assert!((c["INVx1_ASAP7_75t_R"].area - 0.04374).abs() < 1e-12);
        let nl = "module m;\n  ICGx1_ASAP7_75t_R g (.CLK(c));\n  DFFHQNx1_ASAP7_75t_R q (.CLK(c));\n  DHLx1_ASAP7_75t_R l (.CLK(c));\n  INVx1_ASAP7_75t_R i (.A(a));\nendmodule\n";
        let t = design_totals(nl, &c).unwrap();
        assert_eq!((t.cells, t.flops, t.latches, t.clock_gates), (4, 1, 1, 1));
    }
}
