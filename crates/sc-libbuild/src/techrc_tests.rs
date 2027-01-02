use super::*;
use crate::physical::tests::{TECH, lef};

/// The layers of `TECH` with the RC of `li1` and `met2` removed, like the ASAP7 LEF.
fn bare() -> Vec<Layer> {
    let mut ctx = Ctx::new();
    let (_, _, mut layers, _) =
        crate::physical::tech_with(&lef(TECH), "t.tlef", &TechRc::default(), &mut ctx).unwrap();
    for l in &mut layers {
        if l.name == "met2" || l.name == "li1" {
            l.r_kohm_per_um = None;
            l.c_ff_per_um = None;
        }
    }
    layers
}

fn rc(layer: &str, r: f64, c: f64) -> LayerRc {
    LayerRc {
        layer: layer.to_owned(),
        resistance_kohm_per_um: r,
        capacitance_ff_per_um: c,
    }
}

fn wires(layers: Vec<LayerRc>) -> TechRc {
    TechRc {
        layers,
        vias: vec![],
        rcx: None,
        model: None,
    }
}

fn one(rc: &TechRc, layers: &mut [Layer]) -> Vec<craft_api::diag::Diagnostic> {
    let mut ctx = Ctx::new();
    if rc.check(&mut ctx) {
        rc.apply(layers, &mut ctx);
    }
    ctx.finish()
}

#[test]
fn a_layer_without_lef_rc_takes_the_parameter_silently() {
    let mut layers = bare();
    let d = one(&wires(vec![rc("met2", 0.03, 0.17)]), &mut layers);
    assert!(d.is_empty(), "{d:?}");
    let m = layers.iter().find(|l| l.name == "met2").unwrap();
    assert_eq!((m.r_kohm_per_um, m.c_ff_per_um), (Some(0.03), Some(0.17)));
}

#[test]
fn both_sources_note_both_values_and_the_parameter_wins() {
    let mut layers = bare();
    let lef_r = layers
        .iter()
        .find(|l| l.name == "met1")
        .unwrap()
        .r_kohm_per_um
        .unwrap();
    let d = one(&wires(vec![rc("met1", 0.5, 0.25)]), &mut layers);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "LB0076");
    assert_eq!(d[0].severity(), craft_api::diag::Severity::Note);
    let m = &d[0].message;
    assert!(
        m.contains("`met1`") && m.contains("0.5 kOhm/um, 0.25 fF/um"),
        "{m}"
    );
    assert!(m.contains(&format!("{lef_r} kOhm/um")), "{m}");
    let l = layers.iter().find(|l| l.name == "met1").unwrap();
    assert_eq!((l.r_kohm_per_um, l.c_ff_per_um), (Some(0.5), Some(0.25)));
}

#[test]
fn a_layer_the_lef_lacks_is_lb0075() {
    let mut layers = bare();
    let via = TechRc {
        layers: vec![],
        vias: vec![ViaRc {
            layer: "met1".into(),
            resistance_kohm: 0.01,
        }],
        rcx: None,
        model: None,
    };
    for (p, name) in [
        (wires(vec![rc("met9", 1.0, 1.0)]), "met9"),
        // A cut layer is not a routing layer.
        (wires(vec![rc("mcon", 1.0, 1.0)]), "mcon"),
        (via, "met1"),
    ] {
        let d = one(&p, &mut layers);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].code().as_str(), "LB0075");
        assert!(
            d[0].message.contains(&format!("`{name}`")),
            "{}",
            d[0].message
        );
    }
}

#[test]
fn bad_values_and_repeats_are_lb0077_and_lb0078() {
    let mut layers = bare();
    let d = one(&wires(vec![rc("met2", -1.0, 0.1)]), &mut layers);
    assert_eq!(d[0].code().as_str(), "LB0077");
    assert!(d[0].message.contains("resistance of layer `met2`") && d[0].message.contains("-1"));
    let d = one(&wires(vec![rc("met2", 1.0, f64::NAN)]), &mut layers);
    assert_eq!(d[0].code().as_str(), "LB0077");
    assert!(d[0].message.contains("capacitance"), "{}", d[0].message);
    let d = one(
        &wires(vec![rc("met2", 1.0, 1.0), rc("met2", 2.0, 2.0)]),
        &mut layers,
    );
    assert_eq!(d[0].code().as_str(), "LB0078");
    assert!(d[0].message.contains("`met2`") && d[0].message.contains("wire"));
}

#[test]
fn via_resistance_is_stored_and_a_lef_value_is_noted() {
    let mut layers = bare();
    let p = TechRc {
        layers: vec![],
        vias: vec![ViaRc {
            layer: "mcon".into(),
            resistance_kohm: 0.02,
        }],
        rcx: None,
        model: None,
    };
    let d = one(&p, &mut layers);
    assert_eq!(d[0].code().as_str(), "LB0076");
    assert!(
        d[0].message.contains("0.02 kOhm") && d[0].message.contains("0.152"),
        "{}",
        d[0].message
    );
    assert_eq!(
        layers.iter().find(|l| l.name == "mcon").unwrap().via_r_kohm,
        Some(0.02)
    );
}

#[test]
fn a_covered_layer_has_no_lb0011() {
    let src = TECH.replace(
        "  RESISTANCE RPERSQ 0.125 ;\n  CAPACITANCE CPERSQDIST 25.7784E-6 ;\n  EDGECAPACITANCE 40.567E-6 ;\nEND met2",
        "END met2",
    );
    let mut ctx = Ctx::new();
    crate::physical::tech_with(&lef(&src), "t.tlef", &TechRc::default(), &mut ctx).unwrap();
    let d = ctx.finish();
    assert!(d.iter().any(|d| d.code().as_str() == "LB0011"), "{d:?}");
    let covered = wires(vec![rc("met2", 1.0, 1.0)]);
    let mut ctx = Ctx::new();
    crate::physical::tech_with(&lef(&src), "t.tlef", &covered, &mut ctx).unwrap();
    assert!(ctx.finish().iter().all(|d| d.code().as_str() != "LB0011"));
}

#[test]
fn the_hash_bytes_follow_the_values_and_not_the_order() {
    assert_eq!(TechRc::default().canonical_bytes(), Vec::<u8>::new());
    let base = wires(vec![rc("m1", 1.0, 2.0), rc("m2", 3.0, 4.0)]);
    let swapped = wires(vec![rc("m2", 3.0, 4.0), rc("m1", 1.0, 2.0)]);
    assert_eq!(base.canonical_bytes(), swapped.canonical_bytes());
    // A negative zero is a zero.
    let zero = wires(vec![rc("m1", 0.0, 2.0)]);
    let nz = wires(vec![rc("m1", -0.0, 2.0)]);
    assert_eq!(zero.canonical_bytes(), nz.canonical_bytes());
    let other = wires(vec![rc("m1", 1.0, 2.0), rc("m2", 3.0, 4.5)]);
    assert_ne!(base.canonical_bytes(), other.canonical_bytes());
    let with_via = TechRc {
        layers: base.layers.clone(),
        vias: vec![ViaRc {
            layer: "v1".into(),
            resistance_kohm: 0.1,
        }],
        rcx: None,
        model: None,
    };
    assert_ne!(base.canonical_bytes(), with_via.canonical_bytes());
}
