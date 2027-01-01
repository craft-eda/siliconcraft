//! Event kinds of loop rows: the schema of each row that an optimisation loop emits per
//! iteration.

/// The fields of a row. Good is the direction in which a value improves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Good {
    /// Larger is better.
    Up,
    /// Smaller is better.
    Down,
    /// No direction.
    Neutral,
}

/// How the end of a loop shows the change of a field from its first to its last value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// `before → after`, both values in the shown unit.
    Absolute,
    /// The change in percent of the first value (`+0.34 %`), for a value whose size is only
    /// meaningful against its start, such as an area.
    Relative,
}

/// One value of a row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Field {
    /// Name of the field, used in the events.
    pub name: &'static str,
    /// Label shown to people.
    pub label: &'static str,
    /// Unit of the value as it is stored.
    pub unit: &'static str,
    /// Unit of the value as it is shown.
    pub shown_unit: &'static str,
    /// Factor from the stored unit to the shown unit.
    pub scale: f64,
    /// Direction in which the value improves.
    pub good: Good,
    /// A value below this is bad.
    pub bad_if_below: Option<f64>,
    /// A value above this is bad.
    pub bad_if_above: Option<f64>,
    /// Decimal places shown.
    pub decimals: u8,
    /// How the end of the loop shows the change of this field.
    pub change: Change,
    /// Consecutive fields with the same group are shown as one text cell headed by the group
    /// name: `<field name> <value>` joined by ` · `, zero values left out (`resize 301 · buffer
    /// 104`). The fields of a group are neighbours; the rows keep one number per field.
    pub group: Option<&'static str>,
    /// Whether the final table has this field. A field that only the live table shows has
    /// `false`.
    pub final_table: bool,
    /// Whether the value is shown in scientific notation (`3.4e\u{2212}4`) with `decimals`
    /// digits after the point, for a value that spans many orders of magnitude.
    pub sci: bool,
}

/// How a loop stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopClass {
    /// The goal was reached.
    Reached,
    /// The loop gave up.
    GaveUp,
    /// The loop failed.
    Failed,
}

/// A way for a loop to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stop {
    /// Code of the stop, unique in its kind.
    pub code: &'static str,
    /// Text shown to people.
    pub text: &'static str,
    /// Class of the stop.
    pub class: StopClass,
}

/// Which rows the final table shows: first, last, every `every`-th, and a row where the
/// headline moves by `headline_change`. Every row goes to the record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cadence {
    /// Show every this many iterations.
    pub every: u32,
    /// Show a row also when the headline value moves by this much.
    pub headline_change: Option<f64>,
}

/// Extra detail that a loop emits with its rows. The terminal draws it as a widget with a bold
/// `title`, a dim `subtitle` after it and a dim `legend` line under the bars; `subtitle` and
/// `legend` may be empty. Labels write a minus sign as U+2212, as the table does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Detail {
    /// No detail.
    None,
    /// A histogram with fixed bin labels.
    Histogram {
        /// Name of the widget.
        title: &'static str,
        /// What the bins count, shown after the title; may be empty.
        subtitle: &'static str,
        /// A legend line; may be empty.
        legend: &'static str,
        /// Labels of the bins.
        labels: &'static [&'static str],
    },
    /// Bars. With `labels: None` the labels come with each `detail` event.
    Bars {
        /// Name of the widget.
        title: &'static str,
        /// What the bars show, shown after the title; may be empty.
        subtitle: &'static str,
        /// A legend line; may be empty.
        legend: &'static str,
        /// Fixed labels of the bars, if any.
        labels: Option<&'static [&'static str]>,
    },
}

impl Detail {
    /// The title, subtitle and legend of the widget; all empty for [`Detail::None`].
    #[must_use]
    pub const fn text(&self) -> (&'static str, &'static str, &'static str) {
        match self {
            Detail::None => ("", "", ""),
            Detail::Histogram {
                title,
                subtitle,
                legend,
                ..
            }
            | Detail::Bars {
                title,
                subtitle,
                legend,
                ..
            } => (title, subtitle, legend),
        }
    }
}

/// The schema of one kind of loop row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kind {
    /// Name of the kind, unique.
    pub name: &'static str,
    /// Fields of a row, at most [`MAX_FIELDS`].
    pub fields: &'static [Field],
    /// Names of the fields shown in the headline.
    pub headline: &'static [&'static str],
    /// Which rows the final table shows.
    pub cadence: Cadence,
    /// Ways to stop, unique codes.
    pub stops: &'static [Stop],
    /// Extra detail.
    pub detail: Detail,
    /// Target name and value, if the loop has one.
    pub target: Option<(&'static str, f64)>,
}

/// The most fields a row can have.
pub const MAX_FIELDS: usize = 12;

/// A neutral count: no unit, no decimals.
const fn count(name: &'static str, group: Option<&'static str>, final_table: bool) -> Field {
    Field {
        name,
        label: name,
        unit: "",
        shown_unit: "",
        scale: 1.0,
        good: Good::Neutral,
        bad_if_below: None,
        bad_if_above: None,
        decimals: 0,
        change: Change::Absolute,
        group,
        final_table,
        sci: false,
    }
}

/// A slack in ps, shown in ns.
const fn slack(name: &'static str, label: &'static str, decimals: u8) -> Field {
    Field {
        name,
        label,
        unit: "ps",
        shown_unit: "ns",
        scale: 0.001,
        good: Good::Up,
        bad_if_below: Some(0.0),
        bad_if_above: None,
        decimals,
        change: Change::Absolute,
        group: None,
        final_table: true,
        sci: false,
    }
}

/// The figures of one round of a timing repair: the moves kept and undone, the worst and the
/// total slack, the endpoints below the goal and the cell area, then the moves of the round as
/// a group. The moves of `moves` follow the three fixed fields in the order given.
macro_rules! repair_fields {
    ($($move:literal),+) => {
        &[
            count("accepted", None, true),
            count("rejected", None, false),
            slack("wns", "WNS", 3),
            slack("tns", "TNS", 2),
            Field {
                name: "violators",
                label: "violators",
                good: Good::Down,
                bad_if_below: None,
                bad_if_above: Some(0.0),
                ..count("violators", None, true)
            },
            Field {
                name: "area",
                label: "area",
                unit: "um2",
                shown_unit: "\u{b5}m\u{b2}",
                change: Change::Relative,
                ..count("area", None, true)
            },
            $(count($move, Some("moves"), true)),+
        ]
    };
}

/// The histogram of the endpoint slack of a repair, in ns.
const SLACK_DETAIL: Detail = Detail::Histogram {
    title: "endpoint slack",
    subtitle: "endpoints by slack, ns",
    legend: "",
    labels: &[
        "< \u{2212}0.20",
        "\u{2212}0.20 \u{2026} \u{2212}0.10",
        "\u{2212}0.10 \u{2026} 0",
        "0 \u{2026} 0.10",
        "> 0.10",
    ],
};

const REPAIR_CADENCE: Cadence = Cadence {
    every: 5,
    headline_change: Some(0.05),
};

/// Setup repair, one row per round: the resizes it keeps, up and down.
const TIMING_REPAIR_ITER: Kind = Kind {
    name: "timing_repair.iter",
    fields: repair_fields!("upsize", "downsize"),
    headline: &["wns", "tns", "violators", "area"],
    cadence: REPAIR_CADENCE,
    stops: &[
        Stop {
            code: "met",
            text: "every endpoint meets the setup margin",
            class: StopClass::Reached,
        },
        Stop {
            code: "no_move",
            text: "no move is left in the total phase",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "undone",
            text: "a round lost slack or hurt hold and was undone",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "patience",
            text: "no better state for the patience of the phase",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "budget",
            text: "the most passes of the phase",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "limit",
            text: "round limit reached",
            class: StopClass::GaveUp,
        },
    ],
    detail: SLACK_DETAIL,
    target: None,
};

/// The step-2 remap, one row per round and one for the area remap: whether the round was kept,
/// the worst and total slack and the cell area after it, then the moves of the round.
const REMAP_TIMING_ITER: Kind = Kind {
    name: "remap_timing.iter",
    fields: &[
        count("kept", None, true),
        slack("wns", "WNS", 3),
        slack("tns", "TNS", 2),
        Field {
            name: "area",
            label: "area",
            unit: "um2",
            shown_unit: "\u{b5}m\u{b2}",
            change: Change::Relative,
            ..count("area", None, true)
        },
        count("regions", Some("moves"), true),
        count("replaced", Some("moves"), true),
        count("created", Some("moves"), true),
        count("resized", Some("moves"), true),
        count("two_output", Some("moves"), true),
    ],
    headline: &["wns", "tns", "area"],
    cadence: Cadence {
        every: 1,
        headline_change: None,
    },
    stops: &[
        Stop {
            code: "met",
            text: "the worst slack is met",
            class: StopClass::Reached,
        },
        Stop {
            code: "no_gain",
            text: "a round did not improve the worst slack and was undone",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "limit",
            text: "round limit reached",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "no_gate",
            text: "a round made no edit",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "failed",
            text: "the run failed and took its edits back",
            class: StopClass::Failed,
        },
    ],
    detail: Detail::None,
    target: None,
};

/// Hold repair, one row per round: the buffers it inserts, the buffers it sizes and the
/// registers it sizes down.
const TIMING_REPAIR_HOLD_ITER: Kind = Kind {
    name: "timing_repair.hold_iter",
    fields: repair_fields!("buffer", "sized", "register"),
    headline: &["wns", "tns", "violators", "area"],
    cadence: REPAIR_CADENCE,
    stops: &[
        Stop {
            code: "met",
            text: "no endpoint violates hold",
            class: StopClass::Reached,
        },
        Stop {
            code: "no_move",
            text: "no move is left for the violating endpoints",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "placed",
            text: "the placement of the changed cells took rounds back and endpoints still violate hold",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "undone",
            text: "a round gained nothing or hurt hold or setup and was undone",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "limit",
            text: "round limit reached",
            class: StopClass::GaveUp,
        },
    ],
    detail: SLACK_DETAIL,
    target: None,
};

/// Buffering, one row per step of the design rules: iteration 0 is the design as the command
/// found it, then the stale buffers taken out and the trees of the nets at the threshold (one
/// row), then the repair (one row). A row has the nets whose move made them clean, the
/// buffers inserted, the violations and the cell area after the step, then the moves by
/// kind as a group (a driver to a larger cell, a buffer, one buffer at a port, a tree of
/// the tree phase, a stale tree taken out).
const BUFFER_ITER: Kind = Kind {
    name: "buffer.iter",
    fields: &[
        count("nets_fixed", None, true),
        count("buffers", None, true),
        Field {
            name: "drv",
            label: "DRV",
            good: Good::Down,
            bad_if_above: Some(0.0),
            ..count("drv", None, true)
        },
        Field {
            name: "area",
            label: "area",
            unit: "um2",
            shown_unit: "\u{b5}m\u{b2}",
            change: Change::Relative,
            ..count("area", None, true)
        },
        count("resize", Some("moves"), true),
        count("buffer", Some("moves"), true),
        count("port", Some("moves"), true),
        count("tree", Some("moves"), true),
        count("removed", Some("moves"), true),
    ],
    headline: &["drv", "area"],
    cadence: Cadence {
        every: 1,
        headline_change: None,
    },
    stops: &[
        Stop {
            code: "clean",
            text: "no design-rule violation is left",
            class: StopClass::Reached,
        },
        Stop {
            code: "no_move",
            text: "no move is left for the violations that remain",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "failed",
            text: "the run failed and took its edits back",
            class: StopClass::Failed,
        },
    ],
    detail: Detail::Bars {
        title: "moves",
        subtitle: "nets moved by kind",
        legend: "resize: larger driver  buffer: tree on a net  port: buffer at an input port  \
                 tree: tree of the tree phase  removed: stale tree taken out",
        labels: Some(&["resize", "buffer", "port", "tree", "removed"]),
    },
    target: None,
};

/// The default stop overflow of global placement, the `place.global.overflow_stop` default. A
/// row carries the value of its run ([`crate::live::Live::row_target`]).
const GLOBAL_OVERFLOW_STOP: f64 = 0.1;

/// Global placement, one row per iteration of the Nesterov loop: iteration 0 is the start, then
/// each iteration after its step. The overflow of the density, the wirelength in um (shown in
/// mm), the penalty factor of the density term and the steplength of the iteration. The target
/// is the stop overflow of the run, which a row carries.
const PLACE_GLOBAL_ITER: Kind = Kind {
    name: "place.global.iter",
    fields: &[
        Field {
            name: "overflow",
            label: "overflow",
            good: Good::Down,
            decimals: 3,
            ..count("overflow", None, true)
        },
        Field {
            name: "hpwl",
            label: "HPWL",
            unit: "um",
            shown_unit: "mm",
            scale: 0.001,
            decimals: 2,
            ..count("hpwl", None, true)
        },
        Field {
            name: "density_penalty",
            label: "density pen.",
            decimals: 1,
            sci: true,
            ..count("density_penalty", None, true)
        },
        Field {
            name: "step",
            label: "step",
            decimals: 3,
            ..count("step", None, false)
        },
    ],
    headline: &["overflow", "hpwl"],
    cadence: Cadence {
        every: 100,
        headline_change: None,
    },
    stops: &[
        Stop {
            code: "overflow",
            text: "overflow at its target",
            class: StopClass::Reached,
        },
        Stop {
            code: "limit",
            text: "iteration limit reached",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "budget",
            text: "work budget reached",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "diverged",
            text: "the state left the real numbers",
            class: StopClass::Failed,
        },
        Stop {
            code: "failed",
            text: "the run failed or was cancelled",
            class: StopClass::Failed,
        },
    ],
    detail: Detail::None,
    target: Some(("overflow", GLOBAL_OVERFLOW_STOP)),
};

/// Global routing, one row per iteration of rip-up and reroute: iteration 0 is the estimate.
/// The overflow (the demand above the free track length, in um), the demand (one grid cell
/// length per crossed edge and layer, in um, shown in m; it is the figure of
/// `route.global.iter.demand_um`, not the wire length of the final routes) and the via levels.
/// The detail is the use of each routing layer, demand over free track length in percent.
const ROUTE_GLOBAL_ITER: Kind = Kind {
    name: "route.global.iter",
    fields: &[
        Field {
            name: "overflow",
            label: "overflow",
            unit: "um",
            shown_unit: "um",
            good: Good::Down,
            bad_if_above: Some(0.0),
            decimals: 1,
            ..count("overflow", None, true)
        },
        Field {
            name: "demand",
            label: "demand",
            unit: "um",
            shown_unit: "m",
            scale: 0.000_001,
            decimals: 3,
            ..count("demand", None, true)
        },
        count("vias", None, true),
    ],
    headline: &["overflow", "demand"],
    cadence: Cadence {
        every: 5,
        headline_change: None,
    },
    stops: &[
        Stop {
            code: "clean",
            text: "no overflow is left",
            class: StopClass::Reached,
        },
        Stop {
            code: "limit",
            text: "iteration limit reached with overflow left",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "share",
            text: "overflow is under the share of the main stage and no refinement iteration is set",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "stall",
            text: "the overflow stopped falling with overflow left",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "no_net",
            text: "no net on the overflow can be rerouted, each is too large for a search",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "failed",
            text: "the run failed or was cancelled",
            class: StopClass::Failed,
        },
    ],
    detail: Detail::Bars {
        title: "layers",
        subtitle: "use of the routing layers in percent of their free track length",
        legend: "",
        labels: None,
    },
    target: None,
};

/// Detailed routing, one row per iteration of the repair: iteration 0 is the first pass. The
/// nets ripped up, the violations and their kinds (the rule kinds of the checker in six
/// classes, shown as the `kinds` group), the wire (um, shown in m) and the vias. The detail is
/// the wire of each routing layer in um.
const ROUTE_DETAILED_ITER: Kind = Kind {
    name: "route.detailed.iter",
    fields: &[
        count("rerouted", None, true),
        Field {
            name: "violations",
            label: "violations",
            good: Good::Down,
            bad_if_above: Some(0.0),
            ..count("violations", None, true)
        },
        count("short", Some("kinds"), true),
        count("spacing", Some("kinds"), true),
        count("min_area", Some("kinds"), true),
        count("width", Some("kinds"), true),
        count("enclosure", Some("kinds"), true),
        count("other", Some("kinds"), true),
        Field {
            name: "wire",
            label: "wire",
            unit: "um",
            shown_unit: "m",
            scale: 0.000_001,
            decimals: 3,
            ..count("wire", None, true)
        },
        count("vias", None, true),
    ],
    headline: &["violations", "wire"],
    cadence: Cadence {
        every: 1,
        headline_change: None,
    },
    stops: &[
        Stop {
            code: "clean",
            text: "no violation is left",
            class: StopClass::Reached,
        },
        Stop {
            code: "iterations",
            text: "iteration limit reached",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "settled",
            text: "no changed net is open and no more violations are left than before the change",
            class: StopClass::Reached,
        },
        Stop {
            code: "open",
            text: "no violation is left, but a changed net is still open",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "stall",
            text: "no progress over a block of rows",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "cancelled",
            text: "cancelled; the best state of the iterations that ended is kept",
            class: StopClass::GaveUp,
        },
        Stop {
            code: "failed",
            text: "the run failed or was cancelled before its first iteration ended",
            class: StopClass::Failed,
        },
    ],
    detail: Detail::Bars {
        title: "layers",
        subtitle: "wire length by routing layer in um",
        legend: "",
        labels: None,
    },
    target: None,
};

/// The kinds of loop rows.
pub const KINDS: &[Kind] = &[
    TIMING_REPAIR_ITER,
    TIMING_REPAIR_HOLD_ITER,
    REMAP_TIMING_ITER,
    BUFFER_ITER,
    PLACE_GLOBAL_ITER,
    ROUTE_GLOBAL_ITER,
    ROUTE_DETAILED_ITER,
];

/// The kind of the rows of the setup repair.
#[must_use]
pub fn timing_repair_iter() -> &'static Kind {
    &TIMING_REPAIR_ITER
}

/// The kind of the rows of the hold repair.
#[must_use]
pub fn timing_repair_hold_iter() -> &'static Kind {
    &TIMING_REPAIR_HOLD_ITER
}

/// The kind of the rows of the step-2 remap.
#[must_use]
pub fn remap_timing_iter() -> &'static Kind {
    &REMAP_TIMING_ITER
}

/// The kind of the rows of the buffering.
#[must_use]
pub fn buffer_iter() -> &'static Kind {
    &BUFFER_ITER
}

/// The kind of the rows of global placement.
#[must_use]
pub fn place_global_iter() -> &'static Kind {
    &PLACE_GLOBAL_ITER
}

/// The kind of the rows of global routing.
#[must_use]
pub fn route_global_iter() -> &'static Kind {
    &ROUTE_GLOBAL_ITER
}

/// The kind of the rows of detailed routing.
#[must_use]
pub fn route_detailed_iter() -> &'static Kind {
    &ROUTE_DETAILED_ITER
}

/// The kind with this name in `KINDS`, if any.
#[must_use]
pub fn kind(name: &str) -> Option<&'static Kind> {
    find_kind(KINDS, name)
}

/// The kind with this name in `kinds`, if any.
fn find_kind<'a>(kinds: &'a [Kind], name: &str) -> Option<&'a Kind> {
    kinds.iter().find(|k| k.name == name)
}

/// True when `values` fits the fields of `k`: one value per field, every value finite.
#[must_use]
pub fn check_row(k: &Kind, values: &[f64]) -> bool {
    values.len() == k.fields.len() && values.iter().all(|v| v.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WNS: Field = Field {
        name: "wns",
        label: "WNS",
        unit: "ps",
        shown_unit: "ps",
        scale: 1.0,
        good: Good::Up,
        bad_if_below: None,
        bad_if_above: None,
        decimals: 1,
        change: Change::Absolute,
        group: None,
        final_table: true,
        sci: false,
    };

    const STOP_DONE: Stop = Stop {
        code: "T0001",
        text: "done",
        class: StopClass::Reached,
    };

    const TEST_KIND: Kind = Kind {
        name: "test_loop",
        fields: &[WNS],
        headline: &["wns"],
        cadence: Cadence {
            every: 1,
            headline_change: None,
        },
        stops: &[STOP_DONE],
        detail: Detail::None,
        target: None,
    };

    const WIDE_KIND: Kind = Kind {
        name: "wide_loop",
        fields: &[WNS; MAX_FIELDS + 1],
        ..TEST_KIND
    };

    const BAD_HEADLINE_KIND: Kind = Kind {
        name: "bad_headline",
        headline: &["nope"],
        ..TEST_KIND
    };

    const DUP_STOP_KIND: Kind = Kind {
        name: "dup_stop",
        stops: &[STOP_DONE, STOP_DONE],
        ..TEST_KIND
    };

    /// The name of the first kind whose name was already used by an earlier kind.
    fn duplicate_kind_name(kinds: &[Kind]) -> Option<&'static str> {
        kinds.iter().enumerate().find_map(|(i, k)| {
            kinds[..i]
                .iter()
                .any(|o| o.name == k.name)
                .then_some(k.name)
        })
    }

    /// The name of the first kind with more fields than `MAX_FIELDS`.
    fn first_wide_kind(kinds: &[Kind]) -> Option<&'static str> {
        kinds
            .iter()
            .find(|k| k.fields.len() > MAX_FIELDS)
            .map(|k| k.name)
    }

    /// The kind and the headline entry that names no field of the kind.
    fn first_bad_headline(kinds: &[Kind]) -> Option<(&'static str, &'static str)> {
        kinds.iter().find_map(|k| {
            k.headline
                .iter()
                .find(|h| !k.fields.iter().any(|f| f.name == **h))
                .map(|h| (k.name, *h))
        })
    }

    /// The kind and the stop code that a stop of the same kind already uses.
    fn first_duplicate_stop(kinds: &[Kind]) -> Option<(&'static str, &'static str)> {
        kinds.iter().find_map(|k| {
            k.stops.iter().enumerate().find_map(|(i, s)| {
                k.stops[..i]
                    .iter()
                    .any(|o| o.code == s.code)
                    .then_some((k.name, s.code))
            })
        })
    }

    #[test]
    fn kind_names_are_unique() {
        assert_eq!(duplicate_kind_name(KINDS), None);
        assert_eq!(
            duplicate_kind_name(&[TEST_KIND, TEST_KIND]),
            Some("test_loop")
        );
    }

    #[test]
    fn fields_fit_max_fields() {
        assert_eq!(first_wide_kind(KINDS), None);
        assert_eq!(first_wide_kind(&[TEST_KIND]), None);
        assert_eq!(first_wide_kind(&[WIDE_KIND]), Some("wide_loop"));
    }

    #[test]
    fn headline_names_a_field() {
        assert_eq!(first_bad_headline(KINDS), None);
        assert_eq!(first_bad_headline(&[TEST_KIND]), None);
        assert_eq!(
            first_bad_headline(&[BAD_HEADLINE_KIND]),
            Some(("bad_headline", "nope"))
        );
    }

    #[test]
    fn stop_codes_are_unique_per_kind() {
        assert_eq!(first_duplicate_stop(KINDS), None);
        assert_eq!(first_duplicate_stop(&[TEST_KIND]), None);
        assert_eq!(
            first_duplicate_stop(&[DUP_STOP_KIND]),
            Some(("dup_stop", "T0001"))
        );
    }

    const RESIZE: Field = Field {
        name: "resize",
        group: Some("moves"),
        ..WNS
    };
    const BUFFER: Field = Field {
        name: "buffer",
        group: Some("moves"),
        ..WNS
    };
    const SPLIT_KIND: Kind = Kind {
        name: "split_group",
        fields: &[RESIZE, WNS, BUFFER],
        ..TEST_KIND
    };
    const GROUPED_KIND: Kind = Kind {
        name: "grouped",
        fields: &[WNS, RESIZE, BUFFER],
        ..TEST_KIND
    };

    /// The kind and the group that comes back after another field in it.
    fn first_split_group(kinds: &[Kind]) -> Option<(&'static str, &'static str)> {
        kinds.iter().find_map(|k| {
            k.fields.iter().enumerate().find_map(|(i, f)| {
                let g = f.group?;
                let last_same = k.fields[..i].iter().rposition(|o| o.group == Some(g))?;
                (last_same + 1 != i).then_some((k.name, g))
            })
        })
    }

    #[test]
    fn a_group_is_a_run_of_neighbours() {
        assert_eq!(first_split_group(KINDS), None);
        assert_eq!(first_split_group(&[GROUPED_KIND]), None);
        assert_eq!(
            first_split_group(&[SPLIT_KIND]),
            Some(("split_group", "moves"))
        );
        assert_eq!((WNS.group, WNS.final_table), (None, true));
    }

    /// The first problem of the kinds in a table, as the kind and what is wrong with it: a
    /// duplicate name, too many fields, an empty headline or one that names no field, a scale
    /// that is zero or not finite, `bad_if_below` not below `bad_if_above`, a stop code used
    /// twice, or a group that is not a run of neighbours.
    fn first_table_error(kinds: &[Kind]) -> Option<(&'static str, &'static str)> {
        if let Some(n) = duplicate_kind_name(kinds) {
            return Some((n, "duplicate kind name"));
        }
        if let Some(n) = first_wide_kind(kinds) {
            return Some((n, "more fields than MAX_FIELDS"));
        }
        if let Some((n, _)) = first_bad_headline(kinds) {
            return Some((n, "headline names no field"));
        }
        if let Some((n, _)) = first_duplicate_stop(kinds) {
            return Some((n, "duplicate stop code"));
        }
        if let Some((n, _)) = first_split_group(kinds) {
            return Some((n, "group is not a run of neighbours"));
        }
        kinds.iter().find_map(|k| {
            if k.headline.is_empty() {
                return Some((k.name, "empty headline"));
            }
            k.fields.iter().find_map(|f| {
                if !f.scale.is_finite() || f.scale == 0.0 {
                    return Some((k.name, "scale is zero or not finite"));
                }
                match (f.bad_if_below, f.bad_if_above) {
                    (Some(lo), Some(hi))
                        if lo.partial_cmp(&hi) != Some(std::cmp::Ordering::Less) =>
                    {
                        Some((k.name, "bad_if_below is not below bad_if_above"))
                    }
                    _ => None,
                }
            })
        })
    }

    const ZERO_SCALE_KIND: Kind = Kind {
        name: "zero_scale",
        fields: &[Field { scale: 0.0, ..WNS }],
        ..TEST_KIND
    };
    const NAN_SCALE_KIND: Kind = Kind {
        name: "nan_scale",
        fields: &[Field {
            scale: f64::NAN,
            ..WNS
        }],
        ..TEST_KIND
    };
    const BAD_RANGE_KIND: Kind = Kind {
        name: "bad_range",
        fields: &[Field {
            bad_if_below: Some(1.0),
            bad_if_above: Some(1.0),
            ..WNS
        }],
        ..TEST_KIND
    };
    const NO_HEADLINE_KIND: Kind = Kind {
        name: "no_headline",
        headline: &[],
        ..TEST_KIND
    };

    #[test]
    fn the_kinds_table_is_well_formed() {
        assert_eq!(first_table_error(KINDS), None);
        assert_eq!(first_table_error(&[TEST_KIND, GROUPED_KIND]), None);
        let bad = |k: Kind| first_table_error(&[k]).map(|e| e.1);
        assert_eq!(bad(ZERO_SCALE_KIND), Some("scale is zero or not finite"));
        assert_eq!(bad(NAN_SCALE_KIND), Some("scale is zero or not finite"));
        assert_eq!(
            bad(BAD_RANGE_KIND),
            Some("bad_if_below is not below bad_if_above")
        );
        assert_eq!(bad(NO_HEADLINE_KIND), Some("empty headline"));
        assert_eq!(bad(BAD_HEADLINE_KIND), Some("headline names no field"));
        assert_eq!(bad(DUP_STOP_KIND), Some("duplicate stop code"));
        assert_eq!(bad(WIDE_KIND), Some("more fields than MAX_FIELDS"));
        assert_eq!(bad(SPLIT_KIND), Some("group is not a run of neighbours"));
        assert_eq!(
            first_table_error(&[TEST_KIND, TEST_KIND]),
            Some(("test_loop", "duplicate kind name"))
        );
    }

    #[test]
    fn check_row_refuses_wrong_length_and_nan() {
        assert!(check_row(&TEST_KIND, &[1.0]));
        assert!(!check_row(&TEST_KIND, &[]));
        assert!(!check_row(&TEST_KIND, &[1.0, 2.0]));
        assert!(!check_row(&TEST_KIND, &[f64::NAN]));
        assert!(!check_row(&TEST_KIND, &[f64::INFINITY]));
    }

    #[test]
    fn kind_finds_a_name_in_the_table() {
        assert_eq!(find_kind(&[TEST_KIND], "test_loop"), Some(&TEST_KIND));
        assert_eq!(find_kind(&[TEST_KIND], "other"), None);
        assert_eq!(kind("missing"), None);
    }

    #[test]
    fn a_detail_has_a_title_a_subtitle_and_a_legend() {
        assert_eq!(Detail::None.text(), ("", "", ""));
        let h = Detail::Histogram {
            title: "slack",
            subtitle: "endpoints by WNS ns",
            legend: "",
            labels: &["a"],
        };
        assert_eq!(h.text(), ("slack", "endpoints by WNS ns", ""));
        let b = Detail::Bars {
            title: "moves",
            subtitle: "",
            legend: "per kind",
            labels: None,
        };
        assert_eq!(b.text(), ("moves", "", "per kind"));
        for k in KINDS {
            if k.detail != Detail::None {
                assert!(
                    !k.detail.text().0.is_empty(),
                    "{} has no detail title",
                    k.name
                );
            }
        }
    }
}
