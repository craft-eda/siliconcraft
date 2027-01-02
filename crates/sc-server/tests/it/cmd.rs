//! The command route over a served checkpoint: `POST|GET /v1/{cid}/cmd/{name}` runs a servable
//! query command on the view and answers what the command gives a session over the same design.

use serde_json::{Value, json};

use crate::fixture::Running;
use crate::timing::{call, checkpoint, get, ready, run, serve, serve_with, session};

pub(crate) fn post(server: &Running, name: &str, body: &Value) -> (u16, Value) {
    let path = format!("/v1/{}/cmd/{name}", server.cid);
    let mut c =
        sc_tiles::http::Conn::connect(&sc_tiles::http::Target::Unix(server.sock.clone())).unwrap();
    let r = c.post(&path, body.to_string().as_bytes()).unwrap();
    let v = serde_json::from_slice(&r.body)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&r.body)));
    (r.status, v)
}

/// The route body without the `content_id` the route adds.
fn bare(mut v: Value) -> Value {
    v.as_object_mut().unwrap().remove("content_id").unwrap();
    v
}

/// A session over the golden design with a propagated clock and its clock tree adopted: the
/// latencies of the sinks are real delays of the network (wires of the Steiner model), not the
/// values of the constraints.
fn adopted(dir: &std::path::Path) -> (sc_app::Registry, craft_kernel::Ctx, Running) {
    let (reg, mut ctx) = session(dir, true);
    let prop = dir.join("propagated.sdc");
    std::fs::write(&prop, "set_propagated_clock [get_clocks clk]\n").unwrap();
    run(&reg, "io.read_sdc", &mut ctx, json!({"files": [prop]}));
    run(&reg, "cts.adopt", &mut ctx, json!({}));
    let server = serve(dir, &checkpoint(&ctx, dir));
    (reg, ctx, server)
}

#[test]
fn cts_report_gives_one_answer_for_a_content_id_with_and_without_the_served_timer() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx, server) = adopted(dir.path());
    let want = run(&reg, "cts.report", &mut ctx, json!({}));
    assert_eq!(want["trees"][0]["sinks"], 3);
    // The clock is propagated and the sinks differ: the test sees the wire model and the path of
    // the served timer. With ideal clocks every latency is a constant of the constraints.
    let lat = &want["trees"][0]["latency"][0];
    assert_eq!(lat["propagated"], true, "{lat}");
    let rise = &lat["rise"];
    assert!(
        rise["max_latency"].as_f64().unwrap() > rise["min_latency"].as_f64().unwrap(),
        "{rise}"
    );
    assert!(rise["min_latency"].as_f64().unwrap() > 0.0, "{rise}");
    // The command reads the timer: the first request starts the build and gets the state.
    let (status, got) = post(&server, "cts.report", &json!({}));
    assert_eq!(status, 202, "{got}");
    assert_eq!(got["state"]["state"], "running");
    // With the served timer in the environment the numbers are those of the session, to the bit.
    ready(&server);
    let (status, got) = post(&server, "cts.report", &json!({}));
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["content_id"], server.cid);
    assert_eq!(bare(got).to_string(), want.to_string());
    // GET takes the same parameters from the query string.
    let (status, got) = get(&server, &format!("/v1/{}/cmd/cts.report", server.cid));
    assert_eq!(status, 200, "{got}");
    assert_eq!(bare(got).to_string(), want.to_string());
}

/// The parameters each servable command is asked with. A command marked servable and not listed
/// here fails the test, so none skips the agreement with a session.
fn servable_params() -> Vec<(&'static str, Value)> {
    vec![
        (
            "design.find",
            json!({"kind": ["instance", "net"], "name": "*u_f*"}),
        ),
        (
            "design.find",
            json!({"kind": "instance", "name": "uf2", "match": "fuzzy", "limit": 3}),
        ),
        (
            "design.object",
            json!({"ref": "inst:u_f2", "include": ["connections"]}),
        ),
        ("design.object", json!({"include": "children"})),
        ("cts.report", json!({})),
        ("cts.report", json!({"tree": 0, "histogram_bins": 6})),
        (
            "cts.report",
            json!({"tree": 0, "subtree": 1, "histogram_bins": 4}),
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "ctree:0", "limit": 3, "fields": ["role", "pin", "level", "x"]}),
        ),
        (
            "design.object",
            json!({"ref": "ctree:0/1", "include": ["children", "path"]}),
        ),
        ("timing.clock_latency", json!({})),
        (
            "timing.clock_latency",
            json!({"pins": ["u_f2/CLK"], "network": true}),
        ),
        ("timing.clock_latency", json!({"network": true})),
        ("timing.clock_skew", json!({})),
        ("timing.paths", json!({"check": "setup", "count": 5})),
        ("timing.slack", json!({"pin": "u_f2/D"})),
        ("timing.summary", json!({})),
        ("view.colour", json!({})),
        ("view.select", json!({})),
        ("route.check", json!({"scope": "all", "require": "report"})),
        (
            "design.find",
            json!({"kind": "marker", "under": "drc:all", "limit": 5, "fields": ["rule", "layer", "rect", "owners"]}),
        ),
        (
            "design.find",
            json!({"kind": "marker", "under": "drc:all", "count": true}),
        ),
    ]
}

#[test]
fn every_servable_command_answers_what_a_session_answers() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx, server) = adopted(dir.path());
    let table = servable_params();
    let mut listed: Vec<&str> = table.iter().map(|(id, _)| *id).collect();
    listed.sort_unstable();
    listed.dedup();
    let mut marked: Vec<&str> = reg
        .commands()
        .map(craft_api::command::ErasedCommand::meta)
        .filter(craft_api::command::CommandMeta::servable)
        .map(|m| m.id)
        .collect();
    marked.sort_unstable();
    assert_eq!(
        listed, marked,
        "every servable command has its parameters here"
    );
    let mut gate_ready = false;
    for (id, params) in table {
        let want = run(&reg, id, &mut ctx, params.clone());
        // Before the timer is built a command that needs it answers with the state, and the rest
        // answers at once; after, every one answers what the session answers.
        let meta = reg.command(id).unwrap().meta();
        let needs = meta.needs_timer();
        let job = meta.serving == craft_api::command::Serving::Job;
        let (status, got) = post(&server, id, &params);
        if (needs && !gate_ready) || job {
            // A command on a job starts it: the first answer is its state.
            assert_eq!(status, 202, "{id}: {got}");
        } else {
            assert_eq!(status, 200, "{id}: {got}");
            assert_eq!(bare(got).to_string(), want.to_string(), "{id} before");
        }
        ready(&server);
        gate_ready = true;
        if job {
            crate::drc::ready_job(
                &server,
                &format!("drc:{}", params["scope"].as_str().unwrap()),
            );
        }
        let (status, got) = post(&server, id, &params);
        assert_eq!(status, 200, "{id}: {got}");
        assert_eq!(bare(got).to_string(), want.to_string(), "{id} after");
    }
}

#[test]
fn unknown_names_a_mutation_and_bad_parameters_are_refused_with_their_codes() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, _ctx, server) = adopted(dir.path());
    let (status, v) = post(&server, "no.such", &json!({}));
    assert_eq!(
        (status, v["error"]["code"].as_str()),
        (404, Some("not_found"))
    );
    let (status, v) = call(&server, false, "/v1/00ff/cmd/cts.report");
    assert_eq!(
        (status, v["error"]["code"].as_str()),
        (404, Some("not_found"))
    );
    // A command that changes the design is not servable.
    let (status, v) = post(&server, "cts.remove", &json!({}));
    assert_eq!(
        (status, v["error"]["code"].as_str()),
        (403, Some("not_servable")),
        "{v}"
    );
    // Parameters that do not decode are refused whatever the state of the timer.
    let (status, v) = post(&server, "cts.report", &json!({"bogus": 1}));
    assert_eq!(
        (status, v["error"]["code"].as_str()),
        (400, Some("invalid_params")),
        "{v}"
    );
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("API0001: ")
    );
    let (status, v) = get(
        &server,
        &format!("/v1/{}/cmd/cts.report?bogus=1", server.cid),
    );
    assert_eq!(status, 400, "{v}");
}

#[test]
fn an_error_of_the_command_is_422_with_its_code_and_message() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, ctx) = session(dir.path(), true);
    // No clock tree record: `cts.report` says so with `CTR0201`.
    let server = serve(dir.path(), &checkpoint(&ctx, dir.path()));
    ready(&server);
    let (status, v) = post(&server, "cts.report", &json!({}));
    assert_eq!(
        (status, v["error"]["code"].as_str()),
        (422, Some("command_failed")),
        "{v}"
    );
    assert_eq!(v["error"]["diagnostic"]["code"], "CTR0201");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("CTR0201: ")
    );
}

/// The golden design with its clock tree adopted and ideal clocks (no `set_propagated_clock`),
/// served with `knobs` as the `--set` values of the server; the session next to it runs with the
/// same knobs when it is given them.
fn ideal(
    dir: &std::path::Path,
    server_knobs: &[(&str, &str)],
    session_knobs: &[(&str, &str)],
) -> (sc_app::Registry, craft_kernel::Ctx, Running) {
    let (reg, mut ctx) = session(dir, true);
    run(&reg, "cts.adopt", &mut ctx, json!({}));
    let ck = checkpoint(&ctx, dir);
    let str_knob = |v: &str| craft_api::knob::KnobValue::Str(v.to_owned());
    for (k, v) in session_knobs {
        ctx.env.knobs.insert((*k).to_owned(), str_knob(v));
    }
    let server = serve_with(dir, &ck, "run", |c| {
        for (k, v) in server_knobs {
            c.knobs.insert((*k).to_owned(), str_knob(v));
        }
    });
    (reg, ctx, server)
}

/// The commands the knob changes: the report of the trees, the latency of the clock pins and the skew.
fn knob_sensitive() -> Vec<(&'static str, Value)> {
    vec![
        ("cts.report", json!({})),
        ("timing.clock_latency", json!({})),
        ("timing.clock_skew", json!({})),
    ]
}

/// A knob given to the server (`siliconcraft serve --set`) reaches the timer and the commands of its view:
/// they answer what a session with the same knob answers, as JSON text, and the state of the
/// timer names the knobs it was built with.
#[test]
fn a_knob_of_the_server_reaches_the_timer_and_the_commands() {
    let dir = tempfile::tempdir().unwrap();
    let both = [("timing.clocks", "propagated")];
    let (reg, mut ctx, server) = ideal(dir.path(), &both, &both);
    ready(&server);
    let state = get(&server, &format!("/v1/{}/job/timing/state", server.cid)).1;
    assert_eq!(state["knobs"]["timing.clocks"], "propagated", "{state}");
    for (id, params) in knob_sensitive() {
        let want = run(&reg, id, &mut ctx, params.clone());
        let (status, got) = post(&server, id, &params);
        assert_eq!(status, 200, "{id}: {got}");
        assert_eq!(bare(got).to_string(), want.to_string(), "{id}");
    }
    // The clocks are propagated: the latency of the tree is a delay, not a constant.
    let rep = run(&reg, "cts.report", &mut ctx, json!({}));
    assert_eq!(rep["trees"][0]["latency"][0]["propagated"], true);
}

/// The agreement above would fail if the server ignored the knob: a server without it answers
/// what a session without it answers, and that is not what a session with the knob answers.
#[test]
fn an_ignored_knob_fails_the_agreement_with_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx, server) = ideal(
        dir.path(),
        &[("timing.clocks", "sdc")],
        &[("timing.clocks", "propagated")],
    );
    ready(&server);
    let state = get(&server, &format!("/v1/{}/job/timing/state", server.cid)).1;
    assert_eq!(state["knobs"]["timing.clocks"], "sdc", "{state}");
    let mut differ = 0;
    for (id, params) in knob_sensitive() {
        let want = run(&reg, id, &mut ctx, params.clone());
        let (status, got) = post(&server, id, &params);
        assert_eq!(status, 200, "{id}: {got}");
        differ += usize::from(bare(got) != want);
    }
    assert!(differ >= 2, "the knob changes {differ} of the answers");
}
