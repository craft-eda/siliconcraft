//! `route.extract`, `io.read_spef` and `timing.write_spef` with stored networks, on the 20-cell
//! sky130 DEF routed by `route.detailed` (needs `SC_SKY130_HD`).

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a and b are the two files"
)]

use std::collections::BTreeMap;
use std::path::Path;

use sc_api::knob::Knobs as _;
use sc_kernel::Ctx;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

const RULES: &str = "../sc-rcx-rules/data/sky130hd-rcx_patterns.rules";

fn path(rel: &str) -> String {
    Path::new(crate::manifest_dir())
        .join(rel)
        .display()
        .to_string()
}

/// The placed design with constraints (a virtual clock), not routed.
fn placed(dir: &Path) -> Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    for d in sc_route::RouteEstimateKnobs::defs()
        .into_iter()
        .chain(sc_route::RouteGlobalKnobs::defs())
        .chain(sc_route::RouteMazeKnobs::defs())
        .chain(sc_route::RoutePinAccessKnobs::defs())
        .chain(sc_route::RouteDetailedKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx.env.knobs.insert(
        "run.effort".to_owned(),
        sc_api::knob::KnobValue::Str("normal".to_owned()),
    );
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": path("../sc-io/testdata/def/sky130_flat.def")}),
    )
    .unwrap();
    let sdc = dir.join("top.sdc");
    std::fs::write(&sdc, "create_clock -name vclk -period 10\n").unwrap();
    run(&reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn routed(dir: &Path) -> Ctx {
    let reg = standard();
    let mut ctx = placed(dir);
    run(
        &reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    run(&reg, "route.detailed", &mut ctx, json!({})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn extract(ctx: &mut Ctx) -> serde_json::Value {
    let out = run(
        &standard(),
        "route.extract",
        ctx,
        json!({"rules": path(RULES)}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    out
}

fn write(ctx: &mut Ctx, file: &Path) -> serde_json::Value {
    let out = run(
        &standard(),
        "timing.write_spef",
        ctx,
        json!({"path": file.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    out
}

/// What a SPEF file says per net: the sorted capacitors and resistors, by node text.
fn shape(file: &Path) -> BTreeMap<String, (Vec<String>, Vec<String>)> {
    let (s, _) = sc_spef::read(&std::fs::read(file).unwrap(), "f").unwrap();
    s.nets
        .iter()
        .map(|n| {
            let key = |x: &sc_spef::SpefNode| format!("{x:?}");
            let mut caps: Vec<String> = n
                .caps
                .iter()
                .map(|c| format!("{} {:e}", key(&c.a), c.ff))
                .collect();
            caps.sort();
            let mut res: Vec<String> = n
                .res
                .iter()
                .map(|(a, b, r)| {
                    let (a, b) = (key(a), key(b));
                    let (a, b) = if a <= b { (a, b) } else { (b, a) };
                    format!("{a} {b} {r:e}")
                })
                .collect();
            res.sort();
            (format!("{}{:?}", n.name, n.bit), (caps, res))
        })
        .collect()
}

/// The command stores a network for the routed nets, for the first RC corner, and a second
/// run replaces them with the same values; the errors have their codes.
#[test]
fn route_extract_stores_networks() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    let before = ctx.db.snapshot().epoch;
    let out = extract(&mut ctx);
    assert_eq!(out["rc_corner"], "tt", "{out}");
    let nets = out["nets"].as_u64().unwrap();
    assert!(nets > 10, "{out}");
    assert!(out["resistors"].as_u64().unwrap() > 0, "{out}");
    assert!(out["ground_ff"].as_f64().unwrap() > 0.0, "{out}");
    let snap = ctx.db.snapshot();
    assert_ne!(snap.epoch, before);
    let stored = snap.design.parasitics.iter().find(|p| p.rc_corner == "tt");
    assert_eq!(stored.map(|p| p.len() as u64), Some(nets));
    // The nodes of a network keep their pins; the capacitance is what the output sums.
    let sum: f64 = stored.unwrap().iter().flat_map(|(_, n)| n.gnd.iter()).sum();
    assert!((sum - out["ground_ff"].as_f64().unwrap()).abs() < 1e-9);
    let again = extract(&mut ctx);
    assert_eq!(again, out);

    let reg = standard();
    let e = run(
        &reg,
        "route.extract",
        &mut ctx,
        json!({"rules": "no/such/file"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    let e = run(
        &reg,
        "route.extract",
        &mut ctx,
        json!({"rules": path(RULES), "rc_corner": "nope"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0221", "{e:?}");
}

/// `timing.write_spef` writes the stored network of a net, not the Steiner tree: the file
/// differs from the one written before the extraction, in exactly the nets that have one, and
/// the capacitors of a net are the capacitances to ground of its network.
#[test]
fn write_spef_prefers_stored_networks() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    let plain = dir.path().join("plain.spef");
    write(&mut ctx, &plain);
    let out = extract(&mut ctx);
    let stored = dir.path().join("stored.spef");
    let written = write(&mut ctx, &stored);
    let (a, b) = (shape(&plain), shape(&stored));
    assert_ne!(a, b);
    assert!(written["nets"].as_u64().unwrap() >= out["nets"].as_u64().unwrap());
    // A net's capacitors are the capacitances to ground of its network.
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let p = d.parasitics.iter().find(|p| p.rc_corner == "tt").unwrap();
    let (net, rc) = p.iter().find(|(_, n)| n.nodes.len() > 2).unwrap();
    let name = d.names.get(d.nets.name.get(net.raw()).raw()).to_string();
    let (caps, res) = b.get(&format!("{name}{:?}", d.nets.bit_of(net))).unwrap();
    assert_eq!(caps.len(), rc.gnd.len());
    assert_eq!(res.len(), rc.res.len());
    let (s, _) = sc_spef::read(&std::fs::read(&stored).unwrap(), "f").unwrap();
    let n = s
        .nets
        .iter()
        .find(|n| n.name == name && n.bit == d.nets.bit_of(net))
        .unwrap();
    let total: f64 = n.caps.iter().map(|c| c.ff).sum();
    let want: f64 = rc.gnd.iter().sum();
    assert!(
        (total - want).abs() < 1e-9 * want.max(1.0),
        "{total} {want}"
    );
}

/// A SPEF file written from stored networks is read into a design that has none, and writing
/// that design gives the same networks.
#[test]
fn read_spef_then_write_spef_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = routed(dir.path());
    extract(&mut ctx);
    let first = dir.path().join("first.spef");
    write(&mut ctx, &first);

    let other = tempfile::tempdir().unwrap();
    let mut fresh = placed(other.path());
    let out = run(
        &standard(),
        "io.read_spef",
        &mut fresh,
        json!({"file": first.display().to_string()}),
    )
    .unwrap();
    let diags = fresh.env.events.take_sorted();
    assert_eq!(out["rc_corner"], "tt", "{out}");
    assert_eq!(out["skipped"], 0, "{out} {diags:?}");
    assert!(out["stored"].as_u64().unwrap() > 10, "{out}");
    let second = other.path().join("second.spef");
    write(&mut fresh, &second);
    let (a, b) = (shape(&first), shape(&second));
    // Every net the first file has from a stored network is in the second the same.
    let stored = ctx
        .db
        .snapshot()
        .design
        .parasitics
        .iter()
        .find(|p| p.rc_corner == "tt")
        .map(|p| p.len())
        .unwrap();
    let same = a.iter().filter(|(k, v)| b.get(*k) == Some(*v)).count();
    assert!(same >= stored, "{same} of {stored} nets are the same");
}

/// A net, pin or port that the design does not have is left out with a warning of its own,
/// and the rest is stored.
#[test]
fn read_spef_leaves_out_what_does_not_fit() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = placed(dir.path());
    let f = dir.path().join("x.spef");
    let head = "*SPEF \"IEEE 1481-1998\"\n*DESIGN \"top\"\n*DATE \"x\"\n*VENDOR \"x\"\n*PROGRAM \"x\"\n*VERSION \"1\"\n*DESIGN_FLOW \"NAME_SCOPE LOCAL\"\n*DIVIDER /\n*DELIMITER :\n*BUS_DELIMITER [ ]\n*T_UNIT 1 NS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n*L_UNIT 1 HENRY\n\n";
    std::fs::write(
        &f,
        format!("{head}*D_NET ghost 1\n*CAP\n1 ghost:1 1\n*END\n"),
    )
    .unwrap();
    let out = run(
        &standard(),
        "io.read_spef",
        &mut ctx,
        json!({"file": f.display().to_string()}),
    )
    .unwrap();
    assert_eq!(
        (
            out["nets"].as_u64(),
            out["stored"].as_u64(),
            out["skipped"].as_u64()
        ),
        (Some(1), Some(0), Some(1)),
        "{out}"
    );
    let diags = ctx.env.events.take_sorted();
    let text = format!("{diags:?}");
    assert!(text.contains("APP1429") && text.contains("ghost"), "{text}");
}
