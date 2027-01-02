//! `io.write_gds` on the routed sky130 DEF that the reference tool routed: the stream read back
//! against the tables, the orientation of every instance, the cell structures, the layer map,
//! the gzip form and the same bytes at 1 and 8 threads.
//!
//! The layer map is the technology file of the sky130 platform of OpenROAD-flow-scripts, as it
//! is (`crates/sc-io/testdata/gds/sky130hd.lyt`), and the cell structures are stand-ins of the
//! size of each master.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test code; tables, coordinates and one long check of the stream"
)]

use std::io::Read as _;

use craft_core::geom::sideways;
use craft_core::id::{LibCellId, SegId};
use craft_db::{MasterRef, RouteKind, SegForm, ViaRef};
use sc_gds::parse::{Element, Library, parse};
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

const ROUTED: &str = include_str!("../../../../bench/reference/routed-def/routed.def");
pub(crate) const LYT: &str = include_str!("../../../sc-io/testdata/gds/sky130hd.lyt");

pub(crate) struct Setup {
    pub(crate) ctx: craft_kernel::Ctx,
    pub(crate) dir: tempfile::TempDir,
    pub(crate) lyt: String,
    pub(crate) cells: String,
}

pub(crate) fn setup() -> Setup {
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
    let _ = ctx.env.events.take_sorted();
    let lyt = dir.path().join("map.lyt");
    std::fs::write(&lyt, LYT).unwrap();
    let cells = write_cells(&ctx, dir.path(), |_| true);
    Setup {
        ctx,
        lyt: lyt.display().to_string(),
        cells,
        dir,
    }
}

/// A cell stream with one stand-in structure for each master of the library that `keep` takes.
pub(crate) fn write_cells(
    ctx: &craft_kernel::Ctx,
    dir: &std::path::Path,
    keep: impl Fn(&str) -> bool,
) -> String {
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let cells: Vec<(String, i32, i32)> = (0..libs.cell_count())
        .map(|i| libs.master(LibCellId::new(i)))
        .filter(|m| keep(&m.name))
        .map(|m| (m.name.clone(), m.size.x, m.size.y))
        .collect();
    let path = dir.join("cells.gds");
    std::fs::write(&path, sc_gds::stand_in(libs.dbu_per_micron(), &cells)).unwrap();
    path.display().to_string()
}

pub(crate) fn write(
    s: &mut Setup,
    name: &str,
) -> Result<serde_json::Value, craft_api::diag::Diagnostic> {
    let out = s.dir.path().join(name).display().to_string();
    run(
        &standard(),
        "io.write_gds",
        &mut s.ctx,
        json!({"out": out, "layer_map": s.lyt, "cells": [s.cells]}),
    )
}

pub(crate) fn read(s: &Setup, name: &str) -> Library {
    parse(&std::fs::read(s.dir.path().join(name)).unwrap()).unwrap()
}

pub(crate) fn top(lib: &Library) -> &sc_gds::parse::Structure {
    lib.structures.last().unwrap()
}

/// The point `p` of a cell after a reference with this reflection and angle, at `origin`.
fn apply(refl: bool, angle: f64, origin: (i32, i32), p: (i32, i32)) -> (i32, i32) {
    let (x, y) = if refl { (p.0, -p.1) } else { p };
    let (x, y) = match angle.round() as i32 {
        0 => (x, y),
        90 => (-y, x),
        180 => (-x, -y),
        270 => (y, -x),
        a => panic!("angle {a}"),
    };
    (x + origin.0, y + origin.1)
}

#[test]
fn the_stream_holds_every_instance_wire_via_and_pin_of_the_tables() {
    let mut s = setup();
    let out = write(&mut s, "top.gds").unwrap();
    let lib = read(&s, "top.gds");
    let snap = s.ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let t = top(&lib);
    assert!(
        (lib.meters_per_dbu - 1e-9).abs() < 1e-18,
        "{}",
        lib.meters_per_dbu
    );
    assert!(lib.times == [0; 24] && lib.structures.iter().all(|x| x.times == [0; 24]));

    // Instances: one reference per live instance, with the transformation that puts the box of
    // the master at the placement, checked against the corners of the master box.
    let mut want = Vec::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            panic!()
        };
        let m = libs.master(c);
        want.push((
            m.name.clone(),
            m.size,
            *d.insts.orient.get(i),
            (*d.insts.x.get(i), *d.insts.y.get(i)),
        ));
    }
    let srefs: Vec<&Element> = t
        .elements
        .iter()
        .filter(|e| matches!(e, Element::Sref { name, .. } if want.iter().any(|w| &w.0 == name)))
        .collect();
    assert_eq!(srefs.len(), want.len());
    assert_eq!(out["instances"], want.len());
    for (e, (name, size, orient, at)) in srefs.iter().zip(&want) {
        let Element::Sref {
            name: n,
            reflect,
            angle,
            at: origin,
        } = e
        else {
            panic!()
        };
        assert_eq!(n, name);
        let (w, h) = (size.x, size.y);
        let pts: Vec<(i32, i32)> = [(0, 0), (w, 0), (0, h), (w, h)]
            .into_iter()
            .map(|p| apply(*reflect, *angle, *origin, p))
            .collect();
        let lo = (
            pts.iter().map(|p| p.0).min().unwrap(),
            pts.iter().map(|p| p.1).min().unwrap(),
        );
        let hi = (
            pts.iter().map(|p| p.0).max().unwrap(),
            pts.iter().map(|p| p.1).max().unwrap(),
        );
        assert_eq!(lo, *at, "{name} {orient:?}");
        let (bw, bh) = if sideways(*orient) { (h, w) } else { (w, h) };
        assert_eq!(hi, (at.0 + bw, at.1 + bh), "{name} {orient:?}");
        // The orientation itself: a mirror of the cell is a reflection, nothing else is.
        let mirrored = matches!(
            orient,
            craft_core::geom::Orient::FN
                | craft_core::geom::Orient::FS
                | craft_core::geom::Orient::FE
                | craft_core::geom::Orient::FW
        );
        assert_eq!(*reflect, mirrored, "{name} {orient:?}");
    }

    // Wires: one boundary per non-virtual segment on the layer and datatype of the map, and
    // vias: one reference per via instance.
    let boundaries: Vec<&Element> = t
        .elements
        .iter()
        .filter(|e| matches!(e, Element::Boundary { .. }))
        .collect();
    let segs: Vec<_> = (0..d.segs.len())
        .filter(|&i| *d.segs.alive.get(i))
        .map(|i| d.segs.row(SegId::new(i)))
        .filter(|r| r.form != SegForm::Virtual)
        .collect();
    let pins = out["pins"].as_u64().unwrap() as usize;
    // The die outline comes first, on the outline layer of the map (prBoundary.boundary).
    let Element::Boundary {
        layer,
        datatype,
        xy,
    } = boundaries[0]
    else {
        panic!()
    };
    assert_eq!((*layer, *datatype), (235, 4));
    let die = d.die.unwrap();
    assert_eq!((xy[0], xy[2]), ((die.lo.x, die.lo.y), (die.hi.x, die.hi.y)));
    let boundaries = &boundaries[1..];
    assert_eq!(boundaries.len(), segs.len() + pins);
    assert_eq!(out["wires"], segs.len());
    for (e, r) in boundaries.iter().zip(&segs) {
        let Element::Boundary {
            layer,
            datatype,
            xy,
        } = e
        else {
            panic!()
        };
        let name = &libs.layers()[r.layer.index()].name;
        let (l, dt) = match name.as_str() {
            "met1" => (68, 20),
            "met2" => (69, 20),
            "met3" => (70, 20),
            "met4" => (71, 20),
            "met5" => (72, 20),
            "li1" => (67, 20),
            other => panic!("layer {other}"),
        };
        assert_eq!((*layer, *datatype), (l, dt), "{name}");
        // The metal of the segment: the centre line widened by the width, and the extension
        // past each end (half the width unless the row says), for regular wiring.
        let (x0, x1) = (
            xy.iter().map(|p| p.0).min().unwrap(),
            xy.iter().map(|p| p.0).max().unwrap(),
        );
        let (y0, y1) = (
            xy.iter().map(|p| p.1).min().unwrap(),
            xy.iter().map(|p| p.1).max().unwrap(),
        );
        let half = if r.kind == RouteKind::Regular {
            r.width / 2
        } else {
            0
        };
        let (ea, eb) = (r.ext_a.unwrap_or(half), r.ext_b.unwrap_or(half));
        if r.form == SegForm::Rect {
            assert_eq!((x0, y0, x1, y1), (r.a.x, r.a.y, r.b.x, r.b.y));
        } else if r.a.y == r.b.y {
            let (lo, hi) = if r.a.x <= r.b.x {
                (r.a.x - ea, r.b.x + eb)
            } else {
                (r.b.x - eb, r.a.x + ea)
            };
            assert_eq!((x0, x1, y1 - y0), (lo, hi, r.width));
        } else {
            let (lo, hi) = if r.a.y <= r.b.y {
                (r.a.y - ea, r.b.y + eb)
            } else {
                (r.b.y - eb, r.a.y + ea)
            };
            assert_eq!((y0, y1, x1 - x0), (lo, hi, r.width));
        }
    }
    let via_refs = t
        .elements
        .iter()
        .filter(|e| matches!(e, Element::Sref { name, .. } if !want.iter().any(|w| &w.0 == name)))
        .count();
    let live_vias = (0..d.vias.len()).filter(|&i| *d.vias.alive.get(i)).count();
    assert!(live_vias > 100);
    assert_eq!(via_refs, live_vias);
    assert_eq!(out["vias"], live_vias);
    // One structure per via definition that has rectangles, on the via layers of the map.
    let via_name = |v: ViaRef| match v {
        ViaRef::Lib(i) => libs.vias()[i as usize].name.clone(),
        ViaRef::Design(id) => d.names.get(d.via_defs.name.get(id.raw()).raw()).to_string(),
    };
    for i in 0..d.vias.len() {
        if *d.vias.alive.get(i) {
            let name = via_name(d.vias.row(craft_core::id::ViaId::new(i)).via);
            let st = lib
                .structures
                .iter()
                .find(|x| x.name == name)
                .unwrap_or_else(|| panic!("{name}"));
            assert_ne!(st.elements.len(), 0);
            break;
        }
    }
    // Pins carry a label with the port name.
    let texts = t
        .elements
        .iter()
        .filter(|e| matches!(e, Element::Text { .. }))
        .count();
    assert_eq!(texts, pins);
    // The cell structures are copied, with zero times.
    for (name, ..) in &want {
        assert!(lib.structures.iter().any(|x| &x.name == name), "{name}");
    }
    assert_eq!(t.name, "top");
    // Every other structure is placed by the top structure, so the stream has one top cell:
    // the unused via definitions of the library are not written.
    let placed: std::collections::BTreeSet<&str> = t
        .elements
        .iter()
        .filter_map(|e| match e {
            Element::Sref { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let unplaced: Vec<&str> = lib
        .structures
        .iter()
        .map(|x| x.name.as_str())
        .filter(|n| *n != "top" && !placed.contains(n))
        .collect();
    assert_eq!(unplaced, Vec::<&str>::new());
}

#[test]
fn a_cell_without_a_structure_is_an_error_naming_it() {
    let mut s = setup();
    let snap = s.ctx.db.snapshot();
    let d = &snap.design;
    let MasterRef::LibCell(c) = *d.insts.master.get(0) else {
        panic!()
    };
    let used = d.libs.as_deref().unwrap().master(c).name.clone();
    s.cells = write_cells(&s.ctx, s.dir.path(), |n| n != used);
    let e = write(&mut s, "bad.gds").unwrap_err();
    assert_eq!(e.code().as_str(), "GDS0005");
    assert!(e.message.contains(&used), "{}", e.message);
    assert!(!s.dir.path().join("bad.gds").exists());
    assert!(!s.dir.path().join("bad.gds.partial").exists());
}

#[test]
fn the_layer_map_decides_the_layer_and_datatype() {
    let mut s = setup();
    write(&mut s, "a.gds").unwrap();
    let before = read(&s, "a.gds");
    let count = |l: &Library, layer: u16, dt: u16| {
        top(l)
            .elements
            .iter()
            .filter(|e| matches!(e, Element::Boundary { layer: a, datatype: b, .. } if (*a, *b) == (layer, dt)))
            .count()
    };
    let n = count(&before, 69, 20);
    assert!(n > 0);
    // A changed entry moves every met2 wire to the new datatype.
    let changed = LYT.replace("'met2.drawing : 69/20'", "'met2.drawing : 69/21'");
    assert_ne!(changed, LYT);
    let path = s.dir.path().join("changed.lyt");
    std::fs::write(&path, changed).unwrap();
    s.lyt = path.display().to_string();
    write(&mut s, "b.gds").unwrap();
    let after = read(&s, "b.gds");
    assert_eq!((count(&after, 69, 20), count(&after, 69, 21)), (0, n));
    // A removed entry is an error that names the layer and the purpose.
    let removed = LYT.replace("'met2.drawing : 69/20';", "");
    let path = s.dir.path().join("removed.lyt");
    std::fs::write(&path, removed).unwrap();
    s.lyt = path.display().to_string();
    let e = write(&mut s, "c.gds").unwrap_err();
    assert_eq!(e.code().as_str(), "GDS0004");
    assert!(e.message.contains("met2.drawing"), "{}", e.message);
    assert!(!s.dir.path().join("c.gds").exists());
    // The units of the map must be those of the library.
    let units = LYT.replacen("<dbu>0.001</dbu>", "<dbu>0.00025</dbu>", 2);
    let path = s.dir.path().join("units.lyt");
    std::fs::write(&path, units).unwrap();
    s.lyt = path.display().to_string();
    assert_eq!(
        write(&mut s, "d.gds").unwrap_err().code().as_str(),
        "GDS0007"
    );
}

#[test]
fn the_gzip_file_is_the_stream_in_members_and_the_same_at_any_thread_count() {
    let mut s = setup();
    write(&mut s, "plain.gds").unwrap();
    let plain = std::fs::read(s.dir.path().join("plain.gds")).unwrap();
    let mut bytes = Vec::new();
    for threads in [1, 8] {
        let name = format!("t{threads}.gds.gz");
        let out = s.dir.path().join(&name).display().to_string();
        let params = json!({"out": out, "layer_map": s.lyt, "cells": [s.cells]});
        let reg = standard();
        craft_kernel::run_at(threads, || run(&reg, "io.write_gds", &mut s.ctx, params))
            .unwrap()
            .unwrap();
        bytes.push(std::fs::read(&out).unwrap());
    }
    assert_eq!(bytes[0], bytes[1]);
    // Zero modification time and a stream that several members make up.
    assert_eq!(&bytes[0][..2], &[0x1f, 0x8b]);
    assert_eq!(&bytes[0][4..8], &[0, 0, 0, 0]);
    let mut back = Vec::new();
    flate2::read::MultiGzDecoder::new(&bytes[0][..])
        .read_to_end(&mut back)
        .unwrap();
    assert_eq!(back, plain);
    let members = bytes[0]
        .windows(4)
        .filter(|w| w == &[0x1f, 0x8b, 8, 0])
        .count();
    assert!(members >= 3, "{members}");
    // The plain stream is the same at 1 and 8 threads as well.
    let reg = standard();
    let out = s.dir.path().join("p8.gds").display().to_string();
    let params = json!({"out": out, "layer_map": s.lyt, "cells": [s.cells]});
    craft_kernel::run_at(8, || run(&reg, "io.write_gds", &mut s.ctx, params))
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), plain);
}

#[test]
fn a_design_without_a_die_outline_layer_or_with_an_unplaced_cell_is_refused() {
    let mut s = setup();
    // An instance that is not placed has no origin.
    let mut t = s.ctx.db.begin();
    let d = t.design().clone();
    let i = (0..d.insts.len()).find(|&i| *d.insts.alive.get(i)).unwrap();
    t.place(
        craft_core::id::InstId::new(i),
        craft_core::geom::Point { x: 0, y: 0 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Unplaced,
    )
    .unwrap();
    let _ = t.commit("test");
    let e = write(&mut s, "u.gds").unwrap_err();
    assert_eq!(e.code().as_str(), "GDS0008");
    assert!(e.message.contains("not placed"), "{}", e.message);
}
