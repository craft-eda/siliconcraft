#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::{FootprintId, LibCellId};
use craft_db::library::{
    DelayKind, DesignRules, Footprint, Library, Master, MasterClass, RouteRules, Symmetry,
    Thresholds, WireLoads,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus};
use craft_kernel::Ctx;
use sc_tiles::{TileId, World};
use serde_json::{Value, json};

use super::ViewHier;
use super::colour::{ColourState, Op};
use super::index::{HierIndex, Sort};
use craft_cmd_base::codes::{INSPECT_INVALID, INSPECT_NOT_FOUND};
use craft_cmd_base::testing::Runner;

use crate::codes::HIER_NONE;

fn master(name: &str, class: MasterClass, size: Point, area: Option<f64>, fp: u32) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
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
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins: Vec::new(),
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(fp),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

/// `BUF` (core, 2 square microns) and `BLK` (block, 300 square microns), 1000 DBU per micron.
fn libs() -> LibSet {
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        wire_loads: WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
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
    t.add_inst(craft_db::ROOT_SCOPE, "u0", top, buf).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "alpha", top, MasterRef::Module(a))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "beta", top, MasterRef::Module(c))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "g[10]", top, MasterRef::Module(c))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "g[2]", top, MasterRef::Module(c))
        .unwrap();
    for i in 0..extra {
        t.add_inst(
            craft_db::ROOT_SCOPE,
            &format!("m{i}"),
            top,
            MasterRef::Module(c),
        )
        .unwrap();
    }
    t.add_inst(craft_db::ROOT_SCOPE, "a1", a, buf).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "a2", a, buf).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "inner", a, MasterRef::Module(b))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "b1", b, buf).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "b2", b, buf).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "blk", b, blk).unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "c1", c, buf).unwrap();
    let _ = t.commit("d");
    let mut t = db.begin();
    craft_db::flatten(&mut t).unwrap();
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
            craft_core::id::InstId::new(row),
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

fn runner() -> Runner {
    let mut reg = Runner::new();
    crate::register(&mut reg, None);
    reg
}

struct Fixture {
    ctx: Ctx,
    reg: Runner,
    view: Arc<ViewHier>,
}

fn fixture(extra: usize) -> Fixture {
    let mut ctx = Ctx::new(flat(extra));
    let view = Arc::new(ViewHier::default());
    ctx.env.provided.put(Arc::clone(&view));
    Fixture {
        ctx,
        reg: runner(),
        view,
    }
}

impl Fixture {
    fn run(&mut self, id: &str, p: Value) -> Result<Value, Diagnostic> {
        self.reg.run(&mut self.ctx, id, p)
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
    // A page of nodes is 50 rows at most, whatever the server allows elsewhere.
    let e = f
        .run(
            "design.object",
            json!({"ref": "hier:0", "include": "children", "limit": 51}),
        )
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    assert!(e.message.contains("at most 50"), "{}", e.message);
    let e = f
        .run("design.find", json!({"kind": "hier_node", "limit": 51}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    assert!(
        f.run(
            "design.object",
            json!({"ref": "hier:0", "include": "children", "limit": 50})
        )
        .is_ok()
    );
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
    let r = find(
        &mut f,
        json!({"kind": "hier_node", "name": "x", "match": "fuzzy", "count": true}),
    );
    assert_eq!(r["count"], 0, "fuzzy: no node holds an x");
}

#[test]
fn matches_are_shown_a_few_per_parent_and_the_rest_by_parent_with_the_real_number() {
    let mut f = fixture(12);
    // Fifteen children of the top have the module C; the top itself and nobody else matches.
    let all = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "name": "c", "fields": ["matched", "more"], "limit": 50}),
        )
        .unwrap();
    let items = all["items"].as_array().unwrap();
    let shown: Vec<&Value> = items
        .iter()
        .filter(|i| field(i, "matched") == Some("true"))
        .collect();
    assert_eq!(
        shown.len(),
        super::index::GROUP_FIRST,
        "the first of the parent"
    );
    assert_eq!(
        items.len(),
        shown.len() + 1,
        "and the top as the ancestor, flagged"
    );
    assert_eq!(
        field(shown.last().unwrap(), "more"),
        Some("5"),
        "the real number of the rest"
    );
    assert!(
        shown[..shown.len() - 1]
            .iter()
            .all(|i| field(i, "more").is_none())
    );
    let count = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "name": "c", "count": true}),
        )
        .unwrap();
    assert_eq!(count["count"], 15);
    // The rest of that parent, a page at a time (here one), after the last shown, with no ancestors.
    let last_ref = shown.last().unwrap()["ref"].as_str().unwrap().to_owned();
    let rest = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "name": "c", "under": "hier:0", "after": last_ref, "fields": ["more", "matched"]}),
        )
        .unwrap();
    let r = rest["items"].as_array().unwrap();
    assert_eq!(r.len(), 5);
    assert!(
        r.iter()
            .all(|i| field(i, "matched") == Some("true") && field(i, "more").is_none())
    );
    // Pages of 2 under the parent say how many are left.
    let two = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "name": "c", "under": "hier:0", "after": last_ref, "limit": 2, "fields": ["more"]}),
        )
        .unwrap();
    assert_eq!(
        field(two["items"].as_array().unwrap().last().unwrap(), "more"),
        Some("3")
    );
    assert!(two["next"].is_string());
    // `under` goes with a pattern.
    let e = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "under": "hier:0"}),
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
    f.ctx.env.provided.put(Arc::new(ViewHier::default()));
    let e = f
        .run("design.object", json!({"ref": "hier:0"}))
        .unwrap_err();
    assert_eq!(e.code(), &HIER_NONE);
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
    assert_eq!(e.code(), &HIER_NONE);
    let e = f
        .run("design.find", json!({"kind": "hier_node"}))
        .unwrap_err();
    assert_eq!(e.code(), &HIER_NONE);
    let e = f
        .run("view.select", json!({"op": "set", "nodes": [0]}))
        .unwrap_err();
    assert_eq!(e.code(), &HIER_NONE);
    for cmd in ["design.object", "design.find", "view.colour", "view.select"] {
        let m = f.reg.command(cmd).unwrap().meta();
        assert!(
            m.diagnostics.contains(&"APP1423") && m.diagnostics.contains(&"APP1424"),
            "{cmd} lists the codes it raises"
        );
    }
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

/// A world whose tile of level 0 is not a far one (it is two levels above the finest at most), so
/// the tile is made from the cells.
fn near_world() -> World {
    World { zmax: 1, ..world() }
}

fn limits() -> sc_tiles::Limits {
    sc_tiles::Limits::default()
}

#[test]
fn a_tile_has_the_classes_of_the_cells_and_always_the_macros() {
    let f = fixture(0);
    let h = f.index();
    let alpha = f.node("alpha");
    let s = ColourState::default().apply(&h, Op::Set(alpha, 2)).unwrap();
    let classes = s.classes(&h);
    let id = TileId { z: 0, x: 0, y: 0 };
    let blob = super::tile::tile(&h, &classes, &near_world(), id)
        .unwrap()
        .unwrap();
    let t = sc_tiles::hier::decode(&blob, &limits()).unwrap();
    assert!(t.bins.is_empty());
    // alpha has 5 cells (4 cells and the macro), all of hue 3.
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
        super::tile::tile(&h, &classes, &near_world(), far)
            .unwrap()
            .is_none()
    );
    // No colour and no selection: nothing at all.
    let none = ColourState::default().classes(&h);
    assert!(
        super::tile::tile(&h, &none, &near_world(), id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_selection_keeps_the_hue_of_every_cell_and_marks_the_selected_ones() {
    let f = fixture(0);
    let h = f.index();
    let (alpha, inner, beta) = (f.node("alpha"), f.node("alpha/inner"), f.node("beta"));
    let mut s = ColourState::default().apply(&h, Op::Set(alpha, 2)).unwrap();
    s = s.apply(&h, Op::Set(beta, 6)).unwrap();
    s = s.select(&h, Some(&[inner]), false).unwrap();
    let c = s.classes(&h);
    let hue = |n: u32| c[n as usize] & sc_tiles::hier::HUE_MASK;
    assert_eq!(hue(alpha), 3, "the hue stays under the selection");
    assert_eq!(hue(inner), 3);
    assert_eq!(hue(beta), 7);
    assert_ne!(c[inner as usize] & sc_tiles::hier::SELECTED, 0);
    assert_eq!(
        c[alpha as usize] & sc_tiles::hier::SELECTED,
        0,
        "alpha is outside it"
    );
    assert_ne!(c[alpha as usize] & sc_tiles::hier::DIMMED, 0);
    assert_ne!(c[beta as usize] & sc_tiles::hier::DIMMED, 0);
    let id = TileId { z: 0, x: 0, y: 0 };
    let blob = super::tile::tile(&h, &c, &near_world(), id)
        .unwrap()
        .unwrap();
    let t = sc_tiles::hier::decode(&blob, &limits()).unwrap();
    let sel: Vec<_> = t
        .cells
        .iter()
        .filter(|x| x.class & sc_tiles::hier::SELECTED != 0)
        .collect();
    assert_eq!(sel.len(), 3, "the three cells of inner, with their hue");
    assert!(sel.iter().all(|x| x.class & sc_tiles::hier::HUE_MASK == 3));
    assert!(
        t.cells
            .iter()
            .any(|x| x.class & sc_tiles::hier::DIMMED != 0 && x.class & 15 == 7)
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
    // Every level a raster and no pyramid: the tile adds up its own cells.
    let cells_only = super::cover::Far {
        vector_from: 2,
        cover: None,
    };
    let blob = super::tile::tile_in(&h, &classes, &near_world(), id, &cells_only)
        .unwrap()
        .unwrap();
    let t = sc_tiles::hier::decode(&blob, &limits()).unwrap();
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
    assert!(
        t.bins
            .iter()
            .all(|b| (0..256).contains(&b.at[0]) && (0..256).contains(&b.at[1]))
    );
}

#[test]
fn a_far_tile_from_the_coverage_pyramid_has_the_bins_of_the_cells_and_reads_no_cell() {
    let f = fixture(12);
    let h = f.index();
    let mut s = ColourState::default().apply(&h, Op::Children(0)).unwrap();
    s = s.select(&h, Some(&[f.node("beta")]), false).unwrap();
    let classes = s.classes(&h);
    let id = TileId { z: 0, x: 0, y: 0 };
    let levels = super::cover::Far::build(h.cells(), &world(), 0).unwrap();
    assert!(levels.raster(0) && levels.raster(4) && levels.vector_from == 5);
    let far = super::tile::tile_in(&h, &classes, &world(), id, &levels)
        .unwrap()
        .unwrap();
    let cells_only = super::cover::Far {
        vector_from: 5,
        cover: None,
    };
    let near = super::tile::tile_in(&h, &classes, &world(), id, &cells_only)
        .unwrap()
        .unwrap();
    let (far, near) = (
        sc_tiles::hier::decode(&far, &limits()).unwrap(),
        sc_tiles::hier::decode(&near, &limits()).unwrap(),
    );
    let key = |t: &sc_tiles::hier::HierTile| -> Vec<([i32; 2], u8)> {
        let mut v: Vec<_> = t.bins.iter().map(|b| (b.at, b.class)).collect();
        v.sort_unstable();
        v
    };
    assert!(!far.bins.is_empty());
    assert_eq!(key(&far), key(&near), "the same owner in every bin");
    for (a, b) in far.bins.iter().zip(&near.bins) {
        assert!(a.cover.abs_diff(b.cover) <= 1, "{a:?} {b:?}");
    }
    // The pyramid holds whole bins of every level and the tile asked it, not the cells.
    let cover = levels.cover.as_ref().unwrap();
    // The base is the finest level whose bin is as wide as a typical cell: the cells of the fixture
    // are wider than a bin of level 4, so the base is coarser than the finest raster level.
    assert_eq!(
        cover.base(),
        super::cover::Far::base(h.cells(), &world(), 4)
    );
    assert!(cover.base() < 4, "{}", cover.base());
    assert!(cover.entries() > 0);
    let mut visited = 0usize;
    cover.tile_bins(id, |_, _, e| visited += e.len());
    assert!(visited <= cover.entries());
    // The levels above the base give the same coverage in coarser bins: the areas add up.
    let mut area = vec![0u64; usize::from(cover.base()) + 1];
    for (z, a) in area.iter_mut().enumerate() {
        let id = TileId {
            z: z as u8,
            x: 0,
            y: 0,
        };
        let mut sum = 0u64;
        for x in 0..(1u32 << z) {
            for y in 0..(1u32 << z) {
                cover.tile_bins(TileId { z: z as u8, x, y }, |_, _, e| {
                    sum += e.iter().map(|e| e.1).sum::<u64>();
                });
            }
        }
        let _ = id;
        *a = sum;
    }
    assert!(area.iter().all(|a| *a == area[0] && *a > 0), "{area:?}");
}

/// The cells that meet each tile of level `z` of `w`, by tile column (row 0).
fn cells_per_tile(h: &HierIndex, w: &World, z: u8) -> std::collections::BTreeMap<u32, usize> {
    let mut out = std::collections::BTreeMap::new();
    for x in 0..(1u32 << z) {
        let b = TileId { z, x, y: 0 }.bounds(w);
        let n = h
            .cells()
            .iter()
            .filter(|c| {
                i64::from(c.rect[0]) < b[2]
                    && i64::from(c.rect[2]) > b[0]
                    && i64::from(c.rect[1]) < b[3]
                    && i64::from(c.rect[3]) > b[1]
            })
            .count();
        if n > 0 {
            out.insert(x, n);
        }
    }
    out
}

#[test]
fn every_tile_of_a_level_is_drawn_the_same_way_however_dense_it_is() {
    let f = fixture(12);
    let h = f.index();
    let mut s = ColourState::default().apply(&h, Op::Children(0)).unwrap();
    s = s.select(&h, Some(&[f.node("alpha")]), false).unwrap();
    let classes = s.classes(&h);
    let w = world();
    let counts = cells_per_tile(&h, &w, 4);
    let (&sparse, &least) = counts.iter().min_by_key(|(x, n)| (**n, **x)).unwrap();
    let (&dense, &most) = counts
        .iter()
        .max_by_key(|(x, n)| (**n, u32::MAX - **x))
        .unwrap();
    assert!(
        least < most,
        "the fixture has a dense and a sparse tile: {counts:?}"
    );
    // A limit between the two: the dense tile is over it, the sparse one is not.
    let decode = |x: u32| {
        let blob = super::tile::tile_with(&h, &classes, &w, TileId { z: 4, x, y: 0 }, least)
            .unwrap()
            .unwrap();
        sc_tiles::hier::decode(&blob, &limits()).unwrap()
    };
    let (a, b) = (decode(dense), decode(sparse));
    assert_eq!(
        a.bins.is_empty(),
        b.bins.is_empty(),
        "tile {dense} ({most} cells) and tile {sparse} ({least} cells) of one level are drawn the same way"
    );
    // The level is a raster for both, as its densest tile asks.
    assert!(!a.bins.is_empty() && !b.bins.is_empty());
    let levels = super::cover::Far::build(h.cells(), &w, least).unwrap();
    assert_eq!(levels.vector_from, 5);
    // With a limit the densest tile meets, every level from there on is vectors.
    let levels = super::cover::Far::build(h.cells(), &w, most).unwrap();
    assert!(!levels.raster(4) && levels.raster(0));
}

#[test]
fn a_bin_that_holds_a_selected_cell_is_drawn_as_selected() {
    let f = fixture(12);
    let h = f.index();
    let beta = f.node("beta");
    let mut s = ColourState::default().apply(&h, Op::Children(0)).unwrap();
    s = s.select(&h, Some(&[beta]), false).unwrap();
    let classes = s.classes(&h);
    // Bins of 2^26 / 256 DBU: the one cell of beta shares its bin with the cells of alpha.
    let w = World {
        origin: [0, 0],
        log2_side: 26,
        zmax: 4,
    };
    let beta_cells: Vec<[i32; 4]> = h
        .cells()
        .iter()
        .filter(|c| c.node == beta)
        .map(|c| c.rect)
        .collect();
    assert_eq!(beta_cells.len(), 1);
    let bin = (1i64 << 26) / 256;
    let col = i64::from(beta_cells[0][0]) / bin;
    let shared = h
        .cells()
        .iter()
        .filter(|c| !c.is_macro && i64::from(c.rect[0]) / bin == col)
        .count();
    assert!(
        shared > 2,
        "beta is a small part of its bin ({shared} cells)"
    );
    let blob = super::tile::tile_with(&h, &classes, &w, TileId { z: 0, x: 0, y: 0 }, 0)
        .unwrap()
        .unwrap();
    let t = sc_tiles::hier::decode(&blob, &limits()).unwrap();
    let here: Vec<_> = t
        .bins
        .iter()
        .filter(|b| i64::from(b.at[0]) == col)
        .collect();
    assert_eq!(here.len(), 1, "{:?}", t.bins);
    assert_ne!(here[0].class & sc_tiles::hier::SELECTED, 0, "{:?}", here[0]);
    assert_eq!(
        here[0].class & sc_tiles::hier::HUE_MASK,
        classes[beta as usize] & 15
    );
    assert_eq!(
        here[0].cover, 255,
        "a selected bin is drawn at full strength"
    );
    // The other bins are dimmed.
    assert!(
        t.bins
            .iter()
            .filter(|b| i64::from(b.at[0]) != col)
            .all(|b| b.class & sc_tiles::hier::DIMMED != 0)
    );
}

/// What the index and its tiles are, as text.
fn fingerprint(h: &HierIndex) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    for n in 0..h.len() {
        let _ = write!(
            s,
            "{n} {:?} {:?} {:?} {:?} {:?};",
            h.own(n),
            h.sub(n),
            h.children(n, Sort::Name),
            h.children(n, Sort::Area),
            h.sub(n).centre()
        );
    }
    let _ = write!(s, "{:?}", h.cells());
    for row in 0..64 {
        let _ = write!(s, "{:?}", h.node_of_row(row));
    }
    let classes = ColourState::default()
        .apply(h, Op::Children(0))
        .unwrap()
        .classes(h);
    let levels = super::cover::Far::build(h.cells(), &world(), 0).unwrap();
    for z in 0..=3u8 {
        let t = super::tile::tile_in(h, &classes, &world(), TileId { z, x: 0, y: 0 }, &levels);
        let _ = write!(s, "{z}:{:?}", t.unwrap());
    }
    s
}

#[test]
fn the_index_and_its_tiles_do_not_depend_on_the_thread_count_or_the_chunks() {
    let f = fixture(12);
    let snap = f.ctx.db.snapshot();
    let d = &snap.design;
    // Chunks of two instance rows: the join of the chunks is exercised, not one chunk.
    let one = craft_kernel::run_at(1, || HierIndex::build_with(d, 2))
        .unwrap()
        .unwrap();
    let many = craft_kernel::run_at(4, || HierIndex::build_with(d, 2))
        .unwrap()
        .unwrap();
    let whole = HierIndex::build(d).unwrap();
    let (a, b, c) = (
        craft_kernel::run_at(1, || fingerprint(&one)).unwrap(),
        craft_kernel::run_at(4, || fingerprint(&many)).unwrap(),
        fingerprint(&whole),
    );
    assert!(a.len() > 500);
    assert_eq!(a, b, "one thread and four");
    assert_eq!(a, c, "chunks of two rows and one chunk");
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

#[test]
fn a_poll_with_the_version_it_has_gets_the_version_and_the_digest_only() {
    let mut f = fixture(0);
    let v = f
        .run("view.colour", json!({"op": "children", "node": 0}))
        .unwrap();
    let version = v["version"].as_u64().unwrap();
    assert_eq!(v["unchanged"], false);
    let same = f.run("view.colour", json!({"since": version})).unwrap();
    assert_eq!(same["unchanged"], true);
    assert_eq!(same["colours"], json!([]), "no rows");
    assert_eq!(same["digest"], v["digest"]);
    // Another version gets the whole state again.
    let beta = f.node("beta");
    let v2 = f
        .run("view.colour", json!({"op": "clear", "node": beta}))
        .unwrap();
    assert_ne!(v2["version"], v["version"]);
    let old = f.run("view.colour", json!({"since": version})).unwrap();
    assert_eq!(old["unchanged"], false);
    assert_eq!(old["colours"].as_array().unwrap().len(), 3);
}

#[test]
fn one_command_selects_every_match_and_one_shows_or_hides_every_colour() {
    let mut f = fixture(12);
    let v = f
        .run("view.select", json!({"op": "set", "pattern": "*C*"}))
        .unwrap();
    assert_eq!(
        v["selection"].as_array().unwrap().len(),
        15,
        "every match, ancestors not"
    );
    assert_eq!(v["version"], 1, "one change");
    let v = f
        .run(
            "view.select",
            json!({"op": "add", "pattern": "alpha", "nodes": [0]}),
        )
        .unwrap();
    assert_eq!(v["selection"].as_array().unwrap().len(), 17);
    let e = f
        .run("view.select", json!({"op": "set", "pattern": ""}))
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_INVALID);
    f.run("view.colour", json!({"op": "children", "node": 0}))
        .unwrap();
    let version = f.run("view.colour", json!({})).unwrap()["version"]
        .as_u64()
        .unwrap();
    let hidden = f
        .run("view.colour", json!({"op": "visible", "on": false}))
        .unwrap();
    assert_eq!(
        hidden["version"].as_u64().unwrap(),
        version + 1,
        "one change for all"
    );
    assert!(
        hidden["colours"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["hidden"] == true)
    );
    let shown = f
        .run("view.colour", json!({"op": "visible", "on": true}))
        .unwrap();
    assert!(
        shown["colours"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["hidden"] == false)
    );
}

#[test]
fn the_numbers_the_panel_shows_are_in_the_answer() {
    let mut f = fixture(0);
    let (alpha, inner) = (f.node("alpha"), f.node("alpha/inner"));
    // Nine cells: u0 in the top, five in alpha (three of them in inner), one in each of beta, g[10], g[2].
    let v = f
        .run(
            "view.colour",
            json!({"op": "set", "node": alpha, "slot": 1}),
        )
        .unwrap();
    assert_eq!(v["uncoloured_cells"], 4, "u0, beta, g[10] and g[2]");
    assert!((v["own_share"].as_f64().unwrap() - 100.0 * 2.0 / 316.0).abs() < 1e-9);
    assert_eq!(v["colours_total"], 1);
    let v = f
        .run(
            "view.colour",
            json!({"op": "visible", "node": alpha, "on": false}),
        )
        .unwrap();
    assert_eq!(v["uncoloured_cells"], 9, "a hidden colour reaches no cell");
    // alpha and inner selected together are five cells, not eight.
    let v = f
        .run("view.select", json!({"op": "set", "nodes": [inner, alpha]}))
        .unwrap();
    assert_eq!(v["selected_cells"], 5);
    let v = f
        .run("view.select", json!({"op": "set", "nodes": [inner]}))
        .unwrap();
    assert_eq!(v["selected_cells"], 3);
    // The rows say where the cluster is: its centre is inside its box.
    let o = f
        .run("design.object", json!({"ref": format!("hier:{alpha}")}))
        .unwrap();
    let centre: Vec<i32> = field(&o, "centre")
        .unwrap()
        .split(' ')
        .map(|x| x.parse().unwrap())
        .collect();
    let b = o["rect"].as_array().unwrap();
    assert!(
        centre[0] >= b[0].as_i64().unwrap() as i32 && centre[0] <= b[2].as_i64().unwrap() as i32
    );
}

#[test]
fn the_owner_of_a_cell_can_be_asked_by_its_row() {
    let mut f = fixture(0);
    let snap = f.ctx.db.snapshot();
    let d = &snap.design;
    let row = (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && &*d.inst_name(i) == "alpha/inner/b1")
        .unwrap();
    let o = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "owner": format!("row:{row}"), "fields": ["path"]}),
        )
        .unwrap();
    let paths: Vec<&str> = o["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| field(i, "path").unwrap())
        .collect();
    assert_eq!(paths, ["", "alpha", "alpha/inner"]);
    let e = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "owner": "row:99999"}),
        )
        .unwrap_err();
    assert_eq!(e.code(), &INSPECT_NOT_FOUND);
}

/// N4: with more coloured nodes than one answer has rows, nothing of the state is lost: the rows
/// page with `after` and `next`, the colour of any node comes from `nodes`, and the hues in use,
/// the number shown and the level are the state's, not the first page's.
#[test]
fn more_than_500_colours_page_and_the_colour_of_any_node_is_asked_by_number() {
    let mut f = fixture(600);
    let out = f
        .run("view.colour", json!({"op": "depth", "depth": 1}))
        .unwrap();
    // u0 is a cell; alpha, beta, g[10], g[2] and m0 to m599 are the 604 nodes at level 1.
    assert_eq!(out["colours_total"], 604);
    assert_eq!(out["colours"].as_array().unwrap().len(), 500);
    assert_eq!(out["visible_total"], 604);
    assert_eq!(out["depth"], 1);
    assert_eq!(out["used"].as_array().unwrap().len(), 12);
    let next = out["next"].as_u64().expect("more rows follow");
    let page = f
        .run("view.colour", json!({"after": next, "limit": 50}))
        .unwrap();
    let rows = page["colours"].as_array().unwrap();
    assert_eq!(rows.len(), 50);
    assert!(rows.iter().all(|r| r["node"].as_u64().unwrap() > next));
    let mut after = page["next"].as_u64().unwrap();
    let mut seen = 550;
    loop {
        let p = f
            .run("view.colour", json!({"after": after, "limit": 50}))
            .unwrap();
        seen += p["colours"].as_array().unwrap().len();
        match p["next"].as_u64() {
            Some(n) => after = n,
            None => break,
        }
    }
    assert_eq!(seen, 604, "every row is on a page");
    // A node past the first 500 rows, and a cell's scope inside one (inherited).
    let last = f.node("m599");
    let inner = f.node("alpha/inner");
    let alpha = f.node("alpha");
    let shown = f
        .run("view.colour", json!({"nodes": [last, inner, 0]}))
        .unwrap();
    let s = shown["shown"].as_array().unwrap();
    assert_eq!(s.len(), 3);
    assert_eq!(s[0]["node"], last);
    assert_eq!(s[0]["from"], last);
    assert!(s[0]["slot"].as_u64().is_some());
    assert_eq!(s[1]["from"], alpha, "inner shows the colour of alpha");
    assert!(
        s[2]["slot"].is_null() && s[2]["from"].is_null(),
        "the top has none"
    );
    // A hidden colour is none.
    f.run(
        "view.colour",
        json!({"op": "visible", "node": alpha, "on": false}),
    )
    .unwrap();
    let s = f.run("view.colour", json!({"nodes": [inner]})).unwrap();
    assert!(s["shown"][0]["slot"].is_null() && s["shown"][0]["from"].is_null());
    assert_eq!(s["visible_total"], 603);
    // Bounds.
    let code = |f: &mut Fixture, p: Value| f.run("view.colour", p).unwrap_err().code().clone();
    assert_eq!(code(&mut f, json!({"limit": 0})), INSPECT_INVALID);
    assert_eq!(code(&mut f, json!({"limit": 501})), INSPECT_INVALID);
    let many: Vec<u32> = (0..201).collect();
    assert_eq!(code(&mut f, json!({"nodes": many})), INSPECT_INVALID);
    assert_eq!(
        code(&mut f, json!({"op": "clear_all", "nodes": [0]})),
        INSPECT_INVALID
    );
    assert_eq!(code(&mut f, json!({"nodes": [99_999]})), INSPECT_INVALID);
}

/// A window asks the colours of the nodes in fixed blocks, so the request of a state is the same
/// whatever rows are on screen: the block starts at a node, is clipped at the end of the
/// hierarchy and gives what `nodes` gives for the same nodes, in full also with `since`.
#[test]
fn a_block_of_shown_colours_is_clipped_and_equals_the_nodes_it_covers() {
    let mut f = fixture(600);
    let out = f
        .run("view.colour", json!({"op": "depth", "depth": 1}))
        .unwrap();
    let version = out["version"].as_u64().unwrap();
    let block = f
        .run(
            "view.colour",
            json!({"shown_from": 0, "since": version, "limit": 1}),
        )
        .unwrap();
    let rows = block["shown"].as_array().unwrap();
    assert_eq!(rows.len(), 200);
    assert_eq!(rows[0]["node"], 0);
    assert_eq!(rows[199]["node"], 199);
    let ids: Vec<u32> = (0..200).collect();
    let by_nodes = f
        .run("view.colour", json!({"nodes": ids, "limit": 1}))
        .unwrap();
    assert_eq!(block["shown"], by_nodes["shown"]);
    assert_eq!(block["version"], by_nodes["version"]);
    // The last block ends with the hierarchy.
    let len = f.run("view.colour", json!({"shown_from": 600})).unwrap()["shown"]
        .as_array()
        .unwrap()
        .len();
    assert!(len > 0 && len < 200, "{len}");
    // `since` does not choose the state: the answer names its own version.
    let other = f
        .run("view.colour", json!({"shown_from": 0, "since": 9999}))
        .unwrap();
    assert_eq!(other["version"], version);
    // Bounds.
    let code = |f: &mut Fixture, p: Value| f.run("view.colour", p).unwrap_err().code().clone();
    assert_eq!(code(&mut f, json!({"shown_from": 99_999})), INSPECT_INVALID);
    assert_eq!(
        code(&mut f, json!({"shown_from": 0, "nodes": [1]})),
        INSPECT_INVALID
    );
    assert_eq!(
        code(&mut f, json!({"op": "clear_all", "shown_from": 0})),
        INSPECT_INVALID
    );
}

/// A flattened design with the names of the top of CVA6: `ex_unit_stage` comes first in tree
/// order and also holds the characters of `ex_st`, so a list in tree order would put it first.
fn cva6_like() -> Fixture {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs()).unwrap();
    let buf = MasterRef::LibCell(LibCellId::new(1));
    let top = t.add_module("cva6");
    t.set_top(Some(top)).unwrap();
    for (inst, module) in [
        ("ex_unit_stage", "unit"),
        ("gen_cache_wt.i_cache_subsystem", "wt_cache_subsystem"),
        ("i_frontend", "frontend"),
        ("id_stage_i", "id_stage"),
        ("issue_stage_i", "issue_stage"),
        ("ex_stage_i", "ex_stage"),
        ("commit_stage_i", "commit_stage"),
        ("csr_regfile_i", "csr_regfile"),
    ] {
        let m = t.add_module(module);
        t.add_inst(craft_db::ROOT_SCOPE, "c0", m, buf).unwrap();
        t.add_inst(craft_db::ROOT_SCOPE, inst, top, MasterRef::Module(m))
            .unwrap();
    }
    let _ = t.commit("d");
    let mut t = db.begin();
    craft_db::flatten(&mut t).unwrap();
    let _ = t.commit("flat");
    let mut ctx = Ctx::new(db);
    let view = Arc::new(ViewHier::default());
    ctx.env.provided.put(Arc::clone(&view));
    Fixture {
        ctx,
        reg: runner(),
        view,
    }
}

/// F1: `design.find` on `hier_node` with `match` `fuzzy` is the one matcher of names: `ex_st`,
/// `exstage` and `exstg` find `ex_stage_i` as the best match, first in the answer (after its
/// ancestor), with its score and the characters of its name that matched; a module name matches
/// too, with its positions; `count` and the cursor work as with a glob.
#[test]
fn a_fuzzy_filter_of_the_hierarchy_finds_ex_stage_i_best_first() {
    let mut f = cva6_like();
    for pat in ["ex_st", "exstage", "exstg"] {
        let r = f
            .run(
                "design.find",
                json!({"kind": "hier_node", "name": pat, "match": "fuzzy", "fields": ["matched"]}),
            )
            .unwrap();
        let items = r["items"].as_array().unwrap();
        let first = items
            .iter()
            .find(|i| field(i, "matched") == Some("true"))
            .unwrap_or_else(|| panic!("{pat}: a match"));
        assert_eq!(
            first["name"], "ex_stage_i",
            "{pat}: the best match first: {r}"
        );
        assert!(first["score"].as_u64().unwrap() > 0, "{pat}: {first}");
        let pos: Vec<u64> = first["positions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_u64().unwrap())
            .collect();
        let name: Vec<char> = "ex_stage_i".chars().collect();
        let picked: String = pos.iter().map(|&p| name[p as usize]).collect();
        assert_eq!(
            picked.replace('_', ""),
            pat.replace('_', ""),
            "{pat}: the positions are the characters typed"
        );
    }
    // The order: ex_stage_i before ex_unit_stage, which comes first in tree order.
    let r = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "name": "ex_st", "match": "fuzzy", "fields": ["matched"]}),
        )
        .unwrap();
    let matched: Vec<&str> = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| field(i, "matched") == Some("true"))
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(matched[..2], ["ex_stage_i", "ex_unit_stage"], "{r}");
    // A module name: `wtcs` is in `wt_cache_subsystem` only.
    let r = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "name": "wtcsub", "match": "fuzzy", "fields": ["matched"]}),
        )
        .unwrap();
    let hit = r["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| field(i, "matched") == Some("true"))
        .unwrap();
    assert_eq!(hit["module"], "wt_cache_subsystem");
    assert!(
        !hit["module_positions"].as_array().unwrap().is_empty(),
        "{hit}"
    );
    // Count and a cursor of one match a page.
    let r = f
        .run(
            "design.find",
            json!({"kind": "hier_node", "name": "stage", "match": "fuzzy", "count": true}),
        )
        .unwrap();
    let total = r["count"].as_u64().unwrap();
    assert!(total >= 5, "{r}");
    let mut seen = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut p = json!({"kind": "hier_node", "name": "stage", "match": "fuzzy", "limit": 1,
                           "fields": ["matched"]});
        if let Some(a) = &after {
            p["after"] = json!(a);
        }
        let r = f.run("design.find", p).unwrap();
        for i in r["items"].as_array().unwrap() {
            if field(i, "matched") == Some("true") {
                seen.push(i["score"].as_u64().unwrap());
            }
        }
        match r["next"].as_str() {
            Some(n) => after = Some(n.to_owned()),
            None => break,
        }
    }
    assert_eq!(seen.len() as u64, total, "every match once over the pages");
    assert!(
        seen.windows(2).all(|w| w[0] >= w[1]),
        "the pages go from the best score down: {seen:?}"
    );
    // `view.select` takes the same pattern and mode: Enter selects every match.
    let r = f
        .run(
            "view.select",
            json!({"op": "set", "pattern": "exstg", "match": "fuzzy"}),
        )
        .unwrap();
    let ex = f.node("ex_stage_i");
    assert!(
        r["selection"].as_array().unwrap().contains(&json!(ex)),
        "{r}"
    );
}

/// The first matches of every parent and the counts of the rest, from the list of every match in
/// rank order: one plain pass, the reference of the parallel grouping.
fn grouped_by_hand(h: &HierIndex, list: &[u32]) -> (Vec<u32>, Vec<(u32, u32)>) {
    let mut by_parent: std::collections::BTreeMap<Option<u32>, Vec<u32>> =
        std::collections::BTreeMap::new();
    for &m in list {
        by_parent.entry(h.parent(m)).or_default().push(m);
    }
    let first = super::index::GROUP_FIRST;
    let mut eligible: Vec<u32> = list
        .iter()
        .copied()
        .filter(|m| by_parent[&h.parent(*m)].iter().take(first).any(|x| x == m))
        .collect();
    eligible.dedup();
    let mut more: Vec<(u32, u32)> = by_parent
        .values()
        .filter(|g| g.len() > first)
        .map(|g| (g[first - 1], (g.len() - first) as u32))
        .collect();
    more.sort_unstable();
    (eligible, more)
}

/// F1 and I1: the fuzzy matches of the hierarchy, their order and their grouping by parent are the
/// same at one thread and at many, over more matches than one task groups, and the grouping is
/// the one a plain pass gives.
#[test]
fn the_fuzzy_matches_are_the_same_at_any_thread_count() {
    let f = fixture(9000);
    let h = f.index();
    for pat in ["m12", "g1", "c", "m"] {
        let one = craft_kernel::serial(|| h.matched(crate::inspect::Mode::Fuzzy, pat));
        // The cache would answer the second call: a fresh index matches again.
        let f2 = fixture(9000);
        let many = f2.index().matched(crate::inspect::Mode::Fuzzy, pat);
        assert!(!one.list.is_empty(), "{pat}");
        assert_eq!(one.list, many.list, "{pat}");
        assert_eq!(one.eligible, many.eligible, "{pat}");
        assert_eq!(one.more, many.more, "{pat}");
        let (eligible, more) = grouped_by_hand(&h, &one.list);
        assert_eq!(one.eligible, eligible, "{pat}");
        assert_eq!(one.more, more, "{pat}");
    }
    // `m` matches more than one task of the grouping (4096) under the top.
    assert!(h.matched(crate::inspect::Mode::Fuzzy, "m").list.len() > 4096);
}

/// I1: the cache of the filter is bounded in bytes: an answer above the budget is given in full
/// and not kept, the answers that fit are kept, and the bytes kept never pass the budget.
#[test]
fn the_cache_of_the_filter_keeps_at_most_its_budget_of_bytes() {
    use crate::inspect::Mode;
    let f = fixture(9000);
    let h = f.index();
    let big = h.matched(Mode::Fuzzy, "m").bytes();
    let small = h.matched(Mode::Fuzzy, "m12").bytes();
    assert!(big > 4 * small, "{big} {small}");
    // A fresh index with a budget between the two.
    let f = fixture(9000);
    let h = f.index();
    let budget = big - 1;
    h.set_match_budget(budget);
    let m = h.matched(Mode::Fuzzy, "m");
    assert!(m.list.len() > 4096, "the answer is given in full");
    assert_eq!(h.cached().0, Vec::<String>::new(), "and not kept");
    for pat in ["m12", "m13", "m14"] {
        let _ = h.matched(Mode::Fuzzy, pat);
    }
    let (kept, bytes) = h.cached();
    assert_eq!(kept, ["m12", "m13", "m14"]);
    assert!(bytes <= budget);
    // Room for one large answer only: the older ones go.
    h.set_match_budget(big + small);
    let _ = h.matched(Mode::Fuzzy, "m");
    let (kept, bytes) = h.cached();
    assert_eq!(kept, ["m14", "m"], "{bytes}");
    assert!(bytes <= big + small);
}

/// I2: the numbers of a state (uncoloured cells, hues in use, level, shown and selected counts)
/// are made once per state, not on every answer: a series of `get`s with `nodes` and `after` (which
/// skip the `since` shortcut) makes no new summary, and a change makes one.
#[test]
fn the_numbers_of_a_state_are_made_once_per_state() {
    use std::sync::atomic::Ordering;
    let mut f = fixture(30);
    f.run("view.colour", json!({"op": "depth", "depth": 1}))
        .unwrap();
    let first = f.run("view.colour", json!({"nodes": [0, 1]})).unwrap();
    let made = f.view.store().made.load(Ordering::SeqCst);
    for i in 0..5u32 {
        let r = f
            .run("view.colour", json!({"nodes": [i], "after": i, "limit": 3}))
            .unwrap();
        assert_eq!(r["uncoloured_cells"], first["uncoloured_cells"]);
        assert_eq!(r["used"], first["used"]);
        let r = f.run("view.select", json!({})).unwrap();
        assert_eq!(r["visible_total"], first["visible_total"]);
    }
    assert_eq!(
        f.view.store().made.load(Ordering::SeqCst),
        made,
        "no summary per answer"
    );
    f.run("view.select", json!({"op": "set", "nodes": [1]}))
        .unwrap();
    assert_eq!(
        f.view.store().made.load(Ordering::SeqCst),
        made + 1,
        "one for the new state"
    );
}

/// I3: a tile of a vector level waits only for the decision of the levels and never builds the
/// pyramid; a raster tile builds it (or waits for it); in a served view the pyramid is built in the
/// background right after the index, before any tile asks.
#[test]
fn the_pyramid_is_built_off_the_request_path_and_a_vector_tile_never_waits_for_it() {
    let f = fixture(12);
    let h = f.index();
    // As `every_tile_of_a_level_is_drawn_the_same_way`: tiles of a few cells, so the coarse levels
    // are rasters.
    h.set_vector_max(3);
    let w = world();
    let classes = ColourState::default()
        .apply(&h, Op::Children(0))
        .unwrap()
        .classes(&h);
    let vector_from = h.vector_from(&w).unwrap();
    assert!(vector_from > 0 && vector_from <= w.zmax, "{vector_from}");
    let _ = super::tile::tile(
        &h,
        &classes,
        &w,
        TileId {
            z: vector_from,
            x: 0,
            y: 0,
        },
    )
    .unwrap();
    assert!(!h.cover_built(&w), "a vector tile builds no pyramid");
    let _ = super::tile::tile(&h, &classes, &w, TileId { z: 0, x: 0, y: 0 }).unwrap();
    assert!(h.cover_built(&w), "a raster tile has the pyramid");

    // A served view whose level 0 is a raster: the index starts the build of the pyramid on its
    // own thread.
    let view = super::ViewHier::for_world_with(w, 3);
    let snap = f.ctx.db.snapshot();
    let served = Arc::clone(view.index(&snap.design).unwrap());
    view.join_builder();
    assert!(
        served.cover_built(&w),
        "the pyramid is built after the index without a tile"
    );
    assert!(served.cover(&w).unwrap().is_some(), "a pyramid, not none");
}

/// I4: a view that is retired or dropped stops the background build of its pyramid: a retired
/// view starts none, a stopped build keeps nothing (the next caller builds it), and a drop tells
/// the build to stop.
#[test]
fn a_retired_or_dropped_view_stops_the_build_of_its_pyramid() {
    let f = fixture(12);
    let w = world();
    let snap = f.ctx.db.snapshot();
    let view = super::ViewHier::for_world_with(w, 3);
    view.retire();
    let h = Arc::clone(view.index(&snap.design).unwrap());
    view.join_builder();
    assert!(!h.cover_built(&w), "a retired view starts no build");
    assert!(
        h.cover_until(&w, &|| true).unwrap().is_none(),
        "a build told to stop gives up"
    );
    assert!(!h.cover_built(&w), "and keeps nothing");
    assert!(h.cover(&w).unwrap().is_some(), "the next caller builds it");
    assert_eq!(Arc::strong_count(&h), 2, "the index and the view's own");
    let view = super::ViewHier::for_world_with(w, 3);
    let stop = view.stop_flag();
    let _ = view.index(&snap.design).unwrap();
    drop(view);
    assert!(
        stop.load(std::sync::atomic::Ordering::SeqCst),
        "a drop stops it"
    );
}

/// The answer of `view.colour` names the state by the digest kept with it, not by a hash of the
/// state on every answer.
#[test]
fn an_answer_takes_the_digest_kept_with_its_state() {
    let f = fixture(12);
    let h = f.index();
    let s = ColourState::default().apply(&h, Op::Children(0)).unwrap();
    assert_ne!(s.digest(), "kept");
    let e = super::colour::Entry::named(s, "kept");
    let out = super::commands::out(&h, 3, &e, &super::commands::Page::default());
    assert_eq!(out.digest, "kept");
}

/// I3: the counts of the levels and the pyramid are the same at one thread and at many, over more
/// entries than one task of their passes takes.
#[test]
fn the_levels_and_the_pyramid_do_not_depend_on_the_thread_count() {
    let f = fixture(9000);
    let h = f.index();
    let w = World {
        origin: [0, 0],
        log2_side: 30,
        zmax: 10,
    };
    let run = |threads: usize| {
        craft_kernel::pool::run_at(threads, || {
            let most = super::cover::densest(h.cells(), &w).unwrap();
            let cover = super::cover::Cover::build(h.cells(), &w, 6)
                .unwrap()
                .unwrap();
            let mut bins = Vec::new();
            for z in 0..=6u8 {
                for x in 0..(1u32 << z).min(8) {
                    cover.tile_bins(TileId { z, x, y: 0 }, |c, r, e| {
                        bins.push((z, x, c, r, e.to_vec()));
                    });
                }
            }
            (most, cover.entries(), bins)
        })
        .unwrap()
    };
    let one = run(1);
    assert!(one.1 > 0 && !one.2.is_empty());
    assert_eq!(one, run(8));
}
