//! The check of a design that is modelled with one global clock.
//!
//! `formalff -clk2ff` turns every flop into a flop of the global step and assumes, without
//! checking, that the design has one clock (`help formalff`). A flop on the falling
//! edge, on a divided or gated clock, a latch or a clocked memory port would be given the wrong
//! meaning and the proof would be about another design. So the design after `peepopt
//! -formalclk` and `formalff -declockgate` (`bench/reference/sec-clock-sync.ys`) is written as
//! RTLIL and read here. It is accepted only when
//!
//! - every flop is clocked by the one clock port at its rising edge,
//! - it has no latch (a clock gate that the two passes did not remove is one),
//! - no memory has a clocked port,
//! - it has no instance of a module (a cell that the flow does not know), and
//! - no other cell keeps state.
//!
//! The text is the RTLIL of one module, as `write_rtlil` writes it: `cell <type> <name>` with
//! `parameter` and `connect` lines up to `end`, and `connect <lhs> <rhs>` lines at module level.

use std::collections::BTreeMap;

/// A cell of an RTLIL module: its type, its parameters and its port connections.
#[derive(Debug, Default)]
struct Cell {
    ty: String,
    name: String,
    params: BTreeMap<String, String>,
    conns: BTreeMap<String, String>,
}

/// A module: its cells and the nets that are joined at module level.
#[derive(Debug, Default)]
struct Module {
    cells: Vec<Cell>,
    /// Pairs of whole wires that `connect` joins at module level.
    joins: Vec<(String, String)>,
}

fn read_module(text: &str, name: &str) -> Option<Module> {
    let mut module = Module::default();
    let mut found = false;
    let mut in_module = false;
    let mut cell: Option<Cell> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("module ") {
            in_module = rest.trim().trim_start_matches('\\') == name;
            found |= in_module;
            continue;
        }
        if !in_module {
            continue;
        }
        if let Some(rest) = t.strip_prefix("cell ") {
            let mut it = rest.split_whitespace();
            cell = Some(Cell {
                ty: it.next().unwrap_or("").to_owned(),
                name: it.next().unwrap_or("").to_owned(),
                ..Cell::default()
            });
        } else if t == "end" {
            match cell.take() {
                Some(c) => module.cells.push(c),
                None => in_module = false,
            }
        } else if let Some(rest) = t.strip_prefix("parameter ") {
            // `parameter [signed|real] \X value`: the name and the value are the last two words.
            let words: Vec<&str> = rest.split_whitespace().collect();
            if let (Some(c), [.., k, v]) = (cell.as_mut(), words.as_slice()) {
                c.params
                    .insert(k.trim_start_matches('\\').to_owned(), (*v).to_owned());
            }
        } else if let Some(rest) = t.strip_prefix("connect ") {
            let mut it = rest.splitn(2, ' ');
            let (Some(lhs), Some(rhs)) = (it.next(), it.next()) else {
                continue;
            };
            match cell.as_mut() {
                Some(c) => {
                    c.conns.insert(
                        lhs.trim_start_matches('\\').to_owned(),
                        rhs.trim().to_owned(),
                    );
                }
                None => module.joins.push((lhs.to_owned(), rhs.trim().to_owned())),
            }
        }
    }
    found.then_some(module)
}

/// The representative of every wire that a module-level `connect` joins with another whole
/// wire. A `connect` of a slice or a concatenation is not followed: a clock that is only reached
/// through one is not seen as the clock, which can only make the check refuse.
struct Nets(BTreeMap<String, String>);

fn root_of(parent: &BTreeMap<String, String>, x: &str) -> String {
    let mut root = x.to_owned();
    while let Some(p) = parent.get(&root) {
        if *p == root {
            break;
        }
        root.clone_from(p);
    }
    root
}

impl Nets {
    fn new(joins: &[(String, String)]) -> Nets {
        let mut parent: BTreeMap<String, String> = BTreeMap::new();
        let whole =
            |s: &str| !s.contains(['[', '{', ' ']) && !s.starts_with(|c: char| c.is_ascii_digit());
        for (a, b) in joins {
            if whole(a) && whole(b) {
                let (ra, rb) = (root_of(&parent, a), root_of(&parent, b));
                parent.entry(ra.clone()).or_insert_with(|| ra.clone());
                if ra != rb {
                    parent.insert(rb, ra);
                }
            }
        }
        let map = parent
            .keys()
            .map(|n| (n.clone(), root_of(&parent, n)))
            .collect();
        Nets(map)
    }

    fn rep<'a>(&'a self, n: &'a str) -> &'a str {
        self.0.get(n).map_or(n, String::as_str)
    }
}

/// The polarity of a coarse flop (`parameter \CLK_POLARITY 1'1`), if it has one.
fn coarse_polarity(c: &Cell) -> Option<bool> {
    let v = c.params.get("CLK_POLARITY")?;
    match v.chars().last()? {
        '1' => Some(true),
        '0' => Some(false),
        _ => None,
    }
}

/// The kinds of fine-grained flop: `$_<KIND>_<polarities>_`.
const FINE_KINDS: [&str; 9] = [
    "DFF", "DFFE", "SDFF", "SDFFE", "SDFFCE", "DFFSR", "DFFSRE", "ALDFF", "ALDFFE",
];

/// For a fine-grained flop type `$_<KIND>_<pols>_`, whether it is clocked on the rising edge:
/// the first letter after the kind is the clock polarity. `None` for a type that is not such a
/// flop. A polarity letter that is not `P` counts as not rising.
fn fine_flop(ty: &str) -> Option<bool> {
    let body = ty.strip_prefix("$_")?.strip_suffix('_')?;
    let (kind, pols) = body.split_once('_').map_or((body, ""), |(k, p)| (k, p));
    FINE_KINDS.contains(&kind).then(|| pols.starts_with('P'))
}

/// Whether a parameter value has a bit set: `N'<bits>` or a decimal integer.
fn has_one(v: Option<&String>) -> bool {
    v.is_some_and(|v| match v.split_once('\'') {
        Some((_, bits)) => bits.contains('1'),
        None => v
            .parse::<i64>()
            .map_or_else(|_| v.contains('1'), |n| n != 0),
    })
}

/// Why `text` (the RTLIL of the module `module` after `formalff -declockgate`) is not a design
/// of the one clock `clock`. Empty when it is.
#[must_use]
pub fn violations(text: &str, module: &str, clock: &str) -> Vec<String> {
    let Some(m) = read_module(text, module) else {
        return vec![format!("the RTLIL has no module `{module}`")];
    };
    let nets = Nets::new(&m.joins);
    let clk = format!("\\{clock}");
    let clk_rep = nets.rep(&clk);
    let mut out = Vec::new();
    for c in &m.cells {
        let ty = c.ty.as_str();
        let what = |why: &str| format!("{ty} {}: {why}", c.name);
        if !ty.starts_with('$') {
            out.push(what("an instance of a module that the flow does not know"));
            continue;
        }
        let (clk_pin, polarity) = if let Some(rising) = fine_flop(ty) {
            ("C", Some(rising))
        } else if (ty.starts_with("$_") && ty.contains("LATCH"))
            || ty.starts_with("$_SR_")
            || matches!(ty, "$dlatch" | "$adlatch" | "$dlatchsr" | "$sr")
        {
            out.push(what("a latch"));
            continue;
        } else if matches!(
            ty,
            "$dff"
                | "$dffe"
                | "$sdff"
                | "$sdffe"
                | "$sdffce"
                | "$adff"
                | "$adffe"
                | "$aldff"
                | "$aldffe"
                | "$dffsr"
                | "$dffsre"
        ) {
            ("CLK", coarse_polarity(c))
        } else if matches!(ty, "$mem" | "$mem_v2") {
            if has_one(c.params.get("WR_CLK_ENABLE")) || has_one(c.params.get("RD_CLK_ENABLE")) {
                out.push(what("a memory with a clocked port"));
            }
            continue;
        } else if matches!(ty, "$memrd" | "$memrd_v2" | "$memwr" | "$memwr_v2") {
            if has_one(c.params.get("CLK_ENABLE")) {
                out.push(what("a clocked memory port"));
            }
            continue;
        } else if matches!(ty, "$ff" | "$_FF_" | "$anyinit") {
            continue;
        } else {
            let l = ty.to_ascii_lowercase();
            if l.contains("ff")
                || l.contains("latch")
                || l.contains("mem")
                || l.contains("_sr_")
                || l.contains("fsm")
            {
                out.push(what(
                    "a cell that keeps state and that the check does not know",
                ));
            }
            continue;
        };
        if polarity != Some(true) {
            out.push(what("not clocked at the rising edge"));
            continue;
        }
        let net = c.conns.get(clk_pin).map_or("", String::as_str);
        if net.is_empty() || nets.rep(net) != clk_rep {
            out.push(what(&format!(
                "clocked by `{}`, not by the clock port `{clock}`",
                net.trim_start_matches('\\')
            )));
        }
    }
    out
}

/// The refusal text for a list of violations: the first few, with the count.
#[must_use]
pub fn refusal(side: &str, clock: &str, found: &[String]) -> String {
    let shown: Vec<&str> = found.iter().take(4).map(String::as_str).collect();
    format!(
        "the {side} is not a design of the one clock `{clock}` ({} problems; {}{})",
        found.len(),
        shown.join("; "),
        if found.len() > shown.len() {
            "; ..."
        } else {
            ""
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(cells: &str) -> String {
        format!("module \\top\n  wire input 1 \\clk\n  wire input 2 \\other\n{cells}end\n")
    }

    fn coarse(clk: &str, pol: &str) -> String {
        format!(
            "  cell $dff $f\n    parameter \\WIDTH 1\n    parameter \\CLK_POLARITY {pol}\n    connect \\D \\d\n    connect \\Q \\q\n    connect \\CLK {clk}\n  end\n"
        )
    }

    fn fine(ty: &str, clk: &str) -> String {
        format!(
            "  cell {ty} $g\n    connect \\C {clk}\n    connect \\D \\d\n    connect \\Q \\q\n  end\n"
        )
    }

    fn found(cells: &str) -> Vec<String> {
        violations(&module(cells), "top", "clk")
    }

    /// The cells have no problem.
    fn clean(cells: &str) {
        assert_eq!(found(cells), Vec::<String>::new());
    }

    #[test]
    fn rising_edge_flops_of_the_clock_pass() {
        clean(&coarse("\\clk", "1'1"));
        clean(&fine("$_DFF_P_", "\\clk"));
        clean(&fine("$_DFFE_PP_", "\\clk"));
        clean(&fine("$_SDFFE_PP0P_", "\\clk"));
        clean(&fine("$_DFF_PN0_", "\\clk"));
        clean("");
    }

    #[test]
    fn a_falling_edge_flop_is_refused() {
        // The RTL has the rising edge, the netlist the falling edge: the netlist is refused.
        let gold = found(&coarse("\\clk", "1'1"));
        assert_eq!(gold, Vec::<String>::new());
        let coarse_neg = found(&coarse("\\clk", "1'0"));
        assert_eq!(coarse_neg.len(), 1, "{coarse_neg:?}");
        assert!(coarse_neg[0].contains("rising edge"), "{coarse_neg:?}");
        for ty in ["$_DFF_N_", "$_DFFE_NP_", "$_DFF_NP0_", "$_DFFSR_NNN_"] {
            let v = found(&fine(ty, "\\clk"));
            assert_eq!(v.len(), 1, "{ty}: {v:?}");
            assert!(v[0].contains("rising edge"), "{ty}: {v:?}");
        }
    }

    #[test]
    fn a_flop_on_another_net_is_refused_and_an_alias_of_the_clock_is_not() {
        let v = found(&coarse("\\other", "1'1"));
        assert_eq!(v.len(), 1);
        assert!(v[0].contains("`other`"), "{v:?}");
        // A divided clock: the flop is on a net that something else drives.
        assert_eq!(found(&fine("$_DFF_P_", "\\div")).len(), 1);
        // A constant clock.
        assert_eq!(found(&coarse("1'0", "1'1")).len(), 1);
        // The clock under another name, joined at module level.
        let text = format!(
            "module \\top\n  wire input 1 \\clk\n  connect \\gclk \\clk\n{}end\n",
            fine("$_DFF_P_", "\\gclk")
        );
        assert_eq!(violations(&text, "top", "clk"), Vec::<String>::new());
        // A join with another net does not make that net the clock.
        let text = format!(
            "module \\top\n  wire input 1 \\clk\n  connect \\a \\b\n{}end\n",
            fine("$_DFF_P_", "\\a")
        );
        assert_eq!(violations(&text, "top", "clk").len(), 1);
    }

    #[test]
    fn latches_memories_instances_and_unknown_state_are_refused() {
        for ty in [
            "$dlatch",
            "$adlatch",
            "$_DLATCH_P_",
            "$_DLATCHSR_PNN_",
            "$_SR_PP_",
            "$sr",
        ] {
            let c = format!("  cell {ty} $l\n    connect \\EN \\clk\n  end\n");
            let v = found(&c);
            assert_eq!(v.len(), 1, "{ty}: {v:?}");
            assert!(v[0].contains("latch"), "{ty}: {v:?}");
        }
        // A clock gate that was not removed is an instance or a latch.
        let v = found("  cell \\sky130_fd_sc_hd__dlclkp_1 $g\n    connect \\CLK \\clk\n  end\n");
        assert!(v[0].contains("instance"), "{v:?}");
        let mem = |p: &str| {
            format!(
                "  cell $mem_v2 $m\n    parameter \\WR_CLK_ENABLE {p}\n    parameter \\RD_CLK_ENABLE 1'0\n  end\n"
            )
        };
        assert_eq!(found(&mem("1'1")).len(), 1);
        assert_eq!(found(&mem("2'10")).len(), 1);
        clean(&mem("2'00"));
        assert_eq!(
            found("  cell $memwr_v2 $w\n    parameter \\CLK_ENABLE 1'1\n  end\n").len(),
            1
        );
        assert_eq!(found("  cell $futureff $x\n  end\n").len(), 1);
        assert_eq!(found("  cell $fsm $x\n  end\n").len(), 1);
        // Parameters printed as decimal integers.
        let mem =
            |p: &str| format!("  cell $mem_v2 $m\n    parameter \\WR_CLK_ENABLE {p}\n  end\n");
        assert_eq!(found(&mem("1")).len(), 1);
        assert_eq!(found(&mem("2")).len(), 1);
        clean(&mem("0"));
        // Logic is fine.
        clean("  cell $and $a\n    connect \\A \\d\n  end\n");
    }

    #[test]
    fn a_missing_module_is_a_problem() {
        let v = violations(&module(""), "nope", "clk");
        assert!(v[0].contains("no module `nope`"), "{v:?}");
        assert!(refusal("netlist", "clk", &v).contains("netlist is not a design of the one clock"));
    }
}
