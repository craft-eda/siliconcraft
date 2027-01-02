//! Liberty unit scaling: the decimal exponent that turns a Liberty number into ps or fF.

use craft_db::library::{SourceUnits, Thresholds};
use craft_format::Spanned;
use craft_liberty::Library;
use craft_text::num::Num;

use crate::codes::{LB0001, LB0020, LB0050, LB0051, LB0052};
use crate::ctx::Ctx;

/// The largest magnitude a table axis point or value may have, in ps or fF. A value above it
/// cannot come from a real library: the least squares fit on it would be meaningless, so it is
/// `LB0030` and no fit is made.
pub(crate) const MAX_TABLE_VALUE: f64 = 1e9;

/// The decimal exponents that turn Liberty numbers into ps and fF. They are applied with
/// [`Num::scaled`], so there is no multiplication rounding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LibertyUnits {
    /// Time exponent: ps = Liberty time * 10^`time_exp10`.
    pub(crate) time_exp10: i32,
    /// Capacitance exponent: fF = Liberty capacitance * 10^`cap_exp10`.
    pub(crate) cap_exp10: i32,
}

/// Reads `time_unit` and `capacitive_load_unit`.
///
/// A missing `time_unit` means `1ns` (Liberty RM 1-17, reported as `LB0020`). A missing or
/// unsupported `capacitive_load_unit` (RM 1-20 states no default), or an unsupported
/// `time_unit`, is `LB0001` and gives `None`.
pub(crate) fn from_liberty(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<LibertyUnits> {
    let time = time_exp(lib, file, ctx);
    let cap = cap_exp(lib, file, ctx);
    Some(LibertyUnits {
        time_exp10: time?,
        cap_exp10: cap?,
    })
}

/// `10^e` for the exponents `from_liberty` can return (time 0 to 3, capacitance -6 to 9). The
/// values are literals, so they are exact.
fn pow10(e: i32) -> Option<f64> {
    const POW10: [f64; 16] = [
        1e-6, 1e-5, 1e-4, 1e-3, 1e-2, 1e-1, 1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9,
    ];
    POW10.get(usize::try_from(e.checked_add(6)?).ok()?).copied()
}

/// Gives the pins of the cells of one further Liberty file the thresholds and the slew derate
/// of that file where they differ from `base`, the values of the library (the first file).
/// A value a pin sets itself stays. Nothing changes when the file has the thresholds of the
/// first one.
pub(crate) fn pin_overrides(
    lib: &Library,
    file: &Thresholds,
    base: &Thresholds,
    masters: &mut [craft_db::library::Master],
) {
    if file == base {
        return;
    }
    let diff = |f: f64, b: f64| (f.to_bits() != b.to_bits()).then_some(f);
    for cell in &lib.cells {
        // The masters are in name order.
        let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(&cell.name)) else {
            continue;
        };
        let m = &mut masters[i];
        for p in &mut m.pins {
            let t = &mut p.thresholds;
            for (slot, f, b) in [
                (
                    &mut t.input_rise_pct,
                    file.input_rise_pct,
                    base.input_rise_pct,
                ),
                (
                    &mut t.input_fall_pct,
                    file.input_fall_pct,
                    base.input_fall_pct,
                ),
                (
                    &mut t.output_rise_pct,
                    file.output_rise_pct,
                    base.output_rise_pct,
                ),
                (
                    &mut t.output_fall_pct,
                    file.output_fall_pct,
                    base.output_fall_pct,
                ),
                (
                    &mut t.slew_lower_rise_pct,
                    file.slew_lower_rise_pct,
                    base.slew_lower_rise_pct,
                ),
                (
                    &mut t.slew_lower_fall_pct,
                    file.slew_lower_fall_pct,
                    base.slew_lower_fall_pct,
                ),
                (
                    &mut t.slew_upper_rise_pct,
                    file.slew_upper_rise_pct,
                    base.slew_upper_rise_pct,
                ),
                (
                    &mut t.slew_upper_fall_pct,
                    file.slew_upper_fall_pct,
                    base.slew_upper_fall_pct,
                ),
                (&mut t.slew_derate, file.slew_derate, base.slew_derate),
            ] {
                if slot.is_none() {
                    *slot = diff(f, b);
                }
            }
        }
    }
}

/// What differs between a further file (`lu`, `lt`) and the first (`u`, `base`), for the note
/// `LB0157`: the units as ps and fF per unit, each threshold with both values. `None` when
/// nothing differs.
pub(crate) fn conversion(
    u: LibertyUnits,
    base: Thresholds,
    lu: LibertyUnits,
    lt: Thresholds,
) -> Option<String> {
    let mut parts = Vec::new();
    if lu != u {
        let (a, b) = (source_units(lu)?, source_units(u)?);
        parts.push(format!(
            "time unit {} ps and capacitance unit {} fF to {} ps and {} fF",
            a.time_ps, a.cap_ff, b.time_ps, b.cap_ff
        ));
    }
    for (name, f, b) in [
        (
            "input_threshold_pct_rise",
            lt.input_rise_pct,
            base.input_rise_pct,
        ),
        (
            "input_threshold_pct_fall",
            lt.input_fall_pct,
            base.input_fall_pct,
        ),
        (
            "output_threshold_pct_rise",
            lt.output_rise_pct,
            base.output_rise_pct,
        ),
        (
            "output_threshold_pct_fall",
            lt.output_fall_pct,
            base.output_fall_pct,
        ),
        (
            "slew_lower_threshold_pct_rise",
            lt.slew_lower_rise_pct,
            base.slew_lower_rise_pct,
        ),
        (
            "slew_lower_threshold_pct_fall",
            lt.slew_lower_fall_pct,
            base.slew_lower_fall_pct,
        ),
        (
            "slew_upper_threshold_pct_rise",
            lt.slew_upper_rise_pct,
            base.slew_upper_rise_pct,
        ),
        (
            "slew_upper_threshold_pct_fall",
            lt.slew_upper_fall_pct,
            base.slew_upper_fall_pct,
        ),
        ("slew_derate_from_library", lt.slew_derate, base.slew_derate),
    ] {
        if f.to_bits() != b.to_bits() {
            parts.push(format!("{name} {f} kept on its cells, first file {b}"));
        }
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// One Liberty time and capacitance unit in ps and fF. `None` for an exponent outside the table,
/// which `from_liberty` never returns.
pub(crate) fn source_units(u: LibertyUnits) -> Option<SourceUnits> {
    Some(SourceUnits {
        time_ps: pow10(u.time_exp10)?,
        cap_ff: pow10(u.cap_exp10)?,
    })
}

/// A library-level threshold or the derate: the attribute name, the value the library gives, the
/// published default, the Liberty RM R-2020.09 pages of the default and its range.
///
/// The range ends are our reading of the RM, which says "between 0.0 and 100.0" for a threshold
/// and "between 0.0 and 1.0" for the derate without saying whether the ends belong to it. A
/// threshold at 0 or 100 percent, or a derate of 0, has no meaning, so the lower end is always
/// excluded; the derate may be 1.0, which is also its default, and a threshold may not be 100.
struct Row<'a> {
    name: &'static str,
    given: &'a Option<Spanned<Num>>,
    default: f64,
    page: &'static str,
    max: f64,
    max_inclusive: bool,
}

impl Row<'_> {
    fn in_range(&self, value: f64) -> bool {
        value > 0.0
            && if self.max_inclusive {
                value <= self.max
            } else {
                value < self.max
            }
    }

    /// The range as interval text, such as `(0, 100)`.
    fn range(&self) -> String {
        let close = if self.max_inclusive { ']' } else { ')' };
        format!("(0, {}{close}", self.max)
    }
}

/// The nine rows of the library-level thresholds and the derate, with the published defaults.
fn rows(t: &craft_liberty::Thresholds) -> [Row<'_>; 9] {
    let d = Thresholds::default();
    let pct = |name, given, default, page| Row {
        name,
        given,
        default,
        page,
        max: 100.0,
        max_inclusive: false,
    };
    [
        pct(
            "input_threshold_pct_rise",
            &t.input_rise,
            d.input_rise_pct,
            "pp26-27",
        ),
        pct(
            "input_threshold_pct_fall",
            &t.input_fall,
            d.input_fall_pct,
            "p26",
        ),
        pct(
            "output_threshold_pct_rise",
            &t.output_rise,
            d.output_rise_pct,
            "p29",
        ),
        pct(
            "output_threshold_pct_fall",
            &t.output_fall,
            d.output_fall_pct,
            "p29",
        ),
        pct(
            "slew_lower_threshold_pct_rise",
            &t.slew_lower_rise,
            d.slew_lower_rise_pct,
            "p31",
        ),
        pct(
            "slew_lower_threshold_pct_fall",
            &t.slew_lower_fall,
            d.slew_lower_fall_pct,
            "p31",
        ),
        pct(
            "slew_upper_threshold_pct_rise",
            &t.slew_upper_rise,
            d.slew_upper_rise_pct,
            "p32",
        ),
        pct(
            "slew_upper_threshold_pct_fall",
            &t.slew_upper_fall,
            d.slew_upper_fall_pct,
            "p32",
        ),
        Row {
            name: "slew_derate_from_library",
            given: &t.slew_derate,
            default: d.slew_derate,
            page: "pp30-31",
            max: 1.0,
            max_inclusive: true,
        },
    ]
}

/// Reads the thresholds and `slew_derate_from_library` of the library.
///
/// A missing one takes the published default and is `LB0050`. A percentage outside (0, 100) or a
/// derate outside (0, 1] is `LB0051`; a lower slew threshold that is not below the upper one of
/// the same edge is `LB0052`. Either gives `None`.
pub(crate) fn thresholds(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<Thresholds> {
    let t = &lib.thresholds;
    let mut ok = true;
    let mut v = [0.0; 9];
    for (r, out) in rows(t).iter().zip(&mut v) {
        let Some(g) = r.given else {
            ctx.emit(
                LB0050,
                format!(
                    "no {}; using {} (Liberty RM R-2020.09 {})",
                    r.name, r.default, r.page
                ),
                Some(lib.span.loc(file)),
            );
            *out = r.default;
            continue;
        };
        *out = g.value.value;
        if !r.in_range(*out) {
            ctx.emit(
                LB0051,
                format!("{} is {}, outside {}", r.name, out, r.range()),
                Some(g.span.loc(file)),
            );
            ok = false;
        }
    }
    let [
        input_rise_pct,
        input_fall_pct,
        output_rise_pct,
        output_fall_pct,
        slew_lower_rise_pct,
        slew_lower_fall_pct,
        slew_upper_rise_pct,
        slew_upper_fall_pct,
        slew_derate,
    ] = v;
    if !ok {
        return None;
    }
    for (lower, upper, given, edge) in [
        (
            slew_lower_rise_pct,
            slew_upper_rise_pct,
            &t.slew_lower_rise,
            "rise",
        ),
        (
            slew_lower_fall_pct,
            slew_upper_fall_pct,
            &t.slew_lower_fall,
            "fall",
        ),
    ] {
        if lower >= upper {
            let at = given.as_ref().map_or(lib.span, |g| g.span);
            ctx.emit(
                LB0052,
                format!(
                    "slew_lower_threshold_pct_{edge} {lower} is not below slew_upper_threshold_pct_{edge} {upper}"
                ),
                Some(at.loc(file)),
            );
            ok = false;
        }
    }
    ok.then_some(Thresholds {
        input_rise_pct,
        input_fall_pct,
        output_rise_pct,
        output_fall_pct,
        slew_lower_rise_pct,
        slew_lower_fall_pct,
        slew_upper_rise_pct,
        slew_upper_fall_pct,
        slew_derate,
    })
}

fn time_exp(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<i32> {
    let Some(unit) = &lib.time_unit else {
        ctx.fold(
            LB0020,
            "time_unit",
            "no time_unit; using 1ns (Liberty RM 1-17)",
            Some(lib.span.loc(file)),
        );
        return Some(3);
    };
    match unit.value.trim() {
        "1ps" => Some(0),
        "10ps" => Some(1),
        "100ps" => Some(2),
        "1ns" => Some(3),
        other => {
            ctx.emit(
                LB0001,
                format!("unsupported time_unit `{other}`; use 1ps, 10ps, 100ps or 1ns"),
                Some(unit.span.loc(file)),
            );
            None
        }
    }
}

/// `m` when the number is exactly `10^m`, for a small range of `m`.
fn power_of_ten(n: &Num) -> Option<i32> {
    (-6..=6).find(|&m| n.scaled(-m).to_bits() == 1.0_f64.to_bits())
}

fn cap_exp(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<i32> {
    let Some(unit) = &lib.capacitive_load_unit else {
        ctx.emit(
            LB0001,
            "the library has no capacitive_load_unit",
            Some(lib.span.loc(file)),
        );
        return None;
    };
    let (value, name) = &unit.value;
    let Some(m) = power_of_ten(value) else {
        ctx.emit(
            LB0001,
            format!(
                "capacitive_load_unit value `{}` is not a power of ten",
                value.text
            ),
            Some(unit.span.loc(file)),
        );
        return None;
    };
    if name.eq_ignore_ascii_case("ff") {
        Some(m)
    } else if name.eq_ignore_ascii_case("pf") {
        Some(m + 3)
    } else {
        ctx.emit(
            LB0001,
            format!("unsupported capacitive_load_unit `{name}`; use ff or pf"),
            Some(unit.span.loc(file)),
        );
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(header: &str) -> (Option<LibertyUnits>, Vec<String>) {
        let src = format!("library (t) {{\n{header}\n}}\n");
        let lib = craft_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let mut ctx = Ctx::new();
        let u = from_liberty(&lib, "t.lib", &mut ctx);
        let codes = ctx
            .finish()
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect();
        (u, codes)
    }

    #[test]
    fn supported_units() {
        for (t, c, te, ce) in [
            ("1ns", "1.0, pf", 3, 3),
            ("1ps", "1, ff", 0, 0),
            ("10ps", "10, ff", 1, 1),
            ("100ps", "0.1, pf", 2, 2),
            ("1ns", "1e-3, pf", 3, 0),
        ] {
            let (u, d) = run(&format!(
                "time_unit : \"{t}\";\ncapacitive_load_unit ({c});"
            ));
            let want = LibertyUnits {
                time_exp10: te,
                cap_exp10: ce,
            };
            assert_eq!(u, Some(want), "{t} {c}");
            assert!(d.is_empty(), "{d:?}");
        }
    }

    #[test]
    fn cap_unit_must_be_power_of_ten() {
        let (u, d) = run("time_unit : \"1ns\";\ncapacitive_load_unit (2, pf);");
        assert_eq!(u, None);
        assert_eq!(d, ["LB0001"]);
    }

    #[test]
    fn missing_cap_unit_is_error() {
        let (u, d) = run("time_unit : \"1ns\";");
        assert_eq!(u, None);
        assert_eq!(d, ["LB0001"]);
    }

    #[test]
    fn unknown_time_unit_is_error() {
        let (u, d) = run("time_unit : \"1us\";\ncapacitive_load_unit (1, pf);");
        assert_eq!(u, None);
        assert_eq!(d, ["LB0001"]);
    }

    #[test]
    fn unknown_cap_name_is_error() {
        let (u, d) = run("time_unit : \"1ns\";\ncapacitive_load_unit (1, nf);");
        assert_eq!(u, None);
        assert_eq!(d, ["LB0001"]);
    }

    #[test]
    fn missing_time_unit_is_one_ns_with_note() {
        let (u, d) = run("capacitive_load_unit (1, pf);");
        assert_eq!(u.unwrap().time_exp10, 3);
        assert_eq!(d, ["LB0020"]);
    }

    fn thresholds_of(header: &str) -> (Option<Thresholds>, Vec<(String, String)>) {
        let src = format!("library (t) {{\n{header}\n}}\n");
        let lib = craft_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let mut ctx = Ctx::new();
        let t = thresholds(&lib, "t.lib", &mut ctx);
        let d = ctx
            .finish()
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect();
        (t, d)
    }

    const ALL: &str = "input_threshold_pct_rise : 50; input_threshold_pct_fall : 50;\n\
        output_threshold_pct_rise : 50; output_threshold_pct_fall : 50;\n\
        slew_lower_threshold_pct_rise : 20; slew_lower_threshold_pct_fall : 20;\n\
        slew_upper_threshold_pct_rise : 80; slew_upper_threshold_pct_fall : 80;\n\
        slew_derate_from_library : 1.0;";

    #[test]
    fn thresholds_read_from_library_group() {
        let h = ALL.replace(
            "slew_lower_threshold_pct_rise : 20",
            "slew_lower_threshold_pct_rise : 30",
        );
        let (t, d) = thresholds_of(&h);
        let t = t.unwrap();
        assert_eq!(t.slew_lower_rise_pct.to_bits(), 30.0_f64.to_bits());
        assert_eq!(t.slew_lower_fall_pct.to_bits(), 20.0_f64.to_bits());
        assert_eq!(t.slew_upper_rise_pct.to_bits(), 80.0_f64.to_bits());
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn missing_thresholds_take_published_defaults_with_lb0050() {
        let (t, d) = thresholds_of("");
        assert_eq!(t, Some(Thresholds::default()));
        assert_eq!(d.len(), 9, "{d:?}");
        assert!(d.iter().all(|(c, _)| c == "LB0050"), "{d:?}");
        let msg = |name: &str| {
            &d.iter()
                .find(|(_, m)| m.contains(name))
                .unwrap_or_else(|| panic!("no note for {name}: {d:?}"))
                .1
        };
        assert_eq!(
            msg("slew_upper_threshold_pct_rise"),
            "no slew_upper_threshold_pct_rise; using 80 (Liberty RM R-2020.09 p32)"
        );
        assert!(
            msg("slew_lower_threshold_pct_fall").contains("using 20 (Liberty RM R-2020.09 p31)")
        );
        assert!(
            msg("input_threshold_pct_rise").contains("using 50 (Liberty RM R-2020.09 pp26-27)")
        );
        assert!(msg("output_threshold_pct_fall").contains("using 50 (Liberty RM R-2020.09 p29)"));
        assert!(msg("slew_derate_from_library").contains("using 1 (Liberty RM R-2020.09 pp30-31)"));
    }

    #[test]
    fn one_missing_threshold_gives_one_note() {
        let h = ALL.replace("slew_upper_threshold_pct_fall : 80;", "");
        let (t, d) = thresholds_of(&h);
        assert_eq!(t, Some(Thresholds::default()));
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].0, "LB0050");
        assert!(
            d[0].1.contains("slew_upper_threshold_pct_fall"),
            "{}",
            d[0].1
        );
    }

    #[test]
    fn lower_above_upper_is_lb0052() {
        let h = ALL.replace(
            "slew_lower_threshold_pct_fall : 20",
            "slew_lower_threshold_pct_fall : 85",
        );
        let (t, d) = thresholds_of(&h);
        assert_eq!(t, None);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].0, "LB0052");
        assert_eq!(
            d[0].1,
            "slew_lower_threshold_pct_fall 85 is not below slew_upper_threshold_pct_fall 80"
        );
    }

    #[test]
    fn lower_equal_to_upper_is_lb0052() {
        // Equal thresholds give a zero-width slew window, so they are refused.
        for edge in ["rise", "fall"] {
            let h = ALL.replace(
                &format!("slew_lower_threshold_pct_{edge} : 20"),
                &format!("slew_lower_threshold_pct_{edge} : 80"),
            );
            let (t, d) = thresholds_of(&h);
            assert_eq!(t, None, "{edge}");
            assert_eq!(d.len(), 1, "{edge}: {d:?}");
            assert_eq!(d[0].0, "LB0052", "{edge}");
            assert_eq!(
                d[0].1,
                format!(
                    "slew_lower_threshold_pct_{edge} 80 is not below slew_upper_threshold_pct_{edge} 80"
                )
            );
        }
        // One step below is fine.
        let h = ALL.replace(
            "slew_lower_threshold_pct_rise : 20",
            "slew_lower_threshold_pct_rise : 79",
        );
        assert!(thresholds_of(&h).0.is_some());
    }

    #[test]
    fn derate_of_one_is_allowed_and_a_threshold_of_100_is_not() {
        assert!(thresholds_of(ALL).0.is_some());
        let h = ALL.replace(
            "slew_upper_threshold_pct_fall : 80",
            "slew_upper_threshold_pct_fall : 100",
        );
        let (t, d) = thresholds_of(&h);
        assert_eq!(t, None);
        assert_eq!(
            d[0].1,
            "slew_upper_threshold_pct_fall is 100, outside (0, 100)"
        );
    }

    #[test]
    fn out_of_range_values_are_lb0051() {
        for (from, to, name) in [
            (
                "input_threshold_pct_rise : 50",
                "input_threshold_pct_rise : 0",
                "input_threshold_pct_rise",
            ),
            (
                "output_threshold_pct_fall : 50",
                "output_threshold_pct_fall : 100",
                "output_threshold_pct_fall",
            ),
            (
                "slew_upper_threshold_pct_rise : 80",
                "slew_upper_threshold_pct_rise : 120",
                "slew_upper_threshold_pct_rise",
            ),
            (
                "slew_derate_from_library : 1.0",
                "slew_derate_from_library : 1.5",
                "slew_derate_from_library",
            ),
            (
                "slew_derate_from_library : 1.0",
                "slew_derate_from_library : 0",
                "slew_derate_from_library",
            ),
        ] {
            let (t, d) = thresholds_of(&ALL.replace(from, to));
            assert_eq!(t, None, "{to}");
            assert_eq!(d.len(), 1, "{to}: {d:?}");
            assert_eq!(d[0].0, "LB0051", "{to}");
            assert!(d[0].1.starts_with(&format!("{name} is ")), "{}", d[0].1);
        }
    }

    #[test]
    fn source_units_recorded() {
        for (t, c, ps, ff) in [
            ("1ns", "1, pf", 1000.0, 1000.0),
            ("1ps", "1, ff", 1.0, 1.0),
            ("100ps", "0.1, pf", 100.0, 100.0),
            ("10ps", "1e-3, pf", 10.0, 1.0),
        ] {
            let (u, _) = run(&format!(
                "time_unit : \"{t}\";\ncapacitive_load_unit ({c});"
            ));
            let s = source_units(u.unwrap()).unwrap();
            assert_eq!(s.time_ps.to_bits(), f64::to_bits(ps), "{t}");
            assert_eq!(s.cap_ff.to_bits(), f64::to_bits(ff), "{c}");
        }
    }
}
