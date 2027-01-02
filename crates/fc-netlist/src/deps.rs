//! The combinational input dependencies of library cell outputs, from the Liberty `function`
//! attributes.
//!
//! A cell that the mapping keeps as a black box ([`craft_model::ir::InstTarget::Cell`]) is
//! checked for combinational loops through it. Without dependencies every output reads every
//! input, so a ring through a flip-flop (`q` back to `d` through logic) would be a loop. The
//! dependencies say which inputs an output reads in the same step.
//!
//! An output pin with a `function` reads the input pins that the function names (even when
//! other pins of the cell are buses). A name that is the state variable of an `ff` group is a
//! registered value and reads nothing in the same step; bidirectional (`inout`) pins are cut at
//! the instance boundary (`OpenSTA` `sta_bidirect_inst_paths_enabled = false`), so `OUT -> PAD -> IN`
//! does not create a self-loop inside a pad cell. The variables of a `three_state` attribute
//! count as inputs of the pin. Every other case reads every input, which only adds edges: a pin
//! without a `function` (apart from the registered outputs below), a function that does not parse,
//! a name that is no scalar input or `inout` pin, or the state variable of a `latch` group (it is
//! transparent).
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
//! A stub view may say it itself: the attribute [`craft_liberty::COMB_INPUTS`] of an output pin or bus
//! without a `function` names the input pins and buses that it reads in the same step, none when it
//! is empty. It counts before the timing groups. A list with a name that is no input pin or bus of
//! the cell says nothing, as a missing one.
//!
//! Cost: one pass over the pins of the library, `O(size of the functions)`. A lookup is
//! `O(1)`; an instance clones an `Arc`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use craft_liberty::expr::Expr;
use craft_liberty::{Cell, Library, SeqKind};
use craft_model::ir::CellTarget;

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

fn is_dir(text: Option<&str>, want: &str) -> bool {
    text.is_some_and(|t| t.trim() == want)
}

fn target_of(lib: &Library, cell: &Cell) -> CellTarget {
    let mut out = CellTarget::new(&cell.name);
    let mut table = if cell.seq.is_none() {
        edge_only_outputs(lib, cell)
    } else {
        BTreeMap::new()
    };
    stated_inputs(cell, &mut table);
    // A flip-flop with a model is no black box and never uses the target.
    if cell.clock_gating_integrated_cell.is_none() {
        let clocks: Vec<String> = cell
            .pins
            .iter()
            .filter(|p| p.clock && is_dir(p.direction.as_deref(), "input"))
            .map(|p| p.name.clone())
            .collect();
        out.clock_pins = Arc::from(clocks);
    }
    let inputs: Vec<&str> = cell
        .pins
        .iter()
        .filter(|p| is_dir(p.direction.as_deref(), "input"))
        .map(|p| p.name.as_str())
        .collect();
    let bidirs: Vec<&str> = cell
        .pins
        .iter()
        .filter(|p| is_dir(p.direction.as_deref(), "inout"))
        .map(|p| p.name.as_str())
        .collect();
    let bidir_buses: Vec<&str> = cell
        .buses
        .iter()
        .filter(|b| {
            is_dir(b.attrs.direction.as_deref(), "inout")
                || b.pins
                    .iter()
                    .any(|p| is_dir(p.direction.as_deref(), "inout"))
        })
        .map(|b| b.attrs.name.as_str())
        .collect();
    let is_inout = |v: &str| {
        bidirs.contains(&v)
            || v.rsplit_once('[')
                .is_some_and(|(base, rest)| rest.ends_with(']') && bidir_buses.contains(&base))
    };
    for pin in &cell.pins {
        if !is_dir(pin.direction.as_deref(), "output") {
            continue;
        }
        let Some(f) = &pin.function else { continue };
        let Ok(e) = craft_liberty::expr::parse(&f.value, f.span, "") else {
            continue;
        };
        let mut vars = Vec::new();
        collect(&e, &mut vars);
        // The enable of a three-state output decides whether it drives, so the output reads
        // it as well. An enable that does not parse leaves the pin out (it reads every input).
        if let Some(t) = &pin.three_state {
            let Ok(te) = craft_liberty::expr::parse(&t.value, t.span, "") else {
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
                || is_inout(v)
            {
                // A registered value, or a bidirectional pin cut at the instance boundary.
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
    let edges = |t: &[craft_liberty::Timing]| {
        t.iter().all(|t| {
            matches!(
                t.timing_type.as_deref().map(str::trim),
                Some("rising_edge" | "falling_edge")
            )
        })
    };
    let output = |p: &craft_liberty::Pin| p.direction.as_deref().map(str::trim) == Some("output");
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
            craft_model::cells::bus_shape(lib, cell, &b.attrs.name)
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

/// The outputs without a function whose view states the inputs that they read
/// ([`craft_liberty::COMB_INPUTS`]): the list replaces what the timing groups say.
fn stated_inputs(cell: &Cell, table: &mut BTreeMap<String, Vec<String>>) {
    let stated = |p: &craft_liberty::Pin| p.comb_inputs.is_some() && p.function.is_none();
    let pins = || cell.pins.iter().chain(cell.buses.iter().map(|b| &b.attrs));
    if !pins().any(stated) {
        return;
    }
    let inputs: HashSet<&str> = pins()
        .filter(|p| is_dir(p.direction.as_deref(), "input"))
        .map(|p| p.name.as_str())
        .collect();
    for p in pins().filter(|p| stated(p) && is_dir(p.direction.as_deref(), "output")) {
        let Some(list) = &p.comb_inputs else { continue };
        let names: BTreeSet<&str> = list.value.split_whitespace().collect();
        if names.iter().all(|n| inputs.contains(n)) {
            let names = names.into_iter().map(str::to_owned).collect();
            table.insert(p.name.clone(), names);
        } else {
            table.remove(&p.name);
        }
    }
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
        let (lib, _) = craft_liberty::read(text.as_bytes(), "t.lib").unwrap();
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
    fn an_output_reads_the_inputs_that_its_view_states() {
        let view = |list: &str| {
            deps(&format!(
                "library (l) {{ {TYPE} define (sc_comb_inputs, pin, string);
                 define (sc_comb_inputs, bus, string);
                 cell (MEM) {{
                   pin (ext) {{ direction : input; }}
                   bus (a) {{ bus_type : d; direction : input; }}
                   bus (none) {{ bus_type : d; direction : output; sc_comb_inputs : \"\"; }}
                   pin (some) {{ direction : output; sc_comb_inputs : \"{list}\"; }}
                   pin (every) {{ direction : output; }}
                 }} }}"
            ))
            .deps
            .expect("a table")
        };
        let t = view("ext a");
        assert_eq!(t.get("none"), Some(&Vec::new()));
        assert_eq!(t.get("some"), Some(&vec!["a".to_owned(), "ext".to_owned()]));
        assert_eq!(t.get("every"), None);
        // A name that is no input of the cell, or an output: the list says nothing.
        assert_eq!(view("ext b").get("some"), None);
        assert_eq!(view("none").get("some"), None);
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

    #[test]
    fn a_scalar_output_with_a_constant_function_or_inout_on_a_bus_cell_keeps_its_deps() {
        let t = deps(&format!(
            "library (l) {{ {TYPE} cell (MEM) {{
               bus (DM) {{ bus_type : d; direction : input; }}
               pin (INP_DIS) {{ direction : input; }}
               pin (OUT) {{ direction : input; }}
               pin (OE_N) {{ direction : input; }}
               pin (PAD) {{ direction : inout; function : \"OUT\"; three_state : \"OE_N\"; }}
               pin (IN) {{ direction : output; function : \"PAD & !INP_DIS\"; }}
               pin (TIE_HI_ESD) {{ direction : output; function : \"1\"; }}
               pin (TIE_LO_ESD) {{ direction : output; function : \"0\"; }}
             }} }}"
        ));
        let table = t
            .deps
            .expect("deps table for cell with input bus and scalar functions");
        assert_eq!(table.get("TIE_HI_ESD"), Some(&Vec::new()));
        assert_eq!(table.get("TIE_LO_ESD"), Some(&Vec::new()));
        assert_eq!(table.get("IN"), Some(&vec!["INP_DIS".to_owned()]));
    }

    #[test]
    fn a_scalar_output_reading_a_member_level_inout_bus_pin_is_cut() {
        let t = deps(&format!(
            "library (l) {{ {TYPE} cell (MEM) {{
               pin (INP_DIS) {{ direction : input; }}
               bus (IO) {{ bus_type : d;
                 pin (IO[1:0]) {{ direction : inout; }} }}
               pin (IN) {{ direction : output; function : \"IO[0] & !INP_DIS\"; }}
             }} }}"
        ));
        let table = t.deps.expect("deps table for member-level inout bus");
        assert_eq!(table.get("IN"), Some(&vec!["INP_DIS".to_owned()]));
    }
}
