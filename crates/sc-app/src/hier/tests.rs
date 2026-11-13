#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point};
use sc_core::id::{FootprintId, LibCellId};
use sc_db::library::{
    DelayKind, DesignRules, Footprint, Library, Master, MasterClass, RouteRules, Symmetry,
    Thresholds, WireLoads,
};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use sc_tiles::{TileId, World};
use serde_json::{Value, json};

use super::ViewHier;
use super::colour::{ColourState, Op};
use super::index::{HierIndex, Sort};
use crate::BuildId;
use crate::Registry;
use crate::codes::{INSPECT_INVALID, INSPECT_NOT_FOUND};

fn master(name: &str, class: MasterClass, size: Point, area: Option<f64>, fp: u32) -> Master {
    Master {
        name: name.into(),
        class,
        size,
        site: None,
        symmetry: Symmetry::default(),
        area_um2: area,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        estimated: false,
        buses: Vec::new(),
        pins: Vec::new(),
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(fp),
    }
}

/// `BUF` (core, 2 square microns) and `BLK` (block, 300 square microns), 1000 DBU per micron.
fn libs() -> LibSet {
    let library = Library {
        route: RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        wire_loads: WireLoads::default(),
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters: vec![
            master(
                "BLK",
                MasterClass::Block,
                Point {
                    x: 20_000,
                    y: 15_000,
                },
                Some(300.0),
                0,
            ),
            master(
                "BUF",
                MasterClass::Core,
                Point { x: 1000, y: 2000 },
                Some(2.0),
                1,
            ),
        ],
        families: Vec::new(),
        footprints: vec![
            Footprint {
                members: vec![LibCellId::new(0)],
            },
            Footprint {
                members: vec![LibCellId::new(1)],
            },
        ],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "t.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// top: u0, alpha (A: a1, a2, inner (B: b1, b2, blk)), beta (C: c1), g[10] (C), g[2] (C) and
/// `extra` instances m0, m1, ... of C. Flattened and placed on a row: cell `i` at x = 30000 * i.
fn flat(extra: usize) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs()).unwrap();
    let blk = MasterRef::LibCell(LibCellId::new(0));
    let buf = MasterRef::LibCell(LibCellId::new(1));
    let (top, a, b, c) = (
        t.add_module("top"),
        t.add_module("A"),
        t.add_module("B"),
        t.add_module("C"),
    );
    t.set_top(Some(top)).unwrap();
    t.add_inst("u0", top, buf).unwrap();
    t.add_inst("alpha", top, MasterRef::Module(a)).unwrap();
    t.add_inst("beta", top, MasterRef::Module(c)).unwrap();
    t.add_inst("g[10]", top, MasterRef::Module(c)).unwrap();
    t.add_inst("g[2]", top, MasterRef::Module(c)).unwrap();
    for i in 0..extra {
        t.add_inst(&format!("m{i}"), top, MasterRef::Module(c))
            .unwrap();
    }
    t.add_inst("a1", a, buf).unwrap();
    t.add_inst("a2", a, buf).unwrap();
    t.add_inst("inner", a, MasterRef::Module(b)).unwrap();
    t.add_inst("b1", b, buf).unwrap();
    t.add_inst("b2", b, buf).unwrap();
    t.add_inst("blk", b, blk).unwrap();
    t.add_inst("c1", c, buf).unwrap();
    let _ = t.commit("d");
    let mut t = db.begin();
    sc_db::flatten(&mut t).unwrap();
    let _ = t.commit("flat");
    let rows: Vec<u32> = {
        let snap = db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .filter(|&i| {
                *d.insts.alive.get(i) && matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
            })
            .collect()
    };
    let mut t = db.begin();
    for (k, row) in rows.into_iter().enumerate() {
        t.place(
            sc_core::id::InstId::new(row),
            Point {
                x: 30_000 * i32::try_from(k).unwrap(),
                y: 0,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    }
    let _ = t.commit("placed");
    db
}

struct Fixture {
    ctx: Ctx,
    reg: Registry,
    view: Arc<ViewHier>,
}

fn fixture(extra: usize) -> Fixture {
    let mut ctx = Ctx::new(flat(extra));
    let view = Arc::new(ViewHier::default());
    ctx.env.hier = Some(Arc::clone(&view) as Arc<dyn std::any::Any + Send + Sync>);
    Fixture {
        ctx,
        reg: Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap(),
        view,
    }
}

impl Fixture {
    fn run(&mut self, id: &str, p: Value) -> Result<Value, Diagnostic> {
        self.reg.command(id).unwrap().run_json(&mut self.ctx, p)
    }

    fn index(&self) -> Arc<HierIndex> {
        let snap = self.ctx.db.snapshot();
        Arc::clone(self.view.index(&snap.design).unwrap())
    }

    /// The node with the path `path` ("" is the top).
    fn node(&self, path: &str) -> u32 {
        let h = self.index();
        (0..h.len()).find(|&n| h.path(n) == path).unwrap()
    }
}

fn names(v: &Value, key: &str) -> Vec<String> {
    v[key]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_owned())
        .collect()
}

fn field<'a>(item: &'a Value, name: &str) -> Option<&'a str> {
    item["fields"]
        .as_array()?
        .iter()
        .find(|f| f["name"] == name)
        .and_then(|f| f["value"].as_str())
}

#[test]
fn counts_areas_and_boxes_add_up_the_tree() {
    let f = fixture(0);
    let h = f.index();
    let (top, alpha, inner) = (f.node(""), f.node("alpha"), f.node("alpha/inner"));
    assert_eq!(h.name(top), "top");
    assert_eq!(h.sub(inner).cells, 3);
    assert_eq!(h.sub(inner).macros, 1);
    assert!((h.sub(inner).area - 304.0).abs() < 1e-9);
    assert_eq!(h.own(alpha).cells, 2);
    assert_eq!(h.sub(alpha).cells, 5);
    assert!((h.sub(alpha).area - 308.0).abs() < 1e-9);
    // 1 (u0) + 5 (alpha) + 3 (beta, g[10], g[2]) cells; 316 square microns in all.
    assert_eq!(h.sub(top).cells, 9);
    assert!((h.total_area() - 316.0).abs() < 1e-9);
    assert!((h.share(alpha) - 100.0 * 308.0 / 316.0).abs() < 1e-9);
    assert!((h.share(top) - 100.0).abs() < 1e-9);
    // The box of the top is the union of its cells; a subtree box is inside it.
    let (bt, ba) = (h.sub(top).bbox, h.sub(alpha).bbox);
    assert!(bt[0] <= ba[0] && bt[1] <= ba[1] && bt[2] >= ba[2] && bt[3] >= ba[3]);
    assert!(
        bt[2] > ba[2] || bt[0] < ba[0],
        "the box is not the whole design for a part"
    );
    assert!(h.utilisation(alpha).unwrap() > 0.0);
    assert_eq!(h.levels(), 3);
    assert_eq!(h.end(top), h.len());
    assert!(h.end(alpha) > alpha + 1);
}

#[test]
fn children_come_in_area_or_natural_name_order_across_pages() {
    let mut f = fixture(0);
    let by = |f: &mut Fixture, sort: &str, after: u64, limit: u32| {
        f.run(
            "design.object",
            json!({"ref": "hier:0", "include": "children", "sort": sort, "after": after, "limit": limit}),
        )
        .unwrap()
    };
    let p1 = by(&mut f, "area", 0, 2);
    assert_eq!(names(&p1, "children"), ["alpha", "beta"]);
    assert_eq!(p1["children"]["next"], 2);
    let p2 = by(&mut f, "area", 2, 2);
    assert_eq!(names(&p2, "children"), ["g[2]", "g[10]"]);
    assert!(p2["children"]["next"].is_null());
    let all = by(&mut f, "name", 0, 10);
    assert_eq!(names(&all, "children"), ["alpha", "beta", "g[2]", "g[10]"]);
    // The fields of a row are the numbers of the table.
    let alpha = &all["children"]["items"][0];
    assert_eq!(field(alpha, "cells"), Some("5"));
    assert_eq!(field(alpha, "macros"), Some("1"));
    assert_eq!(field(alpha, "module"), Some("A"));
    assert_eq!(alpha["has_children"], true);
    assert_eq!(all["children"]["items"][1]["has_children"], false);
}

#[test]
fn a_page_is_bounded_and_a_bad_cursor_or_node_is_refused() {
    let mut f = fixture(0);
    let e = f
        .run(
            "design.object",
            json!({"ref": "hier:0", "include": "children", "limit": 0}),
        )
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    let e = f
        .run(
            "design.object",
            json!({"ref": "hier:0", "include": "children", "limit": 1001}),
        )
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    let e = f
        .run(
            "design.object",
            json!({"ref": "hier:0", "include": "children", "after": 9}),
        )
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    let e = f
        .run("design.object", json!({"ref": "hier:99"}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_NOT_FOUND);
    let e = f
        .run("design.object", json!({"ref": "hier:x"}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    let e = f
        .run("design.object", json!({"ref": "hier:0", "include": "pins"}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
}

#[test]
fn a_node_has_its_details_and_the_path_to_it() {
    let mut f = fixture(0);
    let inner = f.node("alpha/inner");
    let o = f
        .run(
            "design.object",
            json!({"ref": format!("hier:{inner}"), "include": "path"}),
        )
        .unwrap();
    assert_eq!(o["kind"], "hier_node");
    let item = &o;
    assert_eq!(field(item, "depth"), Some("2"));
    assert_eq!(field(item, "path"), Some("alpha/inner"));
    assert_eq!(field(item, "area"), Some("304"));
    assert_eq!(field(item, "area_buf"), Some("0"));
    assert!(field(item, "bbox").is_some());
    assert!(field(item, "utilisation").is_some());
    assert!(field(item, "colour").is_none());
    let chain: Vec<&str> = o["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(chain, ["top", "alpha", "inner"]);
    assert_eq!(o["rect"].as_array().unwrap().len(), 4);
}

#[test]
fn the_filter_keeps_the_ancestors_flagged_and_pages_by_matches() {
    let mut f = fixture(0);
    let find = |f: &mut Fixture, p: Value| f.run("design.find", p).unwrap();
    let r = find(
        &mut f,
        json!({"kind": "hier_node", "name": "*INNER*", "fields": ["matched", "path"]}),
    );
    let items = r["items"].as_array().unwrap();
    let rows: Vec<(String, Option<&str>)> = items
        .iter()
        .map(|i| (i["name"].as_str().unwrap().to_owned(), field(i, "matched")))
        .collect();
    assert_eq!(
        rows,
        [
            ("top".to_owned(), Some("false")),
            ("alpha".to_owned(), Some("false")),
            ("inner".to_owned(), Some("true"))
        ]
    );
    // A module name matches too: C is the module of beta, g[10] and g[2].
    let r = find(
        &mut f,
        json!({"kind": "hier_node", "name": "c", "count": true}),
    );
    assert_eq!(
        r["count"], 3,
        "the module C of beta, g[10] and g[2], the case ignored"
    );
    let r = find(
        &mut f,
        json!({"kind": "hier_node", "name": "ta", "count": true}),
    );
    assert_eq!(r["count"], 0, "no wildcard: the whole name must match");
    let r = find(
        &mut f,
        json!({"kind": "hier_node", "name": "*", "count": true}),
    );
    assert_eq!(r["count"], 6);
    let p1 = find(
        &mut f,
        json!({"kind": "hier_node", "name": "G*", "limit": 1, "fields": ["matched"]}),
    );
    assert_eq!(
        p1["items"].as_array().unwrap().len(),
        2,
        "top flagged, then the first match"
    );
    let next = p1["next"].as_str().unwrap().to_owned();
    let p2 = find(
        &mut f,
        json!({"kind": "hier_node", "name": "G*", "limit": 1, "after": next, "fields": ["matched"]}),
    );
    let last = p2["items"].as_array().unwrap().last().unwrap();
    assert_eq!(last["name"], "g[2]");
    assert!(p2["next"].is_null());
    let r = find(
        &mut f,
        json!({"kind": "hier_node", "name": "*", "limit": 3}),
    );
    assert_eq!(
        r["items"].as_array().unwrap().len(),
        3,
        "no pattern: nodes in tree order"
    );
    let e = f
        .run("design.find", json!({"kind": ["hier_node", "instance"]}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    let e = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "name": "x", "match": "fuzzy"}),
        )
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
}

#[test]
fn the_index_is_built_once_for_every_query() {
    let mut f = fixture(0);
    for _ in 0..3 {
        f.run(
            "design.object",
            json!({"ref": "hier:0", "include": "children"}),
        )
        .unwrap();
        f.run("design.find", json!({"kind": "hier_node"})).unwrap();
        f.run("view.colour", json!({})).unwrap();
    }
    assert_eq!(f.view.builds(), 1);
}

#[test]
fn a_design_without_a_recorded_hierarchy_says_so() {
    let mut f = fixture(0);
    // A fresh design that was never flattened.
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let _ = t.commit("d");
    f.ctx = Ctx::new(db);
    f.ctx.env.hier = Some(Arc::new(ViewHier::default()));
    let e = f
        .run("design.object", json!({"ref": "hier:0"}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_NOT_FOUND);
    assert!(e.message.contains("design.flatten"), "{}", e.message);
    // The state of such a design is empty; a change of it is refused the same way.
    let v = f.run("view.colour", json!({})).unwrap();
    assert_eq!(
        (v["version"].as_u64(), v["digest"].as_str()),
        (Some(0), Some("0"))
    );
    let v = f.run("view.select", json!({})).unwrap();
    assert_eq!(v["selection"], json!([]));
    let e = f
        .run("view.colour", json!({"op": "clear_all"}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_NOT_FOUND);
}

fn slots(v: &Value) -> Vec<(u64, u64)> {
    v["colours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["node"].as_u64().unwrap(), c["slot"].as_u64().unwrap()))
        .collect()
}

#[test]
fn colour_children_takes_the_unused_hues_first() {
    let mut f = fixture(0);
    let (alpha, beta, g10, g2) = (
        f.node("alpha"),
        f.node("beta"),
        f.node("g[10]"),
        f.node("g[2]"),
    );
    f.run(
        "view.colour",
        json!({"op": "set", "node": alpha, "slot": 0}),
    )
    .unwrap();
    let v = f
        .run("view.colour", json!({"op": "set", "node": beta, "slot": 5}))
        .unwrap();
    assert_eq!(v["version"], 2);
    let v = f
        .run("view.colour", json!({"op": "children", "node": 0}))
        .unwrap();
    let got: std::collections::BTreeMap<u64, u64> = slots(&v).into_iter().collect();
    assert_eq!(got[&u64::from(alpha)], 0, "an own colour stays");
    assert_eq!(got[&u64::from(beta)], 5);
    // Hue 0 and 5 are in use among the siblings: the others take 1 and 2, not 0 or 5.
    assert_eq!(got[&u64::from(g2)], 1);
    assert_eq!(got[&u64::from(g10)], 2);
    // A second call changes nothing and keeps the version.
    let again = f
        .run("view.colour", json!({"op": "children", "node": 0}))
        .unwrap();
    assert_eq!(again["version"], v["version"]);
    assert_eq!(again["digest"], v["digest"]);
}

#[test]
fn with_more_children_than_hues_the_hues_repeat_in_turn() {
    let mut f = fixture(12);
    let v = f
        .run("view.colour", json!({"op": "children", "node": 0}))
        .unwrap();
    let s = slots(&v);
    assert_eq!(s.len(), 16);
    let mut count = [0u32; 12];
    for (_, slot) in &s {
        count[*slot as usize] += 1;
    }
    assert!(count.iter().all(|c| *c == 1 || *c == 2), "{count:?}");
    assert_eq!(count.iter().sum::<u32>(), 16);
}

#[test]
fn colour_by_depth_replaces_the_colours_and_a_level_beyond_the_tree_is_refused() {
    let mut f = fixture(0);
    let inner = f.node("alpha/inner");
    f.run(
        "view.colour",
        json!({"op": "set", "node": inner, "slot": 7}),
    )
    .unwrap();
    let v = f
        .run("view.colour", json!({"op": "depth", "depth": 1}))
        .unwrap();
    let nodes: Vec<u32> = slots(&v).iter().map(|c| c.0 as u32).collect();
    let h = f.index();
    assert_eq!(nodes.len(), 4);
    assert!(
        nodes.iter().all(|n| h.depth(*n) == 1),
        "only the level asked"
    );
    // The largest first take the first hues.
    assert_eq!(slots(&v)[0].1, slots(&v).iter().map(|c| c.1).min().unwrap());
    let v = f
        .run("view.colour", json!({"op": "depth", "depth": 2}))
        .unwrap();
    assert_eq!(slots(&v).len(), 1);
    for d in [0, 3] {
        let e = f
            .run("view.colour", json!({"op": "depth", "depth": d}))
            .unwrap_err();
        assert_eq!(e.code(), &INSPECT_INVALID, "depth {d}");
    }
}

#[test]
fn clear_clear_below_and_clear_all() {
    let mut f = fixture(0);
    let (alpha, inner) = (f.node("alpha"), f.node("alpha/inner"));
    f.run("view.colour", json!({"op": "set", "node": 0, "slot": 1}))
        .unwrap();
    f.run(
        "view.colour",
        json!({"op": "set", "node": alpha, "slot": 2}),
    )
    .unwrap();
    f.run(
        "view.colour",
        json!({"op": "set", "node": inner, "slot": 3}),
    )
    .unwrap();
    let v = f
        .run("view.colour", json!({"op": "clear_below", "node": alpha}))
        .unwrap();
    assert_eq!(
        slots(&v),
        [(0, 1), (u64::from(alpha), 2)],
        "the node itself stays, its descendants go"
    );
    let v = f
        .run("view.colour", json!({"op": "clear", "node": alpha}))
        .unwrap();
    assert_eq!(slots(&v), [(0, 1)]);
    let v = f.run("view.colour", json!({"op": "clear_all"})).unwrap();
    assert!(slots(&v).is_empty());
    assert_eq!(v["digest"], "0");
    for p in [
        json!({"op": "set", "node": 0}),
        json!({"op": "set", "node": 0, "slot": 12}),
        json!({"op": "set", "node": 99, "slot": 1}),
        json!({"op": "children", "node": f.node("beta")}),
        json!({"op": "visible", "node": 0, "on": false}),
    ] {
        let e = f.run("view.colour", p.clone()).unwrap_err();
        assert_eq!(e.code(), &INSPECT_INVALID, "{p}");
    }
}

#[test]
fn rules_own_inherited_deeper_wins_and_hidden() {
    let f = fixture(0);
    let h = f.index();
    let (alpha, inner, beta) = (f.node("alpha"), f.node("alpha/inner"), f.node("beta"));
    let mut s = ColourState::default();
    s = s.apply(&h, Op::Set(alpha, 4)).unwrap();
    let c = s.classes(&h);
    assert_eq!(c[alpha as usize], 5, "own: slot plus one");
    assert_eq!(
        c[inner as usize], 5,
        "inherited from the nearest coloured ancestor"
    );
    assert_eq!(c[beta as usize], 0, "uncoloured");
    assert_eq!(s.source(&h, inner), Some(alpha));
    assert_eq!(s.source(&h, beta), None);
    s = s.apply(&h, Op::Set(inner, 9)).unwrap();
    let c = s.classes(&h);
    assert_eq!(c[inner as usize], 10, "a deeper colour wins");
    assert_eq!(c[alpha as usize], 5);
    s = s.apply(&h, Op::Visible(alpha, false)).unwrap();
    let c = s.classes(&h);
    assert_eq!(c[alpha as usize], 0, "a hidden colour draws uncoloured");
    assert_eq!(c[inner as usize], 10, "the deeper colour still shows");
    assert_ne!(s.digest(), "0");
}

#[test]
fn a_selection_dims_the_rest_and_a_second_add_takes_a_node_out() {
    let mut f = fixture(0);
    let (alpha, beta) = (f.node("alpha"), f.node("beta"));
    let v = f
        .run("view.select", json!({"op": "set", "nodes": [alpha]}))
        .unwrap();
    assert_eq!(v["selection"], json!([alpha]));
    let v = f
        .run("view.select", json!({"op": "add", "nodes": [beta]}))
        .unwrap();
    assert_eq!(v["selection"].as_array().unwrap().len(), 2);
    let v = f
        .run("view.select", json!({"op": "add", "nodes": [alpha]}))
        .unwrap();
    assert_eq!(v["selection"], json!([beta]));
    let h = f.index();
    let s = f.view.store().current().clone();
    let c = s.classes(&h);
    assert_eq!(c[beta as usize], sc_tiles::hier::SELECTED);
    assert_eq!(c[f.node("alpha/inner") as usize], sc_tiles::hier::DIMMED);
    let v = f.run("view.select", json!({"op": "clear"})).unwrap();
    assert_eq!(v["selection"], json!([]));
    let e = f
        .run("view.select", json!({"op": "set", "nodes": [99]}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
}

#[test]
fn the_store_keeps_recent_states_by_digest_and_drops_the_oldest() {
    let f = fixture(0);
    let h = f.index();
    let mut store = f.view.store();
    let mut digests = Vec::new();
    for slot in 0..12u8 {
        let s = store.current().apply(&h, Op::Set(1, slot)).unwrap();
        store.set(s);
        digests.push(store.current().digest());
    }
    assert!(store.by_digest(&digests[11]).is_some());
    assert!(
        store.by_digest(&digests[4]).is_some(),
        "the last {} are kept",
        super::colour::RECENT
    );
    assert!(
        store.by_digest(&digests[0]).is_none(),
        "the oldest was dropped"
    );
    assert_eq!(store.version(), 12);
}

fn world() -> World {
    World {
        origin: [0, 0],
        log2_side: 20,
        zmax: 4,
    }
}

#[test]
fn a_tile_has_the_classes_of_the_cells_and_always_the_macros() {
    let f = fixture(0);
    let h = f.index();
    let alpha = f.node("alpha");
    let s = ColourState::default().apply(&h, Op::Set(alpha, 2)).unwrap();
    let classes = s.classes(&h);
    let id = TileId { z: 0, x: 0, y: 0 };
    let blob = super::tile::tile(&h, &classes, &world(), id)
        .unwrap()
        .unwrap();
    let t = sc_tiles::hier::decode(&blob, &sc_tiles::Limits::default()).unwrap();
    assert!(t.bins.is_empty());
    // alpha has 5 cells (4 cells and the macro), all of class 3.
    assert_eq!(t.cells.len(), 5);
    assert_eq!(
        t.cells
            .iter()
            .filter(|c| c.class & sc_tiles::hier::MACRO != 0)
            .count(),
        1
    );
    assert!(
        t.cells
            .iter()
            .all(|c| c.class & !sc_tiles::hier::MACRO == 3)
    );
    // A tile away from every cell is empty.
    let far = TileId { z: 4, x: 15, y: 15 };
    assert!(
        super::tile::tile(&h, &classes, &world(), far)
            .unwrap()
            .is_none()
    );
    // No colour and no selection: nothing at all.
    let none = ColourState::default().classes(&h);
    assert!(
        super::tile::tile(&h, &none, &world(), id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_dense_tile_gives_bins_owned_by_the_class_that_covers_most() {
    let f = fixture(0);
    let h = f.index();
    let (alpha, beta) = (f.node("alpha"), f.node("beta"));
    let mut s = ColourState::default().apply(&h, Op::Set(alpha, 2)).unwrap();
    s = s.apply(&h, Op::Set(beta, 6)).unwrap();
    let classes = s.classes(&h);
    let id = TileId { z: 0, x: 0, y: 0 };
    let blob = super::tile::tile_with(&h, &classes, &world(), id, 0)
        .unwrap()
        .unwrap();
    let t = sc_tiles::hier::decode(&blob, &sc_tiles::Limits::default()).unwrap();
    assert!(!t.bins.is_empty());
    assert_eq!(t.bin, (1u32 << 20) / 256);
    let mut seen: Vec<u8> = t.bins.iter().map(|b| b.class).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(
        seen,
        [3, 7],
        "the two colours own bins, the uncoloured cells own none"
    );
    // The macro stays a rectangle.
    assert_eq!(t.cells.len(), 1);
    assert!(t.cells[0].class & sc_tiles::hier::MACRO != 0);
    // Every bin lies on the grid.
    assert!(
        t.bins
            .iter()
            .all(|b| (0..256).contains(&b.at[0]) && (0..256).contains(&b.at[1]))
    );
}

#[test]
fn the_tile_bytes_do_not_depend_on_the_thread_count() {
    let f = fixture(12);
    let h = f.index();
    let s = ColourState::default().apply(&h, Op::Children(0)).unwrap();
    let classes = s.classes(&h);
    let id = TileId { z: 0, x: 0, y: 0 };
    let one = sc_kernel::run_at(1, || super::tile::tile_with(&h, &classes, &world(), id, 0))
        .unwrap()
        .unwrap();
    let many = sc_kernel::run_at(4, || super::tile::tile_with(&h, &classes, &world(), id, 0))
        .unwrap()
        .unwrap();
    assert_eq!(one, many);
}

#[test]
fn children_sorted_by_area_have_the_total_of_the_parent() {
    let f = fixture(3);
    let h = f.index();
    let kids = h.children(0, Sort::Area);
    let total: f64 = kids.iter().map(|k| h.sub(*k).area).sum::<f64>() + h.own(0).area;
    assert!((total - h.total_area()).abs() < 1e-9);
    let areas: Vec<f64> = kids.iter().map(|k| h.sub(*k).area).collect();
    assert!(areas.windows(2).all(|w| w[0] >= w[1]), "{areas:?}");
}

#[test]
fn the_owner_of_a_cell_is_the_chain_of_nodes_down_to_its_scope() {
    let mut f = fixture(0);
    let o = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "owner": "inst:alpha/inner/b1", "fields": ["matched", "levels"]}),
        )
        .unwrap();
    let rows: Vec<(String, Option<&str>)> = o["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["name"].as_str().unwrap().to_owned(), field(i, "matched")))
        .collect();
    assert_eq!(
        rows,
        [
            ("top".to_owned(), Some("false")),
            ("alpha".to_owned(), Some("false")),
            ("inner".to_owned(), Some("true"))
        ]
    );
    assert_eq!(field(&o["items"][0], "levels"), Some("3"));
    // A cell of the top is in the top.
    let o = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "owner": "inst:u0"}),
        )
        .unwrap();
    assert_eq!(o["items"].as_array().unwrap().len(), 1);
    let e = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "owner": "net:u0"}),
        )
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
}

#[test]
fn the_colour_rows_carry_the_share_and_the_box() {
    let mut f = fixture(0);
    let alpha = f.node("alpha");
    let v = f
        .run(
            "view.colour",
            json!({"op": "set", "node": alpha, "slot": 3}),
        )
        .unwrap();
    let row = &v["colours"][0];
    assert!((row["share"].as_f64().unwrap() - 100.0 * 308.0 / 316.0).abs() < 1e-9);
    assert_eq!(row["bbox"].as_array().unwrap().len(), 4);
    assert_eq!(row["cells"], 5);
}

#[test]
fn colour_by_depth_below_a_node_keeps_the_rest_and_uses_the_least_used_hues() {
    let mut f = fixture(0);
    let (alpha, inner, beta) = (f.node("alpha"), f.node("alpha/inner"), f.node("beta"));
    f.run("view.colour", json!({"op": "set", "node": beta, "slot": 0}))
        .unwrap();
    f.run(
        "view.colour",
        json!({"op": "set", "node": alpha, "slot": 1}),
    )
    .unwrap();
    f.run(
        "view.colour",
        json!({"op": "set", "node": inner, "slot": 2}),
    )
    .unwrap();
    // One level below alpha is `inner`; the colour of inner is replaced, beta and alpha stay.
    let v = f
        .run(
            "view.colour",
            json!({"op": "depth", "node": alpha, "depth": 1}),
        )
        .unwrap();
    let got: std::collections::BTreeMap<u64, u64> = slots(&v).into_iter().collect();
    assert_eq!(got[&u64::from(beta)], 0);
    assert_eq!(got[&u64::from(alpha)], 1);
    assert_eq!(
        got[&u64::from(inner)],
        2,
        "hues 0 and 1 are in use, the least used is 2"
    );
    // Two levels below alpha do not exist.
    let e = f
        .run(
            "view.colour",
            json!({"op": "depth", "node": alpha, "depth": 2}),
        )
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    assert!(e.message.contains("1 to 1"), "{}", e.message);
}
