//! Constant pins of a cover.
//!
//! The cuts of a node never have the constant as a leaf, but a leaf node can itself be
//! implemented as a constant (its own cut is a function that is constant, as `x & !x` over two
//! nodes of different structure is). The gate that reads it was matched before that was known, so
//! it reads the constant on a pin: a `nand2` with a pin at 1, an `a21oi` with a pin at 0. Such a
//! cell is larger than the cell of the function it computes, and the tie it needs is a net that the
//! timer holds constant, which stops the remap from editing the logic around it.
//!
//! [`fold_constant_pins`] folds them after the cover is made. The gates are visited in the order
//! of the cover's own connections, drivers first (the node IDs are not a topological order: a
//! rewrite can give a fanin a higher ID than its reader), so a gate sees the folded form of its
//! inputs: a gate with a constant pin is replaced by the smallest cell of the function that is
//! left (the same inputs without the constant, no negation), by an inverter or by a wire when one
//! input is left, and by a wire to the constant when none is. Every reader of a gate that became
//! a wire reads its target, so each literal that a gate, a wire or a consumer reads stays driven.
//! A gate that no cell of the left function implements without a negation stays as it is; so does
//! a gate with several outputs or with copies, and a gate on or after a connection loop, which is
//! never visited in order. A fold can drop a pin the function no longer depends on (an `a21oi`
//! with a constant 0 on `A2` no longer reads `A1`): the gate that only that pin read, and what only
//! it read, are freed, so the cover has no unread gate. No cover has a loop: a debug build asserts it here, and the read-back
//! check of the written netlist refuses one (`SYN0517`).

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
///
/// `roots` are the literals that the consumers outside the cover read (the demands and both phases
/// of each role node). A gate that a dropped pin read goes when no pin of another gate and no
/// root reads it any more, and so on down its inputs; a gate that no pin read before the fold is
/// not touched, and a gate with copies stays. The wires that point at a freed gate go too.
///
/// Serial, and small next to the cover passes that made the cover (under flat synthesis the cover
/// is the whole design, and so is this): one sort of the outputs of the cover and one binary
/// search per pin for the order and for the counts of readers of each gate, then one search for
/// each pin that a fold drops and for each pin of a freed gate; linear in the cover up to the
/// logarithm of the sort. Memory is one entry per output and pin.
pub(crate) fn fold_constant_pins(cover: &mut Cover, lib: &MatchLib, roots: &[Lit]) -> u32 {
    // A gate takes a constant pin only from a constant leaf or a gate folded to a constant, so a
    // cover without one has nothing to fold.
    if !cover
        .gates
        .iter()
        .any(|g| g.inputs.iter().any(|l| constant(*l).is_some()))
    {
        return 0;
    }
    let mut gates = std::mem::take(&mut cover.gates);
    let order = connection_order(&gates);
    // The readers of each gate, by pin, and the gates that an outside consumer reads (a root, or
    // a gate with copies, which never goes). A gate whose last reader goes and that is no root
    // is freed with the pins it reads.
    let mut readers = count_readers(&gates, &order);
    let mut is_root = outside_reads(cover, &gates, &order, roots);
    // The literal that each removed gate became: a constant or one of its inputs after their
    // own fold, so never a removed gate itself.
    let mut subst: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut removed: Vec<bool> = vec![false; gates.len()];
    // The gates freed because nothing reads them any more (not the folded ones).
    let mut freed: Vec<bool> = vec![false; gates.len()];
    let mut changed = 0u32;
    // The change of area of each changed gate, added in cover order after the visit, so the sum
    // does not depend on the order of the visit.
    let mut delta: Vec<Option<f64>> = vec![None; gates.len()];
    let mut wires: Vec<(Lit, Lit)> = Vec::new();
    for (at, &i) in order.gates.iter().enumerate() {
        if removed[i] {
            continue;
        }
        let g = &mut gates[i];
        for l in &mut g.inputs {
            if let Some(&t) = subst.get(&l.raw()) {
                *l = t;
            }
        }
        // A gate on or after a loop (none in a cover: the read-back check refuses one with
        // `SYN0517`) comes last, once every gate it may read is final: it only reads the new
        // literals.
        let plain = at < order.ordered
            && g.partners.is_empty()
            && g.root_out == 0
            && g.copy == 0
            && g.input_copies.is_empty()
            && !order.copied[i];
        if !plain || !g.inputs.iter().any(|l| constant(*l).is_some()) {
            continue;
        }
        let old = g.inputs.clone();
        let mut drop_pins: Vec<Lit> = old.clone();
        match fold_gate(g, lib) {
            Fold::Keep => continue,
            Fold::Wire(to) => {
                changed += 1;
                delta[i] = Some(-lib.cell_area(g.cell).unwrap_or(0.0));
                subst.insert(g.root.raw(), to);
                wires.push((g.root, to));
                removed[i] = true;
                // The readers of the gate read its target now.
                if let Some(t) = order.find(to, 0) {
                    readers[t] += std::mem::take(&mut readers[i]);
                    if is_root[i] {
                        is_root[t] = true;
                    }
                }
            }
            Fold::Cell(cell, inputs) => {
                changed += 1;
                delta[i] =
                    Some(lib.cell_area(cell).unwrap_or(0.0) - lib.cell_area(g.cell).unwrap_or(0.0));
                g.cell = cell;
                g.inputs = inputs;
                // The pins of the new cell read again what they read.
                for l in &g.inputs {
                    if let Some(d) = order.find(*l, 0) {
                        readers[d] += 1;
                    }
                }
            }
        }
        // Each pin that the gate had stops reading, and a gate that nothing reads is freed.
        let mut stack: Vec<Lit> = std::mem::take(&mut drop_pins);
        while let Some(l) = stack.pop() {
            let l = subst.get(&l.raw()).copied().unwrap_or(l);
            let Some(d) = order.find(l, 0) else { continue };
            readers[d] = readers[d].saturating_sub(1);
            if readers[d] == 0 && !is_root[d] && !removed[d] && !freed[d] {
                freed[d] = true;
                removed[d] = true;
                let area = lib.cell_area(gates[d].cell).unwrap_or(0.0);
                // What the cover counted for it: the cell it had before a fold of its own.
                delta[d] = Some(-(area - delta[d].unwrap_or(0.0)));
                stack.extend(gates[d].inputs.iter().copied());
            }
        }
    }
    // The wires that point at a freed gate have no reader.
    let gone_target = |l: Lit| order.find(l, 0).is_some_and(|d| freed[d]);
    cover.gates = gates
        .into_iter()
        .zip(removed)
        .filter_map(|(g, gone)| (!gone).then_some(g))
        .collect();
    for d in delta.into_iter().flatten() {
        cover.area += d;
    }
    // The wires of the cover point at roots that may have become wires.
    for w in &mut cover.wires {
        if let Some(&t) = subst.get(&w.1.raw()) {
            w.1 = t;
        }
    }
    cover.wires.extend(wires);
    cover.wires.retain(|w| !gone_target(w.1));
    cover.wires.sort_by_key(|w| w.0.raw());
    changed
}

/// The number of pins that read each gate.
fn count_readers(gates: &[Gate], order: &Order) -> Vec<u32> {
    let mut readers: Vec<u32> = vec![0; gates.len()];
    for g in gates {
        for (i, &l) in g.inputs.iter().enumerate() {
            if let Some(d) = order.find(l, g.input_copy(i)) {
                readers[d] += 1;
            }
        }
    }
    readers
}

/// The gates that a consumer outside the cover reads (`roots`, followed through the wires), and
/// the gates with copies, which never go.
fn outside_reads(cover: &Cover, gates: &[Gate], order: &Order, roots: &[Lit]) -> Vec<bool> {
    let mut is_root: Vec<bool> = (0..gates.len())
        .map(|i| gates[i].copy != 0 || order.copied[i])
        .collect();
    for &r in roots {
        if let Some(d) = order.find(cover.driver(r), 0) {
            is_root[d] = true;
        }
    }
    is_root
}

/// The gates of a cover in the order of their connections.
struct Order {
    /// Every gate index once: first those in an order where each gate comes after the gates
    /// it reads (Kahn's algorithm, from the gates that read no gate), then those on or after a
    /// loop of connections, in cover order.
    gates: Vec<usize>,
    /// How many gates of `gates` are in the order of their connections.
    ordered: usize,
    /// For each gate, whether its root has another copy.
    copied: Vec<bool>,
    /// The gate of each (output literal, copy), ascending.
    drv: Vec<(u32, u16, usize)>,
}

impl Order {
    /// The gate that drives `l` in copy `copy`, if a gate does.
    fn find(&self, l: Lit, copy: u16) -> Option<usize> {
        self.drv
            .binary_search_by_key(&(l.raw(), copy), |x| (x.0, x.1))
            .ok()
            .map(|k| self.drv[k].2)
    }
}

/// The order of the gates of a cover (see [`Order`]): one sort of the outputs of the gates and
/// one search per pin; memory in proportion to the outputs and pins.
fn connection_order(gates: &[Gate]) -> Order {
    // The gate of each (output literal, copy), ascending.
    let mut drv: Vec<(u32, u16, usize)> = Vec::with_capacity(gates.len());
    for (i, g) in gates.iter().enumerate() {
        drv.extend(g.roots().map(|r| (r.raw(), g.copy, i)));
    }
    drv.sort_unstable();
    let find = |l: Lit, copy: u16| -> Option<usize> {
        drv.binary_search_by_key(&(l.raw(), copy), |x| (x.0, x.1))
            .ok()
            .map(|k| drv[k].2)
    };
    // The pins of each gate that another gate drives, and the readers of each gate, once for
    // each pin, grouped by driver.
    let mut waiting: Vec<usize> = vec![0; gates.len()];
    let mut start: Vec<usize> = vec![0; gates.len() + 1];
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for (r, g) in gates.iter().enumerate() {
        for (i, l) in g.inputs.iter().enumerate() {
            if let Some(d) = find(*l, g.input_copy(i)) {
                waiting[r] += 1;
                start[d + 1] += 1;
                edges.push((d, r));
            }
        }
    }
    for i in 0..gates.len() {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut readers: Vec<usize> = vec![0; edges.len()];
    for (d, r) in edges {
        readers[fill[d]] = r;
        fill[d] += 1;
    }
    let mut ready: Vec<usize> = (0..gates.len())
        .rev()
        .filter(|&i| waiting[i] == 0)
        .collect();
    let mut order = Vec::with_capacity(gates.len());
    while let Some(i) = ready.pop() {
        order.push(i);
        for &r in &readers[start[i]..start[i + 1]] {
            waiting[r] -= 1;
            if waiting[r] == 0 {
                ready.push(r);
            }
        }
    }
    let ordered = order.len();
    debug_assert_eq!(ordered, gates.len(), "a cover has no connection loop");
    order.extend((0..gates.len()).filter(|&i| waiting[i] != 0));
    let copied = gates.iter().map(|g| find(g.root, 1).is_some()).collect();
    Order {
        gates: order,
        ordered,
        copied,
        drv,
    }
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
        for (v, f) in fixed.iter().enumerate() {
            let bit = f.unwrap_or_else(|| {
                let at = left.iter().position(|&x| x == v).unwrap_or(0);
                r >> at & 1 == 1
            });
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

    use std::collections::BTreeSet;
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

    /// `fold_constant_pins` with every output of the gates read from outside, so no gate is
    /// removed as unread.
    fn fold(c: &mut Cover, lib: &MatchLib) -> u32 {
        let roots: Vec<Lit> = c.gates.iter().flat_map(Gate::roots).collect();
        fold_constant_pins(c, lib, &roots)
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
        assert_eq!(fold(&mut c, &libs().1), 1);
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
        assert_eq!(fold(&mut c, &libs().1), 1);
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
        assert_eq!(fold(&mut c, &libs().1), 2);
        assert_eq!(c.gates, Vec::<Gate>::new());
        assert_eq!(c.area, 0.0);
        assert_eq!(c.driver(l(10)), Lit::FALSE);
        assert_eq!(c.driver(l(11)), l(6));
    }

    /// The roots of the gates left in `c`, ascending.
    fn kept(c: &Cover) -> Vec<u32> {
        let mut v: Vec<u32> = c.gates.iter().map(|g| g.root.raw()).collect();
        v.sort_unstable();
        v
    }

    fn raws(v: &[Lit]) -> Vec<u32> {
        let mut r: Vec<u32> = v.iter().map(|x| x.raw()).collect();
        r.sort_unstable();
        r
    }

    /// `g10 = a21oi(x, 0, y)` is `!y`: the pin `A1` is dropped with the constant on `A2`.
    fn dropper(x: Lit) -> Gate {
        Gate::single(l(10), cell("a21oi_1"), vec![x, Lit::FALSE, l(6)])
    }

    fn nor(root: Lit, a: Lit, b: Lit) -> Gate {
        Gate::single(root, cell("nor2_1"), vec![a, b])
    }

    fn area_of_gates(c: &Cover) -> f64 {
        let lib = &libs().1;
        c.gates.iter().map(|g| lib.cell_area(g.cell).unwrap()).sum()
    }

    #[test]
    fn a_gate_that_only_a_dropped_pin_read_goes() {
        let mut c = cover_of(vec![
            dropper(l(20)),
            nor(l(20), l(1), l(2)),
            nor(l(40), l(1), l(2)),
        ]);
        assert_eq!(fold_constant_pins(&mut c, &libs().1, &[l(10), l(40)]), 1);
        assert_eq!(kept(&c), raws(&[l(10), l(40)]));
        assert_eq!(name(c.gates[0].cell), "sky130_fd_sc_hd__clkinv_1");
        assert!((c.area - area_of_gates(&c)).abs() < 1e-9);
    }

    #[test]
    fn a_two_level_cone_that_only_a_dropped_pin_read_goes() {
        let mut c = cover_of(vec![
            dropper(l(20)),
            nor(l(20), l(30), l(2)),
            Gate::single(l(30), cell("and2_1"), vec![l(1), l(2)]),
        ]);
        fold_constant_pins(&mut c, &libs().1, &[l(10)]);
        assert_eq!(kept(&c), raws(&[l(10)]));
        assert!((c.area - area_of_gates(&c)).abs() < 1e-9);
    }

    #[test]
    fn a_dropped_driver_that_a_demand_reads_stays() {
        let mut c = cover_of(vec![dropper(l(20)), nor(l(20), l(1), l(2))]);
        fold_constant_pins(&mut c, &libs().1, &[l(10), l(20)]);
        assert_eq!(kept(&c), raws(&[l(10), l(20)]));
    }

    #[test]
    fn a_dropped_driver_that_a_gate_reads_stays() {
        let mut c = cover_of(vec![
            dropper(l(20)),
            nor(l(20), l(1), l(2)),
            Gate::single(l(50), cell("and2_1"), vec![l(20), l(3)]),
        ]);
        fold_constant_pins(&mut c, &libs().1, &[l(10), l(50)]);
        assert_eq!(c.gates.len(), 3);
    }

    #[test]
    fn a_driver_read_only_through_its_complement_stays() {
        // The inverter `!g20` is read by g30; g10 drops its own read of g20.
        let inv = cell("clkinv_1");
        let mut c = cover_of(vec![
            dropper(l(20)),
            nor(l(20), l(1), l(2)),
            Gate::single(l(20).not(), inv, vec![l(20)]),
            Gate::single(l(30), cell("and2_1"), vec![l(20).not(), l(3)]),
        ]);
        fold_constant_pins(&mut c, &libs().1, &[l(10), l(30)]);
        assert_eq!(c.gates.len(), 4);
        assert_eq!(undriven_in(&c, &[l(10), l(30)]), Vec::<u32>::new());
    }

    #[test]
    fn a_role_node_read_in_the_other_phase_stays() {
        // The role is the complement, which an inverter drives; nothing but g10 read g20.
        let inv = cell("clkinv_1");
        let mut c = cover_of(vec![
            dropper(l(20)),
            nor(l(20), l(1), l(2)),
            Gate::single(l(20).not(), inv, vec![l(20)]),
        ]);
        fold_constant_pins(&mut c, &libs().1, &[l(10), l(20), l(20).not()]);
        assert_eq!(c.gates.len(), 3);
        let mut c = cover_of(vec![
            dropper(l(20)),
            nor(l(20), l(1), l(2)),
            Gate::single(l(20).not(), inv, vec![l(20)]),
        ]);
        fold_constant_pins(&mut c, &libs().1, &[l(10), l(20).not()]);
        assert_eq!(c.gates.len(), 3);
    }

    #[test]
    fn a_wire_whose_only_reader_dropped_its_target_goes_with_the_target() {
        let mut c = cover_of(vec![dropper(l(20)), nor(l(20), l(1), l(2))]);
        c.wires = vec![(l(500), l(20))];
        fold_constant_pins(&mut c, &libs().1, &[l(10)]);
        assert_eq!(kept(&c), raws(&[l(10)]));
        assert_eq!(c.wires, Vec::<(Lit, Lit)>::new());
        // A consumer that reads the wire keeps the target and the wire.
        let mut c = cover_of(vec![dropper(l(20)), nor(l(20), l(1), l(2))]);
        c.wires = vec![(l(500), l(20))];
        fold_constant_pins(&mut c, &libs().1, &[l(10), l(500)]);
        assert_eq!(c.gates.len(), 2);
        assert_eq!(c.driver(l(500)), l(20));
    }

    #[test]
    fn a_gate_folded_to_a_wire_frees_what_its_reader_drops() {
        // g11 = a21oi(g10, 0, y) drops g10, which is and2(g20, 1) and so a wire to g20.
        let mut c = cover_of(vec![
            Gate::single(l(11), cell("a21oi_1"), vec![l(10), Lit::FALSE, l(6)]),
            Gate::single(l(10), cell("and2_1"), vec![l(20), Lit::TRUE]),
            nor(l(20), l(1), l(2)),
        ]);
        assert_eq!(fold_constant_pins(&mut c, &libs().1, &[l(11)]), 2);
        assert_eq!(kept(&c), raws(&[l(11)]));
        assert!((c.area - area_of_gates(&c)).abs() < 1e-9);
        // With a reader of g10 outside the cover, g20 stays under the wire.
        let mut c = cover_of(vec![
            Gate::single(l(11), cell("a21oi_1"), vec![l(10), Lit::FALSE, l(6)]),
            Gate::single(l(10), cell("and2_1"), vec![l(20), Lit::TRUE]),
            nor(l(20), l(1), l(2)),
        ]);
        fold_constant_pins(&mut c, &libs().1, &[l(11), l(10)]);
        assert_eq!(kept(&c), raws(&[l(11), l(20)]));
        assert_eq!(c.driver(l(10)), l(20));
        // A second gate that reads g10 reads g20 after the fold, so g20 stays.
        let mut c = cover_of(vec![
            Gate::single(l(11), cell("a21oi_1"), vec![l(10), Lit::FALSE, l(6)]),
            Gate::single(l(10), cell("and2_1"), vec![l(20), Lit::TRUE]),
            nor(l(20), l(1), l(2)),
            Gate::single(l(12), cell("and2_1"), vec![l(10), l(3)]),
        ]);
        fold_constant_pins(&mut c, &libs().1, &[l(11), l(12)]);
        assert_eq!(kept(&c), raws(&[l(11), l(12), l(20)]));
    }

    #[test]
    fn a_partner_output_that_a_root_reads_keeps_the_gate() {
        let ha = cell("ha_1");
        let both = |partner_root: bool| {
            let mut g = Gate::single(l(20), ha, vec![l(1), l(2)]);
            g.partners = vec![(1, l(21))];
            let mut c = cover_of(vec![dropper(l(20)), g]);
            let roots = if partner_root {
                vec![l(10), l(21)]
            } else {
                vec![l(10)]
            };
            fold_constant_pins(&mut c, &libs().1, &roots);
            c.gates.len()
        };
        assert_eq!(both(true), 2);
        assert_eq!(both(false), 1);
    }

    /// The literals of `roots` that nothing in `c` drives and that are not sources.
    fn undriven_in(c: &Cover, roots: &[Lit]) -> Vec<u32> {
        let mut bad = Vec::new();
        let drives = |d: Lit| {
            constant(d).is_some()
                || (1..=6).contains(&d.node().raw())
                || c.gates.iter().any(|g| g.roots().any(|r| r == d))
        };
        for &r in roots {
            if !drives(c.driver(r)) {
                bad.push(r.raw());
            }
        }
        for g in &c.gates {
            for &x in &g.inputs {
                if !drives(c.driver(x)) {
                    bad.push(x.raw());
                }
            }
        }
        bad
    }

    #[test]
    fn a_gate_without_a_constant_is_left_alone() {
        let g = Gate::single(l(10), cell("nand2_1"), vec![l(5), l(6)]);
        let mut c = cover_of(vec![g.clone()]);
        assert_eq!(fold(&mut c, &libs().1), 0);
        assert_eq!(c.gates, vec![g]);
    }

    /// What `after` reads and nothing drives: each pin of a gate, and each literal that a gate
    /// of `before` drove (a consumer reads it), followed through one wire as the writer does; and
    /// each pin of a gate that reads a wire.
    /// A literal that no gate of `before` drove and no wire names is a source.
    fn undriven(before: &Cover, after: &Cover) -> Vec<(String, Lit)> {
        let old: BTreeSet<u32> = before
            .gates
            .iter()
            .flat_map(Gate::roots)
            .map(Lit::raw)
            .collect();
        let now: BTreeSet<u32> = after
            .gates
            .iter()
            .flat_map(Gate::roots)
            .map(Lit::raw)
            .collect();
        let wired: BTreeSet<u32> = after.wires.iter().map(|w| w.0.raw()).collect();
        let driven = |d: Lit| {
            constant(d).is_some()
                || now.contains(&d.raw())
                || !(old.contains(&d.raw()) || wired.contains(&d.raw()))
        };
        let mut bad = Vec::new();
        for (k, g) in after.gates.iter().enumerate() {
            for (i, x) in g.inputs.iter().enumerate() {
                // A gate reads the signal, never a wire (`Gate::inputs`).
                if wired.contains(&x.raw()) {
                    bad.push((format!("gate g{k} pin {i} reads a wire"), *x));
                }
                let d = after.driver(*x);
                if !driven(d) {
                    bad.push((format!("gate g{k} pin {i}"), d));
                }
            }
        }
        for &r in &old {
            let d = after.driver(Lit::from_raw(r));
            if !driven(d) {
                bad.push((format!("a reader of literal {r}"), d));
            }
        }
        // A consumer of a wire of `before` reads its driver.
        for &(w, _) in &before.wires {
            let d = after.driver(w);
            if !driven(d) {
                bad.push((format!("a reader of wire {}", w.raw()), d));
            }
        }
        bad
    }

    #[test]
    fn a_reader_with_a_lower_root_reads_the_target_of_a_chain_of_folded_gates() {
        // The node IDs are not in the order of the connections: g10 = nand2(g20, b) reads
        // g20 = and2(g30, 1), which reads g30 = and2(a, 0). g30 is 0, so g20 is 0 and g10 is 1.
        let before = cover_of(vec![
            Gate::single(l(10), cell("nand2_1"), vec![l(20), l(2)]),
            Gate::single(l(20), cell("and2_1"), vec![l(30), Lit::TRUE]),
            Gate::single(l(30), cell("and2_1"), vec![l(1), Lit::FALSE]),
        ]);
        let mut c = before.clone();
        let changed = fold(&mut c, &libs().1);
        assert_eq!(undriven(&before, &c), Vec::<(String, Lit)>::new());
        assert_eq!(changed, 3);
        assert_eq!(c.gates, Vec::<Gate>::new());
        assert!(c.area.abs() < 1e-9, "{}", c.area);
        assert_eq!(c.driver(l(10)), Lit::TRUE);
        assert_eq!(c.driver(l(20)), Lit::FALSE);
        assert_eq!(c.driver(l(30)), Lit::FALSE);
    }

    /// A small LCG: the property test runs from fixed seeds.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as usize) % n
        }
    }

    /// The sources of a random cover: nodes 1 to 4.
    const SOURCES: u32 = 4;

    /// A cover of random gates over the sources, earlier gates, their complements and constants,
    /// whose roots are a random permutation of the node IDs, so the order of the IDs is not the
    /// order of the connections. Some gates have an inverter (root `!x`), which later gates
    /// read, and a few wires of nodes 500 and up carry a source, a gate or a complement.
    fn random_cover(seed: u64) -> Cover {
        let names = [
            "clkinv_1", "nand2_1", "nor2_1", "and2_1", "or2_1", "xor2_1", "a21oi_1", "o21ai_0",
            "nand3_1", "a22oi_1", "mux2_1", "a21o_1",
        ];
        let lib = &libs().1;
        let cells: Vec<LibCellId> = names
            .iter()
            .map(|n| cell(n))
            .filter(|&c| lib.var_pins(c).is_some())
            .collect();
        assert!(cells.len() >= 10, "{} usable cells", cells.len());
        let mut rng = Rng(seed);
        let n = 4 + u32::try_from(rng.below(28)).unwrap();
        let mut ids: Vec<u32> = (10..10 + n).collect();
        for i in (1..ids.len()).rev() {
            ids.swap(i, rng.below(i + 1));
        }
        let (inv, _) = lib.inverter();
        let mut pool: Vec<Lit> = (1..=SOURCES).map(l).collect();
        let mut gates = Vec::new();
        for s in 1..=SOURCES {
            if rng.below(3) == 0 {
                gates.push(Gate::single(l(s).not(), inv, vec![l(s)]));
                pool.push(l(s).not());
            }
        }
        for &id in &ids {
            let c = cells[rng.below(cells.len())];
            let k = lib.var_pins(c).unwrap().len();
            let inputs = (0..k)
                .map(|_| match rng.below(6) {
                    0 => Lit::FALSE,
                    1 => Lit::TRUE,
                    _ => pool[rng.below(pool.len())],
                })
                .collect();
            gates.push(Gate::single(l(id), c, inputs));
            pool.push(l(id));
            if rng.below(4) == 0 {
                gates.push(Gate::single(l(id).not(), inv, vec![l(id)]));
                pool.push(l(id).not());
            }
        }
        gates.sort_by_key(|g| g.root.raw());
        let mut c = cover_of(gates);
        c.wires = (0..rng.below(5))
            .map(|j| {
                (
                    l(500 + u32::try_from(j).unwrap()),
                    pool[rng.below(pool.len())],
                )
            })
            .collect();
        c
    }

    /// The value of `x` in cover `c` when source node `i` is bit `i - 1` of `src`.
    fn value(c: &Cover, lit: Lit, src: u32, memo: &mut BTreeMap<u32, bool>) -> bool {
        if let Some(v) = constant(lit) {
            return v;
        }
        let to = c.driver(lit);
        if to != lit {
            return value(c, to, src, memo);
        }
        if let Some(&v) = memo.get(&lit.raw()) {
            return v;
        }
        let v = if let Some(g) = c.gates.iter().find(|g| g.root == lit) {
            let lib = &libs().1;
            let (k, bits) = lib.cell_function(g.cell).unwrap();
            let pins = lib.var_pins(g.cell).unwrap();
            let mut vars: Vec<usize> = (0..usize::from(k)).collect();
            vars.sort_by_key(|&v| pins[v]);
            let mut row = 0usize;
            for (slot, &var) in vars.iter().enumerate() {
                row |= usize::from(value(c, g.inputs[slot], src, memo)) << var;
            }
            bits >> row & 1 == 1
        } else {
            let n = lit.node().raw();
            assert!(
                (1..=SOURCES).contains(&n),
                "literal {} has no driver",
                lit.raw()
            );
            (src >> (n - 1) & 1 == 1) ^ lit.is_compl()
        };
        memo.insert(lit.raw(), v);
        v
    }

    #[test]
    fn random_covers_with_constant_pins_fold_to_driven_equivalent_covers() {
        let lib = &libs().1;
        let mut changed = 0;
        for seed in 0..400 {
            let before = random_cover(seed);
            let mut after = before.clone();
            changed += fold(&mut after, lib);
            assert_eq!(
                undriven(&before, &after),
                Vec::<(String, Lit)>::new(),
                "seed {seed}"
            );
            let area: f64 = after
                .gates
                .iter()
                .map(|g| lib.cell_area(g.cell).unwrap())
                .sum();
            assert!((after.area - area).abs() < 1e-6, "seed {seed}");
            assert!(after.area <= before.area + 1e-9, "seed {seed}");
            let read = before.gates.iter().map(|g| g.root);
            for r in read.chain(before.wires.iter().map(|w| w.0)) {
                for src in 0..1u32 << SOURCES {
                    let (mut m0, mut m1) = (BTreeMap::new(), BTreeMap::new());
                    assert_eq!(
                        value(&before, r, src, &mut m0),
                        value(&after, r, src, &mut m1),
                        "seed {seed}: literal {} at sources {src:#06b}",
                        r.raw()
                    );
                }
            }
        }
        assert!(changed > 400, "{changed} gates folded");
    }

    #[test]
    fn random_covers_with_random_roots_keep_every_root_driven_and_equal() {
        let lib = &libs().1;
        let mut freed = 0;
        for seed in 0..400 {
            let before = random_cover(seed);
            let mut rng = Rng(seed ^ 0x5eed);
            let mut roots: Vec<Lit> = Vec::new();
            for r in before
                .gates
                .iter()
                .map(|g| g.root)
                .chain(before.wires.iter().map(|w| w.0))
            {
                if rng.below(3) == 0 {
                    roots.push(r);
                }
            }
            let mut after = before.clone();
            fold_constant_pins(&mut after, lib, &roots);
            freed += before.gates.len().saturating_sub(after.gates.len());
            assert_eq!(
                undriven_in(&after, &roots),
                Vec::<u32>::new(),
                "seed {seed}"
            );
            let area: f64 = after
                .gates
                .iter()
                .map(|g| lib.cell_area(g.cell).unwrap())
                .sum();
            assert!((after.area - area).abs() < 1e-6, "seed {seed}");
            for &r in &roots {
                for src in 0..1u32 << SOURCES {
                    let (mut m0, mut m1) = (BTreeMap::new(), BTreeMap::new());
                    assert_eq!(
                        value(&before, r, src, &mut m0),
                        value(&after, r, src, &mut m1),
                        "seed {seed}: root {} at sources {src:#06b}",
                        r.raw()
                    );
                }
            }
        }
        assert!(freed > 400, "{freed} gates freed");
    }
}
