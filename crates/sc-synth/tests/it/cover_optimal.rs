//! The area cover on small circuits with a known best cover (#1301). Each case states its
//! best cover for three costs (area, cell count, pin count) and what the cover returns today.
//! Where today is worse than the best, the test pins today's value and the best sits beside it
//! in a named constant: a ranking that improves the cover fails the case, and the new value is
//! written in on purpose. Cell names are pinned too, also where two cells tie on area and
//! pins (xnor2 against xor2): a change of the tie-break updates the case on purpose.
//!
//! How the best cover is found:
//!
//! - Circuits of at most three inputs: [`optimum`] searches the networks of sky130 cells with
//!   one output and at most three inputs that implement the output functions, by shortest path
//!   over the 256 truth tables of three variables (Knuth's generalisation of Dijkstra: the cost
//!   of a function is the cost of a cell plus the costs of the functions at its inputs). The
//!   cost of a function is its tree cost, so a gate inside a cone is not shared between two
//!   uses. Two things are shared: the inverters of the inputs (every subset of the complements
//!   `!a`, `!b`, `!c` is tried, each charged once) and the output signals (every order of the
//!   outputs is tried, and an output built earlier is free for the later ones). So the result
//!   is the best tree cover of one-output cells. A gate inside a cone that two outputs both
//!   read, cells of four or more inputs and cells with two outputs are not searched. The
//!   adders have their own best with the two-output cells (`ha_1`, `fa_1`) beside it. The
//!   check that the cover never goes below the best only catches a better cover that the cover
//!   itself finds; it does not prove the best.
//! - Larger circuits (four inputs and more): a short argument in the case. Cell and pin counts
//!   have a proof (every input is read by a pin and one cell reads it); the area is the best
//!   known, not proved.
//!
//! Pins are the input pins plus the output pins of all cells (an inverter has two).

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::similar_names,
    reason = "tests; a, b, c are circuit inputs, areas are exact sums, the search indexes tables"
)]

use std::collections::BTreeMap;

use craft_bit::{BModuleId, BitIr, Lit};
use craft_db::LibSet;
use craft_db::library::{FnVar, Function, PinDirection, PinUse};
use sc_synth::map::enumerate_slot_nodes;
use sc_synth::map::multi::find;
use sc_synth::{Cover, MatchLib, cover, cover_groups, enumerate_priced};

use super::common::fixture::{libs, match_lib};

// ---- the cover under test ---------------------------------------------------------------------

/// What the cover returns: cell names (short, sorted), pins and area in 1e-4 um2.
#[derive(Debug, PartialEq, Eq)]
struct Got {
    cells: Vec<String>,
    pins: u64,
    area: u64,
}

/// The cell name without the library prefix. `clkinv_1` is written `inv_1`: the two have the
/// same area and the same function, and the cover and the search may pick either.
fn short(libs: &LibSet, c: craft_core::id::LibCellId) -> String {
    let n = libs
        .master(c)
        .name
        .strip_prefix("sky130_fd_sc_hd__")
        .unwrap();
    if n == "clkinv_1" { "inv_1" } else { n }.to_owned()
}

/// Area in 1e-4 um2 (the Liberty areas have four decimals).
fn e4(area: f64) -> u64 {
    (area * 1e4).round() as u64
}

/// The output pins of a cell: the root and the partners.
fn out_pins(g: &sc_synth::Gate) -> u64 {
    1 + g.partners.len() as u64
}

fn cover_of(ir: &BitIr, m: BModuleId, lib: &MatchLib) -> Cover {
    let cuts = enumerate_priced(ir, m, 6, 8, lib);
    cover(ir, m, &cuts, lib).unwrap_or_else(|d| panic!("{d:#?}"))
}

/// The table of the gate `g` when its inputs carry the tables `ins` (one per input, in master
/// pin order), within the rows of `mask`.
fn cell_table(libs: &LibSet, g: &sc_synth::Gate, ins: &[u64], mask: u64) -> u64 {
    let m = libs.master(g.cell);
    let out = m
        .pins
        .iter()
        .find(|p| p.direction == PinDirection::Output)
        .unwrap();
    let Some(Function::TruthTable { vars, bits }) = &out.function else {
        panic!("{} has no table", m.name);
    };
    let by_var: Vec<u16> = vars
        .iter()
        .map(|v| match v {
            FnVar::Pin(p) => *p,
            FnVar::State(_) => panic!("state"),
        })
        .collect();
    let mut sorted = by_var.clone();
    sorted.sort_unstable();
    let xs: Vec<u64> = by_var
        .iter()
        .map(|p| ins[sorted.iter().position(|q| q == p).unwrap()])
        .collect();
    let mut t = 0u64;
    for r in 0..1u64 << xs.len() {
        if bits >> r & 1 == 0 {
            continue;
        }
        let mut term = mask;
        for (i, x) in xs.iter().enumerate() {
            term &= if r >> i & 1 == 1 { *x } else { !*x };
        }
        t |= term;
    }
    t & mask
}

/// The function of each output of the cover over the `n` inputs, by simulation of its cells.
fn simulate(
    libs: &LibSet,
    c: &Cover,
    inputs: &[Lit],
    memo: &mut BTreeMap<u32, u64>,
    l: Lit,
) -> u64 {
    let n = inputs.len();
    let mask = mask_of(n);
    if let Some(&t) = memo.get(&l.raw()) {
        return t;
    }
    let t = if let Some(g) = c.gates.iter().find(|g| g.root == l) {
        let ins: Vec<u64> = g
            .inputs
            .iter()
            .map(|x| simulate(libs, c, inputs, memo, *x))
            .collect();
        cell_table(libs, g, &ins, mask)
    } else if let Some(i) = inputs.iter().position(|x| x.node() == l.node()) {
        let v = var_table(i) & mask;
        if l.is_compl() { !v & mask } else { v }
    } else {
        panic!("{l:?} is neither an input nor a gate root");
    };
    memo.insert(l.raw(), t);
    t
}

fn mask_of(n: usize) -> u64 {
    if n == 6 {
        u64::MAX
    } else {
        (1u64 << (1u64 << n)) - 1
    }
}

/// The rows where input `i` is 1.
fn var_table(i: usize) -> u64 {
    [
        0xAAAA_AAAA_AAAA_AAAA,
        0xCCCC_CCCC_CCCC_CCCC,
        0xF0F0_F0F0_F0F0_F0F0,
        0xFF00_FF00_FF00_FF00,
        0xFFFF_0000_FFFF_0000,
        0xFFFF_FFFF_0000_0000,
    ][i]
}

/// A circuit: `n` inputs, the outputs built in the Bit IR, and their functions (the
/// specification, written out separately from the Bit IR) as tables over the `n` inputs.
struct Circuit {
    n: usize,
    ir: BitIr,
    m: BModuleId,
    inputs: Vec<Lit>,
    outputs: Vec<Lit>,
    spec: Vec<u64>,
}

impl Circuit {
    fn new(
        n: usize,
        build: impl FnOnce(&mut BitIr, BModuleId, &[Lit]) -> Vec<Lit>,
        spec: impl FnOnce(&[u64]) -> Vec<u64>,
    ) -> Circuit {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let inputs: Vec<Lit> = (0..n)
            .map(|i| ir.add_input(m, "i", i as u32).unwrap())
            .collect();
        let outputs = build(&mut ir, m, &inputs);
        for (k, l) in outputs.iter().enumerate() {
            ir.add_output(m, "o", k as u32, *l).unwrap();
        }
        let mask = mask_of(n);
        let v: Vec<u64> = (0..n).map(|i| var_table(i) & mask).collect();
        let spec = spec(&v).into_iter().map(|t| t & mask).collect();
        Circuit {
            n,
            ir,
            m,
            inputs,
            outputs,
            spec,
        }
    }

    /// The cover with the groups of `map.multi_output` on: the cells, pins and area. Pins count
    /// the connected outputs of a cell with several outputs. The writer's simulation of such a
    /// cell is checked by `multi_cover.rs`; here the choice is judged.
    fn with_groups(&self) -> Got {
        let libs = libs();
        let lib = match_lib();
        let nodes = self.ir.nodes_of(self.m);
        let cuts = enumerate_slot_nodes(&self.ir, self.m, &nodes, 6, 8, lib);
        let (groups, _) = find(&self.ir, &cuts, lib);
        let c = cover_groups(&self.ir, self.m, &cuts, lib, 2, &self.outputs, &groups)
            .unwrap_or_else(|d| panic!("{d:#?}"));
        let again = cover_groups(&self.ir, self.m, &cuts, lib, 2, &self.outputs, &groups).unwrap();
        assert_eq!(format!("{c:?}"), format!("{again:?}"), "the cover repeats");
        let mut cells: Vec<String> = c.gates.iter().map(|g| short(libs, g.cell)).collect();
        cells.sort();
        let pins = c
            .gates
            .iter()
            .map(|g| g.inputs.len() as u64 + out_pins(g))
            .sum();
        Got {
            cells,
            pins,
            area: e4(c.area),
        }
    }

    /// The cover today, checked against the specification by simulation.
    fn today(&self) -> Got {
        let libs = libs();
        let lib = match_lib();
        let c = cover_of(&self.ir, self.m, lib);
        let again = cover_of(&self.ir, self.m, lib);
        assert_eq!(format!("{c:?}"), format!("{again:?}"), "the cover repeats");
        let mut memo = BTreeMap::new();
        for (o, want) in self.outputs.iter().zip(&self.spec) {
            let d = c.driver(*o);
            let got = simulate(libs, &c, &self.inputs, &mut memo, d);
            assert_eq!(got, *want, "the cover computes the circuit");
        }
        let mut cells: Vec<String> = c.gates.iter().map(|g| short(libs, g.cell)).collect();
        cells.sort();
        let pins = c
            .gates
            .iter()
            .map(|g| g.inputs.len() as u64 + out_pins(g))
            .sum();
        let area = e4(c.area);
        assert_eq!(
            area,
            c.gates
                .iter()
                .map(|g| e4(libs.master(g.cell).area_um2.unwrap()))
                .sum::<u64>()
        );
        Got { cells, pins, area }
    }
}

// ---- the optimum by search --------------------------------------------------------------------

/// A cell class for the search: a function of `k` inputs up to the order of its inputs.
#[derive(Clone, Debug)]
struct SCell {
    name: String,
    k: usize,
    /// The truth table, `2^k` bits.
    tt: u8,
    /// The weight of the cell for each cost: area (1e-4 um2), cell count, pin count.
    w: [u64; 3],
}

const AREA: usize = 0;
const CELLS: usize = 1;
const PINS: usize = 2;

/// The sky130 cells of one to three inputs, the cheapest of each function for each cost.
fn search_cells(cost: usize) -> Vec<SCell> {
    let libs = libs();
    let lib = match_lib();
    let mut best: BTreeMap<(usize, u8), SCell> = BTreeMap::new();
    for c in lib.comb_cells() {
        let m = libs.master(c);
        let out = m
            .pins
            .iter()
            .find(|p| p.direction == PinDirection::Output)
            .unwrap();
        let Some(Function::TruthTable { vars, bits }) = &out.function else {
            continue;
        };
        let k = vars.len();
        if !(1..=3).contains(&k) {
            continue;
        }
        let tt = (*bits & ((1u64 << (1u64 << k)) - 1)) as u8;
        // One representative for the orders of the inputs (the search tries every order).
        let canon = perms(k)
            .into_iter()
            .map(|p| permute(tt, k, &p))
            .min()
            .unwrap();
        let w = match cost {
            AREA => e4(m.area_um2.unwrap()),
            CELLS => 1,
            _ => k as u64 + 1,
        };
        let cell = SCell {
            name: short(libs, c),
            k,
            tt: canon,
            w: [w, 0, 0],
        };
        best.entry((k, canon))
            .and_modify(|e| {
                if w < e.w[0] {
                    *e = cell.clone();
                }
            })
            .or_insert(cell);
    }
    best.into_values().collect()
}

fn perms(k: usize) -> Vec<Vec<usize>> {
    match k {
        1 => vec![vec![0]],
        2 => vec![vec![0, 1], vec![1, 0]],
        _ => vec![
            vec![0, 1, 2],
            vec![0, 2, 1],
            vec![1, 0, 2],
            vec![1, 2, 0],
            vec![2, 0, 1],
            vec![2, 1, 0],
        ],
    }
}

/// The table of the cell function `tt` with its inputs in the order `p`.
fn permute(tt: u8, k: usize, p: &[usize]) -> u8 {
    let mut out = 0u8;
    for r in 0..1usize << k {
        let mut s = 0usize;
        for (i, &pi) in p.iter().enumerate() {
            s |= (r >> pi & 1) << i;
        }
        out |= (tt >> s & 1) << r;
    }
    out
}

/// The value of the cell function `tt` of `k` inputs when its inputs carry the tables `x`.
fn apply(tt: u8, k: usize, x: &[u8]) -> u8 {
    let mut out = 0u8;
    for r in 0..1usize << k {
        if tt >> r & 1 == 0 {
            continue;
        }
        let mut term = 0xFFu8;
        for (i, xi) in x.iter().enumerate().take(k) {
            term &= if r >> i & 1 == 1 { *xi } else { !*xi };
        }
        out |= term;
    }
    out
}

fn relax(
    cost: &mut [u64; 256],
    how: &mut [Option<(usize, [u8; 3])>; 256],
    c: &SCell,
    ci: usize,
    t: [u8; 3],
    sum: u64,
) {
    let v = apply(c.tt, c.k, &t[..c.k]);
    if sum < cost[v as usize] {
        cost[v as usize] = sum;
        how[v as usize] = Some((ci, t));
    }
}

/// The cost of a target that the search did not reach within its limit.
const UNREACHED: u64 = u64::MAX / 8;

/// The cheapest tree of cells for every target (those of at most `limit`), with the free
/// functions `free` (the inputs and the complements in the chosen subset). Returns the cost
/// and the cell names of each target.
fn tree_search(
    cells: &[SCell],
    free: &[u8],
    targets: &[u8],
    limit: u64,
) -> Vec<(u64, Vec<String>)> {
    const INF: u64 = u64::MAX;
    let mut cost = [INF; 256];
    let mut how: [Option<(usize, [u8; 3])>; 256] = [None; 256];
    let mut done = [false; 256];
    for &f in free {
        cost[f as usize] = 0;
    }
    let mut fin: Vec<u8> = Vec::new();
    while let Some(f) = (0..=255u8)
        .filter(|&f| !done[f as usize] && cost[f as usize] != INF)
        .min_by_key(|&f| (cost[f as usize], f))
    {
        if cost[f as usize] > limit {
            break;
        }
        done[f as usize] = true;
        fin.push(f);
        if targets.iter().all(|t| done[*t as usize]) {
            break;
        }
        for (ci, c) in cells.iter().enumerate() {
            // Tuples of finalised functions in which `f` is the first slot that holds it. The
            // finalised list is in ascending cost, so a loop stops when the sum passes the
            // limit.
            let k = c.k;
            for slot in 0..k {
                let base = cost[f as usize] + c.w[0];
                if base > limit {
                    continue;
                }
                let others: Vec<usize> = (0..k).filter(|s| *s != slot).collect();
                let mut t = [0u8; 3];
                t[slot] = f;
                match others.len() {
                    0 => relax(&mut cost, &mut how, c, ci, t, base),
                    1 => {
                        for &x in &fin {
                            let b1 = base + cost[x as usize];
                            if b1 > limit {
                                break;
                            }
                            if others[0] < slot && x == f {
                                continue;
                            }
                            t[others[0]] = x;
                            relax(&mut cost, &mut how, c, ci, t, b1);
                        }
                    }
                    _ => {
                        for &x in &fin {
                            let b1 = base + cost[x as usize];
                            if b1 > limit {
                                break;
                            }
                            if others[0] < slot && x == f {
                                continue;
                            }
                            t[others[0]] = x;
                            for &y in &fin {
                                let b2 = b1 + cost[y as usize];
                                if b2 > limit {
                                    break;
                                }
                                if others[1] < slot && y == f {
                                    continue;
                                }
                                t[others[1]] = y;
                                relax(&mut cost, &mut how, c, ci, t, b2);
                            }
                        }
                    }
                }
            }
        }
    }
    targets
        .iter()
        .map(|&t| {
            if !done[t as usize] {
                // Dearer than the limit: no use to the caller.
                return (UNREACHED, Vec::new());
            }
            let mut names = Vec::new();
            collect(cells, &how, free, t, &mut names);
            (cost[t as usize], names)
        })
        .collect()
}

fn collect(
    cells: &[SCell],
    how: &[Option<(usize, [u8; 3])>; 256],
    free: &[u8],
    f: u8,
    out: &mut Vec<String>,
) {
    if free.contains(&f) {
        return;
    }
    let (ci, tuple) = how[f as usize].unwrap();
    out.push(cells[ci].name.clone());
    for &t in &tuple[..cells[ci].k] {
        collect(cells, how, free, t, out);
    }
}

/// Every order of `n` outputs.
fn orders(n: usize) -> Vec<Vec<usize>> {
    if n <= 1 {
        return vec![(0..n).collect()];
    }
    let mut out = Vec::new();
    for first in 0..n {
        let rest: Vec<usize> = (0..n).filter(|x| *x != first).collect();
        for mut o in orders(n - 1) {
            let mut v = vec![first];
            v.extend(o.drain(..).map(|i| rest[i]));
            out.push(v);
        }
    }
    out
}

/// The best cover of the outputs `targets` (tables over `n` inputs) as networks of cells of at
/// most three inputs, for one cost: the cost, and the cells (names, sorted).
fn optimum(n: usize, targets: &[u64], cost: usize, limit: u64) -> (u64, Vec<String>) {
    let cells = search_cells(cost);
    let inv = cells
        .iter()
        .find(|c| c.k == 1 && c.tt == 0b01)
        .unwrap()
        .clone();
    let v: Vec<u8> = (0..n).map(|i| var_table(i) as u8).collect();
    let t8: Vec<u8> = targets
        .iter()
        .map(|t| {
            // Repeat the table over the unused inputs.
            let mut x = *t;
            let mut rows = 1u32 << n;
            while rows < 8 {
                x |= x << rows;
                rows *= 2;
            }
            x as u8
        })
        .collect();
    let orders = orders(t8.len());
    // One task per (subset of complements, order of outputs); the minimum is the same at any
    // thread count.
    let results: Vec<(u64, Vec<String>)> =
        craft_kernel::map_range((1usize << n) * orders.len(), |job| {
            let (subset, order) = (job / orders.len(), &orders[job % orders.len()]);
            let mut free: Vec<u8> = v.clone();
            let mut total = 0u64;
            let mut names = Vec::new();
            for (i, vi) in v.iter().enumerate() {
                if subset >> i & 1 == 1 {
                    free.push(!*vi);
                    total += inv.w[0];
                    names.push(inv.name.clone());
                }
            }
            // An output built earlier is a free signal for the later ones, in both phases
            // (the second phase costs its inverter inside the search).
            for &o in order {
                let (c, nm) = tree_search(&cells, &free, &[t8[o]], limit).remove(0);
                total += c;
                names.extend(nm);
                free.push(t8[o]);
            }
            names.sort();
            (total, names)
        });
    let best = results.into_iter().min();
    best.unwrap()
}

/// The three optima of a circuit of at most three inputs: area (1e-4 um2) with its cells, cell
/// count and pin count.
///
/// `bound` is a cost of each kind that some cover reaches (the cover under test): the search
/// need not look above it, and finds nothing at all if the cover is below every network of
/// cells of at most three inputs.
fn optima(c: &Circuit, bound: [u64; 3]) -> (u64, Vec<String>, u64, u64) {
    assert!(c.n <= 3);
    let (area, cells) = optimum(c.n, &c.spec, AREA, bound[AREA]);
    let (cell_count, _) = optimum(c.n, &c.spec, CELLS, bound[CELLS]);
    let (pins, _) = optimum(c.n, &c.spec, PINS, bound[PINS]);
    (area, cells, cell_count, pins)
}

// ---- circuits ---------------------------------------------------------------------------------

fn or(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Lit {
    ir.and(m, a.not(), b.not(), None).unwrap().not()
}

fn and(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Lit {
    ir.and(m, a, b, None).unwrap()
}

fn xor(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Lit {
    let x = and(ir, m, a, b.not());
    let y = and(ir, m, a.not(), b);
    or(ir, m, x, y)
}

fn maj(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit, c: Lit) -> Lit {
    let ab = and(ir, m, a, b);
    let aob = or(ir, m, a, b);
    let t = and(ir, m, c, aob);
    or(ir, m, ab, t)
}

/// `s ? a : b` with inputs `[s, a, b]`.
fn mux2_circuit() -> Circuit {
    Circuit::new(
        3,
        |ir, m, i| {
            let x = and(ir, m, i[0], i[1]);
            let y = and(ir, m, i[0].not(), i[2]);
            vec![or(ir, m, x, y)]
        },
        |v| vec![v[0] & v[1] | !v[0] & v[2]],
    )
}

fn maj3_circuit() -> Circuit {
    Circuit::new(
        3,
        |ir, m, i| vec![maj(ir, m, i[0], i[1], i[2])],
        |v| vec![v[0] & v[1] | v[1] & v[2] | v[0] & v[2]],
    )
}

fn xor3_circuit() -> Circuit {
    Circuit::new(
        3,
        |ir, m, i| {
            let t = xor(ir, m, i[0], i[1]);
            vec![xor(ir, m, t, i[2])]
        },
        |v| vec![v[0] ^ v[1] ^ v[2]],
    )
}

/// `!(a & b | c)`.
fn aoi21_circuit() -> Circuit {
    Circuit::new(
        3,
        |ir, m, i| {
            let ab = and(ir, m, i[0], i[1]);
            vec![or(ir, m, ab, i[2]).not()]
        },
        |v| vec![!(v[0] & v[1] | v[2])],
    )
}

/// An AOI tree of three inputs: `!(!(a & b | c) & b)`, which is `a & b | c | !b`.
fn aoi_tree3_circuit() -> Circuit {
    Circuit::new(
        3,
        |ir, m, i| {
            let ab = and(ir, m, i[0], i[1]);
            let t = or(ir, m, ab, i[2]).not();
            vec![and(ir, m, t, i[1]).not()]
        },
        |v| {
            let t = !(v[0] & v[1] | v[2]);
            vec![!(t & v[1])]
        },
    )
}

/// `(a | b) & c`, inverted: the OAI21 function, with both phases of `a` in use through a
/// second output `!a & c`.
fn oai21_shared_inverter() -> Circuit {
    Circuit::new(
        3,
        |ir, m, i| {
            let o = or(ir, m, i[0], i[1]);
            let x = and(ir, m, o, i[2]).not();
            let y = and(ir, m, i[0].not(), i[2]);
            vec![x, y]
        },
        |v| vec![!((v[0] | v[1]) & v[2]), !v[0] & v[2]],
    )
}

fn half_adder_circuit() -> Circuit {
    Circuit::new(
        2,
        |ir, m, i| vec![xor(ir, m, i[0], i[1]), and(ir, m, i[0], i[1])],
        |v| vec![v[0] ^ v[1], v[0] & v[1]],
    )
}

fn full_adder_circuit() -> Circuit {
    Circuit::new(
        3,
        |ir, m, i| {
            let t = xor(ir, m, i[0], i[1]);
            vec![xor(ir, m, t, i[2]), maj(ir, m, i[0], i[1], i[2])]
        },
        |v| vec![v[0] ^ v[1] ^ v[2], v[0] & v[1] | v[1] & v[2] | v[0] & v[2]],
    )
}

/// `!(a & b | c & d)`, four inputs.
fn aoi22_circuit() -> Circuit {
    Circuit::new(
        4,
        |ir, m, i| {
            let x = and(ir, m, i[0], i[1]);
            let y = and(ir, m, i[2], i[3]);
            vec![or(ir, m, x, y).not()]
        },
        |v| vec![!(v[0] & v[1] | v[2] & v[3])],
    )
}

/// A four-way multiplexer: inputs `[s0, s1, d0, d1, d2, d3]`, output `d[s1 s0]`.
fn mux4_circuit() -> Circuit {
    Circuit::new(
        6,
        |ir, m, i| {
            let (s0, s1) = (i[0], i[1]);
            let lo = {
                let x = and(ir, m, s0, i[3]);
                let y = and(ir, m, s0.not(), i[2]);
                or(ir, m, x, y)
            };
            let hi = {
                let x = and(ir, m, s0, i[5]);
                let y = and(ir, m, s0.not(), i[4]);
                or(ir, m, x, y)
            };
            let x = and(ir, m, s1, hi);
            let y = and(ir, m, s1.not(), lo);
            vec![or(ir, m, x, y)]
        },
        |v| {
            let lo = v[0] & v[3] | !v[0] & v[2];
            let hi = v[0] & v[5] | !v[0] & v[4];
            vec![v[1] & hi | !v[1] & lo]
        },
    )
}

/// `a & b` and its complement: both phases of one node are outputs.
fn both_phases_and2_circuit() -> Circuit {
    Circuit::new(
        2,
        |ir, m, i| {
            let x = and(ir, m, i[0], i[1]);
            vec![x, x.not()]
        },
        |v| vec![v[0] & v[1], !(v[0] & v[1])],
    )
}

/// `a ^ b` and its complement.
fn both_phases_xor2_circuit() -> Circuit {
    Circuit::new(
        2,
        |ir, m, i| {
            let x = xor(ir, m, i[0], i[1]);
            vec![x, x.not()]
        },
        |v| vec![v[0] ^ v[1], !(v[0] ^ v[1])],
    )
}

/// The majority of three and its complement.
fn both_phases_maj3_circuit() -> Circuit {
    Circuit::new(
        3,
        |ir, m, i| {
            let x = maj(ir, m, i[0], i[1], i[2]);
            vec![x, x.not()]
        },
        |v| {
            let x = v[0] & v[1] | v[1] & v[2] | v[0] & v[2];
            vec![x, !x]
        },
    )
}

// ---- the cases --------------------------------------------------------------------------------

/// What the cover returns today.
struct Today {
    cells: &'static [&'static str],
    pins: u64,
    /// Area in 1e-4 um2.
    area: u64,
}

/// The best cover of each cost, found independently of the cover: for at most three inputs the
/// best tree cover of one-output cells (see the header), above that the best known. Each is
/// the best for its own cost alone: no single cover need reach all three.
struct Best {
    /// Area in 1e-4 um2 and the cells of a cover with that area (sorted).
    area: u64,
    area_cells: &'static [&'static str],
    cells: u64,
    pins: u64,
}

/// The best cover with a cell of two outputs, for a case where one exists.
struct Multi {
    cell: &'static str,
    area: u64,
    cells: u64,
    pins: u64,
}

/// The cover today against the pinned values, the search against the best.
fn case(c: &Circuit, today: &Today, best: &Best, multi: Option<&Multi>) {
    let got = c.today();
    let want: Vec<String> = today.cells.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        got,
        Got {
            cells: want,
            pins: today.pins,
            area: today.area
        },
        "the cover today"
    );
    if c.n <= 3 {
        let (area, area_cells, cells, pins) =
            optima(c, [got.area, got.cells.len() as u64, got.pins]);
        let names: Vec<String> = best.area_cells.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(
            (area, area_cells, cells, pins),
            (best.area, names, best.cells, best.pins),
            "the best tree cover of one-output cells by search"
        );
    }
    // The cover cannot go below the best, or below the two-output cell where the case has one.
    // This only catches a better cover that the cover itself finds.
    let (area, cells, pins) = match multi {
        Some(m) => (
            best.area.min(m.area),
            best.cells.min(m.cells),
            best.pins.min(m.pins),
        ),
        None => (best.area, best.cells, best.pins),
    };
    let best = &Best {
        area,
        area_cells: best.area_cells,
        cells,
        pins,
    };
    assert!(
        got.area >= best.area,
        "area {} below the optimum {}",
        got.area,
        best.area
    );
    assert!(
        got.cells.len() as u64 >= best.cells,
        "cells below the optimum"
    );
    assert!(got.pins >= best.pins, "pins below the optimum");
    // With the groups on, a circuit with a two-output cell takes it; any other circuit costs no
    // more than with the groups off.
    let on = c.with_groups();
    match multi {
        Some(m) => assert_eq!(
            (on.cells.clone(), on.pins, on.area),
            (vec![m.cell.to_owned()], m.pins, m.area),
            "the cover with the groups on takes {}",
            m.cell
        ),
        None => assert!(on.area <= got.area, "the groups made the cover larger"),
    }
    if let Some(m) = multi {
        // The cell is in the library with the area and the pins given.
        assert_eq!(area_of(m.cell), m.area, "area of {}", m.cell);
        let l = libs();
        let id = l.cell(&format!("sky130_fd_sc_hd__{}", m.cell)).unwrap();
        let pins = &l.master(id).pins;
        let outs = pins
            .iter()
            .filter(|p| p.direction == PinDirection::Output)
            .count();
        let ins = pins
            .iter()
            .filter(|p| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
            .count();
        assert_eq!(outs, 2, "{} has two outputs", m.cell);
        assert_eq!(
            (m.cells, m.pins),
            (1, (ins + outs) as u64),
            "pins of {}",
            m.cell
        );
    }
}

/// The area of the sky130 cell `name` in 1e-4 um2.
fn area_of(name: &str) -> u64 {
    let l = libs();
    e4(
        l.master(l.cell(&format!("sky130_fd_sc_hd__{name}")).unwrap())
            .area_um2
            .unwrap(),
    )
}

#[test]
fn mux2() {
    // One mux2 cell: 3 inputs and 1 output are the fewest pins, one cell the fewest cells,
    // and the search finds no network of smaller area (the select is needed in both phases,
    // so o21ai and nand2 at 8.76 um2 cannot do it).
    let best = Best {
        area: 112_608,
        area_cells: &["mux2_1"],
        cells: 1,
        pins: 4,
    };
    let today = Today {
        cells: &["mux2_1"],
        pins: 4,
        area: 112_608,
    };
    case(&mux2_circuit(), &today, &best, None);
}

#[test]
fn maj3() {
    let best = Best {
        area: 100_096,
        area_cells: &["maj3_1"],
        cells: 1,
        pins: 4,
    };
    let today = Today {
        cells: &["maj3_1"],
        pins: 4,
        area: 100_096,
    };
    case(&maj3_circuit(), &today, &best, None);
}

#[test]
fn xor3() {
    // The best area is two XOR2 (the xor3 cell is larger); the cover takes two XNOR2 of the
    // same area and pins (the name is pinned on purpose, see the header). One cell (xor3_1)
    // is the fewest cells and pins.
    let best = Best {
        area: 175_168,
        area_cells: &["xor2_1", "xor2_1"],
        cells: 1,
        pins: 4,
    };
    let today = Today {
        cells: &["xnor2_1", "xnor2_1"],
        pins: 6,
        area: 175_168,
    };
    case(&xor3_circuit(), &today, &best, None);
}

#[test]
fn aoi21() {
    let best = Best {
        area: 50_048,
        area_cells: &["a21oi_1"],
        cells: 1,
        pins: 4,
    };
    let today = Today {
        cells: &["a21oi_1"],
        pins: 4,
        area: 50_048,
    };
    case(&aoi21_circuit(), &today, &best, None);
}

#[test]
fn aoi_tree3() {
    // `!(!(a & b | c) & b)`. Today one or3b cell; the best area is nand2 and nor2.
    const BEST_AREA: u64 = 75_072;
    let best = Best {
        area: BEST_AREA,
        area_cells: &["nand2_1", "nor2_1"],
        cells: 1,
        pins: 4,
    };
    let today = Today {
        cells: &["or3b_1"],
        pins: 4,
        area: 87_584,
    };
    case(&aoi_tree3_circuit(), &today, &best, None);
}

#[test]
fn a_complement_used_twice_is_one_inverter_or_a_cell_with_the_inversion() {
    // `!((a | b) & c)` and `!a & c`: the best area is o21ai and nor2b (nor2b takes the
    // inversion of its input itself), two cells and no inverter.
    let best = Best {
        area: 112_608,
        area_cells: &["nor2b_1", "o21ai_0"],
        cells: 2,
        pins: 7,
    };
    let today = Today {
        cells: &["nor2b_1", "o21ai_0"],
        pins: 7,
        area: 112_608,
    };
    case(&oai21_shared_inverter(), &today, &best, None);
}

#[test]
fn half_adder() {
    // Best with one-output cells: the carry is and2 and the sum is built from the carry:
    // `a ^ b` is `!(a & b | !(a | b))`, two nor2 (one reads the carry). Today the cover takes
    // xor2, which costs 1.25 um2 more: it prices each output alone and does not read the
    // carry as a leaf of the sum. Best with two-output cells: one ha_1 (1 cell, 4 pins,
    // 12.51 um2), below all three; the cover takes it with `map.multi_output` on and not with it off.
    const BEST_AREA: u64 = 137_632;
    const MULTI: Multi = Multi {
        cell: "ha_1",
        area: 125_120,
        cells: 1,
        pins: 4,
    };
    let best = Best {
        area: BEST_AREA,
        area_cells: &["and2_0", "nor2_1", "nor2_1"],
        cells: 2,
        pins: 6,
    };
    let today = Today {
        cells: &["and2_0", "xor2_1"],
        pins: 6,
        area: 150_144,
    };
    case(&half_adder_circuit(), &today, &best, Some(&MULTI));
}

#[test]
fn full_adder() {
    // Best with one-output cells, three costs, three different covers. Cells: xor3 and maj3,
    // 2 cells. Pins: the same two cells, 8 pins. Area: maj3, a21oi, nand3 and nor3 (the sum
    // from the carry: `sum = !carry & (a | b | c) | a & b & c`), 2.5 um2 below two xor2 and a
    // maj3. Today the cover prices each output alone and takes maj3 and two xnor2: three
    // cells and 10 pins at 27.53 um2. Best with two-output cells: one fa_1 (1 cell, 5 pins,
    // 20.02 um2), below all three; the cover takes it with `map.multi_output` on and not with it off.
    const MULTI: Multi = Multi {
        cell: "fa_1",
        area: 200_192,
        cells: 1,
        pins: 5,
    };
    const BEST_AREA: u64 = 250_240;
    const BEST_CELLS: u64 = 2;
    const BEST_PINS: u64 = 8;
    let best = Best {
        area: BEST_AREA,
        area_cells: &["a21oi_1", "maj3_1", "nand3_1", "nor3_1"],
        cells: BEST_CELLS,
        pins: BEST_PINS,
    };
    let today = Today {
        cells: &["maj3_1", "xnor2_1", "xnor2_1"],
        pins: 10,
        area: 275_264,
    };
    case(&full_adder_circuit(), &today, &best, Some(&MULTI));
}

#[test]
fn aoi22() {
    // Four inputs, so no search. One a22oi cell reads the four inputs and drives the output:
    // 5 pins is the fewest (four inputs are read by pins, one output is driven) and one cell
    // the fewest. Area, best known: no other cell has the exact function, and a cell of the
    // class that needs inverters costs more (o22ai_1 is smaller but needs four input inverters
    // and an output inverter). A cover of
    // two cells reads the four inputs and one internal signal with at least 5 input pins, so
    // one cell has three inputs or more: it costs at least the smallest such cell plus the
    // smallest cell, checked below; a cover of three or more cells costs at least three times
    // the smallest cell.
    let c = aoi22_circuit();
    // The smallest cell with this exact function, no inverter on an input or the output.
    let exact = match_lib()
        .matches(c.spec[0], 4)
        .into_iter()
        .filter(|m| m.in_neg == 0 && !m.out_neg)
        .map(|m| e4(m.area))
        .min();
    assert_eq!(exact, Some(area_of("a22oi_1")));
    let best = Best {
        area: area_of("a22oi_1"),
        area_cells: &["a22oi_1"],
        cells: 1,
        pins: 5,
    };
    let today = Today {
        cells: &["a22oi_1"],
        pins: 5,
        area: best.area,
    };
    case(&c, &today, &best, None);
    let (mut min_any, mut min_big) = (u64::MAX, u64::MAX);
    for cell in match_lib().comb_cells() {
        let a = e4(match_lib().cell_area(cell).unwrap());
        min_any = min_any.min(a);
        if match_lib().var_pins(cell).unwrap().len() >= 3 {
            min_big = min_big.min(a);
        }
    }
    assert!(
        min_big + min_any >= best.area,
        "two cells: {min_big} + {min_any}"
    );
    assert!(3 * min_any >= best.area, "three cells: {min_any}");
}

#[test]
fn mux4() {
    // Six inputs, so no search. One mux4 cell: 7 pins and one cell are the fewest, as for
    // aoi22. Its area is the best
    // known: one mux4_2 (the smallest mux4) against three mux2_1.
    let best = Best {
        area: area_of("mux4_2"),
        area_cells: &["mux4_2"],
        cells: 1,
        pins: 7,
    };
    let today = Today {
        cells: &["mux4_2"],
        pins: 7,
        area: best.area,
    };
    case(&mux4_circuit(), &today, &best, None);
    assert!(3 * area_of("mux2_1") > best.area);
    // Three and-or-invert cells of two terms tie with the mux4 cell on area (3 x 7.5072 =
    // 22.5216 um2) and need the inverted selects and three cells, so the mux4 cell is the best.
    assert_eq!(3 * area_of("a22oi_1"), best.area);
}

/// The decoded form of a four-way multiplexer: inputs `[k0, k1, k2, k3, x0, x1, x2, x3]`, output
/// `k0 x0 | k1 x1 | k2 x2 | k3 x3`. Eight inputs, so no table is simulated here. With `pairs` the
/// OR is a balanced tree of the pairs `(t0 | t1) | (t2 | t3)`, else a chain `((t0 | t1) | t2) | t3`.
fn decoded_mux4_ir(pairs: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i: Vec<Lit> = (0..8).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let t: Vec<Lit> = (0..4).map(|k| and(&mut ir, m, i[k], i[4 + k])).collect();
    let out = if pairs {
        let lo = or(&mut ir, m, t[0], t[1]);
        let hi = or(&mut ir, m, t[2], t[3]);
        or(&mut ir, m, lo, hi)
    } else {
        let a = or(&mut ir, m, t[0], t[1]);
        let b = or(&mut ir, m, a, t[2]);
        or(&mut ir, m, b, t[3])
    };
    ir.add_output(m, "o", 0, out).unwrap();
    (ir, m)
}

fn cells_of_decoded(pairs: bool) -> (Vec<String>, u64) {
    let (ir, m) = decoded_mux4_ir(pairs);
    let libs = libs();
    let c = cover_of(&ir, m, match_lib());
    let mut cells: Vec<String> = c.gates.iter().map(|g| short(libs, g.cell)).collect();
    cells.sort();
    (cells, e4(c.area))
}

#[test]
fn a_decoded_mux4_costs_less_than_a_mux4() {
    // With the four decoded selects as nodes there is no mux4 cell to match: the cover takes
    // and-or-invert cells. The best known cover is one a222oi_1 for three terms, one nand2_1
    // for the fourth and one nand2_1 to join them: 17.52 um2 against the 22.52 um2 of mux4_2,
    // with the decode of the two select bits (four AND gates) shared by every multiplexer of a
    // memory. Three a22oi_1 trees of mux2 only tie with mux4_2 (3 x 7.5072 = 22.5216), which is
    // why the cover keeps the mux4 cell on a binary select tree and only a decode in the AIG
    // lets it go below.
    let best = area_of("a222oi_1") + 2 * area_of("nand2_1");
    assert!(best < area_of("mux4_2"));
    assert_eq!(3 * area_of("a22oi_1"), area_of("mux4_2"));
    // The chain of ORs has the three-term group in it: the cover finds the best known cover.
    let (cells, area) = cells_of_decoded(false);
    assert_eq!(cells, ["a222oi_1", "nand2_1", "nand2_1"]);
    assert_eq!(area, best);
    // The balanced tree of pairs has no node that holds three terms, and the cover has no
    // choice of another association (the AIG is the one it gets): two covers cost 18.77 um2,
    // 1.25 um2 above the best known, an a221o_1 over an a22o_1 and a nand2_1 over two a22oi_1.
    // Both have two levels, so the tie goes to the one that reads fewer signals at the root,
    // the nand2_1. Still far below the mux4 cell.
    let (cells, area) = cells_of_decoded(true);
    assert_eq!(cells, ["a22oi_1", "a22oi_1", "nand2_1"]);
    assert_eq!(area, area_of("a221o_1") + area_of("a22o_1"));
    assert_eq!(area, 2 * area_of("a22oi_1") + area_of("nand2_1"));
    assert!(area > best && area < area_of("mux4_2"));
}

#[test]
fn both_phases_of_and2() {
    // `and2_0` and `nand2_1` cost 10.01; `nand2_1` and an inverter on it cost 7.51. Two cells,
    // 5 pins (an inverter has 2 pins, two cells of 3 pins each would be 6).
    let best = Best {
        area: 75_072,
        area_cells: &["inv_1", "nand2_1"],
        cells: 2,
        pins: 5,
    };
    let today = Today {
        cells: &["inv_1", "nand2_1"],
        pins: 5,
        area: 75_072,
    };
    case(&both_phases_and2_circuit(), &today, &best, None);
}

#[test]
fn both_phases_of_xor2() {
    let best = Best {
        area: 125_120,
        area_cells: &["inv_1", "xnor2_1"],
        cells: 2,
        pins: 5,
    };
    let today = Today {
        cells: &["inv_1", "xor2_1"],
        pins: 5,
        area: 125_120,
    };
    case(&both_phases_xor2_circuit(), &today, &best, None);
}

#[test]
fn both_phases_of_maj3() {
    let best = Best {
        area: 137_632,
        area_cells: &["inv_1", "maj3_1"],
        cells: 2,
        pins: 6,
    };
    let today = Today {
        cells: &["inv_1", "maj3_1"],
        pins: 6,
        area: 137_632,
    };
    case(&both_phases_maj3_circuit(), &today, &best, None);
}
