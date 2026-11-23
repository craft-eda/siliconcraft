//! Constant pins of a cover.
//!
//! The cuts of a node never have the constant as a leaf, but a leaf node can itself be
//! implemented as a constant (its own cut is a function that is constant, as `x & !x` over two
//! nodes of different structure is). The gate that reads it was matched before that was known, so
//! it reads the constant on a pin: a `nand2` with a pin at 1, an `a21oi` with a pin at 0. Such a
//! cell is larger than the cell of the function it computes, and the tie it needs is a net that the
//! timer holds constant, which stops the remap from editing the logic around it.
//!
//! [`fold_constant_pins`] folds them after the cover is made. Gates are in ascending order of
//! their root, so a gate sees the folded form of its inputs: a gate with a constant pin is
//! replaced by the smallest cell of the function that is left (the same inputs without the
//! constant, no negation), by an inverter or by a wire when one input is left, and by a wire to
//! the constant when none is. A gate that no cell of the left function implements without a
//! negation stays as it is.

use std::collections::BTreeMap;

use sc_bit::Lit;

use super::cover::{Cover, Gate};
use crate::matchlib::MatchLib;

/// The value of the constant literal `l` (node 0 is the constant 0).
fn constant(l: Lit) -> Option<bool> {
    (l.node().raw() == 0).then(|| l.is_compl())
}

/// Folds the constant pins of the gates of `cover` (see the module). Returns the number of
/// gates changed or removed.
pub(crate) fn fold_constant_pins(cover: &mut Cover, lib: &MatchLib) -> u32 {
    if !cover
        .gates
        .iter()
        .any(|g| g.inputs.iter().any(|l| constant(*l).is_some()))
    {
        return 0;
    }
    // The literals that a removed gate became: a constant or one of its inputs.
    let mut subst: BTreeMap<u32, Lit> = BTreeMap::new();
    let resolve = |subst: &BTreeMap<u32, Lit>, mut l: Lit| -> Lit {
        // A chain ends: a gate is replaced only by a literal of a lower root.
        while let Some(&t) = subst.get(&l.raw()) {
            l = t;
        }
        l
    };
    let mut changed = 0u32;
    let mut area = cover.area;
    let mut out: Vec<Gate> = Vec::with_capacity(cover.gates.len());
    let mut wires: Vec<(Lit, Lit)> = Vec::new();
    for mut g in std::mem::take(&mut cover.gates) {
        for l in &mut g.inputs {
            *l = resolve(&subst, *l);
        }
        let plain =
            g.partners.is_empty() && g.root_out == 0 && g.copy == 0 && g.input_copies.is_empty();
        if !plain || !g.inputs.iter().any(|l| constant(*l).is_some()) {
            out.push(g);
            continue;
        }
        match fold_gate(&g, lib) {
            Fold::Keep => out.push(g),
            Fold::Wire(to) => {
                changed += 1;
                area -= lib.cell_area(g.cell).unwrap_or(0.0);
                subst.insert(g.root.raw(), to);
                wires.push((g.root, to));
            }
            Fold::Cell(cell, inputs) => {
                changed += 1;
                area += lib.cell_area(cell).unwrap_or(0.0) - lib.cell_area(g.cell).unwrap_or(0.0);
                g.cell = cell;
                g.inputs = inputs;
                out.push(g);
            }
        }
    }
    cover.gates = out;
    cover.area = area;
    // The wires of the cover point at roots that may have become wires.
    for w in &mut cover.wires {
        w.1 = resolve(&subst, w.1);
    }
    cover.wires.extend(wires);
    cover.wires.sort_by_key(|w| w.0.raw());
    changed
}

/// What a gate with a constant pin becomes.
enum Fold {
    /// No smaller form without a negation: the gate stays.
    Keep,
    /// The gate is a wire to a literal (a constant or one of its inputs).
    Wire(Lit),
    /// The gate is this cell on these inputs (one per pin, in pin order).
    Cell(sc_core::id::LibCellId, Vec<Lit>),
}

fn fold_gate(g: &Gate, lib: &MatchLib) -> Fold {
    let (Some((k, bits)), Some(pins)) = (lib.cell_function(g.cell), lib.var_pins(g.cell)) else {
        return Fold::Keep;
    };
    let k = usize::from(k);
    if pins.len() != k || g.inputs.len() != k {
        return Fold::Keep;
    }
    // The variable that the input at slot `s` (pin order) feeds.
    let mut var_of_slot: Vec<usize> = (0..k).collect();
    var_of_slot.sort_by_key(|&v| pins[v]);
    // The value of each variable, or the literal that feeds it.
    let mut fixed: Vec<Option<bool>> = vec![None; k];
    let mut lit_of_var: Vec<Lit> = vec![Lit::FALSE; k];
    for (s, &v) in var_of_slot.iter().enumerate() {
        fixed[v] = constant(g.inputs[s]);
        lit_of_var[v] = g.inputs[s];
    }
    // The function over the variables that are left, in variable order.
    let left: Vec<usize> = (0..k).filter(|&v| fixed[v].is_none()).collect();
    let mut tt = 0u64;
    for r in 0..(1usize << left.len()) {
        let mut row = 0usize;
        for v in 0..k {
            let bit = match fixed[v] {
                Some(c) => c,
                None => {
                    let at = left.iter().position(|&x| x == v).unwrap_or(0);
                    r >> at & 1 == 1
                }
            };
            row |= usize::from(bit) << v;
        }
        tt |= (bits >> row & 1) << r;
    }
    // Drop the variables the function does not depend on.
    let mut vars = left;
    let mut n = vars.len();
    let mut i = 0;
    while i < n {
        let (mut lo, mut hi) = (0u64, 0u64);
        let (mut lo_n, mut hi_n) = (0, 0);
        for r in 0..(1usize << n) {
            let bit = tt >> r & 1;
            if r >> i & 1 == 0 {
                lo |= bit << lo_n;
                lo_n += 1;
            } else {
                hi |= bit << hi_n;
                hi_n += 1;
            }
        }
        if lo == hi {
            tt = lo;
            vars.remove(i);
            n -= 1;
        } else {
            i += 1;
        }
    }
    let mask = if n == 0 {
        0b1
    } else {
        (1u64 << (1usize << n)) - 1
    };
    let tt = tt & mask;
    match n {
        0 => Fold::Wire(if tt & 1 == 1 { Lit::TRUE } else { Lit::FALSE }),
        1 if tt == 0b10 => Fold::Wire(lit_of_var[vars[0]]),
        1 => {
            let (inv, _) = lib.inverter();
            Fold::Cell(inv, vec![lit_of_var[vars[0]]])
        }
        _ => {
            let n8 = u8::try_from(n).unwrap_or(u8::MAX);
            let old = lib.cell_area(g.cell).unwrap_or(f64::INFINITY);
            for m in lib.matches(tt, n8) {
                if m.in_neg != 0 || m.out_neg || m.area >= old {
                    continue;
                }
                let (Some(mp), Some(_)) = (lib.var_pins(m.cell), lib.cell_function(m.cell)) else {
                    continue;
                };
                if mp.len() != n {
                    continue;
                }
                let mut vs: Vec<usize> = (0..n).collect();
                vs.sort_by_key(|&i| mp[i]);
                let inputs: Vec<Lit> = vs
                    .iter()
                    .map(|&i| lit_of_var[vars[usize::from(m.perm[i])]])
                    .collect();
                return Fold::Cell(m.cell, inputs);
            }
            Fold::Keep
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use std::sync::{Arc, OnceLock};

    use sc_bit::{Lit, NodeId};
    use sc_core::id::LibCellId;

    use super::*;

    fn libs() -> &'static (sc_db::LibSet, MatchLib) {
        static LIB: OnceLock<(sc_db::LibSet, MatchLib)> = OnceLock::new();
        LIB.get_or_init(|| {
            let dir = sc_testdata::sky130_hd();
            let file = |p: &std::path::Path| sc_libbuild::SourceFile {
                bytes: std::fs::read(p).unwrap(),
                path: p.display().to_string(),
            };
            let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.extension().is_some_and(|e| e == "lef"))
                .collect();
            cells.sort();
            let inputs = sc_libbuild::LibInputs {
                liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
                tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
                cell_lefs: cells.iter().map(|p| file(p)).collect(),
            };
            let loaded = sc_db::LoadedLib {
                path: "sky130".to_owned(),
                digest: [0; 32],
                library: Arc::new(sc_libbuild::build(&inputs, "test").unwrap().library),
            };
            let set = sc_db::LibSet::from_libraries("tt", vec![loaded]).unwrap();
            let lib = MatchLib::new(&set, &crate::DontUse::none()).unwrap();
            (set, lib)
        })
    }

    fn cell(name: &str) -> LibCellId {
        libs().0.cell(&format!("sky130_fd_sc_hd__{name}")).unwrap()
    }

    fn l(n: u32) -> Lit {
        Lit::new(NodeId::new(n), false)
    }

    fn cover_of(gates: Vec<Gate>) -> Cover {
        let lib = &libs().1;
        let area = gates.iter().map(|g| lib.cell_area(g.cell).unwrap()).sum();
        Cover {
            gates,
            wires: Vec::new(),
            flop_qn: Vec::new(),
            area,
            objective_passes: Vec::new(),
            timing: None,
        }
    }

    fn name(c: LibCellId) -> String {
        libs().0.master(c).name.clone()
    }

    #[test]
    fn a_nand_with_a_pin_at_1_is_an_inverter() {
        let mut c = cover_of(vec![Gate::single(
            l(10),
            cell("nand2_1"),
            vec![l(5), Lit::TRUE],
        )]);
        assert_eq!(fold_constant_pins(&mut c, &libs().1), 1);
        assert_eq!(c.gates.len(), 1);
        assert_eq!(name(c.gates[0].cell), "sky130_fd_sc_hd__clkinv_1");
        assert_eq!(c.gates[0].inputs, vec![l(5)]);
        assert!(c.area < 3.76 + 1e-9);
    }

    #[test]
    fn an_a21oi_with_b1_at_0_is_a_nand2_on_the_other_pins() {
        let mut c = cover_of(vec![Gate::single(
            l(10),
            cell("a21oi_1"),
            vec![l(5), l(6), Lit::FALSE],
        )]);
        assert_eq!(fold_constant_pins(&mut c, &libs().1), 1);
        assert_eq!(name(c.gates[0].cell), "sky130_fd_sc_hd__nand2_1");
        let mut ins = c.gates[0].inputs.clone();
        ins.sort_by_key(|x| x.raw());
        assert_eq!(ins, vec![l(5), l(6)]);
        assert!((c.area - 3.7536).abs() < 1e-6, "{}", c.area);
    }

    #[test]
    fn a_gate_that_is_constant_becomes_a_wire_and_its_reader_folds_too() {
        // g10 = and2(x, 0) is 0; g11 = or2(g10, y) is y.
        let mut c = cover_of(vec![
            Gate::single(l(10), cell("and2_1"), vec![l(5), Lit::FALSE]),
            Gate::single(l(11), cell("or2_1"), vec![l(10), l(6)]),
        ]);
        assert_eq!(fold_constant_pins(&mut c, &libs().1), 2);
        assert!(c.gates.is_empty());
        assert_eq!(c.area, 0.0);
        assert_eq!(c.driver(l(10)), Lit::FALSE);
        assert_eq!(c.driver(l(11)), l(6));
    }

    #[test]
    fn a_gate_without_a_constant_is_left_alone() {
        let g = Gate::single(l(10), cell("nand2_1"), vec![l(5), l(6)]);
        let mut c = cover_of(vec![g.clone()]);
        assert_eq!(fold_constant_pins(&mut c, &libs().1), 0);
        assert_eq!(c.gates, vec![g]);
    }
}
