//! The table of the signal wire capacitance by net length is the default of a kit that has
//! one; a kit without one gets the note `TIM0442`, and an explicit value of the user wins
//! (needs `SC_ASAP7`, the kit with no table).
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_timing::para::wire_ctx;
use sc_timing::{TimingKnobs, WireKnobs};

use crate::layer_rc::{build_notes, with_rc};

#[test]
fn a_kit_without_a_table_gets_the_note_and_the_layer_mean() {
    // The layer above the last one has no RC in this kit, as in the bench kit entry.
    let wk = WireKnobs {
        signal_layer_range: vec!["M1".to_owned(), "M9".to_owned()],
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(with_rc(), &TimingKnobs::default(), &wk).unwrap();
    assert!(ctx.c_table.is_none());
    let [note] = ctx.notes.as_slice() else {
        panic!("one note of a kit with no table: {:?}", ctx.notes)
    };
    assert_eq!(*note.code(), sc_timing::codes::WIRE_C_NO_TABLE);
    assert_eq!(note.code().as_str(), "TIM0442");
    let name = &with_rc().libs[0].library.name;
    assert!(
        note.message
            .contains(&format!("library `{name}` has no table")),
        "{}",
        note.message
    );
    assert!(
        note.message
            .contains(&format!("{:.4} fF per um horizontal", ctx.unit.h.1)),
        "{}",
        note.message
    );
}

#[test]
fn an_explicit_value_or_none_is_the_choice_of_the_user_and_has_no_note() {
    let tk = TimingKnobs::default();
    let explicit = WireKnobs {
        signal_r_kohm_per_um: 0.001,
        signal_c_ff_per_um: 0.2,
        ..WireKnobs::default()
    };
    let none = WireKnobs {
        signal_c_table: "none".to_owned(),
        signal_layer_range: vec!["M1".to_owned(), "M9".to_owned()],
        ..WireKnobs::default()
    };
    for wk in [explicit, none] {
        let ctx = wire_ctx(with_rc(), &tk, &wk).unwrap();
        assert!(ctx.c_table.is_none() && ctx.notes.is_empty());
    }
}

#[test]
fn the_timer_build_gives_the_note_of_a_kit_without_a_table_once() {
    let tk = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "steiner".to_owned(),
        ..TimingKnobs::default()
    };
    let wk = WireKnobs {
        signal_layer_range: vec!["M1".to_owned(), "M9".to_owned()],
        ..WireKnobs::default()
    };
    let notes = build_notes(with_rc(), &tk, &wk);
    let ours: Vec<_> = notes
        .iter()
        .filter(|n| *n.code() == sc_timing::codes::WIRE_C_NO_TABLE)
        .collect();
    assert_eq!(ours.len(), 1, "{notes:?}");
    assert!(
        ours[0].message.contains("has no table"),
        "{}",
        ours[0].message
    );
    // With an explicit value or the table off the timer says nothing.
    let none = WireKnobs {
        signal_c_table: "none".to_owned(),
        ..wk
    };
    let notes = build_notes(with_rc(), &tk, &none);
    assert!(
        notes
            .iter()
            .all(|n| *n.code() != sc_timing::codes::WIRE_C_NO_TABLE),
        "{notes:?}"
    );
}
