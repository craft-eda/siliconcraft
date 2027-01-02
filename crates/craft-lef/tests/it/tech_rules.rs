//! The technology LEF files of the kits, read as published: every routing rule that the
//! reference checker enforces is read, and only rules it does not enforce are dropped with a
//! note (`LEF0003`). Needs `SC_ASAP7` and `SC_SKY130_HD`, which `nix develop` sets.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test code, values of a published file"
)]

use craft_api::diag::{Diagnostic, Severity};
use craft_lef::{
    ConvexOnly, CornerKind, CutEnclosureKind, CutSpacing, EnclosureSide, LayerRules, SpacingRule,
    SpacingTable,
};
use craft_lef::{Lef, read};

fn tech(path: &std::path::Path) -> (Lef, Vec<Diagnostic>) {
    let bytes = std::fs::read(path).unwrap();
    read(&bytes, &path.display().to_string()).unwrap()
}

fn asap7() -> (Lef, Vec<Diagnostic>) {
    tech(&craft_testdata::asap7().join("asap7_tech_1x_201209.lef"))
}

fn sky130() -> (Lef, Vec<Diagnostic>) {
    tech(&craft_testdata::sky130_hd().join("sky130_fd_sc_hd__nom.tlef"))
}

fn rules<'a>(lef: &'a Lef, layer: &str) -> &'a LayerRules {
    &lef.layers.iter().find(|l| l.name == layer).unwrap().rules
}

/// The (code, context, construct) of every folded note and warning.
fn folded(diags: &[Diagnostic]) -> Vec<String> {
    let mut out: Vec<String> = diags
        .iter()
        .map(|d| {
            format!(
                "{} {}: {}",
                d.code().as_str(),
                d.payload["context"].as_str().unwrap_or("-"),
                d.payload["construct"].as_str().unwrap_or("-")
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn asap7_tech_lef_keeps_every_rule() {
    let (_, diags) = asap7();
    assert!(
        diags.iter().all(|d| d.severity() != Severity::Error),
        "{diags:?}"
    );
    // Only the global settings and the property declarations are dropped: no rule of a layer.
    assert_eq!(
        folded(&diags),
        [
            "LEF0003 top: CLEARANCEMEASURE",
            "LEF0003 top: PROPERTYDEFINITIONS",
            "LEF0003 top: USEMINSPACING",
        ],
        "{diags:#?}"
    );
}

#[test]
fn sky130_tech_lef_keeps_every_rule() {
    let (_, diags) = sky130();
    assert!(
        diags.iter().all(|d| d.severity() != Severity::Error),
        "{diags:?}"
    );
    assert_eq!(
        folded(&diags),
        [
            "LEF0003 LAYER: ACCURRENTDENSITY",
            "LEF0003 LAYER: DCCURRENTDENSITY",
            "LEF0003 top: PROPERTYDEFINITIONS",
            "LEF0003 top: USEMINSPACING",
            "LEF0011 LAYER: ANTENNADIFFAREARATIO",
        ],
        "{diags:#?}"
    );
}

#[test]
fn asap7_metal_rules_are_read() {
    let (lef, _) = asap7();
    let m2 = rules(&lef, "M2");
    // LEF58_SPACING "SPACING 0.018 ENDOFLINE 0.025 WITHIN 0.02 ENDTOEND 0.031 PARALLELEDGE
    // 0.025 WITHIN 0.02 ;"
    let [eol] = &m2.eol_spacing[..] else {
        panic!("{:?}", m2.eol_spacing)
    };
    assert_eq!((eol.space, eol.eol_width, eol.within), (0.018, 0.025, 0.02));
    assert_eq!(eol.end_to_end.as_ref().unwrap().space, 0.031);
    let pe = eol.parallel_edge.as_ref().unwrap();
    assert_eq!((pe.space, pe.within, pe.two_edges), (0.025, 0.02, false));
    // EOLKEEPOUT 0.025 EXTENSION 0.0 0.0125 0.031 CORNERONLY
    let [k] = &m2.eol_keepout[..] else { panic!() };
    assert_eq!(
        (k.eol_width, k.backward, k.side, k.forward),
        (0.025, 0.0, 0.0125, 0.031)
    );
    assert!(k.corner_only);
    // CORNERSPACING CONVEXCORNER WIDTH 0.0 SPACING 0.02
    let [cs] = &m2.corner_spacing[..] else {
        panic!()
    };
    assert_eq!(
        cs.corner,
        CornerKind::Convex {
            same_mask: false,
            only: None,
            except_eol: None
        }
    );
    assert_eq!(
        (cs.rows[0].width, cs.rows[0].spacing, cs.rows[0].spacing2),
        (0.0, 0.02, None)
    );
    assert_eq!(
        m2.width_tables[0].widths,
        [0.018, 0.09, 0.162, 0.234, 0.306, 0.378]
    );
    assert!(m2.right_way_on_grid_only.is_some() && m2.rect_only.is_some());
    let p = m2.pitch.as_ref().unwrap();
    assert_eq!(
        (p.pitch, p.pitch_y, p.first_last),
        (0.036, None, Some(0.045))
    );
    assert_eq!(
        (m2.min_size[0].width, m2.min_size[0].length),
        (0.037, 0.018)
    );
    // M1: CORNERONLY 0.01.
    let m1 = rules(&lef, "M1");
    assert!(matches!(
        m1.corner_spacing[0].corner,
        CornerKind::Convex { only: Some(ConvexOnly::CornerOnly(w)), .. } if w == 0.01
    ));
    // M8: MINIMUMCUT 2 WIDTH 1.805 WITHIN 1.705 FROMBELOW and FROMABOVE.
    let m8 = rules(&lef, "M8");
    assert_eq!(m8.minimum_cut.len(), 2);
    assert_eq!(
        (
            m8.minimum_cut[0].cuts,
            m8.minimum_cut[0].width,
            m8.minimum_cut[0].within
        ),
        (2, 1.805, Some(1.705))
    );
    assert_eq!(m8.minimum_cut[0].from, Some(EnclosureSide::Below));
    assert_eq!(m8.minimum_cut[1].from, Some(EnclosureSide::Above));
    // LEF58_TYPE on the wells.
    assert_eq!(rules(&lef, "nwell").lef58_type.as_deref(), Some("NWELL"));
}

#[test]
fn asap7_cut_rules_are_read() {
    let (lef, _) = asap7();
    let v4 = rules(&lef, "V4");
    let names: Vec<&str> = v4.cut_classes.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        ["Vx", "Vx_0p480", "Vx_0p864", "Vx_1p248", "Vx_1p632"]
    );
    assert_eq!(
        (v4.cut_classes[1].length, v4.cut_classes[1].cuts),
        (Some(0.12), Some(4))
    );
    assert_eq!(
        (v4.cut_classes[0].length, v4.cut_classes[0].cuts),
        (Some(0.024), None)
    );
    let [t] = &v4.cut_spacing_tables[..] else {
        panic!()
    };
    assert_eq!(t.default, Some(0.034));
    assert_eq!((t.cols.len(), t.rows.len(), t.entries.len()), (5, 5, 25));
    assert!(
        t.entries
            .iter()
            .all(|e| e.spacing1.is_none() && e.spacing2.is_none())
    );
    assert_eq!(t.rows[3].class, 3);
    // ENCLOSURE CUTCLASS Vx 0.011 0.0 ; ENCLOSURE CUTCLASS Vx EOL 0.0 0.011 0.011 ; and END
    // SIDE for the other classes.
    assert_eq!(v4.cut_enclosure.len(), 6);
    assert_eq!(v4.cut_enclosure[0].cut_class, Some(0));
    assert_eq!(
        v4.cut_enclosure[0].kind,
        CutEnclosureKind::Plain {
            overhang1: 0.011,
            overhang2: 0.0
        }
    );
    assert!(matches!(
        v4.cut_enclosure[1].kind,
        CutEnclosureKind::Eol { eol_width, overhang1, overhang2, .. }
            if (eol_width, overhang1, overhang2) == (0.0, 0.011, 0.011)
    ));
    assert_eq!(v4.cut_enclosure[5].cut_class, Some(4));
    assert!(matches!(
        v4.cut_enclosure[5].kind,
        CutEnclosureKind::EndSide { .. }
    ));
    // V3: ABOVE and BELOW.
    let v3 = rules(&lef, "V3");
    assert_eq!(v3.cut_enclosure[0].side, Some(EnclosureSide::Below));
    assert_eq!(v3.cut_enclosure[1].side, Some(EnclosureSide::Above));
    // A classic table next to the property ones stays where it was.
    assert!(matches!(
        rules(&lef, "M4").spacing_tables[..],
        [SpacingTable::ParallelRunLength { .. }]
    ));
}

#[test]
fn sky130_antenna_rules_are_read() {
    let (lef, _) = sky130();
    let met1 = rules(&lef, "met1");
    let [a] = &met1.antenna[..] else {
        panic!("{:?}", met1.antenna)
    };
    assert_eq!(a.oxide, 1);
    assert!(a.cum_area_ratio.is_some() || a.diff_side_area_ratio.is_some());
    let Some(craft_lef::AntennaRatio::Pwl(p)) = &a.diff_side_area_ratio else {
        panic!("{a:?}")
    };
    assert_eq!(
        p,
        &[
            (0.0, 400.0),
            (0.0125, 400.0),
            (0.0225, 2609.0),
            (22.5, 11600.0)
        ]
    );
    // The contact layer gives its ratio before any ANTENNAMODEL: OXIDE1, with a note.
    let mcon = rules(&lef, "mcon");
    assert_eq!(mcon.antenna[0].oxide, 1);
    assert!(mcon.antenna[0].diff_area_ratio.is_some());
}

fn synth(name: &str) -> (Lef, Vec<Diagnostic>) {
    let path = std::path::Path::new(crate::manifest_dir())
        .join("../sc-io/testdata/lef/synth")
        .join(format!("{name}.lef"));
    tech(&path)
}

/// The first synthetic technology (database unit 2000, `LEF58_CORNERSPACING`).
fn synth_corner() -> (Lef, Vec<Diagnostic>) {
    synth("corner_2000")
}

/// The second synthetic technology (database unit 1000, no `LEF58` properties).
fn synth_stack() -> (Lef, Vec<Diagnostic>) {
    synth("stack_1000")
}

#[test]
fn synth_tech_lefs_lose_no_rule() {
    // Only statements that carry no rule of the reference checker are noted: the global
    // settings, the property declaration, the pin shape kind
    // and the obsolete via keyword.
    let (_, diags) = synth_corner();
    assert!(
        diags.iter().all(|d| d.severity() != Severity::Error),
        "{diags:?}"
    );
    assert_eq!(
        folded(&diags),
        [
            "LEF0003 PIN: SHAPE",
            "LEF0003 top: CLEARANCEMEASURE",
            "LEF0003 top: PROPERTYDEFINITIONS",
            "LEF0003 top: USEMINSPACING",
        ],
        "{diags:#?}"
    );
    let (_, diags) = synth_stack();
    assert!(
        diags.iter().all(|d| d.severity() != Severity::Error),
        "{diags:?}"
    );
    assert_eq!(
        folded(&diags),
        [
            "LEF0003 VIA: TOPOFSTACKONLY",
            "LEF0003 top: CLEARANCEMEASURE",
            "LEF0003 top: NAMESCASESENSITIVE",
            "LEF0003 top: USEMINSPACING",
        ],
        "{diags:#?}"
    );
}

#[test]
fn synth_second_technology_reads_obsolete_via_keyword() {
    let (lef, diags) = synth_stack();
    // Six vias carry the keyword, which stands alone without a `;`: each keeps its three layers.
    let note = diags
        .iter()
        .find(|d| d.payload["construct"] == "TOPOFSTACKONLY")
        .unwrap();
    assert_eq!(note.payload["count"], 6);
    assert!(note.message.contains("(6 times)"), "{}", note.message);
    let stack = lef.vias.iter().find(|v| v.name == "VIA23_stack_N").unwrap();
    assert!(stack.default);
    let layers: Vec<&str> = stack.layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(layers, ["metal2", "via2", "metal3"]);
    let rects: Vec<_> = stack.layers[0].rects.iter().map(|r| r.rect).collect();
    assert_eq!(rects, [[-0.05, -0.09, 0.05, 0.43]]);
}

#[test]
fn synth_first_technology_rules_are_read() {
    let (lef, _) = synth_corner();
    // Metal2: two end-of-line spacings, the second with a parallel edge.
    let m2 = rules(&lef, "Metal2");
    let eols: Vec<_> = m2
        .spacing
        .iter()
        .filter_map(|s| match &s.rule {
            SpacingRule::EndOfLine {
                width,
                within,
                parallel,
            } => Some((s.min, *width, *within, parallel.as_ref())),
            _ => None,
        })
        .collect();
    let [(s1, w1, d1, p1), (s2, _, _, p2)] = &eols[..] else {
        panic!("{eols:?}")
    };
    assert_eq!((*s1, *w1, *d1), (0.08, 0.08, 0.025));
    assert!(p1.is_none());
    let pe = p2.unwrap();
    assert_eq!((*s2, pe.space, pe.within), (0.10, 0.10, 0.025));
    // LEF58_CORNERSPACING "CORNERSPACING CONVEXCORNER EXCEPTEOL 0.08 WIDTH 0.00 SPACING 0.10 ..."
    let [cs] = &m2.corner_spacing[..] else {
        panic!()
    };
    let CornerKind::Convex {
        only: None,
        except_eol: Some(x),
        ..
    } = &cs.corner
    else {
        panic!("{:?}", cs.corner)
    };
    assert_eq!(
        (x.eol_width, x.jog_length, x.edge_length, x.include_l_shape),
        (0.08, None, None, false)
    );
    let rows: Vec<_> = cs.rows.iter().map(|r| (r.width, r.spacing)).collect();
    assert_eq!(rows, [(0.0, 0.10), (0.20, 0.20), (0.50, 0.30)]);
    // Via2: SPACING 0.155 ADJACENTCUTS 3 WITHIN 0.200.
    let v2 = rules(&lef, "Via2");
    assert!(v2.spacing.iter().any(|s| s.min == 0.155
        && matches!(
            s.rule,
            SpacingRule::Cut {
                kind: CutSpacing::AdjacentCuts { cuts: 3, within, except_same_pg: false },
                ..
            } if within == 0.2
        )));
    // The generated via rules keep the enclosure of each metal layer and the cut spacing.
    let vr = lef.via_rules.iter().find(|r| r.name == "M3_M2").unwrap();
    assert!(vr.generate && vr.default);
    let layers: Vec<_> = vr
        .layers
        .iter()
        .map(|l| (l.name.as_str(), l.enclosure, l.spacing))
        .collect();
    assert_eq!(
        layers,
        [
            ("Metal2", Some((0.005, 0.03)), None),
            ("Via2", None, Some((0.11, 0.11))),
            ("Metal3", Some((0.005, 0.03)), None),
        ]
    );
}

#[test]
fn sky130_layer_thickness_is_read() {
    let (lef, _) = sky130();
    let t = |l: &str| rules(&lef, l).thickness_um;
    assert_eq!(t("li1"), Some(0.1));
    assert_eq!(t("met1"), Some(0.35));
    assert_eq!(t("met3"), Some(0.8));
    assert_eq!(t("met5"), Some(1.2));
    // A layer without the statement has none.
    assert_eq!(t("mcon"), None);
}

#[test]
fn sky130_cell_lef_pin_antenna_is_read_as_published() {
    let path = craft_testdata::sky130_hd()
        .join("cells")
        .join("sky130_fd_sc_hd__a2111o_1.lef");
    let (lef, diags) = tech(&path);
    // The gate area comes without `ANTENNAMODEL`: `OXIDE1`, one folded note; the other notes
    // are not about antennas.
    let antenna: Vec<String> = folded(&diags)
        .into_iter()
        .filter(|d| d.contains("ANTENNA"))
        .collect();
    assert_eq!(antenna, ["LEF0012 PIN: ANTENNAGATEAREA"], "{diags:#?}");
    let pins = &lef.macros[0].pins;
    let a1 = pins.iter().find(|p| p.name == "A1").unwrap();
    let [m] = &a1.antenna.models[..] else {
        panic!("{:?}", a1.antenna)
    };
    assert_eq!(m.oxide, 1);
    assert_eq!(m.gate_area.len(), 1);
    assert_eq!(m.gate_area[0].layer, None);
    assert_eq!(m.gate_area[0].area_um2, 0.2475);
    let x = pins.iter().find(|p| p.name == "X").unwrap();
    assert_eq!(x.antenna.diff_area.len(), 1);
    assert_eq!(x.antenna.diff_area[0].area_um2, 0.5045);
}
