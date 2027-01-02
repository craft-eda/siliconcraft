//! The passes `logical_trees`, `buffer_trial`, `buffer_trees`, `remove_buffers` and `rebuffer` on a
//! netlist, on the contract of `craft-pass`.
//!
//! `logical_trees` builds the trees of the nets chosen by `select` before any placement, every
//! sink at its driver. `buffer_trial` builds the trees of the nets at the threshold on a trial
//! placement of its own and repairs the design rules there, committing the netlist only.
//!
//! `buffer_trees` builds the buffer trees of the nets chosen by `select` on the committed
//! placement and nothing else (the body of `buffer.rs` with `Extra { repair: false,
//! trees_only: true }`). `remove_buffers` takes out the inserted buffers (`scope = marked`) or
//! every plain buffer the guard leaves to the removal (`scope = all`) and checks its own edit
//! (`remove::verify`), because its counts come from that check. Both take the database and the
//! environment of the runner, so `pass.run` on a netlist text, the stage `optimize` of a flow and
//! the tests call the same code.

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::{Cx, Env};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::NetlistSubject;

use crate::hooks::{LogicalFault, armed};

use super::buffer::{
    BufferOut, Extra, Select, TrialDefWriter, require_committed, run as run_trial, run_with,
};
use super::rebuffer::{RebufferOut, run as run_rebuffer};
use super::remove::{RemovalOut, ScopeParam, run_removal};

/// The pass that builds the buffer trees of the nets chosen by `select` before any placement:
/// every sink is taken at its driver and loads are the sum of the pin capacitances.
#[derive(Debug)]
pub struct LogicalTrees {
    /// Which nets get a tree (`stage` by default).
    pub select: Select,
    /// What the last run did.
    pub out: Option<BufferOut>,
}

impl Default for LogicalTrees {
    fn default() -> Self {
        LogicalTrees {
            select: if armed(LogicalFault::DefaultThreshold) {
                Select::Threshold
            } else {
                Select::Stage
            },
            out: None,
        }
    }
}

impl LogicalTrees {
    /// The description of the pass. Its check is exempt: every edit adds buffers and moves pins,
    /// and `run.self_check` runs the independent check of the edit (`OPT0004`).
    pub const META: PassMeta = PassMeta::new(
        "logical_trees",
        "Build the buffer trees of the nets one stage of the largest buffer cannot carry, before placement",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist], &[Fact::Netlist])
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
    .with_options(&[
        ("threshold", "timing.hfn.threshold"),
        ("max_fanout", "opt.max_fanout"),
    ])
    .with_codes(&[
        "OPT0090", "OPT0091", "APP1426", "OPT0001", "OPT0002", "DB0225", "OPT0004", "OPT0005", "OPT0141", "OPT0150", "OPT0297",
        "OPT0010", "OPT0011", "OPT0012", "OPT0013", "OPT0015", "OPT0016", "OPT0110", "OPT0017", "OPT0018", "OPT0300", "OPT0301", "OPT0302",
        "OPT0021", "OPT0022", "OPT0023", "OPT0024", "OPT0028", "OPT0031", "OPT0032", "OPT0039",
        "OPT0040", "OPT0088", "OPT0089", "KRN0002", "KRN0003",
    ])
    .with_phases(&["build", "verify", "commit"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints],
        &[],
        &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "every edit adds buffers and moves pins, and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for LogicalTrees {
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
        sc_timing::ctx::note_first_scenario_in(&mut cx, "logical_trees");
        let out = run_with(
            &mut cx,
            false,
            &mut Extra {
                repair: false,
                overlay_out: None,
                overlay_in: None,
                trees_only: true,
                select: self.select,
                logical: true,
                unit: None,
            },
        )?;
        self.out = Some(out);
        Ok(())
    }
}

/// The pass that builds the buffer trees of the nets at the threshold on a trial placement of
/// its own and repairs the design rules on it. Nothing of the placement is committed.
#[derive(Default)]
pub struct BufferTrial {
    /// The file the trial placement is written to, and the writer of it (the DEF writer is in a
    /// command crate). The stage `buffer` of `synthesize` sets it; the pass has no option for it.
    pub def_out: Option<(String, TrialDefWriter<'static>)>,
    /// What the last run did.
    pub out: Option<BufferOut>,
}

impl std::fmt::Debug for BufferTrial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BufferTrial")
            .field("def_out", &self.def_out.as_ref().map(|(p, _)| p))
            .field("out", &self.out)
            .finish()
    }
}

impl BufferTrial {
    /// The description of the pass. Its check is exempt: every edit adds buffers, moves pins and
    /// resizes drivers, and `run.self_check` runs the independent check of each edit (`OPT0004`).
    pub const META: PassMeta = PassMeta::new(
        "buffer_trial",
        "Build buffer trees for the high-fanout nets on a trial placement and repair the design rules there",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "opt.buffer",
        "synth",
        "run.self_check",
        "map",
        "timing",
        "wire",
        "place.global",
        "place.mlg",
        "kernel.backend.place",
        "kernel.backend.sta",
    ])
    .with_options(&[
        ("threshold", "timing.hfn.threshold"),
        ("max_fanout", "opt.max_fanout"),
        ("mode", "opt.buffer.mode"),
        ("topology", "opt.buffer.topology"),
        ("timing_trees", "opt.buffer.timing_trees"),
        ("gain_trees", "opt.buffer.gain_trees"),
        ("gain_fanout", "opt.buffer.gain_fanout"),
        ("site", "synth.wire.site"),
        ("io_layers_horizontal", "synth.wire.io_layers_horizontal"),
        ("io_layers_vertical", "synth.wire.io_layers_vertical"),
        ("setup", "opt.buffer.setup"),
    ])
    .with_codes(&[
        "OPT0090", "OPT0091", "APP1426", "OPT0001", "OPT0002", "DB0225", "OPT0004", "OPT0005", "OPT0141", "OPT0150", "OPT0297",
        "OPT0010", "OPT0011", "OPT0012",
        "OPT0013", "OPT0014", "OPT0015", "OPT0016", "OPT0110", "OPT0017", "OPT0018", "OPT0300", "OPT0301", "OPT0302", "OPT0020", "OPT0021",
        "OPT0022", "OPT0023", "OPT0024", "OPT0028", "OPT0029", "OPT0030", "OPT0031", "OPT0032",
        "OPT0036", "OPT0037", "OPT0038", "OPT0039", "OPT0040",
        "OPT0045", "DEF0201", "DEF0202", "DEF0203", "DEF0205", "DEF0206", "DEF0207", "DEF0208",
        "DEF0210", "DEF0211", "DEF0212", "FLP0010", "FLP0040", "FLP0045", "FLP0173", "FLP0048",
        "IO0002", "TIM0419", "KRN0002", "KRN0003", "OPT0025", "OPT0026", "OPT0027",
        "OPT0044", "OPT0117", "OPT0119", "OPT0128", "OPT0129", "OPT0130", "OPT0134", "OPT0135",
        "OPT0123", "OPT0125", "OPT0126", "OPT0142", "OPT0143", "OPT0144", "OPT0148", "OPT0231", "OPT0152", "OPT0153", "OPT0094", "OPT0116", "OPT0151",
        "OPT0238", "OPT0239", "OPT0240", "DB0229", "DB0230", "DB0231", "DB0232",
    ])
    .with_phases(&[
        "build", "verify", "commit", "repair", "rules", "read", "edit", "sync", "update", "clamp",
        "paths", "undo", "unit_boundary", "unit_frames", "unit_top", "unit_rules", "unit_blocks",
        "unit_write_back", "unit_reread",
    ])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints],
        &[],
        &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "every edit adds buffers, moves pins and resizes drivers, and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for BufferTrial {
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
        sc_timing::ctx::note_first_scenario_in(&mut cx, "buffer_trial");
        let def = self.def_out.as_ref().map(|(f, w)| (f.as_str(), *w));
        self.out = Some(run_trial(&mut cx, false, false, def)?);
        Ok(())
    }
}

/// The pass that builds the buffer trees of the high-fanout nets of a placed netlist.
#[derive(Debug, Default)]
pub struct BufferTrees {
    /// Which nets get a tree.
    pub select: Select,
    /// The command raised the note of the first scenario (`APP1426`), so the pass does not.
    pub scenario_noted: bool,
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
        "OPT0001", "OPT0002", "DB0225", "OPT0004", "OPT0005", "OPT0141", "OPT0150", "OPT0297", "OPT0010", "OPT0011", "OPT0012",
        "OPT0013", "OPT0016", "OPT0110", "OPT0017", "OPT0018", "OPT0300", "OPT0301", "OPT0302", "OPT0021", "OPT0022",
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
        if !self.scenario_noted {
            sc_timing::ctx::note_first_scenario_in(&mut cx, "buffer_trees");
        }
        require_committed(&cx.db.snapshot(), cx.db.id())?;
        let out = run_with(
            &mut cx,
            true,
            &mut Extra {
                repair: false,
                overlay_out: None,
                overlay_in: None,
                trees_only: true,
                select: self.select,
                logical: false,
                unit: None,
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
        "DB0225", "OPT0039", "OPT0040", "OPT0041", "OPT0090", "OPT0094", "OPT0095", "OPT0102",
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
    /// How a run names itself in its notes: `rebuffer` (the default) for `pass.run`, `optimize`
    /// for its phase `rebuffer`.
    pub label: &'static str,
    /// The command raised the note of the first scenario (`APP1426`), so the pass does not.
    pub scenario_noted: bool,
    /// What the last run did.
    pub out: Option<RebufferOut>,
}

impl Default for Rebuffer {
    fn default() -> Self {
        Rebuffer {
            label: "rebuffer",
            scenario_noted: false,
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
        ("isolate", "opt.rebuffer.isolate"),
        ("failing_only", "opt.rebuffer.failing_only"),
        ("area_bound", "opt.rebuffer.area_bound"),
        ("dp_sinks", "opt.buffer.dp_sinks"),
        ("wire", "timing.wire"),
        ("delay_calc", "timing.delay_calc"),
    ])
    .with_codes(&[
        "OPT0001", "OPT0002", "DB0225", "OPT0004", "OPT0010", "OPT0011", "OPT0012", "OPT0013",
        "OPT0021", "OPT0022", "OPT0023", "OPT0028", "OPT0029", "OPT0030", "OPT0116", "OPT0094",
        "OPT0096", "OPT0097", "OPT0098", "OPT0090", "OPT0099", "OPT0100", "OPT0104", "OPT0105",
        "OPT0106", "OPT0107", "OPT0140", "OPT0145", "OPT0146", "TIM0108", "TIM0401", "APP1426",
        "KRN0002", "KRN0003",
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
        if !self.scenario_noted {
            sc_timing::ctx::note_first_scenario_in(&mut cx, self.label);
        }
        self.out = Some(run_rebuffer(&mut cx, self.label, false, None)?);
        Ok(())
    }
}
