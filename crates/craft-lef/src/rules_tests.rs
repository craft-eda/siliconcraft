//! Tests of the routing rule, via and via rule statements of the LEF reader.

use crate::{
    CutSpacing, EnclosureSide, MinStepKind, ParallelEdge, RangeThen, SpacingRule, SpacingTable,
};
use craft_api::diag::Diagnostic;

use crate::read;

fn codes(d: &[Diagnostic]) -> Vec<(String, String)> {
    d.iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

const TECH: &str = "\
VERSION 5.8 ;
LAYER m1
  TYPE ROUTING ;
  SPACING 0.1 ;
  SPACING 0.2 RANGE 0.3 0.4 INFLUENCE 0.5 RANGE 0.6 0.7 ;
  SPACING 0.2 RANGE 0.3 0.4 USELENGTHTHRESHOLD ;
  SPACING 0.2 LENGTHTHRESHOLD 0.9 RANGE 0.1 0.2 ;
  SPACING 0.3 ENDOFLINE 0.2 WITHIN 0.1 PARALLELEDGE 0.4 WITHIN 0.5 TWOEDGES ;
  SPACING 0.1 SAMENET PGONLY ;
  SPACING 0.1 NOTCHLENGTH 0.4 ;
  SPACING 0.1 ENDOFNOTCHWIDTH 0.1 NOTCHSPACING 0.2 NOTCHLENGTH 0.3 ;
  SPACINGTABLE PARALLELRUNLENGTH 0 1
    WIDTH 0 0.1 0.2
    WIDTH 1 0.3 0.4 ;
  SPACINGTABLE INFLUENCE WIDTH 1 WITHIN 2 SPACING 3 ;
  SPACINGTABLE TWOWIDTHS WIDTH 0 0.1 0.2 WIDTH 1 PRL 2 0.3 0.4 ;
  AREA 0.08 ;
  MINWIDTH 0.1 ;
  MAXWIDTH 9 ;
  MINSTEP 0.05 OUTSIDECORNER LENGTHSUM 0.2 ;
  MINSTEP 0.05 MAXEDGES 2 ;
  MINENCLOSEDAREA 0.14 WIDTH 0.5 ;
  MAXIMUMDENSITY 70 ;
  MINIMUMDENSITY 20 ;
  DENSITYCHECKWINDOW 700 600 ;
  DENSITYCHECKSTEP 70 ;
END m1
LAYER v1
  TYPE CUT ;
  SPACING 0.2 CENTERTOCENTER SAMENET ADJACENTCUTS 3 WITHIN 0.3 EXCEPTSAMEPGNET ;
  SPACING 0.2 LAYER m1 STACK ;
  SPACING 0.2 PARALLELOVERLAP ;
  SPACING 0.2 AREA 0.01 ;
  ENCLOSURE BELOW 0.1 0.2 WIDTH 0.3 EXCEPTEXTRACUT 0.4 ;
  ENCLOSURE 0.1 0.2 LENGTH 0.5 ;
  RESISTANCE 4.5 ;
END v1
LAYER m2
  TYPE ROUTING ;
END m2
VIA fixed DEFAULT
  RESISTANCE 2 ;
  LAYER v1 ;
    RECT -0.1 -0.1 0.1 0.1 ;
  LAYER m1 ;
    POLYGON 0 0 1 0 1 1 ;
  LAYER m2 ;
    RECT -0.2 -0.2 0.2 0.2 ;
END fixed
VIARULE gen GENERATE DEFAULT
  LAYER m1 ;
    ENCLOSURE 0.1 0.2 ;
    WIDTH 0.1 TO 9 ;
  LAYER m2 ;
    ENCLOSURE 0.3 0.4 ;
  LAYER v1 ;
    RECT -0.1 -0.1 0.1 0.1 ;
    SPACING 0.4 BY 0.5 ;
    RESISTANCE 3 ;
END gen
VIA made
  VIARULE gen ;
  CUTSIZE 0.2 0.2 ;
  LAYERS m1 v1 m2 ;
  CUTSPACING 0.3 0.3 ;
  ENCLOSURE 0.1 0.2 0.3 0.4 ;
  ROWCOL 2 3 ;
  ORIGIN 1 2 ;
  OFFSET 0 0 1 1 ;
  PATTERN 2_F ;
END made
VIARULE list
  LAYER m1 ;
    DIRECTION HORIZONTAL ;
    WIDTH 0.5 TO 1 ;
  LAYER m2 ;
    DIRECTION VERTICAL ;
  VIA fixed ;
END list
END LIBRARY
";

#[test]
#[allow(clippy::too_many_lines, reason = "one assertion per form")]
fn every_rule_and_via_form_is_read() {
    let (lef, d) = read(TECH.as_bytes(), "t.lef").unwrap();
    assert!(d.is_empty(), "{d:#?}");
    let m1 = &lef.layers[0].rules;
    let rules: Vec<_> = m1.spacing.iter().map(|s| s.rule.clone()).collect();
    assert_eq!(
        rules,
        vec![
            SpacingRule::Plain,
            SpacingRule::Range {
                lo: 0.3,
                hi: 0.4,
                then: RangeThen::Influence {
                    value: 0.5,
                    stub: Some((0.6, 0.7))
                }
            },
            SpacingRule::Range {
                lo: 0.3,
                hi: 0.4,
                then: RangeThen::UseLengthThreshold
            },
            SpacingRule::LengthThreshold {
                max_length: 0.9,
                range: Some((0.1, 0.2))
            },
            SpacingRule::EndOfLine {
                width: 0.2,
                within: 0.1,
                parallel: Some(ParallelEdge {
                    space: 0.4,
                    within: 0.5,
                    two_edges: true
                })
            },
            SpacingRule::SameNet { pg_only: true },
            SpacingRule::NotchLength(0.4),
            SpacingRule::EndOfNotch {
                width: 0.1,
                spacing: 0.2,
                length: 0.3
            },
        ]
    );
    assert_eq!(m1.spacing_tables.len(), 3);
    assert_eq!(
        m1.spacing_tables[0],
        SpacingTable::ParallelRunLength {
            lengths: vec![0.0, 1.0],
            widths: vec![0.0, 1.0],
            spacing: vec![0.1, 0.2, 0.3, 0.4]
        }
    );
    assert_eq!(
        m1.spacing_tables[1],
        SpacingTable::Influence {
            rows: vec![(1.0, 2.0, 3.0)]
        }
    );
    assert!(
        matches!(&m1.spacing_tables[2], SpacingTable::TwoWidths { rows } if rows[1].prl == Some(2.0))
    );
    assert_eq!(
        (m1.area_um2, m1.min_width, m1.max_width),
        (Some(0.08), Some(0.1), Some(9.0))
    );
    assert_eq!(m1.min_step[0].kind, Some(MinStepKind::OutsideCorner));
    assert_eq!(m1.min_step[0].length_sum, Some(0.2));
    assert_eq!(m1.min_step[1].max_edges, Some(2));
    assert_eq!(m1.min_enclosed_area[0].width, Some(0.5));
    assert_eq!(
        (m1.max_density_pct, m1.min_density_pct),
        (Some(70.0), Some(20.0))
    );
    assert_eq!(m1.density_window, Some((700.0, 600.0)));
    let v1 = &lef.layers[1].rules;
    assert_eq!(
        v1.spacing[0].rule,
        SpacingRule::Cut {
            center_to_center: true,
            same_net: true,
            kind: CutSpacing::AdjacentCuts {
                cuts: 3,
                within: 0.3,
                except_same_pg: true
            }
        }
    );
    assert!(matches!(
        &v1.spacing[1].rule,
        SpacingRule::Cut { kind: CutSpacing::Layer { layer, stack: true }, .. } if layer == "m1"
    ));
    assert_eq!(
        v1.spacing[3].rule,
        SpacingRule::Cut {
            center_to_center: false,
            same_net: false,
            kind: CutSpacing::Area(0.01)
        }
    );
    assert_eq!(v1.enclosure[0].side, Some(EnclosureSide::Below));
    assert_eq!(v1.enclosure[0].except_extra_cut, Some(0.4));
    assert_eq!(v1.enclosure[1].length, Some(0.5));
    let fixed = &lef.vias[0];
    assert!(fixed.default);
    assert_eq!(fixed.resistance, Some(2.0));
    let points: Vec<_> = fixed.layers[1].polygons.iter().map(|p| &p.points).collect();
    assert_eq!(points, [&vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]]);
    let g = lef.vias[1].generated.as_ref().unwrap();
    assert_eq!(g.rule, "gen");
    assert_eq!(g.layers.as_ref().unwrap()[1], "v1");
    assert_eq!(g.rowcol, Some((2, 3)));
    assert_eq!(g.offset, Some([0.0, 0.0, 1.0, 1.0]));
    assert_eq!(g.pattern.as_deref(), Some("2_F"));
    let gen_rule = &lef.via_rules[0];
    assert!(gen_rule.generate && gen_rule.default);
    assert_eq!(gen_rule.layers[0].width, Some((0.1, 9.0)));
    assert_eq!(gen_rule.layers[2].resistance, Some(3.0));
    let list = &lef.via_rules[1];
    assert!(!list.generate);
    assert_eq!(list.layers[1].direction.as_deref(), Some("VERTICAL"));
    assert_eq!(list.vias[0].0, "fixed");
}

/// The source with one piece replaced, read; the diagnostics as (code, message).
fn with(from: &str, to: &str) -> Vec<(String, String)> {
    assert!(TECH.contains(from), "{from}");
    let src = TECH.replacen(from, to, 1);
    match read(src.as_bytes(), "t.lef") {
        Ok((_, d)) | Err(d) => codes(&d),
    }
}

#[test]
fn bad_rules_and_vias_are_reported() {
    let cases = [
        (
            "SPACING 0.1 NOTCHLENGTH 0.4 ;",
            "SPACING 0.1 NOTCHLENGTH ;",
            "LEF0005",
            "expected a number",
        ),
        (
            "SPACING 0.2 PARALLELOVERLAP ;",
            "SPACING 0.2 RANGE 1 2 ;",
            "LEF0005",
            "`RANGE` does not fit here in `SPACING`",
        ),
        (
            "    WIDTH 1 0.3 0.4 ;",
            "    WIDTH 1 0.3 ;",
            "LEF0005",
            "a `WIDTH` row has 1 spacings for 2 lengths",
        ),
        (
            "  MINSTEP 0.05 MAXEDGES 2 ;",
            "  ENCLOSURE 0.1 0.1 ;",
            "LEF0005",
            "`ENCLOSURE` is only valid on a `CUT` layer",
        ),
        (
            "ADJACENTCUTS 3 WITHIN",
            "ADJACENTCUTS 5 WITHIN",
            "LEF0005",
            "`ADJACENTCUTS` takes 2, 3 or 4",
        ),
        (
            "  CUTSIZE 0.2 0.2 ;\n",
            "",
            "LEF0005",
            "generated via `made` has no CUTSIZE",
        ),
        (
            "    RECT -0.2 -0.2 0.2 0.2 ;",
            "    RECT MASK 0 -0.2 -0.2 0.2 0.2 ;",
            "LEF0005",
            "the mask number of `RECT MASK` must be positive",
        ),
        (
            "    SPACING 0.4 BY 0.5 ;\n",
            "",
            "LEF0005",
            "via rule `gen` needs two layers with `ENCLOSURE` and one cut layer with `RECT` and `SPACING`",
        ),
        (
            "    DIRECTION VERTICAL ;\n  VIA fixed ;",
            "    DIRECTION VERTICAL ;\n    RECT 0 0 1 1 ;",
            "LEF0004",
            "`RECT` in `VIARULE`",
        ),
        (
            "  CUTSIZE 0.2 0.2 ;",
            "  CUTSIZE 0.2 0.2 ;\n  LAYER m1 ;",
            "LEF0005",
            "`LAYER` cannot follow `VIARULE` in a generated via",
        ),
        (
            "    POLYGON 0 0 1 0 1 1 ;",
            "    POLYGON 0 0 1 0 ;",
            "LEF0005",
            "expected three or more points",
        ),
        (
            "  DENSITYCHECKSTEP 70 ;",
            "  DENSITYCHECKSTEP 70 ;\n  SPACINGTABLE ORTHOGONAL WITHIN 1 SPACING 2 ;",
            "LEF0005",
            "`SPACINGTABLE ORTHOGONAL` is only valid on a `CUT` layer",
        ),
        (
            "  ROWCOL 2 3 ;",
            "  ROWCOL 0 3 ;",
            "LEF0005",
            "`ROWCOL` needs positive integers",
        ),
    ];
    for (from, to, code, msg) in cases {
        let got = with(from, to);
        assert!(
            got.iter().any(|(c, m)| c == code && m.contains(msg)),
            "{to}: {got:?}"
        );
    }
}

#[test]
fn unknown_table_kind_is_an_unknown_construct() {
    let got = with(
        "  SPACINGTABLE INFLUENCE WIDTH 1 WITHIN 2 SPACING 3 ;",
        "  SPACINGTABLE SIDEWAYS WITHIN 1 SPACING 2 ;",
    );
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "LEF0004");
    assert!(got[0].1.contains("SIDEWAYS"), "{got:?}");
}

/// The cut layer table of LEF/DEF 6.0 p108.
#[test]
fn orthogonal_cut_spacing_table_is_read() {
    let src = TECH.replacen(
        "  RESISTANCE 4.5 ;
",
        "  RESISTANCE 4.5 ;
  SPACINGTABLE ORTHOGONAL WITHIN 0.1 SPACING 0.2 WITHIN 0.3 SPACING 0.4 ;
",
        1,
    );
    let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(
        lef.layers[1].rules.spacing_tables,
        vec![SpacingTable::Orthogonal {
            rows: vec![(0.1, 0.2), (0.3, 0.4)]
        }]
    );
}

#[test]
fn a_via_mask_in_a_5_7_file_is_also_a_version_warning() {
    let src = TECH.replacen("VERSION 5.8", "VERSION 5.7", 1).replacen(
        "    RECT -0.2 -0.2 0.2 0.2 ;",
        "    RECT MASK 1 -0.2 -0.2 0.2 0.2 ;",
        1,
    );
    let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
    let got = codes(&d);
    assert!(got.iter().any(|(c, _)| c == "LEF0007"), "{got:?}");
    assert!(
        lef.vias
            .iter()
            .flat_map(|v| &v.layers)
            .flat_map(|l| &l.rects)
            .any(|r| r.mask == Some(1))
    );
}
