//! The diagnostic codes of clock tree building. Ranges: `CTS00xx` the checks and the build of
//! `cts.check` and `cts.build` (raised by `sc-app`), `CTS01xx` faults of the builder.

use craft_api::diag::{Code, CodeInfo};

/// `cts.cells` is empty.
pub const NO_CELLS: Code = Code::error("CTS0001");
/// A name of `cts.cells` is no cell of the library set.
pub const UNKNOWN_CELL: Code = Code::error("CTS0002");
/// A cell of `cts.cells` is not a buffer.
pub const NOT_A_BUFFER: Code = Code::error("CTS0003");
/// A cell of `cts.cells` is `dont_use`.
pub const DONT_USE: Code = Code::error("CTS0004");
/// No slew limit for the clock nets.
pub const NO_SLEW_LIMIT: Code = Code::error("CTS0005");
/// A cell of `cts.cells` has no capacitance limit.
pub const NO_CAP_LIMIT: Code = Code::error("CTS0006");
/// A cell of `cts.cells` has no area.
pub const NO_AREA: Code = Code::error("CTS0007");
/// Register clock pins that no clock tree reaches.
pub const UNCLOCKED: Code = Code::warning("CTS0008");
/// The repeaters already on the clock trees are taken out and built again.
pub const REBUILT: Code = Code::note("CTS0009");
/// The limits and the cell models a build uses.
pub const LIMITS: Code = Code::note("CTS0010");
/// Stages of the built trees above a limit under the model.
pub const OVER_LIMIT: Code = Code::warning("CTS0011");
/// No clock tree has a sink.
pub const NO_SINKS: Code = Code::error("CTS0012");
/// The netlist after the edit does not hold the built trees.
pub const SELF_CHECK: Code = Code::error("CTS0013");
/// The clock wire has no resistance or capacitance.
pub const NO_WIRE: Code = Code::error("CTS0014");
/// A generated clock gets its own tree, not balanced against its master.
pub const GENERATED: Code = Code::note("CTS0015");
/// The figures of a refinement.
pub const REFINED: Code = Code::note("CTS0016");
/// The timer gives no propagated latency at a buffer of a tree being refined.
pub const REFINE_NO_LATENCY: Code = Code::error("CTS0017");
/// The design has no register and no clock with a sink: no tree to build.
pub const NOTHING_TO_BUILD: Code = Code::note("CTS0018");
/// Inverters on a clock tree stay, so that their sinks keep their clock sense.
pub const KEPT_INVERTERS: Code = Code::note("CTS0019");
/// Buffers that the flow marks keep stay on a clock tree as gates of it.
pub const KEPT_BUFFERS: Code = Code::note("CTS0032");
/// The build does not use the skew groups, balance points and exceptions of the record.
pub const USER_DATA_UNUSED: Code = Code::note("CTS0033");
/// How far the buffers landed from their planned points.
pub const BUFFER_MOVES: Code = Code::note("CTS0020");
/// A buffer landed farther from its planned point than the bound.
pub const BUFFER_TOO_FAR: Code = Code::error("CTS0021");
/// Clock gates that take a stronger cell for the slew of their output stage.
pub const GATES_SIZED: Code = Code::note("CTS0022");
/// Clock gates whose output stage breaks the slew limit with their strongest cell.
pub const GATES_OVER_SLEW: Code = Code::warning("CTS0023");
// `CTS0024` (how far the buffers landed with the cells around them moved), `CTS0026` (a buffer
// placed with the cells around it too far from its point) and `CTS0027` (the resized clock gates
// placed on sites) are retired and never reused: the clock cells keep their points and the other
// cells give way (`CTS0028`, `CTS0029`).
/// The placement of the cells around the clock cells failed or was not legal; the clock cells
/// went to free sites.
pub const WINDOW_FELL_BACK: Code = Code::note("CTS0025");
/// The clock cells on the sites at their planned points, and the cells that moved to make room.
pub const CLOCK_CELLS_HELD: Code = Code::note("CTS0028");
/// A clock cell whose planned point has no site landed farther from it than the bound.
pub const CLOCK_CELL_TOO_FAR: Code = Code::error("CTS0029");
/// Clock gates that take a stronger cell to drive the tree below them with no root buffer.
pub const GATES_DRIVE_TREE: Code = Code::note("CTS0030");
/// The clock buffers of `cts.cells` measure slews between other thresholds.
pub const SLEW_THRESHOLDS_DIFFER: Code = Code::warning("CTS0031");
/// The design has a clock tree record, so `cts.annotate` has nothing to estimate.
pub const ANNOTATE_AFTER_TREE: Code = Code::error("CTS0034");
/// `cts.annotate` found no clock gate to store a latency for.
pub const NO_GATES_TO_ANNOTATE: Code = Code::note("CTS0035");
/// Clock gates whose latency an entry of another writer already fixes.
pub const ANNOTATION_KEPT: Code = Code::note("CTS0036");
/// `cts.annotate` could not legalise the copy of the placement that its trial tree is built on.
pub const TRIAL_NOT_LEGAL: Code = Code::error("CTS0037");

/// A fault of the builder.
pub const INTERNAL: Code = Code::error("CTS0101");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NO_CELLS,
        summary: "the clock cell list is empty",
        explanation: "Clock tree synthesis inserts only the cells that the knob `cts.cells` names. The library marks no cell for clock use, and a fallback to every buffer would put data-path cells with unequal rise and fall delays into the clock trees, so the list has no default. Set `cts.cells` to the clock buffers of the library, for sky130 the `clkbuf` cells. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_CELL,
        summary: "a clock cell is not in the library",
        explanation: "A name of `cts.cells` is no cell of the library set. The message names it. Check the spelling against the library. Severity: error.",
    },
    CodeInfo {
        code: NOT_A_BUFFER,
        summary: "a clock cell is not a buffer",
        explanation: "The tree builder inserts buffers only: a core cell with one signal input, one signal output whose function is the input, and one positive unate arc between them. A name of `cts.cells` is another cell, for example an inverter or a delay cell with more pins. The message names it and what it is. Severity: error.",
    },
    CodeInfo {
        code: DONT_USE,
        summary: "a clock cell is marked dont_use",
        explanation: "A cell of `cts.cells` carries the Liberty `dont_use` attribute, so no tool may insert it. The message names it. Take it out of the list. Severity: error.",
    },
    CodeInfo {
        code: NO_SLEW_LIMIT,
        summary: "the clock nets have no slew limit",
        explanation: "The tree builder sizes its stages to a slew limit: the tighter of `cts.max_slew_ps` and the Liberty `max_transition` of the output pins of the clock cells (else the library `default_max_transition`). The knob is unset and the library gives no transition limit for the named cell. Set `cts.max_slew_ps`. Severity: error.",
    },
    CodeInfo {
        code: NO_CAP_LIMIT,
        summary: "a clock cell has no capacitance limit",
        explanation: "The tree builder keeps the load of each buffer within the Liberty `max_capacitance` of its output pin (else the library `default_max_capacitance`). The library gives neither for the named cell. Severity: error.",
    },
    CodeInfo {
        code: NO_AREA,
        summary: "a clock cell has no area",
        explanation: "The build reports the area of the buffers it inserts. The library gives no area for the named cell of `cts.cells`. Severity: error.",
    },
    CodeInfo {
        code: UNCLOCKED,
        summary: "register clock pins that no clock tree reaches",
        explanation: "A clock pin of a register or latch is on no tree of the clocks of the constraints, so the build does not balance it. The message gives the count and the first pins. Check the clock definitions and the nets behind the clock ports. Severity: warning.",
    },
    CodeInfo {
        code: REBUILT,
        summary: "the repeaters of the clock trees are built again",
        explanation: "The clock trees already hold buffers or inverters (from synthesis or an earlier run). `cts.build` takes them out, as `cts.remove` does for owned repeaters, and builds the trees from their sinks. The message gives the count. Severity: note.",
    },
    CodeInfo {
        code: LIMITS,
        summary: "the limits and cell models of the build",
        explanation: "The note gives the slew limit with its source, the share of the limits a stage may use, the unit wire resistance and capacitance of the clock nets, and per clock cell the input capacitance, the capacitance limit and the straight-line delay and slew in the load that the build fitted to the timer's tables at the slew limit. Severity: note.",
    },
    CodeInfo {
        code: OVER_LIMIT,
        summary: "built stages above a limit",
        explanation: "Under the delay model of the build, some stages of the built trees are above the slew limit or some buffers above their capacitance limit: a cluster of one sink or a merge whose wire is too long for the strongest cell, or a buffer moved by legalisation. The message gives the counts and the worst slew. Severity: warning.",
    },
    CodeInfo {
        code: NO_SINKS,
        summary: "no clock tree has a sink",
        explanation: "The clocks of the constraints reach no register, gate or port in the netlist, so there is nothing to build. Severity: error.",
    },
    CodeInfo {
        code: SELF_CHECK,
        summary: "the edited netlist does not hold the built trees",
        explanation: "After the edit, `cts.build` traces the clock trees on the netlist again and compares them with the built trees: every sink must be reached once, behind the buffers the build made. A difference is a fault of the edit; nothing is committed. The message names the first difference. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: NO_WIRE,
        summary: "the clock wire has no resistance or capacitance",
        explanation: "The tree builder balances delays under the Elmore delay of the clock wires, from the unit resistance and capacitance of the timer's wire knobs (`wire.clock_*`, else the signal ones). They give a resistance or a capacitance of 0. Set the wire knobs of the kit. Severity: error.",
    },
    CodeInfo {
        code: GENERATED,
        summary: "a generated clock gets its own tree",
        explanation: "The tree of a generated clock starts at its source pin and is built apart from the tree of its master; its latency is not balanced against the master's. The message names the clock. Severity: note.",
    },
    CodeInfo {
        code: REFINED,
        summary: "what refinement did to the clock trees",
        explanation: "`cts.refine` times the trees with propagated clocks on the Steiner wire model, whatever `timing.clocks` and `timing.wire` say, and gives the figures before and after: the largest sink latency, the global skew with the bound the passes kept (`cts.refine.max_skew_ps`; -1 takes the skew at the start), the worst slew with its limit, the buffers and their area. Severity: note.",
    },
    CodeInfo {
        code: REFINE_NO_LATENCY,
        summary: "a clock buffer has no propagated latency",
        explanation: "`cts.refine` reads the propagated latency and slew of the clock at the input pin of every buffer of the clock tree record, and the timer gives none at the buffer the message names: no clock of the constraints reaches it, for example because the record names a tree that no `create_clock` drives. Check the constraints or adopt the trees again with `cts.adopt`. Severity: error.",
    },
    CodeInfo {
        code: NOTHING_TO_BUILD,
        summary: "the design has no clock tree to build",
        explanation: "The design has no register or latch clock pin, and no clock of the constraints reaches a sink: for example a combinational design timed against a virtual clock. `cts.build` records an empty list of trees and adds no buffer. A design with registers and no clock is `CTR0004` or `CTS0012` instead. Severity: note.",
    },
    CodeInfo {
        code: BUFFER_MOVES,
        summary: "how far the buffers landed from their planned points",
        explanation: "When the placement of the cells around the clock cells falls back (`CTS0025`), the clock cells of a build or a refinement go on the free sites nearest their planned points and the cells already placed stay where they are. The message gives how many clock cells landed elsewhere, the median and the largest rectilinear move and the buffer of the largest. A large move means little free room near the sinks: its stage has more wire than the build planned. `cts.max_buffer_move_um` sets a bound. Severity: note.",
    },
    CodeInfo {
        code: BUFFER_TOO_FAR,
        summary: "a buffer landed too far from its planned point",
        explanation: "When the placement of the cells around the clock cells falls back (`CTS0025`), the nearest free site for a clock cell is farther from its planned point than `cts.max_buffer_move_um`, so its stage has much more wire than the build planned. The cells already placed do not move for it. The message names the cell, its planned point and the free place. Raise the bound, or leave more room near the sinks with a lower `place.global.target_density` or a lower utilisation of the floorplan. Nothing is changed. Severity: error.",
    },
    CodeInfo {
        code: GATES_SIZED,
        summary: "clock gates take a stronger cell for the slew of their output",
        explanation: "With the new buffers of `cts.build` at their planned points, the stage of each clock gate (the gate driving the root of the tree below it, at the places of its loads) is estimated with the timer. A gate whose stage breaks the share `cts.limit_share` of the slew limit takes the smallest cell that can stand for it (the same pins, functions and sequential behaviour) and keeps the limit; it keeps its origin and is placed with the buffers (`CTS0028`). The message gives the count and the first gates with their old and new cell and the slew of the stage. Severity: note.",
    },
    CodeInfo {
        code: GATES_OVER_SLEW,
        summary: "clock gates break the slew limit with their strongest cell",
        explanation: "The output stage of these clock gates breaks the share `cts.limit_share` of the slew limit even with the strongest cell that can stand for the gate, or the gate is marked by `set_dont_touch`. The gate keeps that cell; the slew at the root of its tree stays above the limit. The message gives the count and the first gates with their cell and the slew of the stage. Leave room next to the gate for the buffer that drives the tree below it, or give the library a stronger clock gate. Severity: warning.",
    },
    CodeInfo {
        code: WINDOW_FELL_BACK,
        summary: "the clock cells went to free sites without moving other cells",
        explanation: "The clock cells of a build or a refinement take the sites at their planned points, and the cells they land on are placed again with the cells around them. That placement failed, or its result was not legal (the design was not legal before the build). The clock cells went to the nearest free sites instead and no other cell moved; `CTS0020` gives the moves. The message gives the reason. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_CELLS_HELD,
        summary: "the clock cells keep their planned points and the other cells make room",
        explanation: "The new buffers of `cts.build` and the clock gates it gives a wider cell take the site and row nearest their planned points, with only fixed objects, blockages, macros and the other clock cells as obstacles, so a clock stage has the wire the build planned. The cells they land on move: they and the cells around them are placed again inside a window, with every clock cell held. `cts.refine` places the cells of its passes the same way. The message gives how many clock cells took the site at their points and their median move (the snap to a site and row), how many moved farther than a row because their point has no site (a blockage, a macro, no row, another clock cell) with the largest move and its cell, and the moves of the other cells: count, median, 95th percentile and largest rectilinear move. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_CELL_TOO_FAR,
        summary: "a clock cell whose point has no site landed too far from it",
        explanation: "A clock cell has no site at its planned point (a blockage, a macro, no row, another clock cell), and the nearest site clear of fixed objects and the other clock cells is farther than `cts.max_buffer_move_um`, so its stage has much more wire than the build planned. The message names the cell, its planned point and its place. Raise the bound, or keep blockages and macros away from the sinks. Nothing is changed. Severity: error.",
    },
    CodeInfo {
        code: SLEW_THRESHOLDS_DIFFER,
        summary: "the clock buffers measure slews between other thresholds",
        explanation: "The wire slew of the clock model is one number for all cells of `cts.cells`: the growth of the slew of an RC wire between the slew thresholds of the sink pin. The input pins of these cells have other slew thresholds (their own, or those of their Liberty file), so the model takes those of the first cell. The message names the cells and the thresholds. Use cells of one threshold set. Severity: warning.",
    },
    CodeInfo {
        code: GATES_DRIVE_TREE,
        summary: "clock gates take a stronger cell to drive their tree with no root buffer",
        explanation: "The build drives the tree below a clock gate from the gate itself where the gate, or a stronger cell that can stand for it (the same pins, functions and sequential behaviour), drives the top of that tree within the share `cts.limit_share` of the slew and capacitance limits and the sinks below get less latency than with a buffer at the gate output. The smallest such cell is taken, never the strongest, which stays in reserve for the stage at the places of its loads (`CTS0022`). These gates took a stronger cell for it; the message gives the count and the first gates with their old and new cell and the slew of the stage at the places of its loads. Severity: note.",
    },
    CodeInfo {
        code: KEPT_INVERTERS,
        summary: "inverters on a clock tree stay for the clock sense of their sinks",
        explanation: "Sinks behind an odd number of the inverters of a clock tree need the inverted clock, and the build inserts buffers only. The topmost inverter with such a sink below it stays and works as a gate: its output starts a tree of its own, whose latency plus the delay of the inverter is balanced in the tree above against the sinks of the true sense. The other repeaters are built again. The message gives the count and the first inverters. Severity: note.",
    },
    CodeInfo {
        code: KEPT_BUFFERS,
        summary: "buffers marked keep on a clock tree stay as gates",
        explanation: "A buffer that the flow marks keep stays on the clock tree: the build cannot take it out and must not size it away. The flow marks a buffer keep where a constraint names a pin of a scope that synthesis dissolved (a boundary buffer). The buffer works as a gate: it ends the tree above and its output starts a tree of its own, which is built first; the latency of that tree plus the delay of the buffer is balanced in the tree above. The cell of the buffer is not changed. The message gives the count and the first outputs. Severity: note.",
    },
    CodeInfo {
        code: USER_DATA_UNUSED,
        summary: "the build does not use the skew groups, balance points and exceptions",
        explanation: "The clock tree record holds skew groups (`cts.group`), balance points (`cts.balance_point`) or exceptions (`cts.exclude`). `cts.build` does not read them: the trees are the same with and without them, every sink of a tree is balanced with the others, and no pin gets the latency of its balance point. The data stays in the record. The message names the groups and pins, the first four of each kind. Severity: note.",
    },
    CodeInfo {
        code: ANNOTATE_AFTER_TREE,
        summary: "the design has a clock tree, so there is no latency to estimate",
        explanation: "`cts.annotate` estimates the clock arrival at the clock gates before the clock tree exists. The design has a clock tree record, and the timer reads the propagated latency of a tree before any annotation, so the values would have no effect. Remove the tree (`cts.remove`) to estimate again, or leave the arrivals to the timer. Nothing is changed. Severity: error.",
    },
    CodeInfo {
        code: NO_GATES_TO_ANNOTATE,
        summary: "no clock gate to store a latency for",
        explanation: "`cts.annotate` stores a latency at the clock pin of each clock gate that a clock of the constraints reaches. The design has no such clock gate: it has no clock, only virtual clocks, or no gate in a clock network. The entries of the writer estimate that an earlier run stored are taken out, and nothing else changes. Severity: note.",
    },
    CodeInfo {
        code: ANNOTATION_KEPT,
        summary: "clock gates keep the latency another writer gave them",
        explanation: "The table of latency annotations has an entry of the writer schedule or user for the clock gate pin, clock, edge and kind that `cts.annotate` would store. The entry of the other writer stays, and the estimate for that key is not stored. The message gives the number of gates. Severity: note.",
    },
    CodeInfo {
        code: TRIAL_NOT_LEGAL,
        summary: "the placement cannot be legalised for the trial tree",
        explanation: "`cts.annotate` builds its trial tree on a legalised copy of the placement, made as `place.legalize` with scope `all` makes it, and the model of the placement or the legaliser refused it: the design has no row, no row segment fits a cell, a movable object taller than a row is not legal, or the rows overlap. The message gives the code and the text of the legaliser. The design is not changed. Give the design rows with room for its cells (`floorplan.init`), or run `place.legalize` and read its diagnostic. Severity: error.",
    },
    CodeInfo {
        code: INTERNAL,
        summary: "a fault of the tree builder",
        explanation: "The tree builder reached a state its rules exclude, for example two merging regions that do not meet. The message names it. Report it with the design. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_valid_and_end_with_their_severity() {
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid() && name.starts_with("CTS"), "{name}");
            let sev = match c.severity() {
                craft_api::diag::Severity::Error => "Severity: error.",
                craft_api::diag::Severity::Warning => "Severity: warning.",
                craft_api::diag::Severity::Note => "Severity: note.",
            };
            assert!(c.explanation.ends_with(sev), "{name}");
        }
    }
}
