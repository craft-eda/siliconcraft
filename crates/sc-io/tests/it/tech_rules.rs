//! The technology LEF files of the kits, read as published: every routing rule that the
//! reference checker enforces is read, and only rules it does not enforce are dropped with a
//! note (`LEF0003`). Needs `SC_ASAP7` and `SC_SKY130_HD`, which `nix develop` sets.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test code, values of a published file"
)]

use sc_api::diag::{Diagnostic, Severity};
use sc_db::library::{
    ConvexOnly, CornerKind, CutEnclosureKind, EnclosureSide, LayerRules, SpacingTable,
};
use sc_io::lef::{Lef, read};

fn tech(path: &std::path::Path) -> (Lef, Vec<Diagnostic>) {
    let bytes = std::fs::read(path).unwrap();
    read(&bytes, &path.display().to_string()).unwrap()
}

fn asap7() -> (Lef, Vec<Diagnostic>) {
    tech(&sc_io::testdata::asap7().join("asap7_tech_1x_201209.lef"))
}

fn sky130() -> (Lef, Vec<Diagnostic>) {
    tech(&sc_io::testdata::sky130_hd().join("sky130_fd_sc_hd__nom.tlef"))
}

fn rules<'a>(lef: &'a Lef, layer: &str) -> &'a LayerRules<f64, String> {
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
            "LEF0003 LAYER: THICKNESS",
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
    let Some(sc_db::library::AntennaRatio::Pwl(p)) = &a.diff_side_area_ratio else {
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
