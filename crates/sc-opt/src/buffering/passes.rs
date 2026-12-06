//! The passes `buffer_trees` and `remove_buffers` on a netlist, on the contract of `sc-pass`.
//!
//! `buffer_trees` builds the buffer trees of the nets chosen by `select` on the committed
//! placement and nothing else (the body of `buffer.rs` with `Extra { repair: false,
//! trees_only: true }`). `remove_buffers` takes out the inserted buffers (`scope = marked`) or
//! every plain buffer the guard leaves to the removal (`scope = all`) and checks its own edit
//! (`remove::verify`), because its counts come from that check. Both take the database and the
//! environment of the runner, so `pass.run` on a netlist text, the stage `optimize` of a flow and
//! the tests call the same code.

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::{Cx, Env};
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::NetlistSubject;

use super::buffer::{BufferOut, Extra, Select, require_committed, run_with};
use super::rebuffer::{RebufferOut, run as run_rebuffer};
use super::remove::{RemovalOut, ScopeParam, run_removal};

/// The pass that builds the buffer trees of the high-fanout nets of a placed netlist.
#[derive(Debug, Default)]
pub struct BufferTrees {
    /// Which nets get a tree.
    pub select: Select,
    /// What the last run did.
    pub out: Option<BufferOut>,
}

impl BufferTrees {
    /// The description of the pass. Its check is exempt: every edit adds buffers and moves pins,
    /// and `run.self_check` runs the independent check of the edit (`OPT0004`).
    pub const META: PassMeta = PassMeta::new(
        "buffer_trees",
        "Build the buffer trees of the nets chosen by `select` on the committed placement, and nothing else",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "opt.buffer",
        "synth",
        "run.self_check",
        "map",
        "timing",
        "wire",
        "kernel.backend.sta",
    ])
    .with_codes(&[
        "OPT0001", "OPT0002", "OPT0003", "OPT0004", "OPT0005", "OPT0010", "OPT0011", "OPT0012",
        "OPT0013", "OPT0016", "OPT0017", "OPT0018", "OPT0021", "OPT0022",
        "OPT0023", "OPT0024", "OPT0028", "OPT0031", "OPT0032", "OPT0039", "OPT0040", "OPT0042",
        "OPT0071", "OPT0072", "OPT0073", "OPT0088", "OPT0090", "OPT0091", "APP1426", "TIM0419",
        "KRN0002", "KRN0003",
    ])
    .with_phases(&["build", "verify", "commit"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "every edit adds buffers and moves pins, and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for BufferTrees {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = None;
        let mut cx = Cx {
            db: subject.db_mut(),
            env,
        };
        sc_timing::ctx::note_first_scenario_in(&mut cx, "buffer_trees");
        require_committed(&cx.db.snapshot(), cx.db.id())?;
        let out = run_with(
            &mut cx,
            true,
            &mut Extra {
                repair: false,
                overlay_out: None,
                overlay_in: None,
                legalize_changed: false,
                trees_only: true,
                select: self.select,
                logical: false,
            },
        )?;
        self.out = Some(out);
        Ok(())
    }
}

/// The pass that takes inserted buffers out of a netlist and puts their loads back on the net of
/// the driver above them.
#[derive(Debug, Default)]
pub struct RemoveBuffers {
    /// Which buffers to take out.
    pub scope: ScopeParam,
    /// What the last run did.
    pub out: Option<RemovalOut>,
}

impl RemoveBuffers {
    /// The description of the pass. Its check is exempt: a removal keeps the function (a buffer
    /// is the identity), and its own independent check (`remove::verify`) runs in every run,
    /// because its counts come from it.
    pub const META: PassMeta = PassMeta::new(
        "remove_buffers",
        "Take out the buffer trees that design-rule repair inserted (`scope = marked`) or every plain buffer the guard leaves to the removal (`scope = all`)",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist], &[Fact::Netlist])
    .with_knobs(&["opt", "timing", "wire", "kernel.backend.sta", "run.self_check"])
    .with_codes(&[
        "OPT0003", "OPT0039", "OPT0040", "OPT0041", "OPT0090", "OPT0094", "OPT0095", "OPT0102",
        "OPT0103", "OPT0108", "OPT0109", "OPT0116", "TIM0108", "KRN0003",
    ])
    .with_phases(&["remove"])
    .with_facts(
        &[Fact::Library, Fact::Netlist],
        &[],
        &[Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "a removed buffer is the identity, and the removal checks its own edit in every run",
    });
}

impl Pass<NetlistSubject> for RemoveBuffers {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = None;
        let mut cx = Cx {
            db: subject.db_mut(),
            env,
        };
        self.out = Some(run_removal(&mut cx, self.scope)?);
        Ok(())
    }
}

/// The pass that takes the buffers out of every net on the committed placement and builds a
/// timing-driven buffer tree for each, level by level.
#[derive(Debug)]
pub struct Rebuffer {
    /// How a run names itself in its notes: `rebuffer` (the default) for `pass.run`, `opt.rebuffer`
    /// for the command.
    pub label: &'static str,
    /// What the last run did.
    pub out: Option<RebufferOut>,
}

impl Default for Rebuffer {
    fn default() -> Self {
        Rebuffer {
            label: "rebuffer",
            out: None,
        }
    }
}

impl Rebuffer {
    /// The description of the pass. Its check is exempt: every level strips the old buffers and
    /// builds the new trees in two transactions, and `run.self_check` runs the independent check
    /// of each (`OPT0094`, `OPT0004`).
    pub const META: PassMeta = PassMeta::new(
        "rebuffer",
        "Take out the buffers of every net on the committed placement and rebuild timing-driven buffer trees",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "opt.buffer",
        "opt.rebuffer",
        "synth",
        "run.self_check",
        "map",
        "timing",
        "wire",
        "kernel.backend.sta",
    ])
    .with_options(&[
        ("margin_ps", "opt.rebuffer.margin_ps"),
        ("isolate", "opt.rebuffer.isolate"),
        ("dp_sinks", "opt.buffer.dp_sinks"),
        ("wire", "timing.wire"),
        ("delay_calc", "timing.delay_calc"),
    ])
    .with_codes(&[
        "OPT0001", "OPT0002", "OPT0003", "OPT0004", "OPT0010", "OPT0011", "OPT0012", "OPT0013",
        "OPT0021", "OPT0022", "OPT0023", "OPT0028", "OPT0029", "OPT0030", "OPT0116", "OPT0094",
        "OPT0096", "OPT0097", "OPT0098", "OPT0090", "OPT0099", "OPT0100", "OPT0104", "OPT0105",
        "OPT0106", "OPT0107", "TIM0108", "TIM0401", "APP1426", "KRN0002", "KRN0003",
    ])
    .with_phases(&["read", "plan", "strip", "build", "sync"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "every edit strips buffers and builds trees, and run.self_check checks each of the two transactions of a level independently",
    });
}

impl Pass<NetlistSubject> for Rebuffer {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = None;
        let mut cx = Cx {
            db: subject.db_mut(),
            env,
        };
        self.out = Some(run_rebuffer(&mut cx, self.label)?);
        Ok(())
    }
}
