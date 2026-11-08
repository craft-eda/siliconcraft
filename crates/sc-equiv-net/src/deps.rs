//! The combinational input dependencies of library cell outputs, from the Liberty `function`
//! attributes.
//!
//! A cell that the mapping keeps as a black box ([`sc_equiv_model::ir::InstTarget::Cell`]) is
//! checked for combinational loops through it. Without dependencies every output reads every
//! input, so a ring through a flip-flop (`q` back to `d` through logic) would be a loop. The
//! dependencies say which inputs an output reads in the same step.
//!
//! An output pin with a `function` reads the input pins that the function names. A name that
//! is the state variable of an `ff` group is a registered value and reads nothing in the same
//! step. The variables of a `three_state` attribute count as inputs of the pin. Every other case
//! reads every input, which only adds edges: a pin without a
//! `function` (apart from the registered outputs of a cell without any function, below), a
//! function that does not parse, a name that is no pin, the state variable of a `latch` group
//! (it is transparent), a cell with a bus.
//!
//! A cell without any function (a memory view) has its timing groups instead: an output pin is
//! registered and reads nothing in the same step when it has timing groups and all are clock
//! edges (`rising_edge`, `falling_edge`). An output bus is when every timing group of the bus
//! and of its member pins is a clock edge and every member has one: the bus has a group of its
//! own (it holds for each member), or the member pins with groups (`d[7:0]`, `d[3]`) name every
//! bit of the bus. A member without a group reads every input, so such a bus does too. The cell
//! is not modelled, so this only keeps the loop check from seeing a path through a memory where
//! the view has none.
//!
//! Cost: one pass over the pins of the library, `O(size of the functions)`. A lookup is
//! `O(1)`; an instance clones an `Arc`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use sc_equiv_model::ir::CellTarget;
use sc_io::liberty::expr::Expr;
use sc_io::liberty::{Cell, Library, SeqKind};

/// The dependency tables of the cells of a library, by cell name.
#[derive(Clone, Debug, Default)]
pub struct CellDeps {
    by_cell: HashMap<String, CellTarget>,
}

impl CellDeps {
    /// The tables for every cell of `lib`. When a library holds one name twice, the first cell
    /// counts.
    #[must_use]
    pub fn from_liberty(lib: &Library) -> CellDeps {
        let mut by_cell = HashMap::with_capacity(lib.cells.len());
        for cell in &lib.cells {
            if by_cell.contains_key(&cell.name) {
                continue;
            }
            by_cell.insert(cell.name.clone(), target_of(lib, cell));
        }
        CellDeps { by_cell }
    }

    /// The cell target for `name`: with the tables when the library had the cell, else a cell
    /// without dependencies.
    #[must_use]
    pub fn target(&self, name: &str) -> CellTarget {
        self.by_cell
            .get(name)
            .cloned()
            .unwrap_or_else(|| CellTarget::new(name))
    }
}

fn is_input(text: Option<&str>) -> bool {
    text.is_some_and(|t| t.trim() == "input")
}

fn target_of(lib: &Library, cell: &Cell) -> CellTarget {
    let mut out = CellTarget::new(&cell.name);
    if !cell.buses.is_empty()
        || cell.seq.is_none() && cell.pins.iter().all(|p| p.function.is_none())
    {
        let table = edge_only_outputs(lib, cell);
        if !table.is_empty() {
            out.deps = Some(Arc::new(table));
        }
        // A clock pin of a cell that is not modelled.
        if cell.seq.is_none() && cell.clock_gating_integrated_cell.is_none() {
            let clocks: Vec<String> = cell
                .pins
                .iter()
                .filter(|p| p.clock && is_input(p.direction.as_deref()))
                .map(|p| p.name.clone())
                .collect();
            out.clock_pins = Arc::from(clocks);
        }
        return out;
    }
    let inputs: Vec<&str> = cell
        .pins
        .iter()
        .filter(|p| is_input(p.direction.as_deref()))
        .map(|p| p.name.as_str())
        .collect();
    let mut table: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pin in &cell.pins {
        if pin.direction.as_deref().map(str::trim) != Some("output") {
            continue;
        }
        let Some(f) = &pin.function else { continue };
        let Ok(e) = sc_io::liberty::expr::parse(&f.value, f.span, "") else {
            continue;
        };
        let mut vars = Vec::new();
        collect(&e, &mut vars);
        // The enable of a three-state output decides whether it drives, so the output reads
        // it as well. An enable that does not parse leaves the pin out (it reads every input).
        if let Some(t) = &pin.three_state {
            let Ok(te) = sc_io::liberty::expr::parse(&t.value, t.span, "") else {
                continue;
            };
            collect(&te, &mut vars);
        }
        let mut reads: Vec<String> = Vec::new();
        let mut known = true;
        for v in vars {
            let v = v.as_str();
            if inputs.contains(&v) {
                if !reads.iter().any(|r| r == v) {
                    reads.push(v.to_owned());
                }
            } else if cell
                .seq
                .as_ref()
                .is_some_and(|s| s.kind == SeqKind::Ff && (s.state.0 == v || s.state.1 == v))
            {
                // A registered value.
            } else {
                known = false;
            }
        }
        if known {
            table.insert(pin.name.clone(), reads);
        }
    }
    if !table.is_empty() {
        out.deps = Some(Arc::new(table));
    }
    out
}

/// The outputs of a cell without functions whose timing groups are all clock edges: they read
/// nothing in the same step. A bus with a function keeps every input.
fn edge_only_outputs(lib: &Library, cell: &Cell) -> BTreeMap<String, Vec<String>> {
    let edges = |t: &[sc_io::liberty::Timing]| {
        t.iter().all(|t| {
            matches!(
                t.timing_type.as_deref().map(str::trim),
                Some("rising_edge" | "falling_edge")
            )
        })
    };
    let output = |p: &sc_io::liberty::Pin| p.direction.as_deref().map(str::trim) == Some("output");
    let mut table = BTreeMap::new();
    for p in &cell.pins {
        if output(p) && p.function.is_none() && !p.timing.is_empty() && edges(&p.timing) {
            table.insert(p.name.clone(), Vec::new());
        }
    }
    for b in &cell.buses {
        let is_output = output(&b.attrs) || b.pins.iter().any(output);
        let parts = std::iter::once(&b.attrs).chain(&b.pins);
        let all_edges = parts
            .clone()
            .all(|p| p.function.is_none() && edges(&p.timing));
        if !is_output || !all_edges {
            continue;
        }
        let every_bit = if b.attrs.timing.is_empty() {
            let timed = b.pins.iter().filter(|p| !p.timing.is_empty());
            sc_equiv_model::cells::bus_shape(lib, cell, &b.attrs.name)
                .is_ok_and(|shape| covers(timed.map(|p| p.name.as_str()), shape.width))
        } else {
            true
        };
        if every_bit {
            table.insert(b.attrs.name.clone(), Vec::new());
        }
    }
    table
}

/// Whether the member pins `names` (`d[7:0]`, `d[3]`) name every bit `0` to `width - 1`. A name
/// that does not parse names nothing. The ranges are sorted and merged: no allocation by a count
/// read from the file.
fn covers<'n>(names: impl Iterator<Item = &'n str>, width: u32) -> bool {
    let range = |n: &str| -> Option<(u32, u32)> {
        let inner = n.get(n.rfind('[')? + 1..)?.strip_suffix(']')?;
        let (a, b) = if let Some((a, b)) = inner.split_once(':') {
            (a.trim().parse().ok()?, b.trim().parse().ok()?)
        } else {
            let k: u32 = inner.trim().parse().ok()?;
            (k, k)
        };
        Some((a.min(b), a.max(b)))
    };
    let mut ranges: Vec<(u32, u32)> = names.filter_map(range).collect();
    ranges.sort_unstable();
    let mut next: u64 = 0;
    for (lo, hi) in ranges {
        if next >= u64::from(width) {
            break;
        }
        if u64::from(lo) > next {
            return false;
        }
        next = next.max(u64::from(hi) + 1);
    }
    width > 0 && next >= u64::from(width)
}

/// The variable names of `e`, in tree order. An explicit stack: a function can be deep.
fn collect(e: &Expr, out: &mut Vec<String>) {
    let mut todo = vec![e];
    while let Some(e) = todo.pop() {
        match e {
            Expr::Const(_) => {}
            Expr::Var(v) => out.push(v.clone()),
            Expr::Not(a) => todo.push(a),
            Expr::And(a, b) | Expr::Or(a, b) | Expr::Xor(a, b) => {
                todo.push(a);
                todo.push(b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deps(text: &str) -> CellTarget {
        let (lib, _) = sc_io::liberty::read(text.as_bytes(), "t.lib").unwrap();
        CellDeps::from_liberty(&lib).target("MEM")
    }

    const TYPE: &str =
        "type (d) { base_type : array; data_type : bit; bit_width : 2; bit_from : 1; bit_to : 0; }";

    #[test]
    fn a_memory_output_with_clock_edge_arcs_reads_nothing_in_the_step() {
        let t = deps(&format!(
            "library (l) {{ {TYPE} cell (MEM) {{
               pin (clk) {{ direction : input; clock : true; }}
               bus (a) {{ bus_type : d; direction : input; }}
               bus (q) {{ bus_type : d; direction : output;
                 pin (q[1:0]) {{ timing () {{ related_pin : \"clk\"; timing_type : rising_edge; }} }} }}
             }} }}"
        ));
        assert_eq!(&*t.clock_pins, ["clk".to_owned()]);
        let table = t.deps.expect("a table");
        assert_eq!(table.get("q"), Some(&Vec::new()));
    }

    #[test]
    fn a_memory_output_with_a_combinational_arc_reads_every_input() {
        let t = deps(&format!(
            "library (l) {{ {TYPE} cell (MEM) {{
               pin (clk) {{ direction : input; clock : true; }}
               bus (a) {{ bus_type : d; direction : input; }}
               bus (q) {{ bus_type : d; direction : output;
                 pin (q[1:0]) {{
                   timing () {{ related_pin : \"clk\"; timing_type : rising_edge; }}
                   timing () {{ related_pin : \"a\"; timing_type : combinational; }} }} }}
             }} }}"
        ));
        assert_eq!(t.deps, None);
    }

    #[test]
    fn a_memory_output_without_timing_reads_every_input() {
        let t = deps(&format!(
            "library (l) {{ {TYPE} cell (MEM) {{
               bus (a) {{ bus_type : d; direction : input; }}
               bus (q) {{ bus_type : d; direction : output; }}
             }} }}"
        ));
        assert_eq!(t.deps, None);
    }

    #[test]
    fn a_memory_bus_with_an_untimed_bit_reads_every_input() {
        // q[1] has an edge, q[0] has no timing group: q[0] may be a path through the memory.
        let t = deps(&format!(
            "library (l) {{ {TYPE} cell (MEM) {{
               pin (clk) {{ direction : input; clock : true; }}
               bus (a) {{ bus_type : d; direction : input; }}
               bus (q) {{ bus_type : d; direction : output;
                 pin (q[1]) {{ timing () {{ related_pin : \"clk\"; timing_type : rising_edge; }} }}
                 pin (q[0]) {{ }} }}
             }} }}"
        ));
        assert_eq!(t.deps, None);
    }

    #[test]
    fn a_memory_bus_with_every_bit_timed_one_by_one_is_registered() {
        let t = deps(&format!(
            "library (l) {{ {TYPE} cell (MEM) {{
               pin (clk) {{ direction : input; clock : true; }}
               bus (a) {{ bus_type : d; direction : input; }}
               bus (q) {{ bus_type : d; direction : output;
                 pin (q[1]) {{ timing () {{ related_pin : \"clk\"; timing_type : rising_edge; }} }}
                 pin (q[0]) {{ timing () {{ related_pin : \"clk\"; timing_type : falling_edge; }} }} }}
             }} }}"
        ));
        assert_eq!(t.deps.expect("a table").get("q"), Some(&Vec::new()));
    }

    #[test]
    fn a_memory_bus_with_its_own_edge_group_is_registered() {
        let t = deps(&format!(
            "library (l) {{ {TYPE} cell (MEM) {{
               pin (clk) {{ direction : input; clock : true; }}
               bus (a) {{ bus_type : d; direction : input; }}
               bus (q) {{ bus_type : d; direction : output;
                 timing () {{ related_pin : \"clk\"; timing_type : rising_edge; }} }}
             }} }}"
        ));
        assert_eq!(t.deps.expect("a table").get("q"), Some(&Vec::new()));
    }

    #[test]
    fn a_member_range_past_the_bus_does_not_hide_a_gap() {
        assert!(covers(["q[1:0]"].into_iter(), 2));
        assert!(covers(["q[0]", "q[1]", "q[5]"].into_iter(), 2));
        assert!(!covers(["q[1]", "q[5]"].into_iter(), 2));
        assert!(!covers(["q[0]"].into_iter(), 2));
        assert!(!covers(std::iter::empty(), 0));
    }
}
