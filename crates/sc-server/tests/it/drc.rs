//! The rule check of a served view: `route.check` on the job `drc:<scope>`, its state on the job
//! route, the markers as objects of `design.find` and `design.object`, and the marker and bin
//! layers of the tile route, each against what a session gives for the same design.

use std::time::{Duration, Instant};

use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::PlaceStatus;
use sc_tiles::http::{Conn, Target};
use serde_json::{Value, json};

use crate::cmd::post;
use crate::fixture::Running;
use crate::timing::{call, checkpoint, get, run, serve, session};

/// The state of job `key` of the view.
fn job_state(server: &Running, key: &str) -> Value {
    get(server, &format!("/v1/{}/job/{key}/state", server.cid)).1
}

/// Waits until job `key` is ready.
pub(crate) fn ready_job(server: &Running, key: &str) {
    let t = Instant::now();
    loop {
        let s = job_state(server, key);
        match s["state"].as_str() {
            Some("ready") => return,
            Some("running" | "not_run") => {}
            other => panic!("job {key} is {other:?}: {s}"),
        }
        assert!(t.elapsed() < Duration::from_secs(120), "stuck: {s}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The small design with instance 1 placed on instance 0: their pins overlap, so the check of
/// every shape finds shorts and spacing violations between their nets.
fn overlapping(dir: &std::path::Path) -> (sc_app::Registry, craft_kernel::Ctx, Running) {
    let (reg, mut ctx) = session(dir, false);
    let mut t = ctx.db.begin();
    t.place(
        InstId::new(1),
        Point {
            x: 20_000,
            y: 30_000,
        },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = t.commit("overlap");
    let server = serve(dir, &checkpoint(&ctx, dir));
    (reg, ctx, server)
}

fn bare(mut v: Value) -> Value {
    v.as_object_mut().unwrap().remove("content_id");
    v
}

#[test]
fn the_markers_of_a_served_check_are_those_of_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx, server) = overlapping(dir.path());
    let check = json!({"scope": "all", "require": "report"});
    let want = run(&reg, "route.check", &mut ctx, check.clone());
    let total = want["violations"].as_u64().unwrap();
    assert!(total > 0, "the fixture has violations: {want}");
    // Before the check of the scope has run, the markers are not there.
    let find = json!({"kind": "marker", "under": "drc:all", "limit": 3});
    let (status, v) = post(&server, "design.find", &find);
    assert_eq!(
        (status, v["error"]["diagnostic"]["code"].as_str()),
        (409, Some("APP1422")),
        "{v}"
    );
    // The command starts the job and answers with its state, then with the session's answer.
    let (status, v) = post(&server, "route.check", &check);
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["job"], "drc:all");
    ready_job(&server, "drc:all");
    let (status, got) = post(&server, "route.check", &check);
    assert_eq!(status, 200, "{got}");
    assert_eq!(bare(got).to_string(), want.to_string());
    let state = job_state(&server, "drc:all");
    assert_eq!(state["markers"].as_u64(), Some(total), "{state}");
    assert_eq!(state["scope"], "all");
    // Pages, filters, counts and objects agree with the session.
    let rule = want["rules"][0]["rule"].as_str().unwrap().to_owned();
    let layer = want["layers"][0]["layer"].as_str().unwrap().to_owned();
    let first = run(
        &reg,
        "design.find",
        &mut ctx,
        json!({"kind": "marker", "under": "drc:all", "limit": 2, "fields": ["rect", "owners"]}),
    );
    let rect: Vec<i64> = first["items"][0]["fields"][0]["value"]
        .as_str()
        .unwrap()
        .split(' ')
        .map(|x| x.parse().unwrap())
        .collect();
    // An owner that is an object of the design: the first one among the markers.
    let mut owner = Value::Null;
    for i in 0..total.min(200) {
        let o = run(
            &reg,
            "design.object",
            &mut ctx,
            json!({"ref": format!("marker:all/{i}")}),
        );
        if let Some(r) = o["owners"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["ref"].is_string())
        {
            owner = r["ref"].clone();
            break;
        }
    }
    assert!(
        owner.is_string(),
        "a marker has a net or an instance as owner"
    );
    let asks = [
        json!({"kind": "marker", "under": "drc:all", "limit": 2, "fields": ["rule", "code", "layer", "rect", "owners", "measure", "required", "value"]}),
        json!({"kind": "marker", "under": "drc:all", "limit": 2, "after": first["next"]}),
        json!({"kind": "marker", "under": "drc:all", "count": true}),
        json!({"kind": "marker", "under": "drc:all", "count": true, "after": first["next"]}),
        json!({"kind": "marker", "under": "drc:all", "rule": rule, "count": true}),
        json!({"kind": "marker", "under": "drc:all", "layer": layer, "limit": 4}),
        json!({"kind": "marker", "under": "drc:all", "rule": rule, "layer": layer, "count": true}),
        json!({"kind": "marker", "under": "drc:all", "owner": owner, "limit": 4}),
        json!({"kind": "marker", "under": "drc:all", "within": [rect[0], rect[1], rect[2], rect[3]], "limit": 4}),
        json!({"kind": "marker", "under": "drc:all", "within": [rect[0], rect[1], rect[2], rect[3]], "count": true}),
    ];
    for ask in asks {
        let want = run(&reg, "design.find", &mut ctx, ask.clone());
        let (status, got) = post(&server, "design.find", &ask);
        assert_eq!(status, 200, "{ask}: {got}");
        assert_eq!(bare(got).to_string(), want.to_string(), "{ask}");
    }
    let n = run(
        &reg,
        "design.find",
        &mut ctx,
        json!({"kind": "marker", "under": "drc:all", "rule": rule, "count": true}),
    );
    assert_eq!(n["count"], want["rules"][0]["count"]);
    // The count after a marker is the count of those after it: the place of marker 1 (the
    // second) in the whole list is 2.
    let after = run(
        &reg,
        "design.find",
        &mut ctx,
        json!({"kind": "marker", "under": "drc:all", "count": true, "after": "marker:all/1"}),
    );
    assert_eq!(after["count"].as_u64(), Some(total - 2));
    let obj = json!({"ref": first["items"][0]["ref"]});
    let want = run(&reg, "design.object", &mut ctx, obj.clone());
    let (status, got) = post(&server, "design.object", &obj);
    assert_eq!(status, 200, "{got}");
    assert_eq!(bare(got).to_string(), want.to_string());
}

#[test]
fn a_served_check_writes_no_file_and_names_its_job() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, _ctx, server) = overlapping(dir.path());
    let (status, v) = post(
        &server,
        "route.check",
        &json!({"scope": "all", "require": "report", "violations_out": "x.tsv"}),
    );
    assert_eq!(
        (status, v["error"]["diagnostic"]["code"].as_str()),
        (400, Some("APP1421")),
        "{v}"
    );
    assert_eq!(job_state(&server, "drc:all")["state"], "not_run");
    // An unknown job, and a route that is not one of a job.
    let (status, _) = get(&server, &format!("/v1/{}/job/drc:none/state", server.cid));
    assert_eq!(status, 404);
    let (status, _) = get(&server, &format!("/v1/{}/job/drc:all/other", server.cid));
    assert_eq!(status, 404);
    // Each scope is its own job; a cancel of one leaves the other.
    let (status, _) = post(
        &server,
        "route.check",
        &json!({"scope": "routed", "require": "report"}),
    );
    assert_eq!(status, 202);
    ready_job(&server, "drc:routed");
    assert_eq!(job_state(&server, "drc:all")["state"], "not_run");
    let (_, v) = call(
        &server,
        true,
        &format!("/v1/{}/job/drc:routed/cancel", server.cid),
    );
    assert_eq!(v["cancelled"], false, "{v}");
    // A rerun of a ready job is a no-op: the content of the view cannot change.
    let build = job_state(&server, "drc:routed")["build"].as_u64().unwrap();
    let (_, v) = call(
        &server,
        true,
        &format!("/v1/{}/job/drc:routed/rerun", server.cid),
    );
    assert_eq!(v["state"]["state"], "ready", "{v}");
    assert_eq!(v["state"]["build"].as_u64(), Some(build));
}

#[test]
fn the_marker_and_bin_layers_are_groups_of_the_tile_route_named_by_the_build() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, _ctx, server) = overlapping(dir.path());
    let cid = server.cid.clone();
    let tile = |group: &str, z: u32, x: u32, y: u32| {
        let mut c = Conn::connect(&Target::Unix(server.sock.clone())).unwrap();
        let r = c.get(&format!("/v1/t/{cid}/{group}/{z}/{x}/{y}")).unwrap();
        (r.status, r.body)
    };
    assert_eq!(tile("drc-all-1", 0, 0, 0).0, 404);
    let _ = post(
        &server,
        "route.check",
        &json!({"scope": "all", "require": "report"}),
    );
    ready_job(&server, "drc:all");
    let state = job_state(&server, "drc:all");
    let build = state["build"].as_u64().unwrap();
    let markers = state["markers"].as_u64().unwrap();
    let (status, body) = tile(&format!("drc-all-{build}"), 0, 0, 0);
    assert_eq!(status, 200);
    let t = sc_tiles::drc::decode(&body, &sc_tiles::Limits::default()).unwrap();
    assert_eq!(t.markers.len() as u64, markers);
    assert!(t.bins.is_empty());
    let (status, body) = tile(&format!("drcbin-all-{build}"), 0, 0, 0);
    assert_eq!(status, 200);
    let t = sc_tiles::drc::decode(&body, &sc_tiles::Limits::default()).unwrap();
    assert!(t.markers.is_empty());
    assert_eq!(t.bin, 40_000, "40 µm at 1000 DBU per µm");
    assert_eq!(t.bins.iter().map(|b| b.total()).sum::<u64>(), markers);
    // Another build, another scope and a bad number are not groups.
    assert_eq!(tile(&format!("drc-all-{}", build + 1), 0, 0, 0).0, 404);
    assert_eq!(tile(&format!("drc-wiring-{build}"), 0, 0, 0).0, 404);
    assert_eq!(tile("drc-all-01", 0, 0, 0).0, 404);
    assert_eq!(tile("drc-all", 0, 0, 0).0, 404);
}
