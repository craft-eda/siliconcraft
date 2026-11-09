//! `cargo xtask equiv survey --case <case>`: how far the gold RTL mapping gets on a corpus case.
//!
//! The case is built through the frontend (`corpus::equiv_inputs`, as `measure` does), the
//! worker's `--ast-json` mode gives the AST, the reader of `sc-equiv-rtl` reads it and
//! `map::map` runs on the top module. The command prints the first refusal of the mapping
//! (it stops at the first) and the table of the constructs the reader refuses or drops across the
//! whole file: code, kind, count, first location, by descending count. It is a measurement: the
//! exit is 0 whatever the mapping says. `--save-ast <path>` also writes the AST JSON, the gold
//! input of a netlist run (`SC_IBEX_AST` of the smoke test `equiv::ibex_smoke` in `sc-app`).

use std::path::Path;

use anyhow::{Context, Result, bail};
use sc_api::diag::Diagnostic;
use sc_equiv_rtl::model::rules::Rules;
use serde::Serialize;

use crate::corpus::equiv_inputs;
use crate::frontend::Worker;

/// One row of the table.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    pub code: String,
    pub kind: String,
    pub count: u64,
    pub location: String,
}

/// The rows of the reader's notes (`EQV0108`, `EQV0109`), by descending count, then code, then kind.
/// A note that does not have the form of the reader's message keeps its whole text as the kind.
#[must_use]
pub fn table(notes: &[Diagnostic]) -> Vec<Row> {
    let mut rows: Vec<Row> = notes
        .iter()
        .map(|d| {
            let m = d.message.as_str();
            let kind = m
                .split('`')
                .nth(1)
                .map_or_else(|| m.to_owned(), str::to_owned);
            let tail = m.rsplit_once("(read ").map_or("", |(_, t)| t);
            let count = tail
                .split(' ')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(1);
            let location = tail
                .split_once(" at ")
                .map_or("", |(_, l)| l.trim_end_matches(')'))
                .to_owned();
            Row {
                code: d.code().as_str().to_owned(),
                kind,
                count,
                location,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.kind.cmp(&b.kind))
    });
    rows
}

/// What the survey found in an AST JSON.
pub struct Survey {
    pub rows: Vec<Row>,
    /// The first refusal of the mapping, or `None` if it mapped.
    pub first: Option<Vec<String>>,
}

/// Reads `json` and maps the module `top`.
///
/// # Errors
///
/// The reader's refusal of the file, as text.
pub fn survey_json(json: &[u8], top: &str) -> Result<Survey> {
    let (ast, notes) = match sc_equiv_rtl::json::read(json) {
        Ok(v) => v,
        Err(d) => bail!(
            "the reader refuses the JSON: {}",
            d.iter()
                .map(|x| format!("{} {}", x.code().as_str(), x.message))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    };
    let mapped = sc_equiv_rtl::map::map(&ast, top, None, &Rules::exact()).and_then(|m| {
        if m.side_conditions.is_empty() {
            Ok(())
        } else {
            Err(vec![Diagnostic::new(
                sc_equiv_rtl::model::codes::EQV0320,
                "gold has side conditions, which the survey ignores",
            )])
        }
    });
    let first = match mapped {
        Ok(()) => None,
        Err(d) => Some(
            d.iter()
                .map(|x| format!("{} {}", x.code().as_str(), x.message))
                .collect(),
        ),
    };
    Ok(Survey {
        rows: table(&notes),
        first,
    })
}

/// The top module of a corpus case: `ibex_top` for the ibex cases, else the case name.
fn top_of(case: &str) -> String {
    if case.starts_with("ibex") {
        "ibex_top".to_owned()
    } else {
        case.replace('-', "_")
    }
}

/// Runs the survey and prints it.
pub fn run(
    root: &Path,
    case: &str,
    json_out: Option<&Path>,
    save_ast: Option<&Path>,
) -> Result<()> {
    let inputs = equiv_inputs(root, Some(case))?;
    let input = inputs
        .first()
        .with_context(|| format!("no corpus case `{case}`"))?;
    let worker = Worker::from_env()?;
    let run = worker.ast_json(&input.bundle)?;
    if run.exit != 0 {
        bail!(
            "{case}: the worker ended with {}: {}",
            run.exit,
            run.stderr.trim()
        );
    }
    if let Some(p) = save_ast {
        std::fs::write(p, &run.json).with_context(|| format!("writing {}", p.display()))?;
    }
    let top = top_of(case);
    let s = survey_json(&run.json, &top)?;
    println!("case {case}, top {top}, JSON {} bytes", run.json.len());
    match &s.first {
        None => println!("first refusal of map::map: none, the design maps"),
        Some(d) => {
            for x in d {
                println!("first refusal of map::map: {x}");
            }
        }
    }
    println!("code\tkind\tcount\tfirst location");
    for r in &s.rows {
        println!("{}\t{}\t{}\t{}", r.code, r.kind, r.count, r.location);
    }
    if let Some(p) = json_out {
        std::fs::write(p, serde_json::to_vec_pretty(&s.rows)?)
            .with_context(|| format!("writing {}", p.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let p = crate::xtask_dir()
            .join("../crates/sc-equiv-rtl/tests/ast")
            .join(format!("{name}.json"));
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    #[test]
    fn the_table_counts_and_orders_the_refused_kinds_of_a_recorded_ast() {
        let s = survey_json(&fixture("expr_misc"), "expr_misc").unwrap();
        assert!(!s.rows.is_empty(), "the fixture has refused kinds");
        assert!(s.rows.windows(2).all(|w| w[0].count >= w[1].count));
        assert!(
            s.rows
                .iter()
                .all(|r| r.code.starts_with("EQV01") && r.kind.contains("::") && r.count >= 1),
            "{:?}",
            s.rows
        );
        // the same input gives the same table
        let again = survey_json(&fixture("expr_misc"), "expr_misc").unwrap();
        assert_eq!(s.rows, again.rows);
    }

    #[test]
    fn the_first_refusal_is_the_mapping_s_and_an_unknown_top_is_one() {
        let s = survey_json(&fixture("expr_misc"), "no_such_top").unwrap();
        let first = s.first.expect("an unknown top is refused");
        assert!(first[0].starts_with("EQV0141"), "{first:?}");
    }

    #[test]
    fn a_note_in_the_reader_form_is_split_into_kind_count_and_place() {
        use sc_equiv_rtl::codes::EQV0108;
        let d = Diagnostic::new(
            EQV0108,
            "the file holds the slang construct `SymbolKind::X`, which the mapping refuses (read 7 times at a.sv:3:4)",
        );
        let rows = table(&[d]);
        assert_eq!(
            rows,
            [Row {
                code: "EQV0108".into(),
                kind: "SymbolKind::X".into(),
                count: 7,
                location: "a.sv:3:4".into()
            }]
        );
    }
}
