//! The table of the signal wire capacitance by net length and the detour factors by sink count
//! are the default of a kit that has them; a kit without gets the notes `TIM0442` and
//! `TIM0449`, and an explicit value of the user wins (needs `SC_ASAP7`; the kit without a
//! table is that library set under another library name).
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_timing::para::wire_ctx;
use sc_timing::{TimingKnobs, WireKnobs};

use crate::layer_rc::{build_notes, clock_notes};

/// The ASAP7 library set under a library name that no stored kit file matches.
fn with_rc() -> &'static craft_db::LibSet {
    static S: std::sync::OnceLock<craft_db::LibSet> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        let mut set = crate::layer_rc::with_rc().clone();
        let mut lib = (*set.libs[0].library).clone();
        "nokit_lib".clone_into(&mut lib.name);
        set.libs[0].library = std::sync::Arc::new(lib);
        set
    })
}

#[test]
fn a_kit_without_a_table_gets_the_note_and_the_layer_mean() {
    // The layer above the last one has no RC in this kit, as in the bench kit entry.
    let wk = WireKnobs {
        signal_layer_range: vec!["M1".to_owned(), "M9".to_owned()],
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(with_rc(), &TimingKnobs::default(), &wk).unwrap();
    assert!(ctx.c_table.is_none());
    let [detour, note, slope] = ctx.notes.as_slice() else {
        panic!("the three notes of a kit with no table: {:?}", ctx.notes)
    };
    assert_eq!(*detour.code(), sc_timing::codes::WIRE_NO_DETOUR);
    assert_eq!(*slope.code(), sc_timing::codes::WIRE_NO_SLOPE);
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
        assert!(ctx.c_table.is_none());
        assert!(
            ctx.notes.iter().all(|n| [
                sc_timing::codes::WIRE_NO_DETOUR,
                sc_timing::codes::WIRE_NO_SLOPE
            ]
            .contains(n.code())),
            "{:?}",
            ctx.notes
        );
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

/// A kit without a clock row gives its clock nets the rates of the signal wires, and the timer
/// says so once, with the rates, when a clock net has a wire, which is with a propagated clock.
/// No note for an ideal clock, when the timer has no wire model, when a clock knob decides or
/// when the kit has a clock row.
#[test]
fn clock_nets_on_the_signal_rates_have_one_note_when_they_have_a_wire() {
    let signal = WireKnobs {
        signal_r_kohm_per_um: 0.001,
        signal_c_ff_per_um: 0.2,
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(with_rc(), &TimingKnobs::default(), &signal).unwrap();
    assert_eq!(ctx.clock_unit.clone().unwrap(), ctx.unit);
    let want = "library `nokit_lib` has no capacitance of clock nets and no `wire.clock_*` knob \
                is set; clock nets take the rates per um of signal wires: 0.001 kOhm horizontal \
                and 0.001 vertical, 0.2000 fF horizontal and 0.2000 vertical";
    assert_eq!(clock_notes(with_rc(), true, "propagated", &signal), [want]);
    let none = Vec::<String>::new();
    for clocks in ["sdc", "ideal"] {
        assert_eq!(
            clock_notes(with_rc(), true, clocks, &signal),
            none,
            "{clocks}"
        );
    }
    let pair = WireKnobs {
        clock_r_kohm_per_um: 0.002,
        clock_c_ff_per_um: 0.3,
        ..signal.clone()
    };
    assert_eq!(clock_notes(with_rc(), true, "propagated", &pair), none);
    let range = WireKnobs {
        clock_layer_range: vec!["M4".to_owned(), "M5".to_owned()],
        ..signal.clone()
    };
    assert_eq!(clock_notes(with_rc(), true, "propagated", &range), none);
    let kit = crate::layer_rc::with_rc();
    assert_eq!(clock_notes(kit, true, "propagated", &signal), none);
    let no_wire = TimingKnobs {
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    };
    let notes = build_notes(with_rc(), &no_wire, &signal);
    assert!(
        notes.iter().all(|n| n.code().as_str() != "TIM0463"),
        "{notes:?}"
    );
}

/// A kit with no detour factors takes the factor 1 and says so (`TIM0449`, naming the library
/// and the knob); rows of the user are the factors, with no note; a bad row is `TIM0450`.
#[test]
fn a_kit_without_detour_factors_gets_the_note_and_the_knob_gives_them() {
    let tk = TimingKnobs::default();
    let base = WireKnobs {
        signal_r_kohm_per_um: 0.001,
        signal_c_ff_per_um: 0.2,
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(with_rc(), &tk, &base).unwrap();
    assert!(ctx.detour.is_none());
    let [note, slope] = ctx.notes.as_slice() else {
        panic!("two notes: {:?}", ctx.notes)
    };
    assert_eq!(*slope.code(), sc_timing::codes::WIRE_NO_SLOPE);
    assert_eq!(note.code().as_str(), "TIM0449");
    let name = &with_rc().libs[0].library.name;
    assert!(
        note.message.contains(&format!(
            "library `{name}` has no detour factors by sink count and \
             `wire.signal_detour_by_sinks` gives none; signal wires take the factor 1"
        )),
        "{}",
        note.message
    );
    let lut = sc_steiner::Lut::load().unwrap();
    assert_eq!(
        ctx.env(lut).unit_at(false, 10.0, 20, None).unwrap(),
        ctx.unit
    );
    // The rows of the user: no note, and a net of 20 sinks has 1.1 times the wire.
    let rows = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let given = WireKnobs {
        signal_detour_by_sinks: rows(&["1:1", "17:1.1"]),
        ..base.clone()
    };
    let ctx = wire_ctx(with_rc(), &tk, &given).unwrap();
    assert!(
        ctx.notes
            .iter()
            .all(|n| *n.code() == sc_timing::codes::WIRE_NO_SLOPE),
        "{:?}",
        ctx.notes
    );
    let env = ctx.env(lut);
    assert_eq!(env.unit_at(false, 10.0, 16, None).unwrap(), ctx.unit);
    let u = env.unit_at(false, 10.0, 20, None).unwrap();
    assert_eq!(
        (u.h, u.via, u.sink_c),
        ((0.001 * 1.1, 0.2 * 1.1), ctx.unit.via, ctx.unit.sink_c)
    );
    // A clock net never takes the factor.
    assert_eq!(
        env.unit_at(true, 10.0, 20, None).unwrap(),
        ctx.clock_unit.clone().unwrap()
    );
    let bad = WireKnobs {
        signal_detour_by_sinks: rows(&["1:1", "1:1.1"]),
        ..base
    };
    let e = wire_ctx(with_rc(), &tk, &bad).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0450");
    assert!(
        e.message.contains(
            "`wire.signal_detour_by_sinks` row 1: the sink counts must start at 1 and increase"
        ),
        "{}",
        e.message
    );
}

/// ASAP7 has a kit file: with the resistance alone the table gives the capacitance and the
/// file the detour factors, with no note of a missing table or factor. Its routing layers
/// give no mean (the top layer has no RC), so a wire without a length takes the last row of
/// the table and the build says so (`TIM0451`). A layer range or an explicit capacitance
/// takes the place of the table and keeps the factors.
#[test]
fn the_asap7_kit_takes_its_table_and_its_detour_factors() {
    let asap7 = crate::layer_rc::with_rc();
    let tk = TimingKnobs::default();
    let r_only = WireKnobs {
        signal_r_kohm_per_um: 0.026_568_4,
        ..WireKnobs::default()
    };
    let ctx = wire_ctx(asap7, &tk, &r_only).unwrap();
    let table = ctx.c_table.clone().expect("the table of the kit");
    assert_eq!(table.library, "asap7sc7p5t");
    let detour = ctx.detour.clone().expect("the detour factors of the kit");
    assert_eq!(detour.rows.first().unwrap().sinks, 1);
    assert!(detour.factor(1) < detour.factor(20), "{detour:?}");
    let [note, slope] = ctx.notes.as_slice() else {
        panic!("two notes: {:?}", ctx.notes)
    };
    assert_eq!(*slope.code(), sc_timing::codes::WIRE_NO_SLOPE);
    assert_eq!(note.code().as_str(), "TIM0451");
    let last = table.rows.last().unwrap().rate;
    assert!(
        note.message
            .contains("the routing layers give no mean capacitance (TIM0403: ")
            && note.message.contains(&format!(
                "takes the last row of the table of the kit, {last:.4} fF per um"
            )),
        "{}",
        note.message
    );
    assert_eq!(ctx.unit.h, (0.026_568_4, last));
    assert_eq!(ctx.unit.v, (0.026_568_4, last));
    // A net of 2 um with one sink: the table at the detoured length, times the factor.
    let lut = sc_steiner::Lut::load().unwrap();
    let u = ctx.env(lut).unit_at(false, 2.0, 1, None).unwrap();
    let f = detour.factor(1);
    assert_eq!(u.h, (0.026_568_4 * f, table.rate(2.0 * f) * f));
    // An explicit pair: no table, the factors stay, no note.
    let explicit = WireKnobs {
        signal_c_ff_per_um: 0.16579,
        ..r_only
    };
    let ctx = wire_ctx(asap7, &tk, &explicit).unwrap();
    assert!(ctx.c_table.is_none() && ctx.detour.is_some());
    assert!(
        ctx.notes
            .iter()
            .all(|n| *n.code() == sc_timing::codes::WIRE_NO_SLOPE),
        "{:?}",
        ctx.notes
    );
    // The factor 1 by choice.
    let off = WireKnobs {
        signal_detour_by_sinks: vec!["1:1".to_owned()],
        ..explicit
    };
    let ctx = wire_ctx(asap7, &tk, &off).unwrap();
    assert!(
        ctx.notes
            .iter()
            .all(|n| *n.code() == sc_timing::codes::WIRE_NO_SLOPE),
        "{:?}",
        ctx.notes
    );
    assert_eq!(
        ctx.env(lut).unit_at(false, 2.0, 30, None).unwrap(),
        ctx.unit
    );
}

/// The made-up file for fine layers, without the ends of the lowest one.
fn fine_model(names: &[&str]) -> Vec<u8> {
    let mut content = craft_rckit::testing::fine(names);
    let ends = format!("{} with", names[0]);
    for (_, set) in &mut content.capacitance {
        set.patterns
            .retain(|p| !(p.per_box && p.pattern.starts_with(&ends)));
    }
    craft_rckit::testing::bytes(content)
}

/// A library with a model takes the resistance and the capacitance of the same two layers, no table
/// of a kit and no value of a knob.
///
/// Breaks when the mean of the layers, a fitted table or a knob reaches the estimate.
#[test]
fn a_library_with_a_model_has_one_source() {
    use craft_db::library::{LayerKind, RcChoices, RcModel};
    let mut set = crate::layer_rc::with_rc().clone();
    let mut lib = (*set.libs[0].library).clone();
    // The kit has a table by net length, so the model must take its place.
    let tk = TimingKnobs::default();
    assert!(
        wire_ctx(&set, &tk, &WireKnobs::default())
            .unwrap()
            .c_table
            .is_some()
    );
    let routing = |l: &craft_db::library::Layer| l.kind == LayerKind::Routing;
    let names: Vec<String> = lib
        .layers
        .iter()
        .filter(|l| routing(l))
        .map(|l| l.name.clone())
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let bytes = fine_model(&refs);
    let choices = RcChoices {
        corner: "test".to_owned(),
        temp_c: 25.0,
        track_fill: 0.5,
        nominal_resistance: Vec::new(),
        layers: names.iter().cloned().map(Some).collect(),
    };
    let rc = RcModel::new("m", bytes, choices).unwrap();
    lib.rc_model = Some(std::sync::Arc::new(rc));
    // Made up, and all different.
    for (i, l) in (1_u32..).zip(lib.layers.iter_mut().filter(|l| routing(l))) {
        l.r_kohm_per_um = Some(0.01 * f64::from(i));
        l.c_ff_per_um = Some(0.1 * f64::from(i));
    }
    let layers = lib.layers.clone();
    set.libs[0].library = std::sync::Arc::new(lib);
    let ctx = wire_ctx(&set, &tk, &WireKnobs::default()).unwrap();
    assert!(ctx.c_table.is_none());
    for (r, c) in [ctx.unit.h, ctx.unit.v] {
        let l = layers
            .iter()
            .find(|l| l.r_kohm_per_um == Some(r) && routing(l))
            .unwrap();
        assert_eq!(l.c_ff_per_um, Some(c), "{}", l.name);
    }
    assert_ne!(ctx.unit.h, ctx.unit.v);
    let clock = ctx.clock_unit.unwrap();
    // The kit has a clock row, which a library with a model does not read.
    assert_eq!((clock.h, clock.v), (ctx.unit.h, ctx.unit.v));
    assert!(ctx.clock_note.is_none());
    // The table and the slope are not used.
    let codes: Vec<&str> = ctx.notes.iter().map(|n| n.code().as_str()).collect();
    assert!(
        !codes.contains(&"TIM0442") && !codes.contains(&"TIM0452"),
        "{codes:?}"
    );
    // The stacks have the ends and landings of the model, and the clock has none. The file has no ends
    // for the lowest layer, which is said.
    let lib = &set.libs[0].library;
    let (rc, dbu) = (
        lib.rc_model.as_ref().unwrap(),
        f64::from(lib.dbu_per_micron),
    );
    let stack = rc.stack(&lib.layers, dbu).unwrap();
    let all = stack.stacks(rc, &lib.layers, &lib.route.vias, dbu).unwrap();
    let on = |rate: f64| {
        layers
            .iter()
            .filter(|l| routing(l))
            .position(|l| l.r_kohm_per_um == Some(rate))
            .unwrap()
    };
    let [h, v] = [ctx.unit.h.0, ctx.unit.v.0].map(on);
    let via = ctx.unit.via;
    assert_eq!(via.pin_c, [h, v].map(|m| all.stack(0, m, [false, true])));
    assert_eq!(via.bend_c, all.stack(h, v, [true; 2]));
    assert!(via.bend_c >= 2.0 * craft_rckit::testing::END && via.pin_c[1] > via.bend_c);
    assert_eq!((clock.via.pin_c, clock.via.bend_c), ([0.0; 2], 0.0));
    let note = ctx.notes.iter().find(|n| n.code().as_str() == "TIM0462");
    assert!(note.unwrap().message.contains(&names[0]), "{note:?}");

    let given = WireKnobs {
        signal_r_kohm_per_um: 0.01,
        clock_c_ff_per_um: 0.2,
        signal_c_slope_ff: 0.0,
        signal_c_sink_ff: 0.1,
        ..WireKnobs::default()
    };
    let e = wire_ctx(&set, &tk, &given).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0461");
    assert!(
        e.message.ends_with("wire.signal_r_kohm_per_um, wire.clock_c_ff_per_um, wire.signal_c_slope_ff, wire.signal_c_sink_ff"),
        "{}",
        e.message
    );
}

/// Breaks when a model that leaves out the layer of the pins gives every via stack 0, or does not say what is
/// missing.
#[test]
fn a_model_without_the_layer_of_the_pins_keeps_the_rest_of_the_stacks() {
    use craft_db::library::{LayerKind, RcChoices, RcModel};
    let mut set = crate::layer_rc::with_rc().clone();
    let mut lib = (*set.libs[0].library).clone();
    let routing = |l: &&craft_db::library::Layer| l.kind == LayerKind::Routing;
    let names: Vec<String> = lib
        .layers
        .iter()
        .filter(routing)
        .map(|l| l.name.clone())
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let choices = RcChoices {
        corner: "test".to_owned(),
        temp_c: 25.0,
        track_fill: 0.5,
        nominal_resistance: Vec::new(),
        layers: names
            .iter()
            .map(|n| (*n != names[0]).then(|| n.clone()))
            .collect(),
    };
    let bytes = craft_rckit::testing::bytes(craft_rckit::testing::fine(&refs));
    lib.rc_model = Some(std::sync::Arc::new(
        RcModel::new("m", bytes, choices).unwrap(),
    ));
    for l in &mut lib.layers {
        if l.kind == LayerKind::Routing && l.name != names[0] {
            (l.r_kohm_per_um, l.c_ff_per_um) = (Some(0.01), Some(0.1));
        }
    }
    set.libs[0].library = std::sync::Arc::new(lib);
    let ctx = wire_ctx(&set, &TimingKnobs::default(), &WireKnobs::default()).unwrap();
    let via = ctx.unit.via;
    let least = craft_rckit::testing::END;
    assert!(via.bend_c >= 2.0 * least, "{via:?}");
    assert!(via.end_c.iter().all(|c| *c >= least), "{via:?}");
    assert!(via.pin_c.iter().all(|c| *c >= least), "{via:?}");
    let note = ctx.notes.iter().find(|n| n.code().as_str() == "TIM0462");
    let text = &note.unwrap().message;
    assert!(text.contains(&format!(": {};", names[0])), "{text}");
}
