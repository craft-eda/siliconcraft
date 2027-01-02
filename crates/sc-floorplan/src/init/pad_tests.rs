#![allow(clippy::unwrap_used, reason = "test code")]
//! The explicit die and core of `init` and its pad instances.

use craft_core::geom::{Orient, Point, Rect};
use craft_db::library::MasterClass;
use craft_db::{Db, MasterRef, PlaceStatus};

use super::tests::{code, design, design_with, master, p, params, plan, unit};
use super::{InitParams, IoPins};

/// A 10 by 10 DBU site, 1000 DBU per micron: 0.04 um is 40 DBU.
fn explicit() -> InitParams {
    InitParams {
        utilisation: None,
        aspect_ratio: None,
        core_margin_um: None,
        die_um: Some([0.2, 0.2]),
        core_um: Some([0.04, 0.04, 0.14, 0.15]),
        io_pins: IoPins::None,
        ..params()
    }
}

#[test]
fn explicit_die_and_core_hand_values() {
    // Four cells of 1600 square DBU in all; the core is 100 by 110 DBU: 10 sites by 11 rows.
    let db = design(unit(), "c4", 4, 3);
    let plan = plan(&db, &explicit()).unwrap();
    assert_eq!(
        plan.die,
        Rect {
            lo: p(0, 0),
            hi: p(200, 200)
        }
    );
    assert_eq!(
        plan.core,
        Rect {
            lo: p(40, 40),
            hi: p(140, 150)
        }
    );
    assert_eq!(plan.rows.len(), 11);
    assert_eq!(plan.rows[0].origin, p(40, 40));
    assert_eq!(plan.rows[10].origin, p(40, 140));
    assert_eq!(plan.rows[0].count, 10);
    assert_eq!(plan.rows[0].orient, Orient::N);
    assert_eq!(plan.rows[1].orient, Orient::FS);
    assert!(plan.io.is_empty(), "pins = none places no pin");
    assert_eq!(plan.cell_area_dbu2, 1600);
}

#[test]
fn the_core_may_fill_the_die() {
    let db = design(unit(), "c4", 4, 0);
    let p = InitParams {
        core_um: Some([0.0, 0.0, 0.2, 0.2]),
        ..explicit()
    };
    let plan = plan(&db, &p).unwrap();
    assert_eq!(plan.core, plan.die);
}

#[test]
fn explicit_with_area_values_is_flp0069() {
    let db = design(unit(), "c4", 4, 0);
    for (name, p) in [
        (
            "utilisation",
            InitParams {
                utilisation: Some(0.5),
                ..explicit()
            },
        ),
        (
            "aspect_ratio",
            InitParams {
                aspect_ratio: Some(1.0),
                ..explicit()
            },
        ),
        (
            "core_margin_um",
            InitParams {
                core_margin_um: Some(0.0),
                ..explicit()
            },
        ),
    ] {
        let (c, m) = code(plan(&db, &p));
        assert_eq!(c, "FLP0069", "{name}");
        assert_eq!(
            m,
            format!(
                "die_um and core_um give the die and the core, and {name} would size the core from the cell area; give one way or the other"
            )
        );
    }
}

#[test]
fn die_without_core_and_core_without_die_is_flp0070() {
    let db = design(unit(), "c4", 4, 0);
    let only_die = InitParams {
        core_um: None,
        ..explicit()
    };
    let (c, m) = code(plan(&db, &only_die));
    assert_eq!(c, "FLP0070");
    assert!(m.starts_with("die_um is given without core_um"), "{m}");
    let only_core = InitParams {
        die_um: None,
        ..explicit()
    };
    let (c, m) = code(plan(&db, &only_core));
    assert_eq!(c, "FLP0070");
    assert!(m.starts_with("core_um is given without die_um"), "{m}");
}

#[test]
fn a_missing_area_value_without_die_is_flp0071_and_names_it() {
    let db = design(unit(), "c4", 4, 0);
    let p = InitParams {
        aspect_ratio: None,
        core_margin_um: None,
        ..params()
    };
    let (c, m) = code(plan(&db, &p));
    assert_eq!(c, "FLP0071");
    assert!(
        m.starts_with("no size for the die: aspect_ratio, core_margin_um not given"),
        "{m}"
    );
}

#[test]
fn bad_die_and_core_values_are_flp0072() {
    let db = design(unit(), "c4", 4, 0);
    let cases = [
        (
            InitParams {
                die_um: Some([f64::NAN, 0.2]),
                ..explicit()
            },
            "die_um[0]",
        ),
        (
            InitParams {
                die_um: Some([0.2, 0.0005]),
                ..explicit()
            },
            "die_um[1]",
        ),
        (
            InitParams {
                die_um: Some([0.0, 0.2]),
                ..explicit()
            },
            "both sides must be above 0",
        ),
        (
            InitParams {
                core_um: Some([-0.01, 0.04, 0.14, 0.15]),
                ..explicit()
            },
            "0 <= x0 < x1",
        ),
        (
            InitParams {
                core_um: Some([0.14, 0.04, 0.04, 0.15]),
                ..explicit()
            },
            "0 <= x0 < x1",
        ),
        (
            InitParams {
                core_um: Some([0.04, 0.15, 0.14, 0.04]),
                ..explicit()
            },
            "0 <= y0 < y1",
        ),
    ];
    for (p, want) in cases {
        let (c, m) = code(plan(&db, &p));
        assert_eq!(c, "FLP0072", "{m}");
        assert!(m.contains(want), "{want}: {m}");
    }
}

#[test]
fn a_core_outside_the_die_is_flp0073() {
    let db = design(unit(), "c4", 4, 0);
    let p = InitParams {
        core_um: Some([0.04, 0.04, 0.21, 0.15]),
        ..explicit()
    };
    let (c, m) = code(plan(&db, &p));
    assert_eq!(c, "FLP0073");
    assert_eq!(
        m,
        "the core [40, 40, 210, 150] DBU is not inside the die of 200 by 200 DBU"
    );
    let tall = InitParams {
        core_um: Some([0.04, 0.04, 0.14, 0.21]),
        ..explicit()
    };
    assert_eq!(code(plan(&db, &tall)).0, "FLP0073");
}

#[test]
fn a_core_off_the_grid_is_flp0074_with_the_nearest_core() {
    let db = design(unit(), "c4", 4, 0);
    // x0 = 35 is not a whole site, and the height 107 is not whole rows.
    let p = InitParams {
        core_um: Some([0.035, 0.04, 0.14, 0.147]),
        ..explicit()
    };
    let (c, m) = code(plan(&db, &p));
    assert_eq!(c, "FLP0074");
    assert!(
        m.contains("[35, 40, 140, 147] DBU is not on the grid of site unit (10 by 10 DBU)")
            && m.ends_with("the nearest core inside it is [40, 40, 140, 140]"),
        "{m}"
    );
    // The size alone off the grid is also refused: a width of 95.
    let p = InitParams {
        core_um: Some([0.04, 0.04, 0.135, 0.15]),
        ..explicit()
    };
    assert_eq!(code(plan(&db, &p)).0, "FLP0074");
}

#[test]
fn a_core_too_small_for_the_cells_is_flp0075() {
    let db = design(unit(), "c4", 4, 0);
    // 1600 square DBU of cells in a core of 30 by 40 = 1200.
    let p = InitParams {
        core_um: Some([0.0, 0.0, 0.03, 0.04]),
        ..explicit()
    };
    let (c, m) = code(plan(&db, &p));
    assert_eq!(c, "FLP0075");
    assert!(
        m.contains("need 1600 square DBU") && m.contains("has 1200"),
        "{m}"
    );
}

#[test]
fn a_core_of_too_many_rows_is_flp0012() {
    let db = design(unit(), "c4", 4, 0);
    // 1_000_010 DBU of height is 100_001 rows of 10.
    let p = InitParams {
        die_um: Some([0.2, 1010.0]),
        core_um: Some([0.0, 0.0, 0.2, 1000.01]),
        ..explicit()
    };
    let (c, m) = code(plan(&db, &p));
    assert_eq!(c, "FLP0012");
    assert!(m.starts_with("the core would have 100001 rows"), "{m}");
}

/// A design of four `c4` cells and the given pads of 20 by 30 DBU, each placed as listed.
fn with_pads(placed: &[Option<(Point, PlaceStatus)>]) -> Db {
    let mut db = design_with(
        unit(),
        vec![master("padc", MasterClass::Pad, p(20, 30))],
        "c4",
        4,
        0,
    );
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let pad = t.design().libs.as_ref().unwrap().cell("padc").unwrap();
    for (i, at) in placed.iter().enumerate() {
        let inst = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("pad{i}"),
                top,
                MasterRef::LibCell(pad),
            )
            .unwrap();
        if let Some((at, status)) = at {
            t.place(inst, *at, Orient::N, *status).unwrap();
        }
    }
    let _ = t.commit("pads");
    db
}

#[test]
fn pads_add_no_area_and_give_a_note() {
    let without = plan(&design(unit(), "c4", 4, 0), &params()).unwrap();
    let db = with_pads(&[None, None]);
    let plan = plan(&db, &params()).unwrap();
    assert_eq!(plan.pad_count, 2);
    assert_eq!(plan.cell_area_dbu2, 1600);
    assert_eq!(plan.core, without.core);
    assert_eq!(plan.die, without.die);
    assert!(plan.fixed_pads.is_empty(), "unplaced pads stay unplaced");
    let note = plan
        .notes
        .iter()
        .find(|n| n.code().as_str() == "FLP0077")
        .unwrap();
    assert_eq!(
        note.message,
        "2 pad instances stay outside the core and add nothing to its area; a pad must be placed before placement, which never moves it and refuses an unplaced one (PLC0002)"
    );
}

#[test]
fn pads_with_an_explicit_die_and_core() {
    let db = with_pads(&[Some((p(0, 0), PlaceStatus::Fixed)), None]);
    let plan = plan(&db, &explicit()).unwrap();
    assert_eq!(plan.core.lo, p(40, 40));
    assert_eq!(plan.pad_count, 2);
    assert!(plan.fixed_pads.is_empty(), "a fixed pad needs nothing");
}

#[test]
fn a_placed_pad_outside_the_core_is_fixed_where_it_is() {
    // The core is [40, 40, 140, 150]; the pad ends at x = 40, touching it.
    let db = with_pads(&[Some((p(20, 60), PlaceStatus::Placed))]);
    let plan = plan(&db, &explicit()).unwrap();
    assert_eq!(plan.fixed_pads.len(), 1);
    assert_eq!(plan.fixed_pads[0].at, p(20, 60));
    assert_eq!(plan.fixed_pads[0].orient, Orient::N);
}

#[test]
fn a_placed_pad_over_the_core_is_flp0076() {
    for status in [PlaceStatus::Placed, PlaceStatus::Fixed] {
        let db = with_pads(&[Some((p(30, 60), status))]);
        let (c, m) = code(plan(&db, &explicit()));
        assert_eq!(c, "FLP0076", "{status:?}");
        assert_eq!(
            m,
            "pad instance pad0 at (30, 60) overlaps the core [40, 40, 140, 150] DBU; 1 such pads; pads sit outside the core"
        );
    }
}

/// `pad0` of a design with one unplaced pad, placed at `at` turned as `orient`.
fn pad_turned(at: Point, orient: Orient) -> Db {
    let mut db = with_pads(&[None]);
    let mut t = db.begin();
    let pad = craft_core::id::InstId::new(
        (0..t.design().insts.len())
            .find(|&i| t.design().inst_name(i) == "pad0")
            .unwrap(),
    );
    t.place(pad, at, orient, PlaceStatus::Placed).unwrap();
    let _ = t.commit("turn");
    db
}

#[test]
fn a_sideways_pad_uses_its_turned_outline() {
    // The pad is 20 by 30; turned it is 30 by 20. At (15, 60) it ends at x = 35 upright, clear
    // of the core that starts at 40, and at x = 45 turned, over it.
    let upright = plan(&pad_turned(p(15, 60), Orient::N), &explicit()).unwrap();
    assert_eq!(upright.fixed_pads.len(), 1);
    let (c, m) = code(plan(&pad_turned(p(15, 60), Orient::W), &explicit()));
    assert_eq!(c, "FLP0076");
    assert!(
        m.starts_with("pad instance pad0 at (15, 60) overlaps"),
        "{m}"
    );
}

#[test]
fn a_placed_pad_outside_the_die_is_flp0079() {
    // The die is 200 by 200; the upright pad of 20 by 30 at (190, 60) ends at x = 210.
    for at in [p(190, 60), p(100, 180), p(-5, 60)] {
        let db = pad_turned(at, Orient::N);
        let (c, m) = code(plan(&db, &explicit()));
        assert_eq!(c, "FLP0079", "{at:?}: {m}");
        assert!(
            m.contains("is not inside the die [0, 0, 200, 200] DBU"),
            "{m}"
        );
    }
    // A turned pad is judged turned: 30 wide at x = 175 ends at 205, upright it ends at 195.
    assert!(plan(&pad_turned(p(175, 60), Orient::N), &explicit()).is_ok());
    assert_eq!(
        code(plan(&pad_turned(p(175, 60), Orient::W), &explicit())).0,
        "FLP0079"
    );
}

#[test]
fn a_core_narrower_than_a_site_has_no_nearest_core() {
    let db = design(unit(), "c4", 4, 0);
    // 41 to 49 holds no whole site of 10 DBU.
    let p = InitParams {
        core_um: Some([0.041, 0.04, 0.049, 0.15]),
        ..explicit()
    };
    let (c, m) = code(plan(&db, &p));
    assert_eq!(c, "FLP0074");
    assert!(
        m.ends_with("no core inside it holds a whole site and a whole row"),
        "{m}"
    );
}

#[test]
fn cover_and_ring_instances_are_still_flp0005() {
    for (name, class) in [("covc", MasterClass::Cover), ("ringc", MasterClass::Ring)] {
        let db = design_with(unit(), vec![master(name, class, p(10, 10))], name, 1, 0);
        let (c, m) = code(plan(&db, &params()));
        assert_eq!(c, "FLP0005", "{name}");
        assert!(m.contains(&format!("({name}, {class:?})")), "{m}");
    }
}
