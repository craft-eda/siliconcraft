//! `route.check` on the routed sky130 DEF that the reference tool routed clean, as it is and
//! with an added short.

#![allow(clippy::unwrap_used, reason = "test code")]

use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

const ROUTED: &str = include_str!("../../../../bench/reference/routed-def/routed.def");

fn loaded(text: &str, dir: &std::path::Path) -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let def = dir.join("design.def");
    std::fs::write(&def, text).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

#[test]
fn a_clean_design_has_no_violations_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(ROUTED, dir.path());
    let epoch = ctx.db.snapshot().epoch;
    let out = run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "clean", "scope": "routed"}),
    )
    .unwrap();
    assert_eq!(out["violations"], 0, "{out}");
    assert_eq!(out["rules"], json!([]));
    assert!(out["shapes"].as_u64().unwrap() > 1000, "{out}");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    let (diags, _) = ctx.env.events.take_sorted();
    assert!(
        diags.iter().all(|d| d.2.code().as_str() == "DRC0101"),
        "{diags:?}"
    );
}

#[test]
fn the_anatomy_file_names_the_cell_under_each_violation() {
    let dir = tempfile::tempdir().unwrap();
    // The short of the next test moved right, over `x1` (an `xor2_1` at (3.68, 21.76) um,
    // 3.22 um wide), where the first one lies over no cell.
    let shorted = ROUTED.replacen(
        "NEW met1 ( 3910 17510 ) M1M2_PR ;",
        "NEW met1 ( 3910 17510 ) M1M2_PR\n      NEW met3 ( 4000 22100 ) ( 4500 * ) ;",
        1,
    );
    let mut ctx = loaded(&shorted, dir.path());
    let (viol, anat, inst) = (
        dir.path().join("v.tsv"),
        dir.path().join("a.tsv"),
        dir.path().join("i.tsv"),
    );
    run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "report", "scope": "routed",
               "violations_out": viol.display().to_string(),
               "anatomy_out": anat.display().to_string(),
               "instances_out": inst.display().to_string()}),
    )
    .unwrap();
    let v = std::fs::read_to_string(&viol).unwrap();
    let a = std::fs::read_to_string(&anat).unwrap();
    assert_eq!(a.lines().next().unwrap(), "pin_gap\tsupply\tcell");
    // One line per violation, in the same order.
    assert_eq!(a.lines().count(), v.lines().count());
    assert_eq!(
        v.lines().count(),
        3,
        "header and two pieces of the short: {v}"
    );
    // The short is on met3, where the cells have no pin shape: no gap, however near an li1 pin
    // lies in plan view. It involves no supply and lies over the `xor2_1`.
    let f: Vec<&str> = a.lines().nth(1).unwrap().split('\t').collect();
    assert_eq!(f, ["", "0", "sky130_fd_sc_hd__xor2_1"]);
    // The instance file has the box of that cell: 3.22 by 2.72 um at (3.68, 21.76).
    let i = std::fs::read_to_string(&inst).unwrap();
    assert!(
        i.lines()
            .any(|l| l == "sky130_fd_sc_hd__xor2_1\t3680\t21760\t6900\t24480"),
        "{i}"
    );
}

/// The gap to a pin shape is measured on the layer of the violation, to the shapes of the
/// routing layers a cut joins, and not to a shape of another layer: a violation on the shape
/// has gap 0, one 0.25 um beside it has 250 DBU (and none when only 0.2 um is looked for), one
/// on another routing layer has none, and one on the cut layer above it has 0.
#[test]
fn the_pin_gap_follows_the_layer_and_the_distance() {
    use craft_core::geom::{Point, Rect};
    use craft_db::library::LayerKind;
    use sc_drc::anatomy::{Locator, cell_boxes, signal_pin_shapes};
    use sc_drc::{Owner, Rule, Violation};
    let dir = tempfile::tempdir().unwrap();
    let ctx = loaded(ROUTED, dir.path());
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let pins = sc_floorplan::pdn::supply::supply_pins(d).unwrap();
    let nets: Vec<u32> = pins.iter().map(|s| s.net.raw()).collect();
    let supply = |_: u32, pin: &str| {
        pins.iter()
            .find(|s| s.pins.iter().any(|p| p == pin))
            .map(|s| s.net.raw())
    };
    let shapes = signal_pin_shapes(d, libs, &supply, &nets).unwrap();
    let pin = *shapes.first().expect("a cell pin shape");
    let kinds: Vec<_> = libs.layers().iter().map(|l| l.kind).collect();
    let top = kinds
        .iter()
        .rposition(|k| *k == LayerKind::Routing)
        .unwrap();
    assert_ne!(usize::from(pin.layer), top);
    let cut = usize::from(pin.layer) + 1;
    assert_eq!(
        kinds[cut],
        LayerKind::Cut,
        "the layer above a pin layer is a cut"
    );
    let boxes = cell_boxes(d, libs);
    let at = |layer: u16, rect: Rect| Violation {
        layer,
        rect,
        rule: Rule::Short,
        owners: [Some(Owner::Net(0)), None],
        measure: None,
    };
    let w = pin.rect.hi.x - pin.rect.lo.x;
    let beside = Rect {
        lo: Point {
            x: pin.rect.hi.x + 250,
            y: pin.rect.lo.y,
        },
        hi: Point {
            x: pin.rect.hi.x + 250 + w,
            y: pin.rect.hi.y,
        },
    };
    let dbu = libs.dbu_per_micron();
    let wide = Locator::new(libs, dbu, &shapes, &boxes, 500).unwrap();
    let narrow = Locator::new(libs, dbu, &shapes, &boxes, 200).unwrap();
    // Another pin shape may lie nearer to `beside` than 250: take the measured value as the
    // answer of the nearest, and require that it is at most 250 and that the narrow locator
    // finds none exactly when it is above 200.
    let touching = at(pin.layer, pin.rect);
    assert_eq!(wide.locate(&touching).gap, Some(0));
    let gap = wide.locate(&at(pin.layer, beside)).gap.unwrap();
    assert!(gap <= 250, "{gap}");
    assert_eq!(
        narrow.locate(&at(pin.layer, beside)).gap.is_some(),
        gap <= 200
    );
    // Another routing layer: the pin shape under it does not count.
    assert_eq!(
        wide.locate(&at(u16::try_from(top).unwrap(), pin.rect)).gap,
        None
    );
    // The routing layer above that cut reaches the pin through it: the pin counts (a wire on
    // `met1` over an `li1` pin); two layers up it does not.
    assert_eq!(kinds[cut + 1], LayerKind::Routing);
    assert_eq!(
        wide.locate(&at(u16::try_from(cut + 1).unwrap(), pin.rect))
            .gap,
        Some(0)
    );
    assert_eq!(
        wide.locate(&at(u16::try_from(cut + 3).unwrap(), pin.rect))
            .gap,
        None
    );
    // The cut above the pin layer joins it: the pin counts.
    assert_eq!(
        wide.locate(&at(u16::try_from(cut).unwrap(), pin.rect)).gap,
        Some(0)
    );
}

#[test]
fn a_short_is_reported_with_its_code_layer_and_rectangle() {
    let dir = tempfile::tempdir().unwrap();
    let shorted = ROUTED.replacen(
        "NEW met1 ( 3910 17510 ) M1M2_PR ;",
        "NEW met1 ( 3910 17510 ) M1M2_PR\n      NEW met3 ( 3000 22100 ) ( 3500 * ) ;",
        1,
    );
    let mut ctx = loaded(&shorted, dir.path());
    let file = dir.path().join("violations.tsv");
    let out = run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "report", "scope": "routed", "violations_out": file.display().to_string()}),
    )
    .unwrap();
    assert_eq!(out["violations"], 1, "{out}");
    assert_eq!(out["rules"][0]["code"], "DRC0001");
    assert_eq!(out["rules"][0]["layers"]["met3"], 1);
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        text.lines().nth(1).unwrap(),
        "DRC0001\tshort\tmet3\t2850\t21950\t3650\t22250\ta b"
    );
    let (diags, metrics) = ctx.env.events.take_sorted();
    let note = diags
        .iter()
        .find(|d| d.2.code().as_str() == "DRC0090")
        .unwrap();
    assert!(note.2.message.contains("1 short"), "{}", note.2.message);
    assert!(metrics.iter().any(|m| m.name == "route.check.short"));
    // With `clean`, the rule kind is an error with the rectangle.
    run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "clean", "scope": "routed"}),
    )
    .unwrap();
    let (diags, _) = ctx.env.events.take_sorted();
    let err = diags
        .iter()
        .find(|d| d.2.code().as_str() == "DRC0001")
        .unwrap();
    assert!(
        err.2.message.contains("met3 (2850, 21950) (3650, 22250)"),
        "{}",
        err.2.message
    );
}

#[test]
fn the_read_names_the_supply_pins_the_file_leaves_unconnected() {
    let dir = tempfile::tempdir().unwrap();
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let def = dir.path().join("design.def");
    std::fs::write(&def, ROUTED).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let (diags, _) = ctx.env.events.take_sorted();
    let notes: Vec<_> = diags
        .iter()
        .filter(|d| d.2.code().as_str() == "APP1444")
        .collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert!(
        notes[0].2.message.starts_with("66 supply pins")
            && notes[0].2.message.ends_with("VNB, VPB"),
        "{}",
        notes[0].2.message
    );
}

#[test]
fn rails_do_not_short_against_their_own_power_pins() {
    // The special nets of the file connect the supply pins of the cells with `( * pin )`, so
    // the rails of the file and the pins of the cells are one net.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = loaded(ROUTED, dir.path());
    let out = run(
        &standard(),
        "route.check",
        &mut ctx,
        json!({"require": "report", "scope": "all"}),
    )
    .unwrap();
    let shorts = out["rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["code"] == "DRC0001")
        .count();
    assert_eq!(shorts, 0, "{out}");
    let supplies = sc_floorplan::pdn::supply::supply_pins(&ctx.db.snapshot().design).unwrap();
    let pins: Vec<_> = supplies.iter().map(|s| s.pins.clone()).collect();
    assert_eq!(pins, [vec!["VPWR".to_owned()], vec!["VGND".to_owned()]]);
}
