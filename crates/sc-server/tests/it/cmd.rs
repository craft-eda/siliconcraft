//! The command route over a served checkpoint: `POST|GET /v1/{cid}/cmd/{name}` runs a servable
//! query command on the view and answers what the command gives a session over the same design.

use serde_json::{Value, json};

use crate::fixture::Running;
use crate::timing::{call, checkpoint, get, ready, run, serve, session};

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
fn adopted(dir: &std::path::Path) -> (sc_app::Registry, sc_kernel::Ctx, Running) {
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
        ("timing.clock_latency", json!({})),
        ("timing.clock_skew", json!({})),
        ("timing.paths", json!({"check": "setup", "count": 5})),
        ("timing.slack", json!({"pin": "u_f2/D"})),
        ("timing.summary", json!({})),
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
        .map(sc_api::command::ErasedCommand::meta)
        .filter(sc_api::command::CommandMeta::servable)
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
        let needs = reg.command(id).unwrap().meta().needs_timer();
        let (status, got) = post(&server, id, &params);
        if needs && !gate_ready {
            assert_eq!(status, 202, "{id}: {got}");
        } else {
            assert_eq!(status, 200, "{id}: {got}");
            assert_eq!(bare(got).to_string(), want.to_string(), "{id} before");
        }
        ready(&server);
        gate_ready = true;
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
