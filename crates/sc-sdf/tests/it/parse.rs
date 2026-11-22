//! The test parser: round trip, defaults and refusals.

use sc_sdf::{Divider, Entry, Instance, RValue, TimeScale, testing::parse};

use crate::{sample, text};

#[test]
fn write_then_parse_gives_the_same_model() {
    let sdf = sample();
    assert_eq!(parse(&text(&sdf)).unwrap(), sdf);
}

#[test]
fn a_file_without_divider_and_timescale_has_the_defaults_of_the_standard() {
    let sdf = parse(
        "(DELAYFILE (SDFVERSION \"3.0\")
  (CELL (CELLTYPE \"c\") (INSTANCE a.b)
    (DELAY (ABSOLUTE (IOPATH i o (0.5) (1.25))))))",
    )
    .unwrap();
    assert_eq!(sdf.header.divider, Divider::Period);
    assert_eq!(sdf.header.timescale, TimeScale::NS);
    assert_eq!(sdf.cells[0].instance, Instance::Path("a.b".into()));
    let Entry::IoPath { values, .. } = &sdf.cells[0].entries[0] else {
        panic!()
    };
    assert_eq!(values, &[RValue::Single(500.0), RValue::Single(1250.0)]);
}

#[test]
fn constructs_outside_the_subset_are_refused_with_the_token() {
    let cell = |body: &str| {
        format!("(DELAYFILE (SDFVERSION \"3.0\") (CELL (CELLTYPE \"c\") (INSTANCE) {body}))")
    };
    for (src, token) in [
        (
            "(DELAYFILE (SDFVERSION \"3.0\") (DATE \"x\") (CELL (CELLTYPE \"c\") (INSTANCE)))"
                .to_string(),
            "DATE",
        ),
        (cell("(DELAY (INCREMENT (IOPATH a b (1))))"), "INCREMENT"),
        (cell("(DELAY (ABSOLUTE (PORT a (1))))"), "PORT"),
        (cell("(TIMINGCHECK (SKEW a b (1)))"), "SKEW"),
        (cell("(LABEL)"), "LABEL"),
        (
            "(DELAYFILE (SDFVERSION \"2.1\") (CELL (CELLTYPE \"c\") (INSTANCE)))".to_string(),
            "3.0",
        ),
        (cell("(DELAY (ABSOLUTE (IOPATH a b (1e-3))))"), "1e-3"),
        (cell("(DELAY (ABSOLUTE (IOPATH a b (1) (1:2:3))))"), "single values and triples"),
        (
            "(DELAYFILE (SDFVERSION \"3.0\") (TIMESCALE 1 ns) (DIVIDER /) (CELL (CELLTYPE \"c\") (INSTANCE)))"
                .to_string(),
            "DIVIDER",
        ),
    ] {
        let err = parse(&src).unwrap_err();
        assert!(err.contains(token), "{token}: {err}");
    }
}
