//! BO1: structural hashing, folding and XOR recovery of the Bit IR as a pass.
//!
//! The pass cuts each module into the jobs of the logic optimisation (`logic_opt::jobs`, cut at
//! cut points and, with the datapath marks, at the region borders: a region is a hard border,
//! its role nodes are outputs of its job, and an array region is left alone). Each job is one
//! [`sc_logic::Xag`] ([`native::xag_of_job`], which hashes and folds on creation, the port of
//! `strash`), its three-AND XOR shapes become XOR nodes ([`sc_logic::Xag::recover_xors`] with
//! the unit prices of the shape rule of `census`), the dead gates go
//! ([`sc_logic::Xag::cleanup_dangling`]) and the job is spliced back when it has fewer gates by
//! `census` (an XOR shape counted once). The edit adds nodes, so the check is
//! [`RewriteRefinement`](crate::rewrite::RewriteRefinement).
//!
//! The jobs are converted in parallel (`sc_kernel::try_map`, one result per job, in job order);
//! the splices run serially in job order, as in the logic optimisation, so a job comes before
//! every job that reads from it. The output does not depend on the thread count. Memory:
//! the AIG and the network of the jobs of one module.
//!
//! Off in the default pipeline: nothing runs it unless a command names it.

use sc_api::diag::Diagnostic;
use sc_bit::aiger::{Aig, export_job, splice_job};
use sc_kernel::{Env, try_map};
use sc_logic::{Prices, Xag};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

use crate::logic_opt::jobs::{is_array, jobs};
use crate::logic_opt::{census, native};
use crate::sweep::BitSubject;

/// What the pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StrashReport {
    /// The jobs read.
    pub jobs: u32,
    /// The jobs spliced back.
    pub changed: u32,
    /// The AND gates of the jobs before, an XOR shape counted once.
    pub ands_before: u64,
    /// The same after.
    pub ands_after: u64,
    /// The XOR nodes of the jobs that were spliced back.
    pub xor_recovered: u64,
}

/// The pass: see the module.
#[derive(Debug, Default)]
pub struct Strash {
    /// The counts of the last run.
    pub report: StrashReport,
}

impl Strash {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "strash",
        "Hash, fold and recover XOR shapes in the jobs of each module",
        IrKind::Bit,
    )
    .with_phases(&["strash"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

/// One job after the conversion: the AIG to splice and the counts.
struct Converted {
    aig: Option<Aig>,
    before: u64,
    after: u64,
    xors: u64,
}

/// The XOR gates of a network.
fn xor_gates(x: &Xag) -> u64 {
    x.gates()
        .filter(|(_, g)| g.kind == sc_logic::Kind::Xor)
        .count() as u64
}

/// The job as a hashed network with its XOR shapes recovered, as an AIG, when it is smaller.
///
/// # Errors
/// The diagnostic of a job that is not an AIG the network can read.
pub fn strashed(job: &Aig) -> Result<(Xag, Aig), Diagnostic> {
    let x = native::xag_of_job(job)
        .map_err(|e| Diagnostic::new(crate::codes::SYN0223, format!("strash: {e}")))?;
    let x = x.recover_xors(Prices::unit()).cleanup_dangling();
    let aig = native::job_of_xag(&x);
    Ok((x, aig))
}

impl Pass<BitSubject> for Strash {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        let _phase = env.live.phase("strash");
        self.report = StrashReport::default();
        for m in subject.ir.modules() {
            env.job.check()?;
            let specs: Vec<_> = jobs(&subject.ir, m, true)
                .into_iter()
                .filter(|s| !is_array(&subject.ir, s))
                .collect();
            let ir = &subject.ir;
            let done = try_map(&specs, |_, spec| {
                let (job, _) = export_job(ir, spec)?;
                let before = u64::from(census(&job).ands);
                let (x, aig) = strashed(&job)?;
                let after = u64::from(census(&aig).ands);
                Ok(Converted {
                    aig: (after < before).then_some(aig),
                    before,
                    after: after.min(before),
                    xors: xor_gates(&x),
                })
            })?;
            for (spec, c) in specs.iter().zip(done) {
                self.report.jobs += 1;
                self.report.ands_before += c.before;
                self.report.ands_after += c.after;
                if let Some(aig) = c.aig {
                    splice_job(&mut subject.ir, spec, &aig)?;
                    self.report.changed += 1;
                    self.report.xor_recovered += c.xors;
                }
            }
        }
        Ok(())
    }
}
