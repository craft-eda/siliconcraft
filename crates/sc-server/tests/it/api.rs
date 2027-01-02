use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use sc_tiles::http::{Conn, Reply, Target};
use serde_json::Value;

use crate::fixture::{
    Running, options, run_dir, start, write_big_net_checkpoint, write_checkpoint,
    write_wired_checkpoint,
};
use sc_cmd_view::inspect::{self, Limits, NetIndex};

fn setup() -> (tempfile::TempDir, Running) {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let server = start(&options(&ck, &run));
    (dir, server)
}

fn get(server: &Running, path: &str) -> Reply {
    Conn::connect(&Target::Unix(server.sock.clone()))
        .unwrap()
        .get(path)
        .unwrap()
}

fn json(r: &Reply) -> Value {
    serde_json::from_slice(&r.body)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&r.body)))
}

fn field<'a>(v: &'a Value, name: &str) -> &'a str {
    v["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("no field {name} in {v}"))["value"]
        .as_str()
        .unwrap()
}

#[test]
fn a_batch_of_groups_is_the_frames_of_the_single_blobs_and_is_strict() {
    let (_dir, server) = setup();
    let cid = server.cid.clone();
    let groups = json(&get(&server, "/v1/meta"))["groups"].clone();
    assert_eq!(groups, serde_json::json!(["p"]));
    // One group: the frame of the plain blob.
    let single = get(&server, &format!("/v1/t/{cid}/p/0/0/0"));
    let batch = get(&server, &format!("/v1/t/{cid}/0/0/0?g=p"));
    assert_eq!(batch.status, 200);
    let mut expect = Vec::new();
    let archive_hash = batch.body[7..23].to_vec();
    assert_ne!(archive_hash, vec![0; 16]);
    expect.extend_from_slice(&sc_tiles::PLACEMENT.to_le_bytes());
    expect.push(1);
    expect.extend_from_slice(&(single.body.len() as u32).to_le_bytes());
    expect.extend_from_slice(&archive_hash);
    expect.extend_from_slice(&single.body);
    assert_eq!(batch.body, expect);
    let frames = sc_tiles::frames::decode_frames(&batch.body, &[sc_tiles::PLACEMENT]).unwrap();
    assert_eq!(frames, vec![Some(&single.body[..])]);
    // An empty blob is a frame marked empty in a 200 reply.
    let meta = json(&get(&server, "/v1/meta"));
    let zmax = meta["zmax"].as_u64().unwrap();
    let side = 1u64 << zmax;
    let empty = (0..side)
        .find(|k| {
            get(
                &server,
                &format!("/v1/t/{cid}/p/{zmax}/{k}/{}", side - 1 - k),
            )
            .status
                == 204
        })
        .unwrap();
    let r = get(
        &server,
        &format!("/v1/t/{cid}/{zmax}/{empty}/{}?g=p", side - 1 - empty),
    );
    assert_eq!(r.status, 200);
    assert_eq!(
        sc_tiles::frames::decode_frames(&r.body, &[sc_tiles::PLACEMENT]).unwrap(),
        vec![None]
    );
    // Strict: not sorted, repeated, unknown, empty, without g, with another parameter, a query on
    // the plain route, a bad address and another content id.
    for bad in [
        "g=", "g=p,p", "g=7", "g=0,p", "g=p,", "g=p&x=1", "x=p", "g=p%2C",
    ] {
        assert_eq!(
            get(&server, &format!("/v1/t/{cid}/0/0/0?{bad}")).status,
            400,
            "{bad}"
        );
    }
    assert_eq!(get(&server, &format!("/v1/t/{cid}/0/0/0")).status, 400);
    assert_eq!(
        get(&server, &format!("/v1/t/{cid}/p/0/0/0?g=p")).status,
        400
    );
    assert_eq!(get(&server, &format!("/v1/t/{cid}/0/0/zz?g=p")).status, 404);
    let other = "0".repeat(cid.len());
    assert_eq!(
        get(&server, &format!("/v1/t/{other}/0/0/0?g=p")).status,
        404
    );
}

#[test]
fn meta_tiles_and_inspection_on_a_small_checkpoint() {
    let (_dir, server) = setup();
    let cid = server.cid.clone();

    // Meta and the root tile.
    let meta = get(&server, "/v1/meta");
    assert_eq!(meta.status, 200);
    assert_eq!(json(&meta)["content_id"], cid);
    let tile = get(&server, &format!("/v1/t/{cid}/p/0/0/0"));
    assert_eq!(tile.status, 200);
    let decoded = sc_tiles::decode(&tile.body, &sc_tiles::Limits::default()).unwrap();
    assert_eq!(decoded.id, sc_tiles::TileId { z: 0, x: 0, y: 0 });

    // A tile the pyramid does not have is 204 and immutable; an id the server does not serve is a
    // 404, which a client must not take for an empty tile.
    let zmax = json(&meta)["zmax"].as_u64().unwrap();
    let side = 1u64 << zmax;
    let empty = (0..side)
        .map(|k| {
            get(
                &server,
                &format!("/v1/t/{cid}/p/{zmax}/{k}/{}", side - 1 - k),
            )
        })
        .find(|r| r.status == 204)
        .expect("an empty tile at the finest level");
    assert!(empty.body.is_empty());
    // A group is `p` or the index of a technology layer; the test checkpoint has no technology
    // layers, so any index is an empty blob (204) and a bad group name a bad address (404).
    assert_eq!(get(&server, &format!("/v1/t/{cid}/3/0/0/0")).status, 204);
    for bad in ["x", "03", "-1", "65535", "p0"] {
        assert_eq!(
            get(&server, &format!("/v1/t/{cid}/{bad}/0/0/0")).status,
            404,
            "{bad}"
        );
    }
    let meta_json = json(&meta);
    assert!(
        meta_json["groups"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("p"))
    );
    let other = "0".repeat(cid.len());
    assert_eq!(get(&server, &format!("/v1/t/{other}/p/0/0/0")).status, 404);
    assert_eq!(get(&server, &format!("/v1/t/{cid}/p/0/0/zz")).status, 404);

    // Properties of a placed instance, with its geometry.
    let r = get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?kind=instance&id=0"),
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let v = json(&r);
    assert_eq!(v["name"], "u0");
    assert_eq!(v["kind"], "instance");
    assert_eq!(v["rect"], serde_json::json!([100, 200, 200, 400]));
    assert_eq!(field(&v, "module"), "top");
    assert_eq!(field(&v, "status"), "placed");
    // An unplaced one has no rectangle.
    let v = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?kind=instance&id=2"),
    ));
    assert_eq!(v["name"], "sub0");
    assert_eq!(v["rect"], Value::Null);

    // Search: a page of one and the cursor of the next.
    let first = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*&limit=1"),
    ));
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    // The order is the key order: the names in byte order.
    assert_eq!(first["items"][0]["name"], "sub0");
    let next = first["next"]
        .as_str()
        .expect("a cursor, the reference of the last row");
    assert_eq!(next, "inst:sub0");
    let second = json(&get(
        &server,
        &format!(
            "/v1/{cid}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*&limit=1&after={next}"
        ),
    ));
    // The instance inside `sub0` has the full name of its path.
    assert_eq!(second["items"][0]["name"], "sub0/leaf0");
    // The default page holds all matches (`sub0` has a `u`, too) and has no cursor.
    let all = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*"),
    ));
    let names: Vec<&str> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["sub0", "sub0/leaf0", "u0", "u1"]);
    assert_eq!(all["next"], Value::Null);
    // Percent escapes decode: `%75` is `u`, `+` is a space.
    let r = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*%75%31*"),
    ));
    assert_eq!(r["items"][0]["name"], "u1");

    // The top module is the object without a reference; its children come in pages.
    let top = json(&get(&server, &format!("/v1/{cid}/cmd/design.object")));
    assert_eq!(top["name"], "top");
    assert_eq!(top["kind"], "module");
    assert_eq!(top["ref"], "module:top");
    let kids = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?ref=module:top&include=children&limit=2"),
    ))["children"]
        .clone();
    let names: Vec<&str> = kids["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["u0", "u1"]);
    assert_eq!(kids["items"][0]["ref"], "inst:u0");
    let cursor = kids["next"].as_u64().expect("a cursor");
    let rest = json(&get(
        &server,
        &format!(
            "/v1/{cid}/cmd/design.object?kind=module&id=0&include=children&limit=2&after={cursor}"
        ),
    ))["children"]
        .clone();
    assert_eq!(rest["items"][0]["name"], "sub0");
    assert_eq!(rest["items"][0]["has_children"], true);
    // A reference by name finds the same object as a kind and a row.
    let by_ref = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?ref=inst:sub0"),
    ));
    assert_eq!(
        (by_ref["name"].as_str(), by_ref["id"].as_u64()),
        (Some("sub0"), Some(2))
    );

    // The names of an object are full names: the same by reference and by row, for an instance in
    // a module, for the children of an instance and for a pin (`instance/pin`).
    let leaf = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?kind=instance&id=3"),
    ));
    assert_eq!(leaf["name"], "sub0/leaf0");
    assert_eq!(leaf["ref"], "inst:sub0/leaf0");
    let below = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?ref=inst:sub0&include=children"),
    ));
    assert_eq!(below["has_children"], true);
    assert_eq!(below["children"]["items"][0]["name"], "sub0/leaf0");
    assert_eq!(below["children"]["items"][0]["ref"], "inst:sub0/leaf0");
    let pin = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.find?kind=pin&limit=1"),
    ));
    let (pin_name, pin_id) = (
        pin["items"][0]["name"].as_str().unwrap().to_owned(),
        pin["items"][0]["id"].as_u64().unwrap(),
    );
    assert!(pin_name.contains('/'), "a pin is instance/pin: {pin_name}");
    let by_ref = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?ref=pin:{pin_name}"),
    ));
    assert_eq!(by_ref["name"], pin_name.as_str());
    assert_eq!(by_ref["ref"], format!("pin:{pin_name}").as_str());
    let by_id = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?kind=pin&id={pin_id}"),
    ));
    assert_eq!(by_id["ref"], by_ref["ref"]);
    assert_eq!(by_id["has_children"], false);

    // A net: its pins and ports in pages, each with the box of its instance.
    let page = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?ref=net:n0&include=pins&limit=1"),
    ))["pins"]
        .clone();
    assert_eq!(page["items"][0]["pin"]["name"], "a");
    assert_eq!(page["items"][0]["owner"]["name"], "u0");
    assert_eq!(
        page["items"][0]["rect"],
        serde_json::json!([100, 200, 200, 400])
    );
    let next = page["next"].as_u64().expect("a cursor");
    let page = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.object?ref=net:n0&include=pins&limit=1&after={next}"),
    ))["pins"]
        .clone();
    assert_eq!(page["items"][0]["owner"]["name"], "u1");
    assert_eq!(
        page["items"][0]["rect"],
        serde_json::json!([500, 200, 600, 400])
    );
    assert_eq!(page["next"], Value::Null);
}

#[test]
fn a_fuzzy_search_gives_the_best_matches_with_scores_and_positions_and_no_cursor() {
    let (_dir, server) = setup();
    let cid = server.cid.clone();
    let path =
        format!("/v1/{cid}/cmd/design.find?kind=%5B%22instance%22%5D&name=sb0&match=fuzzy&limit=5");
    let v = json(&get(&server, &path));
    let items = v["items"].as_array().unwrap();
    // `sb0` is a subsequence of `sub0` and of `sub0/leaf0` (its prefix) and of nothing else; its
    // characters are at 0 (s), 2 (b), 3 (0). Equal scores come in name order.
    assert_eq!(items.len(), 2, "{v}");
    assert_eq!(items[1]["name"], "sub0/leaf0");
    assert_eq!(items[0]["name"], "sub0");
    assert_eq!(items[0]["positions"], serde_json::json!([0, 2, 3]));
    assert!(items[0]["score"].as_u64().unwrap() > 0);
    assert_eq!(v["next"], Value::Null);
    assert!(v.get("cut").is_none());
    // A cursor is refused with a fuzzy search.
    let r = get(&server, &format!("{path}&after=inst:u0"));
    let body = String::from_utf8_lossy(&r.body).into_owned();
    assert_eq!(r.status, 400, "{body}");
    assert!(
        body.contains("APP1415") && body.contains("no cursor"),
        "{body}"
    );
    // `exact` reads the text as one name, `*` included.
    let r = json(&get(
        &server,
        &format!("/v1/{cid}/cmd/design.find?kind=instance&name=*&match=exact"),
    ));
    assert!(r["items"].as_array().unwrap().is_empty());
}

/// One raw request on a fresh connection; returns the status line and the body.
fn raw(server: &Running, request: &[u8]) -> (u16, String) {
    let mut s = UnixStream::connect(&server.sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(request).unwrap();
    let mut out = Vec::new();
    // `Connection: close` in the requests below ends the reply.
    s.read_to_end(&mut out).unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text.split(' ').nth(1).unwrap().parse().unwrap();
    let body = text
        .split_once("\r\n\r\n")
        .map_or(String::new(), |(_, b)| b.to_owned());
    (status, body)
}

fn raw_get(server: &Running, target: &str) -> (u16, String) {
    raw(
        server,
        format!("GET {target} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n").as_bytes(),
    )
}

#[test]
fn bad_query_is_4xx_not_panic() {
    let (_dir, server) = setup();
    let cid = server.cid.clone();
    let code = |target: &str| -> (u16, String) {
        let (status, body) = raw_get(&server, target);
        let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        (status, v["error"]["code"].as_str().unwrap_or("").to_owned())
    };
    let base = format!("/v1/{cid}");
    let search = format!("{base}/cmd/design.find");
    // A page size of 10^12 or below zero does not decode, zero is above no limit but not a page,
    // and a cursor that is past the end or does not decode is refused.
    for (q, status, kind) in [
        ("name=u&limit=1000000000000", 400, "invalid_params"),
        ("name=u&limit=0", 400, "invalid_params"),
        ("name=u&limit=1001", 400, "invalid_params"),
        ("name=u&after=18446744073709551615", 400, "invalid_params"),
        ("name=u&after=nonsense", 400, "invalid_params"),
        (
            "name=u&after=99999999999999999999999",
            400,
            "invalid_params",
        ),
        ("name=u&limit=-1", 400, "invalid_params"),
        // Invalid UTF-8 and broken escapes never reach the command.
        ("name=%FF", 400, "bad_request"),
        ("name=%4", 400, "bad_request"),
        ("name=%zz", 400, "bad_request"),
        // Unknown and repeated parameters.
        ("name=u&color=red", 400, "invalid_params"),
        ("name=u&name=v", 400, "bad_request"),
        ("name=", 400, "invalid_params"),
    ] {
        assert_eq!(code(&format!("{search}?{q}")), (status, kind.into()), "{q}");
    }
    // A reference without a kind, an object given twice, a part that does not apply, `after`
    // for two pages.
    for q in [
        "ref=nope",
        "ref=gate:u0",
        "ref=inst:u0&kind=instance&id=0",
        "kind=instance",
        "kind=module&id=0&include=pins",
        "kind=instance&id=0&include=children&limit=1&after=0&include=pins",
        "kind=instance&id=0&include=%5B%22children%22,%22connections%22%5D&after=1",
    ] {
        let target = format!("{base}/cmd/design.object?{q}");
        let (status, kind) = code(&target);
        assert_eq!(status, 400, "{q}");
        assert!(
            kind == "invalid_params" || kind == "bad_request",
            "{q}: {kind}"
        );
    }
    assert_eq!(
        code(&format!("{base}/cmd/design.object?ref=inst:nothing")),
        (404, "not_found".into())
    );
    // Unknown kind, row, command, route and content id.
    assert_eq!(
        code(&format!("{base}/cmd/design.object?kind=gate&id=1")),
        (400, "invalid_params".into())
    );
    assert_eq!(
        code(&format!(
            "{base}/cmd/design.object?kind=instance&id=4000000000"
        )),
        (404, "not_found".into())
    );
    assert_eq!(
        code(&format!("{base}/cmd/design.object?kind=instance&id=x")),
        (400, "invalid_params".into())
    );
    assert_eq!(
        code(&format!("{base}/cmd/design.nothing?id=1")),
        (404, "not_found".into())
    );
    assert_eq!(code(&format!("{base}/nothing")), (404, "not_found".into()));
    assert_eq!(
        code("/v1/00/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*"),
        (404, "not_found".into())
    );
    assert_eq!(code("/other"), (404, "not_found".into()));
    // A request target over the limit.
    let long = format!("{base}/cmd/design.find?name={}", "a".repeat(9000));
    assert_eq!(code(&long), (414, "uri_too_long".into()));
    // Only GET and POST: another method is 405, a POST to a route that has none is 404, and a
    // command to a server that was not started with --live is 403.
    let send = |method: &str, target: &str, body: &str| {
        raw(
            &server,
            format!(
                "{method} {target} HTTP/1.1\r\nHost: t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
    };
    assert_eq!(
        send(
            "PUT",
            &format!("{base}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*"),
            ""
        )
        .0,
        405
    );
    assert_eq!(send("DELETE", "/v1/command", "").0, 405);
    assert_eq!(send("POST", &format!("{base}/nothing"), "").0, 404);
    let (status, body) = send("POST", "/v1/command", "{}");
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("read_only"), "{body}");
    assert_eq!(send("POST", "/v1/undo", "{}").0, 403);
    assert_eq!(send("POST", "/v1/cancel", "").0, 403);
    // Garbage on the wire is the end of that connection, not of the server.
    let _ = UnixStream::connect(&server.sock)
        .unwrap()
        .write_all(b"\xff\xfe not http\r\n\r\n");
    // The server still answers.
    assert_eq!(get(&server, "/v1/meta").status, 200);
    assert_eq!(
        get(
            &server,
            &format!("{base}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*")
        )
        .status,
        200
    );
}

#[test]
fn slow_client_does_not_block_another() {
    let (_dir, server) = setup();
    let cid = server.cid.clone();
    // A pipelines many requests and reads nothing, so its replies fill the socket buffers.
    let sock = server.sock.clone();
    let path = format!("/v1/t/{cid}/p/0/0/0");
    let hog = std::thread::spawn(move || {
        let mut s = UnixStream::connect(&sock).unwrap();
        s.set_write_timeout(Some(Duration::from_millis(1500)))
            .unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: t\r\n\r\n");
        let mut stalled = false;
        for _ in 0..20_000 {
            if s.write_all(request.as_bytes()).is_err() {
                stalled = true;
                break;
            }
        }
        // Hold the connection open, unread, while the other client works.
        std::thread::sleep(Duration::from_secs(4));
        stalled
    });
    std::thread::sleep(Duration::from_millis(500));
    let start = Instant::now();
    let mut conn = Conn::connect(&Target::Unix(server.sock.clone())).unwrap();
    for _ in 0..20 {
        let r = conn.get(&format!("/v1/t/{cid}/p/0/0/0")).unwrap();
        assert_eq!(r.status, 200);
    }
    let r = conn
        .get(&format!(
            "/v1/{cid}/cmd/design.find?kind=%5B%22instance%22,%22net%22%5D&name=*u*"
        ))
        .unwrap();
    assert_eq!(r.status, 200);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "20 tiles took {:?} next to a client that reads nothing",
        start.elapsed()
    );
    assert!(
        hog.join().unwrap(),
        "the slow client never filled the buffers"
    );
}

// ---- connectivity routes: pin points, instance connections, net shapes ----

fn wired() -> (tempfile::TempDir, Running) {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_wired_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let server = start(&options(&ck, &run));
    (dir, server)
}

/// The answer of a `design.object` request for one part (`pins`, `shapes`, `connections`): the
/// part itself, so the checks read the rows of the page.
fn ok(server: &Running, path: &str) -> Value {
    let r = get(server, &format!("/v1/{}/{path}", server.cid));
    assert_eq!(
        r.status,
        200,
        "{path}: {}",
        String::from_utf8_lossy(&r.body)
    );
    part(json(&r))
}

/// The part of a `design.object` answer that was asked for.
fn part(v: Value) -> Value {
    ["pins", "shapes", "connections"]
        .into_iter()
        .find_map(|k| v.get(k))
        .cloned()
        .unwrap_or(v)
}

fn error_code(server: &Running, path: &str, status: u16) -> String {
    let r = get(server, &format!("/v1/{}/{path}", server.cid));
    assert_eq!(
        r.status,
        status,
        "{path}: {}",
        String::from_utf8_lossy(&r.body)
    );
    json(&r)["error"]["code"].as_str().unwrap().to_owned()
}

/// `name` of the pin and `x,y` and the direction, one string per row.
fn rows(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|p| {
            format!(
                "{}/{} {},{} {} {}",
                p["owner"]["name"].as_str().unwrap(),
                p["pin"]["name"].as_str().unwrap(),
                p["x"],
                p["y"],
                p["dir"].as_str().unwrap(),
                p["no_point"],
            )
        })
        .collect()
}

#[test]
fn the_points_of_a_net_have_a_driver_and_loads_in_creation_order() {
    let (_dir, server) = wired();
    // n0: u0.z drives; u1.a and u2.a (flipped: x = 900 + 100 - 20 = 980) read.
    let v = ok(&server, "cmd/design.object?kind=net&id=1&include=pins");
    assert_eq!(
        rows(&v["items"]),
        [
            "u0/z 180,290 driver null",
            "u1/a 520,290 load null",
            "u2/a 980,290 load null"
        ]
    );
    assert_eq!(v["next"], Value::Null);
    // The same bytes twice.
    let again = get(
        &server,
        &format!(
            "/v1/{}/cmd/design.object?kind=net&id=1&include=pins",
            server.cid
        ),
    );
    assert_eq!(
        again.body,
        get(
            &server,
            &format!(
                "/v1/{}/cmd/design.object?kind=net&id=1&include=pins",
                server.cid
            )
        )
        .body
    );
}

#[test]
fn a_port_is_a_driver_at_its_io_pin_and_pins_without_a_place_say_why() {
    let (_dir, server) = wired();
    // nin: u0.a reads, the input port pi drives from its I/O pin (0, 150).
    let v = ok(&server, "cmd/design.object?kind=net&id=0&include=pins");
    assert_eq!(
        rows(&v["items"]),
        ["u0/a 120,290 load null", "top/pi 0,150 driver null"]
    );
    assert_eq!(v["items"][1]["pin"]["kind"], "port");
    // nu: u2.n has no shapes and u9 is not placed.
    let v = ok(&server, "cmd/design.object?kind=net&id=3&include=pins");
    assert_eq!(
        rows(&v["items"]),
        [
            "u2/n null,null load \"no_shapes\"",
            "u9/a null,null load \"unplaced\""
        ]
    );
}

#[test]
fn points_are_paged_and_bounded() {
    let (_dir, server) = wired();
    let first = ok(
        &server,
        "cmd/design.object?kind=net&id=1&include=pins&limit=2",
    );
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    let next = first["next"].as_u64().unwrap();
    let rest = ok(
        &server,
        &format!("cmd/design.object?kind=net&id=1&include=pins&limit=2&after={next}"),
    );
    assert_eq!(rows(&rest["items"]), ["u2/a 980,290 load null"]);
    assert_eq!(rest["next"], Value::Null);
    assert_eq!(
        error_code(
            &server,
            "cmd/design.object?kind=net&id=1&include=pins&limit=0",
            400
        ),
        "invalid_params"
    );
    assert_eq!(
        error_code(
            &server,
            "cmd/design.object?kind=net&id=1&include=pins&limit=1001",
            400
        ),
        "invalid_params"
    );
    assert_eq!(
        error_code(
            &server,
            "cmd/design.object?kind=net&id=1&include=pins&after=99999",
            400
        ),
        "invalid_params"
    );
    assert_eq!(
        error_code(
            &server,
            "cmd/design.object?kind=net&id=1&include=pins&bogus=1",
            400
        ),
        "invalid_params"
    );
}

#[test]
fn unknown_ids_and_stale_content_ids_are_refused() {
    let (_dir, server) = wired();
    for path in [
        "cmd/design.object?kind=net&id=99&include=pins",
        "cmd/design.object?kind=net&id=99&include=shapes",
        "cmd/design.object?kind=instance&id=99&include=connections",
    ] {
        assert_eq!(error_code(&server, path, 404), "not_found", "{path}");
    }
    for path in [
        "cmd/design.object?kind=net&id=x&include=pins",
        "cmd/design.object?kind=net&id=x&include=shapes",
        "cmd/design.object?kind=instance&id=-1&include=connections",
    ] {
        assert_eq!(error_code(&server, path, 400), "invalid_params", "{path}");
    }
    let stale = get(
        &server,
        "/v1/0000/cmd/design.object?kind=net&id=1&include=pins",
    );
    assert_eq!(stale.status, 404);
    for path in [
        "cmd/design.object?kind=net&id=1&include=shapes",
        "cmd/design.object?kind=instance&id=1&include=connections",
    ] {
        assert_eq!(get(&server, &format!("/v1/0000/{path}")).status, 404);
    }
}

#[test]
fn an_instance_lists_the_other_pins_of_each_net() {
    let (_dir, server) = wired();
    let v = ok(
        &server,
        "cmd/design.object?kind=instance&id=1&include=connections",
    );
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    // u1.a on n0: the others nearest first (u0.z is 340 away, u2.a 460).
    assert_eq!(items[0]["net"], serde_json::json!({"id": 1, "name": "n0"}));
    assert_eq!(
        rows(&items[0]["others"]),
        ["u0/z 180,290 driver null", "u2/a 980,290 load null"]
    );
    assert_eq!(items[0]["others_total"], 2);
    assert_eq!(items[0]["cut"], false);
    assert_eq!(items[0]["bbox"], serde_json::json!([180, 290, 980, 290]));
    assert_eq!(items[0]["pin"]["dir"], "load");
    assert_eq!(items[0]["pin"]["x"], 520);
    // u1.z on nbig: six loads, all listed at the default.
    assert_eq!(items[1]["pin"]["dir"], "driver");
    assert_eq!(items[1]["others_total"], 6);
    assert_eq!(items[1]["others"].as_array().unwrap().len(), 6);
    assert_eq!(items[1]["cut"], false);
}

#[test]
fn a_net_above_the_fanout_limit_is_cut_to_the_nearest_with_a_total_and_a_box() {
    let (_dir, server) = wired();
    let v = ok(
        &server,
        "cmd/design.object?kind=instance&id=1&include=connections&nearest=2",
    );
    let big = &v["items"][1];
    // From u1.z (580, 290): u3.a at 1320 and u4.a at 1720 are the nearest.
    assert_eq!(
        rows(&big["others"]),
        ["u3/a 1320,290 load null", "u4/a 1720,290 load null"]
    );
    assert_eq!(big["others_total"], 6);
    assert_eq!(big["cut"], true);
    // The box covers every pin of the net, not only the ones listed.
    assert_eq!(big["bbox"], serde_json::json!([580, 290, 3320, 290]));
    // The small net is not cut at 2.
    assert_eq!(v["items"][0]["cut"], false);
    // The cut is the same on every call.
    let again = get(
        &server,
        &format!(
            "/v1/{}/cmd/design.object?kind=instance&id=1&include=connections&nearest=2",
            server.cid
        ),
    );
    assert_eq!(part(json(&again)), v);
    assert_eq!(
        error_code(
            &server,
            "cmd/design.object?kind=instance&id=1&include=connections&nearest=0",
            400
        ),
        "invalid_params"
    );
    assert_eq!(
        error_code(
            &server,
            "cmd/design.object?kind=instance&id=1&include=connections&nearest=257",
            400
        ),
        "invalid_params"
    );
}

#[test]
fn connections_are_paged_and_an_unplaced_instance_has_no_points() {
    let (_dir, server) = wired();
    let first = ok(
        &server,
        "cmd/design.object?kind=instance&id=1&include=connections&limit=1",
    );
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["next"], 1);
    let second = ok(
        &server,
        "cmd/design.object?kind=instance&id=1&include=connections&limit=1&after=1",
    );
    assert_eq!(second["items"][0]["pin"]["pin"]["name"], "z");
    assert_eq!(second["next"], Value::Null);
    assert_eq!(
        error_code(
            &server,
            "cmd/design.object?kind=instance&id=1&include=connections&after=3",
            400
        ),
        "invalid_params"
    );
    // u9: not placed. Its pin has no point; the other pin of nu has no shapes either.
    let v = ok(
        &server,
        "cmd/design.object?kind=instance&id=9&include=connections",
    );
    let c = &v["items"][0];
    assert_eq!(c["pin"]["no_point"], "unplaced");
    assert_eq!(rows(&c["others"]), ["u2/n null,null load \"no_shapes\""]);
    assert_eq!(c["bbox"], Value::Null);
    assert_eq!(c["cut"], false);
}

#[test]
fn the_shapes_of_a_net_are_its_wires_and_vias_as_in_the_tiles() {
    let (_dir, server) = wired();
    let v = ok(&server, "cmd/design.object?kind=net&id=1&include=shapes");
    let items = v["items"].as_array().unwrap();
    let got: Vec<String> = items
        .iter()
        .map(|s| {
            format!(
                "{} {} {} special={} {}",
                s["kind"].as_str().unwrap(),
                s["layer"],
                s["layer_name"].as_str().unwrap(),
                s["special"],
                s["rect"]
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            "wire 0 M1 special=false [-10,-10,210,10]",
            "wire 2 M2 special=false [190,-10,210,310]",
            "special_wires 2 M2 special=true [500,480,700,520]",
            "via_below 1 V1 special=false [195,-5,205,5]",
            "via_cut 1 V1 special=false [197,-3,203,3]",
            "via_above 1 V1 special=false [195,-5,205,5]",
        ]
    );
    assert_eq!(v["cut"], false);
    // nbig has its own wire; the unrouted net has none.
    assert_eq!(
        ok(&server, "cmd/design.object?kind=net&id=2&include=shapes")["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let none = ok(&server, "cmd/design.object?kind=net&id=0&include=shapes");
    assert_eq!(none["items"], serde_json::json!([]));
    assert_eq!(none["cut"], false);
}

#[test]
fn shapes_are_bounded_to_the_box_and_to_a_limit() {
    let (_dir, server) = wired();
    // Only the special wire reaches this box.
    let v = ok(
        &server,
        "cmd/design.object?kind=net&id=1&include=shapes&within=%5B400,400,800,600%5D",
    );
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["special"], true);
    assert_eq!(v["within"], serde_json::json!([400, 400, 800, 600]));
    // A box that touches nothing.
    let v = ok(
        &server,
        "cmd/design.object?kind=net&id=1&include=shapes&within=%5B5000,5000,6000,6000%5D",
    );
    assert_eq!(v["items"], serde_json::json!([]));
    assert_eq!(v["cut"], false);
    // A limit below the matches cuts, and says so.
    let v = ok(
        &server,
        "cmd/design.object?kind=net&id=1&include=shapes&limit=2",
    );
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    assert_eq!(v["cut"], true);
    // A limit that equals the matches does not.
    let v = ok(
        &server,
        "cmd/design.object?kind=net&id=1&include=shapes&limit=6",
    );
    assert_eq!(v["cut"], false);
    for bad in [
        "cmd/design.object?kind=net&id=1&include=shapes&limit=0",
        "cmd/design.object?kind=net&id=1&include=shapes&limit=50001",
        "cmd/design.object?kind=net&id=1&include=shapes&within=%5B5,5,1,9%5D",
    ] {
        assert_eq!(error_code(&server, bad, 400), "invalid_params", "{bad}");
    }
    for bad in [
        "cmd/design.object?kind=net&id=1&include=shapes&within=1,2,3",
        "cmd/design.object?kind=net&id=1&include=shapes&within=a,b,c,d",
    ] {
        assert_eq!(error_code(&server, bad, 400), "invalid_params", "{bad}");
    }
}

#[test]
fn the_index_answers_what_the_scan_answered() {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::fixture::wired_db(dir.path());
    let snap = db.snapshot();
    let d = &snap.design;
    let limits = Limits::default();
    let index = NetIndex::build(d);
    let pins = u64::from(d.pins.len());
    // Ports: the index lists the I/O pins the scan lists, and gives the same point.
    for port in 0..d.ports.len() {
        let id = craft_core::id::PortId::new(port);
        let scan: Vec<u32> = d.io_pins_of(id).into_iter().map(|p| p.raw()).collect();
        assert_eq!(index.io_pins_of(port), scan.as_slice(), "port {port}");
        assert_eq!(
            d.port_point_in(id, index.io_pins_of(port)),
            d.port_point(id)
        );
    }
    for net in 0..d.nets.len() {
        // Every cursor and several page sizes: the same page.
        for limit in [1, 2, 100] {
            for after in 0..=pins + u64::from(d.ports.len()) {
                assert_eq!(
                    inspect::net_endpoints_in(d, &index, net, after, limit, &limits),
                    inspect::net_endpoints(d, net, after, limit, &limits),
                    "net {net} after {after} limit {limit}"
                );
            }
        }
        // The cheap rejection of a window loses nothing: with the window, the rectangles of the
        // whole net that touch it, in the same order.
        let all =
            sc_tiles::net_shapes_rows(d, index.segs_of(net), index.vias_of(net), None, 1000).0;
        for w in [
            [400, 400, 800, 600],
            [0, 0, 300, 300],
            [190, -10, 195, 0],
            [-50, -50, -5, -5],
            [196, 0, 196, 0],
        ] {
            let want: Vec<_> = all
                .iter()
                .filter(|s| {
                    s.rect[0] <= w[2] && s.rect[2] >= w[0] && s.rect[1] <= w[3] && s.rect[3] >= w[1]
                })
                .copied()
                .collect();
            let got =
                sc_tiles::net_shapes_rows(d, index.segs_of(net), index.vias_of(net), Some(w), 1000);
            assert_eq!((got.0, got.1), (want, false), "net {net} window {w:?}");
        }
        for window in [None, Some([400, 400, 800, 600]), Some([0, 0, 300, 300])] {
            for limit in [1, 3, 100] {
                let scan = sc_tiles::net_shapes(d, net, window, limit);
                let rows = sc_tiles::net_shapes_rows(
                    d,
                    index.segs_of(net),
                    index.vias_of(net),
                    window,
                    limit,
                );
                assert_eq!(scan, rows, "net {net} {window:?} {limit}");
            }
        }
    }
    // Connections against a reference that reads the scan: every other endpoint of the net,
    // sorted by (distance to the first placed pin of the instance on it, row).
    for inst in 0..d.insts.len() {
        for nearest in [1, 2, 32] {
            let got = inspect::instance_connections(d, &index, inst, 0, 100, nearest, &limits);
            let Ok(got) = got else {
                // The sub-module's own instance has no library master; it has no pins either.
                continue;
            };
            let own = d.pins_of(craft_core::id::InstId::new(inst));
            assert_eq!(got.items.len(), own.len());
            for (conn, pin) in got.items.iter().zip(&own) {
                let Some(net) = *d.pins.net.get(pin.raw()) else {
                    assert!(conn.net.is_none());
                    continue;
                };
                let anchor = own
                    .iter()
                    .filter(|p| *d.pins.net.get(p.raw()) == Some(net))
                    .find_map(|p| d.pin_point(*p).ok());
                let mut all = Vec::new();
                let mut after = 0;
                loop {
                    let page = inspect::net_endpoints(d, net.raw(), after, 100, &limits).unwrap();
                    all.extend(page.items);
                    match page.next {
                        Some(n) => after = n,
                        None => break,
                    }
                }
                let mut bbox: Option<[i32; 4]> = None;
                let mut others = Vec::new();
                for e in &all {
                    let (at, row) = if e.kind == inspect::Kind::Port {
                        (
                            d.port_point(craft_core::id::PortId::new(e.id)).ok(),
                            pins + u64::from(e.id),
                        )
                    } else {
                        (
                            d.pin_point(craft_core::id::PinId::new(e.id)).ok(),
                            u64::from(e.id),
                        )
                    };
                    if let Some(p) = at {
                        bbox = Some(bbox.map_or([p.x, p.y, p.x, p.y], |b| {
                            [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)]
                        }));
                    }
                    if e.kind == inspect::Kind::Pin && e.owner_id == inst {
                        continue;
                    }
                    let dist = match (at, anchor) {
                        (Some(p), Some(a)) => {
                            (i64::from(p.x) - i64::from(a.x)).abs()
                                + (i64::from(p.y) - i64::from(a.y)).abs()
                        }
                        (None, _) => i64::MAX,
                        (Some(_), None) => 0,
                    };
                    others.push((dist, row, e.kind, e.id));
                }
                others.sort_unstable_by_key(|o| (o.0, o.1));
                let total = others.len() as u64;
                others.truncate(nearest);
                let want: Vec<(inspect::Kind, u32)> = others.iter().map(|o| (o.2, o.3)).collect();
                let have: Vec<(inspect::Kind, u32)> = conn
                    .others
                    .iter()
                    .map(|o| (o.endpoint.kind, o.endpoint.id))
                    .collect();
                assert_eq!(
                    have,
                    want,
                    "inst {inst} pin {} nearest {nearest}",
                    pin.raw()
                );
                assert_eq!(conn.others_total, total);
                assert_eq!(conn.bbox, bbox);
                assert_eq!(conn.cut, (want.len() as u64) < total);
            }
        }
    }
}

/// Pins on the huge net of the fixture. Each request is timed and printed (`--nocapture`).
const BIG_LOADS: u32 = 20_000;

#[test]
fn a_net_of_many_pins_is_cut_bounded_and_boxed() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_big_net_checkpoint(dir.path(), BIG_LOADS);
    let run = run_dir(dir.path(), "run");
    let server = start(&options(&ck, &run));
    let ask = |path: &str| {
        let t = Instant::now();
        let v = ok(&server, path);
        eprintln!("{path}: {:?}", t.elapsed());
        v
    };
    // Points: a page of the pins, the driver first (row 0).
    let v = ask("cmd/design.object?kind=net&id=0&include=pins&limit=5");
    assert_eq!(v["items"][0]["dir"], "driver");
    assert_eq!(v["items"].as_array().unwrap().len(), 5);
    assert_eq!(v["next"], 5);
    // Connections of u1.a: 20000 other pins, the nearest 3 listed; u0.z at (80, 90) is the
    // nearest to u1.a at (220, 90), then u2.a at (420, 90) and u3.a at (620, 90).
    let v = ask("cmd/design.object?kind=instance&id=1&include=connections&nearest=3");
    let c = &v["items"][0];
    assert_eq!(c["others_total"], BIG_LOADS);
    assert_eq!(c["cut"], true);
    let names: Vec<&str> = c["others"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["owner"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["u0", "u2", "u3"]);
    // The box covers all pins: x from 20 (the first cell of a row) to the last cell, y from row 0 to row 20.
    assert_eq!(
        c["bbox"],
        serde_json::json!([
            20,
            90,
            999 * 200 + 20,
            (i32::try_from(BIG_LOADS).unwrap() / 1000) * 400 + 90
        ])
    );
    // Shapes in a small box: u1's wire (x 10..30 around 200..220 + y 90.. of row 0) and via only.
    let v = ask("cmd/design.object?kind=net&id=0&include=shapes&within=%5B205,80,235,100%5D");
    let kinds: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["wire", "via_below", "via_cut", "via_above"]);
    assert_eq!(v["cut"], false);
    // The limit cuts the rest.
    let v = ask("cmd/design.object?kind=net&id=0&include=shapes&limit=7");
    assert_eq!(v["items"].as_array().unwrap().len(), 7);
    assert_eq!(v["cut"], true);
}

#[test]
fn a_stalled_post_body_times_out_with_408() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let mut opts = options(&ck, &run);
    opts.config.header_timeout = Duration::from_millis(150);
    let server = start(&opts);
    let mut sock = UnixStream::connect(&server.sock).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!(
        "POST /v1/{}/cmd/design.find HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{{\"partial\":",
        server.cid
    );
    sock.write_all(req.as_bytes()).unwrap();
    sock.flush().unwrap();
    let mut reply = String::new();
    sock.read_to_string(&mut reply).unwrap();
    assert!(
        reply.starts_with("HTTP/1.1 408 "),
        "expected 408 Request Timeout, got: {reply}"
    );
    assert!(reply.contains("\"timeout\""), "{reply}");
}
