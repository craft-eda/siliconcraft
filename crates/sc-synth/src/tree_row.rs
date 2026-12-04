//! The row of the isolated bench of a counter tree: a matrix of partial products and addend bits
//! reduced to two rows by one of the trees, alone in a Bit IR module, checked against the integer
//! sum of its terms, covered for delay by the region cover of the mapper with the inputs at
//! their arrival times, and its counters, levels, delay and area recorded
//! (`cargo xtask bench arith --trees`).
//!
//! The trees are the Dadda tree of the table (built by the lowering's builder, which has no
//! arrival times), the tree of [`crate::tdm`] planned from the arrival times and the delays of
//! the counters of the library, and, as a bench row only, a Wallace tree with its columns
//! ordered by arrival. The two output rows are the outputs of the module (no final adder: the
//! tree alone).
//!
//! The cases are the `n` by `n` array of partial products (all bits ready together), a sum of
//! `m` rows of `w` bits with one row late, and the array plus one late addend row (the sum
//! region of a multiply-accumulate).

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_core::id::ModuleId;
use sc_db::LibSet;
use sc_word::WordIr;

use crate::adders::{BitSink, levels_and_fanout, patterns, simulate};
use crate::codes::SYN0434;
use crate::lower::Lowerer;
use crate::lower::prove::CellLog;
use crate::matchlib::MatchLib;
use crate::prefix::GateSink;
use crate::tdm::{self, CounterModel, TdmFault};
use crate::timing::ModuleNets;
use crate::{Fs, MapOpts, ModuleTimes, Region, RegionRun, cover_region};

/// The tree of a row.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TreeKind {
    /// The Dadda tree of the architecture table.
    Dadda,
    /// The tree of [`crate::tdm`] planned from the arrival times.
    Arrival,
    /// A Wallace tree with its columns ordered by arrival (a bench row only).
    Wallace,
}

impl TreeKind {
    /// Every kind, the canonical one first.
    pub const ALL: [TreeKind; 3] = [TreeKind::Dadda, TreeKind::Arrival, TreeKind::Wallace];

    /// The name of the row.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            TreeKind::Dadda => "dadda",
            TreeKind::Arrival => "arrival",
            TreeKind::Wallace => "wallace",
        }
    }
}

/// One term of a column: an input bit, or the AND of two input bits (a partial product).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Term {
    /// Input bit `i`.
    Bit(usize),
    /// The AND of input bits `i` and `j`.
    And(usize, usize),
}

/// A matrix to reduce: its terms by column and the inputs that arrive late.
#[derive(Clone, Debug)]
pub struct Case {
    /// The name of the case, for the table.
    pub name: String,
    /// The number of input bits.
    pub inputs: usize,
    /// The terms of each column.
    pub cols: Vec<Vec<Term>>,
    /// The inputs that arrive late and when (fs); every other input arrives at 0.
    pub late: Vec<(usize, Fs)>,
}

impl Case {
    /// The `n` by `n` array of partial products, `2 n` columns (the top one holds the carries).
    #[must_use]
    pub fn array(n: usize) -> Case {
        let mut cols = vec![Vec::new(); 2 * n];
        for i in 0..n {
            for j in 0..n {
                cols[i + j].push(Term::And(i, n + j));
            }
        }
        Case {
            name: format!("array{n}"),
            inputs: 2 * n,
            cols,
            late: Vec::new(),
        }
    }

    /// `rows` rows of `width` bits at one offset (an add chain) with the first row ready at
    /// `late` and the others at 0, with columns above for the carries.
    #[must_use]
    pub fn rows(rows: usize, width: usize, late: Fs) -> Case {
        let extra = rows.next_power_of_two().ilog2() as usize + 1;
        let mut cols = vec![Vec::new(); width + extra];
        for r in 0..rows {
            for (c, col) in cols.iter_mut().enumerate().take(width) {
                col.push(Term::Bit(r * width + c));
            }
        }
        Case {
            name: format!("rows{rows}x{width}"),
            inputs: rows * width,
            cols,
            late: (0..width).map(|c| (c, late)).collect(),
        }
    }

    /// The `n` by `n` array plus one addend row of `2 n` bits that is ready at `late`: the sum
    /// region of a multiply-accumulate with a late accumulator.
    #[must_use]
    pub fn product_plus(n: usize, late: Fs) -> Case {
        let mut case = Case::array(n);
        case.cols.push(Vec::new());
        for c in 0..2 * n {
            case.cols[c].push(Term::Bit(2 * n + c));
        }
        case.inputs = 4 * n;
        case.name = format!("mac{n}");
        case.late = (0..2 * n).map(|c| (2 * n + c, late)).collect();
        case
    }

    /// When input `i` arrives, in fs.
    fn arrival_of_input(&self, i: usize) -> Fs {
        self.late.iter().find(|l| l.0 == i).map_or(0, |l| l.1)
    }

    /// When a term is ready, in fs (the AND of a partial product is the same for all terms and
    /// left out).
    fn arrival(&self, t: Term) -> u64 {
        let fs = match t {
            Term::Bit(i) => self.arrival_of_input(i),
            Term::And(i, j) => self.arrival_of_input(i).max(self.arrival_of_input(j)),
        };
        u64::try_from(fs).unwrap_or(0)
    }

    /// The value of the sum of the terms for the values `bits` of the inputs, modulo `2^cols`.
    fn expected(&self, bits: &[bool]) -> u128 {
        let mut total = 0u128;
        for (c, col) in self.cols.iter().enumerate() {
            for t in col {
                let v = match *t {
                    Term::Bit(i) => bits[i],
                    Term::And(i, j) => bits[i] && bits[j],
                };
                total = total.wrapping_add(u128::from(v) << c);
            }
        }
        total
    }
}

/// One row of the bench.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeRow {
    /// The tree.
    pub kind: TreeKind,
    /// The case.
    pub case: String,
    /// The full adders.
    pub full: usize,
    /// The half adders.
    pub half: usize,
    /// The counter levels from an input to the latest output.
    pub counter_levels: u32,
    /// The AIG levels of the module (an XOR is two).
    pub aig_levels: u32,
    /// The largest number of readers of a gate.
    pub fanout_max: u32,
    /// The latest output of the tree in the delays of the counters of the library, in fs,
    /// inputs at their arrival.
    pub model_fs: Fs,
    /// The latest output arrival of the delay cover, in fs (the late inputs at their arrival).
    pub delay_fs: Fs,
    /// The area of the cover's cells in um2.
    pub area_um2: f64,
    /// The cells of the cover.
    pub cells: usize,
    /// The patterns it was checked on, all equal to the sum of the terms.
    pub patterns: u64,
}

/// A built tree: the module, its inputs and the two output rows, and what the tree is made of.
pub struct Built {
    /// The Bit IR.
    pub ir: BitIr,
    /// The module `tree`.
    pub module: BModuleId,
    /// The input literals, by input number.
    pub inputs: Vec<Lit>,
    /// The two output rows, `cols` bits each, row 0 first.
    pub outs: Vec<Lit>,
    /// The full adders, the half adders and the counter levels.
    pub shape: (usize, usize, u32),
    /// The time of the latest output in the delays of the model, in fs.
    pub model_fs: u64,
}

/// The counter levels of the logged cells: every cell is one level above its latest input.
fn counter_depth(cells: &[CellLog]) -> u32 {
    let mut level: BTreeMap<u32, u32> = BTreeMap::new();
    let mut deepest = 0;
    for cell in cells {
        let above = [cell.a, cell.b, cell.c]
            .iter()
            .map(|s| level.get(&s.node().raw()).copied().unwrap_or(0))
            .max()
            .unwrap_or(0);
        level.insert(cell.sum.node().raw(), above + 1);
        level.insert(cell.carry.node().raw(), above + 1);
        deepest = deepest.max(above + 1);
    }
    deepest
}

/// The time of the latest output of logged Dadda cells in the delays of `model`, with the
/// partial products at the times `at` (by node) and every other input at 0. The wiring of each
/// cell to its pins is the best one, as the mapper binds the pins of the cell.
fn dadda_finish(cells: &[CellLog], model: &CounterModel, mut at: BTreeMap<u32, u64>) -> u64 {
    let mut last = 0;
    for cell in cells {
        let t = |l: Lit| at.get(&l.node().raw()).copied().unwrap_or(0);
        let (s, c) = if cell.c == Lit::FALSE {
            model.ha_wiring([t(cell.a), t(cell.b)]).1
        } else {
            model.fa_wiring([t(cell.a), t(cell.b), t(cell.c)]).1
        };
        at.insert(cell.sum.node().raw(), s);
        at.insert(cell.carry.node().raw(), c);
        last = last.max(s).max(c);
    }
    last
}

/// The module of `case` reduced by `kind`, with the counter delays of `model` and the wiring of
/// `fault` (the fault applies to the arrival tree only).
///
/// # Errors
/// The errors of the Bit IR builders.
pub fn build(
    kind: TreeKind,
    case: &Case,
    model: &CounterModel,
    fault: TdmFault,
) -> Result<Built, Diagnostic> {
    match kind {
        TreeKind::Dadda => build_dadda(case, model),
        TreeKind::Arrival | TreeKind::Wallace => build_planned(kind, case, model, fault),
    }
}

fn input_bits(ir: &mut BitIr, module: BModuleId, case: &Case) -> Result<Vec<Lit>, Diagnostic> {
    (0..case.inputs)
        .map(|i| ir.add_input(module, "x", u32::try_from(i).unwrap_or(u32::MAX)))
        .collect()
}

fn add_outputs(
    ir: &mut BitIr,
    module: BModuleId,
    rows: &[Vec<Lit>],
) -> Result<Vec<Lit>, Diagnostic> {
    let mut outs = Vec::new();
    for (name, row) in [("r0", 0usize), ("r1", 1)] {
        for (col, bits) in rows.iter().enumerate() {
            let out = bits.get(row).copied().unwrap_or(Lit::FALSE);
            ir.add_output(module, name, u32::try_from(col).unwrap_or(u32::MAX), out)?;
            outs.push(out);
        }
    }
    Ok(outs)
}

fn build_dadda(case: &Case, model: &CounterModel) -> Result<Built, Diagnostic> {
    let word = WordIr::new();
    let empty = LibSet {
        corner: "tt".to_owned(),
        libs: Vec::new(),
    };
    let cellless = MatchLib::cellless();
    let mut lw = Lowerer::new(&word, &empty, &cellless);
    let module = lw.bit.add_module("tree");
    let inputs = input_bits(&mut lw.bit, module, case)?;
    let mut cols: Vec<Vec<Lit>> = Vec::with_capacity(case.cols.len());
    let mut at: BTreeMap<u32, u64> = BTreeMap::new();
    for col in &case.cols {
        let mut made = Vec::with_capacity(col.len());
        for t in col {
            let lit = match *t {
                Term::Bit(i) => inputs[i],
                Term::And(i, j) => lw.and(module, inputs[i], inputs[j], None)?,
            };
            at.insert(lit.node().raw(), case.arrival(*t));
            made.push(lit);
        }
        cols.push(made);
    }
    lw.begin_cells();
    let rows = lw.reduce_columns(module, cols, None)?;
    let (cells, _) = lw.end_cells();
    let half = cells.iter().filter(|cell| cell.c == Lit::FALSE).count();
    let shape = (cells.len() - half, half, counter_depth(&cells));
    let model_fs = dadda_finish(&cells, model, at);
    let mut ir = std::mem::replace(&mut lw.bit, BitIr::new());
    let outs = add_outputs(&mut ir, module, &rows)?;
    Ok(Built {
        ir,
        module,
        inputs,
        outs,
        shape,
        model_fs,
    })
}

fn build_planned(
    kind: TreeKind,
    case: &Case,
    model: &CounterModel,
    fault: TdmFault,
) -> Result<Built, Diagnostic> {
    let mut ir = BitIr::new();
    let module = ir.add_module("tree");
    let inputs = input_bits(&mut ir, module, case)?;
    let arrivals: Vec<Vec<u64>> = case
        .cols
        .iter()
        .map(|col| col.iter().map(|t| case.arrival(*t)).collect())
        .collect();
    let plan = if kind == TreeKind::Wallace {
        tdm::wallace(&arrivals, model)
    } else {
        tdm::plan(&arrivals, model, fault)
    };
    let mut sink = BitSink::new(&mut ir, module, None);
    let mut flat: Vec<Lit> = Vec::new();
    for col in &case.cols {
        for t in col {
            flat.push(match *t {
                Term::Bit(i) => inputs[i],
                Term::And(i, j) => sink.and(inputs[i], inputs[j])?,
            });
        }
    }
    let lits = tdm::apply(&plan, &flat, |half, ins, out| {
        tdm::gate_counter(&mut sink, half, ins, out)
    })
    .map_err(|e| match e {
        tdm::ApplyError::Make(d) => d,
        other => Diagnostic::new(
            SYN0434,
            format!(
                "the tree of {} cannot be built from its plan: {other:?}",
                case.name
            ),
        ),
    })?;
    let rows: Vec<Vec<Lit>> = plan
        .cols
        .iter()
        .map(|c| c.iter().map(|s| lits[*s as usize]).collect())
        .collect();
    let outs = add_outputs(&mut ir, module, &rows)?;
    let (full, half) = plan.counts();
    Ok(Built {
        ir,
        module,
        inputs,
        outs,
        shape: (full, half, plan.levels()),
        model_fs: plan.finish(),
    })
}

/// Checks the two rows of `built` against the sum of the terms of `case`: every pattern up to 16
/// input bits, seeded patterns above. The number of patterns.
///
/// # Errors
/// `SYN0434` for a tree whose rows do not add up to the sum, with the lowest bit that differs and
/// the pattern.
pub fn check(built: &Built, case: &Case, kind: TreeKind, seed: u64) -> Result<u64, Diagnostic> {
    let cols = case.cols.len();
    let mask = if cols >= 128 {
        u128::MAX
    } else {
        (1u128 << cols) - 1
    };
    let mut checked = 0u64;
    for words in patterns(case.inputs, seed, 64) {
        let val = simulate(&built.ir, built.module, &built.inputs, &words);
        let get = |lit: Lit| {
            let word = val.get(&lit.node().raw()).copied().unwrap_or(0);
            if lit.is_compl() { !word } else { word }
        };
        for lane in 0..64 {
            let bits: Vec<bool> = words.iter().map(|w| (w >> lane) & 1 == 1).collect();
            let mut sum = 0u128;
            for (at, out) in built.outs.iter().enumerate() {
                sum = sum.wrapping_add(u128::from((get(*out) >> lane) & 1 == 1) << (at % cols));
            }
            let diff = (sum ^ case.expected(&bits)) & mask;
            if diff != 0 {
                return Err(Diagnostic::new(
                    SYN0434,
                    format!(
                        "the {} tree of {} does not add up to the sum of its terms at bit {} for the inputs {bits:?}",
                        kind.name(),
                        case.name,
                        diff.trailing_zeros()
                    ),
                ));
            }
        }
        checked += 64;
    }
    Ok(checked)
}

/// The row of `kind` for `case`: built alone, checked and covered for delay with the late inputs
/// at their arrival.
///
/// # Errors
/// `SYN0434` for a tree whose rows do not add up to the sum, and the errors of the build and the
/// cover.
pub fn tree_row(
    (lib, opts, run): (&MatchLib, &MapOpts, &RegionRun<'_>),
    model: &CounterModel,
    kind: TreeKind,
    case: &Case,
    seed: u64,
) -> Result<TreeRow, Diagnostic> {
    let built = build(kind, case, model, TdmFault::None)?;
    let checked = check(&built, case, kind, seed)?;
    let Built {
        ir,
        module,
        inputs,
        outs,
        shape: (full, half, counter_levels),
        model_fs,
    } = built;
    let mut leaves: Vec<(Lit, Fs)> = inputs
        .iter()
        .enumerate()
        .map(|(i, lit)| (*lit, case.arrival_of_input(i)))
        .collect();
    leaves.sort_by_key(|l| l.0.raw());
    let times = ModuleTimes {
        inputs: leaves.clone(),
        ..ModuleTimes::default()
    };
    // An output that is an input or a constant is a wire: the cover has no cell for it, and
    // its time is the arrival of the input.
    let mut wired: Fs = 0;
    let mut sorted: Vec<Lit> = Vec::new();
    for out in &outs {
        match ir.node_kind(out.node()) {
            NodeKind::Input => {
                let at = leaves.iter().find(|l| l.0.node() == out.node());
                wired = wired.max(at.map_or(0, |l| l.1));
            }
            NodeKind::Const0 => {}
            _ => sorted.push(*out),
        }
    }
    sorted.sort_by_key(|lit| lit.raw());
    sorted.dedup();
    let gates: Vec<NodeId> = ir
        .nodes_of(module)
        .into_iter()
        .filter(|&gate| matches!(ir.node_kind(gate), NodeKind::And | NodeKind::Xor))
        .collect();
    let region = Region {
        gates: Vec::new(),
        nodes: gates,
        leaves: leaves.iter().map(|l| l.0).collect(),
    };
    let nets = ModuleNets {
        bit: module,
        module: ModuleId::new(0),
        nets: Vec::new(),
        gates: Vec::new(),
    };
    let cover = cover_region(&ir, module, &nets, &region, &sorted, &times, lib, opts, run)?;
    let delay_fs = cover
        .timing
        .as_ref()
        .and_then(|t| t.arrival.iter().map(|e| e.1).max())
        .unwrap_or(0)
        .max(wired);
    let (aig_levels, fanout_max) = levels_and_fanout(&ir, module, &outs);
    Ok(TreeRow {
        kind,
        case: case.name.clone(),
        full,
        half,
        counter_levels,
        aig_levels,
        fanout_max,
        model_fs: Fs::try_from(model_fs).unwrap_or(Fs::MAX),
        delay_fs,
        area_um2: cover.area,
        cells: cover.gates.len(),
        patterns: checked,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn built(kind: TreeKind, case: &Case) -> Built {
        build(kind, case, &CounterModel::gates(), TdmFault::None).unwrap()
    }

    /// The function is exhaustive up to 16 input bits against the integer sum of the terms, for
    /// every tree, an array, an add chain with a late row and a product plus a late addend.
    /// Mutation: sum and carry swapped in `tdm::apply` fail every case.
    #[test]
    fn every_tree_adds_every_pattern_up_to_16_bits() {
        let cases = [
            Case::array(4),
            Case::array(8),
            Case::rows(4, 4, 6_000),
            Case::rows(5, 3, 0),
            Case::product_plus(4, 9_000),
        ];
        for case in &cases {
            assert!(case.inputs <= 16, "{}", case.name);
            for kind in TreeKind::ALL {
                let b = built(kind, case);
                let n = check(&b, case, kind, 1).unwrap();
                assert_eq!(
                    n,
                    (1u64 << case.inputs).max(64),
                    "{} {}",
                    kind.name(),
                    case.name
                );
            }
        }
    }

    /// The check can fail: a tree with one output complemented is refused, with the lowest bit
    /// that differs and the code of a candidate that is not its function.
    #[test]
    fn a_wrong_output_is_refused() {
        let case = Case::array(4);
        for kind in TreeKind::ALL {
            let mut b = built(kind, &case);
            b.outs[3] = b.outs[3].not();
            let e = check(&b, &case, kind, 1).unwrap_err();
            assert_eq!(e.code(), SYN0434, "{}", kind.name());
            assert!(e.message.contains("at bit 3"), "{}", e.message);
            assert!(e.message.contains(&case.name), "{}", e.message);
        }
    }

    /// The counts are the Dadda counts for every width: `n^2 - 4n + 3` full adders and `n - 1`
    /// half adders on the `n` by `n` array, and the same as the tree of the table. Mutation: a
    /// counter dropped or added in `tdm::plan` (the parity half adder left out) fails every
    /// width.
    #[test]
    fn the_counts_are_the_dadda_counts_for_every_width() {
        for n in 3..=64usize {
            let case = Case::array(n);
            let dadda = built(TreeKind::Dadda, &case).shape;
            let tdm = built(TreeKind::Arrival, &case).shape;
            assert_eq!(tdm.0, n * n + 3 - 4 * n, "full adders, n = {n}");
            assert_eq!(tdm.1, n - 1, "half adders, n = {n}");
            assert_eq!((tdm.0, tdm.1), (dadda.0, dadda.1), "n = {n}");
        }
    }

    /// On sums that are no square array (rows of equal width at one offset, with room above for
    /// the carries) the full adders are Dadda's and the half adders are at most Dadda's: a Dadda
    /// stage takes half adders wherever it saves a full adder in a later stage, the arrival tree
    /// takes one in a column of the odd parity. Narrow sums and ragged heights are not alike:
    /// the carries leave the matrix there.
    #[test]
    fn on_add_chains_the_full_adders_are_dadda_s_and_the_half_adders_fewer() {
        for rows in 3..=9usize {
            for w in [5usize, 8, 16, 33] {
                let case = Case::rows(rows, w, 0);
                let dadda = built(TreeKind::Dadda, &case).shape;
                let tdm = built(TreeKind::Arrival, &case).shape;
                assert_eq!(tdm.0, dadda.0, "{rows} rows of {w} bits");
                assert!(tdm.1 <= dadda.1, "{rows} rows of {w} bits");
            }
        }
    }

    /// With equal arrivals the tree is no slower than Dadda in the delays of the counters, on
    /// the array of every width and on add chains. In counter levels it is deeper on some widths
    /// (the method minimises the delay, not the level count). Mutation: the wiring by index
    /// (`TdmFault::ByIndex`) is slower on some width and fails it
    /// (`the_wiring_by_index_is_slower_than_dadda_somewhere`).
    #[test]
    fn with_equal_arrivals_the_tree_is_no_slower_than_dadda() {
        for n in 3..=64usize {
            let case = Case::array(n);
            let dadda = built(TreeKind::Dadda, &case).model_fs;
            let tdm = built(TreeKind::Arrival, &case).model_fs;
            assert!(tdm <= dadda, "n = {n}: {tdm} against {dadda}");
        }
        for rows in 3..=20usize {
            let case = Case::rows(rows, 12, 0);
            let dadda = built(TreeKind::Dadda, &case).model_fs;
            let tdm = built(TreeKind::Arrival, &case).model_fs;
            assert!(tdm <= dadda, "{rows} rows: {tdm} against {dadda}");
        }
    }

    #[test]
    fn the_wiring_by_index_is_slower_than_dadda_somewhere() {
        let model = CounterModel::gates();
        let slower = (3..=64usize).any(|n| {
            let case = Case::array(n);
            let dadda = built(TreeKind::Dadda, &case).model_fs;
            let index = build(TreeKind::Arrival, &case, &model, TdmFault::ByIndex).unwrap();
            index.model_fs > dadda
        });
        assert!(slower);
    }

    /// A late operand enters the last stage: with one row late by 1 to 4 counter delays the tree
    /// is ready earlier than the Dadda tree and than the tree wired by index, and the late row
    /// meets no counter before the last ones (its bits are on the fast pins).
    #[test]
    fn a_late_operand_enters_the_last_stage() {
        let model = CounterModel::gates();
        let step = model.fa[0][0];
        for width in [16usize, 32] {
            for k in 1..=4u64 {
                let case = Case::rows(8, width, Fs::try_from(k * step).unwrap());
                let dadda = built(TreeKind::Dadda, &case).model_fs;
                let tdm = built(TreeKind::Arrival, &case).model_fs;
                let index = build(TreeKind::Arrival, &case, &model, TdmFault::ByIndex)
                    .unwrap()
                    .model_fs;
                assert!(tdm <= dadda, "w {width} k {k}: {tdm} against Dadda {dadda}");
                assert!(
                    tdm < index,
                    "w {width} k {k}: {tdm} against by index {index}"
                );
                // One counter delay late costs Dadda nothing (its slack hides it); more does.
                if k >= 2 {
                    assert!(tdm < dadda, "w {width} k {k}: {tdm} against Dadda {dadda}");
                }
            }
        }
        // The late row costs one counter delay in the tree whatever its lateness (up to the
        // depth of the rest): the finish is the late arrival through the fast pins.
        let case = Case::rows(8, 16, Fs::try_from(step).unwrap());
        let model_fs = built(TreeKind::Arrival, &case).model_fs;
        let flat = built(TreeKind::Arrival, &Case::rows(8, 16, 0)).model_fs;
        assert!(model_fs <= flat + step, "{model_fs} against {flat}");
    }

    /// The same plan builds the same gates every time. This is a smoke test and no evidence of
    /// thread-count independence: the plan and its gates are built serially, so the thread count
    /// cannot reach them. The test holds only the order of the gates still.
    #[test]
    fn the_tree_is_the_same_at_1_and_8_threads() {
        let case = Case::product_plus(16, 20_000);
        let fingerprint = |threads: usize| {
            sc_kernel::run_at(threads, || {
                let b = built(TreeKind::Arrival, &case);
                b.ir.nodes_of(b.module)
                    .into_iter()
                    .map(|n| format!("{:?} {:?}", b.ir.node_kind(n), b.ir.fanins(n)))
                    .collect::<Vec<_>>()
            })
            .unwrap()
        };
        let one = fingerprint(1);
        assert!(one.len() > 100);
        assert_eq!(fingerprint(8), one);
    }

    /// A Wallace tree reduces to two rows with no fewer full adders than the Dadda tree (which
    /// takes the fewest).
    #[test]
    fn the_wallace_tree_has_no_fewer_full_adders_than_dadda() {
        let case = Case::array(8);
        let wallace = built(TreeKind::Wallace, &case).shape;
        let dadda = built(TreeKind::Dadda, &case).shape;
        assert!(wallace.0 >= dadda.0, "{} against {}", wallace.0, dadda.0);
    }
}
