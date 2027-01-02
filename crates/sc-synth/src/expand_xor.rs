//! `expand_xor`: every XOR row of the Bit IR as three AND rows, a choice within the Bit IR.
//!
//! The passes of the logic optimisation on the whole body (`balance`, `rewrite`, `refactor`,
//! `resub`, `dc2`) take an XOR row as a leaf: they never restructure the logic through it. The
//! pass makes the form they see, and the whole-body script runs it first: the default pipeline of
//! the stage `logic_opt` (`LOGIC_OPT` in `sc-cmd-synth` `pipelines.rs`) is the one place that
//! says so. It opens a session on each
//! module that has an XOR row, freezes the classes that every command honours (the gates of an
//! array region, [`craft_logic::frozen::ACTIVE_EDIT`]; an arithmetic region is not among them, so its
//! XOR rows are expanded), runs [`craft_logic::expand_xor_in`] and commits. A frozen XOR row stays
//! as it is. The three ANDs of an XOR take its region tag and origin, and the role of a node an
//! arithmetic region holds moves to its image; a role the commit drops is noted (`SYN0926`). A
//! module with no XOR row is not opened. The XOR rows that `strash` or a later pass make again are
//! not undone by it.
//!
//! The pass is an edit sized by the XOR rows (the scan for them is parallel, the edits serial),
//! so it does not rebuild or renumber the module. The measurement that decided the form is on the
//! page "Bit optimisation". The check is [`RewriteRefinement`](crate::rewrite::RewriteRefinement),
//! because the edit adds nodes.

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_bit::flat::Par;
use craft_kernel::Env;
use craft_logic::frozen::ACTIVE_EDIT;
use craft_logic::{BitNet, Faults, KernelPar, expand_xor_in};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

use crate::codes::SYN0926;
use crate::dce::BitSubject;
use crate::logic_opt::command::mark_classes;

/// What the pass did, summed over the modules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpandXorReport {
    /// Modules that had an XOR row and were edited.
    pub modules: u64,
    /// XOR rows made three ANDs.
    pub expanded: u64,
    /// XOR rows left as they are, frozen for the pass.
    pub frozen: u64,
    /// Roles that the commit dropped (each module has a note `SYN0926`).
    pub roles_dropped: u64,
    /// The regions that lost what makes them an adder at a commit that dropped roles, in module
    /// then region order: the caller dissolves them at the end of its run (the pass has no prune
    /// hook of its own).
    pub lost: Vec<craft_core::id::DpRegionId>,
}

/// The test-only faults of the pass, by rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpandXorFault {
    /// The three ANDs make the complement of the XOR.
    PolarityLost,
    /// The ANDs made take no region tag.
    TagLost,
}

impl ExpandXorFault {
    /// Every fault, in a fixed order.
    pub const ALL: [ExpandXorFault; 2] = [ExpandXorFault::PolarityLost, ExpandXorFault::TagLost];

    /// The name of the fault as the `MUTATE:` line of a case writes it after `expand_xor.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ExpandXorFault::PolarityLost => "polarity_lost",
            ExpandXorFault::TagLost => "tag_lost",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<ExpandXorFault> {
        ExpandXorFault::ALL.into_iter().find(|f| f.name() == name)
    }

    fn switches(self) -> Faults {
        let mut f = Faults::default();
        match self {
            ExpandXorFault::PolarityLost => f.expand_xor_polarity_lost = true,
            ExpandXorFault::TagLost => f.rebuild_tag_lost = true,
        }
        f
    }
}

/// The pass: see the module.
#[derive(Debug, Default)]
pub struct ExpandXor {
    /// The counts of the last run.
    pub report: ExpandXorReport,
    /// A test-only fault.
    pub fault: Option<ExpandXorFault>,
}

impl ExpandXor {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "expand_xor",
        "Make every XOR row of the Bit IR three AND rows",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit], &[Fact::Bit])
    .with_knobs(&["synth.self_check_patterns", "run.self_check"])
    .with_phases(&["expand_xor"])
    .with_codes(&["SYN0926"])
    .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<BitSubject> for ExpandXor {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        let _phase = env.live.phase("expand_xor");
        self.report = ExpandXorReport::default();
        let faults = self.fault.map(ExpandXorFault::switches).unwrap_or_default();
        for m in subject.ir.modules() {
            env.job.check()?;
            if !has_xor_row(&subject.ir, m) {
                continue;
            }
            let name = subject.ir.module_name(m).to_owned();
            let (mut net, _) = BitNet::open_with(&mut subject.ir, m, &KernelPar, faults)?;
            net.set_frozen_active(ACTIVE_EDIT);
            let classes = mark_classes(net.body().ir(), net.body().module());
            net.freeze_marks(&KernelPar, &classes);
            let stats = expand_xor_in(&mut net, &KernelPar);
            let (_, done) = net.commit_with(&KernelPar)?;
            let r = &mut self.report;
            r.modules += 1;
            r.expanded += stats.expanded;
            r.frozen += stats.frozen;
            r.roles_dropped += u64::from(done.roles_dropped);
            if done.roles_dropped > 0 {
                r.lost.extend(crate::arith::lost_regions_in(&subject.ir, m));
                env.emit(Diagnostic::new(
                    SYN0926,
                    format!(
                        "the pass `expand_xor` dropped {} {} of arithmetic regions in module `{name}` at its commit",
                        done.roles_dropped,
                        if done.roles_dropped == 1 { "role" } else { "roles" },
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// Whether module `m` has an XOR row: a scan of its rows in blocks, in parallel.
fn has_xor_row(ir: &craft_bit::BitIr, m: craft_bit::BModuleId) -> bool {
    const BLOCK: usize = 16 * 1024;
    let nodes = ir.nodes_of(m);
    KernelPar
        .map(nodes.len().div_ceil(BLOCK), |k| {
            let hi = ((k + 1) * BLOCK).min(nodes.len());
            nodes[k * BLOCK..hi]
                .iter()
                .any(|&n| ir.is_alive(n) && matches!(ir.node_kind(n), craft_bit::NodeKind::Xor))
        })
        .into_iter()
        .any(|x| x)
}
