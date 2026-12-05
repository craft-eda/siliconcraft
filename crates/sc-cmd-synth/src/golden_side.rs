//! The golden side as `synth.check` will have it, for the pass that must ask the base of its
//! relations there (the stage `dce` with `synth.scorr`). It only reads the frozen Word
//! IR.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_check::CheckKnobs;
use sc_kernel::Ctx;
use sc_sat::SatKnobs;
use sc_synth::TreeCounts;
use sc_synth::codes::{SYN0110, SYN1116};
use sc_synth::lower::prove::TreeProof;
use sc_synth::{
    ClockGateKnobs, DatapathKnobs, DontUse, GoldBase, GoldMode, HierKnobs, HoldInputs, LowerOpts,
    MatchLib, golden_bit,
};
use sc_word::{WORD_GOLDEN, WordIr};

/// The frozen Word IR lowered with the constants of the instances propagated and, under
/// `hier.mode = flat`, every instance copied into one module, with the models of its flops for
/// the base of the register correspondence (`GoldBase`).
///
/// # Errors
/// `SYN1116` without a frozen Word IR, `SYN0110` without a library set, the first error of the
/// lowering, the propagation and the inline.
pub(super) fn golden_side(ctx: &mut Ctx, inputs: &HoldInputs) -> Result<GoldenSide, Diagnostic> {
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let Some(golden) = design.ext::<WordIr>(&WORD_GOLDEN) else {
        return Err(Diagnostic::new(
            SYN1116,
            "the design holds no frozen Word IR: run `elaborate` first",
        ));
    };
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            SYN0110,
            "the design holds no library set: run `lib.load` first",
        ));
    };
    let first = |mut d: Vec<Diagnostic>| {
        d.drain(..)
            .next()
            .unwrap_or_else(|| Diagnostic::new(SYN0110, "the golden side cannot be made"))
    };
    let dont_use = DontUse::from_knobs(&ctx.env.knobs).map_err(first)?;
    let lib = MatchLib::new(libs, &dont_use).map_err(first)?;
    let datapath = DatapathKnobs::from_values(&ctx.env.knobs)?;
    let mode = match HierKnobs::from_values(&ctx.env.knobs)?.mode.as_str() {
        "flat" => GoldMode::Flat,
        _ => GoldMode::Shared,
    };
    // The lowering of the stage `lower`, so the hold facts and the relations are asked of the same circuit.
    let gating = ClockGateKnobs::from_values(&ctx.env.knobs)?.enable;
    let proof = TreeProof::from_knobs(
        &SatKnobs::from_values(&ctx.env.knobs)?,
        &CheckKnobs::from_values(&ctx.env.knobs)?,
    );
    let mut lower = LowerOpts::for_golden(datapath, gating, &lib, proof);
    lower.csa_trees = crate::check::csa_on(ctx)?;
    let g = golden_bit(
        golden,
        design,
        (libs, &lib),
        &lower,
        (mode, sc_synth::golden_word::Undef::Fill),
        &ctx.env.job,
        None,
    )
    .map_err(first)?;
    Ok(GoldenSide {
        base: Arc::new(GoldBase::new(g.bit, inputs, &g.kept, g.occurrences)?),
        trees: g.trees,
        notes: g.notes,
    })
}

/// The golden side with the counter trees of its lowering: how they were proved, and the notes of
/// the proofs (`SYN0132`), which the caller reports.
pub(super) struct GoldenSide {
    pub(super) base: Arc<GoldBase>,
    pub(super) trees: TreeCounts,
    pub(super) notes: Vec<Diagnostic>,
}
