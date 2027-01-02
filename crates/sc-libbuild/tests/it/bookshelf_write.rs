//! Tests of the Bookshelf writer of `sc-io`. They build the synthetic library, and `sc-io` may
//! not depend on this crate, so they live here.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::format_push_string,
    reason = "tests"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_db::library::model::{MasterClass, Shape};
use craft_db::{Db, Design, LibSet, LoadedLib, MasterRef, PlaceStatus};
use craft_format::coverage::Support;
use proptest::prelude::*;
use sc_bookshelf::{
    Bookshelf, CONSTRUCTS, Masters, masters, read_nets, read_nodes, read_pl, read_scl,
};
use sc_io::bookshelf::{FileNames, WRITTEN, Written, load, site_size, write};
use sc_libbuild::{SyntheticKnobs, build_synthetic, source};

const NODES: &str = "UCLA nodes 1.0\nNumNodes : 4\nNumTerminals : 2\n\
    \ta0\t12\t16\n\ta1\t8\t16\n\tp0\t2\t2\tterminal\n\tp1\t2\t2\tterminal_NI\n";
const NETS: &str = "UCLA nets 1.0\nNumNets : 2\nNumPins : 5\n\
    NetDegree : 3 n0\n\ta0 O : 1 -1\n\ta1 I : -1 2\n\tp0 B : 0 0\n\
    NetDegree : 2 n1\n\ta1 O\n\tp1 I : 0 0\n";
const PL: &str = "UCLA pl 1.0\na0 0 0 : N\na1 12 16 : FS\n\
    p0 3 3 : N /FIXED\np1 20 20 : N /FIXED_NI\n";
const SCL: &str = "UCLA scl 1.0\nNumRows : 2\n\
    CoreRow Horizontal\n Coordinate : 0\n Height : 16\n Sitewidth : 1\n Sitespacing : 1\n\
    \x20SubrowOrigin : 0 NumSites : 24\nEnd\n\
    CoreRow Horizontal\n Coordinate : 16\n Height : 16\n Sitewidth : 1\n Sitespacing : 1\n\
    \x20SubrowOrigin : 0 NumSites : 24\nEnd\n";

/// Every kind of node, rotated fixed nodes, a half-unit pin offset and a pin without offset.
const RICH_NODES: &str = "UCLA nodes 1.0\nNumNodes : 6\nNumTerminals : 3\n\
    \tc0\t12\t16\n\tc1\t8\t16\n\tc2\t4\t6\n\tt0\t4\t6\tterminal\n\tt1\t6\t4\tterminal\n\
    \tn0\t2\t2\tterminal_NI\n";
const RICH_NETS: &str = "UCLA nets 1.0\nNumNets : 3\nNumPins : 9\n\
    NetDegree : 4 x\n\tc0 O : 1.5 -1\n\tc1 I : -1 2\n\tt0 B : 0 0\n\tc2 I\n\
    NetDegree : 3 y\n\tc1 O : 0 0\n\tt1 I : 0.5 0\n\tn0 I : 0 0\n\
    NetDegree : 2 z\n\tc2 O : 2 3\n\tc0 I : 0 0\n";
const RICH_PL: &str = "UCLA pl 1.0\nc0 0 0 : N\nc1 12 16 : FS\nc2 6.5 0 : FN /FIXED\n\
    t0 30 0 : E /FIXED\nt1 30 10 : W /FIXED\nn0 20 20 : FW /FIXED_NI\n";

fn files() -> FileNames {
    FileNames {
        nodes: "a.nodes".to_owned(),
        nets: "a.nets".to_owned(),
        pl: "a.pl".to_owned(),
        scl: "a.scl".to_owned(),
    }
}

fn parse(w: &Written) -> Bookshelf {
    design(&w.nodes, &w.nets, &w.pl, &w.scl)
}

fn design(nodes: &str, nets: &str, pl: &str, scl: &str) -> Bookshelf {
    Bookshelf {
        nodes: read_nodes(nodes.as_bytes(), "a.nodes").unwrap().0,
        nets: read_nets(nets.as_bytes(), "a.nets").unwrap().0,
        places: read_pl(pl.as_bytes(), "a.pl").unwrap().0,
        rows: read_scl(scl.as_bytes(), "a.scl").unwrap().0,
    }
}

fn libs(b: &Bookshelf, m: &Masters, scale: u32) -> LibSet {
    let site = site_size(b).unwrap().unwrap_or((1.0, 1.0));
    let knobs = SyntheticKnobs {
        scale,
        ..SyntheticKnobs::default()
    };
    let built = build_synthetic(&source("b", m, site), &[], &knobs, "t").unwrap();
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "b.sclib".to_owned(),
            digest: built.digest,
            library: Arc::new(built.library),
        }],
    )
    .unwrap()
}

/// Read, group masters, build the library and load.
fn loaded(b: &Bookshelf, scale: u32) -> Design {
    let m = masters(b).unwrap();
    let l = libs(b, &m, scale);
    let mut db = Db::new();
    let mut t = db.begin();
    load(b, &m, l, "top", &mut t).unwrap();
    let _ = t.commit("load");
    db.snapshot().design
}

fn tiny() -> Bookshelf {
    design(NODES, NETS, PL, SCL)
}

fn rich() -> Bookshelf {
    design(RICH_NODES, RICH_NETS, RICH_PL, SCL)
}

fn code(r: Result<Written, craft_api::diag::Diagnostic>) -> String {
    r.unwrap_err().code().as_str().to_owned()
}

#[test]
fn write_is_stable() {
    for (b, scale) in [(tiny(), 1), (rich(), 2)] {
        let first = write(&loaded(&b, scale), &files()).unwrap();
        let second = write(&loaded(&parse(&first), scale), &files()).unwrap();
        assert_eq!(first, second);
    }
}

#[test]
fn round_trip_pin_order() {
    for (b, scale) in [(tiny(), 1), (rich(), 2)] {
        let d1 = loaded(&b, scale);
        let w = write(&d1, &files()).unwrap();
        let d2 = loaded(&parse(&w), scale);
        assert!(d1.content_eq(&d2), "{w:?}");
        // The synthetic library digest is part of the comparison, and equal on its own.
        let digest = |d: &Design| d.libs.as_ref().unwrap().libs[0].digest;
        assert_eq!(digest(&d1), digest(&d2));
    }
}

#[test]
fn round_trip_keeps_fixed_and_rotated_nodes() {
    let d1 = loaded(&rich(), 2);
    let w = write(&d1, &files()).unwrap();
    assert!(w.pl.contains("t0\t30\t0 : E /FIXED\n"), "{}", w.pl);
    assert!(w.pl.contains("n0\t20\t20 : FW /FIXED_NI\n"), "{}", w.pl);
    assert!(w.pl.contains("c2\t6.5\t0 : FN /FIXED\n"), "{}", w.pl);
    assert!(w.nodes.contains("\tt1\t6\t4\tterminal\n"));
    assert!(w.nodes.contains("\tn0\t2\t2\tterminal_NI\n"));
    assert!(w.nodes.contains("NumTerminals : 3"));
    let d2 = loaded(&parse(&w), 2);
    assert_eq!(*d2.insts.orient.get(3), Orient::E);
    assert_eq!(*d2.insts.status.get(2), PlaceStatus::Fixed);
    assert_eq!(*d2.insts.status.get(0), PlaceStatus::Placed);
    assert!(d1.content_eq(&d2));
}

#[test]
fn aux_lists_the_names() {
    let w = write(&loaded(&tiny(), 1), &files()).unwrap();
    assert_eq!(w.aux, "RowBasedPlacement : a.nodes a.nets a.pl a.scl\n");
    assert!(w.scl.contains("Siteorient : 1") && w.scl.contains("Sitesymmetry : 1"));
    assert!(w.scl.contains("NumRows : 2"));
}

#[test]
fn writer_orders_pins_numerically() {
    let mut nets = String::from("UCLA nets 1.0\nNumNets : 1\nNumPins : 12\nNetDegree : 12 n\n");
    for t in 0..12 {
        nets.push_str(&format!("\ta I : {t} 0\n"));
    }
    let b = design(
        "UCLA nodes 1.0\nNumNodes : 1\nNumTerminals : 0\na 40 4\n",
        &nets,
        "UCLA pl 1.0\na 0 0 : N\n",
        SCL,
    );
    let d = loaded(&b, 1);
    // The library lists p0 p1 p10 p11 p2 ... and the net holds the pins in that order.
    let w = write(&d, &files()).unwrap();
    let xs: Vec<String> = w
        .nets
        .lines()
        .filter(|l| l.starts_with("\ta "))
        .map(|l| l.split_whitespace().nth(3).unwrap().to_owned())
        .collect();
    // The offsets are the original ones: pin p<i> had x offset i.
    let want: Vec<String> = (0..12).map(|i| i.to_string()).collect();
    assert_eq!(xs, want);
    let d2 = loaded(&parse(&w), 1);
    assert!(d.content_eq(&d2));
}

#[test]
fn dbu_not_decimal() {
    let d = loaded(&tiny(), 3);
    assert_eq!(code(write(&d, &files())), "BKS0201");
}

#[test]
fn flatness_is_checked_before_the_decimal() {
    let b = tiny();
    let m = masters(&b).unwrap();
    let l = libs(&b, &m, 3);
    let mut db = Db::new();
    let mut t = db.begin();
    load(&b, &m, l, "top", &mut t).unwrap();
    let _ = t.commit("load");
    let mut t = db.begin();
    t.add_module("sub");
    let _ = t.commit("sub");
    fails(&db.snapshot().design, "BKS0204", "2 modules");
}

#[test]
fn constant_net_pins_rejected() {
    let b = tiny();
    let m = masters(&b).unwrap();
    let l = libs(&b, &m, 1);
    let mut db = Db::new();
    let mut t = db.begin();
    load(&b, &m, l, "top", &mut t).unwrap();
    let _ = t.commit("load");
    let mut t = db.begin();
    t.set_net_constant(craft_core::id::NetId::new(0), Some(true))
        .unwrap();
    let _ = t.commit("tie");
    let e = write(&db.snapshot().design, &files()).unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0205");
    assert!(e.message.contains("n0") && e.message.contains("tie cell"));
}

#[test]
fn constant_net_without_pins_is_skipped() {
    let b = tiny();
    let m = masters(&b).unwrap();
    let l = libs(&b, &m, 1);
    let mut db = Db::new();
    let mut t = db.begin();
    load(&b, &m, l, "top", &mut t).unwrap();
    let _ = t.commit("load");
    let mut t = db.begin();
    t.add_const_net(craft_core::id::ModuleId::new(0), false)
        .unwrap();
    let _ = t.commit("const");
    let w = write(&db.snapshot().design, &files()).unwrap();
    assert!(w.nets.contains("NumNets : 2"));
}

/// A loaded tiny design, edited by `f` in a second transaction.
fn edited(f: impl FnOnce(&mut craft_db::Txn<'_>, craft_core::id::ModuleId, &LibSet)) -> Design {
    let b = tiny();
    let m = masters(&b).unwrap();
    let l = libs(&b, &m, 1);
    let mut db = Db::new();
    let mut t = db.begin();
    load(&b, &m, l, "top", &mut t).unwrap();
    let _ = t.commit("load");
    let mut t = db.begin();
    let top = t.design().top.unwrap();
    let set = t.design().libs.clone().unwrap();
    f(&mut t, top, &set);
    let _ = t.commit("edit");
    db.snapshot().design
}

fn fails(d: &Design, want: &str, text: &str) {
    let e = write(d, &files()).unwrap_err();
    assert_eq!(e.code().as_str(), want, "{}", e.message);
    assert!(e.message.contains(text), "{}", e.message);
}

#[test]
fn not_flat_branches() {
    use craft_db::PortDir;
    let d = edited(|t, top, _| {
        t.add_port(top, "x", None, PortDir::Input).unwrap();
    });
    fails(&d, "BKS0204", "ports");
    let d = edited(|t, top, _| {
        t.add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(top))
            .unwrap();
    });
    fails(&d, "BKS0204", "instance of a module");
    let d = edited(|t, _, set| {
        let sub = t.add_module("sub");
        t.add_inst(
            craft_db::ROOT_SCOPE,
            "u",
            sub,
            MasterRef::LibCell(set.cell("m0").unwrap()),
        )
        .unwrap();
    });
    fails(&d, "BKS0204", "not in the top module");
    let d = edited(|t, _, _| {
        t.add_module("sub");
    });
    fails(&d, "BKS0204", "2 modules");
    let d = edited(|t, _, _| t.set_top(None).unwrap());
    fails(&d, "BKS0204", "no top module");
}

#[test]
fn no_library_set() {
    fails(&Design::new(), "BKS0208", "library set");
}

#[test]
fn unwritable_rows() {
    let row = |site: &'static str, step: Point| {
        edited(move |t, _, _| {
            t.add_row("r", site, Point { x: 0, y: 32 }, Orient::N, 4, step);
        })
    };
    fails(&row("core", Point { x: 0, y: 1 }), "BKS0209", "vertical");
    fails(&row("core", Point { x: 1, y: 1 }), "BKS0209", "step (1, 1)");
    fails(
        &row("core", Point { x: -1, y: 0 }),
        "BKS0209",
        "step (-1, 0)",
    );
    fails(&row("nosuch", Point { x: 1, y: 0 }), "BKS0209", "nosuch");
}

/// #147: a row of one site stores no step, so a step that looks vertical still writes, and the
/// spacing is the site width.
#[test]
fn one_site_row_spacing_is_the_site_width() {
    let d = edited(|t, _, _| {
        t.add_row(
            "r",
            "core",
            Point { x: 0, y: 32 },
            Orient::N,
            1,
            Point { x: 0, y: 1 },
        );
    });
    let w = write(&d, &files()).unwrap();
    let rows: Vec<_> = w.scl.match_indices("NumSites : 1\n").collect();
    assert_eq!(rows.len(), 1, "{}", w.scl);
    let width = w
        .scl
        .lines()
        .rfind(|l| l.trim().starts_with("Sitewidth"))
        .unwrap()
        .split(':')
        .nth(1)
        .unwrap()
        .trim()
        .to_owned();
    assert!(
        w.scl
            .contains(&format!("Sitespacing : {width}\n Siteorient : 1\n Sitesymmetry : 1\n SubrowOrigin : 0 NumSites : 1")),
        "{}",
        w.scl
    );
}

/// #147: the spacing of a one-site row is not kept. The loader says so in one folded note, the
/// row is one site width long, and reading what the writer gives is `content_eq`.
#[test]
fn one_site_row_with_other_spacing_round_trips() {
    let scl = "UCLA scl 1.0\nNumRows : 2\n\
        CoreRow Horizontal\n Coordinate : 0\n Height : 16\n Sitewidth : 1\n Sitespacing : 1\n\
        \x20SubrowOrigin : 0 NumSites : 24\nEnd\n\
        CoreRow Horizontal\n Coordinate : 16\n Height : 16\n Sitewidth : 1\n Sitespacing : 2\n\
        \x20SubrowOrigin : 0 NumSites : 1\nEnd\n";
    let b = design(NODES, NETS, PL, scl);
    let m = masters(&b).unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    let (_, diags) = load(&b, &m, libs(&b, &m, 1), "top", &mut t).unwrap();
    let _ = t.commit("load");
    let notes: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "BKS0119")
        .collect();
    assert_eq!(notes.len(), 1, "{diags:?}");
    assert_eq!(notes[0].severity(), craft_api::diag::Severity::Note);
    assert!(
        notes[0].message.starts_with("1 rows of one site"),
        "{}",
        notes[0].message
    );
    let d1 = db.snapshot().design;
    assert_eq!(*d1.rows.step.get(1), Point { x: 0, y: 0 });
    assert_eq!(
        d1.die,
        Some(Rect::new(Point { x: 0, y: 0 }, Point { x: 24, y: 32 }))
    );
    let w = write(&d1, &files()).unwrap();
    assert!(
        w.scl.contains(
            "Sitespacing : 1\n Siteorient : 1\n Sitesymmetry : 1\n SubrowOrigin : 0 NumSites : 1"
        ),
        "{}",
        w.scl
    );
    // No spacing differs now, so reading the output gives no note.
    let b2 = parse(&w);
    let m2 = masters(&b2).unwrap();
    let mut db2 = Db::new();
    let mut t2 = db2.begin();
    let (_, diags2) = load(&b2, &m2, libs(&b2, &m2, 1), "top", &mut t2).unwrap();
    let _ = t2.commit("load");
    assert!(
        diags2.iter().all(|d| d.code().as_str() != "BKS0119"),
        "{diags2:?}"
    );
    assert!(d1.content_eq(&db2.snapshot().design));
}

#[test]
fn pin_not_on_master() {
    let d = edited(|t, _, _| {
        let u = craft_core::id::InstId::new(0);
        let n = t
            .add_net(craft_db::ROOT_SCOPE, "extra", t.design().top.unwrap())
            .unwrap();
        let p = t.add_pin(u, "zz").unwrap();
        t.connect(p, Some(n)).unwrap();
    });
    fails(&d, "BKS0210", "connects pin name `zz` on instance `a0`");
}

#[test]
fn names_that_cannot_be_written() {
    let bad = ["", "a b", "a\tb", "#x", "a#b", "a:b", "a\u{1}b", "a\u{7f}b"];
    for name in bad {
        let d = edited(|t, top, set| {
            t.add_inst(
                craft_db::ROOT_SCOPE,
                name,
                top,
                MasterRef::LibCell(set.cell("m0").unwrap()),
            )
            .unwrap();
        });
        fails(&d, "BKS0211", &format!("instance name `{name}`"));
        let d = edited(|t, top, _| {
            t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap();
        });
        fails(&d, "BKS0211", &format!("net name `{name}`"));
    }
}

#[test]
fn unplaced_instances_give_one_note() {
    let d = edited(|t, _, _| {
        for i in 0..2 {
            t.place(
                craft_core::id::InstId::new(i),
                Point { x: 1, y: 2 },
                Orient::N,
                PlaceStatus::Unplaced,
            )
            .unwrap();
        }
    });
    let w = write(&d, &files()).unwrap();
    assert_eq!(w.notes.len(), 1);
    assert_eq!(w.notes[0].code().as_str(), "BKS0206");
    assert_eq!(w.notes[0].severity(), craft_api::diag::Severity::Note);
    assert!(w.notes[0].message.contains('2'), "{}", w.notes[0].message);
    // The position of an unplaced instance is (0, 0) with N, whatever the call said.
    assert!(w.pl.contains("a0\t0\t0 : N\n"), "{}", w.pl);
    // One instance reads in the singular.
    let d = edited(|t, _, _| {
        t.place(
            craft_core::id::InstId::new(0),
            Point { x: 1, y: 2 },
            Orient::N,
            PlaceStatus::Unplaced,
        )
        .unwrap();
    });
    let w = write(&d, &files()).unwrap();
    assert!(w.notes[0].message.starts_with("1 instance written"));
    // A placed design gives no note.
    let w = write(&loaded(&tiny(), 1), &files()).unwrap();
    assert_eq!(w.notes, Vec::new());
}

#[test]
fn rows_and_pins_without_a_bookshelf_form_give_one_note() {
    // A row that is not N: the file has no row orientation.
    let d = edited(|t, _, set| {
        let site = set.sites()[0].name.clone();
        t.add_row(
            "r2",
            &site,
            Point { x: 0, y: 32 },
            Orient::FS,
            24,
            Point { x: 1, y: 0 },
        );
    });
    let w = write(&d, &files()).unwrap();
    assert_eq!(w.notes.len(), 1, "{:?}", w.notes);
    assert_eq!(w.notes[0].code().as_str(), "BKS0212");
    assert_eq!(w.notes[0].severity(), craft_api::diag::Severity::Note);
    assert!(
        w.notes[0]
            .message
            .starts_with("1 row with an orientation other than N"),
        "{}",
        w.notes[0].message
    );
    assert!(
        !w.notes[0].message.contains("pin"),
        "{}",
        w.notes[0].message
    );
    // Internal pins: written as B, counted per net pin.
    let b = tiny();
    let m = masters(&b).unwrap();
    let mut src = source("b", &m, site_size(&b).unwrap().unwrap());
    for master in &mut src.masters {
        for p in &mut master.pins {
            p.direction = craft_db::library::model::PinDirection::Internal;
        }
    }
    let built = build_synthetic(&src, &[], &SyntheticKnobs::default(), "t").unwrap();
    let l = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "b.sclib".to_owned(),
            digest: built.digest,
            library: Arc::new(built.library),
        }],
    )
    .unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    load(&b, &m, l, "top", &mut t).unwrap();
    let _ = t.commit("load");
    let w = write(&db.snapshot().design, &files()).unwrap();
    assert_eq!(w.notes.len(), 1, "{:?}", w.notes);
    assert_eq!(w.notes[0].code().as_str(), "BKS0212");
    assert!(
        w.notes[0]
            .message
            .starts_with("5 net pins with direction internal"),
        "{}",
        w.notes[0].message
    );
    // Neither: no note.
    let w = write(&loaded(&tiny(), 1), &files()).unwrap();
    assert_eq!(w.notes, Vec::new());
}

#[test]
fn fixed_kinds_need_fixed_status() {
    // p0 is a terminal (instance 2), p1 a terminal_NI (instance 3).
    for (i, status) in [
        (2, PlaceStatus::Placed),
        (3, PlaceStatus::Placed),
        (2, PlaceStatus::Unplaced),
    ] {
        let want = format!(
            "`{}` is a terminal but its status is {status:?}",
            ["", "", "p0", "p1"][i as usize]
        );
        let d = edited(|t, _, _| {
            t.place(
                craft_core::id::InstId::new(i),
                Point { x: 1, y: 1 },
                Orient::N,
                status,
            )
            .unwrap();
        });
        fails(&d, "BKS0207", &want);
    }
}

/// A library built by hand: one cell with named pins and shapes of several rectangles.
fn lef_like(shapes_a: Vec<Rect>, shapes_y: Vec<Rect>) -> Design {
    let m = Masters {
        masters: vec![sc_bookshelf::NodeMaster {
            size: (1.38, 2.72),
            kind: sc_bookshelf::NodeKind::Movable,
            pins: vec![
                (sc_bookshelf::PinDir::In, (0.0, 0.0)),
                (sc_bookshelf::PinDir::Out, (0.0, 0.0)),
            ],
        }],
        of_node: vec![0],
        pin_of: vec![],
    };
    let knobs = SyntheticKnobs {
        scale: 1000,
        ..SyntheticKnobs::default()
    };
    let mut built = build_synthetic(&source("b", &m, (0.46, 2.72)), &[], &knobs, "t").unwrap();
    let cell = &mut built.library.masters[0];
    assert_eq!(cell.class, MasterClass::Core);
    "A".clone_into(&mut cell.pins[0].name);
    "Y".clone_into(&mut cell.pins[1].name);
    let layer = cell.pins[0]
        .shapes
        .first()
        .map_or(craft_core::id::LayerId::new(0), |s| s.layer);
    cell.pins[0].shapes = shapes_a
        .into_iter()
        .map(|rect| Shape {
            mask: None,
            layer,
            rect,
        })
        .collect();
    cell.pins[1].shapes = shapes_y
        .into_iter()
        .map(|rect| Shape {
            mask: None,
            layer,
            rect,
        })
        .collect();
    let set = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "b.sclib".to_owned(),
            digest: built.digest,
            library: Arc::new(built.library),
        }],
    )
    .unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(set.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let cell = set.cell("m0").unwrap();
    let u = t
        .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(cell))
        .unwrap();
    t.place(u, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let net = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
    for port in ["Y", "A"] {
        let p = t.add_pin(u, port).unwrap();
        t.connect(p, Some(net)).unwrap();
    }
    t.add_row(
        "0",
        "core",
        Point { x: 0, y: 0 },
        Orient::N,
        10,
        Point { x: 460, y: 0 },
    );
    let _ = t.commit("hand");
    db.snapshot().design
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

#[test]
fn writes_lef_library_offsets() {
    // The cell is 1380 x 2720 DBU: its centre is (690, 1360).
    let d = lef_like(
        vec![rect(100, 200, 501, 600), rect(100, 200, 300, 900)],
        vec![rect(1000, 2000, 1200, 2400)],
    );
    let w = write(&d, &files()).unwrap();
    // A: the box is (100,200)-(501,900), centre (300.5, 550): offset (-389.5, -810) DBU.
    // Y: centre (1100, 2200): offset (410, 840) DBU. The pins are in name order.
    // The names are not p<i>: they sort by name, so A comes before Y.
    assert!(
        w.nets
            .contains("\tu I : -0.3895 -0.81\n\tu O : 0.41 0.84\n"),
        "{}",
        w.nets
    );
    assert!(w.nodes.contains("\tu\t1.38\t2.72\n"));
    assert!(w.scl.contains("Sitewidth : 0.46") && w.scl.contains("Sitespacing : 0.46"));
    assert!(w.scl.contains("Height : 2.72"));
}

#[test]
fn pin_without_shapes_rejected() {
    let d = lef_like(vec![], vec![rect(0, 0, 1, 1)]);
    let e = write(&d, &files()).unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0202");
    assert!(e.message.contains("m0"));
}

/// The Supported rows that a text of the files uses.
fn rows_in(w: &Written) -> BTreeSet<(&'static str, &'static str)> {
    let texts = [
        ("aux", &w.aux),
        ("nodes", &w.nodes),
        ("nets", &w.nets),
        ("pl", &w.pl),
        ("scl", &w.scl),
    ];
    let mut met = BTreeSet::new();
    for c in CONSTRUCTS
        .iter()
        .filter(|c| c.support == Support::Supported)
    {
        let Some((_, text)) = texts.iter().find(|(ctx, _)| *ctx == c.context) else {
            continue;
        };
        let words = |l: &str| l.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let lines: Vec<Vec<String>> = text.lines().map(words).collect();
        let any = |f: &dyn Fn(&[String]) -> bool| lines.iter().any(|l| f(l));
        let has = |k: &str| any(&|l: &[String]| l.iter().any(|t| t == k));
        let used = match (c.context, c.name) {
            (_, n) if n.starts_with("UCLA ") => text.starts_with(n),
            ("nodes", "node_line") => any(&|l| {
                l.len() >= 3
                    && l[0] != "NumNodes"
                    && l[0] != "NumTerminals"
                    && !l[0].starts_with("UCLA")
            }),
            ("nets", "pin_line") => any(&|l| {
                l.len() >= 2
                    && l[2 - 1].len() == 1
                    && l[0] != "NetDegree"
                    && !l[0].starts_with("UCLA")
            }),
            ("pl", "position_line") => any(&|l| l.len() >= 5 && l[3] == ":"),
            ("aux", n) if n.starts_with('.') => {
                lines.iter().any(|l| l.iter().any(|t| t.ends_with(n)))
            }
            (_, n) => has(n),
        };
        if used {
            met.insert((c.context, c.name));
        }
    }
    met
}

#[test]
fn writer_emits_written_rows() {
    // A design that uses every feature: all orientations, both fixed kinds, every direction.
    let mut nodes = String::from("UCLA nodes 1.0\nNumNodes : 10\nNumTerminals : 2\n");
    let mut pl = String::from("UCLA pl 1.0\n");
    for (i, o) in ["N", "S", "E", "W", "FN", "FS", "FE", "FW"]
        .iter()
        .enumerate()
    {
        nodes.push_str(&format!("\tc{i}\t4\t4\n"));
        pl.push_str(&format!("c{i} {} 0 : {o}\n", i * 4));
    }
    nodes.push_str("\tt\t4\t4\tterminal\n\tn\t4\t4\tterminal_NI\n");
    pl.push_str("t 40 0 : N /FIXED\nn 44 0 : N /FIXED_NI\n");
    let nets = "UCLA nets 1.0\nNumNets : 1\nNumPins : 3\nNetDegree : 3 x\n\
        \tc0 I : 0 0\n\tc1 O : 1 1\n\tc2 B : 0 0\n";
    let b = design(&nodes, nets, &pl, SCL);
    let w = write(&loaded(&b, 1), &files()).unwrap();
    // The output reads back without a warning that the writer causes.
    let back = parse(&w);
    assert_eq!(back.nodes.len(), 10);
    let met = rows_in(&w);
    let written: BTreeSet<(&str, &str)> = WRITTEN.iter().copied().collect();
    assert_eq!(met, written);
    // The writer also emits Siteorient and Sitesymmetry, which the reader ignores with a note.
    assert!(w.scl.contains("Siteorient") && w.scl.contains("Sitesymmetry"));
    // It never emits `.wts` or `/PLACED`.
    assert!(!w.aux.contains(".wts") && !w.pl.contains("/PLACED"));
    // Every row listed is Supported in the table.
    for (ctx, name) in WRITTEN {
        let c = craft_format::coverage::lookup(CONSTRUCTS, ctx, name).unwrap();
        assert_eq!(c.support, Support::Supported, "{ctx} {name}");
    }
}

/// A generated benchmark: sizes, nodes, nets with pins, positions and rows. Lengths are
/// multiples of one half, so the scale is 2.
#[derive(Debug, Clone)]
struct Spec {
    nodes: Vec<(u32, u32, u8)>,
    nets: Vec<Vec<(usize, u8, i32, i32)>>,
    places: Vec<(i32, i32, u8)>,
    rows: u32,
}

fn spec() -> impl Strategy<Value = Spec> {
    (1usize..8).prop_flat_map(|n| {
        (
            proptest::collection::vec((1u32..20, 1u32..20, 0u8..3), n),
            proptest::collection::vec(
                proptest::collection::vec((0..n, 0u8..3, -10i32..10, -10i32..10), 0..14),
                0..6,
            ),
            proptest::collection::vec((-40i32..400, -40i32..400, 0u8..8), n),
            1u32..4,
        )
            .prop_map(|(nodes, nets, places, rows)| Spec {
                nodes,
                nets,
                places,
                rows,
            })
    })
}

fn text(s: &Spec) -> Bookshelf {
    let half = |v: i32| format!("{}", f64::from(v) / 2.0);
    let terminals = s.nodes.iter().filter(|n| n.2 != 0).count();
    let mut nodes = format!(
        "UCLA nodes 1.0\nNumNodes : {}\nNumTerminals : {terminals}\n",
        s.nodes.len()
    );
    let mut pl = String::from("UCLA pl 1.0\n");
    let orients = ["N", "S", "E", "W", "FN", "FS", "FE", "FW"];
    for (i, ((w, h, k), (x, y, o))) in s.nodes.iter().zip(&s.places).enumerate() {
        // Even sizes in half units keep the cell centre on a whole database unit.
        let kind = ["", "\tterminal", "\tterminal_NI"][usize::from(*k)];
        let _ = writeln!(nodes, "\tn{i}\t{w}\t{h}{kind}");
        let fixed = ["", " /FIXED", " /FIXED_NI"][usize::from(*k)];
        let _ = writeln!(
            pl,
            "n{i} {} {} : {}{fixed}",
            half(*x),
            half(*y),
            orients[usize::from(*o)]
        );
    }
    let pins: usize = s.nets.iter().map(Vec::len).sum();
    let mut nets = format!(
        "UCLA nets 1.0\nNumNets : {}\nNumPins : {pins}\n",
        s.nets.len()
    );
    for (i, net) in s.nets.iter().enumerate() {
        let _ = writeln!(nets, "NetDegree : {} net{i}", net.len());
        for (n, d, ox, oy) in net {
            let _ = writeln!(
                nets,
                "\tn{n} {} : {} {}",
                ["I", "O", "B"][usize::from(*d)],
                half(*ox),
                half(*oy)
            );
        }
    }
    let mut scl = format!("UCLA scl 1.0\nNumRows : {}\n", s.rows);
    for r in 0..s.rows {
        let _ = write!(
            scl,
            "CoreRow Horizontal\n Coordinate : {}\n Height : 2\n Sitewidth : 0.5\n \
             Sitespacing : 0.5\n SubrowOrigin : 0 NumSites : 100\nEnd\n",
            r * 2
        );
    }
    design(&nodes, &nets, &pl, &scl)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn random_benchmarks_round_trip(s in spec()) {
        let b = text(&s);
        let d1 = loaded(&b, 2);
        let w = write(&d1, &files()).unwrap();
        let d2 = loaded(&parse(&w), 2);
        prop_assert!(d1.content_eq(&d2), "{:?}", w);
        let again = write(&d2, &files()).unwrap();
        prop_assert_eq!(w, again);
    }
}

/// Round trip of an ISPD 2005 benchmark. Run in `nix develop .#bench` with
/// `cargo nextest run -p sc-libbuild --run-ignored only adaptec1`.
#[test]
#[ignore = "needs SC_ISPD2005"]
fn adaptec1_round_trips() {
    let dir = std::path::PathBuf::from(std::env::var_os("SC_ISPD2005").unwrap()).join("adaptec1");
    let read = |ext: &str| std::fs::read_to_string(dir.join(format!("adaptec1.{ext}"))).unwrap();
    let b = design(&read("nodes"), &read("nets"), &read("pl"), &read("scl"));
    let d1 = loaded(&b, 1);
    let w = write(&d1, &files()).unwrap();
    let d2 = loaded(&parse(&w), 1);
    assert!(d1.content_eq(&d2));
    assert_eq!(w, write(&d2, &files()).unwrap());
    println!(
        "adaptec1: {} nodes, {} nets, nets file {} bytes",
        b.nodes.len(),
        b.nets.len(),
        w.nets.len()
    );
}
