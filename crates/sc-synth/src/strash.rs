//! BO1: structural hashing, folding and XOR recovery of the Bit IR as a pass, on the stored body.
//!
//! The pass opens a session on each module (`craft_bit::BitBody` in `Counts` mode, which keeps the
//! number of references on each node and a table of the gates), runs [`craft_logic::strash`] on it
//! and writes the module back with one parallel commit:
//!
//! 1. Pass 1: equal gates merge into the first one in topological order (the minimum of wave and
//!    id), the folds of ABC `Aig_And` (with the two-level identities of Brummayer and Biere) and
//!    mockturtle `create_and` and `create_xor` apply, in one levelised parallel sweep.
//! 2. Pass 2: the three-AND XOR shapes become XOR gates when the price of the gates it removes
//!    is more than the price of the XOR (the inner ANDs that only the top reads leave with it),
//!    and the readers of what changed are hashed again, to a fixed point, in rounds sized by the
//!    edits.
//!
//! A gate stays inside its region: the region tag is part of the key, and the folds read the
//! operands of an operand only in the region of the gate. Gates of an array read region merge
//! inside their region like the others. The roles of the arithmetic regions follow the
//! replacements (a role is a reference, so no node that holds one is removed), so no region
//! loses a role through this pass.
//!
//! There is no job loop: the cost is the cost of the body, not of its jobs, and the result does
//! not depend on the thread count. The edit adds nodes, so the check is
//! [`RewriteRefinement`](crate::rewrite::RewriteRefinement).
//!
//! Off in the default pipeline: nothing runs it unless a command names it.

use craft_api::diag::Diagnostic;
use craft_bit::BitBody;
use craft_kernel::Env;
use craft_logic::{KernelPar, StrashFaults, StrashOpts, strash_module_with};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

use crate::dce::BitSubject;

/// What the pass did, summed over the modules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StrashReport {
    /// The modules hashed.
    pub modules: u32,
    /// Gates that lost their key to the first gate in topological order, in both passes.
    pub merged: u64,
    /// Gates that folded to a literal, in both passes.
    pub folded: u64,
    /// AND gates that read other operands after a fold (the substitution rule of `Aig_And`).
    pub substituted: u64,
    /// Three-AND XOR shapes that became an XOR.
    pub xor_recovered: u64,
    /// XOR gates made by pass 2.
    pub made: u64,
    /// Rows that died in the commit.
    pub killed: u64,
    /// Rows written for the gates made.
    pub rows_made: u64,
    /// Roles of arithmetic regions that went to the replacement of their node.
    pub roles_moved: u64,
    /// Roles of arithmetic regions that were dropped (a role holds its node, so none is).
    pub roles_dropped: u64,
}

/// The test-only faults of the pass, by rule: each turns one rule of `craft_logic::strash` off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrashFault {
    /// The highest gate of a key is the representative.
    MaxIdWins,
    /// A fold to the constant 0 gives the constant 1.
    WrongConstant,
    /// Only the trivial folds of an AND.
    TwoLevelOff,
    /// The operands of an operand are read in another region too.
    FoldAcrossTags,
    /// Gates of different regions share a key.
    MergeAcrossTags,
    /// The polarity of an XOR is dropped (a fold, a key or a recovery).
    DropXorComplement,
    /// An XOR winner whose operands carry an odd polarity is not flipped.
    DropSelfFlip,
    /// A shape with a shared inner AND also replaces that AND by the XOR.
    RecoverShared,
    /// Every inner AND is priced as private.
    PriceIgnoresSharing,
    /// The readers of what a recovery replaced are not hashed again.
    NoRehash,
    /// Pass 2 stops after its first round of recoveries.
    SingleRecoveryRound,
    /// The gates that nothing reads stay.
    KeepDangling,
    /// A gate of a region is neither folded nor hashed.
    SkipArrayRegions,
    /// Pass 1 gives an inner AND of an XOR shape the operands of the substitution rule.
    SubstituteShapeInners,
    /// Pass 2 does not decide again the gates that pass 1 held as inner ANDs of shapes.
    HeldNotDecidedAgain,
    /// Pass 2 does not decide again the readers of a gate that took other operands.
    ReadersOfSubstitutedNotDecided,
}

impl StrashFault {
    /// Every fault, in a fixed order.
    pub const ALL: [StrashFault; 16] = [
        StrashFault::MaxIdWins,
        StrashFault::WrongConstant,
        StrashFault::TwoLevelOff,
        StrashFault::FoldAcrossTags,
        StrashFault::MergeAcrossTags,
        StrashFault::DropXorComplement,
        StrashFault::DropSelfFlip,
        StrashFault::RecoverShared,
        StrashFault::PriceIgnoresSharing,
        StrashFault::NoRehash,
        StrashFault::SingleRecoveryRound,
        StrashFault::KeepDangling,
        StrashFault::SkipArrayRegions,
        StrashFault::SubstituteShapeInners,
        StrashFault::HeldNotDecidedAgain,
        StrashFault::ReadersOfSubstitutedNotDecided,
    ];

    /// The name of the fault as the `MUTATE:` line of a case writes it after `strash.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            StrashFault::MaxIdWins => "max_id_wins",
            StrashFault::WrongConstant => "wrong_constant",
            StrashFault::TwoLevelOff => "two_level_off",
            StrashFault::FoldAcrossTags => "fold_across_tags",
            StrashFault::MergeAcrossTags => "merge_across_tags",
            StrashFault::DropXorComplement => "drop_xor_complement",
            StrashFault::DropSelfFlip => "drop_self_flip",
            StrashFault::RecoverShared => "recover_shared",
            StrashFault::PriceIgnoresSharing => "price_ignores_sharing",
            StrashFault::NoRehash => "no_rehash",
            StrashFault::SingleRecoveryRound => "single_recovery_round",
            StrashFault::KeepDangling => "keep_dangling",
            StrashFault::SkipArrayRegions => "skip_array_regions",
            StrashFault::SubstituteShapeInners => "substitute_shape_inners",
            StrashFault::HeldNotDecidedAgain => "held_not_decided_again",
            StrashFault::ReadersOfSubstitutedNotDecided => "readers_of_substituted_not_decided",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<StrashFault> {
        StrashFault::ALL.into_iter().find(|f| f.name() == name)
    }

    /// The switches of `craft_logic` that the fault turns on.
    fn switches(self) -> StrashFaults {
        let mut f = StrashFaults::default();
        match self {
            StrashFault::MaxIdWins => f.max_id_wins = true,
            StrashFault::WrongConstant => f.wrong_constant = true,
            StrashFault::TwoLevelOff => f.two_level_off = true,
            StrashFault::FoldAcrossTags => f.fold_across_tags = true,
            StrashFault::MergeAcrossTags => f.merge_across_tags = true,
            StrashFault::DropXorComplement => f.xor_polarity_lost = true,
            StrashFault::DropSelfFlip => f.drop_self_flip = true,
            StrashFault::RecoverShared => f.recover_shared = true,
            StrashFault::PriceIgnoresSharing => f.price_ignores_sharing = true,
            StrashFault::NoRehash => f.no_rehash = true,
            StrashFault::SingleRecoveryRound => f.single_recovery_round = true,
            StrashFault::KeepDangling => f.apply.no_sweep = true,
            StrashFault::SkipArrayRegions => f.skip_regions = true,
            StrashFault::SubstituteShapeInners => f.substitute_shape_inners = true,
            StrashFault::HeldNotDecidedAgain => f.held_not_decided_again = true,
            StrashFault::ReadersOfSubstitutedNotDecided => {
                f.readers_of_substituted_not_decided = true;
            }
        }
        f
    }
}

/// The pass: see the module.
#[derive(Debug, Default)]
pub struct Strash {
    /// The counts of the last run.
    pub report: StrashReport,
    /// A test-only fault.
    pub fault: Option<StrashFault>,
    /// The settings of the pass (the defaults of the flow; the other values are for tests).
    pub opts: StrashOpts,
}

impl Strash {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "strash",
        "Hash, fold and recover XOR shapes in the stored body of each module",
        IrKind::Bit,
    )
    .with_phases(&["strash"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<BitSubject> for Strash {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        let _phase = env.live.phase("strash");
        self.report = StrashReport::default();
        let faults = self.fault.map(StrashFault::switches).unwrap_or_default();
        for m in subject.ir.modules() {
            env.job.check()?;
            let (mut body, _) = BitBody::open_counts(&mut subject.ir, m, &KernelPar)?;
            let run = strash_module_with(&mut body, &KernelPar, self.opts, faults)?;
            let (_, done) = body.commit_with(&KernelPar)?;
            let r = &mut self.report;
            r.modules += 1;
            r.merged += u64::from(run.pass1.merged + run.pass2.merged);
            r.folded += u64::from(run.pass1.folded + run.pass2.folded);
            r.substituted += u64::from(run.pass1.substituted + run.pass2.substituted);
            r.xor_recovered += u64::from(run.pass2.recovered);
            r.made += u64::from(run.pass2.made);
            r.killed += u64::from(done.killed);
            r.rows_made += u64::from(done.made);
            r.roles_moved += u64::from(done.moved);
            r.roles_dropped += u64::from(done.roles_dropped);
        }
        Ok(())
    }
}
