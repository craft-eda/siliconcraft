//! The pass `port_constants` of the stage `lower`: the facts that cross module boundaries.
//!
//! [`PortConstants`] runs `propagate_port_constants_keeping` on the Bit IR of a [`BitSubject`]
//! (the tops, the blocks and the pins say which ports take no fact), reads the facts again from the result
//! (`SYN0122`, `SYN0126`, `SYN0127`) and reports the counts as metrics and the notes `SYN0120`,
//! `SYN0121`, `SYN0124` and `SYN0125`. Its check ([`PropagationRefinement`]) compares each
//! changed module with the module before the pass with only the facts substituted.

use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_kernel::{Env, TaskKey, fail_in, split_failure};
use craft_pass::{Check, CheckKind, IrKind, Mismatch, OutputBy, Pass, PassMeta};
use craft_sat::{Budget, SatKnobs};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};

use crate::dce::BitSubject;
use crate::specialise::{
    Fixed, PinKeep, Propagated, check_propagation, propagate_port_constants_faulty,
};

/// A test-only fault of the propagation, by rule (a `MUTATE:` line of a pass case).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactFault {
    /// A kept port bit takes the facts of the ports like any other bit.
    KeptBitTakesFact,
    /// The constant rule takes an input bit as constant when one instance ties it, not every
    /// instance.
    ConstantFromOneInstance,
    /// The equality rule takes two input bits as one signal when the first instance connects
    /// them alike, not every instance.
    EqualityFromOneInstance,
    /// A block input takes the constants and equalities that every instance ties, as any other
    /// module does.
    BlockInputTakesFact,
    /// An instance output of a block takes the constant and the equality that the block drives.
    BlockOutputTakesFact,
}

impl FactFault {
    /// Every fault, in a fixed order.
    pub const ALL: [FactFault; 5] = [
        FactFault::KeptBitTakesFact,
        FactFault::ConstantFromOneInstance,
        FactFault::EqualityFromOneInstance,
        FactFault::BlockInputTakesFact,
        FactFault::BlockOutputTakesFact,
    ];

    /// The name of the fault, as a `MUTATE:` line writes it after `port_constants.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FactFault::KeptBitTakesFact => "kept_bit_takes_fact",
            FactFault::ConstantFromOneInstance => "constant_from_one_instance",
            FactFault::EqualityFromOneInstance => "equality_from_one_instance",
            FactFault::BlockInputTakesFact => "block_input_takes_fact",
            FactFault::BlockOutputTakesFact => "block_output_takes_fact",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<FactFault> {
        FactFault::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// The propagation of constants and equalities across the ports of the modules.
#[derive(Default)]
pub struct PortConstants {
    /// The port bits that a hierarchy pin of a constraint keeps: they take no fact.
    pub keep: PinKeep,
    /// A fault for the tests; `None` in every flow.
    pub fault: Option<FactFault>,
    /// The facts of the last run.
    pub tied: Arc<Propagated>,
}

impl PortConstants {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "port_constants",
        "Propagate the constants and equalities that every instance ties at a port into the module",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit], &[Fact::Bit])
    .with_knobs(&["run.self_check", "check", "sat"])
    .with_codes(&[
        "SYN0120", "SYN0121", "SYN0122", "SYN0123", "SYN0124", "SYN0125", "SYN0126", "SYN0127",
    ])
    .with_phases(&["propagation_check"])
    .with_check(CheckKind::Output {
        by: OutputBy::Prove {
            conflicts: "sat.inproc_conflicts",
        },
    });
}

impl Pass<BitSubject> for PortConstants {
    type Evidence = Arc<Propagated>;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut BitSubject,
        env: &mut Env,
    ) -> Result<Arc<Propagated>, Diagnostic> {
        env.job.check()?;
        let none = PinKeep::new();
        let keep = if self.fault == Some(FactFault::KeptBitTakesFact) {
            &none
        } else {
            &self.keep
        };
        let bounds = Fixed::new(&subject.tops, &subject.kept);
        let tied = propagate_port_constants_faulty(&mut subject.ir, bounds, keep, self.fault)
            .map_err(|d| fail_in(env, vec![d], "propagating the constants"))?;
        // The facts are read again from the result: a self-check of the pass (no result rests
        // on it; the proofs that decide are the ones of `synth.check`), so it follows the knob.
        if crate::knobs::self_check_on(&env.knobs)? {
            tied.verify_premises(&subject.ir, bounds)
                .map_err(|d| fail_in(env, vec![d], "checking the constant propagation"))?;
        }
        for (name, v) in [
            ("constant_inputs", tied.ports()),
            ("constant_outputs", tied.outputs()),
            ("folded_gates", tied.gates()),
            ("equal_inputs", tied.equal_ports()),
            ("equal_outputs", tied.equal_outputs()),
        ] {
            env.events
                .metric(None, &format!("synth.lower.{name}"), f64::from(v));
        }
        let lost = |f: fn(&crate::specialise::ModuleLost) -> u32| -> f64 {
            f64::from(tied.lost.iter().map(f).sum::<u32>())
        };
        for (name, v) in [
            (
                "facts_lost_at_meet",
                lost(crate::specialise::ModuleLost::total),
            ),
            ("facts_lost_constants", lost(|m| m.constants)),
            ("facts_lost_equal", lost(|m| m.equal)),
            ("facts_lost_opposite", lost(|m| m.opposite)),
        ] {
            env.events.metric(None, &format!("synth.lower.{name}"), v);
        }
        for d in tied.notes(&subject.ir) {
            env.emit(d);
        }
        self.tied = Arc::new(tied);
        Ok(self.tied.clone())
    }
}

/// The check of [`PortConstants`]: every changed module against the module before the pass with
/// only its constants and equalities substituted, by `check_comb`.
#[derive(Debug, Default)]
pub struct PropagationRefinement {
    rest: Mutex<Vec<Diagnostic>>,
}

impl PropagationRefinement {
    /// The diagnostics of a failed check that follow its error, for the caller to emit.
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

impl Check<BitSubject> for PropagationRefinement {
    type Evidence = Arc<Propagated>;

    /// The cost is the one of the SAT calls, which the budget bounds: the pass charged its work
    /// once.
    fn cost(
        &self,
        _before: &BitSubject,
        _after: &BitSubject,
        charged: u64,
        _patterns: u32,
        _env: &Env,
    ) -> Result<u64, Diagnostic> {
        Ok(charged)
    }

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        tied: &Arc<Propagated>,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        if tied.modules.is_empty() {
            return Ok(Vec::new());
        }
        let check = CheckKnobs::from_values(&env.knobs)?;
        let sat = SatKnobs::from_values(&env.knobs)?;
        let opts = CheckOpts {
            sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
            budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
            escalation: u64::try_from(check.escalation_conflicts).unwrap_or(0),
            members: MEMBER_TRIES,
            local: check.local_match,
            seed: env.rng(TaskKey(1)).next_u64(),
        };
        let _check = env.live.phase("propagation_check");
        let reference = tied.reference(&before.ir)?;
        match check_propagation(&reference, &after.ir, tied, &opts, &env.job) {
            Ok(()) => Ok(Vec::new()),
            Err(diags) => {
                let (first, rest) = split_failure(diags, "checking the constant propagation");
                self.rest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(rest);
                Err(first)
            }
        }
    }
}
