//! A live server: commands, undo and redo, the new view after a command, observations.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::Diagnostic;
use craft_cmd_base::BuildId;
use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::PlaceStatus;
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_app::prepare::RunOptions;
use sc_server::{LiveOptions, Options};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::fixture::{Running, options, run_dir, start, write_checkpoint};

#[derive(Deserialize, JsonSchema)]
struct MoveParams {
    /// The new x.
    x: i32,
    /// The new y.
    y: i32,
}

/// Moves the instance 0 (a mutation that the history can undo).
struct Move;

impl Command<Ctx> for Move {
    type Params = MoveParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.move",
            "Move the first instance.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_undoable(true)
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, p: MoveParams) -> Result<(), Diagnostic> {
        let mut t = ctx.db.begin();
        t.place(
            InstId::new(0),
            Point { x: p.x, y: p.y },
            Orient::N,
            PlaceStatus::Placed,
        )
        .map_err(|e| Diagnostic::new(craft_api::diag::API0001, e.to_string()))?;
        let _ = t.commit("move");
        Ok(())
    }
}

#[derive(Deserialize, JsonSchema)]
struct NoParams {}

/// Counts the instances (a query).
struct Count;

impl Command<Ctx> for Count {
    type Params = NoParams;
    type Output = u32;
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.count",
            "Count the instances.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<u32, Diagnostic> {
        Ok(ctx.db.snapshot().design.insts.len())
    }
}

/// Waits until it is cancelled (or ten seconds have passed).
struct Block;

impl Command<Ctx> for Block {
    type Params = NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.block",
            "Wait for a cancel.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_cancellable(true)
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        for _ in 0..1000 {
            if ctx.env.job.is_cancelled() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

fn build() -> BuildId {
    BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false)
}

fn live_options(
    work: &std::path::Path,
    ring: usize,
    hooks: &std::sync::Arc<sc_server::Hooks>,
) -> LiveOptions {
    let mut reg = Registry::standard(&build()).unwrap();
    reg.add(Box::new(Move));
    reg.add(Box::new(Count));
    reg.add(Box::new(Block));
    LiveOptions {
        registry: std::sync::Arc::new(reg.finish().unwrap()),
        options: RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: build(),
            workers: craft_worker::Workers::default(),
        },
        work: work.to_owned(),
        history_commands: 20,
        observations: ring,
        hooks: std::sync::Arc::clone(hooks),
    }
}

struct Live {
    _dir: tempfile::TempDir,
    server: Running,
    /// The faults this server can be made to raise.
    hooks: std::sync::Arc<sc_server::Hooks>,
}

fn setup_with(ring: usize, tweak: impl FnOnce(&mut Options)) -> Live {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let mut opts = options(&ck, &run);
    let hooks = std::sync::Arc::new(sc_server::Hooks::default());
    opts.live = Some(live_options(&dir.path().join("work"), ring, &hooks));
    tweak(&mut opts);
    let server = start(&opts);
    Live {
        _dir: dir,
        server,
        hooks,
    }
}

fn setup() -> Live {
    setup_with(256, |_| {})
}

/// One request with a body on a fresh connection; the status and the JSON body.
fn request(server: &Running, method: &str, target: &str, body: &str) -> (u16, Value) {
    let mut s = UnixStream::connect(&server.sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    // A server that refuses a large body at once may close before it is all written.
    let _ = s.write_all(
        format!(
            "{method} {target} HTTP/1.1\r\nHost: t\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text.split(' ').nth(1).unwrap().parse().unwrap();
    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn get(server: &Running, target: &str) -> (u16, Value) {
    request(server, "GET", target, "")
}

fn post(server: &Running, target: &str, body: &Value) -> (u16, Value) {
    request(server, "POST", target, &body.to_string())
}

fn status(server: &Running) -> Value {
    let (code, v) = get(server, "/v1/status");
    assert_eq!(code, 200, "{v}");
    v
}

fn mv(key: &Value, x: i32, y: i32) -> Value {
    json!({"command": "t.move", "params": {"x": x, "y": y}, "expected": key})
}

#[test]
fn command_accept_publishes_new_content_id() {
    let live = setup_with(256, |o| o.config.previous_ttl = Duration::from_millis(600));
    let server = &live.server;
    let s0 = status(server);
    assert_eq!(s0["mode"], "live");
    assert_eq!(s0["epoch"], 0);
    assert_eq!(s0["activity"], "idle");
    assert_eq!(s0["readiness"], "ready");
    let cid0 = s0["content_id"].as_str().unwrap().to_owned();
    assert_eq!(cid0, server.cid);
    let rect = |cid: &str| {
        get(
            server,
            &format!("/v1/{cid}/cmd/design.object?kind=instance&id=0"),
        )
        .1["rect"]
            .clone()
    };
    assert_eq!(rect(&cid0), json!([100, 200, 200, 400]));

    let (code, r) = post(server, "/v1/command", &mv(&s0["key"], 2000, 200));
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["outcome"], "accepted", "{r}");
    assert_ne!(r["key"], s0["key"]);

    // The status long poll returns when the new pyramid is published.
    let (code, s1) = get(server, "/v1/status?after_epoch=0");
    assert_eq!(code, 200);
    assert_eq!(s1["epoch"], 1, "{s1}");
    let cid1 = s1["content_id"].as_str().unwrap().to_owned();
    assert_ne!(cid1, cid0);
    assert_eq!(s1["previous_content_id"], cid0);
    // The builder clears `building` just after it publishes, so the poll can see the new epoch
    // while it is still set for an instant; the status is idle a moment later.
    assert_eq!(wait_idle(server)["building"], false);
    let changed = s1["changed_tiles"].as_array().expect("a list of tiles");
    assert!(!changed.is_empty());
    // The tiles of the old id are still served, and so are its queries.
    let old = get_tile(server, &cid0);
    assert_eq!(old, 200);
    assert_eq!(get_tile(server, &cid1), 200);
    assert_eq!(rect(&cid0), json!([100, 200, 200, 400]));
    assert_eq!(rect(&cid1), json!([2000, 200, 2100, 400]));

    // Nobody asks for the old id for a while: it is gone, and the new one stays.
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(status(server)["previous_content_id"], Value::Null);
    assert_eq!(get_tile(server, &cid0), 404);
    assert_eq!(get_tile(server, &cid1), 200);
    // A long poll with no news ends with the current state (a short wait is configured below).
}

fn get_tile(server: &Running, cid: &str) -> u16 {
    let mut conn =
        sc_tiles::http::Conn::connect(&sc_tiles::http::Target::Unix(server.sock.clone())).unwrap();
    conn.get(&format!("/v1/t/{cid}/p/0/0/0")).unwrap().status
}

#[test]
fn a_status_poll_without_news_ends_with_the_current_state() {
    let live = setup_with(256, |o| o.config.status_wait = Duration::from_millis(300));
    let s = status(&live.server);
    let (code, v) = get(
        &live.server,
        &format!("/v1/status?after_epoch={}", s["epoch"]),
    );
    assert_eq!(code, 200);
    assert_eq!(v["epoch"], s["epoch"]);
    assert_eq!(v["content_id"], s["content_id"]);
    assert_eq!(get(&live.server, "/v1/status?after_epoch=x").0, 400);
    assert_eq!(get(&live.server, "/v1/status?after=0").0, 400);
}

#[test]
fn undo_redo_and_history_roundtrip() {
    let live = setup();
    let server = &live.server;
    let s0 = status(server);
    let cid0 = s0["content_id"].as_str().unwrap().to_owned();
    assert_eq!(get(server, "/v1/history").1["records"], json!([]));

    let (_, r) = post(server, "/v1/command", &mv(&s0["key"], 3000, 400));
    assert_eq!(r["outcome"], "accepted", "{r}");
    let moved = get(server, "/v1/status?after_epoch=0").1;
    let cid1 = moved["content_id"].as_str().unwrap().to_owned();
    assert_ne!(cid1, cid0);

    // The history has the command, applied and undoable.
    let h = get(server, "/v1/history").1;
    assert_eq!(h["max_accepted_commands"], 20);
    let rows = h["records"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{h}");
    assert_eq!(rows[0]["command"], "t.move");
    assert_eq!(rows[0]["disposition"], "applied");
    assert_eq!(rows[0]["action"], "undoable");
    let action = moved["command_state"].clone();
    assert!(action.is_object(), "{moved}");

    // Undo with the command state of the status: the design and the id are as they were.
    let (code, u) = post(server, "/v1/undo", &json!({"expected": action}));
    assert_eq!(code, 200, "{u}");
    assert_eq!(u["outcome"], "accepted", "{u}");
    let back = get(server, "/v1/status?after_epoch=1").1;
    assert_eq!(back["epoch"], 2, "{back}");
    assert_eq!(back["content_id"], cid0);
    assert_eq!(
        get(
            server,
            &format!("/v1/{cid0}/cmd/design.object?kind=instance&id=0")
        )
        .1["rect"],
        json!([100, 200, 200, 400])
    );
    let h = get(server, "/v1/history").1;
    assert_eq!(h["records"][0]["disposition"], "undone");

    // The old command state is stale now.
    let (code, e) = post(server, "/v1/undo", &json!({"expected": action}));
    assert_eq!(code, 409, "{e}");
    assert!(
        e["error"]["code"].as_str().unwrap().starts_with("stale"),
        "{e}"
    );

    // Redo with the new one brings the moved design and its id back.
    let (code, r) = post(
        server,
        "/v1/redo",
        &json!({"expected": status(server)["command_state"]}),
    );
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["outcome"], "accepted", "{r}");
    let again = get(server, "/v1/status?after_epoch=2").1;
    assert_eq!(again["content_id"], cid1);
    assert_eq!(
        get(server, "/v1/history").1["records"][0]["disposition"],
        "applied"
    );

    // With nothing to undo any more the action is refused with a diagnostic.
    let (code, _) = post(
        server,
        "/v1/undo",
        &json!({"expected": again["command_state"]}),
    );
    assert_eq!(code, 200);
    let (code, e) = post(
        server,
        "/v1/undo",
        &json!({"expected": status(server)["command_state"]}),
    );
    assert_eq!(code, 400, "{e}");
    assert!(e["error"]["diagnostic"]["code"].is_string(), "{e}");
}

#[test]
fn busy_command_is_409_not_queued() {
    let live = setup();
    let server = &live.server;
    let key = status(server)["key"].clone();
    let sock = server.sock.clone();
    let body = json!({"command": "t.block", "params": {}, "expected": key});
    let blocker = std::thread::spawn(move || {
        let mut s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let b = body.to_string();
        s.write_all(
            format!("POST /v1/command HTTP/1.1\r\nHost: t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                .as_bytes(),
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    });
    // Wait until it runs.
    let mut waited = 0;
    while status(server)["activity"] != "command" {
        if blocker.is_finished() {
            panic!("the command ended at once: {}", blocker.join().unwrap());
        }
        waited += 1;
        assert!(
            waited < 100,
            "the command never started: {}",
            status(server)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Another command, an undo and a redo are refused at once, not queued.
    for (path, body) in [
        ("/v1/command", mv(&key, 1, 1)),
        (
            "/v1/undo",
            json!({"expected": {"state": key, "revision": 0}}),
        ),
        (
            "/v1/redo",
            json!({"expected": {"state": key, "revision": 0}}),
        ),
    ] {
        let (code, e) = post(server, path, &body);
        assert_eq!(code, 409, "{path}: {e}");
        assert_eq!(e["error"]["code"], "busy", "{path}: {e}");
    }
    // Queries and the status keep working while it runs.
    assert_eq!(
        get(
            server,
            &format!(
                "/v1/{}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*",
                server.cid
            )
        )
        .0,
        200
    );
    // Cancel ends it; nothing was queued behind it.
    let (code, c) = post(server, "/v1/cancel", &json!({}));
    assert_eq!(code, 200, "{c}");
    let reply = blocker.join().unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert_eq!(status(server)["activity"], "idle");
    // Idle: nothing to cancel.
    let (code, c) = post(server, "/v1/cancel", &json!({}));
    assert_eq!(code, 409, "{c}");
    assert_eq!(c["error"]["code"], "not_running");
    // And a command runs again.
    let key = status(server)["key"].clone();
    let (code, r) = post(
        server,
        "/v1/command",
        &json!({"command": "t.count", "params": {}, "expected": key}),
    );
    assert_eq!(code, 200, "{r}");
    assert_eq!(r["outcome"], "accepted", "{r}");
    assert_eq!(r["output"], 4);
}

#[test]
fn a_stale_or_bad_command_is_refused_before_it_runs() {
    let live = setup();
    let server = &live.server;
    let key = status(server)["key"].clone();
    let mut stale = key.clone();
    stale["epoch"] = json!(key["epoch"].as_u64().unwrap() + 7);
    let (code, e) = post(server, "/v1/command", &mv(&stale, 1, 1));
    assert_eq!(code, 409, "{e}");
    assert_eq!(e["error"]["code"], "stale_state");
    // A command the registry does not know, and bodies that are not what the route takes.
    let (code, e) = post(
        server,
        "/v1/command",
        &json!({"command": "no.such", "params": {}, "expected": key}),
    );
    assert_eq!(code, 400, "{e}");
    assert!(e["error"]["diagnostic"]["code"].is_string(), "{e}");
    assert_eq!(
        post(server, "/v1/command", &json!({"command": "t.count"})).0,
        400
    );
    assert_eq!(
        post(
            server,
            "/v1/command",
            &json!({"command": "t.count", "expected": key, "x": 1})
        )
        .0,
        400
    );
    assert_eq!(
        post(
            server,
            "/v1/command",
            &json!({"command": "t.count", "params": 3, "expected": key})
        )
        .0,
        400
    );
    assert_eq!(request(server, "POST", "/v1/command", "not json").0, 400);
    let big = "x".repeat((1 << 20) + 1);
    assert_eq!(request(server, "POST", "/v1/command", &big).0, 413);
    // The server and the session are as before.
    let s = status(server);
    assert_eq!(s["activity"], "idle");
    assert_eq!(s["key"], key);
    assert_eq!(s["epoch"], 0);
}

#[test]
fn observations_page_after_cursor() {
    let live = setup_with(5, |_| {});
    let server = &live.server;
    assert_eq!(get(server, "/v1/observations").1["items"], json!([]));
    let key = |s: &Server| status(s)["key"].clone();
    type Server = Running;
    for _ in 0..8 {
        let (code, r) = post(
            server,
            "/v1/command",
            &json!({"command": "t.count", "params": {}, "expected": key(server)}),
        );
        assert_eq!(code, 200, "{r}");
    }
    // The ring holds the last five events; the numbers keep growing and the first held one tells
    // that older ones are gone.
    let all = get(server, "/v1/observations?limit=100").1;
    let items = all["items"].as_array().unwrap();
    assert_eq!(items.len(), 5, "{all}");
    let seqs: Vec<u64> = items.iter().map(|i| i["seq"].as_u64().unwrap()).collect();
    assert!(seqs[0] > 1, "{seqs:?}");
    assert_eq!(seqs, (seqs[0]..seqs[0] + 5).collect::<Vec<_>>());
    assert_eq!(all["first"], seqs[0]);
    assert_eq!(all["gap"], true);
    assert_eq!(all["next"], seqs[4]);
    assert!(items[0]["event"]["kind"].is_string(), "{all}");
    // Pages after a cursor: two, then the rest; no gap from the first held number on.
    let p1 = get(
        server,
        &format!("/v1/observations?after={}&limit=2", seqs[0] - 1),
    )
    .1;
    assert_eq!(p1["gap"], false);
    let n1: Vec<u64> = p1["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(n1, seqs[..2]);
    assert_eq!(p1["next"], seqs[1]);
    let p2 = get(
        server,
        &format!("/v1/observations?after={}&limit=100", p1["next"]),
    )
    .1;
    let n2: Vec<u64> = p2["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(n2, seqs[2..]);
    // Nothing after the last one: an empty page that keeps the cursor.
    let p3 = get(server, &format!("/v1/observations?after={}", seqs[4])).1;
    assert_eq!(p3["items"], json!([]));
    assert_eq!(p3["next"], seqs[4]);
    // Bad parameters.
    assert_eq!(get(server, "/v1/observations?limit=0").0, 400);
    assert_eq!(get(server, "/v1/observations?limit=1000000000000").0, 400);
    assert_eq!(get(server, "/v1/observations?after=x").0, 400);
    assert_eq!(get(server, "/v1/observations?since=1").0, 400);
}

#[test]
fn read_only_checkpoint_refuses_mutation_403() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let server = start(&options(&ck, &run));
    let s = status(&server);
    assert_eq!(s["mode"], "read_only");
    assert_eq!(s["epoch"], 0);
    assert_eq!(s["activity"], "idle");
    assert_eq!(s["key"], Value::Null);
    let (code, e) = post(
        &server,
        "/v1/command",
        &json!({"command": "t.move", "params": {"x": 1, "y": 1}, "expected": {"design": 1, "generation": 0, "epoch": 0}}),
    );
    assert_eq!(code, 403, "{e}");
    assert_eq!(e["error"]["code"], "read_only");
    assert_eq!(post(&server, "/v1/undo", &json!({})).0, 403);
    assert_eq!(post(&server, "/v1/redo", &json!({})).0, 403);
    assert_eq!(post(&server, "/v1/cancel", &json!({})).0, 403);
    // Reading works, and the history and the observations are empty.
    assert_eq!(get(&server, "/v1/history").1["records"], json!([]));
    assert_eq!(get(&server, "/v1/observations").1["items"], json!([]));
    assert_eq!(
        get(
            &server,
            &format!(
                "/v1/{}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*",
                server.cid
            )
        )
        .0,
        200
    );
}

fn wait_idle(server: &Running) -> Value {
    for _ in 0..400 {
        let s = status(server);
        if s["building"] == false && s["activity"] == "idle" {
            return s;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("the server never became idle: {}", status(server));
}

#[test]
fn a_failed_rebuild_shows_in_the_status_until_one_succeeds() {
    use std::os::unix::fs::PermissionsExt;
    let live = setup();
    let server = &live.server;
    let tiles = live._dir.path().join("run/tiles");
    let s0 = status(server);
    assert_eq!(s0["build_error"], Value::Null);
    // The folder of the pyramids cannot be written: the rebuild after the command fails.
    std::fs::set_permissions(&tiles, std::fs::Permissions::from_mode(0o500)).unwrap();
    let (code, r) = post(server, "/v1/command", &mv(&s0["key"], 2000, 200));
    assert_eq!(code, 200, "{r}");
    let s1 = wait_idle(server);
    assert_eq!(s1["epoch"], 0, "no new view: {s1}");
    assert_eq!(s1["content_id"], s0["content_id"]);
    assert_eq!(s1["build_error"]["code"], "APP1409", "{s1}");
    assert!(
        s1["build_error"]["message"]
            .as_str()
            .unwrap()
            .contains("cannot"),
        "{s1}"
    );
    assert_eq!(s1["build_error"]["epoch"], 0);
    // The folder works again: the next command's build succeeds and clears the error.
    std::fs::set_permissions(&tiles, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (code, r) = post(server, "/v1/command", &mv(&s1["key"], 3000, 200));
    assert_eq!(code, 200, "{r}");
    let s2 = get(server, "/v1/status?after_epoch=0").1;
    assert_eq!(s2["epoch"], 1, "{s2}");
    assert_eq!(s2["build_error"], Value::Null, "{s2}");
}

#[test]
fn observations_after_the_largest_number_is_an_empty_page() {
    let live = setup();
    let server = &live.server;
    let key = status(server)["key"].clone();
    let (code, r) = post(
        server,
        "/v1/command",
        &json!({"command": "t.count", "params": {}, "expected": key}),
    );
    assert_eq!(code, 200, "{r}");
    let (code, v) = get(server, "/v1/observations?after=18446744073709551615");
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["items"], json!([]));
    assert_eq!(v["next"], 18446744073709551615u64);
    assert_eq!(
        v["gap"], false,
        "nothing was dropped after the largest number: {v}"
    );
}

#[test]
fn a_panic_of_a_job_or_a_build_does_not_leave_the_server_stuck() {
    let live = setup();
    let server = &live.server;
    // A panic of the builder: the build error says so, `building` is false again and the next
    // build works.
    live.hooks.panic_next_build();
    let s0 = status(server);
    let (code, _) = post(server, "/v1/command", &mv(&s0["key"], 2000, 200));
    assert_eq!(code, 200);
    let s1 = wait_idle(server);
    assert_eq!(s1["build_error"]["code"], "APP1409", "{s1}");
    assert!(
        s1["build_error"]["message"]
            .as_str()
            .unwrap()
            .contains("panicked"),
        "{s1}"
    );
    let (code, _) = post(server, "/v1/command", &mv(&s1["key"], 3000, 200));
    assert_eq!(code, 200);
    let s2 = get(server, "/v1/status?after_epoch=0").1;
    assert_eq!(s2["build_error"], Value::Null, "{s2}");
    // A panic of the session thread: that job is 500, the slot is free, and later jobs are 503
    // with the reason.
    live.hooks.panic_next_job();
    let (code, e) = post(server, "/v1/command", &mv(&s2["key"], 4000, 200));
    assert_eq!(code, 500, "{e}");
    assert_eq!(e["error"]["code"], "session_panicked");
    let s3 = status(server);
    assert_eq!(s3["activity"], "idle");
    assert!(s3["failed"].as_str().unwrap().contains("injected"), "{s3}");
    let (code, e) = post(server, "/v1/command", &mv(&s2["key"], 5000, 200));
    assert_eq!(code, 503, "{e}");
    assert_eq!(e["error"]["code"], "session_failed");
    // Reading still works.
    assert_eq!(
        get(
            server,
            &format!(
                "/v1/{}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*",
                s3["content_id"].as_str().unwrap()
            )
        )
        .0,
        200
    );
}

#[test]
fn pyramid_files_follow_their_views() {
    let live = setup_with(256, |o| o.config.previous_ttl = Duration::from_millis(100));
    let server = &live.server;
    let tiles = live._dir.path().join("run/tiles");
    let files = || -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&tiles)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    let s0 = status(server);
    let cid0 = s0["content_id"].as_str().unwrap().to_owned();
    assert_eq!(files().len(), 1, "only the sidecar: {:?}", files());
    // A command that changes nothing the tiles show builds the same pyramid: no new view, and
    // its file is not kept.
    let (code, _) = post(server, "/v1/command", &mv(&s0["key"], 100, 200));
    assert_eq!(code, 200);
    let s = wait_idle(server);
    assert_eq!(s["epoch"], 0, "{s}");
    assert_eq!(files().len(), 1, "no stray file: {:?}", files());
    // A real change: its file exists while its view is the current one, also after the previous
    // view (whose file may be the same name after an undo) went away.
    let (code, _) = post(server, "/v1/command", &mv(&s["key"], 3000, 400));
    assert_eq!(code, 200);
    let s1 = get(server, "/v1/status?after_epoch=0").1;
    let cid1 = s1["content_id"].as_str().unwrap().to_owned();
    assert!(
        files().contains(&format!("{cid1}.sctiles")),
        "{:?}",
        files()
    );
    let (code, _) = post(
        server,
        "/v1/undo",
        &json!({"expected": s1["command_state"]}),
    );
    assert_eq!(code, 200);
    let s2 = get(server, "/v1/status?after_epoch=1").1;
    assert_eq!(s2["content_id"], cid0);
    assert!(
        files().contains(&format!("{cid0}.sctiles")),
        "{:?}",
        files()
    );
    std::thread::sleep(Duration::from_millis(300));
    let _ = status(server); // the previous view expires
    assert!(
        !files().contains(&format!("{cid1}.sctiles")),
        "{:?}",
        files()
    );
    assert!(
        files().contains(&format!("{cid0}.sctiles")),
        "{:?}",
        files()
    );
    // And the redo builds cid1 again.
    let (code, _) = post(
        server,
        "/v1/redo",
        &json!({"expected": s2["command_state"]}),
    );
    assert_eq!(code, 200);
    let s3 = get(server, "/v1/status?after_epoch=2").1;
    assert_eq!(s3["content_id"], cid1);
    assert!(
        files().contains(&format!("{cid1}.sctiles")),
        "{:?}",
        files()
    );
}

#[test]
fn a_key_of_another_server_process_is_stale() {
    let live = setup();
    let server = &live.server;
    let s0 = status(server);
    assert!(
        s0["instance"].as_str().is_some_and(|i| i.len() == 16),
        "{s0}"
    );
    assert_eq!(s0["key"]["instance"], s0["instance"]);
    // The numbers of the key are those of this server; only the instance differs.
    let mut key = s0["key"].clone();
    key["instance"] = json!("0000000000000000");
    let (code, e) = post(server, "/v1/command", &mv(&key, 2000, 200));
    assert_eq!(code, 409, "{e}");
    assert_eq!(e["error"]["code"], "stale_state");
    let mut action = s0["command_state"].clone();
    action["state"]["instance"] = json!("0000000000000000");
    let (code, e) = post(server, "/v1/undo", &json!({"expected": action}));
    assert_eq!(code, 409, "{e}");
    // The right key works.
    let (code, r) = post(server, "/v1/command", &mv(&s0["key"], 2000, 200));
    assert_eq!(code, 200, "{r}");
}

fn timing_state(server: &Running, cid: &str) -> Value {
    get(server, &format!("/v1/{cid}/job/timing/state")).1
}

#[test]
fn a_new_view_cancels_the_timer_build_of_the_old_one() {
    let live = setup();
    let server = &live.server;
    let s0 = status(server);
    let cid0 = s0["content_id"].as_str().unwrap().to_owned();
    // The build of the first view is held at the gate, running.
    sc_server::gate::arm();
    let (code, _) = get(server, &format!("/v1/{cid0}/cmd/timing.summary"));
    assert_eq!(code, 202);
    let t = std::time::Instant::now();
    while sc_server::gate::reached() < 1 {
        assert!(t.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(timing_state(server, &cid0)["state"], "running");
    // A command makes a new content id: the old view's build is cancelled.
    let (code, r) = post(server, "/v1/command", &mv(&s0["key"], 2000, 200));
    assert_eq!(
        (code, r["outcome"].as_str()),
        (200, Some("accepted")),
        "{r}"
    );
    let (_, s1) = get(server, "/v1/status?after_epoch=0");
    assert_eq!(s1["epoch"], 1, "{s1}");
    let st = timing_state(server, &cid0);
    assert_eq!(
        (st["state"].as_str(), st["short"].as_str()),
        (Some("failed"), Some("cancelled")),
        "{st}"
    );
    // Its thread is let go and cannot write its result.
    sc_server::gate::release(1);
    std::thread::sleep(Duration::from_millis(300));
    let st = timing_state(server, &cid0);
    assert_eq!(
        (st["state"].as_str(), st["short"].as_str()),
        (Some("failed"), Some("cancelled")),
        "{st}"
    );
    sc_server::gate::disarm();
}

#[test]
fn an_old_view_that_never_ran_a_timer_does_not_start_one() {
    let live = setup();
    let server = &live.server;
    let s0 = status(server);
    let cid0 = s0["content_id"].as_str().unwrap().to_owned();
    let (code, r) = post(server, "/v1/command", &mv(&s0["key"], 2000, 200));
    assert_eq!(
        (code, r["outcome"].as_str()),
        (200, Some("accepted")),
        "{r}"
    );
    let (_, s1) = get(server, "/v1/status?after_epoch=0");
    assert_eq!(s1["previous_content_id"], cid0);
    sc_server::gate::arm();
    let (code, v) = get(server, &format!("/v1/{cid0}/cmd/timing.summary"));
    assert_eq!(code, 409, "{v}");
    assert_eq!(v["state"]["short"], "superseded");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(sc_server::gate::reached(), 0);
    assert_eq!(timing_state(server, &cid0)["short"], "superseded");
    sc_server::gate::disarm();
}

#[test]
fn a_live_session_does_not_build_its_tiles_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let mut opts = options(&ck, &run);
    opts.on_demand = true;
    opts.live = Some(live_options(
        &dir.path().join("work"),
        16,
        &std::sync::Arc::new(sc_server::Hooks::default()),
    ));
    let e = sc_server::prepare(&opts).err().expect("refused");
    assert_eq!(e.code().as_str(), sc_app::codes::SERVE_START.as_str());
    assert!(e.message.contains("on request"), "{}", e.message);
    // Refused before anything is made.
    assert!(!run.join("session.lock").exists());
    assert!(!dir.path().join("work").exists());
}
