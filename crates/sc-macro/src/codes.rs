//! The diagnostic codes of this crate (prefix `MAC`).

use craft_api::diag::{Code, CodeInfo};

/// A lever of the macro placement is out of range.
pub const BAD_LEVER: Code = Code::error("MAC0001");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("MAC0002");
/// The design has no macro to place.
pub const NOTHING: Code = Code::note("MAC0003");
/// The macros do not fit the core with their keep-outs.
pub const NO_FIT: Code = Code::error("MAC0004");
/// A placer returned a result that breaks a rule of the problem.
pub const BAD_RESULT: Code = Code::error("MAC0005");
/// A knob of the hierarchical placer is out of range.
pub const BAD_KNOB: Code = Code::error("MAC0006");
/// The run of the hierarchical placer, in numbers.
pub const HIER_RUN: Code = Code::note("MAC0007");

/// The run of the prototyping placer, in numbers.
pub const RE2MAP_RUN: Code = Code::note("MAC0008");
/// The prototyping placer found no corner place for a macro.
pub const RE2MAP_NO_PLACE: Code = Code::error("MAC0009");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BAD_LEVER,
        summary: "a lever of the macro placement is out of range",
        explanation: "`floorplan.place_macros` takes the halo and the channel in microns, each a finite length of 0 or more that is a whole number of database units. The message names the parameter and its value. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "the design has no library set",
        explanation: "The macro placer reads the masters of the macros from the library set, and the design has none. Load one with `lib.load` first. Severity: error.",
    },
    CodeInfo {
        code: NOTHING,
        summary: "the design has no macro to place",
        explanation: "`floorplan.place_macros` places block instances (LEF `CLASS BLOCK`) that are not fixed, and the design has none. The step changes nothing. Severity: note.",
    },
    CodeInfo {
        code: NO_FIT,
        summary: "the macros do not fit the core with their keep-outs",
        explanation: "No run of the placer packed the macros, each with its halo and half the channel on its pin sides, inside the core without overlap. The message gives the core, the area of the macros with their keep-outs and the smallest excess of width and height that a run reached, and names the levers: a lower utilisation or another aspect ratio in `floorplan.init`, a smaller `channel_um`, or a smaller `halo_um`. Severity: error.",
    },
    CodeInfo {
        code: BAD_RESULT,
        summary: "a placer returned a result that breaks a rule of the problem",
        explanation: "Before the command commits, the result of the placer is checked: one placement per macro, every corner on the manufacturing grid, an orientation the master allows without a turn, every outline inside the core, no two macros overlapping and no macro on a fixed macro or a hard blockage. The message names the first macro that breaks a rule. It is a fault of the placer, not of the input. Severity: error.",
    },
    CodeInfo {
        code: BAD_KNOB,
        summary: "a knob of the hierarchical macro placer is out of range",
        explanation: "A knob of `floorplan.macro_hier` is outside the range its help gives, or the move probabilities do not add up to more than 0. The message names the knob and its value. Severity: error.",
    },
    CodeInfo {
        code: HIER_RUN,
        summary: "the run of the hierarchical macro placer, in numbers",
        explanation: "The hierarchical macro placer reports the clusters it made, the size thresholds it used, the runs it annealed, the dead space of the run it kept and its cost. Severity: note.",
    },
    CodeInfo {
        code: RE2MAP_RUN,
        summary: "the run of the prototyping macro placer, in numbers",
        explanation: "The prototyping macro placer (`re2map`) reports the macro groups and cell clusters it made, the rounds it ran, the iterations of its mixed-size prototypes, the groups it split and the macros it placed in each corner. Severity: note.",
    },
    CodeInfo {
        code: RE2MAP_NO_PLACE,
        summary: "the prototyping macro placer found no corner place for a macro",
        explanation: "The prototyping macro placer packs the macros, each with its halo and half the channel on its pin sides, into four corner trees. A macro that no corner tree can take inside the core without meeting a macro of another corner or an obstacle stops the run. The message names the macro, its size with its keep-outs, the core and the macros placed so far, and the levers: a lower utilisation or another aspect ratio in `floorplan.init`, a smaller `channel_um`, or a smaller `halo_um`. Severity: error.",
    },
];
