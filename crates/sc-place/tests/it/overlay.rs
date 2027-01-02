//! The model built on a placement overlay: rows and I/O pins from the overlay, none from the
//! design.

#![allow(clippy::unwrap_used, reason = "tests")]

use crate::common;

use common::{Parts, codes, design, model, nets as nets_text, nodes, obj, pl, scl};
use craft_core::geom::{Orient, Point, Rect};
use craft_db::{Db, OverlayPin, OverlayRow, PlaceStatus, PlacementOverlay, PortDir};
use craft_kernel::Job;
use sc_place::codes::NO_ROWS;
use sc_place::{ObjSrc, PlaceModel};

/// Two cells and a net, rows `(y 0, height 4, site 1, x 0, 40 sites)` and `(y 4, ...)`.
fn parts(rows: bool) -> Parts {
    Parts {
        nodes: nodes(&[("a", 10, 4, false), ("b", 2, 4, false)]),
        nets: nets_text(&[&[("a", -2.0, -1.0), ("b", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("b", 20, 0, false)]),
        scl: if rows {
            scl(&[(0, 4, 1, 0, 40), (4, 4, 1, 0, 40)])
        } else {
            scl(&[])
        },
    }
}

fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn shape() -> Rect {
    Rect {
        lo: pt(-1, 0),
        hi: pt(3, 2),
    }
}

/// A top port `clk` on net 0 with a placed I/O pin, or without one.
fn add_port(db: &mut Db, with_pin: bool) -> craft_core::id::PortId {
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let port = t.add_port(top, "clk", None, PortDir::Input).unwrap();
    t.connect_port(port, Some(craft_core::id::NetId::new(0)))
        .unwrap();
    if with_pin {
        let pin = t.add_io_pin(port).unwrap();
        t.set_io_pin_shape(pin, None, shape()).unwrap();
        t.place_io_pin(pin, pt(50, 7), Orient::N, PlaceStatus::Fixed)
            .unwrap();
    }
    let _ = t.commit("port");
    port
}

fn row(name: &str, y: i32) -> OverlayRow {
    OverlayRow {
        name: name.to_owned(),
        site: "core".to_owned(),
        origin: pt(0, y),
        orient: Orient::N,
        count: 40,
        step: pt(1, 0),
    }
}

fn overlay(rows: Vec<OverlayRow>, io: Vec<OverlayPin>) -> PlacementOverlay {
    let die = Rect {
        lo: pt(0, 0),
        hi: pt(40, 8),
    };
    PlacementOverlay::new(die, die, rows, io, 2, 0)
}

fn build(
    db: &Db,
    ov: &PlacementOverlay,
) -> Result<(PlaceModel, Vec<craft_api::diag::Diagnostic>), craft_api::diag::Diagnostic> {
    PlaceModel::build_overlay(&db.snapshot(), ov, &Job::new(None))
}

/// The site name of the rows of the loaded design.
fn site_name(db: &Db) -> String {
    let snap = db.snapshot();
    let d = &snap.design;
    d.names.get(d.rows.site.get(0).raw()).to_string()
}

#[test]
fn an_overlay_of_the_committed_floorplan_gives_the_same_model() {
    let mut db = design(&parts(true));
    let port = add_port(&mut db, true);
    let site = site_name(&db);
    let mut ov = overlay(
        vec![
            OverlayRow {
                site: site.clone(),
                ..row("r0", 0)
            },
            OverlayRow {
                site,
                ..row("r1", 4)
            },
        ],
        vec![OverlayPin {
            port,
            at: pt(50, 7),
            orient: Orient::N,
            shape: shape(),
            layer: None,
        }],
    );
    ov.place(craft_core::id::InstId::new(0), pt(1, 1), Orient::N);
    let (a, na) = model(&db);
    let (b, nb) = build(&db, &ov).unwrap();
    assert_eq!(codes(&na), codes(&nb));
    assert_eq!(a.objs.name, b.objs.name);
    // Instances start where the overlay has them and are all movable; the port is fixed.
    assert_eq!(b.objs.at[obj(&b, "a")], pt(1, 1));
    assert_eq!(b.objs.at[obj(&b, "b")], pt(0, 0));
    assert_eq!(b.objs.at[obj(&b, "clk")], a.objs.at[obj(&a, "clk")]);
    assert!(b.objs.movable[obj(&b, "a")] && b.objs.movable[obj(&b, "b")]);
    assert!(!b.objs.movable[obj(&b, "clk")]);
    assert_eq!(a.pin_c2, b.pin_c2);
    assert_eq!(a.pin_origin, b.pin_origin);
    assert_eq!(a.rows.segments, b.rows.segments);
    assert_eq!(a.rows.rows, b.rows.rows);
    assert_eq!((a.region, a.dbu_per_um), (b.region, b.dbu_per_um));
    assert!(matches!(b.objs.src[obj(&b, "clk")], ObjSrc::Port(_)));
}

#[test]
fn a_design_without_rows_builds_on_an_overlay_and_is_not_changed() {
    let mut db = design(&parts(false));
    let port = add_port(&mut db, false);
    // The design has no row: its own model is PLC0001.
    let e = PlaceModel::build(&db.snapshot(), &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), NO_ROWS.as_str());
    let before = db.snapshot();
    let ov = overlay(
        vec![row("r0", 0), row("r1", 4)],
        vec![OverlayPin {
            port,
            at: pt(0, 3),
            orient: Orient::N,
            shape: shape(),
            layer: None,
        }],
    );
    // The row names the site of the library set; take the one the design's library has.
    let site = {
        let snap = db.snapshot();
        let libs = snap.design.libs.as_ref().unwrap();
        libs.sites()[0].name.clone()
    };
    let rows = ov
        .rows()
        .iter()
        .cloned()
        .map(|r| OverlayRow {
            site: site.clone(),
            ..r
        })
        .collect();
    let mut ov2 = PlacementOverlay::new(
        ov.die(),
        ov.core(),
        rows,
        ov.io().to_vec(),
        ov.slots(),
        ov.generation(),
    );
    for (k, p) in ov.inst_places().iter().enumerate() {
        if let Some(p) = p {
            ov2.place(
                craft_core::id::InstId::new(u32::try_from(k).unwrap()),
                p.at,
                p.orient,
            );
        }
    }
    let ov = ov2;
    let (m, notes) = build(&db, &ov).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(m.rows.rows.len(), 2);
    // A design with no row has the default site of 1 by 1, so the second row ends at y 5.
    assert_eq!(
        m.region,
        Rect {
            lo: pt(0, 0),
            hi: pt(40, 5)
        }
    );
    // The port has an I/O pin in the overlay only: it is a fixed object at that place.
    let i = obj(&m, "clk");
    assert_eq!(m.objs.at[i], pt(0, 3));
    assert!(!m.objs.movable[i]);
    let after = db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
}

#[test]
fn the_overlay_wins_over_the_rows_and_pins_of_the_design() {
    let mut db = design(&parts(true));
    let port = add_port(&mut db, true);
    let site = site_name(&db);
    // One row only, and the pin elsewhere: the model follows the overlay.
    let ov = overlay(
        vec![OverlayRow {
            site,
            ..row("only", 4)
        }],
        vec![OverlayPin {
            port,
            at: pt(9, 9),
            orient: Orient::FS,
            shape: shape(),
            layer: None,
        }],
    );
    let (m, _) = build(&db, &ov).unwrap();
    assert_eq!(m.rows.rows.len(), 1);
    assert_eq!(m.rows.rows[0].y, 4);
    let i = obj(&m, "clk");
    assert_eq!((m.objs.at[i], m.objs.orient[i]), (pt(9, 9), Orient::FS));
}

#[test]
fn an_overlay_without_rows_is_plc0001() {
    let db = design(&parts(true));
    let e = build(&db, &overlay(Vec::new(), Vec::new())).unwrap_err();
    assert_eq!(e.code().as_str(), NO_ROWS.as_str());
    // A row with no sites does not count.
    let site = site_name(&db);
    let empty = OverlayRow {
        count: 0,
        site,
        ..row("e", 0)
    };
    let e = build(&db, &overlay(vec![empty], Vec::new())).unwrap_err();
    assert_eq!(e.code().as_str(), NO_ROWS.as_str());
}

#[test]
fn an_overlay_of_another_generation_or_size_is_plc0014() {
    let db = design(&parts(true));
    let site = site_name(&db);
    let mk = |generation, insts| {
        PlacementOverlay::new(
            Rect {
                lo: pt(0, 0),
                hi: pt(40, 8),
            },
            Rect {
                lo: pt(0, 0),
                hi: pt(40, 8),
            },
            vec![OverlayRow {
                site: site.clone(),
                ..row("r", 0)
            }],
            Vec::new(),
            insts,
            generation,
        )
    };
    let e = build(&db, &mk(3, 2)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0014");
    assert!(
        e.message.contains("generation 3 with 2 instance slots")
            && e.message.contains("generation 0 with 2"),
        "{}",
        e.message
    );
    let e = build(&db, &mk(0, 9)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0014");
    assert!(build(&db, &mk(0, 2)).is_ok());
}

#[test]
fn committed_fixed_status_and_blockages_do_not_reach_an_overlay_model() {
    let mut db = design(&parts(true));
    let a = common::inst(&db, "a");
    let mut t = db.begin();
    t.place(a, pt(0, 0), Orient::N, PlaceStatus::Fixed).unwrap();
    t.add_blockage(
        craft_db::BlockageKind::Placement,
        Rect {
            lo: pt(0, 0),
            hi: pt(40, 8),
        },
        0.0,
        None,
    )
    .unwrap();
    let _ = t.commit("fix");
    let site = site_name(&db);
    let ov = overlay(
        vec![OverlayRow {
            site,
            ..row("r0", 0)
        }],
        Vec::new(),
    );
    let (committed, _) = model(&db);
    assert!(!committed.objs.movable[obj(&committed, "a")]);
    assert_eq!(committed.rows.segments.len(), 0);
    let (m, notes) = build(&db, &ov).unwrap();
    assert!(m.objs.movable[obj(&m, "a")]);
    assert_ne!(m.rows.segments.len(), 0);
    assert_eq!(codes(&notes), ["PLC0015"]);
    assert_eq!(
        notes[0].message,
        "1 committed placement blockages are left out of the model on the overlay"
    );
}

#[test]
fn the_blockages_of_an_overlay_cut_its_rows() {
    let db = design(&parts(true));
    let site = site_name(&db);
    let mut ov = overlay(
        vec![OverlayRow {
            site,
            ..row("r0", 0)
        }],
        Vec::new(),
    );
    let (whole, _) = build(&db, &ov).unwrap();
    assert_eq!(whole.rows.segments.len(), 1);
    // A tap cell of two sites at x = 10 of row r0: two segments, the tap between them.
    ov.add_blockages([Rect {
        lo: pt(10, 0),
        hi: pt(12, 4),
    }]);
    assert_eq!(craft_db::PlacementView::version(&ov), 0);
    let (m, notes) = build(&db, &ov).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    let s: Vec<(i32, i32)> = m.rows.segments.iter().map(|g| (g.x_lo, g.x_hi)).collect();
    assert_eq!(s, [(0, 10), (12, 40)]);
    assert_eq!(m.blockages.len(), 1);
}

/// A block instance is a macro of the frame's footprint, and it spans more than one row only
/// when the footprint is taller than a row, as for a leaf cell.
#[test]
fn a_block_instance_spans_rows_by_the_height_of_its_footprint() {
    let mut db = design(&parts(true));
    let site = site_name(&db);
    let row_height = {
        let snap = db.snapshot();
        let d = &snap.design;
        let libs = d.libs.as_deref().unwrap();
        let s = libs.site(&site).unwrap();
        libs.sites()[s.index()].size.y
    };
    let blk = {
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let blk = t.add_module("blk");
        t.add_inst(
            craft_db::ROOT_SCOPE,
            "u0",
            top,
            craft_db::MasterRef::Module(blk),
        )
        .unwrap();
        craft_db::set_block(&mut t, "blk").unwrap();
        let _ = t.commit("block");
        blk
    };
    let ov = overlay(
        vec![OverlayRow {
            site,
            ..row("r0", 0)
        }],
        Vec::new(),
    );
    let job = Job::new(None);
    let multi_row = |height: i32| {
        let mut frames = craft_db::BlockFrames::new();
        frames.insert(
            blk,
            craft_db::BlockFrame {
                footprint: pt(6, height),
                pins: Vec::new(),
            },
        );
        let (m, _) = PlaceModel::build_overlay_blocks(&db.snapshot(), &ov, &job, &frames).unwrap();
        let o = obj(&m, "u0");
        assert_eq!((m.objs.w[o], m.objs.h[o]), (6, height));
        m.objs.multi_row[o]
    };
    assert!(!multi_row(row_height), "a footprint of one row");
    assert!(multi_row(2 * row_height), "a footprint of two rows");
}
