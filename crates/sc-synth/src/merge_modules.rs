//! The pass `merge_modules` of the stage `lower`: modules of equal content become one
//! (`hier.mode = shared`).
//!
//! The classes (`shared::merge_classes`: a class for each top, each block definition and each
//! module below `hier.share_min_gates` gates) say which modules may merge; the digest and the
//! exact compare of `sc_bit::merge::merge_equal` decide which do. The modules that stay shared
//! are then the boundaries of the run (`shared::shared_boundaries`) and are left in
//! [`BitSubject::kept`]: no constant or equality crosses their ports.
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

use crate::dce::BitSubject;
use crate::inline::KernelPar;
use crate::shared::{
    boundary_names, check_merged_are_boundaries, merge_classes, occurrences_below, roots_of,
    shared_boundaries, shared_note,
};
use crate::tops::blocks_in;

/// A test-only fault of the merge, by rule (a `MUTATE:` line of a pass case).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeFault {
    /// Every module of one class merges, equal or not (needs the feature `testing`; without it
    /// the fault does nothing).
    UnequalMerged,
    /// The gate threshold is not applied: a module with few gates merges too.
    GateThresholdIgnored,
}

impl MergeFault {
    /// Every fault, in a fixed order.
    pub const ALL: [MergeFault; 2] = [MergeFault::UnequalMerged, MergeFault::GateThresholdIgnored];

    /// The name of the fault, as a `MUTATE:` line writes it after `merge_modules.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            MergeFault::UnequalMerged => "unequal_merged",
            MergeFault::GateThresholdIgnored => "gate_threshold_ignored",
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
    /// The distinct contents after the merge.
    pub contents: u32,
    /// The occurrences of all modules below the tops.
    pub occurrences: u64,
}

/// The merge of modules of equal content.
pub struct MergeModules<'a> {
    /// The design: the blocks of its hierarchy record are the first classes.
    pub design: &'a sc_db::Design,
    /// `hier.share_min_gates`: a module with fewer AND and XOR gates never merges.
    pub min_gates: u32,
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
    .with_codes(&["SYN0134", "SYN0136"])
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
            fault: None,
            out: MergeOut::default(),
        }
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
        let gate = if self.fault == Some(MergeFault::GateThresholdIgnored) {
            0
        } else {
            self.min_gates
        };
        let class = merge_classes(&subject.ir, self.design, &roots, gate);
        let names: BTreeMap<BModuleId, String> = subject
            .ir
            .modules()
            .into_iter()
            .map(|m| (m, subject.ir.module_name(m).to_owned()))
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
            _ => sc_bit::merge::merge_equal(&mut subject.ir, &KernelPar, regions, &class),
        };
        let counts = occurrences_below(&subject.ir);
        let blocks = blocks_in(&subject.ir, self.design);
        let kept = shared_boundaries(&subject.ir, &blocks, &counts, self.min_gates);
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
            contents: report.contents,
            occurrences: report.occurrences,
        };
        subject.kept = kept;
        Ok(())
    }
}
