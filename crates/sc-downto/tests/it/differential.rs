//! The exchange of the adapter against the recorded exchange of the GHDL worker, for the VHDL
//! cases of `sc-frontend`.
//!
//! `downto` gives no processes yet. A case without a process is compared whole, and its Word IR
//! too. Any other case has to be refused at each process. Then its processes are replaced by
//! blanks, which moves nothing, and the rest is compared with the rest of the recording.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use sc_downto::{Failure, Options, Source, exchange as adapt};
use sc_frontend::exchange::model::{ConstructUse, Expr, Module, SlangDiag, Span, VarKind};
use sc_frontend::exchange::{self, Exchange};
use sc_frontend::lower::{LowerOptions, lower};
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::render::render_all;

const WHOLE: [(&str, &str); 4] = [
    ("vhdl", "hierarchy"),
    ("mixed", "buf_x1"),
    ("mixed", "nand2_x1"),
    ("mixed", "vhdl_top_sv_sub"),
];

/// The cases with processes, and the number of processes of each.
const PARTIAL: [(&str, usize); 9] = [
    ("alu_numeric_std", 1),
    ("case_match", 1),
    ("counter", 1),
    ("error_wait_real", 1),
    ("for_generate", 1),
    ("fsm_enum", 2),
    ("ignored_assert_after", 1),
    ("records_arrays", 2),
    ("subprograms", 1),
];

fn tests_of_frontend() -> PathBuf {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR").expect("the test runs under cargo");
    Path::new(&dir).join("../sc-frontend/tests")
}

fn text(folder: &str, name: &str) -> String {
    let path = tests_of_frontend().join(format!("{folder}/{name}.vhd"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn recorded(folder: &str, name: &str) -> Exchange {
    let folder = if folder == "vhdl" {
        "vhdl_exchange"
    } else {
        folder
    };
    let path = tests_of_frontend().join(format!("{folder}/{name}.json"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    exchange::read(&bytes).unwrap()
}

fn run(name: &str, text: &str) -> Result<Exchange, Failure> {
    let path = format!("{name}.vhd");
    let source = Source {
        library: "work",
        path: &path,
        text,
    };
    adapt(&[source], "work", name, Options::default())
}

/// The Word IR, or the message of the lowering that has none: a cell of no library.
fn word(ex: &Exchange) -> String {
    match lower(ex, &LowerOptions::defaults(), None) {
        // The worker gives a place its start only, so the places differ in their ends.
        Ok(lowered) => sc_word::print(&lowered.ir, &sc_db::Design::new())
            .lines()
            .map(|l| l.split(" loc ").next().unwrap_or(l))
            .collect::<Vec<_>>()
            .join("\n"),
        Err(errors) => errors.iter().map(|e| e.message.clone()).collect(),
    }
}

/// The byte range of each process statement, for the plain texts of these cases.
fn processes(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(start) = text[at..].find("process (").map(|i| i + at) {
        let end = "end process;";
        let stop = start + text[start..].find(end).unwrap() + end.len();
        found.push(start..stop);
        at = stop;
    }
    if found.is_empty()
        && let Some(start) = text.find("process\n")
    {
        let end = "end process;";
        found.push(start..start + text[start..].find(end).unwrap() + end.len());
    }
    found
}

#[test]
fn every_recorded_vhdl_case_is_listed() {
    let mut found = Vec::new();
    for folder in ["vhdl", "mixed"] {
        for entry in std::fs::read_dir(tests_of_frontend().join(folder)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "vhd") {
                found.push(path.file_stem().unwrap().to_str().unwrap().to_owned());
            }
        }
    }
    found.sort();
    let mut listed: Vec<String> = WHOLE.iter().map(|c| c.1.to_owned()).collect();
    listed.extend(PARTIAL.iter().map(|c| c.0.to_owned()));
    listed.sort();
    assert_eq!(found, listed);
}

#[test]
fn a_case_without_a_process_equals_its_recording() {
    for (folder, name) in WHOLE {
        let adapted = run(name, &text(folder, name)).unwrap_or_else(|e| panic!("{name}: {e:#?}"));
        let recorded = recorded(folder, name);
        check_same(name, &adapted, &recorded);
        let word_ir = word(&recorded);
        assert_eq!(word(&adapted), word_ir, "{name}");
        let is_cell = name == "vhdl_top_sv_sub";
        assert_eq!(
            word_ir.contains("`ff_async_reset` is instantiated"),
            is_cell
        );
    }
}

#[test]
fn a_process_is_refused_at_its_place() {
    for (name, count) in PARTIAL {
        let text = text("vhdl", name);
        let places = processes(&text);
        assert_eq!(places.len(), count, "{name}");
        let Err(Failure::Unsupported(all)) = run(name, &text) else {
            panic!("{name} is not refused");
        };
        let refused: Vec<_> = all
            .iter()
            .filter(|u| u.construct == "process statement: not in downto")
            .map(|u| u.range.clone())
            .collect();
        assert_eq!(refused, places, "{name}: {all:#?}");
    }
}

#[test]
fn what_is_around_the_processes_equals_the_recording() {
    for (name, _) in PARTIAL {
        let mut text = text("vhdl", name);
        let places = processes(&text);
        for place in &places {
            text.replace_range(place.clone(), &" ".repeat(place.len()));
        }
        let adapted = run(name, &text).unwrap_or_else(|e| panic!("{name}: {e:#?}"));
        let mut recorded = recorded("vhdl", name);
        let inside = |start: u32| places.iter().any(|p| p.contains(&(start as usize)));
        let last = recorded.modules.len() - 1;
        let m = &mut recorded.modules[last];
        m.procs.retain(|p| !inside(p.span.start));
        // The variables of processes and subprograms are the last of the module.
        while m
            .vars
            .last()
            .is_some_and(|v| v.kind == VarKind::Local || inside(v.span.start))
        {
            m.vars.pop();
        }
        recorded.constructs.retain(|c| !inside(c.span.start));
        check_same(name, &adapted, &recorded);
    }
}

/// The two exchanges are equal in all that the recording holds, apart from what `render` leaves
/// out and the ends of the places.
fn check_same(name: &str, adapted: &Exchange, recorded: &Exchange) {
    assert_eq!(render_all(adapted), render_all(recorded), "{name}");
    assert_eq!(adapted.files, recorded.files, "{name}");
    assert_eq!(adapted.top, recorded.top, "{name}");
    assert_eq!(constructs(adapted), constructs(recorded), "{name}");
    let mut expected = diags(recorded);
    if name == "vhdl_top_sv_sub" {
        // GHDL warns about a component without a design entity. `downto` does not.
        let only_ghdl: Vec<_> = expected
            .extract_if(.., |d| d.starts_with("Warning GhdlWarn_binding"))
            .collect();
        assert_eq!(
            only_ghdl,
            [
                "Warning GhdlWarn_binding @0:787: \
                 instance \"u_ff\" of component \"ff_async_reset\" is not bound",
                "Warning GhdlWarn_binding @0:344: \
                 (in default configuration of vhdl_top_sv_sub(rtl))",
            ]
        );
    }
    assert_eq!(diags(adapted), expected, "{name}");
}

fn constructs(ex: &Exchange) -> Vec<String> {
    let text = |c: &ConstructUse| {
        let Span { file, start, .. } = c.span;
        format!("{} {} @{file}:{start}", c.context, c.name)
    };
    ex.constructs.iter().map(text).collect()
}

fn diags(ex: &Exchange) -> Vec<String> {
    let text = |d: &SlangDiag| {
        let place = d.span.map(|s| format!("{}:{}", s.file, s.start));
        let place = place.unwrap_or_default();
        format!("{:?} {} @{place}: {}", d.severity, d.name, d.msg)
    };
    ex.diags.iter().map(text).collect()
}

#[test]
fn the_comparison_sees_bounds_widths_keep_and_starts() {
    let recorded = recorded("vhdl", "for_generate");
    let same = render_all(&recorded);
    let differs = |what: &str, change: &dyn Fn(&mut Module)| {
        let mut other = recorded.clone();
        change(other.modules.last_mut().unwrap());
        assert_ne!(render_all(&other), same, "{what}");
    };
    differs("module", &|m| m.span.start += 1);
    differs("variable", &|m| m.vars[0].span.start += 1);
    differs("keep", &|m| m.vars[0].keep ^= true);
    differs("assignment", &|m| m.assigns[0].span.start += 1);
    differs("procedure", &|m| m.procs[0].span.start += 1);
    let index = |change: &dyn Fn(&mut i32, &mut i32, &mut u32), m: &mut Module| {
        for e in &mut m.exprs {
            if let Expr::Index {
                left, right, elem, ..
            }
            | Expr::Range {
                left, right, elem, ..
            } = e
            {
                change(left, right, elem);
            }
        }
    };
    differs("left", &|m| index(&|left, _, _| *left += 1, m));
    differs("right", &|m| index(&|_, right, _| *right += 1, m));
    differs("element", &|m| index(&|_, _, elem| *elem += 1, m));
}
