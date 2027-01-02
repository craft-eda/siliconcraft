//! The timing routes over a served checkpoint: a small sky130 design with constraints, placed on
//! a row, written as a checkpoint and served.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use craft_cmd_base::BuildId;
use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_server::gate;
use sc_tiles::http::{Conn, Reply, Target};
use serde_json::{Value, json};

use crate::cmd::post;
use crate::fixture::{Running, options, run_dir, start, write_checkpoint};

pub(crate) fn testdata(name: &str) -> String {
    Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../sc-timing/testdata")
        .join(name)
        .display()
        .to_string()
}

pub(crate) fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Value {
    let out = reg
        .command(id)
        .unwrap()
        .run_json(ctx, p)
        .unwrap_or_else(|d| panic!("{id}: {} {}", d.code().as_str(), d.message));
    // Through the text and the parser the replies of the server take, so floats compare as
    // they would after the wire (the default parser is not exact to the last bit).
    serde_json::from_str(&out.to_string()).unwrap()
}

/// Which instances a fixture places.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Place {
    All,
    Half,
    Nothing,
}

/// A session with sky130 loaded and `small.v` read, with `small.sdc` when `sdc` is true; every
/// instance is placed on a row.
pub(crate) fn session(dir: &Path, sdc: bool) -> (Registry, Ctx) {
    session_placed(dir, sdc, Place::All)
}

pub(crate) fn session_placed(dir: &Path, sdc: bool, place: Place) -> (Registry, Ctx) {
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
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": sclib,
    });
    run(&reg, "lib.build", &mut ctx, p);
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib]}),
    );
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [testdata("small.v")]}),
    );
    if sdc {
        run(
            &reg,
            "io.read_sdc",
            &mut ctx,
            json!({"files": [testdata("small.sdc")]}),
        );
    }
    let n = ctx.db.snapshot().design.insts.len();
    let n = match place {
        Place::All => n,
        Place::Half => n / 2,
        Place::Nothing => 0,
    };
    if place == Place::All {
        // The timing commands read the same wire model as the served timer picks.
        ctx.env.knobs.insert(
            "timing.wire".into(),
            craft_api::knob::KnobValue::Str("steiner".into()),
        );
    }
    let mut t = ctx.db.begin();
    for i in 0..n {
        let at = Point {
            x: 20_000 * i32::try_from(i + 1).unwrap(),
            y: 30_000,
        };
        t.place(InstId::new(i), at, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    if place == Place::All {
        // The ports have places too: the wire model needs every pin located.
        for i in 0..t.design().ports.len() {
            let port = craft_core::id::PortId::new(i);
            let io = t.add_io_pin(port).unwrap();
            t.set_io_pin_shape(
                io,
                None,
                craft_core::geom::Rect::new(Point { x: -5, y: -5 }, Point { x: 5, y: 5 }),
            )
            .unwrap();
            t.place_io_pin(
                io,
                Point {
                    x: 1000 * i32::try_from(i).unwrap(),
                    y: 10_000,
                },
                Orient::N,
                PlaceStatus::Placed,
            )
            .unwrap();
        }
    }
    let _ = t.commit("place");
    (reg, ctx)
}

pub(crate) fn checkpoint(ctx: &Ctx, dir: &Path) -> PathBuf {
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&ctx.db, facts).unwrap();
    let path = dir.join("timed.sckpt");
    craft_db::checkpoint::write(&ctx.db, hash, "test", facts, &path).unwrap();
    path
}

pub(crate) fn serve_with(
    dir: &Path,
    ck: &Path,
    name: &str,
    tweak: impl FnOnce(&mut sc_server::Config),
) -> Running {
    let mut o = options(ck, &run_dir(dir, name));
    tweak(&mut o.config);
    start(&o)
}

pub(crate) fn serve(dir: &Path, ck: &Path) -> Running {
    serve_with(dir, ck, "run", |_| {})
}

pub(crate) fn call(server: &Running, post: bool, path: &str) -> (u16, Value) {
    let mut c = Conn::connect(&Target::Unix(server.sock.clone())).unwrap();
    let r: Reply = if post {
        c.post(path, b"").unwrap()
    } else {
        c.get(path).unwrap()
    };
    let v = serde_json::from_slice(&r.body)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&r.body)));
    (r.status, v)
}

pub(crate) fn get(server: &Running, path: &str) -> (u16, Value) {
    call(server, false, path)
}

pub(crate) fn state_of(server: &Running) -> Value {
    get(server, &format!("/v1/{}/job/timing/state", server.cid)).1
}

pub(crate) fn wait_for(server: &Running, want: &str) -> Vec<String> {
    let t = Instant::now();
    let mut seen: Vec<String> = Vec::new();
    loop {
        let s = state_of(server)["state"].as_str().unwrap().to_owned();
        if seen.last() != Some(&s) {
            seen.push(s.clone());
        }
        if s == want {
            return seen;
        }
        assert!(t.elapsed() < Duration::from_secs(120), "stuck in {seen:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_reached(n: usize) {
    let t = Instant::now();
    while gate::reached() < n {
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "the build never reached the gate"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Starts the build and waits for the timer.
pub(crate) fn ready(server: &Running) {
    let (status, _) = get(server, &format!("/v1/{}/cmd/timing.summary", server.cid));
    assert!(status == 200 || status == 202, "{status}");
    wait_for(server, "ready");
}

fn rows(v: &Value) -> &Vec<Value> {
    v["paths"].as_array().unwrap()
}

/// `timing.paths` on the route.
fn paths(server: &Running, params: Value) -> (u16, Value) {
    post(server, "timing.paths", &params)
}

/// The data delay of a path of `timing.paths`: the arrival less the launch clock at the start.
fn delay(p: &Value) -> f64 {
    p["arrival"].as_f64().unwrap()
        - p["launch"]["clock_time"].as_f64().unwrap()
        - p["launch"]["latency"].as_f64().unwrap()
}

/// The depth of row `n` of the table.
fn rows_depth(server: &Running, check: &str, n: usize) -> Value {
    let (_, v) = paths(
        server,
        json!({"check": check, "skip": n, "count": 1, "points": false}),
    );
    rows(&v)[0]["depth"].clone()
}

/// The error code of a refused request.
fn code(v: &Value) -> Option<&str> {
    v["error"]["code"].as_str()
}

#[test]
fn the_state_goes_from_not_run_through_running_to_ready() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    let v = state_of(&server);
    assert_eq!(v["state"], "not_run");
    assert_eq!(v["content_id"], cid);
    // The build is held at the gate, so `running` is seen for certain.
    gate::arm();
    let (status, v) = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    assert_eq!(status, 202, "{v}");
    assert_eq!(v["state"]["state"], "running");
    wait_reached(1);
    let (status, v) = get(
        &server,
        &format!("/v1/{cid}/cmd/timing.paths?check=setup&count=1"),
    );
    assert_eq!(status, 202, "{v}");
    let v = state_of(&server);
    assert_eq!(v["state"], "running");
    assert!(v["step"].as_str().unwrap().len() > 3);
    assert!(v["elapsed_secs"].as_f64().unwrap() >= 0.0);
    assert_eq!(v["cancellable"], true);
    gate::release(1);
    wait_for(&server, "ready");
    gate::disarm();
    let v = state_of(&server);
    assert_eq!(v["state"], "ready");
    assert_eq!(v["version"], 0);
    assert_eq!(v["wire_model"], "steiner");
    assert!(v["age_secs"].as_f64().unwrap() >= 0.0);
    assert!(v["build_secs"].as_f64().unwrap() > 0.0);
    let (status, v) = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    assert_eq!(status, 200);
    assert_eq!(v["endpoints"], 5);
    assert_eq!(v["wire_model"], "steiner");
}

#[test]
fn a_cancelled_build_cannot_write_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    // Nothing runs: nothing to cancel.
    let (status, v) = call(&server, true, &format!("/v1/{cid}/job/timing/cancel"));
    assert_eq!(
        (status, &v["cancelled"], v["state"]["state"].as_str()),
        (200, &json!(false), Some("not_run"))
    );
    gate::arm();
    let _ = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    wait_reached(1);
    let (_, v) = call(&server, true, &format!("/v1/{cid}/job/timing/cancel"));
    assert_eq!(v["cancelled"], true, "{v}");
    assert_eq!(
        (v["state"]["state"].as_str(), v["state"]["short"].as_str()),
        (Some("failed"), Some("cancelled"))
    );
    // The thread has its result and is let go: the slot stays as the cancel left it.
    gate::release(1);
    std::thread::sleep(Duration::from_millis(300));
    let v = state_of(&server);
    assert_eq!(
        (v["state"].as_str(), v["short"].as_str()),
        (Some("failed"), Some("cancelled")),
        "{v}"
    );
    let (status, v) = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    assert_eq!(
        (status, v["state"]["short"].as_str()),
        (409, Some("cancelled"))
    );
    gate::disarm();
}

#[test]
fn a_rerun_after_a_cancel_waits_for_the_first_build_and_keeps_only_its_own_result() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    gate::arm();
    let _ = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    wait_reached(1);
    let _ = call(&server, true, &format!("/v1/{cid}/job/timing/cancel"));
    let (status, v) = call(&server, true, &format!("/v1/{cid}/job/timing/rerun"));
    assert_eq!(
        (status, v["state"]["state"].as_str()),
        (200, Some("running")),
        "{v}"
    );
    // The second build does not start while the first one lives: it has not reached the gate.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(gate::reached(), 1);
    // The first one is let go. Its result is dropped, so the state stays running until the
    // second build ends.
    gate::release(1);
    wait_reached(2);
    assert_eq!(state_of(&server)["state"], "running");
    gate::release(1);
    wait_for(&server, "ready");
    gate::disarm();
}

#[test]
fn a_panic_while_a_request_holds_the_timer_is_a_failed_state_until_a_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    ready(&server);
    gate::panic_while_leased();
    // The timer is gone: the state says so, with its code, and the requests are told the same
    // (409), not refused as busy for ever.
    let v = state_of(&server);
    assert_eq!(
        (v["state"].as_str(), v["code"].as_str(), v["short"].as_str()),
        (Some("failed"), Some("APP1414"), Some("lost")),
        "{v}"
    );
    let (status, v) = paths(&server, json!({"check": "setup", "count": 1}));
    assert_eq!(
        (
            status,
            v["state"]["state"].as_str(),
            v["state"]["code"].as_str()
        ),
        (409, Some("failed"), Some("APP1414")),
        "{v}"
    );
    // A rerun builds a new timer and the requests work again.
    let _ = call(&server, true, &format!("/v1/{cid}/job/timing/rerun"));
    wait_for(&server, "ready");
    assert_eq!(paths(&server, json!({"check": "setup", "count": 1})).0, 200);
}

#[test]
fn a_panic_of_the_build_is_a_failed_state() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    gate::panic_next();
    let _ = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    wait_for(&server, "failed");
    let v = state_of(&server);
    assert_eq!(v["short"], "internal");
    assert!(v["line"].as_str().unwrap().contains("panicked"), "{v}");
    // A rerun builds again.
    let _ = call(&server, true, &format!("/v1/{cid}/job/timing/rerun"));
    wait_for(&server, "ready");
}

#[test]
fn the_path_pages_are_what_a_session_gives_for_the_same_flags() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    for check in ["setup", "hold"] {
        let all = run(
            &reg,
            "timing.paths",
            &mut ctx,
            json!({"check": check, "count": 6}),
        );
        let all = rows(&all).clone();
        assert!(all.len() >= 5);
        // The default flags give the output of a plain session call, whole.
        let (status, v) = paths(&server, json!({"check": check, "count": 6}));
        assert_eq!(status, 200, "{v}");
        assert_eq!(v["content_id"], server.cid);
        assert_eq!(rows(&v), &all);
        // Rows have no points.
        let (status, v) = paths(
            &server,
            json!({"check": check, "count": 6, "points": false}),
        );
        assert_eq!(status, 200, "{v}");
        assert_eq!(rows(&v).len(), all.len());
        for (r, w) in rows(&v).iter().zip(&all) {
            assert_eq!(r["points"], json!([]), "{r}");
            assert_eq!(r["endpoint"], w["endpoint"]);
            assert_eq!(r["slack"], w["slack"]);
            assert_eq!(r["launch"], w["launch"]);
        }
        // A page of one path with the detail is what a session gives with the same flags.
        for (n, w) in all.iter().enumerate() {
            let p = json!({"check": check, "skip": n, "count": 1, "detail": true});
            let want = run(&reg, "timing.paths", &mut ctx, p.clone());
            let (status, got) = paths(&server, p);
            assert_eq!(status, 200, "{got}");
            assert_eq!(rows(&got), rows(&want));
            let g = &rows(&got)[0];
            assert_eq!(g["endpoint"], w["endpoint"]);
            assert_eq!(g["slack"], w["slack"]);
            assert!(g["launch"]["propagated"].is_boolean());
            assert!(delay(g).is_finite());
            // The delay is the arrival less the arrival of the launch clock.
            let nets = g["points"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|p| p["kind"] == "net")
                .count();
            assert_eq!(g["depth"], nets);
            assert!((g["delay"].as_f64().unwrap() - delay(g)).abs() < 1e-9);
            // A row has the same depth and delay as the path in full.
            assert_eq!(rows_depth(&server, check, n), g["depth"]);
        }
        // Past the last path there is no row, not an error.
        let (status, v) = paths(
            &server,
            json!({"check": check, "skip": all.len() + 50, "count": 5, "points": false}),
        );
        assert_eq!((status, rows(&v).len()), (200, 0), "{v}");
    }
    // Worst first, and the first setup path is the failing one of the golden design.
    let (_, v) = paths(
        &server,
        json!({"check": "setup", "count": 6, "points": false}),
    );
    let slacks: Vec<f64> = rows(&v)
        .iter()
        .map(|p| p["slack"].as_f64().unwrap())
        .collect();
    assert!(slacks.windows(2).all(|w| w[0] <= w[1]), "{slacks:?}");
    // With the capacitance of the kit's table by net length the output port `z` is the worst.
    assert_eq!(rows(&v)[0]["endpoint"], "z");
    assert!(slacks[0] < 0.0);
}

#[test]
fn the_wire_model_is_steiner_when_something_is_placed_and_none_otherwise() {
    let delay_of = |place: Place| -> (String, f64) {
        let dir = tempfile::tempdir().unwrap();
        let (_reg, ctx) = session_placed(dir.path(), true, place);
        let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
        ready(&server);
        let state = state_of(&server);
        assert_eq!(state["state"], "ready", "{state}");
        let (status, v) = paths(
            &server,
            json!({"check": "setup", "count": 1, "endpoint": "u_f2/D"}),
        );
        assert_eq!(status, 200, "{v}");
        let (_, s) = get(&server, &format!("/v1/{}/cmd/timing.summary", server.cid));
        assert_eq!(s["wire_model"], state["wire_model"]);
        (
            state["wire_model"].as_str().unwrap().to_owned(),
            delay(&rows(&v)[0]),
        )
    };
    let (wire, placed) = delay_of(Place::All);
    assert_eq!(wire, "steiner");
    let (wire, none) = delay_of(Place::Nothing);
    assert_eq!(wire, "none");
    // The wires add delay.
    assert!(placed > none, "{placed} {none}");
    // Some instances placed and the others not: no model that needs every place, and no error.
    let (wire, _) = delay_of(Place::Half);
    assert_eq!(wire, "none");
}

#[test]
fn a_cell_pin_has_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    let (_, v) = paths(
        &server,
        json!({"check": "setup", "count": 1, "endpoint": "u_f2/D", "detail": true}),
    );
    let path = &rows(&v)[0];
    // Without the detail a point has no place.
    let (_, plain) = paths(
        &server,
        json!({"check": "setup", "count": 1, "endpoint": "u_f2/D"}),
    );
    assert!(
        rows(&plain)[0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p.get("x").is_none() && p.get("rect").is_none())
    );
    // Instances sit in slots of 20 000 DBU along x at y = 30 000; a pin lies inside its cell
    // (under 10 000 DBU wide and 3 000 high), so the pins of one instance share a slot.
    let mut slots: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    let mut placed = 0;
    let mut boxes: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    for p in path["points"].as_array().unwrap() {
        if p["kind"] == "net" {
            assert!(p.get("x").is_none() && p.get("y").is_none() && p.get("rect").is_none());
        } else if p["cell"].is_string() {
            let inst = p["inst"].as_str().unwrap();
            // The box of the instance: its origin to its origin plus the size of the master,
            // the same for every pin of it, and it holds the pin.
            let r: Vec<i64> = p["rect"]
                .as_array()
                .unwrap_or_else(|| panic!("no rect: {p}"))
                .iter()
                .map(|v| v.as_i64().unwrap())
                .collect();
            let (px, py) = (p["x"].as_i64().unwrap(), p["y"].as_i64().unwrap());
            assert!(r[0] < r[2] && r[1] < r[3], "{r:?}");
            assert!(
                r[0] <= px && px <= r[2] && r[1] <= py && py <= r[3],
                "{r:?} {p}"
            );
            assert_eq!(r[0] / 20_000, px / 20_000, "{r:?} {p}");
            assert_eq!(r[1], 30_000, "{r:?}");
            assert_eq!(
                boxes
                    .entry(inst.to_owned())
                    .or_insert_with(|| p["rect"].clone()),
                &p["rect"]
            );
            assert!(px >= 20_000 && (30_000..33_000).contains(&py), "{p}");
            let slot = *slots.entry(inst.to_owned()).or_insert(px / 20_000);
            assert_eq!(px / 20_000, slot, "{inst} {px}");
            assert!(p["cell"].as_str().unwrap().starts_with("sky130_fd_sc_hd__"));
            placed += 1;
        }
    }
    assert!(placed >= 2, "{path}");
    assert!(slots.len() >= 2, "{slots:?}");
}

#[test]
fn the_summary_has_wns_tns_failing_per_clock_and_a_histogram() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    let (status, v) = post(&server, "timing.summary", &json!({}));
    assert_eq!(status, 200, "{v}");
    // The summary of a session over the same design, to the bit.
    let want = run(&reg, "timing.summary", &mut ctx, json!({}));
    let mut bare = v.clone();
    bare.as_object_mut().unwrap().remove("content_id");
    assert_eq!(bare, want);
    assert_eq!(v["clocks"].as_array().unwrap().len(), 1);
    let clk = &v["clocks"][0];
    assert_eq!(clk["name"], "clk");
    assert_eq!(clk["period"], 1000.0);
    // The tables with the Steiner wires and the capacitance of the kit's table put three
    // endpoints below zero; the worst path is the WNS.
    let worst = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 1}),
    );
    let wns = worst["paths"][0]["slack"].as_f64().unwrap();
    assert_eq!(
        clk["setup"]["wns"].as_f64().unwrap().to_bits(),
        wns.to_bits()
    );
    assert_eq!(clk["setup"]["failing"], 3);
    let tns = clk["setup"]["tns"].as_f64().unwrap();
    assert!(tns < wns && tns > 2.0 * wns, "{tns} {wns}");
    assert_eq!(clk["hold"]["failing"], 0);
    assert_eq!(clk["hold"]["tns"], 0.0);
    let setup = &v["checks"][0];
    assert_eq!(
        (setup["check"].as_str(), setup["timed"].as_u64()),
        (Some("setup"), Some(5))
    );
    assert_eq!(v["checks"][1]["check"], "hold");
    let h = &setup["histogram"];
    let counts: Vec<u64> = h["counts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_u64().unwrap())
        .collect();
    assert_eq!(counts.iter().sum::<u64>(), 5);
    let (width, first) = (h["width"].as_f64().unwrap(), h["first"].as_f64().unwrap());
    assert!(counts.len() <= 64);
    // 0 is an edge: the failing endpoint is in a bin below it, and the first bin holds it.
    assert!(first <= wns && wns < first + width);
    assert!(counts[0] >= 1);
    assert_eq!((first / width).fract(), 0.0);
    let n_neg = counts
        .iter()
        .enumerate()
        .filter(|(i, _)| first + (*i as f64 + 1.0) * width <= 0.0)
        .map(|(_, c)| *c)
        .sum::<u64>();
    assert_eq!(n_neg, 3);
    // The corner and the wire model of the timer.
    assert_eq!(v["corner"], "tt");
    assert_eq!(v["wire_model"], "steiner");
    // A parameter the command does not have is refused with the code of the decoder.
    let (status, e) = post(&server, "timing.summary", &json!({"check": "hold"}));
    assert_eq!((status, code(&e)), (400, Some("invalid_params")), "{e}");
}

#[test]
fn limits_and_filters() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    let p = |params: Value| paths(&server, params);
    let bad = |params: Value, status: u16, kind: &str, text: &str| {
        let (s, v) = paths(&server, params.clone());
        assert_eq!((s, code(&v)), (status, Some(kind)), "{params}: {v}");
        let m = v["error"]["message"].as_str().unwrap();
        assert!(m.contains(text), "{params}: {m}");
    };
    bad(json!({"count": 3}), 400, "invalid_params", "API0001");
    bad(
        json!({"check": "late", "count": 3}),
        400,
        "invalid_params",
        "API0001",
    );
    bad(
        json!({"check": "setup", "count": "x"}),
        400,
        "invalid_params",
        "API0001",
    );
    bad(
        json!({"check": "setup", "count": 1, "sort": "slack"}),
        400,
        "invalid_params",
        "API0001",
    );
    bad(
        json!({"check": "setup", "count": 1, "endpoint": "nope/D"}),
        400,
        "invalid_params",
        "TIM0702",
    );
    bad(
        json!({"check": "setup", "count": 1, "through": "nope/Y"}),
        400,
        "invalid_params",
        "TIM0702",
    );
    bad(
        json!({"check": "setup", "count": 1, "clock": "nope"}),
        400,
        "invalid_params",
        "TIM0703",
    );
    // A page has at most 1000 paths, the offset at most 1 000 000.
    bad(
        json!({"check": "setup", "count": 1001, "points": false}),
        400,
        "invalid_params",
        "TIM0725",
    );
    bad(
        json!({"check": "setup", "count": 1001, "skip": 1}),
        400,
        "invalid_params",
        "TIM0725",
    );
    bad(
        json!({"check": "setup", "count": 1, "skip": 1_000_001}),
        400,
        "invalid_params",
        "TIM0726",
    );
    // The bounds of the server hold for every request: a count or a scan above them is refused
    // before any path is walked, with or without the flags of a page.
    bad(
        json!({"check": "setup", "count": 4_000_000_000_u64}),
        400,
        "invalid_params",
        "TIM0725",
    );
    bad(
        json!({"check": "setup", "count": 1001}),
        400,
        "invalid_params",
        "TIM0725",
    );
    bad(
        json!({"check": "setup", "count": 1, "from": "u_f1", "scan": 4_000_000_000_u64}),
        400,
        "invalid_params",
        "TIM0727",
    );
    // The largest page is rows and fits the reply limit.
    let (status, v) = p(json!({"check": "setup", "count": 1000, "points": false}));
    assert_eq!(status, 200);
    assert!(rows(&v).len() >= 5);
    // The count bounds the answer.
    let (_, v) = p(json!({"check": "setup", "count": 2, "points": false}));
    assert_eq!(rows(&v).len(), 2);
    // `endpoint` keeps the paths of one endpoint.
    let (_, v) = p(json!({"check": "hold", "count": 20, "endpoint": "u_f1/D", "points": false}));
    assert!(!rows(&v).is_empty());
    assert!(rows(&v).iter().all(|x| x["endpoint"] == "u_f1/D"));
    // `through` keeps the paths that pass the pin.
    let (_, v) = p(json!({"check": "setup", "count": 20, "through": "u_xor/X"}));
    assert!(!rows(&v).is_empty());
    for g in rows(&v) {
        assert!(
            g["points"]
                .as_array()
                .unwrap()
                .iter()
                .any(|q| q["name"] == "u_xor/X")
        );
    }
    // `from` keeps the paths that start at an instance, a clock pin or a port.
    for from in ["u_f1", "u_f1/CLK"] {
        let (_, v) = p(json!({"check": "setup", "count": 20, "from": from, "points": false}));
        assert!(!rows(&v).is_empty(), "{from}: {v}");
        assert!(
            rows(&v).iter().all(|x| x["launch"]["start"] == "u_f1/CLK"),
            "{v}"
        );
        assert!(v.get("truncated").is_none());
        assert!(v["scanned"].as_u64().unwrap() >= rows(&v).len() as u64);
        assert_eq!(rows(&v)[0]["launch"]["name"], "u_f1");
    }
    let (_, v) = p(json!({"check": "setup", "count": 20, "from": "a", "points": false}));
    assert!(!rows(&v).is_empty());
    assert_eq!(
        (
            rows(&v)[0]["launch"]["kind"].as_str(),
            rows(&v)[0]["launch"]["name"].as_str()
        ),
        (Some("input_port"), Some("a"))
    );
    // `clock` keeps the paths captured by that clock.
    let (_, v) = p(json!({"check": "setup", "count": 20, "clock": "clk", "points": false}));
    assert!(rows(&v).iter().all(|x| x["capture"]["clock"] == "clk"));
}

#[test]
fn the_scan_limit_of_from_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    // The worst path is not from u_f1, and the walk stops after one path.
    let (_, v) = paths(
        &server,
        json!({"check": "setup", "count": 1, "from": "u_f1", "scan": 1, "points": false}),
    );
    assert!(rows(&v).is_empty(), "{v}");
    assert_eq!(
        (v["scanned"].as_u64(), &v["truncated"]),
        (Some(1), &json!(true))
    );
}

#[test]
fn a_reply_over_the_byte_limit_is_413() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve_with(dir.path(), &checkpoint(&ctx, dir.path()), "run", |c| {
        c.max_timing_bytes = 1500
    });
    ready(&server);
    let (status, v) = paths(
        &server,
        json!({"check": "setup", "count": 1, "detail": true}),
    );
    assert_eq!((status, code(&v)), (413, Some("too_large")), "{v}");
    // The state and a small page fit.
    assert_eq!(
        get(&server, &format!("/v1/{}/job/timing/state", server.cid)).0,
        200
    );
    let (status, v) = paths(
        &server,
        json!({"check": "setup", "count": 1, "points": false}),
    );
    assert_eq!(status, 200, "{v}");
}

#[test]
fn a_request_that_finds_the_timer_busy_is_refused_and_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    let hold = gate::hold_timer();
    for (name, params) in [
        ("timing.paths", json!({"check": "setup", "count": 1})),
        ("timing.slack", json!({"pin": "u_f2/D"})),
    ] {
        let (status, v) = post(&server, name, &params);
        assert_eq!((status, code(&v)), (429, Some("busy")), "{name}: {v}");
        assert_eq!(v["error"]["diagnostic"]["code"], "APP1412");
    }
    // The summary was made when the timer was built: it never takes the timer.
    let (status, v) = post(&server, "timing.summary", &json!({}));
    assert_eq!(status, 200, "{v}");
    // The state never waits for the timer.
    assert_eq!(state_of(&server)["state"], "ready");
    drop(hold);
    assert_eq!(paths(&server, json!({"check": "setup", "count": 1})).0, 200);
}

#[test]
fn two_builds_of_one_checkpoint_give_the_same_answers() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let ck = checkpoint(&ctx, dir.path());
    let answers = |name: &str| {
        let server = serve_with(dir.path(), &ck, name, |_| {});
        ready(&server);
        (
            post(&server, "timing.summary", &json!({})).1,
            paths(
                &server,
                json!({"check": "setup", "count": 50, "points": false}),
            )
            .1,
            paths(
                &server,
                json!({"check": "hold", "count": 50, "points": false}),
            )
            .1,
            paths(
                &server,
                json!({"check": "hold", "skip": 1, "count": 1, "detail": true}),
            )
            .1,
        )
    };
    let (a, b) = (answers("run-a"), answers("run-b"));
    // The content id is that of the checkpoint, the same.
    assert_eq!(a, b);
}

#[test]
fn a_design_without_constraints_is_unavailable_with_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), false);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    let _ = paths(&server, json!({"check": "setup", "count": 1}));
    wait_for(&server, "unavailable");
    let (status, v) = get(&server, &format!("/v1/{cid}/job/timing/state"));
    assert_eq!(status, 200);
    assert_eq!(v["state"], "unavailable");
    assert_eq!(v["code"], "APP1411");
    assert!(
        v["line"].as_str().unwrap().contains("cannot be timed"),
        "{v}"
    );
    let (status, v) = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    assert_eq!(
        (
            status,
            v["state"]["state"].as_str(),
            v["state"]["code"].as_str()
        ),
        (409, Some("unavailable"), Some("APP1411"))
    );
    // The state stays: a rerun does not turn it into a build.
    let (_, v) = call(&server, true, &format!("/v1/{cid}/job/timing/rerun"));
    assert_eq!(v["state"]["state"], "unavailable");
}

#[test]
fn a_design_without_a_library_set_is_unavailable_with_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = craft_db::Db::new();
    {
        let mut t = db.begin();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        t.set_die(Some(craft_core::geom::Rect::new(
            Point { x: 0, y: 0 },
            Point { x: 1000, y: 1000 },
        )))
        .unwrap();
        let _ = t.commit("empty");
    }
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&db, facts).unwrap();
    let ck = dir.path().join("nolib.sckpt");
    craft_db::checkpoint::write(&db, hash, "test", facts, &ck).unwrap();
    let server = serve(dir.path(), &ck);
    let cid = server.cid.clone();
    let _ = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    wait_for(&server, "unavailable");
    let (_, v) = get(&server, &format!("/v1/{cid}/job/timing/state"));
    assert_eq!(v["code"], "TIM0108", "{v}");
}

#[test]
fn a_stale_content_id_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let server = serve(dir.path(), &ck);
    let other = "0".repeat(64);
    for path in ["job/timing/state", "cmd/timing.summary"] {
        let (status, v) = get(&server, &format!("/v1/{other}/{path}"));
        assert_eq!((status, code(&v)), (404, Some("not_found")), "{path}");
    }
    let (status, _) = call(&server, true, &format!("/v1/{other}/job/timing/cancel"));
    assert_eq!(status, 404);
    let (status, v) = get(&server, &format!("/v1/{}/job/timing/nothing", server.cid));
    assert_eq!((status, code(&v)), (404, Some("not_found")));
    // The routes that gave the summary and the paths are gone: the commands give them.
    for path in [
        "timing/summary",
        "timing/paths?check=setup",
        "timing/path/0?check=setup",
    ] {
        let (status, v) = get(&server, &format!("/v1/{}/{path}", server.cid));
        assert_eq!((status, code(&v)), (404, Some("not_found")), "{path}");
    }
}

#[test]
fn a_page_can_start_anywhere_in_the_order() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    let (_, all) = paths(
        &server,
        json!({"check": "setup", "count": 1000, "points": false}),
    );
    let all = rows(&all).clone();
    assert!(all.len() >= 5);
    // A page from `skip` is the same rows of the order.
    let (status, page) = paths(
        &server,
        json!({"check": "setup", "skip": 2, "count": 2, "points": false}),
    );
    assert_eq!(status, 200, "{page}");
    assert_eq!(rows(&page), &all[2..4]);
    // Past the end: no rows, not an error.
    let (status, page) = paths(
        &server,
        json!({"check": "setup", "skip": 5000, "count": 10, "points": false}),
    );
    assert_eq!((status, rows(&page).len()), (200, 0), "{page}");
    // One path in full, from the same place.
    let (status, g) = paths(&server, json!({"check": "setup", "skip": 3, "count": 1}));
    assert_eq!(
        (status, &rows(&g)[0]["endpoint"]),
        (200, &all[3]["endpoint"])
    );
}

#[test]
fn a_slack_range_keeps_only_the_paths_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    let (_, all) = paths(
        &server,
        json!({"check": "setup", "count": 1000, "points": false}),
    );
    let all = rows(&all).clone();
    let slacks: Vec<f64> = all.iter().map(|r| r["slack"].as_f64().unwrap()).collect();
    assert!(slacks.len() >= 5 && slacks.windows(2).all(|w| w[0] <= w[1]));
    // [slacks[1], slacks[3]): the second and third path, the lower edge in, the upper out.
    let (lo, hi) = (slacks[1], slacks[3]);
    let want: Vec<usize> = (0..slacks.len())
        .filter(|i| slacks[*i] >= lo && slacks[*i] < hi)
        .collect();
    assert!(!want.is_empty());
    let range = |extra: Value| {
        let mut p = json!({"check": "setup", "count": 1000, "points": false});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        paths(&server, p)
    };
    let (status, v) = range(json!({"slack_min": lo, "slack_max": hi}));
    assert_eq!(status, 200, "{v}");
    let got = rows(&v);
    assert_eq!(got.len(), want.len(), "{v}");
    for (k, r) in got.iter().enumerate() {
        let s = r["slack"].as_f64().unwrap();
        assert!(s >= lo && s < hi, "{s} outside [{lo}, {hi})");
        assert_eq!(r["endpoint"], all[want[k]]["endpoint"]);
    }
    // Reported as a filtered walk.
    assert!(v["scanned"].as_u64().unwrap() >= got.len() as u64);
    assert!(v.get("truncated").is_none());
    // A lower bound only keeps the better paths, an upper bound only the worse ones.
    let (_, v) = range(json!({"slack_min": lo}));
    assert_eq!(rows(&v).len(), slacks.iter().filter(|s| **s >= lo).count());
    let (_, v) = range(json!({"slack_max": hi}));
    assert_eq!(rows(&v).len(), slacks.iter().filter(|s| **s < hi).count());
    // A page of the range: the count bounds it, `skip` moves it inside the range.
    let (_, v) = range(json!({"count": 1, "skip": 1, "slack_min": slacks[0], "slack_max": 1e12}));
    assert_eq!(rows(&v).len(), 1);
    assert_eq!(rows(&v)[0]["endpoint"], all[1]["endpoint"]);
    // An empty range gives no rows and no error.
    let (status, v) = range(json!({"slack_min": 1e11, "slack_max": 1e12}));
    assert_eq!((status, rows(&v).len()), (200, 0), "{v}");
    // A bound that is not a number is the decoder's error.
    let (status, v) = range(json!({"slack_min": "x"}));
    assert_eq!((status, code(&v)), (400, Some("invalid_params")), "{v}");
}

#[test]
fn the_summary_names_the_corner_of_the_timer() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    let (status, v) = post(&server, "timing.summary", &json!({}));
    assert_eq!((status, v["corner"].as_str()), (200, Some("tt")), "{v}");
}

/// The clock tree layer of the served pyramid: a group `ctree-<build>` of the route of the layout
/// tiles, from the timer of the view, for the build the timing state names and no other.
#[test]
fn the_clock_tree_layer_is_a_group_of_the_tile_route_named_by_the_build() {
    use craft_api::knob::KnobValue;
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = session(dir.path(), true);
    run(&reg, "cts.adopt", &mut ctx, json!({}));
    let server = serve_with(dir.path(), &checkpoint(&ctx, dir.path()), "run", |c| {
        c.knobs.insert(
            "timing.clocks".to_owned(),
            KnobValue::Str("propagated".to_owned()),
        );
    });
    let cid = server.cid.clone();
    let tile = |group: &str, z: u32, x: u32, y: u32| {
        let mut c = Conn::connect(&Target::Unix(server.sock.clone())).unwrap();
        let r = c.get(&format!("/v1/t/{cid}/{group}/{z}/{x}/{y}")).unwrap();
        (r.status, r.body)
    };
    // No timer yet: the group has no build to name.
    assert_eq!(tile("ctree-1", 0, 0, 0).0, 404);
    let (status, _) = get(&server, &format!("/v1/{cid}/cmd/timing.summary"));
    assert!(status == 200 || status == 202);
    wait_for(&server, "ready");
    let build = state_of(&server)["build"]
        .as_u64()
        .expect("the state names the build");
    assert!(build >= 1);
    let group = format!("ctree-{build}");
    // The whole die at the coarsest level has the edges and the sinks of the tree.
    let (status, body) = tile(&group, 0, 0, 0);
    assert_eq!(status, 200);
    let t = sc_tiles::ctree::decode(&body, &sc_tiles::Limits::default()).unwrap();
    assert!(!t.segments.is_empty() && !t.points.is_empty(), "{t:?}");
    assert!(
        t.segments
            .iter()
            .all(|s| s.arrival.iter().any(|a| a.is_finite()))
    );
    // Another build, a name that is not a build, and a number with a leading zero are not groups.
    assert_eq!(tile(&format!("ctree-{}", build + 1), 0, 0, 0).0, 404);
    assert_eq!(tile("ctree-x", 0, 0, 0).0, 404);
    assert_eq!(tile(&format!("ctree-0{build}"), 0, 0, 0).0, 404);
    // An address outside the pyramid is a 404 before the tile is made: a column past the grid of
    // its level, and a level past the finest.
    assert_eq!(tile(&group, 0, 1, 0).0, 404);
    assert_eq!(tile(&group, 1, 0, 2).0, 404);
    assert_eq!(tile(&group, 40, 0, 0).0, 404);
    assert_eq!(tile(&group, 2, 4_000_000_000, 0).0, 404);
    // The layout groups are unchanged.
    assert!(matches!(tile("p", 0, 0, 0).0, 200 | 204));
    // A timer that is lost and made again is another build: the old name stops, the new one
    // serves (the lost one serves nothing in between).
    gate::panic_while_leased();
    assert_eq!(tile(&group, 0, 0, 0).0, 404);
    let _ = call(&server, true, &format!("/v1/{cid}/job/timing/rerun"));
    wait_for(&server, "ready");
    let next = state_of(&server)["build"].as_u64().unwrap();
    assert!(next > build);
    assert_eq!(tile(&group, 0, 0, 0).0, 404);
    assert_eq!(tile(&format!("ctree-{next}"), 0, 0, 0).0, 200);
}

/// A rerun of a ready timer changes nothing: the content of the view is immutable, so the timer
/// and the build that names its layers stay.
#[test]
fn a_rerun_of_a_ready_timer_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    ready(&server);
    let build = state_of(&server)["build"].as_u64().unwrap();
    let (status, v) = call(&server, true, &format!("/v1/{cid}/job/timing/rerun"));
    assert_eq!(status, 200);
    assert_eq!(v["state"]["state"], "ready", "{v}");
    assert_eq!(v["state"]["build"].as_u64(), Some(build));
    assert_eq!(state_of(&server)["build"].as_u64(), Some(build));
}
