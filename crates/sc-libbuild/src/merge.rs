//! Cell and pin matching between Liberty and LEF.

use std::collections::{HashMap, HashSet};

use craft_api::diag::Diagnostic;
use craft_lef::{Lef, Macro};
use craft_liberty::{Cell, Library};

use crate::codes::{LB0003, LB0005, LB0012, LB0038, LB0042, LB0107, LB0174};
use crate::ctx::Ctx;

fn is_power(use_: Option<&str>) -> bool {
    use_.is_some_and(|u| u.eq_ignore_ascii_case("POWER") || u.eq_ignore_ascii_case("GROUND"))
}

/// The direction word of a LEF pin as a Liberty direction, with the LEF default INPUT
/// (LEF/DEF 5.7, p196) for a pin without `DIRECTION`. `None` for an unknown value.
fn lef_direction(p: &craft_lef::Pin) -> Option<&'static str> {
    let Some(d) = p.direction.as_deref() else {
        return Some("input");
    };
    match d.to_ascii_uppercase().as_str() {
        "INPUT" => Some("input"),
        "OUTPUT" | "OUTPUT TRISTATE" => Some("output"),
        "INOUT" | "FEEDTHRU" => Some("inout"),
        _ => None,
    }
}

/// Matches Liberty cells and pins against LEF macros and pins.
///
/// Reports `LB0003` (cell without macro), `LB0005` (duplicate Liberty cell), `LB0012` (LEF-only macros, folded), `LB0038` (the LEF
/// `DIRECTION` and the Liberty `direction` of a pin disagree), `LB0042` (a `pg_pin` without
/// a LEF `POWER` or `GROUND` pin) and `LB0107` (the same for a `pad_cell`, a warning). Liberty pins with `direction : internal` are left out.
/// `libs` are the Liberty files of one build in order: a cell in two of them is `LB0005`, and a
/// macro is LEF-only when no file has its cell.
pub(crate) fn check(libs: &[(&str, &Library)], lefs: &[(&str, &Lef)], ctx: &mut Ctx) {
    let mut macros: HashMap<&str, (&str, &Macro)> = HashMap::new();
    for &(file, lef) in lefs {
        for m in &lef.macros {
            macros.entry(m.name.as_str()).or_insert((file, m));
        }
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for &(lib_file, lib) in libs {
        for cell in &lib.cells {
            if !seen.insert(cell.name.as_str()) {
                ctx.push(
                    Diagnostic::new(LB0005, format!("duplicate cell `{}`", cell.name))
                        .at(cell.span.loc(lib_file)),
                );
                continue;
            }
            match macros.get(cell.name.as_str()) {
                Some(&(lef_file, m)) => pins(cell, lib_file, m, lef_file, ctx),
                None => ctx.push(
                    Diagnostic::new(
                        LB0003,
                        format!("Liberty cell `{}` has no LEF macro", cell.name),
                    )
                    .at(cell.span.loc(lib_file)),
                ),
            }
        }
    }
    let mut counted: HashSet<&str> = HashSet::new();
    for &(file, lef) in lefs {
        for m in &lef.macros {
            if !seen.contains(m.name.as_str()) && counted.insert(m.name.as_str()) {
                ctx.fold(
                    LB0012,
                    "lef-only",
                    "LEF macros without a Liberty cell become physical-only masters",
                    Some(m.span.loc(file)),
                );
            }
        }
    }
}

/// The signal pin names of a Liberty cell that its LEF macro lacks, and those of the macro that
/// the cell lacks, each sorted. Liberty `internal` pins and LEF power and ground pins are not
/// compared; the pad pin of a supply pad is a Liberty `pin` with `is_pad` on a LEF power or
/// ground pin (Reference Manual R-2020.09, p111) and matches.
fn pin_disagreement<'a>(cell: &'a Cell, m: &'a Macro) -> (Vec<&'a str>, Vec<&'a str>) {
    let lef_signal: HashSet<&str> = m
        .pins
        .iter()
        .filter(|p| !is_power(p.use_.as_deref()))
        .map(|p| p.name.as_str())
        .collect();
    let lef_power: HashSet<&str> = m
        .pins
        .iter()
        .filter(|p| is_power(p.use_.as_deref()))
        .map(|p| p.name.as_str())
        .collect();
    let mut lib_signal: HashSet<&str> = HashSet::new();
    let mut lib_only: Vec<&str> = Vec::new();
    for p in &cell.pins {
        if p.direction
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case("internal"))
        {
            continue;
        }
        lib_signal.insert(p.name.as_str());
        let supply_pad_pin = p.is_pad && lef_power.contains(p.name.as_str());
        if !lef_signal.contains(p.name.as_str()) && !supply_pad_pin {
            lib_only.push(p.name.as_str());
        }
    }
    let mut lef_only: Vec<&str> = m
        .pins
        .iter()
        .filter(|p| !is_power(p.use_.as_deref()) && !lib_signal.contains(p.name.as_str()))
        .map(|p| p.name.as_str())
        .collect();
    lib_only.sort_unstable();
    lib_only.dedup();
    lef_only.sort_unstable();
    lef_only.dedup();
    (lib_only, lef_only)
}

/// The cells whose Liberty pins and LEF pins have different names: each is left out of the
/// library (the caller removes it from both views) with one `LB0174` warning that names the
/// cell, the two files and the pins on each side. A cell without a LEF macro (`LB0003`) or in
/// two Liberty files (`LB0005`) is not decided here.
pub(crate) fn mismatched_cells(
    libs: &[(&str, &Library)],
    lefs: &[(&str, &Lef)],
    ctx: &mut Ctx,
) -> HashSet<String> {
    let mut macros: HashMap<&str, (&str, &Macro)> = HashMap::new();
    for &(file, lef) in lefs {
        for m in &lef.macros {
            macros.entry(m.name.as_str()).or_insert((file, m));
        }
    }
    // A name in two Liberty files is `LB0005` in `check` and fails the build; it is never left
    // out here, so that error stays.
    let mut count: HashMap<&str, usize> = HashMap::new();
    for &(_, lib) in libs {
        for cell in &lib.cells {
            *count.entry(cell.name.as_str()).or_insert(0) += 1;
        }
    }
    let mut out = HashSet::new();
    for &(lib_file, lib) in libs {
        for cell in &lib.cells {
            if count[cell.name.as_str()] > 1 {
                continue;
            }
            let Some(&(lef_file, m)) = macros.get(cell.name.as_str()) else {
                continue;
            };
            let (lib_only, lef_only) = pin_disagreement(cell, m);
            if lib_only.is_empty() && lef_only.is_empty() {
                continue;
            }
            let list = |v: &[&str]| {
                if v.is_empty() {
                    "none".to_owned()
                } else {
                    v.iter()
                        .map(|p| format!("`{p}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            };
            ctx.push(
                Diagnostic::new(
                    LB0174,
                    format!(
                        "cell `{}` is left out: its pins differ between {lib_file} and \
                         {lef_file}; only in Liberty: {}; only in LEF: {}",
                        cell.name,
                        list(&lib_only),
                        list(&lef_only)
                    ),
                )
                .at(cell.span.loc(lib_file))
                .at(m.span.loc(lef_file)),
            );
            out.insert(cell.name.clone());
        }
    }
    out
}

/// Removes the cells and macros named in `names` in place, so no copy of a model is made. The
/// cost is one name lookup for each cell and macro, plus the removal of the cells it drops.
pub(crate) fn remove_cells(libs: &mut [Library], lefs: &mut [Lef], names: &HashSet<String>) {
    for l in libs {
        l.cells.retain(|c| !names.contains(&c.name));
    }
    for l in lefs {
        l.macros.retain(|m| !names.contains(&m.name));
    }
}

fn pins(cell: &Cell, lib_file: &str, m: &Macro, lef_file: &str, ctx: &mut Ctx) {
    let lef_power: HashSet<&str> = m
        .pins
        .iter()
        .filter(|p| is_power(p.use_.as_deref()))
        .map(|p| p.name.as_str())
        .collect();
    for p in &cell.pins {
        if p.direction
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case("internal"))
        {
            continue;
        }
        if let Some(lp) = m.pins.iter().find(|q| q.name == p.name) {
            // A missing Liberty direction is input (Liberty RM 3-12).
            let lib_dir = p.direction.as_deref().unwrap_or("input");
            if let Some(lef_dir) = lef_direction(lp)
                && !lib_dir.eq_ignore_ascii_case(lef_dir)
            {
                ctx.push(
                    Diagnostic::new(
                        LB0038,
                        format!(
                            "pin `{}` of `{}`: LEF DIRECTION is {} but Liberty direction is {}; \
                             Liberty is used for timing",
                            p.name,
                            cell.name,
                            lp.direction.as_deref().unwrap_or("INPUT (default)"),
                            lib_dir
                        ),
                    )
                    .at(p.span.loc(lib_file))
                    .at(lp.span.loc(lef_file)),
                );
            }
        }
    }
    for g in &cell.pg_pins {
        if !lef_power.contains(g.name.as_str()) {
            ctx.push(
                Diagnostic::new(
                    if cell.pad_cell { LB0107 } else { LB0042 },
                    format!(
                        "pg_pin `{}` of `{}` has no LEF POWER or GROUND pin",
                        g.name, cell.name
                    ),
                )
                .at(g.span.loc(lib_file))
                .at(m.span.loc(lef_file)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Diagnostic, Location};

    use super::*;
    use crate::physical::tests::{TECH, lef};
    use crate::{ctx::Ctx, physical};

    fn liberty(cells: &str) -> Library {
        let src = format!("library (t) {{\n{cells}\n}}\n");
        craft_liberty::read(src.as_bytes(), "t.lib").unwrap().0
    }

    fn run(lib: &str, lef_src: &str) -> Vec<Diagnostic> {
        let l = liberty(lib);
        let f = lef(lef_src);
        let mut ctx = Ctx::new();
        check(&[("t.lib", &l)], &[("c.lef", &f)], &mut ctx);
        ctx.finish()
    }

    const BUF_LEF: &str = "MACRO buf\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN X\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END X\n PIN VPWR\n DIRECTION INOUT ;\n USE POWER ;\n END VPWR\nEND buf\n";

    const PAD_LEF: &str = "MACRO p\n CLASS PAD POWER ;\n SIZE 1 BY 2 ;\n PIN VDD_PAD\n DIRECTION INOUT ;\n USE POWER ;\n END VDD_PAD\nEND p\n";

    #[test]
    fn the_pad_pin_of_a_supply_pad_may_be_a_liberty_pin_on_a_power_pin() {
        let (names, d) = left_out(
            "cell (p) { pad_cell : true; pin (VDD_PAD) { direction : inout; is_pad : true; } }",
            PAD_LEF,
        );
        assert!(names.is_empty() && d.is_empty(), "{names:?} {d:?}");
        let d = left_out("cell (p) { pin (VDD_PAD) { direction : inout; } }", PAD_LEF);
        assert_eq!(codes(&d.1), ["LB0174"]);
        assert!(
            d.1[0].message.contains("only in Liberty: `VDD_PAD`"),
            "{}",
            d.1[0].message
        );
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    #[test]
    fn matching_cell_is_clean() {
        let d = run(
            "cell (buf) { pg_pin (VPWR) { pg_type : primary_power; } pin (A) { direction : input; } pin (X) { direction : output; } }",
            BUF_LEF,
        );
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn liberty_without_lef_is_error() {
        let d = run("cell (nolef) { pin (A) { direction : input; } }", BUF_LEF);
        assert_eq!(codes(&d), ["LB0003", "LB0012"]);
        let Location::Span { file, .. } = &d[0].locations[0] else {
            panic!("not a span");
        };
        assert_eq!(file, "t.lib");
    }

    #[test]
    fn direction_mismatch_is_a_warning_naming_both() {
        let d = run(
            "cell (buf) { pg_pin (VPWR) { pg_type : primary_power; } pin (A) { direction : output; } pin (X) { direction : output; } }",
            BUF_LEF,
        );
        assert_eq!(codes(&d), ["LB0038"]);
        assert_eq!(d[0].severity(), craft_api::diag::Severity::Warning);
        let m = &d[0].message;
        assert!(m.contains("INPUT") && m.contains("output"), "{m}");
        assert!(m.contains("Liberty is used"), "{m}");
        assert_eq!(d[0].locations.len(), 2);
    }

    #[test]
    fn matching_and_defaulted_directions_agree() {
        // LEF OUTPUT TRISTATE is output; LEF FEEDTHRU is inout; a missing direction is input on
        // both sides.
        let lef_src = "MACRO buf\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n USE SIGNAL ;\n END A\n PIN X\n DIRECTION OUTPUT TRISTATE ;\n USE SIGNAL ;\n END X\n PIN F\n DIRECTION FEEDTHRU ;\n USE SIGNAL ;\n END F\nEND buf\n";
        let d = run(
            "cell (buf) { pin (A) { } pin (X) { direction : output; } pin (F) { direction : inout; } }",
            lef_src,
        );
        assert!(d.is_empty(), "{d:?}");
        // A missing Liberty direction is input, so it disagrees with an output in LEF.
        let d = run(
            "cell (buf) { pin (A) { } pin (X) { } pin (F) { direction : inout; } }",
            lef_src,
        );
        assert_eq!(codes(&d), ["LB0038"]);
        assert!(d[0].message.contains("OUTPUT TRISTATE"), "{}", d[0].message);
    }

    /// The names left out and the diagnostics of `mismatched_cells`.
    fn left_out(lib: &str, lef_src: &str) -> (Vec<String>, Vec<Diagnostic>) {
        let l = liberty(lib);
        let f = lef(lef_src);
        let mut ctx = Ctx::new();
        let mut names: Vec<String> = mismatched_cells(&[("t.lib", &l)], &[("c.lef", &f)], &mut ctx)
            .into_iter()
            .collect();
        names.sort();
        (names, ctx.finish())
    }

    #[test]
    fn pin_names_that_differ_leave_the_cell_out_with_one_warning() {
        let (names, d) = left_out(
            "cell (buf) { pin (A) { direction : input; } pin (Y) { direction : output; } }",
            BUF_LEF,
        );
        // Y is Liberty only; X is LEF only: one warning for the cell, not one for each pin.
        assert_eq!(names, ["buf"]);
        assert_eq!(codes(&d), ["LB0174"]);
        assert_eq!(d[0].severity(), craft_api::diag::Severity::Warning);
        assert_eq!(
            d[0].message,
            "cell `buf` is left out: its pins differ between t.lib and c.lef; \
             only in Liberty: `Y`; only in LEF: `X`"
        );
        let files: Vec<_> = d[0]
            .locations
            .iter()
            .map(|l| match l {
                Location::Span { file, .. } => file.as_str(),
                Location::Object { .. } => "",
            })
            .collect();
        assert!(
            files.contains(&"t.lib") && files.contains(&"c.lef"),
            "{files:?}"
        );
    }

    #[test]
    fn a_cell_in_two_liberty_files_is_never_left_out() {
        let a = liberty(
            "cell (buf) { pin (A) { direction : input; } pin (Y) { direction : output; } }",
        );
        let b = liberty(
            "cell (buf) { pin (A) { direction : input; } pin (Y) { direction : output; } }",
        );
        let f = lef(BUF_LEF);
        let mut ctx = Ctx::new();
        let libs = [("a.lib", &a), ("b.lib", &b)];
        let names = mismatched_cells(&libs, &[("c.lef", &f)], &mut ctx);
        assert!(names.is_empty());
        check(&libs, &[("c.lef", &f)], &mut ctx);
        assert_eq!(codes(&ctx.finish()), ["LB0005"]);
    }

    #[test]
    fn only_a_pin_name_disagreement_leaves_a_cell_out() {
        // A cell without a macro, and a direction that differs, keep their codes and stay.
        let (names, d) = left_out("cell (nolef) { pin (A) { direction : input; } }", BUF_LEF);
        assert!(names.is_empty() && d.is_empty(), "{names:?} {d:?}");
        let (names, d) = left_out(
            "cell (buf) { pin (A) { direction : output; } pin (X) { direction : output; } }",
            BUF_LEF,
        );
        assert!(names.is_empty() && d.is_empty(), "{names:?} {d:?}");
    }

    #[test]
    fn internal_pin_is_not_matched() {
        let (names, d) = left_out(
            "cell (buf) { pin (A) { direction : input; } pin (X) { direction : output; } pin (IQ) { direction : internal; } }",
            BUF_LEF,
        );
        assert!(names.is_empty() && d.is_empty(), "{names:?} {d:?}");
    }

    #[test]
    fn pg_pin_without_lef_pin_is_error() {
        let d = run(
            "cell (buf) { pg_pin (VGND) { pg_type : primary_ground; } pin (A) { direction : input; } pin (X) { direction : output; } }",
            BUF_LEF,
        );
        assert_eq!(codes(&d), ["LB0042"]);
    }

    #[test]
    fn pg_pin_of_a_pad_cell_without_lef_pin_is_a_warning() {
        let d = run(
            "cell (buf) { pad_cell : true; pg_pin (VGND) { pg_type : primary_ground; } pin (A) { direction : input; } pin (X) { direction : output; } }",
            BUF_LEF,
        );
        assert_eq!(codes(&d), ["LB0107"]);
        assert!(
            d[0].message.contains("pg_pin `VGND` of `buf`"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn duplicate_cell_is_error() {
        let d = run(
            "cell (buf) { pin (A) { direction : input; } pin (X) { direction : output; } }\ncell (buf) { }",
            BUF_LEF,
        );
        assert_eq!(codes(&d), ["LB0005"]);
    }

    #[test]
    fn lef_only_macro_is_note() {
        let fill = "MACRO fill1\n CLASS CORE SPACER ;\n SIZE 0.46 BY 2.72 ;\nEND fill1\nMACRO fill2\n CLASS CORE SPACER ;\n SIZE 0.92 BY 2.72 ;\nEND fill2\n";
        let lib = liberty("");
        let cells = lef(fill);
        let tech = lef(TECH);
        let mut ctx = Ctx::new();
        check(&[("t.lib", &lib)], &[("c.lef", &cells)], &mut ctx);
        let (dbu, _, layers, sites) = physical::tech(&tech, "t.tlef", &mut ctx).unwrap();
        let masters = physical::masters(&[("c.lef", &cells)], dbu, &layers, &sites, &mut ctx);
        let d = ctx.finish();
        assert_eq!(codes(&d), ["LB0012"]);
        assert_eq!(d[0].payload["count"], 2);
        assert_eq!(masters.len(), 2);
        assert!(
            masters
                .iter()
                .all(|m| m.arcs.is_empty() && m.pins.is_empty())
        );
    }

    #[test]
    fn sky130_matches_lef() {
        let dir = craft_testdata::sky130_hd();
        let read = |p: std::path::PathBuf| std::fs::read(p).unwrap();
        let tech_src = read(dir.join("sky130_fd_sc_hd__nom.tlef"));
        let tech = craft_lef::read(&tech_src, "tech.lef").unwrap().0;
        let lib_src = read(dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"));
        let lib = craft_liberty::read(&lib_src, "sky.lib").unwrap().0;
        let mut names: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        names.sort();
        let files: Vec<(String, Lef)> = names
            .into_iter()
            .map(|p| {
                let lef = craft_lef::read(&read(p.clone()), "cell.lef").unwrap().0;
                (p.display().to_string(), lef)
            })
            .collect();
        let lefs: Vec<(&str, &Lef)> = files.iter().map(|(n, l)| (n.as_str(), l)).collect();
        let mut ctx = Ctx::new();
        let (dbu, _, layers, sites) = physical::tech(&tech, "tech.lef", &mut ctx).unwrap();
        let masters = physical::masters(&lefs, dbu, &layers, &sites, &mut ctx);
        check(&[("sky.lib", &lib)], &lefs, &mut ctx);
        let d = ctx.finish();
        assert_eq!(masters.len(), 437);
        let li1 = layers.iter().find(|l| l.name == "li1").unwrap();
        assert!((li1.r_kohm_per_um.unwrap() - 12.8 / 0.17 / 1000.0).abs() < 1e-12);
        let errors: Vec<_> = d
            .iter()
            .filter(|d| d.severity() == craft_api::diag::Severity::Error)
            .collect();
        assert_eq!(errors.len(), 0, "{errors:?}");
        let all: Vec<_> = d.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(all, ["LB0012"]);
        let note = d.iter().find(|d| d.code().as_str() == "LB0012").unwrap();
        assert_eq!(note.payload["count"], 9);
    }
}
