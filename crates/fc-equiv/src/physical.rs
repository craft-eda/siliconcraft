//! The cells that only the LEF files of a run have: taps, fillers and end caps.
//!
//! A Liberty file describes what a cell computes, so some libraries leave these cells out of it.
//! The LEF says what they are: the class of the macro and the use of each pin. The name of a
//! macro is never read as a hint. This is trusted code: a cell in the list is one that the check
//! leaves out (`craft_model::left_out`).

use std::collections::BTreeMap;

use craft_lef::{Lef, Macro};

/// Whether `m` is a cell without a signal: its class is a spacer, a well tap or an end cap
/// \[@lefdef60\], and every pin has the use `POWER` or `GROUND`. A pin without a `USE` is a
/// signal pin, the default of the format.
fn supply_only(m: &Macro) -> bool {
    let words: Vec<String> = m
        .class
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_ascii_uppercase)
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let class = matches!(words[..], ["CORE", "SPACER" | "WELLTAP"] | ["ENDCAP", ..]);
    let supply = |u: Option<&str>| {
        u.is_some_and(|u| u.eq_ignore_ascii_case("POWER") || u.eq_ignore_ascii_case("GROUND"))
    };
    class && m.pins.iter().all(|p| supply(p.use_.as_deref()))
}

/// The names of the macros of `lefs` without a signal, in order. A macro that several files
/// define has to be one in each of them.
pub(crate) fn supply_cells(lefs: &[Lef]) -> Vec<String> {
    let mut all: BTreeMap<&str, bool> = BTreeMap::new();
    for m in lefs.iter().flat_map(|l| &l.macros) {
        *all.entry(&m.name).or_insert(true) &= supply_only(m);
    }
    { all.into_iter() }
        .filter(|(_, ok)| *ok)
        .map(|(name, _)| name.to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(files: &[&str]) -> Vec<String> {
        let lefs: Vec<Lef> = files
            .iter()
            .map(|f| {
                let src = format!("VERSION 5.8 ;\n{f}\nEND LIBRARY\n");
                craft_lef::read(src.as_bytes(), "t.lef").unwrap().0
            })
            .collect();
        supply_cells(&lefs)
    }

    fn cell(name: &str, class: &str, pins: &str) -> String {
        format!("MACRO {name}\n{class}\n SIZE 1 BY 1 ;\n{pins}END {name}\n")
    }

    const POWER: &str = " PIN P DIRECTION INOUT ; USE POWER ; END P\n PIN G USE GROUND ; END G\n";

    #[test]
    fn the_class_and_the_use_of_the_pins_decide() {
        let rows = [
            ("tap", " CLASS CORE WELLTAP ;", POWER, true),
            ("fill", " CLASS CORE SPACER ;", POWER, true),
            ("bare", " CLASS CORE SPACER ;", "", true),
            ("cap", " CLASS ENDCAP PRE ;", POWER, true),
            ("plain", " CLASS CORE ;", POWER, false),
            ("diode", " CLASS CORE ANTENNACELL ;", POWER, false),
            ("block", " CLASS BLOCK ;", POWER, false),
            ("tap_no_class", "", POWER, false),
            (
                "tap_signal",
                " CLASS CORE WELLTAP ;",
                " PIN A DIRECTION INPUT ; USE SIGNAL ; END A\n",
                false,
            ),
            (
                "tap_no_use",
                " CLASS CORE WELLTAP ;",
                " PIN P DIRECTION INOUT ; END P\n",
                false,
            ),
            (
                "tap_clock",
                " CLASS CORE WELLTAP ;",
                " PIN P USE CLOCK ; END P\n",
                false,
            ),
        ];
        for (name, class, pins, want) in rows {
            let got = cells(&[&cell(name, class, pins)]);
            assert_eq!(got, if want { vec![name] } else { vec![] }, "{name}");
        }
    }

    #[test]
    fn a_macro_of_two_files_has_to_fit_in_both() {
        let tap = cell("t", " CLASS CORE WELLTAP ;", POWER);
        let other = cell("t", " CLASS CORE ;", POWER);
        assert_eq!(cells(&[&tap, &tap]), ["t"]);
        assert_eq!(cells(&[&tap, &other]), Vec::<String>::new());
        assert_eq!(cells(&[&other, &tap]), Vec::<String>::new());
    }
}
