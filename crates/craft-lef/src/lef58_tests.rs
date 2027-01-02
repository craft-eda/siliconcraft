//! Construct tests of the `LEF58_*` properties, `MINSIZE`, `MINIMUMCUT`, the antenna
//! statements and the non-default rules.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "test code"
)]

use crate::{
    AdjacentCuts, AdjacentEnclosure, AdjacentPrl, AntennaRatio, AreaEdgeLength, AreaRule,
    ConvexOnly, CornerKind, CutClassRef, CutEdge, CutEnclosureKind, CutExceptEnclosure,
    CutSameKind, CutTableEntry, EnclosureSide, EolEnclosure, EolEnclosureNeed, EolLength,
    ExactSpanLength, ExceptSame, KeepOutClauses, KeepOutCut, KeepOutEdge, KeepOutLineEnd,
    KeepOutMask, KeepOutOtherEol, KeepOutWay, LayerRules, LineEndGap, MinSize, RoutingSpacingTable,
    RoutingTableKind, SpacingTable, SpanAllowance, SpanLengthRow, SpanLengthTable, SpanRowEol,
    TwoWidthsRow,
};
use craft_api::diag::Diagnostic;

use crate::{Lef, read};

/// A file with one layer of `kind` and the statements `body`.
fn layer(kind: &str, body: &str) -> String {
    format!("VERSION 5.8 ;\nLAYER x\n  TYPE {kind} ;\n{body}\nEND x\n")
}

fn ok(src: &str) -> (Lef, Vec<Diagnostic>) {
    read(src.as_bytes(), "t.lef").unwrap_or_else(|d| panic!("{d:#?}"))
}

fn rules(src: &str) -> (LayerRules, Vec<Diagnostic>) {
    let (lef, d) = ok(src);
    (lef.layers[0].rules.clone(), d)
}

/// The rules of a routing layer with one property.
fn routing(prop: &str, value: &str) -> (LayerRules, Vec<Diagnostic>) {
    rules(&layer(
        "ROUTING",
        &format!("  PROPERTY {prop} \"{value}\" ;"),
    ))
}

/// The rules of a cut layer with two classes `a` and `b` and one property.
fn cut(prop: &str, value: &str) -> (LayerRules, Vec<Diagnostic>) {
    rules(&layer(
        "CUT",
        &format!(
            "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ; CUTCLASS b WIDTH 0.1 LENGTH 0.2 ;\" ;\n  PROPERTY {prop} \"{value}\" ;"
        ),
    ))
}

/// The (code, context, construct) of each diagnostic.
fn notes(d: &[Diagnostic]) -> Vec<(String, String, String)> {
    d.iter()
        .map(|d| {
            (
                d.code().as_str().to_owned(),
                d.payload["context"].as_str().unwrap_or("").to_owned(),
                d.payload["construct"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect()
}

fn note(code: &str, ctx: &str, name: &str) -> Vec<(String, String, String)> {
    vec![(code.to_owned(), ctx.to_owned(), name.to_owned())]
}

/// The codes and messages of a file that does not read.
fn errors(src: &str) -> Vec<(String, String)> {
    read(src.as_bytes(), "t.lef")
        .err()
        .unwrap_or_else(|| panic!("reads: {src}"))
        .iter()
        .filter(|d| d.severity() == craft_api::diag::Severity::Error)
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

fn one_error(src: &str, code: &str, part: &str) {
    let e = errors(src);
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0].0, code, "{e:?}");
    assert!(e[0].1.contains(part), "{e:?}");
}

#[test]
fn eol_spacing_reads_every_clause() {
    let (r, d) = routing(
        "LEF58_SPACING",
        "SPACING 0.1 ENDOFLINE 0.2 EXACTWIDTH WRONGDIRSPACING 0.3 OPPOSITEWIDTH 0.4 WITHIN 0.5 0.6 \
         SAMEMASK ENDPRLSPACING 0.7 PRL 0.8 ENDTOEND 0.9 1.1 1.2 EXTENSION 1.3 1.4 OTHERENDWIDTH 1.5 \
         MINLENGTH 1.6 TWOSIDES PARALLELEDGE SUBTRACTEOLWIDTH 1.7 WITHIN 1.8 PRL 1.9 MINLENGTH 2.1 \
         TWOEDGES SAMEMETAL NONEOLCORNERONLY PARALLELSAMEMASK ENCLOSECUT BELOW 2.2 CUTSPACING 2.3 \
         ALLCUTS ;",
    );
    assert!(d.is_empty(), "{d:?}");
    let [e] = &r.eol_spacing[..] else { panic!() };
    assert_eq!((e.space, e.eol_width, e.exact_width), (0.1, 0.2, true));
    assert_eq!(
        (e.wrong_dir_space, e.opposite_width),
        (Some(0.3), Some(0.4))
    );
    assert_eq!(
        (e.within, e.wrong_dir_within, e.same_mask),
        (0.5, Some(0.6), true)
    );
    assert_eq!(e.end_prl, Some((0.7, 0.8)));
    let t = e.end_to_end.as_ref().unwrap();
    assert_eq!(
        (t.space, t.cut_space, t.extension, t.other_end_width),
        (0.9, Some((1.1, 1.2)), Some((1.3, Some(1.4))), Some(1.5))
    );
    assert_eq!(
        e.length,
        Some(EolLength::Min {
            length: 1.6,
            two_sides: true
        })
    );
    let p = e.parallel_edge.as_ref().unwrap();
    assert!(p.subtract_eol_width && p.two_edges && p.same_metal);
    assert!(p.non_eol_corner_only && p.parallel_same_mask);
    assert_eq!(
        (p.space, p.within, p.prl, p.min_length),
        (1.7, 1.8, Some(1.9), Some(2.1))
    );
    let c = e.enclose_cut.as_ref().unwrap();
    assert_eq!(
        (c.side, c.within, c.cut_spacing, c.all_cuts),
        (Some(EnclosureSide::Below), 2.2, 2.3, true)
    );
}

#[test]
fn eol_spacing_minimal_and_without_a_last_semicolon() {
    let (r, d) = routing(
        "LEF58_SPACING",
        "SPACING 0.1 ENDOFLINE 0.2 WITHIN 0.3 MAXLENGTH 0.4 ; SPACING 0.5 ENDOFLINE 0.6 WITHIN 0.7",
    );
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(r.eol_spacing.len(), 2);
    let e = &r.eol_spacing[0];
    assert_eq!(e.length, Some(EolLength::Max(0.4)));
    assert!(e.end_to_end.is_none() && e.parallel_edge.is_none() && e.wrong_dir_within.is_none());
    assert_eq!(r.eol_spacing[1].within, 0.7);
}

#[test]
fn eol_spacing_clause_not_modelled_drops_the_rule_with_a_note() {
    let (r, d) = routing(
        "LEF58_SPACING",
        "SPACING 0.1 ENDOFLINE 0.2 WITHIN 0.3 EXCEPTEXACTWIDTH 0.1 0.2 ; SPACING 0.1 ENDOFLINE 0.2 WITHIN 0.3 ;",
    );
    assert_eq!(r.eol_spacing.len(), 1);
    assert_eq!(
        notes(&d),
        note("LEF0003", "LEF58_SPACING", "EXCEPTEXACTWIDTH")
    );
    let (r, d) = routing("LEF58_SPACING", "SPACING 0.1 WRONGDIRECTION 0.2 ;");
    assert_eq!(r.eol_spacing.len(), 0);
    // The rule is lost, and the layer keeps the fact that it has one.
    assert!(r.wrong_direction_spacing);
    let (r, _) = routing("LEF58_SPACING", "SPACING 0.1 ENDOFLINE 0.2 WITHIN 0.3 ;");
    assert!(!r.wrong_direction_spacing);
    assert_eq!(
        notes(&d),
        note("LEF0003", "LEF58_SPACING", "WRONGDIRECTION")
    );
}

#[test]
fn an_unknown_word_drops_the_rule_with_a_warning() {
    let (r, d) = routing(
        "LEF58_SPACING",
        "SPACING 0.1 ENDOFLINE 0.2 WITHIN 0.3 FROBNICATE ;",
    );
    assert_eq!(r.eol_spacing.len(), 0);
    assert_eq!(notes(&d), note("LEF0004", "LEF58_SPACING", "FROBNICATE"));
}

#[test]
fn a_bad_value_is_an_error() {
    one_error(
        &layer(
            "ROUTING",
            "  PROPERTY LEF58_SPACING \"SPACING 0.1 ENDOFLINE x WITHIN 0.3 ;\" ;",
        ),
        "LEF0005",
        "`x` is not a finite number",
    );
    // A clause of the property in the wrong place.
    one_error(
        &layer(
            "ROUTING",
            "  PROPERTY LEF58_EOLKEEPOUT \"EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXTENSION ;\" ;",
        ),
        "LEF0005",
        "`EXTENSION` does not fit here",
    );
}

#[test]
fn keep_out_keeps_the_order_of_the_extensions() {
    let (r, d) = routing(
        "LEF58_EOLKEEPOUT",
        "EOLKEEPOUT 0.1 EXTENSION 0.2 0.3 0.4 EXCEPTWITHIN 0.5 0.6 CORNERONLY ;",
    );
    assert!(d.is_empty(), "{d:?}");
    let k = &r.eol_keepout[0];
    assert_eq!(
        (k.eol_width, k.backward, k.side, k.forward),
        (0.1, 0.2, 0.3, 0.4)
    );
    assert_eq!((k.except_within, k.corner_only), (Some((0.5, 0.6)), true));
    let (r, d) = routing(
        "LEF58_EOLKEEPOUT",
        "EOLKEEPOUT 0.1 EXTENSION 0.2 0.3 0.4 CLASS w ;",
    );
    assert_eq!(r.eol_keepout.len(), 0);
    assert_eq!(notes(&d), note("LEF0003", "LEF58_EOLKEEPOUT", "CLASS"));
}

#[test]
fn corner_spacing_reads_both_corners() {
    let (r, d) = routing(
        "LEF58_CORNERSPACING",
        "CORNERSPACING CONVEXCORNER SAMEMASK CORNERONLY 0.1 EXCEPTEOL 0.2 EXCEPTJOGLENGTH 0.3 \
         EDGELENGTH 0.4 INCLUDELSHAPE EXCEPTSAMENET WIDTH 0 SPACING 0.5 WIDTH 0.6 SPACING 0.7 0.8 ; \
         CORNERSPACING CONCAVECORNER MINLENGTH 0.1 EXCEPTNOTCH EXCEPTSAMEMETAL WIDTH 0 SPACING 0.2 ;",
    );
    assert!(d.is_empty(), "{d:?}");
    let [a, b] = &r.corner_spacing[..] else {
        panic!()
    };
    let CornerKind::Convex {
        same_mask,
        only,
        except_eol,
    } = &a.corner
    else {
        panic!()
    };
    assert!(*same_mask);
    assert_eq!(only, &Some(ConvexOnly::CornerOnly(0.1)));
    let e = except_eol.as_ref().unwrap();
    assert_eq!(
        (e.eol_width, e.jog_length, e.edge_length, e.include_l_shape),
        (0.2, Some(0.3), Some(0.4), true)
    );
    assert_eq!(a.except_same, Some(ExceptSame::Net));
    assert_eq!(
        (a.rows[1].width, a.rows[1].spacing, a.rows[1].spacing2),
        (0.6, 0.7, Some(0.8))
    );
    assert_eq!(a.rows[0].spacing2, None);
    assert_eq!(
        b.corner,
        CornerKind::Concave {
            min_length: Some(0.1),
            except_notch: Some(None)
        }
    );
    assert_eq!(b.except_same, Some(ExceptSame::Metal));
    // Rows out of order are refused, and the rule needs its `;`.
    one_error(
        &layer(
            "ROUTING",
            "  PROPERTY LEF58_CORNERSPACING \"CORNERSPACING CONVEXCORNER WIDTH 1 SPACING 1 WIDTH 0 SPACING 1 ;\" ;",
        ),
        "LEF0005",
        "not ascending",
    );
    one_error(
        &layer(
            "ROUTING",
            "  PROPERTY LEF58_CORNERSPACING \"CORNERSPACING CONVEXCORNER WIDTH 0 SPACING 1\" ;",
        ),
        "LEF0005",
        "not closed by `;`",
    );
}

/// Breaks when the width against the direction is lost, the one along it is taken for it, or its loss
/// is not said.
#[test]
fn the_width_of_wires_against_the_direction() {
    let (r, d) = routing(
        "LEF58_MINWIDTH",
        "MINWIDTH 0.05 ; MINWIDTH 0.1 WRONGDIRECTION ;",
    );
    assert_eq!(r.wrong_way_min_width, Some(0.1));
    let lost: Vec<_> = d
        .iter()
        .filter(|d| d.message.contains("MINWIDTH"))
        .collect();
    assert_eq!(lost.len(), 1, "{d:?}");
    assert_eq!(lost[0].code().as_str(), "LEF0003");
    let (r, _) = routing("LEF58_MINWIDTH", "MINWIDTH 0.05 ;");
    assert_eq!(r.wrong_way_min_width, None);
}

/// Breaks when a form of the property that no reference defines is an error, or is lost without a note.
#[test]
fn a_width_against_the_direction_in_another_form_is_a_note() {
    for (value, width, notes) in [
        // The `;` at the end can be missing.
        ("MINWIDTH 0.1 WRONGDIRECTION", Some(0.1), 0),
        (
            "MINWIDTH 0.1 WRONGDIRECTION ; MINWIDTH 0.2 WRONGDIRECTION ;",
            Some(0.1),
            1,
        ),
        ("MINWIDTH 0 WRONGDIRECTION ;", None, 1),
        ("MINWIDTH WRONGDIRECTION ;", None, 1),
        ("MINWIDTH 0.1 SIDEWAYS ;", None, 1),
        ("MINWIDTH 0.1 WRONGDIRECTION MASK 1 ;", None, 1),
    ] {
        let (r, d) = routing("LEF58_MINWIDTH", value);
        assert_eq!(r.wrong_way_min_width, width, "{value}");
        let codes: Vec<&str> = d.iter().map(|d| d.code().as_str()).collect();
        assert_eq!(codes, vec!["LEF0003"; notes], "{value}: {d:?}");
    }
}

#[test]
fn width_table_pitch_on_grid_and_rect_only() {
    let (r, d) = routing(
        "LEF58_WIDTHTABLE",
        "WIDTHTABLE 0.1 0.2 0.4 WRONGDIRECTION ;",
    );
    assert!(d.is_empty(), "{d:?}");
    let t = &r.width_tables[0];
    assert_eq!(t.widths, [0.1, 0.2, 0.4]);
    assert!(t.wrong_direction && !t.orthogonal);
    let (r, _) = routing("LEF_CDN_WIDTHTABLE", "WIDTHTABLE 0.1 ORTHOGONAL ;");
    assert!(r.width_tables[0].orthogonal);
    one_error(
        &layer(
            "ROUTING",
            "  PROPERTY LEF58_WIDTHTABLE \"WIDTHTABLE 0.2 0.1 ;\" ;",
        ),
        "LEF0005",
        "not ascending",
    );
    let (r, _) = routing("LEF58_PITCH", "PITCH 0.036 FIRSTLASTPITCH 0.045 ;");
    let p = r.pitch.unwrap();
    assert_eq!(
        (p.pitch, p.pitch_y, p.first_last),
        (0.036, None, Some(0.045))
    );
    let (r, _) = routing("LEF58_PITCH", "PITCH 0.1 0.2 ;");
    assert_eq!(r.pitch.unwrap().pitch_y, Some(0.2));
    let (r, _) = routing("LEF58_RIGHTWAYONGRIDONLY", "RIGHTWAYONGRIDONLY CHECKMASK ;");
    assert!(r.right_way_on_grid_only.unwrap().check_mask);
    let (r, _) = routing("LEF58_RECTONLY", "RECTONLY ;");
    assert!(!r.rect_only.unwrap().except_non_core_pins);
    one_error(
        &layer(
            "ROUTING",
            "  PROPERTY LEF58_RECTONLY \"RECTONLY ;\" ;\n  PROPERTY LEF58_RECTONLY \"RECTONLY ;\" ;",
        ),
        "LEF0005",
        "given twice",
    );
}

#[test]
fn a_property_on_the_wrong_layer_kind() {
    // The property of the other kind is not applied, with one note.
    let (r, d) = rules(&layer(
        "ROUTING",
        "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ;\" ;",
    ));
    assert_eq!(r.cut_classes.len(), 0);
    assert_eq!(
        notes(&d),
        note("LEF0003", "LAYER PROPERTY OTHER KIND", "CUTCLASS")
    );
    let (r, d) = rules(&layer(
        "CUT",
        "  PROPERTY LEF58_EOLKEEPOUT \"EOLKEEPOUT 0.1 EXTENSION 0 0 0 ;\" ;",
    ));
    assert_eq!(r.eol_keepout.len(), 0);
    assert_eq!(
        notes(&d),
        note("LEF0003", "LAYER PROPERTY OTHER KIND", "EOLKEEPOUT")
    );
    // The cut and routing forms of a shared name are lost as a whole.
    let (_, d) = rules(&layer(
        "CUT",
        "  PROPERTY LEF58_SPACING \"SPACING 0.1 ;\" ;",
    ));
    assert_eq!(
        notes(&d),
        note("LEF0003", "LEF58_SPACING CUT PLAIN", "SPACING")
    );
}

#[test]
fn a_property_of_another_kind_is_lost_with_the_note_of_its_case() {
    // The references define these properties for other layer kinds, with their own grammar.
    for (kind, prop, value, construct) in [
        ("MASTERSLICE", "LEF58_SPACING", "SPACING 0.1 ;", "SPACING"),
        ("OVERLAP", "LEF58_SPACING", "SPACING 0.1 ;", "SPACING"),
        ("IMPLANT", "LEF58_SPACING", "SPACING 0.1 ;", "SPACING"),
        (
            "IMPLANT",
            "LEF58_CORNERSPACING",
            "CORNERSPACING 0.15 ;",
            "CORNERSPACING",
        ),
        ("MASTERSLICE", "LEF58_RECTONLY", "RECTONLY ;", "RECTONLY"),
        (
            "OVERLAP",
            "LEF58_ENCLOSURE",
            "ENCLOSURE 0.1 LAYER m ;",
            "ENCLOSURE",
        ),
    ] {
        let (r, d) = rules(&layer(kind, &format!("  PROPERTY {prop} \"{value}\" ;")));
        assert!(
            r.eol_spacing.is_empty() && r.rect_only.is_none(),
            "{kind} {prop}"
        );
        assert!(
            r.cut_enclosure.is_empty() && r.corner_spacing.is_empty(),
            "{kind} {prop}"
        );
        assert_eq!(
            notes(&d),
            note("LEF0003", "LAYER PROPERTY OTHER KIND DEFINED", construct),
            "{kind} {prop}"
        );
        assert!(
            d[0].message.contains("defines it there"),
            "{}",
            d[0].message
        );
    }
    // The references do not define these for the kind.
    for (kind, prop, value, construct) in [
        (
            "MASTERSLICE",
            "LEF58_EOLKEEPOUT",
            "EOLKEEPOUT 0.1 EXTENSION 0 0 0 ;",
            "EOLKEEPOUT",
        ),
        ("IMPLANT", "LEF58_RECTONLY", "RECTONLY ;", "RECTONLY"),
        (
            "MASTERSLICE",
            "LEF58_CORNERSPACING",
            "CORNERSPACING 0.15 ;",
            "CORNERSPACING",
        ),
        ("CUT", "LEF58_RECTONLY", "RECTONLY ;", "RECTONLY"),
        (
            "ROUTING",
            "LEF58_ENCLOSURE",
            "ENCLOSURE 0.1 0.2 ;",
            "ENCLOSURE",
        ),
        (
            "IMPLANT",
            "LEF58_SPACINGTABLE",
            "SPACINGTABLE DEFAULT 0.1 CUTCLASS a a 0.1 0.2 ;",
            "SPACINGTABLE",
        ),
    ] {
        let (_, d) = rules(&layer(kind, &format!("  PROPERTY {prop} \"{value}\" ;")));
        assert_eq!(
            notes(&d),
            note("LEF0003", "LAYER PROPERTY OTHER KIND", construct),
            "{kind} {prop}"
        );
    }
}

#[test]
fn layer_type() {
    let (r, d) = rules(&layer(
        "MASTERSLICE",
        "  PROPERTY LEF58_TYPE \"TYPE PWELL ;\" ;",
    ));
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(r.lef58_type.as_deref(), Some("PWELL"));
    let (r, d) = rules(&layer(
        "CUT",
        "  PROPERTY LEF58_TYPE \"TYPE TSV LAYER a b ;\" ;",
    ));
    assert_eq!(r.lef58_type, None);
    assert_eq!(notes(&d), note("LEF0003", "LEF58_TYPE", "LAYER"));
    let (r, d) = rules(&layer(
        "MASTERSLICE",
        "  PROPERTY LEF58_TYPE \"TYPE GLASS ;\" ;",
    ));
    assert_eq!(r.lef58_type, None);
    assert_eq!(notes(&d), note("LEF0004", "LEF58_TYPE", "GLASS"));
}

#[test]
fn custom_and_unmodelled_properties_are_noted() {
    let (_, d) = rules(&layer(
        "ROUTING",
        "  PROPERTY myprop 3 LEF58_MINSTEP \"MINSTEP 0.1 ;\" ;",
    ));
    assert_eq!(
        notes(&d),
        [
            note("LEF0003", "LAYER PROPERTY", "myprop"),
            note("LEF0003", "LAYER PROPERTY", "LEF58_MINSTEP")
        ]
        .concat()
    );
}

#[test]
fn cut_classes_and_their_references() {
    let (r, d) = cut("LEF58_ENCLOSURE", "ENCLOSURE CUTCLASS b BELOW 0.1 0.2 ;");
    assert!(d.is_empty(), "{d:?}");
    let names: Vec<&str> = r.cut_classes.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(
        (r.cut_classes[0].length, r.cut_classes[1].length),
        (None, Some(0.2))
    );
    assert_eq!(r.cut_enclosure[0].cut_class, Some(1));
    assert_eq!(r.cut_enclosure[0].side, Some(EnclosureSide::Below));
    let src = layer(
        "CUT",
        "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ;\" ;\n  PROPERTY LEF58_ENCLOSURE \"ENCLOSURE CUTCLASS z 0.1 0.2 ;\" ;",
    );
    one_error(&src, "LEF0005", "unknown cut class `z`");
    one_error(
        &layer(
            "CUT",
            "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ; CUTCLASS a WIDTH 0.2 ;\" ;",
        ),
        "LEF0005",
        "defined twice",
    );
    one_error(
        &layer(
            "CUT",
            "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ORIENT R90 ;\" ;",
        ),
        "LEF0002",
        "ORIENT",
    );
}

#[test]
fn cut_spacing_table_is_row_major() {
    let src = two_cuts(
        &cut_layer(
            "v0",
            &classes("CUTCLASS a WIDTH 0.1 ; CUTCLASS b WIDTH 0.1 LENGTH 0.2 ;"),
        ),
        &cut_layer(
            "x",
            "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ; CUTCLASS b WIDTH 0.1 LENGTH 0.2 ;\" ;\n  PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE DEFAULT 0.3 SAMEMETAL LAYER v0 NOSTACK CENTERTOCENTER a TO b PRL 0.1 MAXXY \
             a TO b 0.2 CUTCLASS a SIDE a END b a 0.1 - - 0.2 0.3 0.4 b - - 0.5 0.6 - - ;\" ;",
        ),
    );
    let (lef, d) = ok(&src);
    let r = lef.layers[1].rules.clone();
    assert!(d.is_empty(), "{d:?}");
    let [t] = &r.cut_spacing_tables[..] else {
        panic!()
    };
    let a = |edge| CutClassRef { class: 0, edge };
    let b = CutClassRef {
        class: 1,
        edge: None,
    };
    assert_eq!(t.cols, [a(Some(CutEdge::Side)), a(Some(CutEdge::End)), b]);
    assert_eq!(t.rows, [a(None), b]);
    assert_eq!((t.default, t.same), (Some(0.3), Some(CutSameKind::Metal)));
    let l = t.layer.as_ref().unwrap();
    assert_eq!(
        (l.layer.as_str(), l.no_stack, l.non_zero_enclosure),
        ("v0", true, false)
    );
    assert_eq!(t.center_to_center, [(a(None), b)]);
    let prl = t.prl.as_ref().unwrap();
    assert_eq!((prl.prl, prl.horizontal, prl.max_xy), (0.1, None, true));
    assert_eq!(prl.pairs, [(a(None), b, 0.2)]);
    let e = |s1, s2| CutTableEntry {
        spacing1: s1,
        spacing2: s2,
    };
    assert_eq!(t.entry(0, 0), Some(e(Some(0.1), None)));
    assert_eq!(t.entry(0, 2), Some(e(Some(0.3), Some(0.4))));
    assert_eq!(t.entry(1, 1), Some(e(Some(0.5), Some(0.6))));
    assert_eq!(t.entry(1, 2), Some(e(None, None)));
    // A short row, and a clause that is not modelled.
    one_error(
        &layer(
            "CUT",
            "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ;\" ;\n  PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE CUTCLASS a a 0.1 ;\" ;",
        ),
        "LEF0005",
        "too few entries",
    );
    let (r, d) = cut(
        "LEF58_SPACINGTABLE",
        "SPACINGTABLE SAMEMASK CUTCLASS a a 0.1 0.1 ;",
    );
    let [t] = &r.cut_spacing_tables[..] else {
        panic!("{d:?}")
    };
    assert!(t.same_mask && d.is_empty(), "{d:?}");
    // The orthogonal form is the classic table.
    let (r, _) = cut(
        "LEF58_SPACINGTABLE",
        "SPACINGTABLE ORTHOGONAL WITHIN 0.1 SPACING 0.2 WITHIN 0.3 SPACING 0.4 ;",
    );
    assert_eq!(
        r.spacing_tables,
        [SpacingTable::Orthogonal {
            rows: vec![(0.1, 0.2), (0.3, 0.4)]
        }]
    );
}

#[test]
fn cut_enclosure_forms() {
    let (r, d) = cut(
        "LEF58_ENCLOSURE",
        "ENCLOSURE CUTCLASS a ABOVE EOL 0.1 MINLENGTH 0.2 EOLONLY SHORTEDGEONEOL 0.3 0.4 ; \
         ENCLOSURE END 0.5 SIDE 0.6 WIDTH 0.7 EXCEPTEXTRACUT 0.8 NOSHAREDEDGE ; \
         ENCLOSURE 0.1 0.2 INCLUDEABUTTED ;",
    );
    assert_eq!(
        notes(&d),
        note("LEF0003", "LEF58_ENCLOSURE", "INCLUDEABUTTED")
    );
    let [e, f] = &r.cut_enclosure[..] else {
        panic!()
    };
    assert_eq!(e.side, Some(EnclosureSide::Above));
    assert_eq!(
        e.kind,
        CutEnclosureKind::Eol {
            eol_width: 0.1,
            min_length: Some(0.2),
            eol_only: true,
            short_edge_on_eol: true,
            overhang1: 0.3,
            overhang2: 0.4
        }
    );
    assert_eq!(
        f.kind,
        CutEnclosureKind::EndSide {
            end: 0.5,
            side: 0.6
        }
    );
    let w = f.width.as_ref().unwrap();
    assert_eq!(
        (w.width, w.except_extra_cut, w.prl),
        (0.7, Some(0.8), Some(false))
    );
}

#[test]
fn min_size_and_minimum_cut() {
    let (r, d) = rules(&layer(
        "ROUTING",
        "  MINSIZE 0.1 0.2 0.3 0.4 ;\n  MINIMUMCUT 2 WIDTH 0.5 WITHIN 0.6 FROMBELOW LENGTH 0.7 WITHIN 0.8 ;",
    ));
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(
        r.min_size
            .iter()
            .map(|m| (m.width, m.length))
            .collect::<Vec<_>>(),
        [(0.1, 0.2), (0.3, 0.4)]
    );
    let m = &r.minimum_cut[0];
    assert_eq!(
        (m.cuts, m.width, m.within, m.from, m.length),
        (
            2,
            0.5,
            Some(0.6),
            Some(EnclosureSide::Below),
            Some((0.7, 0.8))
        )
    );
    one_error(&layer("ROUTING", "  MINSIZE 0.1 ;"), "LEF0005", "pairs");
    one_error(
        &layer("ROUTING", "  MINIMUMCUT 0 WIDTH 1 ;"),
        "LEF0005",
        "positive",
    );
}

#[test]
fn antenna_models_and_tables() {
    let (r, d) = rules(&layer(
        "ROUTING",
        "  ANTENNAAREARATIO 5 ;\n  ANTENNAMODEL OXIDE2 ;\n  ANTENNADIFFAREARATIO PWL ((0 1) ( 2 3 )) ;\n  \
         ANTENNAAREAFACTOR 2 DIFFUSEONLY ;\n  ANTENNAMODEL OXIDE1 ;\n  ANTENNAAREARATIO 6 ;\n  ANTENNACUMROUTINGPLUSCUT ;",
    ));
    // OXIDE1 before any model, with a note; the later value for OXIDE1 wins.
    assert_eq!(notes(&d), note("LEF0011", "LAYER", "ANTENNAAREARATIO"));
    let [a1, a2] = &r.antenna[..] else {
        panic!("{:?}", r.antenna)
    };
    assert_eq!(
        (a1.oxide, a1.area_ratio, a1.cum_routing_plus_cut),
        (1, Some(6.0), true)
    );
    assert_eq!(a2.oxide, 2);
    assert_eq!(
        a2.diff_area_ratio,
        Some(AntennaRatio::Pwl(vec![(0.0, 1.0), (2.0, 3.0)]))
    );
    let f = a2.area_factor.as_ref().unwrap();
    assert_eq!((f.value, f.diffuse_only), (2.0, true));
    one_error(
        &layer("ROUTING", "  ANTENNAMODEL OXIDE33 ;"),
        "LEF0005",
        "OXIDE32",
    );
    one_error(
        &layer("ROUTING", "  ANTENNADIFFAREARATIO PWL ( ( 0 1 ) ;"),
        "LEF0005",
        "( ( x y )",
    );
    one_error(
        &layer(
            "ROUTING",
            "  ANTENNADIFFAREARATIO PWL ( ( 0 1 ) ( 2 3 ) ( 2 4 ) ) ;",
        ),
        "LEF0013",
        "must ascend",
    );
    one_error(
        &layer(
            "ROUTING",
            "  ANTENNAAREADIFFREDUCEPWL ( ( 2 1 ) ( 1 3 ) ) ;",
        ),
        "LEF0013",
        "must ascend",
    );
}

#[test]
fn non_default_rules() {
    let src = "VERSION 5.8 ;\nNONDEFAULTRULE clk\n  HARDSPACING ;\n  LAYER m1\n    WIDTH 0.2 ;\n    DIAGWIDTH 0.3 ;\n    SPACING 0.4 ;\n  END m1\n  LAYER m2\n    WIDTH 0.5 ;\n    WIREEXTENSION 0.1 ;\n  END m2\n  VIA v DEFAULT\n    LAYER m1 ;\n    RECT 0 0 1 1 ;\n  END v\n  USEVIA v12 ;\n  USEVIARULE g ;\n  MINCUTS v1 2 ;\nEND clk\n";
    let (lef, d) = ok(src);
    let n = &lef.non_default_rules[0].rule;
    assert_eq!(n.name, "clk");
    assert!(n.hard_spacing);
    assert_eq!(n.layers.len(), 2);
    assert_eq!(
        (
            n.layers[0].layer.as_str(),
            n.layers[0].width,
            n.layers[0].spacing
        ),
        ("m1", 0.2, Some(0.4))
    );
    assert_eq!(n.layers[1].wire_extension, Some(0.1));
    assert_eq!(
        (n.use_vias.clone(), n.use_via_rules.clone()),
        (vec!["v12".to_owned()], vec!["g".to_owned()])
    );
    assert_eq!(n.min_cuts, [("v1".to_owned(), 2)]);
    assert_eq!(lef.vias.len(), 0);
    assert_eq!(
        notes(&d),
        [
            note("LEF0003", "NONDEFAULTRULE LAYER", "DIAGWIDTH"),
            note("LEF0003", "NONDEFAULTRULE", "VIA")
        ]
        .concat()
    );
    one_error(
        "NONDEFAULTRULE r\n  LAYER m1\n    SPACING 0.1 ;\n  END m1\n  LAYER m2\n    WIDTH 0.1 ;\n  END m2\nEND r\n",
        "LEF0005",
        "no `WIDTH`",
    );
}

/// A file with one macro with one pin that has the statements `body`.
fn pin(body: &str) -> String {
    format!("VERSION 5.8 ;\nMACRO m\n  PIN a\n    DIRECTION INPUT ;\n{body}\n  END a\nEND m\n")
}

fn pin_antenna(body: &str) -> (crate::PinAntenna, Vec<Diagnostic>) {
    let (lef, d) = ok(&pin(body));
    (lef.macros[0].pins[0].antenna.clone(), d)
}

#[test]
fn layer_thickness_is_read() {
    let (r, d) = rules(&layer("ROUTING", "  THICKNESS 0.36 ;"));
    assert_eq!(r.thickness_um, Some(0.36));
    assert!(d.is_empty(), "{d:?}");
    let (r, _) = rules(&layer("CUT", "  THICKNESS 0.1 ;"));
    assert_eq!(r.thickness_um, Some(0.1));
    one_error(
        &layer("ROUTING", "  THICKNESS -0.1 ;"),
        "LEF0005",
        "not negative",
    );
    one_error(
        &layer("ROUTING", "  THICKNESS x ;"),
        "LEF0005",
        "not a finite",
    );
    one_error(
        &layer("ROUTING", "  THICKNESS 1 2 ;"),
        "LEF0005",
        "THICKNESS",
    );
}

#[test]
fn pin_antenna_areas_with_and_without_layer() {
    let (a, d) = pin_antenna(
        "    ANTENNADIFFAREA 0.4 ;\n    ANTENNADIFFAREA 0.5 LAYER met1 ;\n    \
         ANTENNAPARTIALMETALAREA 1.5 ;\n    ANTENNAPARTIALMETALAREA 2.5 LAYER met2 ;\n    \
         ANTENNAPARTIALMETALSIDEAREA 3.5 LAYER met1 ;\n    ANTENNAPARTIALCUTAREA 0.25 LAYER via ;\n    \
         ANTENNAPARTIALCUTAREA 0.75 LAYER via ;",
    );
    assert!(d.is_empty(), "{d:?}");
    let area = |l: Option<&str>, v: f64| crate::LayerArea {
        layer: l.map(str::to_owned),
        area_um2: v,
    };
    assert_eq!(a.diff_area, [area(None, 0.4), area(Some("met1"), 0.5)]);
    assert_eq!(
        a.partial_metal_area,
        [area(None, 1.5), area(Some("met2"), 2.5)]
    );
    assert_eq!(a.partial_metal_side_area, [area(Some("met1"), 3.5)]);
    // Given twice for one layer: the last value.
    assert_eq!(a.partial_cut_area, [area(Some("via"), 0.75)]);
    assert_eq!(a.models.len(), 0);
}

#[test]
fn pin_antenna_models_group_the_statements_after_them() {
    let (a, d) = pin_antenna(
        "    ANTENNAGATEAREA 1.0 ;\n    ANTENNAMAXAREACAR 50 LAYER m1 ;\n    ANTENNAMODEL OXIDE2 ;\n    \
         ANTENNAGATEAREA 3.0 LAYER m1 ;\n    ANTENNAMAXSIDEAREACAR 7 LAYER m1 ;\n    \
         ANTENNAMAXCUTCAR 9 LAYER v1 ;\n    ANTENNAMODEL OXIDE1 ;\n    ANTENNAGATEAREA 2.0 ;\n    \
         ANTENNADIFFAREA 4 ;",
    );
    // The statements before any model are OXIDE1 with a note; the later gate area wins.
    let mut want = note("LEF0012", "PIN", "ANTENNAGATEAREA");
    want.extend(note("LEF0012", "PIN", "ANTENNAMAXAREACAR"));
    assert_eq!(notes(&d), want);
    let [m1, m2] = &a.models[..] else {
        panic!("{:?}", a.models)
    };
    assert_eq!(m1.oxide, 1);
    assert_eq!(m1.gate_area.len(), 1);
    assert_eq!(m1.gate_area[0].layer, None);
    assert_eq!(m1.gate_area[0].area_um2, 2.0);
    assert_eq!(m1.max_area_car.len(), 1);
    assert_eq!(m1.max_area_car[0].layer, "m1");
    assert_eq!(m1.max_area_car[0].ratio, 50.0);
    assert_eq!(m2.oxide, 2);
    assert_eq!(m2.gate_area[0].layer.as_deref(), Some("m1"));
    assert_eq!(m2.gate_area[0].area_um2, 3.0);
    assert_eq!(m2.max_side_area_car[0].ratio, 7.0);
    assert_eq!(m2.max_cut_car[0].layer, "v1");
    // The diffusion area does not depend on the model.
    assert_eq!(a.diff_area[0].area_um2, 4.0);
    assert!(m1.max_side_area_car.is_empty() && m2.max_area_car.is_empty());
}

#[test]
fn pin_antenna_bad_values() {
    one_error(&pin("    ANTENNAGATEAREA -1 ;"), "LEF0005", "not negative");
    one_error(&pin("    ANTENNAGATEAREA x ;"), "LEF0005", "not a finite");
    one_error(
        &pin("    ANTENNADIFFAREA 1 LAYER ;"),
        "LEF0005",
        "expected a name",
    );
    one_error(
        &pin("    ANTENNADIFFAREA 1 LAYER a b ;"),
        "LEF0005",
        "unexpected",
    );
    one_error(
        &pin("    ANTENNAMAXAREACAR 5 ;"),
        "LEF0005",
        "LAYER layerName",
    );
    one_error(&pin("    ANTENNAMODEL OXIDE5 ;"), "LEF0005", "OXIDE4");
    one_error(&pin("    ANTENNAMODEL OXIDE0 ;"), "LEF0005", "OXIDE4");
    one_error(&pin("    ANTENNAMODEL ;"), "LEF0005", "expected a name");
}

#[test]
fn pin_antenna_statements_still_ignored_are_notes() {
    let (_, d) = ok(&pin("    ANTENNASIZE 1 LAYER m1 ;"));
    assert_eq!(notes(&d), note("LEF0003", "PIN", "ANTENNASIZE"));
}

/// A file of two cut layers `v0` and `v1`: `v0` has the classes `p` and `q`, `v1` has `r`.
fn two_cuts(first: &str, second: &str) -> String {
    format!("VERSION 5.8 ;\n{first}\n{second}\n")
}

fn cut_layer(name: &str, body: &str) -> String {
    format!("LAYER {name}\n  TYPE CUT ;\n{body}\nEND {name}\n")
}

fn classes(list: &str) -> String {
    format!("  PROPERTY LEF58_CUTCLASS \"{list}\" ;")
}

const V0: &str = "CUTCLASS p WIDTH 0.1 ; CUTCLASS q WIDTH 0.2 ;";
const V1_TABLE: &str = "SPACINGTABLE LAYER v0 CENTERTOCENTER r TO q PRL 0.1 r TO p 0.3 \
                        CUTCLASS r s p 0.1 0.2 0.3 0.4 q 0.5 0.6 0.7 0.8 ;";

#[test]
fn a_cut_table_between_layers_reads_its_rows_in_the_second_layer() {
    let src = two_cuts(
        &cut_layer("v0", &classes(V0)),
        &cut_layer(
            "v1",
            &format!(
                "{}\n  PROPERTY LEF58_SPACINGTABLE \"{V1_TABLE}\" ;",
                classes("CUTCLASS r WIDTH 0.1 ; CUTCLASS s WIDTH 0.3 ;")
            ),
        ),
    );
    let (lef, d) = ok(&src);
    assert!(d.is_empty(), "{d:?}");
    let [t] = &lef.layers[1].rules.cut_spacing_tables[..] else {
        panic!()
    };
    let c = |class| CutClassRef { class, edge: None };
    // The columns are classes of `v1` (`r`, `s`), the rows of `v0` (`p`, `q`).
    assert_eq!(t.cols, [c(0), c(1)]);
    assert_eq!(t.rows, [c(0), c(1)]);
    // `r TO q`: the first class is of `v1`, the second of `v0`.
    assert_eq!(t.center_to_center, [(c(0), c(1))]);
    assert_eq!(t.prl.as_ref().unwrap().pairs, [(c(0), c(0), 0.3)]);
}

#[test]
fn a_class_defined_later_is_found_at_the_end_of_the_file() {
    // The second layer comes after the table.
    let table = format!(
        "{}\n  PROPERTY LEF58_SPACINGTABLE \"{V1_TABLE}\" ;",
        classes("CUTCLASS r WIDTH 0.1 ; CUTCLASS s WIDTH 0.3 ;")
    );
    let src = two_cuts(&cut_layer("v1", &table), &cut_layer("v0", &classes(V0)));
    let (lef, d) = ok(&src);
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(lef.layers[0].name, "v1");
    assert_eq!(lef.layers[0].rules.cut_spacing_tables[0].rows.len(), 2);
    // The classes of the layer itself come after the table.
    let (r, d) = rules(&layer(
        "CUT",
        "  PROPERTY LEF58_ENCLOSURE \"ENCLOSURE CUTCLASS b 0.1 0.2 ;\" ;\n  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ; CUTCLASS b WIDTH 0.2 ;\" ;",
    ));
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(r.cut_enclosure[0].cut_class, Some(1));
}

#[test]
fn a_class_that_is_never_defined_is_an_error_at_the_end() {
    let table = format!(
        "{}\n  PROPERTY LEF58_SPACINGTABLE \"{V1_TABLE}\" ;",
        classes("CUTCLASS r WIDTH 0.1 ; CUTCLASS s WIDTH 0.3 ;")
    );
    // `q` and `p` are classes of the second layer, not of this one.
    let src = two_cuts(
        &cut_layer("v0", &classes("CUTCLASS p WIDTH 0.1 ;")),
        &cut_layer("v1", &table),
    );
    one_error(&src, "LEF0005", "unknown cut class `q` of layer `v0`");
    // The second layer is not in the file.
    one_error(
        &two_cuts("", &cut_layer("v1", &table)),
        "LEF0005",
        "unknown cut class `q` of layer `v0`: the layer is not defined",
    );
}

/// The construct names of the notes, in order.
fn names(d: &[Diagnostic]) -> Vec<String> {
    notes(d).into_iter().map(|n| n.2).collect()
}

/// The keep-out rules of a routing layer with the statement `rule`.
fn keepout(rule: &str) -> (LayerRules, Vec<Diagnostic>) {
    routing("LEF58_EOLKEEPOUT", rule)
}

#[test]
fn keep_out_with_two_widths_keeps_both() {
    let (r, d) = keepout(
        "EOLKEEPOUT 0.1 0.2 EXTENSION 0 0.1 0.3 CORNERONLY ; EOLKEEPOUT 0.3 EXTENSION 0 0.1 0.2 ;",
    );
    let widths: Vec<_> = r
        .eol_keepout
        .iter()
        .map(|k| (k.clauses.lower_width, k.eol_width))
        .collect();
    assert_eq!(widths, [(Some(0.1), 0.2), (None, 0.3)]);
    assert_eq!(r.eol_keepout[0].forward, 0.3);
    assert!(r.eol_keepout[0].corner_only);
    assert_eq!(notes(&d), []);
    one_error(
        &layer(
            "ROUTING",
            "  PROPERTY LEF58_EOLKEEPOUT \"EOLKEEPOUT 0.2 0.2 EXTENSION 0 0 0 ;\" ;",
        ),
        "LEF0005",
        "`minEolWidth` must be below `maxEolWidth`",
    );
}

#[test]
fn keep_out_direction_is_kept() {
    for (w, way) in [
        ("RIGHTWAYONLY", KeepOutWay::RightWayOnly),
        ("WRONGWAYONLY", KeepOutWay::WrongWayOnly),
    ] {
        let (r, d) = keepout(&format!("EOLKEEPOUT 0.1 {w} EXTENSION 0.2 0.3 0.4 ;"));
        let k = &r.eol_keepout[0];
        assert_eq!(
            (k.eol_width, k.backward, k.side, k.forward),
            (0.1, 0.2, 0.3, 0.4)
        );
        assert_eq!(k.clauses.way, Some(way));
        assert_eq!(notes(&d), []);
    }
    // A bad value after the word is still an error.
    one_error(
        &layer(
            "ROUTING",
            "  PROPERTY LEF58_EOLKEEPOUT \"EOLKEEPOUT 0.1 WRONGWAYONLY EXTENSION 0 x 0 ;\" ;",
        ),
        "LEF0005",
        "`x` is not a finite number",
    );
}

#[test]
fn keep_out_corner_clauses_are_kept() {
    let (r, d) = keepout(
        "EOLKEEPOUT 0.2 EXTENSION 0.1 0.2 0.3 EXCEPTWITHIN 0.01 0.02 CORNERONLY \
         EXCEPTFROM BACKEDGE EXACTALIGNED 0.25 EXTRAFORWARDKEEPOUT 0.05 0.15 OTHEREOL 0.1 0.3 \
         MASK 2 TWOSIDES SAMEMASK EXCEPTSAMESIDEMETAL 0 0.11 0.21 EXCEPTNOOPPSIDEMETAL 0.01 0.12 \
         0.22 EXCEPTLINEENDSPACING 0.05 EOLWITHINCUT 0.04 FROMABOVE EXCEPTEOLSPACING 0.06 \
         EXCEPTSAMEMETAL ;",
    );
    let [k] = &r.eol_keepout[..] else { panic!() };
    assert_eq!(
        (k.eol_width, k.backward, k.side, k.forward),
        (0.2, 0.1, 0.2, 0.3)
    );
    assert_eq!((k.except_within, k.corner_only), (Some((0.01, 0.02)), true));
    assert_eq!(
        k.mask,
        Some(KeepOutMask::Number {
            mask: 2,
            two_sides: true,
            same_mask: true
        })
    );
    assert_eq!(
        k.clauses,
        KeepOutClauses {
            lower_width: None,
            way: None,
            except_from: Some(KeepOutEdge::Back),
            exact_aligned: Some(0.25),
            other_eol: Some(KeepOutOtherEol {
                widths: Some((0.1, 0.3))
            }),
            except_same_side: Some((0.0, 0.11, 0.21)),
            except_no_opposite_side: Some((0.01, 0.12, 0.22)),
            line_end: Some(KeepOutLineEnd::Spacing(0.05)),
            within_cut: Some(KeepOutCut {
                within: 0.04,
                side: Some(EnclosureSide::Above)
            }),
            except_eol_spacing: Some(0.06),
            except_same_metal: true,
        }
    );
    // Only the extra window is lost: it adds a check, so without it the rule is weaker.
    assert_eq!(names(&d), ["EXTRAFORWARDKEEPOUT"]);
    assert!(d[0].message.contains("weaker"), "{}", d[0].message);
    // The other alternatives of the groups.
    let (r, d) = keepout(
        "EOLKEEPOUT 0.2 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM FRONTEDGE DIFFMASK \
         EXCEPTLINEENDGAP OTHEREOL ; EOLKEEPOUT 0.2 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM \
         FRONTEDGE SAMEMASK EOLWITHINCUT 0.1 FROMBELOW ; EOLKEEPOUT 0.2 EXTENSION 0 0 0 \
         CORNERONLY EXCEPTFROM FRONTEDGE EOLWITHINCUT 0.3 ;",
    );
    assert_eq!(notes(&d), []);
    let [a, b, c] = &r.eol_keepout[..] else {
        panic!()
    };
    assert_eq!(
        (a.mask, b.mask),
        (Some(KeepOutMask::Different), Some(KeepOutMask::Same))
    );
    assert_eq!(a.clauses.except_from, Some(KeepOutEdge::Front));
    assert_eq!(a.clauses.line_end, Some(KeepOutLineEnd::Gap));
    assert_eq!(a.clauses.other_eol, Some(KeepOutOtherEol { widths: None }));
    assert_eq!(a.clauses.within_cut, None);
    assert!(!a.clauses.except_same_metal);
    assert_eq!(
        (b.clauses.within_cut, c.clauses.within_cut),
        (
            Some(KeepOutCut {
                within: 0.1,
                side: Some(EnclosureSide::Below)
            }),
            Some(KeepOutCut {
                within: 0.3,
                side: None
            })
        )
    );
}

#[test]
fn a_line_end_gap_condition_is_read() {
    let (r, d) = routing(
        "LEF58_LINEENDGAP",
        "LINEENDGAP 0.05 WIDTH 0.2 ; LINEENDGAP 0.06 WIDTH 0.3 MASK 2 ;",
    );
    assert_eq!(notes(&d), []);
    assert_eq!(
        r.line_end_gaps,
        [
            LineEndGap {
                gap: 0.05,
                width: 0.2,
                mask: None
            },
            LineEndGap {
                gap: 0.06,
                width: 0.3,
                mask: Some(2)
            },
        ]
    );
    let bad = |rule: &str, part: &str| {
        one_error(
            &layer(
                "ROUTING",
                &format!("  PROPERTY LEF58_LINEENDGAP \"{rule}\" ;"),
            ),
            "LEF0005",
            part,
        );
    };
    bad("LINEENDGAP 0.05 ;", "expected `WIDTH`");
    bad("LINEENDGAP 0.05 WIDTH 0.2 MASK 0 ;", "must be positive");
    bad("LINEENDGAP 0.05 WIDTH 0.2", "not closed by `;`");
}

#[test]
fn keep_out_class_and_unsafe_clauses_drop_the_rule() {
    // The published example of a class: a violation needs all three rules to fail.
    let (r, d) = keepout(
        "EOLKEEPOUT 0.06 EXTENSION 0.00 0.08 0.12 CLASS A CORNERONLY EXCEPTFROM FRONTEDGE ; \
         EOLKEEPOUT 0.06 EXTENSION 0.04 0.08 0.00 CLASS A CORNERONLY EXCEPTFROM BACKEDGE ; \
         EOLKEEPOUT 0.06 EXTENSION 0.04 0.06 0.12 CLASS A CORNERONLY ;",
    );
    assert_eq!(r.eol_keepout.len(), 0);
    assert_eq!(notes(&d), note("LEF0003", "LEF58_EOLKEEPOUT", "CLASS"));
    assert_eq!(d[0].payload["count"], 3);
    assert!(
        d[0].message.contains("every rule of the class"),
        "{}",
        d[0].message
    );
    let (r, d) = keepout("EOLKEEPOUT 0.1 EXTENSION 0 0 0 CLASS A OTHERENDEOL CORNERONLY ;");
    assert_eq!(r.eol_keepout.len(), 0);
    assert_eq!(names(&d), ["CLASS"]);
    // `OTHERENDEOL` goes with the class; the first word that drops the rule is the one named.
    let (r, d) =
        keepout("EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM BACKEDGE FORWARDGAP 0.15 ;");
    assert_eq!(r.eol_keepout.len(), 0);
    assert_eq!(notes(&d), note("LEF0003", "LEF58_EOLKEEPOUT", "FORWARDGAP"));
    // The published example of two aligned line ends is kept.
    let (r, d) = keepout(
        "EOLKEEPOUT 0.09 EXTENSION 0 0.01 0.11 CORNERONLY EXCEPTFROM BACKEDGE EXACTALIGNED 0.1 ;",
    );
    assert_eq!(r.eol_keepout[0].clauses.exact_aligned, Some(0.1));
    assert_eq!(notes(&d), []);
}

#[test]
fn keep_out_clauses_in_the_wrong_place_are_errors() {
    let bad = |rule: &str, part: &str| {
        one_error(
            &layer(
                "ROUTING",
                &format!("  PROPERTY LEF58_EOLKEEPOUT \"{rule}\" ;"),
            ),
            "LEF0005",
            part,
        );
    };
    // `EXCEPTFROM` and what follows it need `CORNERONLY`.
    bad(
        "EOLKEEPOUT 0.1 EXTENSION 0 0 0 EXCEPTFROM BACKEDGE ;",
        "`EXCEPTFROM` does not fit here",
    );
    bad(
        "EOLKEEPOUT 0.1 EXTENSION 0 0 0 OTHEREOL ;",
        "`OTHEREOL` does not fit here",
    );
    // The clauses of `BACKEDGE` do not follow `FRONTEDGE`.
    bad(
        "EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM FRONTEDGE EXACTALIGNED 0.1 ;",
        "`EXACTALIGNED` does not fit here",
    );
    bad(
        "EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM SIDE ;",
        "expected `BACKEDGE` or `FRONTEDGE`",
    );
    bad(
        "EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM BACKEDGE OTHEREOL OTHEREOL ;",
        "`OTHEREOL` is given twice",
    );
    bad(
        "EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM BACKEDGE MASK x ;",
        "`x` is not a non-negative integer",
    );
    bad(
        "EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM BACKEDGE EXCEPTSAMESIDEMETAL 0 0 ;",
        "expected a number",
    );
    bad(
        "EOLKEEPOUT 0.1 RIGHTWAYONLY WRONGWAYONLY EXTENSION 0 0 0 ;",
        "expected `EXTENSION`",
    );
    bad(
        "EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM BACKEDGE EXCEPTLINEENDGAP \
         EXCEPTLINEENDSPACING 0.1 ;",
        "does not fit after another line end exception",
    );
    // A word that no edition has is unknown, as before.
    let (r, d) = keepout("EOLKEEPOUT 0.1 SOMEWORD EXTENSION 0 0.1 0.2 ;");
    assert_eq!(r.eol_keepout.len(), 0);
    assert_eq!(notes(&d), note("LEF0004", "LEF58_EOLKEEPOUT", "SOMEWORD"));
    let (r, d) = keepout("EOLKEEPOUT 0.1 EXTENSION 0 0.1 0.2 CORNERONLY SOMEWORD ;");
    assert_eq!(r.eol_keepout.len(), 0);
    assert_eq!(notes(&d), note("LEF0004", "LEF58_EOLKEEPOUT", "SOMEWORD"));
}

#[test]
fn prl_usedefault_takes_the_default_run_length_and_notes_it() {
    let (r, d) = cut(
        "LEF58_SPACINGTABLE",
        "SPACINGTABLE PRL USEDEFAULT MAXXY a TO b -0.1 CUTCLASS a b a 0.1 0.2 0.3 0.4 b 0.5 0.6 \
         0.7 0.8 ;",
    );
    let [t] = &r.cut_spacing_tables[..] else {
        panic!()
    };
    let c = |class| CutClassRef { class, edge: None };
    let p = t.prl.as_ref().unwrap();
    assert_eq!(p.prl, 0.0);
    assert_eq!((p.horizontal, p.max_xy), (None, true));
    assert_eq!(p.pairs, [(c(0), c(1), -0.1)]);
    assert_eq!(
        notes(&d),
        note("LEF0015", "LEF58_SPACINGTABLE", "USEDEFAULT")
    );
    let m = &d[0].message;
    assert!(
        m.contains("default run length 0") && m.contains("overlap greater than 0"),
        "{m}"
    );
    // The direction after it, and a table of two layers.
    let (r, d) = cut(
        "LEF58_SPACINGTABLE",
        "SPACINGTABLE LAYER x PRL USEDEFAULT HORIZONTAL b TO a 0.3 CUTCLASS a b a 0.1 0.2 0.3 \
         0.4 b 0.5 0.6 0.7 0.8 ;",
    );
    let p = r.cut_spacing_tables[0].prl.as_ref().unwrap();
    assert_eq!((p.prl, p.horizontal, p.max_xy), (0.0, Some(true), false));
    assert_eq!(p.pairs, [(c(1), c(0), 0.3)]);
    assert_eq!(names(&d), ["USEDEFAULT"]);
    // The default is given only along with the run length of a class pair.
    one_error(
        &layer(
            "CUT",
            "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ;\" ;\n  PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE PRL USEDEFAULT MAXXY CUTCLASS a a 0.1 0.2 ;\" ;",
        ),
        "LEF0005",
        "`PRL USEDEFAULT` needs a `class1 TO class2 ccPrl` pair",
    );
    // A number is not the default: no note.
    let (r, d) = cut(
        "LEF58_SPACINGTABLE",
        "SPACINGTABLE PRL 0.25 CUTCLASS a b a 0.1 0.2 0.3 0.4 b 0.5 0.6 0.7 0.8 ;",
    );
    assert_eq!(r.cut_spacing_tables[0].prl.as_ref().unwrap().prl, 0.25);
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn prl_pair_direction_is_lost_with_a_note_and_the_table_is_kept() {
    let (r, d) = cut(
        "LEF58_SPACINGTABLE",
        "SPACINGTABLE PRL 0.1 a TO b 0.2 HORIZONTAL b TO a 0.3 VERTICAL a TO a 0.4 CUTCLASS a b \
         a 0.1 0.2 0.3 0.4 b 0.5 0.6 0.7 0.8 ;",
    );
    let pairs = &r.cut_spacing_tables[0].prl.as_ref().unwrap().pairs;
    let values: Vec<_> = pairs.iter().map(|p| p.2).collect();
    assert_eq!(values, [0.2, 0.3, 0.4]);
    assert_eq!(
        notes(&d),
        [
            note("LEF0003", "LEF58_SPACINGTABLE PRL PAIR", "HORIZONTAL"),
            note("LEF0003", "LEF58_SPACINGTABLE PRL PAIR", "VERTICAL")
        ]
        .concat()
    );
    assert!(d[0].message.contains("stricter"), "{}", d[0].message);
}

#[test]
fn except_enclosure_keeps_its_value_and_its_side() {
    for (tail, side) in [
        ("", None),
        (" ABOVE", Some(EnclosureSide::Above)),
        (" BELOW", Some(EnclosureSide::Below)),
    ] {
        let (r, d) = cut(
            "LEF58_SPACINGTABLE",
            &format!(
                "SPACINGTABLE LAYER x NOSTACK EXCEPTENCLOSURE 0.05{tail} CUTCLASS a b a 0.1 0.2 \
                 0.3 0.4 b 0.5 0.6 0.7 0.8 ;"
            ),
        );
        assert_eq!(d.len(), 0, "{d:?}");
        let t = &r.cut_spacing_tables[0];
        let l = t.layer.as_ref().unwrap();
        assert_eq!(
            (l.layer.as_str(), l.no_stack, l.non_zero_enclosure),
            ("x", true, false)
        );
        assert_eq!(
            l.except_enclosure,
            Some(CutExceptEnclosure {
                enclosure: 0.05,
                side
            })
        );
        assert_eq!(t.entries.len(), 4);
    }
    let error = |clause: &str, part: &str| {
        one_error(
            &layer(
                "CUT",
                &format!(
                    "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ;\" ;\n  PROPERTY \
                     LEF58_SPACINGTABLE \"SPACINGTABLE LAYER x {clause} CUTCLASS a a 0.1 0.2 ;\" ;"
                ),
            ),
            "LEF0005",
            part,
        );
    };
    error("EXCEPTENCLOSURE ABOVE", "`ABOVE` is not a finite number");
    error(
        "EXCEPTENCLOSURE -0.01",
        "`EXCEPTENCLOSURE` needs a value of 0 or more",
    );
}

#[test]
fn the_class_all_loses_the_table_unless_the_file_defines_it() {
    let (r, d) = cut(
        "LEF58_SPACINGTABLE",
        "SPACINGTABLE CENTERTOCENTER ALL TO ALL CUTCLASS a a 0.1 0.2 ;",
    );
    assert_eq!(r.cut_spacing_tables.len(), 0);
    assert_eq!(notes(&d), note("LEF0003", "LEF58_SPACINGTABLE", "ALL"));
    let (r, d) = cut(
        "LEF58_SPACINGTABLE",
        "SPACINGTABLE PRL 0.1 a TO ALL 0.2 CUTCLASS a a 0.1 0.2 ;",
    );
    assert_eq!(r.cut_spacing_tables.len(), 0);
    assert_eq!(notes(&d), note("LEF0003", "LEF58_SPACINGTABLE", "ALL"));
    // A class of that name is that class.
    let (r, d) = rules(&layer(
        "CUT",
        "  PROPERTY LEF58_CUTCLASS \"CUTCLASS ALL WIDTH 0.1 ;\" ;\n  PROPERTY LEF58_SPACINGTABLE \
         \"SPACINGTABLE CENTERTOCENTER ALL TO ALL CUTCLASS ALL ALL 0.1 0.2 ;\" ;",
    ));
    assert!(d.is_empty(), "{d:?}");
    let c = CutClassRef {
        class: 0,
        edge: None,
    };
    let t = &r.cut_spacing_tables[0];
    assert_eq!(
        (t.cols.clone(), t.center_to_center.clone()),
        (vec![c], vec![(c, c)])
    );
}

#[test]
fn hollow_is_lost_with_a_note_and_the_enclosure_is_kept() {
    // The published example.
    let (r, d) = cut(
        "LEF58_ENCLOSURE",
        "ENCLOSURE BELOW 0 0.03 HOLLOW HORIZONTAL 0.02 ;",
    );
    let e = &r.cut_enclosure[0];
    assert_eq!(e.side, Some(EnclosureSide::Below));
    assert_eq!(
        e.kind,
        CutEnclosureKind::Plain {
            overhang1: 0.0,
            overhang2: 0.03
        }
    );
    assert_eq!(notes(&d), note("LEF0003", "LEF58_ENCLOSURE", "HOLLOW"));
    assert!(d[0].message.contains("stricter"), "{}", d[0].message);
    // Another direction, and a width clause after it.
    let (r, d) = cut(
        "LEF58_ENCLOSURE",
        "ENCLOSURE 0.01 0.02 HOLLOW VERTICAL 0.03 WIDTH 0.1 ;",
    );
    assert_eq!(r.cut_enclosure[0].width.as_ref().unwrap().width, 0.1);
    assert_eq!(names(&d), ["HOLLOW"]);
    let (r, d) = cut(
        "LEF58_ENCLOSURE",
        "ENCLOSURE END 0.01 SIDE 0.02 HOLLOW VERTICAL 0.03 ;",
    );
    assert_eq!(r.cut_enclosure.len(), 1);
    assert_eq!(names(&d), ["HOLLOW"]);
    // Bad forms.
    let bad = |rule: &str, part: &str| {
        one_error(
            &layer("CUT", &format!("  PROPERTY LEF58_ENCLOSURE \"{rule}\" ;")),
            "LEF0005",
            part,
        );
    };
    bad(
        "ENCLOSURE 0.1 0.2 HOLLOW SIDEWAYS 0.1 ;",
        "expected `HORIZONTAL` or `VERTICAL`",
    );
    bad("ENCLOSURE 0.1 0.2 HOLLOW HORIZONTAL ;", "expected a number");
    // The grammar has it after the overhangs, not after `EOL`.
    bad(
        "ENCLOSURE EOL 0.1 0.2 0.3 HOLLOW HORIZONTAL 0.1 ;",
        "`HOLLOW` does not fit here",
    );
}

#[test]
fn a_cut_table_may_name_its_own_layer() {
    let (lef, d) = ok(&cut_layer(
        "v0",
        &format!(
            "{}\n  PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE LAYER v0 CENTERTOCENTER p TO q CUTCLASS p q p 0.1 0.2 0.3 0.4 q 0.5 0.6 0.7 0.8 ;\" ;",
            classes(V0)
        ),
    ));
    assert_eq!(d.len(), 0, "{d:?}");
    assert_eq!(lef.layers[0].rules.cut_spacing_tables[0].rows.len(), 2);
}

#[test]
fn all_names_every_cut_of_a_layer_without_classes_in_a_table_with_a_layer() {
    let two = |below: &str, table: &str| {
        format!(
            "VERSION 5.8 ;\n{}{}END LIBRARY\n",
            cut_layer("v0", below),
            cut_layer(
                "v1",
                &format!("  PROPERTY LEF58_SPACINGTABLE \"{table}\" ;")
            )
        )
    };
    let table = "SPACINGTABLE LAYER v0 CENTERTOCENTER ALL TO ALL CUTCLASS ALL ALL 0.1 0.2 ;";
    let (lef, d) = ok(&two("", table));
    assert_eq!(d.len(), 0, "{d:?}");
    let t = &lef.layers[1].rules.cut_spacing_tables[0];
    let all = CutClassRef {
        class: CutClassRef::ALL,
        edge: None,
    };
    assert_eq!(
        (t.cols.clone(), t.rows.clone(), t.center_to_center.clone()),
        (vec![all], vec![all], vec![(all, all)])
    );
}

#[test]
fn a_keep_out_mask_number_is_positive() {
    let rule = |mask: &str| {
        layer(
            "ROUTING",
            &format!(
                "  PROPERTY LEF58_EOLKEEPOUT \"EOLKEEPOUT 0.1 EXTENSION 0.1 0.2 0.3 CORNERONLY \
                 EXCEPTFROM FRONTEDGE MASK {mask} ;\" ;"
            ),
        )
    };
    one_error(
        &rule("0"),
        "LEF0005",
        "the mask number of `MASK` must be positive",
    );
    let (r, d) = rules(&rule("1"));
    assert_eq!(r.eol_keepout.len(), 1, "{d:?}");
}

// Routing layer spacing tables. The values and the layer are invented.

/// The routing spacing tables of one `LEF58_SPACINGTABLE` property, and the diagnostics.
fn tables(value: &str) -> (Vec<RoutingSpacingTable>, Vec<Diagnostic>) {
    let (r, d) = routing("LEF58_SPACINGTABLE", value);
    assert!(r.spacing_tables.is_empty(), "not a classic table");
    (r.routing_spacing_tables, d)
}

fn one_table(value: &str) -> RoutingSpacingTable {
    let (mut t, d) = tables(value);
    assert!(d.is_empty(), "{d:#?}");
    assert_eq!(t.len(), 1, "{t:#?}");
    t.remove(0)
}

#[test]
fn a_parallel_run_length_table_is_read() {
    let t = one_table(
        "SPACINGTABLE PARALLELRUNLENGTH WRONGDIRECTION SAMEMASK EXCEPTEOL 0.07 -0.04 0 0.3 \
         WIDTH 0 0.05 0.06 0.06 WIDTH 0.11 EXCEPTWITHIN 0.07 0.13 0.05 0.08 0.14 ;",
    );
    assert_eq!(
        t,
        RoutingSpacingTable {
            wrong_direction: true,
            same_mask: true,
            except_eol: Some(0.07),
            kind: RoutingTableKind::ParallelRunLength {
                lengths: vec![-0.04, 0.0, 0.3],
                widths: vec![0.0, 0.11],
                spacing: vec![0.05, 0.06, 0.06, 0.05, 0.08, 0.14],
                except_within: vec![None, Some((0.07, 0.13))],
            },
        }
    );
}

/// The lookup by the last row and the last column needs no order down a column, and the
/// reference does not clearly ask for one: the table is kept as written.
#[test]
fn a_run_length_table_that_decreases_down_a_column_is_kept_as_written() {
    let t = one_table("SPACINGTABLE PARALLELRUNLENGTH 0 1 WIDTH 0 0.2 0.3 WIDTH 1 0.1 0.25 ;");
    let RoutingTableKind::ParallelRunLength { spacing, .. } = t.kind else {
        panic!("{t:?}")
    };
    assert_eq!(spacing, [0.2, 0.3, 0.1, 0.25]);
}

#[test]
fn a_two_widths_table_is_read() {
    let t = one_table(
        "SPACINGTABLE TWOWIDTHS MASK 2 EXCEPTEOL 0.07 WIDTH 0 0.04 0.06 \
         WIDTH 0.12 PRL -0.02 0.06 0.31 ;",
    );
    let row = |width, prl, spacing: &[f64]| TwoWidthsRow {
        width,
        prl,
        spacing: spacing.to_vec(),
    };
    assert_eq!(
        t,
        RoutingSpacingTable {
            wrong_direction: false,
            same_mask: false,
            except_eol: Some(0.07),
            kind: RoutingTableKind::TwoWidths {
                mask: Some(2),
                rows: vec![
                    row(0.0, None, &[0.04, 0.06]),
                    row(0.12, Some(-0.02), &[0.06, 0.31]),
                ],
            },
        }
    );
    let t = one_table("SPACINGTABLE TWOWIDTHS WRONGDIRECTION SAMEMASK WIDTH 0 0.04 ;");
    assert!(t.wrong_direction && t.same_mask && t.except_eol.is_none());
    assert!(matches!(
        t.kind,
        RoutingTableKind::TwoWidths { mask: None, .. }
    ));
}

/// A table whose spacings decrease along a row or down a column is kept as written, with one
/// warning at the first such row.
#[test]
fn a_two_widths_table_out_of_order_is_kept_with_a_warning() {
    for (value, want, at) in [
        (
            "SPACINGTABLE TWOWIDTHS WIDTH 0 0.2 0.1 WIDTH 1 0.2 0.3 ;",
            [[0.2, 0.1], [0.2, 0.3]],
            "0.2 0.1",
        ),
        (
            "SPACINGTABLE TWOWIDTHS WIDTH 0 0.2 0.3 WIDTH 1 PRL 0.4 0.1 0.35 ;",
            [[0.2, 0.3], [0.1, 0.35]],
            "0.1 0.35",
        ),
    ] {
        let src = layer(
            "ROUTING",
            &format!("  PROPERTY LEF58_SPACINGTABLE \"{value}\" ;"),
        );
        let (r, d) = rules(&src);
        let [
            RoutingSpacingTable {
                kind: RoutingTableKind::TwoWidths { rows, .. },
                ..
            },
        ] = &r.routing_spacing_tables[..]
        else {
            panic!("{r:#?}")
        };
        let got: Vec<&[f64]> = rows.iter().map(|r| r.spacing.as_slice()).collect();
        assert_eq!(got, [&want[0][..], &want[1][..]], "{value}");
        let [w] = &d[..] else { panic!("{d:#?}") };
        assert_eq!(w.code().as_str(), "LEF0017");
        assert_eq!(w.severity(), craft_api::diag::Severity::Warning);
        assert!(
            w.message.contains("`TWOWIDTHS` table decrease"),
            "{}",
            w.message
        );
        let [craft_api::diag::Location::Span { start, .. }] = &w.locations[..] else {
            panic!("{w:?}")
        };
        let text = &src[usize::try_from(*start).unwrap()..];
        assert!(text.starts_with(at), "{value}: {:?}", &text[..12]);
    }
}

#[test]
fn a_directional_span_length_table_is_read() {
    let t = one_table(
        "SPACINGTABLE DIRECTIONALSPANLENGTH WRONGDIRECTION SAMEMASK EXCEPTEOL 0.07 \
         EXACTSPANLENGTHSPACING 0.05 TO 0.09 PRL -0.01 0.052 0.053 \
         EXACTSPANLENGTHSPACING 0.09 TO 0.09 0.054 \
         PRL -0.05 0 0.2 \
         SPANLENGTH 0 EXACTSPACING 0.05 NOEXCEPTEOL 0 0.07 0.07 \
         SPANLENGTH 0.09 SPACINGTOMINSPAN 0.06 EXACTSELFSPACING 0.055 EOLSPACING 0.075 \
         0.08 0.08 0.11 \
         SPANLENGTH 0.13 0.09 0.09 0.09 ;",
    );
    let row = |span_length, spacing: &[f64]| SpanLengthRow {
        span_length,
        allowance: None,
        exact_self: None,
        eol: None,
        spacing: spacing.to_vec(),
    };
    assert_eq!(
        t,
        RoutingSpacingTable {
            wrong_direction: true,
            same_mask: true,
            except_eol: Some(0.07),
            kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
                exact_span_lengths: vec![
                    ExactSpanLength {
                        from: 0.05,
                        to: 0.09,
                        prl: Some(-0.01),
                        spacing: vec![0.052, 0.053],
                    },
                    ExactSpanLength {
                        from: 0.09,
                        to: 0.09,
                        prl: None,
                        spacing: vec![0.054],
                    },
                ],
                prl: vec![-0.05, 0.0, 0.2],
                rows: vec![
                    SpanLengthRow {
                        allowance: Some(SpanAllowance::Exact(0.05)),
                        eol: Some(SpanRowEol::NoExceptEol),
                        ..row(0.0, &[0.0, 0.07, 0.07])
                    },
                    SpanLengthRow {
                        allowance: Some(SpanAllowance::ToMinSpan(0.06)),
                        exact_self: Some(0.055),
                        eol: Some(SpanRowEol::Spacing(0.075)),
                        ..row(0.09, &[0.08, 0.08, 0.11])
                    },
                    row(0.13, &[0.09, 0.09, 0.09]),
                ],
            }),
        }
    );
}

#[test]
fn tables_of_one_string_and_of_several_properties_are_kept_in_order() {
    let (r, d) = rules(&layer(
        "ROUTING",
        "  PROPERTY LEF58_SPACINGTABLE \"SPACINGTABLE PARALLELRUNLENGTH 0 WIDTH 0 0.1 ;\n\
         SPACINGTABLE TWOWIDTHS WIDTH 0 0.2 ; ;\" ;\n  PROPERTY LEF_CDN_SPACINGTABLE \
         \"SPACINGTABLE DIRECTIONALSPANLENGTH PRL 0 SPANLENGTH 0 0.3 ;\" ;",
    ));
    assert!(d.iter().all(|d| d.code().as_str() != "LEF0003"), "{d:#?}");
    let forms: Vec<&str> = r
        .routing_spacing_tables
        .iter()
        .map(|t| match t.kind {
            RoutingTableKind::ParallelRunLength { .. } => "prl",
            RoutingTableKind::TwoWidths { .. } => "two",
            RoutingTableKind::DirectionalSpanLength(_) => "span",
        })
        .collect();
    assert_eq!(forms, ["prl", "two", "span"]);
    assert!(!r.wrong_direction_spacing);
}

#[test]
fn a_clause_that_is_dropped_keeps_the_table_and_says_which_way_it_is_wrong() {
    for (value, clause, effect) in [
        (
            "SPACINGTABLE PARALLELRUNLENGTH DIAGONAL 0 WIDTH 0 0.1 ;",
            "DIAGONAL",
            "stricter than the reference",
        ),
        (
            "SPACINGTABLE TWOWIDTHS FILLCONCAVECORNER 0.04 WIDTH 0 0.1 ;",
            "FILLCONCAVECORNER",
            "weaker than the reference",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH EXCEPTJOGLENGTH 0.17 PRL 0 SPANLENGTH 0 0.1 ;",
            "EXCEPTJOGLENGTH",
            "stricter than the reference",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH EXCEPTJOGLENGTH 0.17 EDGELENGTH INCLUDELSHAPE \
             PRL 0 SPANLENGTH 0 0.1 ;",
            "EXCEPTJOGLENGTH",
            "stricter than the reference",
        ),
    ] {
        let (t, d) = tables(value);
        assert_eq!(t.len(), 1, "{value}");
        assert_eq!(
            notes(&d),
            note("LEF0003", "LEF58_SPACINGTABLE ROUTING", clause),
            "{value}"
        );
        let m = &d[0].message;
        assert!(m.contains("the table kept") && m.contains(effect), "{m}");
    }
}

#[test]
fn a_form_that_is_not_modelled_loses_its_table_only() {
    for (value, form) in [
        (
            "SPACINGTABLE JOGTOJOGSPACING 0.7 JOGWIDTH 0.2 SHORTJOGSPACING 0.08 WIDTH 0.4 \
             PARALLEL 0.2 WITHIN 0.5 LONGJOGSPACING 0.13 ;",
            "JOGTOJOGSPACING",
        ),
        (
            "SPACINGTABLE PARALLELSPANLENGTH PRL 0.15 SPANLENGTH 0 0.1 ;",
            "PARALLELSPANLENGTH",
        ),
        (
            "SPACINGTABLE INFLUENCE WIDTH 0.3 WITHIN 0.2 SPACING 0.2 ;",
            "INFLUENCE",
        ),
    ] {
        let (t, d) = tables(&format!(
            "SPACINGTABLE PARALLELRUNLENGTH 0 WIDTH 0 0.1 ; {value}"
        ));
        assert_eq!(t.len(), 1, "{value}");
        assert_eq!(
            notes(&d),
            note("LEF0003", "LEF58_SPACINGTABLE ROUTING", form)
        );
        let m = &d[0].message;
        assert!(
            m.contains("table lost") && m.contains("weaker than the reference"),
            "{m}"
        );
    }
    let (t, d) = tables("SPACINGTABLE SIDEWAYS 1 ;");
    assert_eq!(t, []);
    assert_eq!(
        notes(&d),
        note("LEF0004", "LEF58_SPACINGTABLE ROUTING", "SIDEWAYS")
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "one case per malformed table")]
fn a_malformed_table_is_an_error_at_its_word() {
    // (value, part of the message, the text the span starts with)
    for (value, part, at) in [
        ("SPACINGTABLE ;", "needs a table form", "SPACINGTABLE"),
        (
            "SPACINGTABLE PARALLELRUNLENGTH WIDTH 0 0.1 ;",
            "needs a run length",
            "WIDTH",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 ;",
            "needs a `WIDTH` row",
            ";",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 1 WIDTH 0 0.1 ;",
            "1 spacings for 2 columns",
            "0.1",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 1 0 WIDTH 0 0.1 0.1 ;",
            "run lengths must be ascending",
            "1 0",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 WIDTH 0.2 0.1 WIDTH 0.1 0.1 ;",
            "widths must be ascending",
            "0.1 0.1",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 1 WIDTH 0 0.2 0.1 ;",
            "spacings must not decrease",
            "0.2",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 WIDTH 0 EXCEPTWITHIN 0.2 0.1 0.3 ;",
            "`EXCEPTWITHIN` range is reversed",
            "0.2",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 WIDTH 0 -0.1 ;",
            "must not be negative",
            "-0.1",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH SAMEMASK SAMEMASK 0 WIDTH 0 0.1 ;",
            "`SAMEMASK` does not fit here",
            "SAMEMASK 0",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 WIDTH 0 0.1 DIAGONAL ;",
            "`DIAGONAL` does not fit here",
            "DIAGONAL",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 WIDTH 0 0.1 SPACINGTABLE TWOWIDTHS WIDTH 0 0.1 ;",
            "`SPACINGTABLE` does not fit here",
            "SPACINGTABLE TWO",
        ),
        (
            "SPACINGTABLE PARALLELRUNLENGTH 0 WIDTH 0 0.1 ; SPACINGTABLE TWOWIDTHS WIDTH 0 0.1",
            "a rule is not closed by `;`",
            "SPACINGTABLE TWO",
        ),
        ("SPACINGTABLE TWOWIDTHS ;", "needs a `WIDTH` row", ";"),
        (
            "SPACINGTABLE TWOWIDTHS MASK 0 WIDTH 0 0.1 ;",
            "`MASK` takes a positive integer",
            "0 WIDTH",
        ),
        (
            "SPACINGTABLE TWOWIDTHS WIDTH 0 0.1 0.2 ;",
            "one spacing per row",
            "SPACINGTABLE",
        ),
        (
            "SPACINGTABLE TWOWIDTHS WIDTH 0.2 0.1 0.2 WIDTH 0.1 0.2 0.3 ;",
            "widths must be ascending",
            "0.1 0.2 0.3",
        ),
        (
            "SPACINGTABLE TWOWIDTHS WIDTH 0 0.1 WIDTH 1 PRL 2 0.2 0.3 WIDTH 2 PRL 1 0.3 0.4 ;",
            "run lengths must be ascending",
            "PRL 1",
        ),
        (
            "SPACINGTABLE TWOWIDTHS WIDTH 0 0.1 0.2 WIDTH 1 0.2 0.3 WIDTH 2 0.3 0.4 ;",
            "one spacing per row",
            "SPACINGTABLE",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH SPANLENGTH 0 0.1 ;",
            "expected `PRL`",
            "SPANLENGTH",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH PRL 0 ;",
            "needs a `SPANLENGTH` row",
            ";",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH PRL 0 SPANLENGTH 0 0.1 0.2 ;",
            "2 spacings for 1 columns",
            "0.1",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH PRL 0 0.1 SPANLENGTH 0 0.2 0.1 ;",
            "spacings must not decrease",
            "0.2",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH PRL 0 SPANLENGTH 1 0.1 SPANLENGTH 0 0.1 ;",
            "span lengths must be ascending",
            "0 0.1 ;",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH PRL 0 SPANLENGTH 0 EXACTSPACING 0.1 \
             SPACINGTOMINSPAN 0.1 0.2 ;",
            "`SPACINGTOMINSPAN` does not fit here",
            "SPACINGTOMINSPAN",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH PRL 0 SPANLENGTH 0 EXACTSELFSPACING 0.2 ;",
            "0 spacings for 1 columns",
            ";",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH EXACTSPANLENGTHSPACING 0.1 TO 0.2 PRL 0 \
             SPANLENGTH 0 0.1 ;",
            "`EXACTSPANLENGTHSPACING` needs a spacing",
            "PRL",
        ),
        (
            "SPACINGTABLE DIRECTIONALSPANLENGTH EXACTSPANLENGTHSPACING 0.1 0.2 0.3 PRL 0 \
             SPANLENGTH 0 0.1 ;",
            "expected `TO`",
            "0.2",
        ),
    ] {
        let src = layer(
            "ROUTING",
            &format!("  PROPERTY LEF58_SPACINGTABLE \"{value}\" ;"),
        );
        one_error(&src, "LEF0005", part);
        let all = read(src.as_bytes(), "t.lef").unwrap_err();
        let e = all
            .iter()
            .find(|d| d.severity() == craft_api::diag::Severity::Error)
            .unwrap();
        let [craft_api::diag::Location::Span { start, .. }] = &e.locations[..] else {
            panic!("{value}: {e:?}")
        };
        let got = &src[usize::try_from(*start).unwrap()..];
        assert!(got.starts_with(at), "{value}: span at {:?}", &got[..20]);
    }
}

#[test]
fn area_rules_with_every_clause() {
    let (r, d) = routing(
        "LEF58_AREA",
        "AREA 0.5 ; AREA 0.6 MASK 2 EXCEPTMINWIDTH 0.1 ;
         AREA 0.7 EXCEPTEDGELENGTH 0.8 ;
         AREA 0.75 EXCEPTEDGELENGTH 0.2 0.8 EXCEPTMINSIZE 0.1 0.3 0.2 0.4 EXCEPTSTEP 0.3 0.05 ;
         AREA 0.8 EXCEPTMINSIZE 0.1 0.3 ; AREA 0.9 EXCEPTSTEP 0.4 0.06 ;
         AREA 0.11 RECTWIDTH 0.05 ; AREA 0.12 MASK 1 EXCEPTRECTANGLE ;",
    );
    assert!(d.is_empty(), "{d:?}");
    let a = &r.area_rules;
    assert_eq!(
        a.iter().map(|r| r.area_um2).collect::<Vec<_>>(),
        [0.5, 0.6, 0.7, 0.75, 0.8, 0.9, 0.11, 0.12]
    );
    assert_eq!(
        a[0],
        AreaRule {
            area_um2: 0.5,
            ..AreaRule::default()
        }
    );
    assert_eq!((a[1].mask, a[1].except_min_width), (Some(2), Some(0.1)));
    assert_eq!(
        a[2].except_edge_length,
        Some(AreaEdgeLength {
            min: None,
            max: 0.8
        })
    );
    assert_eq!(
        a[3].except_edge_length,
        Some(AreaEdgeLength {
            min: Some(0.2),
            max: 0.8
        })
    );
    assert_eq!(
        a[3].except_min_size,
        [
            MinSize {
                width: 0.1,
                length: 0.3
            },
            MinSize {
                width: 0.2,
                length: 0.4
            }
        ]
    );
    assert_eq!(a[3].except_step, Some((0.3, 0.05)));
    assert_eq!(a[4].except_min_size.len(), 1);
    assert_eq!(a[5].except_step, Some((0.4, 0.06)));
    assert_eq!(a[6].rect_width, Some(0.05));
    assert!(a[7].except_rectangle);
    assert_eq!(a[7].mask, Some(1));
    // The name of LEF 6.0.
    let (r, _) = routing("LEF_CDN_AREA", "AREA 0.3 ;");
    assert_eq!(r.area_rules[0].area_um2, 0.3);
}

#[test]
fn an_area_rule_of_a_trim_layer_is_lost_with_a_note() {
    let (r, d) = routing(
        "LEF58_AREA",
        "AREA 0.5 LAYER t OVERLAP 1 ; AREA 0.6 ; AREA 0.7 MASK 1 LAYER t OVERLAP 2 ;",
    );
    assert_eq!(
        r.area_rules.iter().map(|r| r.area_um2).collect::<Vec<_>>(),
        [0.6]
    );
    assert_eq!(
        notes(&d),
        [(
            "LEF0003".to_owned(),
            "LEF58_AREA".to_owned(),
            "LAYER".to_owned()
        )]
    );
}

#[test]
fn a_malformed_area_rule_is_an_error() {
    for (value, code, text) in [
        ("AREA ;", "LEF0005", "expected a number"),
        ("AREA x ;", "LEF0005", "number"),
        ("AREA 0.5", "LEF0005", "not closed by `;`"),
        ("AREA 0.5 MASK 0 ;", "LEF0005", "must be positive"),
        (
            "AREA 0.5 EXCEPTEDGELENGTH 0.8 0.2 ;",
            "LEF0005",
            "not ascending",
        ),
        ("AREA 0.5 EXCEPTMINSIZE 0.1 ;", "LEF0005", "pairs"),
        ("AREA 0.5 EXCEPTMINSIZE ;", "LEF0005", "pairs"),
        ("AREA 0.5 EXCEPTSTEP 0.1 ;", "LEF0005", "number"),
        // The clauses are alternatives.
        (
            "AREA 0.5 EXCEPTMINWIDTH 0.1 EXCEPTRECTANGLE ;",
            "LEF0005",
            "EXCEPTRECTANGLE",
        ),
        (
            "AREA 0.5 EXCEPTSTEP 0.1 0.2 EXCEPTEDGELENGTH 0.1 ;",
            "LEF0005",
            "EXCEPTEDGELENGTH",
        ),
    ] {
        one_error(
            &layer("ROUTING", &format!("  PROPERTY LEF58_AREA \"{value}\" ;")),
            code,
            text,
        );
    }
    // A word that is no clause.
    let (r, d) = routing("LEF58_AREA", "AREA 0.5 NOSUCHWORD ;");
    assert_eq!(r.area_rules, []);
    assert_eq!(d[0].code().as_str(), "LEF0004", "{d:?}");
}

const EOL_ENC: &str = "LEF58_ENCLOSUREWITHEOL";

#[test]
fn line_end_enclosure_rules_with_every_clause() {
    let src = "VERSION 5.8 ;
LAYER v0
  TYPE CUT ;
  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ;\" ;
END v0
LAYER m1
  TYPE ROUTING ;
  PROPERTY LEF58_ENCLOSUREWITHEOL \"ENCLOSUREWITHEOL 0.5 ENCLOSURE 0.05 EXCEPTLINEENDSPACING 0.2 ;
    ENCLOSUREWITHEOL 0.6 MASK 2 CUTWITHIN 0.3 EXCEPTNOCUTINOTHERMETALLENGTH 0.4 0.7 CUTCLASS a
    FROMBELOW ENCLOSURESPACING 0.2 0.06 ENCLOSURESPACING 0.3 0.07 ;
    ENCLOSUREWITHEOL 0.8 FROMABOVE ENCLOSURESPACING 0.1 0.01 ;\" ;
END m1
END LIBRARY
";
    let (lef, d) = ok(src);
    assert!(d.is_empty(), "{d:?}");
    let r = &lef.layers[1].rules.eol_enclosures;
    assert_eq!(r.len(), 3);
    assert_eq!(
        r[0],
        EolEnclosure {
            eol_width: 0.5,
            mask: None,
            cut_within: None,
            except_no_cut: None,
            cut_class: None,
            side: None,
            need: EolEnclosureNeed::ExceptSpacing {
                enclosure: 0.05,
                spacing: 0.2
            },
        }
    );
    assert_eq!(
        r[1],
        EolEnclosure {
            eol_width: 0.6,
            mask: Some(2),
            cut_within: Some(0.3),
            except_no_cut: Some((0.4, 0.7)),
            cut_class: Some("a".to_owned()),
            side: Some(EnclosureSide::Below),
            need: EolEnclosureNeed::Spacings(vec![(0.2, 0.06), (0.3, 0.07)]),
        }
    );
    assert_eq!(
        (r[2].eol_width, r[2].side),
        (0.8, Some(EnclosureSide::Above))
    );
    // The name of LEF 6.0.
    let (r, d) = routing(
        "LEF_CDN_ENCLOSUREWITHEOL",
        "ENCLOSUREWITHEOL 0.5 ENCLOSURESPACING 0.1 0.2 ;",
    );
    assert!(d.iter().all(|d| d.code().as_str() != "LEF0004"), "{d:?}");
    assert_eq!(r.eol_enclosures.len(), 1);
}

#[test]
fn the_cut_class_of_a_line_end_enclosure_is_of_a_cut_layer_beside_the_routing_layer() {
    let file = |rule: &str| {
        format!(
            "VERSION 5.8 ;
LAYER v0
  TYPE CUT ;
  PROPERTY LEF58_CUTCLASS \"CUTCLASS low WIDTH 0.1 ;\" ;
END v0
LAYER m1
  TYPE ROUTING ;
  PROPERTY LEF58_ENCLOSUREWITHEOL \"{rule}\" ;
END m1
LAYER v1
  TYPE CUT ;
  PROPERTY LEF58_CUTCLASS \"CUTCLASS high WIDTH 0.1 ;\" ;
END v1
LAYER m2
  TYPE ROUTING ;
END m2
LAYER v2
  TYPE CUT ;
  PROPERTY LEF58_CUTCLASS \"CUTCLASS far WIDTH 0.1 ;\" ;
END v2
END LIBRARY
"
        )
    };
    let rule = |c: &str, side: &str| {
        format!("ENCLOSUREWITHEOL 0.5 CUTCLASS {c} {side} ENCLOSURESPACING 0.1 0.2 ;")
    };
    for (c, side) in [
        ("low", ""),
        ("high", ""),
        ("low", "FROMBELOW"),
        ("high", "FROMABOVE"),
    ] {
        let (lef, _) = ok(&file(&rule(c, side)));
        assert_eq!(
            lef.layers[1].rules.eol_enclosures[0].cut_class.as_deref(),
            Some(c)
        );
    }
    for (c, side) in [
        ("none", ""),
        ("far", ""),
        ("low", "FROMABOVE"),
        ("high", "FROMBELOW"),
    ] {
        one_error(
            &file(&rule(c, side)),
            "LEF0005",
            &format!("unknown cut class `{c}` of the cut layers beside layer `m1`"),
        );
    }
}

#[test]
fn a_malformed_line_end_enclosure_is_an_error() {
    for (value, text) in [
        ("ENCLOSUREWITHEOL ;", "expected a number"),
        (
            "ENCLOSUREWITHEOL 0.5 ;",
            "needs `ENCLOSURE` or `ENCLOSURESPACING`",
        ),
        (
            "ENCLOSUREWITHEOL 0.5 ENCLOSURE 0.1 ;",
            "needs `EXCEPTLINEENDSPACING`",
        ),
        (
            "ENCLOSUREWITHEOL 0.5 ENCLOSURE 0.1 EXCEPTLINEENDSPACING ;",
            "expected a number",
        ),
        (
            "ENCLOSUREWITHEOL 0.5 ENCLOSURESPACING 0.1 ;",
            "expected a number",
        ),
        (
            "ENCLOSUREWITHEOL 0.5 MASK 0 ENCLOSURESPACING 0.1 0.2 ;",
            "must be positive",
        ),
        (
            "ENCLOSUREWITHEOL 0.5 EXCEPTNOCUTINOTHERMETALLENGTH 0.1 ENCLOSURESPACING 0.1 0.2 ;",
            "number",
        ),
        (
            "ENCLOSUREWITHEOL 0.5 ENCLOSURESPACING 0.1 0.2",
            "not closed by `;`",
        ),
        // The clauses have the published order.
        (
            "ENCLOSUREWITHEOL 0.5 FROMABOVE MASK 1 ENCLOSURESPACING 0.1 0.2 ;",
            "MASK",
        ),
    ] {
        one_error(
            &layer("ROUTING", &format!("  PROPERTY {EOL_ENC} \"{value}\" ;")),
            "LEF0005",
            text,
        );
    }
}

#[test]
fn a_line_end_enclosure_with_an_unknown_word_is_lost_with_a_note() {
    let (r, d) = routing(
        EOL_ENC,
        "ENCLOSUREWITHEOL 0.5 NOSUCHWORD ENCLOSURESPACING 0.1 0.2 ; ENCLOSUREWITHEOL 0.6 ENCLOSURESPACING 0.1 0.2 ;",
    );
    assert_eq!(r.eol_enclosures.len(), 1);
    assert_eq!(r.eol_enclosures[0].eol_width, 0.6);
    assert_eq!(d[0].code().as_str(), "LEF0004", "{d:?}");
}

#[test]
fn a_line_end_enclosure_on_a_cut_layer_is_not_applied() {
    let (r, d) = cut(EOL_ENC, "ENCLOSUREWITHEOL 0.5 ENCLOSURESPACING 0.1 0.2 ;");
    assert_eq!(r.eol_enclosures, []);
    assert_eq!(
        notes(&d),
        note("LEF0003", "LAYER PROPERTY OTHER KIND", "ENCLOSUREWITHEOL")
    );
}

#[test]
fn an_adjacent_cut_rule_of_a_cut_layer_keeps_every_clause() {
    let (r, d) = cut(
        "LEF58_SPACING",
        "SPACING 0.2 ADJACENTCUTS 3 WITHIN 0.3 EXCEPTSAMEPGNET ENCLOSURE BELOW 0.05 ANYCUT \
         EXCEPTSAMEMETAL METALMASK 2 METALWIDTH 0.4 CUTCLASS b TO ALL PRL -0.1 VERTICAL ; \
         SPACING 0.25 CENTERTOCENTER ADJACENTCUTS 2 WITHIN 0.35 ENCLOSURE 0 CUTCLASS a ;",
    );
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(
        r.adjacent_cuts,
        [
            AdjacentCuts {
                spacing: 0.2,
                center_to_center: false,
                cuts: 3,
                within: 0.3,
                except_same_pg: true,
                enclosure: Some(AdjacentEnclosure {
                    side: Some(EnclosureSide::Below),
                    enclosure: 0.05,
                    any_cut: true,
                    except_same_metal: true,
                    mask: Some(2),
                    width: Some(0.4),
                }),
                cut_class: Some(1),
                to_all: true,
                prl: Some(AdjacentPrl {
                    prl: -0.1,
                    horizontal: Some(false),
                }),
            },
            AdjacentCuts {
                spacing: 0.25,
                center_to_center: true,
                cuts: 2,
                within: 0.35,
                except_same_pg: false,
                enclosure: Some(AdjacentEnclosure {
                    side: None,
                    enclosure: 0.0,
                    any_cut: false,
                    except_same_metal: false,
                    mask: None,
                    width: None,
                }),
                cut_class: Some(0),
                to_all: false,
                prl: None,
            },
        ]
    );
}

#[test]
fn an_adjacent_cut_rule_reads_the_classes_that_come_later() {
    let (r, d) = rules(&layer(
        "CUT",
        "  PROPERTY LEF58_SPACING \"SPACING 0.2 ADJACENTCUTS 2 WITHIN 0.3 CUTCLASS b ;\" ;\n  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ; CUTCLASS b WIDTH 0.2 ;\" ;",
    ));
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(r.adjacent_cuts[0].cut_class, Some(1));
}

#[test]
fn a_clause_of_an_adjacent_cut_rule_that_is_not_modelled_loses_that_rule_only() {
    const CTX: &str = "LEF58_SPACING CUT";
    let adj = "SPACING 0.2 ADJACENTCUTS 3";
    for (rule, ctx, name) in [
        (
            format!("{adj} EXACTALIGNED 2 WITHIN 0.3"),
            CTX,
            "EXACTALIGNED",
        ),
        (format!("{adj} TWOCUTS 1 WITHIN 0.3"), CTX, "TWOCUTS"),
        (format!("{adj} EACHCUTS 2 WITHIN 0.3"), CTX, "EACHCUTS"),
        (
            format!("{adj} WITHIN 0.1 0.3"),
            "LEF58_SPACING CUT TWO WITHIN",
            "WITHIN",
        ),
        (
            format!("{adj} WITHIN 0.3 EXCEPTALLWITHIN 0.1"),
            CTX,
            "EXCEPTALLWITHIN",
        ),
        (
            format!("{adj} WITHIN 0.3 ENCLOSURE 0.1 EXCEPTLINEENDGAP"),
            CTX,
            "EXCEPTLINEENDGAP",
        ),
        (format!("{adj} WITHIN 0.3 NOPRL"), CTX, "NOPRL"),
        (
            format!("{adj} WITHIN 0.3 SIDEPARALLELOVERLAP"),
            CTX,
            "SIDEPARALLELOVERLAP",
        ),
        (
            format!("{adj} WITHIN 0.3 ENCLOSURE 0.1 PRL 0 SAMESIDE"),
            CTX,
            "SAMESIDE",
        ),
        (format!("{adj} WITHIN 0.3 SAMEMASK"), CTX, "SAMEMASK"),
        (
            "SPACING 0.2 CENTERTOCENTER ADJACENTCUTS 2 WITHIN 0.3 PRL 0".to_owned(),
            "LEF58_SPACING CUT CENTERTOCENTER PRL",
            "CENTERTOCENTER",
        ),
        (
            "SPACING 0.2".to_owned(),
            "LEF58_SPACING CUT PLAIN",
            "SPACING",
        ),
        ("SPACING 0.2 LAYER v0".to_owned(), CTX, "LAYER"),
        ("SPACING 0.2 MAXXY".to_owned(), CTX, "MAXXY"),
        ("SPACING 0.2 SAMEMASK".to_owned(), CTX, "SAMEMASK"),
        (
            "SPACING 0 SAMEMETAL LAYER v0 STACK".to_owned(),
            CTX,
            "SAMEMETAL",
        ),
        (
            "SPACING 0.2 SAMENET ADJACENTCUTS 2 WITHIN 0.3".to_owned(),
            CTX,
            "SAMENET",
        ),
        ("SPACING 0.2 SAMEVIA".to_owned(), CTX, "SAMEVIA"),
        (
            "SPACING 0.2 PARALLELOVERLAP".to_owned(),
            CTX,
            "PARALLELOVERLAP",
        ),
        (
            "SPACING 0.2 PARALLELWITHIN 0.1".to_owned(),
            CTX,
            "PARALLELWITHIN",
        ),
        (
            "SPACING 0.2 SAMEMETALSHAREDEDGE 0.1".to_owned(),
            CTX,
            "SAMEMETALSHAREDEDGE",
        ),
        ("SPACING 0.2 AREA 0.1".to_owned(), CTX, "AREA"),
    ] {
        let (r, d) = cut(
            "LEF58_SPACING",
            &format!("{rule} ; SPACING 0.4 ADJACENTCUTS 2 WITHIN 0.5 ;"),
        );
        assert_eq!(notes(&d), note("LEF0003", ctx, name), "{rule}");
        let kept: Vec<f64> = r.adjacent_cuts.iter().map(|a| a.spacing).collect();
        assert_eq!(kept, [0.4], "{rule}");
    }
}

#[test]
fn a_bad_adjacent_cut_rule_is_an_error() {
    for (rule, what) in [
        ("SPACING 0.2 ADJACENTCUTS 5 WITHIN 0.3 ;", "takes 2, 3 or 4"),
        (
            "SPACING -0.2 ADJACENTCUTS 2 WITHIN 0.3 ;",
            "is not negative",
        ),
        (
            "SPACING 0.2 ADJACENTCUTS 2 WITHIN -0.3 ;",
            "is not negative",
        ),
        (
            "SPACING 0.2 ADJACENTCUTS 2 WITHIN 0.3 ENCLOSURE -0.1 ;",
            "is not negative",
        ),
        (
            "SPACING 0.2 ADJACENTCUTS 2 WITHIN 0.3 CUTCLASS a TO b ;",
            "expected `ALL`",
        ),
    ] {
        let src = layer(
            "CUT",
            &format!(
                "  PROPERTY LEF58_CUTCLASS \"CUTCLASS a WIDTH 0.1 ;\" ;\n  PROPERTY LEF58_SPACING \"{rule}\" ;"
            ),
        );
        one_error(&src, "LEF0005", what);
    }
}
