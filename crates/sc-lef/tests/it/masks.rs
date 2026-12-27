//! The mask statements of a LEF file: the mask count of a layer, `FIXEDMASK`, the layer mask
//! shift property and the mask clauses of rules. The values are invented.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_lef::{KeepOutMask, Lef, read};

fn ok(src: &str) -> (Lef, Vec<Diagnostic>) {
    read(src.as_bytes(), "t.lef").unwrap_or_else(|d| panic!("{d:#?}"))
}

/// The one error of `src`: its code and message.
fn error(src: &str) -> (String, String) {
    let d = read(src.as_bytes(), "t.lef").unwrap_err();
    let errors: Vec<_> = d
        .iter()
        .filter(|d| d.severity() == sc_api::diag::Severity::Error)
        .collect();
    let [e] = errors[..] else { panic!("{d:#?}") };
    (e.code().as_str().to_owned(), e.message.clone())
}

fn layer(mask: &str) -> String {
    format!("VERSION 5.8 ;\nLAYER m1\n TYPE ROUTING ;\n {mask}\nEND m1\n")
}

#[test]
fn the_mask_count_of_a_layer_is_read_and_is_at_least_two() {
    let (lef, d) = ok(&layer("MASK 3 ;"));
    assert_eq!(lef.layers[0].masks, Some(3));
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(ok(&layer("")).0.layers[0].masks, None);
    for bad in ["1", "0", "x", "2.5"] {
        let (code, msg) = error(&layer(&format!("MASK {bad} ;")));
        assert_eq!(code, "LEF0005");
        assert!(msg.contains("takes an integer of at least 2"), "{msg}");
    }
}

#[test]
fn fixedmask_and_layer_mask_shift_are_read() {
    let src = "VERSION 5.8 ;\nFIXEDMASK ;\nPROPERTYDEFINITIONS\n LIBRARY LEF58_LAYERMASKSHIFT \
               STRING \"LAYERMASKSHIFT m1 v1 MACROCLASS CORE ENDCAP ; LAYERMASKSHIFT m2 ;\" ;\n \
               LIBRARY other STRING \"kept out\" ;\n MACRO note STRING ;\nEND PROPERTYDEFINITIONS\n\
               MACRO a\n FIXEDMASK ;\n PROPERTY LEF58_LAYERMASKSHIFT \"LAYERMASKSHIFT m2 m3 ;\" ;\n\
               END a\nMACRO b\nEND b\n";
    let (lef, d) = ok(src);
    assert!(lef.fixed_mask);
    let shifts: Vec<_> = lef
        .mask_shift
        .iter()
        .map(|s| (s.layers.clone(), s.macro_classes.clone()))
        .collect();
    assert_eq!(
        shifts,
        [
            (
                vec!["m1".to_owned(), "v1".to_owned()],
                vec!["CORE".to_owned(), "ENDCAP".to_owned()]
            ),
            (vec!["m2".to_owned()], Vec::new()),
        ]
    );
    let a = &lef.macros[0];
    assert!(a.fixed_mask);
    let names: Vec<_> = a.mask_shift.iter().map(|s| s.value.as_str()).collect();
    assert_eq!(names, ["m2", "m3"]);
    assert!(a.properties.is_empty(), "{:?}", a.properties);
    assert!(!lef.macros[1].fixed_mask && lef.macros[1].mask_shift.is_empty());
    // Only the note of the skipped definitions.
    assert!(d.iter().all(|d| !d.message.contains("mask")), "{d:?}");
}

#[test]
fn a_bad_layer_mask_shift_is_an_error() {
    let lib = |v: &str| {
        format!(
            "VERSION 5.8 ;\nPROPERTYDEFINITIONS\n LIBRARY LEF58_LAYERMASKSHIFT STRING \"{v}\" ;\n\
             END PROPERTYDEFINITIONS\n"
        )
    };
    for (value, want) in [
        ("LAYERMASKSHIFT m1", "is not closed by `;`"),
        ("LAYERMASKSHIFT ;", "needs a layer"),
        ("LAYERMASKSHIFT m1 MACROCLASS BUMP ;", "takes `RING`"),
        ("SHIFT m1 ;", "expects `LAYERMASKSHIFT`"),
        ("", "has no `LAYERMASKSHIFT`"),
    ] {
        let (code, msg) = error(&lib(value));
        assert_eq!(code, "LEF0005", "{value}");
        assert!(msg.contains(want), "{value}: {msg}");
    }
    // `MACROCLASS` is a clause of the library property only.
    let (code, msg) = error(
        "VERSION 5.8 ;\nMACRO a\n PROPERTY LEF58_LAYERMASKSHIFT \"LAYERMASKSHIFT m1 MACROCLASS \
         CORE ;\" ;\nEND a\n",
    );
    assert_eq!(code, "LEF0005");
    assert!(msg.contains("is not closed by `;`"), "{msg}");
}

#[test]
fn shapes_keep_their_mask_and_the_spacing_override_of_their_obstruction_layer() {
    let src = "VERSION 5.8 ;\nVIA v\n LAYER c ;\n RECT MASK 2 0 0 1 1 ;\n RECT 2 0 3 1 ;\n \
               POLYGON MASK 1 0 0 1 0 1 1 ;\nEND v\nMACRO m\n OBS\n  LAYER a SPACING 0.1 ;\n  \
               RECT 0 0 1 1 ;\n  POLYGON 0 0 1 0 1 1 ;\n  LAYER b ;\n  RECT 0 0 1 1 ;\n  LAYER a \
               DESIGNRULEWIDTH 0.1 ;\n  RECT 0 0 1 1 ;\n END\nEND m\n";
    let (lef, _) = ok(src);
    let l = &lef.vias[0].layers[0];
    let masks: Vec<_> = l.rects.iter().map(|r| r.mask).collect();
    assert_eq!(masks, [Some(2), None]);
    assert_eq!(l.polygons[0].mask, Some(1));
    let over: Vec<_> = lef.macros[0]
        .obs
        .iter()
        .map(|s| s.spacing_override)
        .collect();
    assert_eq!(over, [true, false, false]);
    assert!(lef.macros[0].obs_polygons[0].spacing_override);
}

fn routing(property: &str, value: &str) -> String {
    format!(
        "VERSION 5.8 ;\nLAYER m1\n TYPE ROUTING ;\n PROPERTY {property} \"{value}\" ;\nEND m1\n"
    )
}

#[test]
fn the_mask_clause_of_a_keep_out_rule_is_stored() {
    let rule = |clause: &str| {
        routing(
            "LEF58_EOLKEEPOUT",
            &format!(
                "EOLKEEPOUT 0.1 EXTENSION 0.1 0.2 0.3 CORNERONLY EXCEPTFROM FRONTEDGE {clause} ;"
            ),
        )
    };
    for (clause, want) in [
        ("", None),
        ("DIFFMASK", Some(KeepOutMask::Different)),
        ("SAMEMASK", Some(KeepOutMask::Same)),
        (
            "MASK 2",
            Some(KeepOutMask::Number {
                mask: 2,
                two_sides: false,
                same_mask: false,
            }),
        ),
    ] {
        assert_eq!(
            ok(&rule(clause)).0.layers[0].rules.eol_keepout[0].mask,
            want,
            "{clause}"
        );
    }
    for two in ["DIFFMASK SAMEMASK", "MASK 1 DIFFMASK", "SAMEMASK MASK 1"] {
        let (code, msg) = error(&rule(two));
        assert_eq!(code, "LEF0005", "{two}");
        assert!(msg.contains("after another mask clause"), "{two}: {msg}");
    }
}

#[test]
fn a_same_mask_cut_table_is_stored_and_not_as_an_unconditional_one() {
    let src = |clause: &str| {
        format!(
            "VERSION 5.8 ;\nLAYER c\n TYPE CUT ;\n PROPERTY LEF58_CUTCLASS \"CUTCLASS k WIDTH 0.1 ;\
             \" ;\n PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE DEFAULT 0.2 {clause} CUTCLASS k k \
             0.1 0.2 ;\" ;\nEND c\n"
        )
    };
    for (clause, same) in [("", false), ("SAMEMASK", true), ("SAMEMASK SAMENET", true)] {
        let (lef, d) = ok(&src(clause));
        let tables = &lef.layers[0].rules.cut_spacing_tables;
        assert_eq!(tables.len(), 1, "{clause}: {d:?}");
        assert_eq!(tables[0].same_mask, same, "{clause}");
        assert!(d.is_empty(), "{clause}: {d:?}");
    }
}
