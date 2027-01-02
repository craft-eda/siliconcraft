#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::naive_bytecount,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::format_push_string,
    clippy::format_collect,
    reason = "test helpers unwrap; the construct tests list every row"
)]

use craft_api::diag::{Diagnostic, Location, Severity};
use sc_saif::{Content, Instance, Saif, read};

mod constructs;
mod deviations;
mod malformed;
mod measure;
mod names;
mod reader;

/// The header of the annex example of I.3.3.12 and a closing parenthesis around `body`.
pub(crate) fn backward(body: &str) -> String {
    format!(
        "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DESIGN \"alu\")\n\
         (DATE \"Fri Jan 18 10:30:00 PDT 2002\")\n(VENDOR \"SAIF'R'US Corp.\")\n\
         (PROGRAM_NAME \"saifgenerator\")\n(PROGRAM_VERSION \"1.0\")\n(DIVIDER /)\n\
         (TIMESCALE 1 ns)\n(DURATION 5000)\n{body}\n)\n"
    )
}

/// The header of the annex example of I.4.3 and `body`.
pub(crate) fn library(body: &str) -> String {
    format!(
        "(SAIFILE\n(SAIFVERSION \"2.0\" \"lib\")\n(DIRECTION \"forward\")\n(DESIGN)\n\
         (DATE \"Fri Jan 18 10:00:00 PDT 2002\")\n(VENDOR \"SAIF'R'US Corp.\")\n\
         (PROGRAM_NAME \"libsaifgenerator\")\n(PROGRAM_VERSION \"1.0\")\n(DIVIDER /)\n{body}\n)\n"
    )
}

/// The header of the annex example of I.5.2.10 and `body`.
pub(crate) fn rtl(body: &str) -> String {
    format!(
        "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"forward\")\n(DESIGN \"alu\")\n\
         (DATE \"Fri Jan 18 11:00:00 PDT 2002\")\n(VENDOR \"SAIF'R'US Corp.\")\n\
         (PROGRAM_NAME \"rtlsaifgenerator\")\n(PROGRAM_VERSION \"1.0\")\n(DIVIDER /)\n{body}\n)\n"
    )
}

pub(crate) fn ok(text: &str) -> (Saif, Vec<Diagnostic>) {
    read(text.as_bytes(), "t.saif").unwrap_or_else(|d| panic!("{d:#?}\n{text}"))
}

pub(crate) fn errs(text: &str) -> Vec<Diagnostic> {
    match read(text.as_bytes(), "t.saif") {
        Ok(_) => panic!("the text reads, an error is expected:\n{text}"),
        Err(d) => d,
    }
}

pub(crate) fn top(s: &Saif) -> &Instance {
    match &s.content {
        Content::Backward(v) => &v[0],
        other => panic!("not a backward file: {other:?}"),
    }
}

/// The line of the first location of `d`.
pub(crate) fn line_of(text: &str, d: &Diagnostic) -> usize {
    let Some(Location::Span { start, .. }) = d.locations.first() else {
        panic!("no span: {d:?}");
    };
    1 + text.as_bytes()[..*start as usize]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
}

/// Asserts that the first error has `code` on `line`, names the line, and holds `detail`.
pub(crate) fn first_error(text: &str, code: &str, line: usize, detail: &str) {
    let d = errs(text);
    let first = &d[0];
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    assert_eq!(first.severity(), Severity::Error);
    assert_eq!(line_of(text, first), line, "{first:?}");
    assert!(
        first.message.starts_with(&format!("line {line}:")),
        "{}",
        first.message
    );
    assert!(
        first.message.contains(detail),
        "{:?} lacks {detail:?}",
        first.message
    );
}

pub(crate) fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}
