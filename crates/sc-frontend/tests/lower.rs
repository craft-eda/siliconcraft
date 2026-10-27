//! Lowering of whole exchanges to goldens of the Word IR text.
//!
//! The built cases are exchanges made with the builder; their goldens are in
//! `tests/word/built/<case>.word`. The recorded cases are the exchanges in
//! `tests/exchange/<case>.json` that the real worker wrote; their goldens are in
//! `tests/word/<case>.word`.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; operands a, b and q"
)]

use std::path::{Path, PathBuf};

use sc_api::diag::Severity;
use sc_db::Design;
use sc_frontend::exchange::build::{ExBuilder, span};
use sc_frontend::exchange::model::{BinOp, Edge, Exchange, ProcKind, UnaryOp};
use sc_frontend::exchange::read;
use sc_frontend::lower::{LowerOptions, lower};
use sc_word::{VerifyOptions, print, verify};

const OPTS: LowerOptions = LowerOptions {
    array_warn_bits: 4096,
    unroll_limit: 65536,
};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// `assign y = a + b;` on 8 bits.
fn assign_add() -> Exchange {
    let mut b = ExBuilder::new();
    let t8 = b.bits(8, false, false);
    let mut m = b.module("add");
    let (a, bb) = (m.input("a", t8), m.input("b", t8));
    let y = m.output("y", t8);
    let (ra, rb) = (m.refv(a), m.refv(bb));
    let sum = m.binary(BinOp::Add, ra, rb);
    let ly = m.refv(y);
    m.assign(ly, sum);
    m.done();
    b.finish(&[0])
}

/// `assign y = s ? a : b;` on 4 bits.
fn cond_mux() -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("mux");
    let s = m.input("s", t1);
    let (a, bb) = (m.input("a", t4), m.input("b", t4));
    let y = m.output("y", t4);
    let (rs, ra, rb) = (m.refv(s), m.refv(a), m.refv(bb));
    let c = m.cond(rs, ra, rb);
    let ly = m.refv(y);
    m.assign(ly, c);
    m.done();
    b.finish(&[0])
}

/// `always_ff @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else q <= d;`
fn ff_async_reset() -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t4) = (b.bits(1, false, false), b.bits(4, false, false));
    let mut m = b.module("ff");
    let clk = m.input("clk", t1);
    let rst_n = m.input("rst_n", t1);
    let d = m.input("d", t4);
    let q = m.output("q", t4);
    let r = m.refv(rst_n);
    let not = m.unary(UnaryOp::Lnot, r);
    let zero = m.konst(t4, "0");
    let lq = m.refv(q);
    let reset = m.stmt_assign(lq, zero, true);
    let rd = m.refv(d);
    let lq = m.refv(q);
    let next = m.stmt_assign(lq, rd, true);
    let body = m.stmt_if(not, reset, Some(next));
    let (ck, rs) = (m.refv(clk), m.refv(rst_n));
    m.proc_events(
        ProcKind::AlwaysFf,
        &[(Edge::Pos, ck), (Edge::Neg, rs)],
        body,
    );
    m.done();
    b.finish(&[0])
}

/// The Word IR text of a lowering that must verify clean.
fn lowered_text(ex: &Exchange) -> String {
    let l = lower(ex, &OPTS, None).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(
        l.diags.iter().all(|d| d.severity() != Severity::Error),
        "{:?}",
        l.diags
    );
    let report = verify(
        &l.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    assert!(report.diags.is_empty(), "{:?}", report.diags);
    print(&l.ir, &Design::new())
}

fn golden(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("no golden {}: {e}", path.display()))
}

#[test]
fn built_cases_lower_to_golden() {
    let cases: [(&str, Exchange); 3] = [
        ("assign_add", assign_add()),
        ("cond_mux", cond_mux()),
        ("ff_async_reset", ff_async_reset()),
    ];
    for (name, ex) in cases {
        let path = dir().join(format!("word/built/{name}.word"));
        assert_eq!(lowered_text(&ex), golden(&path), "{name}");
    }
}

#[test]
#[ignore = "needs recorded exchanges"]
fn recorded_cases_lower_to_golden() {
    let Ok(entries) = std::fs::read_dir(dir().join("exchange")) else {
        return;
    };
    let mut names: Vec<String> = entries
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| p.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect();
    names.sort();
    for name in names {
        if name == "unsupported_mix" {
            continue;
        }
        let bytes = std::fs::read(dir().join(format!("exchange/{name}.json"))).unwrap();
        let ex = read(&bytes).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        let path = dir().join(format!("word/{name}.word"));
        assert_eq!(lowered_text(&ex), golden(&path), "{name}");
    }
}

#[test]
fn unsupported_mix_fails_with_codes_and_notes() {
    let mut b = ExBuilder::new();
    b.construct("class", "class", span());
    b.construct("statement", "wait", span());
    b.construct("system", "$display", span());
    b.module("top").done();
    let ex = b.finish(&[0]);
    let d = lower(&ex, &OPTS, None).unwrap_err();
    let got: Vec<(&str, &str)> = d
        .iter()
        .map(|d| (d.code().as_str(), d.message.as_str()))
        .collect();
    assert_eq!(got.len(), 3, "{got:?}");
    let has = |code: &str, text: &str| got.iter().any(|(c, m)| *c == code && m.starts_with(text));
    assert!(
        has("RTL0302", "`class` in `class` is not supported"),
        "{got:?}"
    );
    assert!(
        has("RTL0302", "`wait` in `statement` is not supported"),
        "{got:?}"
    );
    assert!(has("RTL0301", "ignored `$display` in `system`"), "{got:?}");
    let sev: Vec<_> = d
        .iter()
        .filter(|d| d.code().as_str() == "RTL0301")
        .map(sc_api::diag::Diagnostic::severity)
        .collect();
    assert_eq!(sev, [Severity::Note]);
}
