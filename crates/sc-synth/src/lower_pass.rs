//! `lower`: the Word IR lowered to the Bit IR, as a pass that changes the IR.
//!
//! [`Lower`] is a [`sc_pass::Transition`] from a [`WordSubject`] to a [`BitSubject`]. It runs
//! [`lower_live`] and nothing else: the runner verifies the Word IR, runs the pass, verifies the
//! Bit IR, charges the job and checks the result through [`LowerRefinement`], which compares
//! every lowered module with its Word IR module by the reference evaluator on
//! `check.sim_words` words of 64 random patterns. What follows the lowering in the `synthesize`
//! stage of the same name (the merge of equal modules, the constants across module boundaries,
//! the copy of the instances and the commit) edits the design and is the body of the stage, not
//! of the pass.
//!
//! The datapath regions of the adders are numbered from [`Lower::arith_base`]; the Bit IR the
//! pass hands over has the region table extended by them. The regions and their addends are in
//! [`Lower::rest`], for the commit of the stage.
//!
//! Cost: the lowering runs per module in parallel inside [`lower_live`]; the check is per module
//! in order of the modules of the Word IR. The pass holds the lowered Bit IR twice (the result
//! and the evidence of the check) until the runner returns; the tables are shared.

use std::sync::{Arc, Mutex};

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_check::CheckKnobs;
use sc_db::{DpRegionTable, LibSet};
use sc_kernel::{Env, TaskKey, fail_in, split_failure};
use sc_pass::{Check, CheckKind, IrKind, Mismatch, OutputBy, PassMeta, SubjectCodes, Transition};

use crate::dce::BitSubject;
use crate::enables_kept_for_gating;
use crate::lower::check::self_check_live;
use crate::lower::{LowerOpts, Lowered, lower_live};
use crate::matchlib::MatchLib;
use crate::passes::runner_codes;
use crate::word::WordSubject;

/// What the commit of the stage reads besides the Bit IR.
#[derive(Debug, Default, Clone)]
pub struct LoweringRest {
    /// The datapath regions the lowering opened, as name and record; the region `k` has the ID
    /// `Lower::arith_base + k`.
    pub regions: Vec<(String, sc_db::ArithRecord)>,
    /// The addends of the counter tree that each of those regions closes.
    pub region_addends: Vec<Vec<sc_db::Addend>>,
    /// The notes of the lowering.
    pub diags: Vec<Diagnostic>,
}

/// The lowering of the Word IR to the Bit IR.
pub struct Lower<'a> {
    /// The library set of the design.
    pub libs: &'a Arc<LibSet>,
    /// The usable cells of the library set.
    pub lib: &'a MatchLib,
    /// The options of the lowering.
    pub opts: LowerOpts,
    /// The datapath regions of the design.
    pub regions: &'a DpRegionTable,
    /// The first region ID of the adders: the next free region of the design.
    pub arith_base: u32,
    /// With clock gating on, every register enable stays on its flop (a note says which).
    pub gating: bool,
    /// What the last run made besides the Bit IR.
    pub rest: LoweringRest,
}

impl<'a> Lower<'a> {
    /// The description of the pass. Its check compares each lowered module with the Word IR
    /// module on the words of `check.sim_words`.
    pub const META: PassMeta =
        PassMeta::new("lower", "Lower the Word IR to the Bit IR", IrKind::Word)
            .with_produces(IrKind::Bit)
            .hostable()
            .with_parts(&[Fact::Word, Fact::Library], &[Fact::Bit])
            .with_knobs(&[
                "synth",
                "run.self_check",
                "datapath",
                "check",
                "sat",
                "hier",
            ])
            .with_codes(&[
                "SYN0101", "SYN0102", "SYN0103", "SYN0105", "SYN0129", "SYN0130",
            ])
            .with_phases(&["lower", "self_check"])
            .with_facts(&[Fact::Word, Fact::Library], &[Fact::Bit], &[Fact::Netlist])
            .with_check(CheckKind::Output {
                by: OutputBy::Simulate {
                    patterns: "check.sim_words",
                },
            });

    /// A lowering of a design with `libs`, `lib` and `opts`.
    #[must_use]
    pub fn new(
        libs: &'a Arc<LibSet>,
        lib: &'a MatchLib,
        regions: &'a DpRegionTable,
        arith_base: u32,
        gating: bool,
        opts: LowerOpts,
    ) -> Self {
        Lower {
            libs,
            lib,
            opts,
            regions,
            arith_base,
            gating,
            rest: LoweringRest::default(),
        }
    }
}

impl Transition<WordSubject, BitSubject> for Lower<'_> {
    type Evidence = Arc<Lowered>;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn codes(&self) -> SubjectCodes {
        runner_codes()
    }

    fn run(
        &mut self,
        from: &WordSubject,
        env: &mut Env,
    ) -> Result<(BitSubject, Arc<Lowered>), Diagnostic> {
        let lowering = env.live.phase("lower");
        let result = lower_live(
            &from.ir,
            self.libs,
            self.lib,
            &self.opts,
            &|d, n| env.live.progress(d, n),
            &env.live,
        );
        let lowered = match result {
            Ok(l) => l,
            Err(diags) => return Err(fail_in(env, diags, "lowering")),
        };
        drop(lowering);
        let regions = self
            .regions
            .extended_to(self.arith_base + u32::try_from(lowered.regions.len()).unwrap_or(0));
        env.job.check()?;
        if self.gating {
            for d in enables_kept_for_gating(&lowered.bit, self.lib) {
                env.emit(d);
            }
        }
        self.rest = LoweringRest {
            regions: lowered.regions.clone(),
            region_addends: lowered.region_addends.clone(),
            diags: lowered.diags.clone(),
        };
        let to = BitSubject {
            ir: lowered.bit.clone(),
            regions,
            libs: Some(self.libs.clone()),
            tops: Vec::new(),
            kept: Vec::new(),
        };
        Ok((to, Arc::new(lowered)))
    }
}

/// The check of the lowering: every module of the Bit IR against its Word IR module.
#[derive(Debug, Default)]
pub struct LowerRefinement {
    /// The diagnostics of a failed check besides the one it returns, for the caller to emit in
    /// order (a check holds the environment by reference and cannot).
    rest: Mutex<Vec<Diagnostic>>,
}

impl LowerRefinement {
    /// The diagnostics of the failed check that follow its error.
    #[must_use]
    pub fn take_rest(&self) -> Vec<Diagnostic> {
        std::mem::take(
            &mut *self
                .rest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl Check<WordSubject, BitSubject> for LowerRefinement {
    type Evidence = Arc<Lowered>;

    /// The check runs `check.sim_words` words of 64 patterns on every op of the Word IR, not
    /// `synth.self_check_patterns` patterns: the runner charges that work, once.
    fn cost(
        &self,
        _before: &WordSubject,
        _after: &BitSubject,
        charged: u64,
        _patterns: u32,
        env: &Env,
    ) -> Result<u64, Diagnostic> {
        let check = CheckKnobs::from_values(&env.knobs)?;
        let words = u32::try_from(check.sim_words).unwrap_or(u32::MAX);
        Ok(charged.saturating_mul(u64::from(words) * 64))
    }

    fn check(
        &self,
        before: &WordSubject,
        _after: &BitSubject,
        lowered: &Arc<Lowered>,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let check = CheckKnobs::from_values(&env.knobs)?;
        let words = u32::try_from(check.sim_words).unwrap_or(u32::MAX);
        let seed = env.rng(TaskKey(0)).next_u64();
        let _check = env.live.phase("self_check");
        let found = self_check_live(
            &before.ir,
            lowered,
            words,
            seed,
            &|d, n| env.live.progress(d, n),
            &env.live,
        )?;
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let (first, rest) = split_failure(found, "checking the lowering");
        self.rest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(rest);
        Err(first)
    }
}
