//! The pass `merge_modules` of the stage `lower`: modules of equal content become one
//! (`hier.mode = shared`).
//!
//! The classes (`shared::merge_classes`: a class for each top and each block definition) say
//! which modules may merge; the digest and the exact compare of
//! `sc_bit::merge::merge_equal_apart` decide which do. A group of equal content that the share
//! rule copies into its parents (`shared::apart_modules`) is compared but not merged, and its
//! parents are compared as if they held the first module of the group. The modules that stay
//! shared are then the boundaries of the run (the plan of `shared::apart_modules`: the blocks, and each
//! content whose gates that a copy would duplicate, times its occurrences less one, reach
//! `hier.share_min_gates`) and are left in [`BitSubject::kept`]: the copy of the instances stops at them
//! (the facts of the ports reach them as they reach any module).
//!
//! The pass edits the Bit IR only. The datapath regions that only merged modules used are
//! listed in [`MergeOut::retired`] for the caller to dissolve in its transaction.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_bit::BModuleId;
use sc_core::id::DpRegionId;
use sc_kernel::Env;
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};

use crate::codes::{SYN0141, SYN0142};
use crate::dce::BitSubject;
use crate::inline::KernelPar;
use crate::shared::{
    RuleBreak, ShareRule, apart_modules, boundary_names, check_merged_are_boundaries,
    forced_modules, merge_classes, occurrences_below, own_gates, roots_of, shared_note,
};
use crate::tops::blocks_in;

/// A test-only fault of the merge, by rule (a `MUTATE:` line of a pass case).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeFault {
    /// Every module of one class merges, equal or not (needs the feature `testing`; without it
    /// the fault does nothing).
    UnequalMerged,
    /// The gate threshold is not applied: every module with more than one occurrence stays
    /// shared.
    GateThresholdIgnored,
    /// The gates of a module alone count, not those of the content below it.
    OwnGatesOnly,
    /// Every occurrence counts as a saving, not every occurrence but one.
    EveryOccurrenceSaves,
    /// A group of equal content that the share rule copies into its parents is merged.
    NonPayingMerged,
    /// A child that stays shared counts as copied for its parent.
    BoundaryChildrenCounted,
    /// The forced copy set is not applied.
    ForcedCopyIgnored,
    /// A forced group counts as copied for its parent, so copying it can keep the parent.
    ForcedCountsInParent,
    /// The forced copy set also copies blocks and modules with a tri-state or `inout` port.
    ForcedBlockCopied,
}

impl MergeFault {
    /// Every fault, in a fixed order.
    pub const ALL: [MergeFault; 9] = [
        MergeFault::UnequalMerged,
        MergeFault::GateThresholdIgnored,
        MergeFault::OwnGatesOnly,
        MergeFault::EveryOccurrenceSaves,
        MergeFault::NonPayingMerged,
        MergeFault::BoundaryChildrenCounted,
        MergeFault::ForcedCopyIgnored,
        MergeFault::ForcedCountsInParent,
        MergeFault::ForcedBlockCopied,
    ];

    /// The name of the fault, as a `MUTATE:` line writes it after `merge_modules.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            MergeFault::UnequalMerged => "unequal_merged",
            MergeFault::GateThresholdIgnored => "gate_threshold_ignored",
            MergeFault::OwnGatesOnly => "own_gates_only",
            MergeFault::EveryOccurrenceSaves => "every_occurrence_saves",
            MergeFault::NonPayingMerged => "non_paying_merged",
            MergeFault::BoundaryChildrenCounted => "boundary_children_counted",
            MergeFault::ForcedCopyIgnored => "forced_copy_ignored",
            MergeFault::ForcedCountsInParent => "forced_counts_in_parent",
            MergeFault::ForcedBlockCopied => "forced_block_copied",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<MergeFault> {
        MergeFault::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// What the last run of [`MergeModules`] made besides the Bit IR.
#[derive(Clone, Debug, Default)]
pub struct MergeOut {
    /// The datapath regions that only merged modules used.
    pub retired: Vec<DpRegionId>,
    /// The Word IR module names that are boundaries: each boundary and every module merged
    /// into one (`Tops::applied` is made from them).
    pub applied: BTreeSet<String>,
    /// Each module that the merge joined into another, with the survivor, by name (the names
    /// before the merge), sorted by the merged module.
    pub groups: Vec<(String, String)>,
    /// The names of the modules that `hier.copy` made copied although the plan without it keeps
    /// them shared (before the merge), ascending.
    pub forced: Vec<String>,
    /// The distinct contents after the merge.
    pub contents: u32,
    /// The occurrences of all modules below the tops.
    pub occurrences: u64,
}

/// The merge of modules of equal content.
pub struct MergeModules<'a> {
    /// The design: the blocks of its hierarchy record are the first classes.
    pub design: &'a sc_db::Design,
    /// `hier.share_min_gates`: a content stays shared when its gates times its occurrences less
    /// one reach it.
    pub min_gates: u32,
    /// `hier.copy`: definitions that are copied into their parents whatever the share rule says.
    pub copy: Vec<String>,
    /// A fault for the tests; `None` in every flow.
    pub fault: Option<MergeFault>,
    /// What the last run made.
    pub out: MergeOut,
}

impl<'a> MergeModules<'a> {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "merge_modules",
        "Merge the modules of equal content and take the modules that stay shared as boundaries",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit], &[Fact::Bit])
    .with_knobs(&["hier"])
    .with_codes(&["SYN0134", "SYN0136", "SYN0141", "SYN0142"])
    .with_phases(&["merge"])
    .with_check(CheckKind::Exempt {
        reason: "only modules with equal digest and an exact equal body merge; `synth.check` compares every merged member with the survivor",
    });

    /// A merge of the modules of the design with `min_gates`.
    #[must_use]
    pub fn new(design: &'a sc_db::Design, min_gates: u32) -> Self {
        MergeModules {
            design,
            min_gates,
            copy: Vec::new(),
            fault: None,
            out: MergeOut::default(),
        }
    }
}

impl MergeModules<'_> {
    /// The modules that `hier.copy` names. A name that no module has is `SYN0141`; a block is
    /// left out with `SYN0142`.
    fn forced(
        &self,
        ir: &sc_bit::BitIr,
        env: &mut Env,
    ) -> Result<crate::shared::Forced, Diagnostic> {
        let hier = self.design.ext::<sc_db::HierRecord>(&sc_db::HIER);
        let forced = forced_modules(
            ir,
            hier,
            &self.copy,
            (
                &blocks_in(ir, self.design),
                self.fault != Some(MergeFault::ForcedBlockCopied),
            ),
        );
        if let Some(name) = forced.unknown.first() {
            let more = forced.unknown.len() - 1;
            return Err(Diagnostic::new(
                SYN0141,
                format!(
                    "`hier.copy` names `{name}`, which no module of the design is{}",
                    if more > 0 {
                        format!(" ({more} more names)")
                    } else {
                        String::new()
                    }
                ),
            ));
        }
        for name in &forced.refused {
            env.emit(Diagnostic::new(
                SYN0142,
                format!("`hier.copy` names `{name}`, a block or a module with a tri-state or `inout` port: it stays shared"),
            ));
        }
        Ok(forced)
    }
}

impl Pass<BitSubject> for MergeModules<'_> {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        env.job.check()?;
        let _merge = env.live.phase("merge");
        let roots = roots_of(&subject.ir, &subject.tops);
        let class = merge_classes(&subject.ir, self.design, &roots);
        let rule = ShareRule::new(self.min_gates).with_break(match self.fault {
            Some(MergeFault::GateThresholdIgnored) => Some(RuleBreak::NoThreshold),
            Some(MergeFault::OwnGatesOnly) => Some(RuleBreak::OwnGatesOnly),
            Some(MergeFault::EveryOccurrenceSaves) => Some(RuleBreak::EveryOccurrence),
            Some(MergeFault::BoundaryChildrenCounted) => Some(RuleBreak::BoundaryChildrenCount),
            Some(MergeFault::ForcedCopyIgnored) => Some(RuleBreak::ForcedIgnored),
            Some(MergeFault::ForcedCountsInParent) => Some(RuleBreak::ForcedCounted),
            _ => None,
        });
        // A group of equal content that the share rule copies into its parents is not merged:
        // each copy keeps the constants of its own instances. Its parents still compare equal
        // when everything else is.
        let digests = subject.ir.module_digests(&KernelPar, &subject.regions);
        let own = own_gates(&subject.ir);
        let forced = self.forced(&subject.ir, env)?;
        let blocks = blocks_in(&subject.ir, self.design);
        let counts = occurrences_below(&subject.ir);
        let (apart, plan) = apart_modules(
            &subject.ir,
            (&own, &class),
            &digests,
            (&blocks, &counts),
            rule,
            &forced.flags,
        );
        let apart = if self.fault == Some(MergeFault::NonPayingMerged) {
            Vec::new()
        } else {
            apart
        };
        let names: BTreeMap<BModuleId, String> = subject
            .ir
            .modules()
            .into_iter()
            .map(|m| (m, subject.ir.module_name(m).to_owned()))
            .collect();
        let forced_names: Vec<String> = names
            .iter()
            .filter(|(m, _)| plan.forced[m.index()])
            .map(|(_, n)| n.clone())
            .collect();
        let regions = &subject.regions;
        let report = match self.fault {
            #[cfg(feature = "testing")]
            Some(MergeFault::UnequalMerged) => sc_bit::merge::merge_equal_with_wrong_compare(
                &mut subject.ir,
                &KernelPar,
                regions,
                &class,
            ),
            _ => sc_bit::merge::merge_equal_apart(
                &mut subject.ir,
                &KernelPar,
                regions,
                (&class, &apart),
                &digests,
            ),
        };
        // The boundaries are the live modules that the plan keeps: a merged module has the
        // decision of its group, made on the occurrences it had before the merge.
        let kept: Vec<BModuleId> = subject
            .ir
            .modules()
            .into_iter()
            .filter(|m| plan.stays[m.index()])
            .collect();
        // Every merged module is a boundary; a pipeline without `inline` would leave one as a
        // module that no pass copied.
        check_merged_are_boundaries(&subject.ir, &kept, &report.members)?;
        env.emit(shared_note(
            &report,
            self.design.ext::<sc_db::HierRecord>(&sc_db::HIER),
        ));
        for (name, v) in [
            ("merged", f64::from(report.merged)),
            (
                "shared_boundaries",
                f64::from(u32::try_from(kept.len()).unwrap_or(u32::MAX)),
            ),
        ] {
            env.events.metric(None, &format!("synth.lower.{name}"), v);
        }
        // The golden side keeps every module that the merge joined into a boundary.
        self.out = MergeOut {
            retired: report.retired_regions.clone(),
            applied: boundary_names(&names, &kept, &report.members),
            groups: report
                .members
                .iter()
                .filter_map(|(m, v)| Some((names.get(m)?.clone(), names.get(v)?.clone())))
                .collect(),
            forced: forced_names,
            contents: report.contents,
            occurrences: report.occurrences,
        };
        subject.kept = kept;
        Ok(())
    }
}
