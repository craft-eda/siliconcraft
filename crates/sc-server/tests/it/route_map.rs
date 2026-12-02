//! The route map of a served view: the job `route`, its state, and the group `route-groute-<build>`
//! of the tile route, for a design with a stored global route and for one without.

use std::sync::Arc;

use sc_route::groute::{Groute, GrouteGrid, GrouteLayer};
use sc_tiles::http::{Conn, Target};

use crate::drc::ready_job;
use crate::timing::{call, checkpoint, get, serve, session};

/// A route of one net on a grid of 4 by 3 `GCell`s of 10 000 DBU over two layers; no recorded
/// capacity inputs, so the map has a demand only.
fn routed() -> Groute {
    let mut g = Groute::new(GrouteGrid {
        xs: vec![0, 10_000, 20_000, 30_000, 40_000],
        ys: vec![0, 10_000, 20_000, 30_000],
        layers: vec![
            GrouteLayer {
                name: "met1".into(),
                horizontal: true,
            },
            GrouteLayer {
                name: "met2".into(),
                horizontal: false,
            },
        ],
        pin_layer: -1,
        capacity: None,
    });
    // Row 1 from column 0 to 3 on met1: three edges of 10 000 DBU; column 3 from row 0 to 2 on
    // met2: two edges.
    g.push(
        0,
        &[(0, 1, 0, 3), (1, 3, 0, 2)],
        &[(0, 3, 1)],
        &[(0, 1), (3, 2)],
    );
    g
}

#[test]
fn the_route_map_is_a_job_and_a_group_of_the_tile_route_named_by_its_build() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, mut ctx) = session(dir.path(), false);
    let mut t = ctx.db.begin();
    t.set_extension(Arc::new(routed())).unwrap();
    let _ = t.commit("route");
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    let tile = |group: &str, z: u32| {
        let mut c = Conn::connect(&Target::Unix(server.sock.clone())).unwrap();
        let r = c.get(&format!("/v1/t/{cid}/{group}/{z}/0/0")).unwrap();
        (r.status, r.body)
    };
    // Before the job has run the group is unknown.
    assert_eq!(tile("route-groute-1", 0).0, 404);
    let state = format!("/v1/{cid}/job/route/state");
    assert_eq!(get(&server, &state).1["state"], "not_run");
    let (_, v) = call(&server, true, &format!("/v1/{cid}/job/route/rerun"));
    assert!(v["state"].is_object(), "{v}");
    ready_job(&server, "route");
    let s = get(&server, &state).1;
    assert_eq!(s["capacity"], false, "{s}");
    assert_eq!(
        (s["columns"].as_u64(), s["rows"].as_u64()),
        (Some(4), Some(3))
    );
    assert_eq!(s["layers"][0]["name"], "met1");
    assert_eq!(s["layers"][1]["direction"], "vertical");
    let build = s["build"].as_u64().unwrap();
    let (status, body) = tile(&format!("route-groute-{build}"), 0);
    assert_eq!(status, 200);
    let t = sc_tiles::heat::decode(&body, &sc_tiles::Limits::default()).unwrap();
    assert!(!t.has_cap);
    assert_eq!(t.layers, 2);
    let by_layer = |l: usize| -> u64 { (0..t.cells.len()).map(|k| t.at(k, 1u64 << l).0).sum() };
    assert_eq!((by_layer(0), by_layer(1)), (30_000, 20_000));
    // Another build, another source and a bad number are not groups.
    assert_eq!(tile(&format!("route-groute-{}", build + 1), 0).0, 404);
    assert_eq!(tile(&format!("route-other-{build}"), 0).0, 404);
    assert_eq!(tile("route-groute-01", 0).0, 404);
}

#[test]
fn a_design_without_a_route_has_an_unavailable_route_map() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), false);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    let _ = call(&server, true, &format!("/v1/{cid}/job/route/rerun"));
    let t = std::time::Instant::now();
    loop {
        let s = get(&server, &format!("/v1/{cid}/job/route/state")).1;
        if s["state"] == "unavailable" {
            assert_eq!(s["code"], "APP1465", "{s}");
            return;
        }
        assert!(t.elapsed().as_secs() < 60, "{s}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
