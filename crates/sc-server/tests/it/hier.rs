//! The hierarchy of a served view: `design.object` and `design.find` on `hier_node`, the colours
//! and the selection of `view.colour` and `view.select` shared by every request of the view, and the
//! group `hier-<digest>` of the tile route, each against what a session gives for the same design.

use std::path::{Path, PathBuf};

use craft_cmd_base::BuildId;
use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_tiles::http::{Conn, Target};
use serde_json::{Value, json};

use crate::cmd::post;
use crate::fixture::Running;
use crate::timing::{checkpoint, serve};

fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Value {
    let out = reg
        .command(id)
        .unwrap()
        .run_json(ctx, p)
        .unwrap_or_else(|d| panic!("{id}: {} {}", d.code().as_str(), d.message));
    serde_json::from_str(&out.to_string()).unwrap()
}

const HIER_V: &str = "module ff (clk, d, q);\n  input clk;\n  input d;\n  output q;\n  \
    sky130_fd_sc_hd__dfxtp_1 u (.CLK(clk), .D(d), .Q(q));\nendmodule\n\
    module top (clk, a, y);\n  input clk;\n  input a;\n  output y;\n  wire n1, n2;\n  \
    ff f1 (.clk(clk), .d(a), .q(n1));\n  ff f2 (.clk(clk), .d(n1), .q(n2));\n  \
    sky130_fd_sc_hd__inv_1 u_i (.A(n2), .Y(y));\nendmodule\n";

/// A flattened two-level design with every cell placed on a row.
fn hier_session(dir: &Path) -> (Registry, Ctx) {
    let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
    let hd = PathBuf::from(std::env::var_os("SC_SKY130_HD").expect("run inside nix develop"));
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let sclib = dir.join("hd.sclib").display().to_string();
    let mut ctx = Ctx::new(craft_db::Db::new());
    for def in reg.knobs() {
        ctx.env.knobs.insert(def.name.clone(), def.default.clone());
    }
    run(
        &reg,
        "lib.build",
        &mut ctx,
        json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": sclib,
        }),
    );
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib]}),
    );
    let v = dir.join("hier.v");
    std::fs::write(&v, HIER_V).unwrap();
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]}));
    run(&reg, "design.flatten", &mut ctx, json!({}));
    let rows: Vec<u32> = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .filter(|&i| {
                *d.insts.alive.get(i)
                    && matches!(*d.insts.master.get(i), craft_db::MasterRef::LibCell(_))
            })
            .collect()
    };
    let mut t = ctx.db.begin();
    for (k, i) in rows.into_iter().enumerate() {
        let at = Point {
            x: 20_000 * i32::try_from(k + 1).unwrap(),
            y: 30_000,
        };
        t.place(InstId::new(i), at, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = t.commit("place");
    (reg, ctx)
}

fn bare(mut v: Value) -> Value {
    v.as_object_mut().unwrap().remove("content_id").unwrap();
    v
}

fn tile(server: &Running, group: &str) -> (u16, Vec<u8>) {
    let mut c = Conn::connect(&Target::Unix(server.sock.clone())).unwrap();
    let r = c
        .get(&format!("/v1/t/{}/{group}/0/0/0", server.cid))
        .unwrap();
    (r.status, r.body)
}

fn served() -> (tempfile::TempDir, Registry, Ctx, Running) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, ctx) = hier_session(dir.path());
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    (dir, reg, ctx, server)
}

#[test]
fn the_hierarchy_queries_give_a_served_view_what_a_session_gives() {
    let (_dir, reg, mut ctx, server) = served();
    for (name, p) in [
        (
            "design.object",
            json!({"ref": "hier:0", "include": ["children", "path"], "sort": "name"}),
        ),
        ("design.object", json!({"ref": "hier:1", "include": "path"})),
        (
            "design.find",
            json!({"kind": "hier_node", "name": "*f2*", "fields": ["matched", "cells", "area"]}),
        ),
        (
            "design.find",
            json!({"kind": "hier_node", "owner": "inst:f1/u", "fields": ["path"]}),
        ),
    ] {
        let (status, served) = post(&server, name, &p);
        assert_eq!(status, 200, "{name} {p}: {served}");
        assert_eq!(
            bare(served),
            run(&reg, name, &mut ctx, p.clone()),
            "{name} {p}"
        );
    }
    // Both the children and the counts are those of the design: f1, f2 and the inverter in the top.
    let (_, o) = post(
        &server,
        "design.object",
        &json!({"ref": "hier:0", "include": "children"}),
    );
    assert_eq!(o["children"]["items"].as_array().unwrap().len(), 2);
    let (status, e) = post(&server, "design.object", &json!({"ref": "hier:99"}));
    assert_eq!(status, 404, "{e}");
    assert_eq!(
        e["error"]["code"]
            .as_str()
            .or(e["code"].as_str())
            .unwrap_or(""),
        "not_found",
        "{e}"
    );
}

#[test]
fn the_colours_are_one_state_of_the_view_and_name_the_tile_group() {
    let (_dir, _reg, _ctx, server) = served();
    // Nothing is coloured: the group of the empty state has no cells.
    let (status, v) = post(&server, "view.colour", &json!({}));
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        (v["version"].as_u64(), v["digest"].as_str()),
        (Some(0), Some("0"))
    );
    assert_eq!(tile(&server, "hier-0").0, 204);
    let (_, v) = post(
        &server,
        "view.colour",
        &json!({"op": "children", "node": 0}),
    );
    assert_eq!(v["version"], 1);
    assert_eq!(v["colours"].as_array().unwrap().len(), 2);
    let d1 = v["digest"].as_str().unwrap().to_owned();
    // Every later request, from anywhere, sees the state.
    let (_, again) = post(&server, "view.colour", &json!({}));
    assert_eq!(again["digest"], d1.as_str());
    let (status, body) = tile(&server, &format!("hier-{d1}"));
    assert_eq!(status, 200);
    let t = sc_tiles::hier::decode(&body, &sc_tiles::Limits::default()).unwrap();
    assert_eq!(
        t.cells.len(),
        2,
        "the two flops; the inverter of the top is uncoloured"
    );
    assert!(
        t.cells
            .iter()
            .all(|c| (1..=12).contains(&(c.class & sc_tiles::hier::HUE_MASK)))
    );
    // A selection is a new state and a new group; the one before is still served.
    let (_, v) = post(&server, "view.select", &json!({"op": "set", "nodes": [1]}));
    assert_eq!(v["version"], 2);
    let d2 = v["digest"].as_str().unwrap().to_owned();
    assert_ne!(d1, d2);
    let (status, body) = tile(&server, &format!("hier-{d2}"));
    assert_eq!(status, 200);
    let t = sc_tiles::hier::decode(&body, &sc_tiles::Limits::default()).unwrap();
    assert!(
        t.cells
            .iter()
            .any(|c| c.class & sc_tiles::hier::SELECTED != 0)
    );
    assert!(
        t.cells
            .iter()
            .any(|c| c.class & sc_tiles::hier::DIMMED != 0)
    );
    assert!(
        t.cells
            .iter()
            .all(|c| c.class & sc_tiles::hier::HUE_MASK != 0),
        "the hue stays under the selection"
    );
    assert_eq!(tile(&server, &format!("hier-{d1}")).0, 200);
    // A digest that is not a state of the view is not a group.
    assert_eq!(tile(&server, "hier-0123456789abcdef").0, 404);
    // Only the last eight states are kept: nine more changes drop the first.
    for slot in 0..9 {
        post(
            &server,
            "view.colour",
            &json!({"op": "set", "node": 1, "slot": slot}),
        );
    }
    assert_eq!(tile(&server, &format!("hier-{d1}")).0, 404);
    // A bad request is the caller's.
    let (status, _) = post(
        &server,
        "view.colour",
        &json!({"op": "set", "node": 1, "slot": 40}),
    );
    assert_eq!(status, 400);
}
