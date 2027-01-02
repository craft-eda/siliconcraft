//! The model: pin offsets, segments, objects and the errors and notes of `build`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "tests"
)]

use crate::common;

use common::{
    Parts, codes, design, inst, load_db, model, model_err, nets as nets_text, nodes, obj, pl, scl,
};
use craft_core::geom::{Orient, Point, Rect};
use craft_db::library::model::{Site, Symmetry};
use craft_db::{BlockageKind, PlaceStatus, PortDir, RegionKind};
use sc_place::codes::{
    BLOCKAGE_IGNORED, MIXED_ROWS, NO_MOVABLE, NO_ROWS, PIN_POSITION, PORT_NO_IO_PIN,
    REGION_MEMBERS, ROW_SHAPE, ROW_SITE, SITE_SIZE, UNPLACED_FIXED,
};
use sc_place::{ObjSrc, Segment};

/// One 10 by 4 cell `a` with a pin 3 right and 1 up from its lower-left corner, one cell `b`, and
/// a net through both. The offset from the centre is (-2, -1).
fn one_cell() -> Parts {
    Parts {
        nodes: nodes(&[("a", 10, 4, false), ("b", 2, 4, false)]),
        nets: nets_text(&[&[("a", -2.0, -1.0), ("b", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("b", 20, 0, false)]),
        scl: scl(&[(0, 4, 1, 0, 40)]),
    }
}

#[test]
fn model_pin_offsets_from_shapes() {
    // The offset of the pin from the lower-left corner of the box after the orientation, worked
    // out by hand for a 10 by 4 master and the pin at (3, 1): rotate the box and the pin about
    // the origin (LEF/DEF 5.8), then measure from the lower-left corner of the rotated box.
    // Sideways orientations swap width and height.
    let table = [
        (Orient::N, [3, 1], (10, 4)),
        (Orient::S, [7, 3], (10, 4)),
        (Orient::W, [3, 3], (4, 10)),
        (Orient::E, [1, 7], (4, 10)),
        (Orient::FN, [7, 1], (10, 4)),
        (Orient::FS, [3, 3], (10, 4)),
        (Orient::FW, [1, 3], (4, 10)),
        (Orient::FE, [3, 7], (4, 10)),
    ];
    for (o, want, (w, h)) in table {
        let mut db = design(&one_cell());
        let a = inst(&db, "a");
        let mut t = db.begin();
        t.place(a, Point { x: 0, y: 0 }, o, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("orient");
        let (m, _) = model(&db);
        let i = obj(&m, "a");
        let slot = m.obj_pins.row(i)[0] as usize;
        // The model keeps the north centre, doubled; the offset in any orientation is exact.
        assert_eq!(m.pin_c2[slot], [6, 2]);
        let want2 = [i64::from(want[0]) * 2, i64::from(want[1]) * 2];
        assert_eq!(m.pin_off2(i, slot, o), want2, "{o:?}");
        assert_eq!(m.objs.size(i, o), (w, h), "{o:?}");
        assert_eq!(m.objs.orient[i], o);
    }
}

#[test]
fn half_unit_pin_centre_is_exact() {
    // A pin shape from (1, 1) to (2, 1) has its centre at (1.5, 1): doubled, (3, 2). Mirrored
    // about the y axis in the 10 wide master the centre is at 10 - 1.5 = 8.5: doubled, 17.
    let db = load_db(&one_cell(), |lib| {
        let m = lib
            .masters
            .iter_mut()
            .find(|m| m.size.x == 10)
            .expect("the 10 wide master");
        m.pins[0].shapes[0].rect = Rect::new(Point { x: 1, y: 1 }, Point { x: 2, y: 1 });
    });
    let (m, _) = model(&db);
    let i = obj(&m, "a");
    let slot = m.obj_pins.row(i)[0] as usize;
    assert_eq!(m.pin_c2[slot], [3, 2]);
    assert_eq!(m.pin_off2(i, slot, Orient::N), [3, 2]);
    assert_eq!(m.pin_off2(i, slot, Orient::FN), [17, 2]);
}

#[test]
fn objects_and_nets_follow_the_design() {
    let db = design(&one_cell());
    let (m, notes) = model(&db);
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(m.objs.len(), 2);
    assert_eq!(&*m.objs.name[0], "a");
    assert!(m.objs.movable.iter().all(|&x| x));
    assert!(m.objs.multi_row.iter().all(|&x| !x));
    assert!(matches!(m.objs.src[1], ObjSrc::Inst(_)));
    assert_eq!(m.net_count(), 1);
    let pins = m.nets.row(0);
    assert_eq!(pins.len(), 2);
    assert_eq!((pins[0].obj, pins[1].obj), (0, 1));
    assert_eq!(m.dbu_per_um, 1);
    assert_eq!(
        m.region,
        Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 40, y: 4 }
        }
    );
    assert_eq!(m.rows.height, 4);
    assert_eq!(m.rows.site_w, 1);
}

fn seg(y: i32, x_lo: i32, x_hi: i32, site_w: i32) -> Segment {
    Segment {
        y,
        x_lo,
        x_hi,
        site_w,
        orient: Orient::N,
    }
}

#[test]
fn segments_split_by_fixed_macro_and_blockage() {
    let parts = Parts {
        nodes: nodes(&[("c", 2, 4, false), ("macro", 6, 6, true)]),
        nets: nets_text(&[&[("c", 0.0, 0.0), ("macro", 0.0, 0.0)]]),
        pl: pl(&[("c", 0, 0, false), ("macro", 10, 0, true)]),
        scl: scl(&[(0, 4, 1, 0, 40), (4, 4, 1, 0, 40)]),
    };
    let mut db = design(&parts);
    let mut t = db.begin();
    t.add_blockage(
        BlockageKind::Placement,
        Rect {
            lo: Point { x: 30, y: 4 },
            hi: Point { x: 34, y: 8 },
        },
        0.0,
        None,
    )
    .unwrap();
    let _ = t.commit("blockage");
    let (m, notes) = model(&db);
    assert!(notes.is_empty(), "{notes:?}");
    // The macro covers x 10 to 16 and y 0 to 6, so both rows lose it; the blockage only the top row.
    assert_eq!(
        m.rows.segments,
        [
            seg(0, 0, 10, 1),
            seg(0, 16, 40, 1),
            seg(4, 0, 10, 1),
            seg(4, 16, 30, 1),
            seg(4, 34, 40, 1),
        ]
    );
    assert_eq!(m.rows.rows, [seg(0, 0, 40, 1), seg(4, 0, 40, 1)]);
    assert_eq!(m.blockages.len(), 1);
}

#[test]
fn segment_ends_snap_to_sites() {
    // Sites are 2 wide from x 0. The macro covers x 5 to 11, so the left run ends at the site
    // boundary 4 and the right run starts at 12.
    let parts = Parts {
        nodes: nodes(&[("c", 2, 4, false), ("macro", 6, 4, true)]),
        nets: nets_text(&[&[("c", 0.0, 0.0), ("macro", 0.0, 0.0)]]),
        pl: pl(&[("c", 0, 0, false), ("macro", 5, 0, true)]),
        scl: scl(&[(0, 4, 2, 0, 20)]),
    };
    let (m, _) = model(&design(&parts));
    assert_eq!(m.rows.segments, [seg(0, 0, 4, 2), seg(0, 12, 40, 2)]);
}

#[test]
fn fixed_macro_outside_rows_is_ignored_by_segments() {
    let parts = Parts {
        nodes: nodes(&[("c", 2, 4, false), ("macro", 6, 6, true)]),
        nets: nets_text(&[&[("c", 0.0, 0.0), ("macro", 0.0, 0.0)]]),
        pl: pl(&[("c", 0, 0, false), ("macro", 100, 100, true)]),
        scl: scl(&[(0, 4, 1, 0, 40)]),
    };
    let (m, notes) = model(&design(&parts));
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(m.rows.segments, [seg(0, 0, 40, 1)]);
    // It is still an object, fixed at its place.
    let i = obj(&m, "macro");
    assert!(!m.objs.movable[i]);
    assert_eq!(m.objs.at[i], Point { x: 100, y: 100 });
}

#[test]
fn no_rows_is_plc0001() {
    let mut p = one_cell();
    p.scl = scl(&[]);
    let e = model_err(&design(&p));
    assert_eq!(e.code().as_str(), NO_ROWS.as_str());
}

fn unplaced_macro(class: Option<craft_db::library::MasterClass>) -> craft_db::Db {
    let parts = Parts {
        nodes: nodes(&[("c", 2, 4, false), ("macro", 6, 6, true)]),
        nets: nets_text(&[&[("c", 0.0, 0.0), ("macro", 0.0, 0.0)]]),
        pl: pl(&[("c", 0, 0, false), ("macro", 10, 0, true)]),
        scl: scl(&[(0, 4, 1, 0, 40)]),
    };
    let mut db = load_db(&parts, |lib| {
        if let Some(class) = class {
            let m = lib
                .masters
                .iter_mut()
                .find(|m| m.size.x == 6 && m.size.y == 6)
                .expect("the macro master");
            m.class = class;
        }
    });
    let mac = inst(&db, "macro");
    let mut t = db.begin();
    t.place(mac, Point::default(), Orient::N, PlaceStatus::Unplaced)
        .unwrap();
    let _ = t.commit("unplace");
    db
}

#[test]
fn unplaced_pad_is_plc0002() {
    let db = unplaced_macro(Some(craft_db::library::MasterClass::Pad));
    let e = model_err(&db);
    assert_eq!(e.code().as_str(), UNPLACED_FIXED.as_str());
    assert!(e.message.contains("`macro`"), "{}", e.message);
    assert!(e.message.contains("(1 in all)"), "{}", e.message);
    assert!(
        e.message.contains("pad, cover or ring master"),
        "{}",
        e.message
    );
}

#[test]
fn a_placed_pad_cover_or_ring_is_never_movable_even_when_not_fixed() {
    use craft_db::library::MasterClass;
    for class in [MasterClass::Pad, MasterClass::Cover, MasterClass::Ring] {
        let mut db = unplaced_macro(Some(class));
        let mac = inst(&db, "macro");
        let mut t = db.begin();
        t.place(mac, Point { x: 10, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("place");
        let (m, _) = model(&db);
        let i = obj(&m, "macro");
        assert!(!m.objs.movable[i], "{class:?}");
        assert!(!m.objs.multi_row[i], "{class:?}");
        assert_eq!(m.objs.at[i], Point { x: 10, y: 0 }, "{class:?}");
    }
}

#[test]
fn an_unplaced_block_is_a_movable_macro() {
    let db = unplaced_macro(None);
    let (m, _) = model(&db);
    let i = obj(&m, "macro");
    assert!(m.objs.movable[i]);
    assert!(m.objs.multi_row[i], "6 high on rows 4 high");
}

#[test]
fn shared_module_is_db0225() {
    let mut db = design(&one_cell());
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let sub = t.add_module("sub");
    for name in ["u1", "u2"] {
        t.add_inst(
            craft_db::ROOT_SCOPE,
            name,
            top,
            craft_db::MasterRef::Module(sub),
        )
        .unwrap();
    }
    let _ = t.commit("modules");
    let e = model_err(&db);
    assert_eq!(e.code().as_str(), "DB0225");
    assert_eq!(
        e.message,
        "module `sub` is instantiated more than once (1 more, such as `u2`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
}

#[test]
fn fence_region_is_plc0004() {
    for (kind, fails) in [
        (RegionKind::Fence, true),
        (RegionKind::Guide, true),
        (RegionKind::Inclusive, true),
        (RegionKind::Plain, false),
    ] {
        let mut db = design(&one_cell());
        let a = inst(&db, "a");
        let mut t = db.begin();
        let r = t.add_region("fence0", kind);
        t.add_region_rect(
            r,
            Rect {
                lo: Point { x: 0, y: 0 },
                hi: Point { x: 10, y: 4 },
            },
        )
        .unwrap();
        let g = t.add_group("g0", Some(r)).unwrap();
        t.set_inst_group(a, Some(g)).unwrap();
        let _ = t.commit("region");
        if fails {
            let e = model_err(&db);
            assert_eq!(e.code().as_str(), REGION_MEMBERS.as_str(), "{kind:?}");
            assert!(
                e.message.contains("`fence0`") && e.message.contains("`a`"),
                "{}",
                e.message
            );
        } else {
            let _ = model(&db);
        }
    }
}

#[test]
fn region_without_members_is_fine() {
    let mut db = design(&one_cell());
    let mut t = db.begin();
    let r = t.add_region("fence0", RegionKind::Fence);
    t.add_group("g0", Some(r)).unwrap();
    let _ = t.commit("region");
    let (_, notes) = model(&db);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn mixed_row_heights_is_plc0005() {
    let mut p = one_cell();
    p.scl = scl(&[(0, 4, 1, 0, 40)]);
    let mut db = load_db(&p, |lib| {
        lib.sites.push(Site {
            name: "tall".to_owned(),
            class: craft_db::library::model::SiteClass::Core,
            size: Point { x: 1, y: 8 },
            symmetry: Symmetry::default(),
        });
    });
    let mut t = db.begin();
    t.add_row(
        "r1",
        "tall",
        Point { x: 0, y: 4 },
        Orient::N,
        40,
        Point { x: 1, y: 0 },
    );
    let _ = t.commit("row");
    let e = model_err(&db);
    assert_eq!(e.code().as_str(), MIXED_ROWS.as_str());
    assert!(
        e.message.contains("site `core`, height 4") && e.message.contains("site `tall`, height 8"),
        "{}",
        e.message
    );
}

#[test]
fn mixed_site_pitch_is_plc0005() {
    let mut db = design(&one_cell());
    let mut t = db.begin();
    t.add_row(
        "r1",
        "core",
        Point { x: 0, y: 4 },
        Orient::N,
        20,
        Point { x: 2, y: 0 },
    );
    let _ = t.commit("row");
    let e = model_err(&db);
    assert_eq!(e.code().as_str(), MIXED_ROWS.as_str());
    assert!(
        e.message.contains("pitch 1") && e.message.contains("pitch 2"),
        "{}",
        e.message
    );
}

#[test]
fn unusable_rows_are_plc0010_and_plc0011() {
    let mut db = design(&one_cell());
    let mut t = db.begin();
    t.add_row(
        "vert",
        "core",
        Point { x: 50, y: 0 },
        Orient::N,
        4,
        Point { x: 0, y: 4 },
    );
    let _ = t.commit("row");
    let e = model_err(&db);
    assert_eq!(e.code().as_str(), ROW_SHAPE.as_str());
    assert!(e.message.contains("`vert`"), "{}", e.message);

    let mut db = design(&one_cell());
    let mut t = db.begin();
    t.add_row(
        "odd",
        "nosuch",
        Point { x: 50, y: 0 },
        Orient::N,
        4,
        Point { x: 1, y: 0 },
    );
    let _ = t.commit("row");
    let e = model_err(&db);
    assert_eq!(e.code().as_str(), ROW_SITE.as_str());
    assert!(
        e.message.contains("`odd`") && e.message.contains("`nosuch`"),
        "{}",
        e.message
    );
}

#[test]
fn pin_without_a_shape_is_plc0012() {
    let db = load_db(&one_cell(), |lib| {
        for m in &mut lib.masters {
            if m.size.x == 10 {
                m.pins[0].shapes.clear();
            }
        }
    });
    let e = model_err(&db);
    assert_eq!(e.code().as_str(), PIN_POSITION.as_str());
    assert!(e.message.contains("instance `a`"), "{}", e.message);
}

/// Adds a top port `name` on net `n0` and, when `io` is given, a placed I/O pin for it.
fn add_port(db: &mut craft_db::Db, name: &str, io: Option<(Point, Rect, Orient)>) {
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let net = craft_core::id::NetId::new(0);
    let port = t.add_port(top, name, None, PortDir::Input).unwrap();
    t.connect_port(port, Some(net)).unwrap();
    if let Some((at, shape, orient)) = io {
        let pin = t.add_io_pin(port).unwrap();
        t.set_io_pin_shape(pin, None, shape).unwrap();
        t.place_io_pin(pin, at, orient, PlaceStatus::Fixed).unwrap();
    }
    let _ = t.commit("port");
}

#[test]
fn port_without_io_pin_is_plc0006() {
    let mut db = design(&one_cell());
    add_port(&mut db, "clk", None);
    add_port(&mut db, "rst", None);
    let (m, notes) = model(&db);
    assert_eq!(codes(&notes), [PORT_NO_IO_PIN.as_str()]);
    assert!(
        notes[0].message.starts_with("2 connected ports"),
        "{}",
        notes[0].message
    );
    assert_eq!(m.objs.len(), 2);
    assert_eq!(m.nets.row(0).len(), 2);
}

#[test]
fn port_with_io_pin_is_a_fixed_zero_size_object() {
    let mut db = design(&one_cell());
    let shape = Rect {
        lo: Point { x: -1, y: 0 },
        hi: Point { x: 3, y: 2 },
    };
    add_port(
        &mut db,
        "clk",
        Some((Point { x: 50, y: 7 }, shape, Orient::N)),
    );
    let (m, notes) = model(&db);
    assert!(notes.is_empty(), "{notes:?}");
    let i = obj(&m, "clk");
    assert!(matches!(m.objs.src[i], ObjSrc::Port(_)));
    assert_eq!(m.objs.size(i, Orient::N), (0, 0));
    assert!(!m.objs.movable[i]);
    assert_eq!(m.objs.at[i], Point { x: 50, y: 7 });
    let pins = m.nets.row(0);
    assert_eq!(pins.len(), 3);
    let port_pin = pins.iter().find(|p| p.obj as usize == i).unwrap();
    // The centre of the shape (-1..3, 0..2) is (1, 1) from the pin location: doubled, (2, 2).
    assert_eq!(m.pin_off2(i, port_pin.slot as usize, Orient::N), [2, 2]);
}

#[test]
fn soft_blockage_is_plc0007() {
    let mut db = design(&one_cell());
    let mut t = db.begin();
    let r = Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point { x: 8, y: 4 },
    };
    t.add_blockage(BlockageKind::PlacementSoft, r, 0.0, None)
        .unwrap();
    t.add_blockage(BlockageKind::PlacementSoft, r, 0.0, None)
        .unwrap();
    t.add_blockage(BlockageKind::PlacementPartial, r, 50.0, None)
        .unwrap();
    let _ = t.commit("blockages");
    let (m, notes) = model(&db);
    assert_eq!(codes(&notes), [BLOCKAGE_IGNORED.as_str(); 2]);
    assert_eq!(notes[0].message, "2 soft placement blockages are ignored");
    assert_eq!(
        notes[1].message,
        "1 partial placement blockages are ignored"
    );
    // Ignored: the row is whole.
    assert_eq!(m.rows.segments.len(), 1);
    assert_eq!(m.blockages, []);
}

#[test]
fn no_movable_is_plc0009() {
    let parts = Parts {
        nodes: nodes(&[("p", 2, 4, true), ("q", 2, 4, true)]),
        nets: nets_text(&[&[("p", 0.0, 0.0), ("q", 0.0, 0.0)]]),
        pl: pl(&[("p", 0, 0, true), ("q", 10, 0, true)]),
        scl: scl(&[(0, 4, 1, 0, 40)]),
    };
    let (m, notes) = model(&design(&parts));
    assert_eq!(codes(&notes), [NO_MOVABLE.as_str()]);
    assert!(m.objs.movable.iter().all(|&x| !x));
}

#[test]
fn cancelled_job_stops_the_build() {
    let db = design(&one_cell());
    let job = craft_kernel::Job::new(None);
    job.cancel();
    let e = sc_place::PlaceModel::build(&db.snapshot(), &job).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003");
}

#[test]
fn zero_size_site_is_plc0013() {
    // The Bookshelf loader refuses such a site, so a second row on a site added to the
    // library carries it.
    let mut db = load_db(&one_cell(), |lib| {
        lib.sites.push(Site {
            name: "zero".to_owned(),
            class: craft_db::library::model::SiteClass::Core,
            size: Point { x: 0, y: 4 },
            symmetry: Symmetry::default(),
        });
    });
    let mut t = db.begin();
    t.add_row(
        "r1",
        "zero",
        Point { x: 0, y: 4 },
        Orient::N,
        40,
        Point { x: 1, y: 0 },
    );
    let _ = t.commit("row");
    let e = model_err(&db);
    assert_eq!(e.code().as_str(), SITE_SIZE.as_str());
    assert!(
        e.message.contains("size 0 by 4") && e.message.contains("`r1`"),
        "{}",
        e.message
    );
}

/// The one-cell design with a module `sub` that holds a copy of `b`'s master and connects to
/// net `n0` through its port `p`, instantiated by the names in `insts`.
fn with_hierarchy(insts: &[&str]) -> craft_db::Db {
    let mut db = design(&one_cell());
    let b = inst(&db, "b");
    let master = *db.snapshot().design.insts.master.get(b.raw());
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let sub = t.add_module("sub");
    let pn = t.add_net(craft_db::ROOT_SCOPE, "pn", sub).unwrap();
    let port = t.add_port(sub, "p", None, PortDir::Input).unwrap();
    t.connect_port(port, Some(pn)).unwrap();
    let c = t.add_inst(craft_db::ROOT_SCOPE, "c", sub, master).unwrap();
    let pin = t.add_pin(c, "p0").unwrap();
    t.connect(pin, Some(pn)).unwrap();
    t.place(c, Point { x: 30, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    for name in insts {
        let u = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                name,
                top,
                craft_db::MasterRef::Module(sub),
            )
            .unwrap();
        let pin = t.add_pin(u, "p").unwrap();
        t.connect(pin, Some(craft_core::id::NetId::new(0))).unwrap();
    }
    let _ = t.commit("hierarchy");
    db
}

#[test]
fn uniquified_hierarchy_is_walked() {
    let db = with_hierarchy(&["u1"]);
    let (m, notes) = model(&db);
    assert!(notes.is_empty(), "{notes:?}");
    // The leaf below `u1` is an object, named with its path, and its pin is on net 0 through
    // the module port.
    let c = obj(&m, "u1/c");
    assert!(m.objs.movable[c]);
    assert_eq!(m.objs.at[c], Point { x: 30, y: 0 });
    let objs_on_net: Vec<usize> = m.nets.row(0).iter().map(|p| p.obj as usize).collect();
    assert_eq!(objs_on_net.len(), 3);
    assert!(objs_on_net.contains(&c));
    // The module net `pn` joined net 0, so its own row is empty.
    assert_eq!(m.nets.row(1).len(), 0);
    // No object for the module instance itself.
    assert_eq!(m.objs.len(), 3);
}

#[test]
fn leaf_of_an_unreached_module_is_left_out() {
    let db = with_hierarchy(&[]);
    let (m, _) = model(&db);
    assert_eq!(m.objs.len(), 2);
}

#[test]
fn nested_uniquified_hierarchy_carries_the_path() {
    // top -> u1 (module outer) -> v1 (module inner) -> c, the net n0 reaching c through two
    // module ports.
    let mut db = design(&one_cell());
    let b = inst(&db, "b");
    let master = *db.snapshot().design.insts.master.get(b.raw());
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let inner = t.add_module("inner");
    let outer = t.add_module("outer");
    let in_net = t.add_net(craft_db::ROOT_SCOPE, "in_net", inner).unwrap();
    let in_port = t.add_port(inner, "p", None, PortDir::Input).unwrap();
    t.connect_port(in_port, Some(in_net)).unwrap();
    let c = t
        .add_inst(craft_db::ROOT_SCOPE, "c", inner, master)
        .unwrap();
    let pin = t.add_pin(c, "p0").unwrap();
    t.connect(pin, Some(in_net)).unwrap();
    let out_net = t.add_net(craft_db::ROOT_SCOPE, "out_net", outer).unwrap();
    let out_port = t.add_port(outer, "q", None, PortDir::Input).unwrap();
    t.connect_port(out_port, Some(out_net)).unwrap();
    let v1 = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "v1",
            outer,
            craft_db::MasterRef::Module(inner),
        )
        .unwrap();
    let pin = t.add_pin(v1, "p").unwrap();
    t.connect(pin, Some(out_net)).unwrap();
    let u1 = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "u1",
            top,
            craft_db::MasterRef::Module(outer),
        )
        .unwrap();
    let pin = t.add_pin(u1, "q").unwrap();
    t.connect(pin, Some(craft_core::id::NetId::new(0))).unwrap();
    let _ = t.commit("nested");
    let (m, notes) = model(&db);
    assert!(notes.is_empty(), "{notes:?}");
    let leaf = obj(&m, "u1/v1/c");
    let on_net: Vec<usize> = m.nets.row(0).iter().map(|p| p.obj as usize).collect();
    assert_eq!(on_net.len(), 3);
    assert!(on_net.contains(&leaf));
    assert_eq!(m.objs.len(), 3);
}

/// `refresh` reads a resized and moved cell again from the design: the model equals a new build
/// of it, the size, the place, the orientation and the pin positions of the new master included,
/// and `obj_of` finds the object of an instance.
#[test]
fn refresh_after_a_resize_and_a_move_equals_a_new_build() {
    let mut db = design(&one_cell());
    let (mut m, _) = model(&db);
    let (a, b) = (inst(&db, "a"), inst(&db, "b"));
    assert_eq!(m.obj_of(a), Some(obj(&m, "a")));
    assert_eq!(m.obj_of(b), Some(obj(&m, "b")));
    let wide = *db.snapshot().design.insts.master.get(a.raw());
    let mut t = db.begin();
    t.set_master(b, wide).unwrap();
    t.place(b, Point { x: 24, y: 0 }, Orient::FN, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("resize and move");
    m.refresh(&db.snapshot(), &[b]).unwrap();
    let (fresh, _) = model(&db);
    assert_eq!(m.objs.w, fresh.objs.w);
    assert_eq!(m.objs.h, fresh.objs.h);
    assert_eq!(m.objs.at, fresh.objs.at);
    assert_eq!(m.objs.orient, fresh.objs.orient);
    assert_eq!(m.objs.multi_row, fresh.objs.multi_row);
    assert_eq!(m.objs.signal_pins, fresh.objs.signal_pins);
    assert_eq!(m.pin_c2, fresh.pin_c2);
    // The cell is the 10 wide one now, with the pin of that master.
    let i = obj(&m, "b");
    assert_eq!(m.objs.size(i, Orient::N), (10, 4));
    assert_eq!(m.pin_c2[m.obj_pins.row(i)[0] as usize], [6, 2]);
}

/// The object columns of `m`, for an exact comparison.
#[allow(clippy::type_complexity, reason = "a tuple of the columns")]
fn columns(
    m: &sc_place::PlaceModel,
) -> (
    Vec<ObjSrc>,
    Vec<String>,
    Vec<i32>,
    Vec<i32>,
    Vec<bool>,
    Vec<bool>,
    Vec<u32>,
    Vec<Point>,
    Vec<Orient>,
) {
    let o = &m.objs;
    (
        o.src.clone(),
        o.name.iter().map(ToString::to_string).collect(),
        o.w.clone(),
        o.h.clone(),
        o.movable.clone(),
        o.multi_row.clone(),
        o.signal_pins.clone(),
        o.at.clone(),
        o.orient.clone(),
    )
}

/// `insert_insts` adds two cells made after the build where a new build has them (after the
/// instances in ID order, before the port), with their pin slots, and keeps the pins of the nets
/// on their objects; `remove_insts` gives the model of the build back, bit for bit. A mutation
/// that leaves out the renumbering of the pins of the port, or appends the objects after the
/// port, fails it.
#[test]
fn inserted_cells_are_where_a_new_build_has_them_and_their_removal_restores_the_build() {
    let mut db = design(&one_cell());
    add_port(
        &mut db,
        "clk",
        Some((
            Point { x: 50, y: 7 },
            Rect {
                lo: Point { x: -1, y: 0 },
                hi: Point { x: 3, y: 2 },
            },
            Orient::N,
        )),
    );
    let (mut m, _) = model(&db);
    let ports = m.port_pins();
    let before = m.clone();
    let b = inst(&db, "b");
    let master = *db.snapshot().design.insts.master.get(b.raw());
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let mut new = Vec::new();
    for (name, x) in [("c", 30), ("d", 34)] {
        let c = t.add_inst(craft_db::ROOT_SCOPE, name, top, master).unwrap();
        let pin = t.add_pin(c, "p0").unwrap();
        t.connect(pin, Some(craft_core::id::NetId::new(0))).unwrap();
        t.place(c, Point { x, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
        new.push((c, std::sync::Arc::<str>::from(name)));
    }
    let _ = t.commit("buffers");
    let (c, d) = (new[0].0, new[1].0);
    // In the other order: the objects follow the IDs.
    let added = m
        .insert_insts(&db.snapshot(), &[new[1].clone(), new[0].clone()], &ports)
        .unwrap();
    let (fresh, _) = model(&db);
    assert_eq!(columns(&m), columns(&fresh));
    assert_eq!(added, [obj(&fresh, "c"), obj(&fresh, "d")]);
    assert_eq!(m.obj_of(c), Some(added[0]));
    assert_eq!(m.obj_of(d), Some(added[1]));
    for &o in &added {
        let slots = m.obj_pins.row(o);
        assert_eq!(slots.len(), 1);
        assert_eq!(
            m.pin_c2[slots[0] as usize],
            fresh.pin_c2[fresh.obj_pins.row(o)[0] as usize]
        );
    }
    // The pins of the build sit on the same objects as in the new build (which also has the
    // pins of `c` and `d` on the net).
    let srcs = |mm: &sc_place::PlaceModel| -> Vec<ObjSrc> {
        mm.nets
            .row(0)
            .iter()
            .map(|p| mm.objs.src[p.obj as usize])
            .collect()
    };
    let mut want = srcs(&fresh);
    want.retain(|s| *s != ObjSrc::Inst(c) && *s != ObjSrc::Inst(d));
    assert_eq!(srcs(&m), want);
    assert_eq!(srcs(&m).len(), 3);
    // Inserting them again adds nothing and changes nothing.
    assert_eq!(
        m.insert_insts(&db.snapshot(), &new, &ports).unwrap(),
        Vec::<usize>::new()
    );
    assert_eq!(columns(&m), columns(&fresh));
    m.remove_insts(&[c, d], &ports);
    assert_eq!(columns(&m), columns(&before));
    assert_eq!(m.nets, before.nets);
    assert_eq!(m.obj_pins, before.obj_pins);
    assert_eq!(m.pin_c2, before.pin_c2);
    assert_eq!(m.pin_origin, before.pin_origin);
    assert_eq!(m.obj_of(c), None);
    assert_eq!(m.obj_of(d), None);
}
