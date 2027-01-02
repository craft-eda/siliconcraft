//! The diagnostic codes of the commands of this crate (prefix `APP`, shared with `sc-app`).

use craft_api::diag::{Code, CodeInfo};

/// The stage `lower` could not map the logic that the scan structures cover.
pub const SCAN_AREA_FAILED: Code = Code::note("APP1451");
/// `synthesize` got a `from` stage that comes after its `to` stage.
pub const SYNTHESIZE_RANGE: Code = Code::error("APP1460");
/// `synthesize` got a `from` and `to` window that holds no stage of the pipeline it runs.
pub const SYNTHESIZE_EMPTY: Code = Code::error("APP1461");
/// `synthesize` names the pass `scan` in a pipeline while its `scan` is off.
pub const SYNTHESIZE_SCAN_OFF: Code = Code::error("APP1462");
/// `synthesize` got `scan_ports` while its `scan` is off.
pub const SYNTHESIZE_PORTS_WITHOUT_SCAN: Code = Code::error("APP1463");
/// `synthesize` got `def_out` and its window runs no `buffer` stage.
pub const SYNTHESIZE_DEF_WITHOUT_BUFFER: Code = Code::error("APP1464");
/// The stage `remap` of `synthesize` did not run because the pipeline of the step leaves out the
/// pass `remap_timing`.
pub const SYNTHESIZE_REMAP_LEFT_OUT: Code = Code::note("APP1452");
/// The stage `logical_trees` of `synthesize` did not run because the pipeline of the step leaves
/// out the pass `logical_trees`.
pub const SYNTHESIZE_LOGICAL_TREES_LEFT_OUT: Code = Code::note("APP1467");
/// The stage `buffer` of `synthesize` did not run because the pipeline of the step leaves out the
/// pass `buffer_trial`.
pub const SYNTHESIZE_BUFFER_LEFT_OUT: Code = Code::note("APP1468");
/// The stage `uniquify` made copies of the modules that several instances share, and says why.
pub const UNIQUIFY_COPIES_MADE: Code = Code::note("APP1473");
/// The stage `uniquify` kept the blocks that several instances share as units.
pub const UNIQUIFY_UNITS_KEPT: Code = Code::note("APP1474");
/// `synth.report_clock_gating` found no top module in the design.
pub const CLOCK_REPORT_NO_TOP: Code = Code::error("APP1475");
/// `synth.report_clock_gating` did not trace the flops of a module that several instances share.
pub const CLOCK_REPORT_SHARED: Code = Code::warning("APP1476");
/// `synth.report_clock_gating` found no library set in the design.
pub const CLOCK_REPORT_NO_LIBS: Code = Code::error("APP1477");
/// `synth.report_clock_gating` could not decide some nets on flop clocks.
pub const CLOCK_REPORT_UNDECIDED: Code = Code::warning("APP1478");
/// A clock source of the constraints is no root that the trace can stop at.
pub const CLOCK_REPORT_SOURCE_NO_ROOT: Code = Code::note("APP1479");
/// `synth.report_clock_gating` did not trace any flop: the clock sources of the constraints are unknown because the netlist has shared modules.
pub const CLOCK_REPORT_SOURCES_UNKNOWN: Code = Code::warning("APP1480");
/// Tie cells were added to a placed design and are unplaced.
pub const TIE_UNPLACED: Code = Code::note("APP0904");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SCAN_AREA_FAILED,
        summary: "the area of the scan structures could not be measured",
        explanation: "With `synth.word.scan_area` on, the stage `lower` maps the logic that the chains and prefix patterns of the Word IR cover, alone and with the area map of the flow, to report its area. The scratch circuit or the map failed; the message gives the reason. The areas are left out of the output and the lowering is not affected. Severity: note.",
    },
    CodeInfo {
        code: UNIQUIFY_COPIES_MADE,
        summary: "the stage `uniquify` made copies of the modules that several instances share",
        explanation: "A design with a module that several instances share keeps the sharing when each such module is a block (`design.block`), no block lies in another block, and the block constraints and the exchange of the port times carry the design. Otherwise the stage gives each instance a module of its own, so that the later stages edit each one. The message names the reason: a shared module that is no block (`OPT0235`), a block in a block (`OPT0237`), the code of the constraint or exchange refusal (for example `TIM0836` to `TIM0844`, `TIM0829`, `DB0225`), `scan` on, `buffering` or `opt.buffer.topology` `logical`, more than one scenario, no library set, `opt.buffer.setup` on, `def_out` given, `timing.buffered` `on`, or `copy_blocks` given. The copies are the result, not an error. Severity: note.",
    },
    CodeInfo {
        code: UNIQUIFY_UNITS_KEPT,
        summary: "the stage `uniquify` kept the shared blocks as units",
        explanation: "Every module that several instances share is a block, the constraints of each block and the exchange of the port times carry the design, and no choice of the step needs copies, so the stage makes no copy. The message gives the number of blocks and, for each, the module and its instances. The later stages edit and time each block once, with the top and its block instances as footprints. Severity: note.",
    },
    CodeInfo {
        code: SYNTHESIZE_RANGE,
        summary: "the `from` stage of `synthesize` comes after its `to` stage",
        explanation: "`synthesize` runs the stages of its pipeline from the stage `from` to the stage `to`, in the order of the pipeline. The `from` stage of the step comes after its `to` stage, so no stage would run. The message names both. Give `from` a stage that is not after `to`, or leave one of them out. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYNTHESIZE_EMPTY,
        summary: "the window of `synthesize` holds no stage",
        explanation: "`synthesize` runs the stages from `from` to `to` that the choice of `buffering` and of `scan` includes (the stage `scan` runs only with `scan` on, and the stage `uniquify` runs only when `from` or `to` names it). The window holds none of them, for example `from` and `to` both name a stage that `buffering` leaves out, so nothing would run and the step would end without a result. The message names the window and `buffering`. Widen the window or change `buffering`. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYNTHESIZE_SCAN_OFF,
        summary: "the pipeline of `synthesize` names the pass `scan` and `scan` is off",
        explanation: "The `pipeline` of the step names the pass `scan`, but the parameter `scan` of `synthesize` is off, so the map would not be test-ready and the chains could not be stitched. Set `scan` or leave the pass out of the pipeline. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYNTHESIZE_PORTS_WITHOUT_SCAN,
        summary: "`synthesize` got `scan_ports` and `scan` is off",
        explanation: "The parameter `scan_ports` names test ports for the pass `scan`, which runs only when the parameter `scan` is on. Names that nothing reads are refused, not ignored. Set `scan` or drop `scan_ports`. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYNTHESIZE_DEF_WITHOUT_BUFFER,
        summary: "`synthesize` got `def_out` and its window runs no `buffer` stage",
        explanation: "The parameter `def_out` names the DEF file of the trial placement that the stage `buffer` ends on. The window of the step (`buffering`, `from` and `to`) runs no `buffer` stage, so no placement is made and nothing would write the file. A file that nothing writes is refused, not ignored. Run the stage (`buffering` `full`, with a window that includes `buffer`) or drop `def_out`. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYNTHESIZE_REMAP_LEFT_OUT,
        summary: "the pipeline of `synthesize` leaves out the pass `remap_timing`, so the stage `remap` did not run",
        explanation: "The stage `remap` of `synthesize` runs the pass `remap_timing`. The `pipeline` of the step names the netlist passes but not `remap_timing`, so the stage ran nothing and the output has no `remap` entry. Name the pass in the pipeline to run it, or turn `opt.remap_timing.enabled` off to have it report that it is off. The design is as it was. Severity: note.",
    },
    CodeInfo {
        code: SYNTHESIZE_LOGICAL_TREES_LEFT_OUT,
        summary: "the pipeline of `synthesize` leaves out the pass `logical_trees`, so the stage `logical_trees` did not run",
        explanation: "The stage `logical_trees` of `synthesize` (with `buffering` `logical`) runs the pass `logical_trees`. The `pipeline` of the step names the netlist passes but not `logical_trees`, so the stage ran nothing and the output has no `logical_trees` entry. Name the pass in the pipeline to run it. The design is as it was. Severity: note.",
    },
    CodeInfo {
        code: SYNTHESIZE_BUFFER_LEFT_OUT,
        summary: "the pipeline of `synthesize` leaves out the pass `buffer_trial`, so the stage `buffer` did not run",
        explanation: "The stage `buffer` of `synthesize` (with `buffering` `full`) runs the pass `buffer_trial`. The `pipeline` of the step names the netlist passes but not `buffer_trial`, so the stage ran nothing and the output has no `buffer` entry. Name the pass in the pipeline to run it. The design is as it was. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_REPORT_NO_TOP,
        summary: "the design has no top module, so the clock gating cannot be reported",
        explanation: "`synth.report_clock_gating` follows the clock of each flop up to a top input and needs the top module of the design. Set the top with `elaborate` or read a netlist that has one. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: CLOCK_REPORT_SHARED,
        summary: "`synth.report_clock_gating` did not trace the flops of a module that several instances share",
        explanation: "The clock of a flop in a module with several instances differs by instance, and the trace goes up through one parent only. The flops of such a module are counted in `unanalysed_bits` and are in no gating level. The message gives the number of flop bits. Give each instance its own module (the stage `uniquify`) to count them. Severity: warning.",
    },
    CodeInfo {
        code: CLOCK_REPORT_NO_LIBS,
        summary: "the design has no library set, so the clock gating cannot be reported",
        explanation: "`synth.report_clock_gating` reads the clock-gate and flop cells of the library set to follow the clocks. Run `lib.load` first. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: CLOCK_REPORT_UNDECIDED,
        summary: "`synth.report_clock_gating` could not decide some nets on flop clocks",
        explanation: "While it follows a clock, the command asks the solver whether a net is constant, within `sat.inproc_conflicts` conflicts. Some nets were not decided, so a flop behind one may be counted in `not_traced_bits` and not in a gating level. The message gives the number of nets and the output has it as `undecided_nets`. Raise `sat.inproc_conflicts` to decide more of them. Severity: warning.",
    },
    CodeInfo {
        code: CLOCK_REPORT_SOURCES_UNKNOWN,
        summary: "`synth.report_clock_gating` did not trace any flop: the clock sources of the constraints are unknown",
        explanation: "Some clock source of the constraints is not a top port, so the command needs the pins that the sources name, and finds them in a flat view of the netlist. A module that several instances share has no flat view (`DB0225`), so the pins are unknown and so is where each clock trace ends. The command does not fall back to the top ports. Every flop bit is counted in `unanalysed_bits`, left out of the denominator of `gated_share`, and the message gives the number. Give each instance its own module (the stage `uniquify`) to trace the flops. Severity: warning.",
    },
    CodeInfo {
        code: CLOCK_REPORT_SOURCE_NO_ROOT,
        summary: "a clock source of the constraints is no root that the trace can stop at",
        explanation: "A `create_clock` source or a `create_generated_clock` target was found, but it is neither a top input port, nor an output pin of a cell, nor a pin of a module instance that is still in the netlist: an input pin of a cell, an output or bidirectional port, or a pin of a hierarchy that a flatten removed. The trace stops only at those, so this source is no root. The message gives the mode, the name and the place in the file. Severity: note.",
    },
    CodeInfo {
        code: TIE_UNPLACED,
        summary: "tie cells are unplaced in a placed design",
        explanation: "The stage `ties` added tie cells to a design that has placed instances. The new cells have no position, so the placement is no longer complete and the `placed` fact no longer holds. Place or legalise the design again. The message gives the number of cells. Severity: note.",
    },
];
