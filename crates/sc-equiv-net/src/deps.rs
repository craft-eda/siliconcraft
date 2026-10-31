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
//! `function`, a function that does not parse, a name that is no pin, the state variable of a
//! `latch` group (it is transparent), a cell with a bus.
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
            by_cell.insert(cell.name.clone(), target_of(cell));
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

fn target_of(cell: &Cell) -> CellTarget {
    let mut out = CellTarget::new(&cell.name);
    if !cell.buses.is_empty() {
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
