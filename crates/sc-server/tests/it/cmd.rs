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

fn adopted(dir: &std::path::Path) -> (sc_app::Registry, sc_kernel::Ctx, Running) {
    let (reg, mut ctx) = session(dir, true);
    run(&reg, "cts.adopt", &mut ctx, json!({}));
    let server = serve(dir, &checkpoint(&ctx, dir));
    (reg, ctx, server)
}

#[test]
fn a_servable_query_gives_what_a_session_gives_with_and_without_the_served_timer() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx, server) = adopted(dir.path());
    let want = run(&reg, "cts.report", &mut ctx, json!({}));
    assert_eq!(want["trees"][0]["sinks"], 3);
    assert_eq!(want["trees"][0]["latency"].as_array().unwrap().len(), 1);
    // No timer yet: the command builds what it needs, as a session does.
    let (status, got) = post(&server, "cts.report", &json!({}));
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["content_id"], server.cid);
    assert_eq!(bare(got).to_string(), want.to_string());
    // With the served timer in the environment the numbers are the same, to the bit.
    ready(&server);
    let (status, got) = post(&server, "cts.report", &json!({}));
    assert_eq!(status, 200, "{got}");
    assert_eq!(bare(got).to_string(), want.to_string());
    // GET takes the same parameters from the query string.
    let (status, got) = get(&server, &format!("/v1/{}/cmd/cts.report", server.cid));
    assert_eq!(status, 200, "{got}");
    assert_eq!(bare(got).to_string(), want.to_string());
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
