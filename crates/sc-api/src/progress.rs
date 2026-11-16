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

/// The kinds of loop rows. Later rows are added here.
pub const KINDS: &[Kind] = &[];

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
