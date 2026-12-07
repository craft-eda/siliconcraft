//! The multiplier forms of the isolated bench (`cargo xtask bench arith`): an `n` by `n` product
//! with the `2n` bit result, built alone in a Bit IR module, checked against the integer product
//! and covered for delay by the region cover of the mapper.
//!
//! The forms differ in their rows; the counter tree (Dadda \[@dadda65\]) and the final adder (the
//! adder of the architecture table) are the same for all:
//!
//! - [`MulForm::AndDadda`]: the AND rows of the lowering, that is the unsigned array for unsigned
//!   operands and the Baugh-Wooley rows for signed ones \[@baughwooley73\] (`Lowerer::mul_lits`,
//!   the one `mul` of the flow);
//! - [`MulForm::Booth4`]: radix-4 Booth rows \[@macsorley61\], `ceil((n + 1) / 2)` rows for unsigned
//!   operands (the multiplier is read as `n + 1` bit two's complement) and `ceil(n / 2)` for
//!   signed ones;
//! - [`MulForm::Booth8`]: radix-8 Booth rows, `ceil((n + 1) / 3)` and `ceil(n / 3)` rows, with
//!   the hard multiple `3a` made by one adder. A bench row only: no pass chooses it.
//!
//! Lowering has no choices ([`crate::arch`]); this module is how the bench reaches the forms and
//! nothing in the flow calls it.

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit};
use sc_db::LibSet;
use sc_word::WordIr;

use crate::adders::{WholeModule, latest_arrival, levels_and_fanout, patterns, simulate};
use crate::codes::SYN0434;
use crate::lower::{Lowerer, Matrix, ProductForm};
use crate::matchlib::MatchLib;
use crate::{Fs, MapOpts, RegionRun, cover_region};

/// A multiplier form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MulForm {
    /// AND rows (Baugh-Wooley when signed), Dadda tree, adder of the table.
    AndDadda,
    /// Radix-4 Booth rows, Dadda tree, adder of the table.
    Booth4,
    /// Radix-8 Booth rows, Dadda tree, adder of the table. Bench row only.
    Booth8,
}

impl MulForm {
    /// Every form, in bench order.
    pub const ALL: [MulForm; 3] = [MulForm::AndDadda, MulForm::Booth4, MulForm::Booth8];

    /// The name of the form in the rows.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            MulForm::AndDadda => "and_dadda",
            MulForm::Booth4 => "booth4_dadda",
            MulForm::Booth8 => "booth8_dadda",
        }
    }

    /// The forms that only the bench builds: none of them is a choice of the flow.
    #[must_use]
    pub fn bench_only(self) -> bool {
        self == MulForm::Booth8
    }
}

/// One multiplier built alone in a module `mul` with the inputs `a` and `b` and the outputs `p`.
pub struct MulBuild {
    /// The Bit IR.
    pub ir: BitIr,
    /// The module.
    pub module: BModuleId,
    /// The bits of the first operand.
    pub a: Vec<Lit>,
    /// The bits of the second operand.
    pub b: Vec<Lit>,
    /// The `2n` bits of the product.
    pub outs: Vec<Lit>,
    /// The partial product rows: the multiplier bits for the AND form, the digits for Booth.
    pub rows: usize,
    /// The full adders of the counter tree, with the ones that have a constant input.
    pub full: usize,
    /// The half adders of the counter tree.
    pub half: usize,
    /// The counters of the tree that have a constant 1 input (a full adder with one is an xnor
    /// and an or), counted in `full`.
    pub const_in: usize,
    /// The positions of the final adder (its width less the low bits that make no carry).
    pub positions: usize,
}

/// The operand `x` of `n` bits as `2n` bits: sign or zero extended.
fn extend(x: &[Lit], signed: bool) -> Vec<Lit> {
    let fill = if signed {
        x.last().copied().unwrap_or(Lit::FALSE)
    } else {
        Lit::FALSE
    };
    let mut v = x.to_vec();
    v.resize(2 * x.len(), fill);
    v
}

/// The `width` by `width` multiplier of `form`, signed or unsigned, alone in a module.
///
/// # Errors
/// The errors of the Bit IR builders.
pub fn multiplier_module(
    form: MulForm,
    width: usize,
    signed: bool,
) -> Result<MulBuild, Diagnostic> {
    let word = WordIr::new();
    let libs = LibSet {
        corner: "tt".to_owned(),
        libs: Vec::new(),
    };
    let lib = MatchLib::cellless();
    let mut lw = Lowerer::new(&word, &libs, &lib);
    let module = lw.bit.add_module("mul");
    let bit_no = |idx: usize| u32::try_from(idx).unwrap_or(u32::MAX);
    let mut opa = Vec::with_capacity(width);
    let mut opb = Vec::with_capacity(width);
    for idx in 0..width {
        opa.push(lw.bit.add_input(module, "a", bit_no(idx))?);
    }
    for idx in 0..width {
        opb.push(lw.bit.add_input(module, "b", bit_no(idx))?);
    }
    lw.begin_cells();
    let (outs, rows) = match form {
        MulForm::AndDadda => {
            let (ext_a, ext_b) = (extend(&opa, signed), extend(&opb, signed));
            // The bench states its own flags: both operands are `width` bit sign extensions, or
            // not.
            let form = if signed {
                ProductForm::Signed { n: width, k: width }
            } else {
                ProductForm::Unsigned
            };
            (lw.mul_lits(module, (&ext_a, &ext_b), &form, None)?, width)
        }
        MulForm::Booth4 | MulForm::Booth8 => {
            let radix = if form == MulForm::Booth4 { 2 } else { 3 };
            // An unsigned operand is a two's complement number of one more bit.
            let (mut mcand, mut mplier) = (opa.clone(), opb.clone());
            if !signed {
                mcand.push(Lit::FALSE);
                mplier.push(Lit::FALSE);
            }
            let mut mat = Matrix::new(2 * width);
            let rows = lw.booth_rows(module, &mut mat, (&mcand, &mplier), radix, None)?;
            (lw.sum_matrix(module, mat, None)?, rows)
        }
    };
    let (cells, last) = lw.end_cells();
    for (pos, &out) in outs.iter().enumerate() {
        lw.bit.add_output(module, "p", bit_no(pos), out)?;
    }
    let half = cells.iter().filter(|cell| cell.c == Lit::FALSE).count();
    let const_in = cells.iter().filter(|cell| cell.c == Lit::TRUE).count();
    let positions = last.map_or(0, |two| {
        crate::adders::live_positions(&two.a, &two.b, Lit::FALSE)
    });
    Ok(MulBuild {
        ir: lw.bit,
        module,
        a: opa,
        b: opb,
        outs,
        rows,
        full: cells.len() - half,
        half,
        const_in,
        positions,
    })
}

/// The product of the `n` bit operands `x` and `y` modulo `2^(2n)`, read as two's complement
/// when `signed`: the oracle of the check, plain integer arithmetic.
#[must_use]
pub fn product(x: u128, y: u128, n: usize, signed: bool) -> u128 {
    let wide = |v: u128| -> i128 {
        let v = i128::try_from(v).unwrap_or(0);
        if signed && (v >> (n - 1)) & 1 == 1 {
            v - (1i128 << n)
        } else {
            v
        }
    };
    let mask = if 2 * n >= 128 {
        u128::MAX
    } else {
        (1u128 << (2 * n)) - 1
    };
    wide(x).wrapping_mul(wide(y)).cast_unsigned() & mask
}

/// Every output of `build` against [`product`], on every pattern up to 16 input bits and on 64
/// seeded words above. The number of patterns.
///
/// # Errors
/// `SYN0434` with the operands of the first pattern that differs.
pub fn check_multiplier(build: &MulBuild, signed: bool, seed: u64) -> Result<u64, Diagnostic> {
    let n = build.a.len();
    let inputs: Vec<Lit> = build.a.iter().chain(&build.b).copied().collect();
    let mut checked = 0u64;
    for words in patterns(inputs.len(), seed, 64) {
        let val = simulate(&build.ir, build.module, &inputs, &words);
        let get = |l: Lit| {
            let v = val.get(&l.node().raw()).copied().unwrap_or(0);
            if l.is_compl() { !v } else { v }
        };
        for lane in 0..64 {
            let bit = |w: u64| u128::from((w >> lane) & 1);
            let (mut x, mut y) = (0u128, 0u128);
            for i in 0..n {
                x |= bit(words[i]) << i;
                y |= bit(words[n + i]) << i;
            }
            let z = product(x, y, n, signed);
            for (k, &o) in build.outs.iter().enumerate() {
                if u128::from((get(o) >> lane) & 1) != (z >> k) & 1 {
                    return Err(Diagnostic::new(
                        SYN0434,
                        format!(
                            "the {n} by {n} multiplier is not the product at output {k} for a = {x:#x}, b = {y:#x}"
                        ),
                    ));
                }
            }
        }
        checked += 64;
    }
    Ok(checked)
}

/// One row of the multiplier bench.
#[derive(Clone, Debug, PartialEq)]
pub struct MulRow {
    /// The form.
    pub form: MulForm,
    /// The operand width.
    pub width: usize,
    /// Whether the operands are signed.
    pub signed: bool,
    /// The partial product rows ([`MulBuild::rows`]).
    pub rows: usize,
    /// The full and half adders of the counter tree.
    pub full: usize,
    /// The half adders of the counter tree.
    pub half: usize,
    /// The counters with a constant 1 input, counted in `full`.
    pub const_in: usize,
    /// The positions of the final adder.
    pub positions: usize,
    /// The latest output arrival of the delay cover, in fs.
    pub delay_fs: Fs,
    /// The area of the cover's cells in um2.
    pub area_um2: f64,
    /// The cells of the cover.
    pub cells: usize,
    /// The AIG levels from inputs at 0 (an XOR two).
    pub aig_levels: u32,
    /// The largest number of readers of a gate.
    pub fanout_max: u32,
    /// The patterns checked.
    pub patterns: u64,
}

/// The bench row of `form` at `width`: built, checked against the integer product and covered
/// for delay with every input at 0.
///
/// # Errors
/// `SYN0434` for a form that is not the product, and the errors of the build and the cover.
pub fn multiplier_row(
    lib: &MatchLib,
    opts: &MapOpts,
    run: &RegionRun<'_>,
    (form, width, signed): (MulForm, usize, bool),
    seed: u64,
) -> Result<MulRow, Diagnostic> {
    let build = multiplier_module(form, width, signed)?;
    let patterns = check_multiplier(&build, signed, seed)?;
    let inputs: Vec<Lit> = build.a.iter().chain(&build.b).copied().collect();
    let arrivals: Vec<(Lit, Fs)> = inputs.iter().map(|&l| (l, 0)).collect();
    let whole = WholeModule::new(&build.ir, build.module, &arrivals, &inputs, &build.outs);
    let cover = cover_region(
        &build.ir,
        build.module,
        &whole.nets,
        &whole.region,
        &whole.outs,
        &whole.times,
        lib,
        opts,
        run,
    )?;
    let (aig_levels, fanout_max) = levels_and_fanout(&build.ir, build.module, &build.outs);
    Ok(MulRow {
        form,
        width,
        signed,
        rows: build.rows,
        full: build.full,
        half: build.half,
        const_in: build.const_in,
        positions: build.positions,
        delay_fs: latest_arrival(&cover),
        area_um2: cover.area,
        cells: cover.gates.len(),
        aig_levels,
        fanout_max,
        patterns,
    })
}

mod booth;

#[cfg(test)]
mod tests;
