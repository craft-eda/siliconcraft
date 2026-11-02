//! The internal check of the mapped netlist against the frozen Word IR.
//!
//! [`check_golden`] lowers the frozen copy of the Word IR (`word.golden`) with the lowering of
//! `synth.lower`, reads the netlist back as a Bit IR ([`crate::import()`]) and compares the two
//! with `sc_check::check_comb`, paired by `sc_bit::name_key`, registers as cut points. A
//! register that only one side has is `SYN0530`, except a register of the Word IR side that
//! nothing reads, which `synth.remove_unread` may have removed: it is proved unobservable on the
//! lowered Word IR and left out of the comparison (`Checked::unread` counts them).
//!
//! This is a check of our own work, never the sign-off verdict: sign-off is the external
//! checker (`cargo xtask bench sec`). An output the solver does not decide is not a pass.

use sc_api::diag::Diagnostic;
use sc_check::CheckOpts;
use sc_db::{Design, LibSet};
use sc_kernel::Job;
use sc_word::WordIr;

use crate::knobs::DatapathKnobs;
use crate::lower::{LowerOpts, lower};
use crate::map::import::{Pass, compare_netlist};
use crate::matchlib::MatchLib;

/// What the check covered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Checked {
    /// The modules compared.
    pub modules: u32,
    /// The register bits paired.
    pub registers: u64,
    /// The outputs compared: ports, register pins, and the pins of cells and instances.
    pub outputs: u64,
    /// The register bits of the frozen Word IR that the netlist lacks and that nothing reads.
    pub unread: u64,
    /// The nodes of the Bit IR lowered from the Word IR.
    pub nodes: u32,
}

/// Checks the netlist of `design` against `golden`, the frozen Word IR.
///
/// # Errors
/// The errors of [`lower`] for the Word IR; `SYN0518` when the design has no top; the errors of
/// [`crate::import()`]; `SYN0526` to `SYN0528`; `SYN0530` for a register without a partner;
/// `CHK0001` (the pass is `synth.check`, with the module, the output and a counterexample) for
/// an output that differs; `CHK0002` for each output that is not decided, followed by `SYN0531`.
pub fn check_golden(
    golden: &WordIr,
    design: &Design,
    libs: &LibSet,
    lib: &MatchLib,
    datapath: DatapathKnobs,
    opts: &CheckOpts,
    job: &Job,
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_with(golden, design, libs, lib, datapath, opts, job, &|_, _| {})
}

/// [`check_golden`] that calls `progress(modules compared, modules)` before the first module
/// and after each one as it finishes (the modules are checked in parallel, the calls are
/// serialised, so the count only goes up). The result does not depend on `progress`.
///
/// # Errors
/// The errors of [`check_golden`].
#[allow(
    clippy::too_many_arguments,
    reason = "check_golden plus the progress callback"
)]
pub fn check_golden_with(
    golden: &WordIr,
    design: &Design,
    libs: &LibSet,
    lib: &MatchLib,
    datapath: DatapathKnobs,
    opts: &CheckOpts,
    job: &Job,
    progress: &(dyn Fn(u64, u64) + Sync),
) -> Result<Checked, Vec<Diagnostic>> {
    let lowered = lower(
        golden,
        libs,
        lib,
        &LowerOpts {
            datapath,
            carriers: None,
        },
    )?;
    let c = compare_netlist(
        &lowered.bit,
        design,
        (opts, None),
        job,
        Pass::Check,
        progress,
    )?;
    Ok(Checked {
        modules: c.modules,
        registers: c.registers,
        outputs: c.outputs,
        unread: c.unread,
        nodes: lowered.bit.node_count(),
    })
}
