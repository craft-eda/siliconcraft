//! The timing routes over a served checkpoint: a small sky130 design with constraints, placed on
//! a row, written as a checkpoint and served.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sc_app::{BuildId, Registry};
use sc_core::geom::{Orient, Point};
use sc_core::id::InstId;
use sc_db::PlaceStatus;
use sc_kernel::Ctx;
use sc_tiles::http::{Conn, Reply, Target};
use serde_json::{Value, json};

use crate::fixture::{Running, options, run_dir, start, write_checkpoint};

fn testdata(name: &str) -> String {
    Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../sc-timing/testdata")
        .join(name)
        .display()
        .to_string()
}

fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Value {
    let out = reg
        .command(id)
        .unwrap()
        .run_json(ctx, p)
        .unwrap_or_else(|d| panic!("{id}: {} {}", d.code().as_str(), d.message));
    // Through the text and the parser the replies of the server take, so floats compare as
    // they would after the wire (the default parser is not exact to the last bit).
    serde_json::from_str(&out.to_string()).unwrap()
}

/// A session with sky130 loaded and `small.v` read, with `small.sdc` when `sdc` is true; every
/// instance is placed on a row.
fn session(dir: &Path, sdc: bool) -> (Registry, Ctx) {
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
    let mut ctx = Ctx::new(sc_db::Db::new());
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
    let mut t = ctx.db.begin();
    for i in 0..n {
        let at = Point {
            x: 20_000 * i32::try_from(i + 1).unwrap(),
            y: 30_000,
        };
        t.place(InstId::new(i), at, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    let _ = t.commit("place");
    (reg, ctx)
}

fn checkpoint(ctx: &Ctx, dir: &Path) -> PathBuf {
    let facts = sc_api::fact::FactSet::default();
    let hash = sc_db::checkpoint::state_seed(&ctx.db, facts).unwrap();
    let path = dir.join("timed.sckpt");
    sc_db::checkpoint::write(&ctx.db, hash, "test", facts, &path).unwrap();
    path
}

fn serve(dir: &Path, ck: &Path) -> Running {
    start(&options(ck, &run_dir(dir, "run")))
}

fn call(server: &Running, post: bool, path: &str) -> (u16, Value) {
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

fn get(server: &Running, path: &str) -> (u16, Value) {
    call(server, false, path)
}

fn wait_for(server: &Running, want: &str) -> Vec<String> {
    let url = format!("/v1/{}/timing/state", server.cid);
    let t = Instant::now();
    let mut seen: Vec<String> = Vec::new();
    loop {
        let (status, v) = get(server, &url);
        assert_eq!(status, 200);
        let s = v["state"].as_str().unwrap().to_owned();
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

/// Starts the build and waits for the timer.
fn ready(server: &Running) {
    let (status, _) = get(server, &format!("/v1/{}/timing/summary", server.cid));
    assert!(status == 200 || status == 202, "{status}");
    wait_for(server, "ready");
}

#[test]
fn the_state_goes_from_not_run_through_running_to_ready() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    let (status, v) = get(&server, &format!("/v1/{cid}/timing/state"));
    assert_eq!((status, v["state"].as_str()), (200, Some("not_run")));
    assert_eq!(v["content_id"], cid);
    // Asking for the summary starts the build; the answer is the state, at once.
    let (status, v) = get(&server, &format!("/v1/{cid}/timing/summary"));
    assert_eq!(status, 202, "{v}");
    assert!(
        ["not_run", "running"].contains(&v["state"]["state"].as_str().unwrap()),
        "{v}"
    );
    let (status, v) = get(&server, &format!("/v1/{cid}/timing/paths?check=setup"));
    if status == 202 {
        assert!(v["state"]["state"].is_string(), "{v}");
    }
    let seen = wait_for(&server, "ready");
    assert!(
        seen.iter()
            .all(|s| ["running", "ready"].contains(&s.as_str())),
        "{seen:?}"
    );
    let (_, v) = get(&server, &format!("/v1/{cid}/timing/state"));
    assert_eq!(v["state"], "ready");
    assert_eq!(v["version"], 0);
    assert!(v["age_secs"].as_f64().unwrap() >= 0.0);
    assert!(v["build_secs"].as_f64().unwrap() > 0.0);
    let (status, v) = get(&server, &format!("/v1/{cid}/timing/summary"));
    assert_eq!(status, 200);
    assert_eq!(v["endpoints"], 5);
}

#[test]
fn a_build_can_be_cancelled_and_run_again() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    // Nothing runs: nothing to cancel.
    let (status, v) = call(&server, true, &format!("/v1/{cid}/timing/cancel"));
    assert_eq!(
        (status, &v["cancelled"], v["state"]["state"].as_str()),
        (200, &json!(false), Some("not_run"))
    );
    let (status, _) = get(&server, &format!("/v1/{cid}/timing/summary"));
    assert_eq!(status, 202);
    let (_, v) = call(&server, true, &format!("/v1/{cid}/timing/cancel"));
    assert_eq!(v["cancelled"], true, "{v}");
    assert_eq!(v["state"]["state"], "failed");
    assert_eq!(v["state"]["short"], "cancelled");
    // The cancelled thread cannot write its result over the state.
    std::thread::sleep(Duration::from_millis(1500));
    let (_, v) = get(&server, &format!("/v1/{cid}/timing/state"));
    assert_eq!(v["state"], "failed", "{v}");
    let (status, v) = get(&server, &format!("/v1/{cid}/timing/summary"));
    assert_eq!(
        (status, v["state"]["short"].as_str()),
        (409, Some("cancelled"))
    );
    let (status, v) = call(&server, true, &format!("/v1/{cid}/timing/rerun"));
    assert_eq!(status, 200);
    assert_eq!(v["state"]["state"], "running");
    wait_for(&server, "ready");
}

#[test]
fn paths_are_those_of_timing_paths() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    ready(&server);
    for check in ["setup", "hold"] {
        let want = run(
            &reg,
            "timing.paths",
            &mut ctx,
            json!({"check": check, "count": 6}),
        );
        let want = want["paths"].as_array().unwrap();
        let (status, got) = get(
            &server,
            &format!("/v1/{cid}/timing/paths?check={check}&count=6"),
        );
        assert_eq!(status, 200, "{got}");
        let got = got["paths"].as_array().unwrap();
        assert_eq!(got.len(), want.len());
        assert!(got.len() >= 5);
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g["check"], w["check"]);
            assert_eq!(g["endpoint"], w["endpoint"]);
            assert_eq!(g["startpoint"], w["launch"]["start"]);
            assert_eq!(g["slack"], w["slack"]);
            assert_eq!(g["arrival"], w["arrival"]);
            assert_eq!(g["required"], w["required"]);
            assert_eq!(g["edge"], w["edge"]);
            assert_eq!(g["launch_clock"], w["launch"]["clock"]);
            assert_eq!(g["capture_clock"], w["capture"]["clock"]);
            assert_eq!(g["launch"]["latency"], w["launch"]["latency"]);
            assert_eq!(g["launch"]["edge_time"], w["launch"]["clock_time"]);
            assert_eq!(g["capture"]["latency"], w["capture"]["latency"]);
            assert_eq!(g["capture"]["edge_time"], w["capture"]["edge_time"]);
            assert_eq!(
                g["capture"]["uncertainty"],
                w["capture"]["uncertainty_delta"]
            );
            assert_eq!(g["capture"]["check_delta"], w["capture"]["check_delta"]);
            assert_eq!(g["capture"]["check"], w["capture"]["check"]);
            assert!(g["capture"]["reconvergence_pessimism"].is_null());
            let (gp, wp) = (
                g["points"].as_array().unwrap(),
                w["points"].as_array().unwrap(),
            );
            assert_eq!(gp.len(), wp.len());
            for (a, b) in gp.iter().zip(wp) {
                assert_eq!(a["pin"], b["name"]);
                assert_eq!(a["master"], b["cell"]);
                assert_eq!(a["fanout"], b["fanout"]);
                assert_eq!(a["cap"], b["cap"]);
                assert_eq!(a["slew"], b["slew"]);
                assert_eq!(a["incr"], b["incr"]);
                assert_eq!(a["arrival"], b["at"]);
                assert_eq!(a["edge"], b["edge"]);
            }
            // The delay is the arrival less the arrival of the launch clock.
            let delay = g["arrival"].as_f64().unwrap()
                - g["launch"]["edge_time"].as_f64().unwrap()
                - g["launch"]["latency"].as_f64().unwrap();
            assert!((g["delay"].as_f64().unwrap() - delay).abs() < 1e-9);
            let nets = gp.iter().filter(|p| p["kind"] == "net").count();
            assert_eq!(g["depth"], nets);
        }
    }
    // Worst first, and the first setup path is the failing one of the golden design.
    let (_, got) = get(
        &server,
        &format!("/v1/{cid}/timing/paths?check=setup&count=6"),
    );
    let slacks: Vec<f64> = got["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["slack"].as_f64().unwrap())
        .collect();
    assert!(slacks.windows(2).all(|w| w[0] <= w[1]), "{slacks:?}");
    assert_eq!(got["paths"][0]["endpoint"], "u_f2/D");
    assert!(slacks[0] < 0.0);
}

#[test]
fn a_cell_pin_has_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    ready(&server);
    let (_, got) = get(
        &server,
        &format!("/v1/{cid}/timing/paths?check=setup&count=1&to=u_f2/D"),
    );
    let path = &got["paths"][0];
    // Instances sit in slots of 20 000 DBU along x at y = 30 000; a pin lies inside its cell
    // (under 10 000 DBU wide and 3 000 high), so the pins of one instance share a slot.
    let mut slots: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    let mut placed = 0;
    for p in path["points"].as_array().unwrap() {
        if p["kind"] == "net" {
            assert!(p["x"].is_null() && p["y"].is_null());
        } else if let Some(cell) = p["cell"].as_str() {
            let (x, y) = (p["x"].as_i64().unwrap(), p["y"].as_i64().unwrap());
            assert!(x >= 20_000 && (30_000..33_000).contains(&y), "{p}");
            let slot = *slots.entry(cell.to_owned()).or_insert(x / 20_000);
            assert_eq!(x / 20_000, slot, "{cell} {x}");
            assert!(
                p["master"]
                    .as_str()
                    .unwrap()
                    .starts_with("sky130_fd_sc_hd__")
            );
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
    let cid = server.cid.clone();
    ready(&server);
    let (status, v) = get(&server, &format!("/v1/{cid}/timing/summary"));
    assert_eq!(status, 200);
    assert_eq!(v["clocks"].as_array().unwrap().len(), 1);
    let clk = &v["clocks"][0];
    assert_eq!(clk["name"], "clk");
    assert_eq!(clk["period"], 1000.0);
    // Only u_f2/D fails setup; the worst path is the WNS.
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
    assert_eq!(clk["setup"]["failing"], 1);
    let tns = clk["setup"]["tns"].as_f64().unwrap();
    assert!((tns - wns).abs() < 1e-6, "{tns} {wns}");
    assert_eq!(clk["hold"]["failing"], 0);
    assert_eq!(clk["hold"]["tns"], 0.0);
    // Both checks, then one.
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
    assert_eq!(n_neg, 1);
    let (status, only) = get(&server, &format!("/v1/{cid}/timing/summary?check=hold"));
    assert_eq!(status, 200);
    assert_eq!(only["checks"].as_array().unwrap().len(), 1);
    assert_eq!(only["checks"][0]["check"], "hold");
    let (status, e) = get(&server, &format!("/v1/{cid}/timing/summary?check=late"));
    assert_eq!(
        (status, e["error"]["code"].as_str()),
        (400, Some("bad_request"))
    );
}

#[test]
fn limits_and_filters() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    ready(&server);
    let p = |q: &str| get(&server, &format!("/v1/{cid}/timing/paths?{q}"));
    let bad = |q: &str, code: &str, text: &str| {
        let (status, v) = p(q);
        assert_eq!(status, 400, "{q}: {v}");
        assert_eq!(v["error"]["code"], code, "{q}: {v}");
        let m = v["error"]["message"].as_str().unwrap();
        assert!(m.contains(text), "{q}: {m}");
    };
    bad("count=3", "bad_request", "`check` is required");
    bad("check=late", "bad_request", "`check` is `setup` or `hold`");
    bad(
        "check=setup&count=0",
        "bad_request",
        "zero or above the limit",
    );
    bad(
        "check=setup&count=1001",
        "bad_request",
        "zero or above the limit",
    );
    bad("check=setup&count=x", "bad_request", "not a number");
    bad(
        "check=setup&sort=slack",
        "bad_request",
        "unknown parameter `sort`",
    );
    bad("check=setup&check=hold", "bad_request", "given twice");
    bad("check=setup&to=", "bad_request", "`to` is empty");
    let long = "a".repeat(5000);
    bad(
        &format!("check=setup&from={long}"),
        "bad_request",
        "longer than",
    );
    bad("check=setup&to=nope/D", "invalid_params", "TIM0702");
    bad("check=setup&through=nope/Y", "invalid_params", "TIM0702");
    bad("check=setup&clock=nope", "invalid_params", "TIM0703");
    // The count bounds the answer.
    let (_, v) = p("check=setup&count=2");
    assert_eq!(v["paths"].as_array().unwrap().len(), 2);
    // `to` keeps the paths of one endpoint.
    let (_, v) = p("check=hold&count=20&to=u_f1/D");
    let paths = v["paths"].as_array().unwrap();
    assert!(!paths.is_empty());
    assert!(paths.iter().all(|x| x["endpoint"] == "u_f1/D"));
    // `through` keeps the paths that pass the pin.
    let (_, v) = p("check=setup&count=20&through=u_xor/X");
    let paths = v["paths"].as_array().unwrap();
    assert!(!paths.is_empty());
    assert!(paths.iter().all(|x| {
        x["points"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| q["pin"] == "u_xor/X")
    }));
    // `from` keeps the paths that start at an instance, a clock pin or a port.
    for from in ["u_f1", "u_f1/CLK"] {
        let (_, v) = p(&format!("check=setup&count=20&from={from}"));
        let paths = v["paths"].as_array().unwrap();
        assert!(!paths.is_empty(), "{from}: {v}");
        assert!(paths.iter().all(|x| x["launch"]["name"] == "u_f1"), "{v}");
        assert_eq!(v["truncated"], false);
        assert!(v["scanned"].as_u64().unwrap() >= paths.len() as u64);
    }
    let (_, v) = p("check=setup&count=20&from=a");
    let paths = v["paths"].as_array().unwrap();
    assert!(!paths.is_empty());
    assert!(
        paths
            .iter()
            .all(|x| x["launch"]["kind"] == "input_port" && x["launch"]["name"] == "a")
    );
    // `clock` keeps the paths captured by that clock.
    let (_, v) = p("check=setup&count=20&clock=clk");
    assert!(
        v["paths"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["capture_clock"] == "clk")
    );
}

#[test]
fn a_design_without_constraints_is_unavailable_with_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), false);
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    let cid = server.cid.clone();
    let (status, _) = get(&server, &format!("/v1/{cid}/timing/paths?check=setup"));
    assert!(status == 202 || status == 409, "{status}");
    wait_for(&server, "unavailable");
    let (status, v) = get(&server, &format!("/v1/{cid}/timing/state"));
    assert_eq!(status, 200);
    assert_eq!(v["state"], "unavailable");
    assert_eq!(v["code"], "TIM0501");
    assert!(
        v["line"]
            .as_str()
            .unwrap()
            .contains("no timing constraints"),
        "{v}"
    );
    let (status, v) = get(&server, &format!("/v1/{cid}/timing/summary"));
    assert_eq!(
        (
            status,
            v["state"]["state"].as_str(),
            v["state"]["code"].as_str()
        ),
        (409, Some("unavailable"), Some("TIM0501"))
    );
    // The state stays: a rerun does not turn it into a build.
    let (_, v) = call(&server, true, &format!("/v1/{cid}/timing/rerun"));
    assert_eq!(v["state"]["state"], "unavailable");
}

#[test]
fn a_design_without_a_library_set_is_unavailable_with_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = sc_db::Db::new();
    {
        let mut t = db.begin();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        t.set_die(Some(sc_core::geom::Rect::new(
            Point { x: 0, y: 0 },
            Point { x: 1000, y: 1000 },
        )))
        .unwrap();
        let _ = t.commit("empty");
    }
    let facts = sc_api::fact::FactSet::default();
    let hash = sc_db::checkpoint::state_seed(&db, facts).unwrap();
    let ck = dir.path().join("nolib.sckpt");
    sc_db::checkpoint::write(&db, hash, "test", facts, &ck).unwrap();
    let server = serve(dir.path(), &ck);
    let cid = server.cid.clone();
    let _ = get(&server, &format!("/v1/{cid}/timing/summary"));
    wait_for(&server, "unavailable");
    let (_, v) = get(&server, &format!("/v1/{cid}/timing/state"));
    assert_eq!(v["code"], "TIM0108", "{v}");
}

#[test]
fn a_stale_content_id_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let server = serve(dir.path(), &ck);
    let other = "0".repeat(64);
    for path in ["state", "summary", "paths?check=setup"] {
        let (status, v) = get(&server, &format!("/v1/{other}/timing/{path}"));
        assert_eq!(
            (status, v["error"]["code"].as_str()),
            (404, Some("not_found")),
            "{path}"
        );
    }
    let (status, _) = call(&server, true, &format!("/v1/{other}/timing/cancel"));
    assert_eq!(status, 404);
    let (status, v) = get(&server, &format!("/v1/{}/timing/nothing", server.cid));
    assert_eq!(
        (status, v["error"]["code"].as_str()),
        (404, Some("not_found"))
    );
}
