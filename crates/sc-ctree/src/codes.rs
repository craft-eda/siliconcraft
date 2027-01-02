//! The diagnostic codes of this crate. Ranges: `CTR00xx` adoption and the record,
//! `CTR01xx` the transaction hooks and other reasons a record is dropped, `CTR02xx` removal,
//! `CTR03xx` the user data and the report.

use craft_api::diag::{Code, CodeInfo};

/// The design is not flat: the record needs the cells in one top module.
pub const NOT_FLAT: Code = Code::error("CTR0001");
/// A clock source is a pin that drives no net.
pub const ROOT_NO_NET: Code = Code::error("CTR0002");
/// The trace of a clock tree reached one net twice.
pub const TRACE_LOOP: Code = Code::error("CTR0003");
/// No clock of the constraints has a source in the design.
pub const NO_CLOCK: Code = Code::error("CTR0004");
/// A clock without a source pin or port has no tree.
pub const VIRTUAL_CLOCK: Code = Code::note("CTR0005");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("CTR0006");
/// The nodes a trace found do not form a tree.
pub const NOT_A_TREE: Code = Code::error("CTR0007");
/// Two adopted trees share a node or a driven net.
pub const TREES_MEET: Code = Code::error("CTR0008");
/// A clock on an output port has no tree.
pub const OUTPUT_PORT_CLOCK: Code = Code::note("CTR0009");
/// Every clock with a source is on an output port.
pub const ONLY_OUTPUT_PORTS: Code = Code::error("CTR0010");

/// The record was dropped: an edit that the hooks cannot express.
pub const DROPPED_EDIT: Code = Code::note("CTR0101");
/// The record was dropped: a placement command moved the sinks.
pub const DROPPED_PLACEMENT: Code = Code::note("CTR0102");
/// The record was dropped: a compaction dropped a row the record names.
pub const DROPPED_COMPACTION: Code = Code::note("CTR0103");
/// The record was dropped: the design lost its library set.
pub const DROPPED_NO_LIBRARY: Code = Code::note("CTR0104");
/// The record was dropped: a kernel limit stopped the hook.
pub const DROPPED_KERNEL: Code = Code::note("CTR0105");
/// The record was dropped: the trace of an edited tree gave no tree.
pub const DROPPED_NOT_A_TREE: Code = Code::note("CTR0106");

/// The design has no clock tree to work on.
pub const NO_TREE: Code = Code::error("CTR0201");
/// Removing the repeaters would invert the clock at a sink.
pub const ODD_INVERTERS: Code = Code::error("CTR0202");

/// A pin or port that the user data names is not in the design.
pub const UNKNOWN_PIN: Code = Code::error("CTR0301");
/// A number of the user data is not finite.
pub const BAD_NUMBER: Code = Code::error("CTR0302");
/// The report has no latency or skew: the design has no constraints.
pub const NO_LATENCY: Code = Code::note("CTR0303");
/// The report has no tree: the record holds none.
pub const REPORT_NO_TREES: Code = Code::note("CTR0306");
/// A skew group name is empty or a group lists no pin.
pub const BAD_GROUP: Code = Code::error("CTR0304");
/// The report has no latency or skew: the timer cannot be built or updated.
pub const NO_TIMER: Code = Code::note("CTR0305");
/// The report is asked for a tree, a node of a tree or of a network (also one named by `expand`
/// or `collapse` of a cut), that does not exist.
pub const REPORT_SCOPE: Code = Code::error("CTR0307");
/// A parameter of the report is out of range.
pub const REPORT_PARAM: Code = Code::error("CTR0308");
/// Parameters of the report that do not go together.
pub const REPORT_COMBO: Code = Code::error("CTR0309");
/// The clocks of a tree are ideal at its sinks.
pub const IDEAL_CLOCKS: Code = Code::note("CTR0310");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NOT_FLAT,
        summary: "the design is not flat",
        explanation: "The clock tree record names the cells of one top module. The design has no top module, or an instance of the top module is an instance of a module. Run `design.flatten` first. The message names the first such instance. Severity: error.",
    },
    CodeInfo {
        code: ROOT_NO_NET,
        summary: "a clock source drives no net",
        explanation: "A clock of the constraints is defined on a pin or port that is not on a net, or on an input pin of a cell, which drives nothing. A tree starts at the net that its source drives. The message names the clock and the pin. Severity: error.",
    },
    CodeInfo {
        code: TRACE_LOOP,
        summary: "a clock tree reaches one net twice",
        explanation: "The trace of a clock tree follows nets through buffers and inverters. It reached a net that it had already passed, so the buffers form a loop. The message names the net and the clock. Severity: error.",
    },
    CodeInfo {
        code: NO_CLOCK,
        summary: "no clock has a source in the design",
        explanation: "`cts.adopt` derives a tree for each clock that is defined on a pin or port. The constraints define no clock, or only virtual clocks. Read constraints with `create_clock` on a port or pin. Severity: error.",
    },
    CodeInfo {
        code: VIRTUAL_CLOCK,
        summary: "a virtual clock has no tree",
        explanation: "A clock of the constraints has no source pin or port, so it has no tree in the netlist. The message names the clock. Severity: note.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "the design has no library set",
        explanation: "The record tells buffers, inverters, clock gates and registers apart by their library cells, and places nodes at their library pins. Load a library set first. Severity: error.",
    },
    CodeInfo {
        code: NOT_A_TREE,
        summary: "the nodes of a trace do not form a tree",
        explanation: "The trace of a clock tree found nodes that do not form a tree: one load twice under a node, or a node the root does not reach. The trace guards against both, so this is a fault of the trace. The message names the clock and the rule. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: TREES_MEET,
        summary: "two clock trees share a node or a net",
        explanation: "`cts.adopt` traced two trees that share a pin, a port or a driven net, for example a buffer of one clock that drives the net of another. A record holds each object in one tree. The message names the rule. Severity: error.",
    },
    CodeInfo {
        code: OUTPUT_PORT_CLOCK,
        summary: "a clock on an output port has no tree",
        explanation: "A clock of the constraints is defined on an output port, for example a generated clock that names the clock pin of an off-chip device. The port is a load of its net: the cell that drives the net is not behind the port, so the port starts no tree. The clock still times the paths that name it. The message names the clock and the port. Severity: note.",
    },
    CodeInfo {
        code: ONLY_OUTPUT_PORTS,
        summary: "every clock with a source is on an output port",
        explanation: "`cts.adopt` derives a tree for each clock that is defined on a pin or port that drives a net. Every clock of the constraints that has a source is defined on an output port, so no tree starts anywhere. Read constraints with `create_clock` on the input port or the pin that drives the clock network. Severity: error.",
    },
    CodeInfo {
        code: DROPPED_EDIT,
        summary: "the clock tree record was dropped by an edit it cannot follow",
        explanation: "A transaction changed a clock tree in a way the hooks of the record cannot express: a clock gate, or a plain gate that leads to a clock pin, was put on a clock net or left a tree, a plain gate on a clock net now leads to a clock pin or no longer does, a clock source stopped driving its net, the buffers of a tree now form a loop (the trace reaches a net twice), or two trees were joined (they share a pin, a port or a driven net). The record no longer holds the trees and the fact `clock_tree` is lost; the cells stay in the netlist. The message names the cell or pin. Run `cts.adopt` to derive the record again. Severity: note.",
    },
    CodeInfo {
        code: DROPPED_PLACEMENT,
        summary: "the clock tree record was dropped by placement",
        explanation: "Global placement, detailed placement and legalisation of every cell move the sinks of the clock trees, so the trees no longer fit the placement. The record no longer holds the trees; the cells stay in the netlist. The message names the command. Run `cts.adopt` to derive the record again. Severity: note.",
    },
    CodeInfo {
        code: DROPPED_COMPACTION,
        summary: "the clock tree record was dropped by a compaction",
        explanation: "A compaction renumbers the rows of the design and drops the deleted ones. The clock tree record named a row that the compaction dropped, so it cannot be renumbered. The record no longer holds the trees. The message names the row. Run `cts.adopt` to derive the record again. Severity: note.",
    },
    CodeInfo {
        code: DROPPED_NO_LIBRARY,
        summary: "the clock tree record was dropped: no library set",
        explanation: "The transaction hook of the record reads the library cells of the clock cells, and the design after the edit has no library set. The record no longer holds the trees; the cells stay in the netlist. Load a library set and run `cts.adopt`. Severity: note.",
    },
    CodeInfo {
        code: DROPPED_KERNEL,
        summary: "the clock tree record was dropped: a kernel limit",
        explanation: "The transaction hook of a bulk transaction reads the pin table of the design into a table of the pins of each net, and that table does not fit its 32-bit offsets. The record no longer holds the trees. The message has the reason of the kernel. Severity: note.",
    },
    CodeInfo {
        code: DROPPED_NOT_A_TREE,
        summary: "the clock tree record was dropped: the trace gave no tree",
        explanation: "The transaction hook traced an edited clock tree again, and the nodes it found do not form a tree. The trace guards against this, so it is a fault of the trace; the record drops the trees rather than keep a wrong one. The message names the clock and the rule. Report it with the design. Severity: note.",
    },
    CodeInfo {
        code: NO_TREE,
        summary: "the design has no clock tree record",
        explanation: "The command works on the trees of the clock tree record, and the design has none: no `cts.adopt` ran, or an edit or a placement command dropped the record (`CTR0101` to `CTR0106`). The message says which. Run `cts.adopt`. Severity: error.",
    },
    CodeInfo {
        code: ODD_INVERTERS,
        summary: "removing the repeaters would invert a clock",
        explanation: "`cts.remove` takes the repeaters of the record out and puts each sink on the net of the nearest driver that stays. A sink behind an odd number of the removed inverters would then see the inverted clock. The message names the sink and the inverters. Nothing was changed. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_PIN,
        summary: "a pin of the user data is not in the design",
        explanation: "Skew groups, balance points and exceptions name pins by their flat name, `instance/pin`, or ports by name. No live pin or port of the top module has the name. The message names it. Nothing was changed. Severity: error.",
    },
    CodeInfo {
        code: BAD_NUMBER,
        summary: "a number of the user data is not finite",
        explanation: "A skew target or a balance offset is NaN or infinite, or a skew target is negative. The message names the parameter. Nothing was changed. Severity: error.",
    },
    CodeInfo {
        code: NO_LATENCY,
        summary: "the report has no latency or skew: no constraints",
        explanation: "Latency and skew of a clock tree come from the timer, which needs the clocks of the constraints. The design has none, so `cts.report` gives the figures of the record alone: levels, sinks, repeaters and wire. Severity: note.",
    },
    CodeInfo {
        code: NO_TIMER,
        summary: "the report has no latency or skew: no timer",
        explanation: "Latency and skew of a clock tree come from the timer. The timer of the committed design cannot be built or updated with the `timing` and `wire` knobs (for example Steiner wires on a design that is not placed); the message gives its error. `cts.report` gives the figures of the record alone: levels, sinks, repeaters and wire. Severity: note.",
    },
    CodeInfo {
        code: REPORT_NO_TREES,
        summary: "the report has no tree: the record holds none",
        explanation: "The clock tree record is live and holds no tree, because `cts.build` found no clock tree to build (`CTS0018`). `cts.report` gives an empty list of trees, with no latency or skew. Severity: note.",
    },
    CodeInfo {
        code: REPORT_SCOPE,
        summary: "the report is asked for a tree or node that does not exist",
        explanation: "`cts.report` was given a `tree` that is past the last tree of the record, a `subtree` that is past the last node of the tree or of the network, or a node of `expand` or `collapse` of a `cut` that the tree or the network does not have (with `network`, nodes are numbered over the network). Ask for a tree number below the number of trees (`cts.report` without `tree` lists them) and a node number below the nodes of the tree or network. Severity: error.",
    },
    CodeInfo {
        code: REPORT_PARAM,
        summary: "a parameter of the report is out of range",
        explanation: "`cts.report` was given `histogram_bins` outside 1 to 256, a `cut` with `budget` outside 1 to 2000 or `ticks` outside 2 to 64, or a `cut` whose `expand` opens more nodes than a cut can show (the nodes shown with those it opens are more than 2000). Ask for a count in that range, open fewer nodes, or close nodes with `collapse`. Severity: error.",
    },
    CodeInfo {
        code: REPORT_COMBO,
        summary: "parameters of the report do not go together",
        explanation: "`cts.report` was given a `subtree` without a `tree` (the node is a node of that tree), or `histogram_bins` with `figures_only` (the histogram needs the latency that `figures_only` leaves out), or `cut` without a `tree`, or with `subtree`, `histogram_bins` or `figures_only` (the cut gives the nodes only). Give `tree` with `subtree` or `cut`, and not the others with a cut. Severity: error.",
    },
    CodeInfo {
        code: IDEAL_CLOCKS,
        summary: "the clocks of a tree are ideal at its sinks",
        explanation: "A clock of the tree is not propagated at its sinks (the constraints do not set it propagated and `timing.clocks` is not `propagated`), so the latency of its sinks is the latency of the constraints, the same for every sink, and the histogram of arrivals is left out. Set the clock propagated (`set_propagated_clock`, or `timing.clocks = propagated`; `siliconcraft serve --set timing.clocks=propagated` for a served view) to see the delays of the network. Severity: note.",
    },
    CodeInfo {
        code: BAD_GROUP,
        summary: "a skew group has no name or no pin",
        explanation: "A skew group needs a name that is not empty and at least one pin. Nothing was changed. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_valid_and_end_with_their_severity() {
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(name.starts_with("CTR"), "{name}");
            let sev = match c.code.severity() {
                Some(craft_api::diag::Severity::Error) => "error",
                Some(craft_api::diag::Severity::Warning) => "warning",
                Some(craft_api::diag::Severity::Note) => "note",
                None => panic!("{name} has no severity"),
            };
            let want = format!("Severity: {sev}.");
            assert!(c.explanation.ends_with(&want), "{name}");
        }
        let mut names: Vec<&str> = CODES.iter().map(|c| c.code.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), CODES.len());
    }
}
