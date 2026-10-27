//! Liberty unit scaling: the decimal exponent that turns a Liberty number into ps or fF.

use sc_io::liberty::Library;
use sc_io::num::Num;

use crate::codes::{LB0001, LB0020};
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
        let lib = sc_io::liberty::read(src.as_bytes(), "t.lib").unwrap().0;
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
}
