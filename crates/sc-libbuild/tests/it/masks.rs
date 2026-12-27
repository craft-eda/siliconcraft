//! The mask data of a two-mask technology (`sc-io/testdata/lef/synth/two_mask_*.lef`): what the
//! compiled library keeps, the round trip through the file and the diagnostics.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::{Diagnostic, Severity};
use sc_core::id::LayerId;
use sc_db::library::{
    KeepOutMask, LayerMaskShift, Library, Master, RoutingTableKind, ShiftClass, decode,
    unhonoured_rule_warnings,
};
use sc_libbuild::{Built, FitKnobs, LibInputs, SourceFile, build_multi};

const TECH: &str = include_str!("../../../sc-io/testdata/lef/synth/two_mask_tech.lef");
const CELLS: &str = include_str!("../../../sc-io/testdata/lef/synth/two_mask_cells.lef");

const M1: LayerId = LayerId::new(0);
const VIA1: LayerId = LayerId::new(1);
const M2: LayerId = LayerId::new(2);
const M3: LayerId = LayerId::new(4);

fn liberty() -> String {
    let cell = |name: &str| {
        format!(
            "cell ({name}) {{ pin (A) {{ direction : input; capacitance : 1; }} \
             pin (Y) {{ direction : output; function : \"!A\"; }} }}"
        )
    };
    format!(
        "library (two_mask) {{ delay_model : table_lookup; time_unit : \"1ps\"; \
         capacitive_load_unit (1,ff); voltage_unit : \"1V\"; {} {} }}",
        cell("fixed"),
        cell("free")
    )
}

fn file(path: &str, text: &str) -> SourceFile {
    SourceFile {
        path: path.into(),
        bytes: text.as_bytes().to_vec(),
    }
}

fn run(tech: &str, cells: &str) -> Result<Built, Vec<Diagnostic>> {
    let inputs = LibInputs {
        liberty: file("m.lib", &liberty()),
        tech_lef: file("t.tlef", tech),
        cell_lefs: vec![file("c.lef", cells)],
    };
    build_multi(&inputs, &[], &FitKnobs::default(), "test")
}

fn built() -> Built {
    run(TECH, CELLS).unwrap_or_else(|d| panic!("{d:#?}"))
}

/// `text` with the one `old` replaced.
fn with(text: &str, old: &str, new: &str) -> String {
    assert_eq!(text.matches(old).count(), 1, "{old}");
    text.replace(old, new)
}

fn coded<'a>(diags: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
    diags.iter().filter(|d| d.code().as_str() == code).collect()
}

fn master<'a>(lib: &'a Library, name: &str) -> &'a Master {
    lib.masters.iter().find(|m| m.name == name).unwrap()
}

/// The (layer, mask) of each shape of a pin.
fn pin_masks(m: &Master, pin: &str) -> Vec<(LayerId, Option<u32>)> {
    let p = m.pins.iter().find(|p| p.name == pin).unwrap();
    p.shapes.iter().map(|s| (s.layer, s.mask)).collect()
}

#[test]
fn the_compiled_library_keeps_every_mask_through_a_round_trip() {
    let b = built();
    let lib = decode(&b.bytes).unwrap().0;
    assert_eq!(lib, b.library);
    let masks: Vec<_> = lib.layers.iter().map(|l| l.masks).collect();
    assert_eq!(masks, [Some(2), Some(2), Some(2), None, None]);
    assert!(!lib.fixed_mask);
    assert_eq!(
        lib.mask_shift,
        [LayerMaskShift {
            layers: vec![M2],
            macro_classes: vec![ShiftClass::Block],
        }]
    );

    let fixed = master(&lib, "fixed");
    assert!(fixed.fixed_mask);
    assert_eq!(fixed.mask_shift, []);
    assert_eq!(pin_masks(fixed, "A"), [(M1, Some(1)), (M1, Some(2))]);
    assert_eq!(pin_masks(fixed, "Y"), [(M2, Some(2)), (M3, None)]);
    let obs: Vec<_> = fixed
        .obstructions
        .iter()
        .map(|s| (s.layer, s.mask))
        .collect();
    assert_eq!(obs, [(M1, Some(1)), (VIA1, Some(2)), (M2, None)]);

    let free = master(&lib, "free");
    assert!(!free.fixed_mask);
    assert_eq!(free.mask_shift, [M1, VIA1]);
    assert_eq!(pin_masks(free, "A"), [(M1, None), (M1, Some(2))]);
    assert_eq!(pin_masks(free, "Y"), [(M2, None)]);

    let via: Vec<_> = lib.route.vias[0]
        .shapes
        .iter()
        .map(|s| (s.layer, s.mask))
        .collect();
    assert_eq!(
        via,
        [(M1, None), (VIA1, Some(1)), (VIA1, Some(2)), (M2, Some(2))]
    );

    let keepout: Vec<_> = lib.route.layers[0]
        .eol_keepout
        .iter()
        .map(|k| k.mask)
        .collect();
    assert_eq!(
        keepout,
        [
            Some(KeepOutMask::Number {
                mask: 2,
                two_sides: true,
                same_mask: false
            }),
            Some(KeepOutMask::Same),
            Some(KeepOutMask::Different),
        ]
    );
    let cut: Vec<_> = lib.route.layers[1]
        .cut_spacing_tables
        .iter()
        .map(|t| (t.same_mask, t.default))
        .collect();
    assert_eq!(cut, [(true, Some(120)), (false, Some(90))]);
    assert!(matches!(
        lib.route.layers[2].routing_spacing_tables[0].kind,
        RoutingTableKind::TwoWidths { mask: Some(1), .. }
    ));

    for code in ["LB0170", "LB0171", "LB0172"] {
        assert_eq!(coded(&b.diags, code), Vec::<&Diagnostic>::new(), "{code}");
    }
}

#[test]
fn the_mask_counts_and_clauses_that_nothing_honours_are_warned() {
    let lib = built().library;
    let mask: Vec<String> = unhonoured_rule_warnings(&lib)
        .into_iter()
        .filter(|d| d.message.contains("MASK"))
        .map(|d| format!("{} {}", d.code().as_str(), d.message))
        .collect();
    let want = |layer: &str, rule: &str| {
        format!("DB0041 layer {layer}: the router does not honour the rule {rule}")
    };
    assert_eq!(
        mask,
        [
            want("m1", "MASK"),
            want("m1", "LEF58_EOLKEEPOUT MASK, DIFFMASK or SAMEMASK"),
            want("via1", "MASK"),
            want("via1", "LEF58_SPACINGTABLE CUTCLASS SAMEMASK"),
            want("m2", "MASK"),
        ]
    );
}

fn errors(tech: &str, cells: &str, code: &str) -> Vec<String> {
    let diags = run(tech, cells).err().unwrap_or_else(|| panic!("no error"));
    let found = coded(&diags, code);
    assert!(
        found.iter().all(|d| d.severity() == Severity::Error),
        "{diags:#?}"
    );
    found.iter().map(|d| d.message.clone()).collect()
}

#[test]
fn a_mask_above_the_count_of_its_layer_is_an_error() {
    let cells = with(
        CELLS,
        "RECT MASK 1 0.05 0.1 0.15 0.3",
        "RECT MASK 3 0.05 0.1 0.15 0.3",
    );
    assert_eq!(
        errors(TECH, &cells, "LB0170"),
        ["macro fixed pin A: mask 3 on layer m1, which has 2 mask(s)"]
    );
    // A layer without `MASK` has one mask.
    let cells = with(CELLS, "RECT 0.1 0.4 0.5 0.6", "RECT MASK 2 0.1 0.4 0.5 0.6");
    assert_eq!(
        errors(TECH, &cells, "LB0170"),
        ["macro fixed pin Y: mask 2 on layer m3, which has 1 mask(s)"]
    );
    let cells = with(CELLS, "RECT MASK 1 0.05 0.7", "RECT MASK 5 0.05 0.7");
    assert_eq!(
        errors(TECH, &cells, "LB0170"),
        ["macro fixed OBS: mask 5 on layer m1, which has 2 mask(s)"]
    );
    let tech = with(TECH, "POLYGON MASK 2", "POLYGON MASK 4");
    assert_eq!(
        errors(&tech, CELLS, "LB0170"),
        ["via via1_two: mask 4 on layer m2, which has 2 mask(s)"]
    );
    let tech = with(TECH, "MASK 2 TWOSIDES", "MASK 3 TWOSIDES");
    assert_eq!(
        errors(&tech, CELLS, "LB0170"),
        ["layer m1 LEF58_EOLKEEPOUT: mask 3 on layer m1, which has 2 mask(s)"]
    );
    let tech = with(TECH, "TWOWIDTHS MASK 1", "TWOWIDTHS MASK 3");
    assert_eq!(
        errors(&tech, CELLS, "LB0170"),
        ["layer m2 LEF58_SPACINGTABLE: mask 3 on layer m2, which has 2 mask(s)"]
    );
}

#[test]
fn a_via_with_masks_on_some_cuts_only_is_an_error() {
    let tech = with(TECH, "RECT MASK 2 0.05", "RECT 0.05");
    assert_eq!(
        errors(&tech, CELLS, "LB0172"),
        ["via via1_two: some cuts have a `MASK` and some have none"]
    );
}

fn unmasked(tech: &str, cells: &str) -> Vec<(String, u64)> {
    let b = run(tech, cells).unwrap_or_else(|d| panic!("{d:#?}"));
    coded(&b.diags, "LB0171")
        .iter()
        .map(|d| {
            assert_eq!(d.severity(), Severity::Warning);
            (d.message.clone(), d.payload["count"].as_u64().unwrap())
        })
        .collect()
}

const FIXED_M1: &str = "macro fixed has FIXEDMASK and a shape without `MASK` on layer m1, which \
                        has several masks";

#[test]
fn a_shape_without_a_mask_in_a_fixed_macro_is_warned() {
    // A pin shape and an obstruction of the macro with `FIXEDMASK`.
    let cells = with(
        CELLS,
        "RECT MASK 1 0.05 0.1 0.15 0.3",
        "RECT 0.05 0.1 0.15 0.3",
    );
    let cells = with(&cells, "RECT MASK 1 0.05 0.7", "RECT 0.05 0.7");
    assert_eq!(
        unmasked(TECH, &cells),
        [(format!("{FIXED_M1} (2 occurrences)"), 2)]
    );
    // The obstruction without its `SPACING` needs a mask.
    let cells = with(CELLS, "LAYER m2 SPACING 0.1 ;", "LAYER m2 ;");
    assert_eq!(unmasked(TECH, &cells).len(), 1);
    // The library `FIXEDMASK` also covers the macro `free`: its m1 shape may shift (the macro
    // property), its m2 pin may not (the library statement is for blocks).
    let tech = with(
        TECH,
        "\nPROPERTYDEFINITIONS\n",
        "\nFIXEDMASK ;\nPROPERTYDEFINITIONS\n",
    );
    assert_eq!(
        unmasked(&tech, CELLS),
        [(
            "macro free has FIXEDMASK and a shape without `MASK` on layer m2, which has several \
             masks"
                .to_owned(),
            1
        )]
    );
    // The same statement for core cells exempts it.
    let tech = with(&tech, "MACROCLASS BLOCK", "MACROCLASS CORE ENDCAP");
    assert_eq!(unmasked(&tech, CELLS), []);
    let b = run(&tech, CELLS).unwrap();
    assert!(b.library.fixed_mask);
}

#[test]
fn a_library_without_masks_has_no_mask_data() {
    let strip = |s: &str| {
        let mut s = s.replace("  MASK 2 ;\n", "").replace("FIXEDMASK ;", "");
        for n in ["MASK 1 ", "MASK 2 "] {
            s = s.replace(&format!("RECT {n}"), "RECT ");
            s = s.replace(&format!("POLYGON {n}"), "POLYGON ");
        }
        s.replace("MASK 2 TWOSIDES", "")
            .replace("SAMEMASK ;", ";")
            .replace("DIFFMASK ;", ";")
            .replace("SAMEMASK CUTCLASS", "CUTCLASS")
            .replace("TWOWIDTHS MASK 1", "TWOWIDTHS")
    };
    let b = run(&strip(TECH), &strip(CELLS)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(b.library.layers.iter().all(|l| l.masks.is_none()));
    let shapes = b.library.masters.iter().flat_map(|m| {
        m.obstructions
            .iter()
            .chain(m.pins.iter().flat_map(|p| &p.shapes))
    });
    assert!(shapes.into_iter().all(|s| s.mask.is_none()));
    assert!(
        unhonoured_rule_warnings(&b.library)
            .iter()
            .all(|d| !d.message.contains("MASK"))
    );
}
