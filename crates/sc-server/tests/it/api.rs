use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use sc_tiles::http::{Conn, Reply, Target};
use serde_json::Value;

use crate::fixture::{Running, options, run_dir, start, write_checkpoint};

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
    let r = get(&server, &format!("/v1/{cid}/object/instance/0"));
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let v = json(&r);
    assert_eq!(v["name"], "u0");
    assert_eq!(v["kind"], "instance");
    assert_eq!(v["rect"], serde_json::json!([100, 200, 200, 400]));
    assert_eq!(field(&v, "module"), "top");
    assert_eq!(field(&v, "status"), "placed");
    // An unplaced one has no rectangle.
    let v = json(&get(&server, &format!("/v1/{cid}/object/instance/2")));
    assert_eq!(v["name"], "sub0");
    assert_eq!(v["rect"], Value::Null);

    // Search: a page of one and the cursor of the next.
    let first = json(&get(&server, &format!("/v1/{cid}/search?q=u&limit=1")));
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["name"], "u0");
    let next = first["next"].as_u64().expect("a cursor");
    let second = json(&get(
        &server,
        &format!("/v1/{cid}/search?q=u&limit=1&after={next}"),
    ));
    assert_eq!(second["items"][0]["name"], "u1");
    // The default page holds all matches (`sub0` has a `u`, too) and has no cursor.
    let all = json(&get(&server, &format!("/v1/{cid}/search?q=u")));
    let names: Vec<&str> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["u0", "u1", "sub0"]);
    assert_eq!(all["next"], Value::Null);
    // Percent escapes decode: `%75` is `u`, `+` is a space.
    let r = json(&get(&server, &format!("/v1/{cid}/search?q=%75%31")));
    assert_eq!(r["items"][0]["name"], "u1");

    // Hierarchy: the top, then its children in pages.
    let top = json(&get(&server, &format!("/v1/{cid}/hierarchy")));
    assert_eq!(top["items"][0]["name"], "top");
    assert_eq!(top["items"][0]["kind"], "module");
    let kids = json(&get(
        &server,
        &format!("/v1/{cid}/hierarchy?parent=module:0&limit=2"),
    ));
    let names: Vec<&str> = kids["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["u0", "u1"]);
    let cursor = kids["next"].as_u64().expect("a cursor");
    let rest = json(&get(
        &server,
        &format!("/v1/{cid}/hierarchy?parent=module:0&limit=2&after={cursor}"),
    ));
    assert_eq!(rest["items"][0]["name"], "sub0");
    assert_eq!(rest["items"][0]["has_children"], true);

    // A net: its endpoints in pages, each with the box of its instance.
    let page = json(&get(&server, &format!("/v1/{cid}/net/0?limit=1")));
    assert_eq!(page["items"][0]["name"], "a");
    assert_eq!(page["items"][0]["owner"]["name"], "u0");
    assert_eq!(
        page["items"][0]["rect"],
        serde_json::json!([100, 200, 200, 400])
    );
    let next = page["next"].as_u64().expect("a cursor");
    let page = json(&get(
        &server,
        &format!("/v1/{cid}/net/0?limit=1&after={next}"),
    ));
    assert_eq!(page["items"][0]["owner"]["name"], "u1");
    assert_eq!(
        page["items"][0]["rect"],
        serde_json::json!([500, 200, 600, 400])
    );
    assert_eq!(page["next"], Value::Null);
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
    // A page size of 10^12, zero, and a cursor that is huge or not a number.
    assert_eq!(
        code(&format!("{base}/search?q=u&limit=1000000000000")),
        (400, "invalid_params".into())
    );
    assert_eq!(
        code(&format!("{base}/search?q=u&limit=0")),
        (400, "invalid_params".into())
    );
    assert_eq!(
        code(&format!("{base}/search?q=u&after=18446744073709551615")),
        (400, "invalid_params".into())
    );
    assert_eq!(
        code(&format!("{base}/search?q=u&after=99999999999999999999999")),
        (400, "bad_request".into())
    );
    assert_eq!(
        code(&format!("{base}/search?q=u&limit=-1")),
        (400, "bad_request".into())
    );
    // Invalid UTF-8 and broken escapes.
    assert_eq!(
        code(&format!("{base}/search?q=%FF")),
        (400, "bad_request".into())
    );
    assert_eq!(
        code(&format!("{base}/search?q=%4")),
        (400, "bad_request".into())
    );
    assert_eq!(
        code(&format!("{base}/search?q=%zz")),
        (400, "bad_request".into())
    );
    // Missing, unknown and repeated parameters.
    assert_eq!(code(&format!("{base}/search")), (400, "bad_request".into()));
    assert_eq!(
        code(&format!("{base}/search?q=u&color=red")),
        (400, "bad_request".into())
    );
    assert_eq!(
        code(&format!("{base}/search?q=u&q=v")),
        (400, "bad_request".into())
    );
    assert_eq!(
        code(&format!("{base}/hierarchy?parent=nope")),
        (400, "bad_request".into())
    );
    assert_eq!(
        code(&format!("{base}/hierarchy?parent=gate:1")),
        (400, "bad_request".into())
    );
    // Unknown kind, row, route and content id.
    assert_eq!(
        code(&format!("{base}/object/gate/1")),
        (404, "not_found".into())
    );
    assert_eq!(
        code(&format!("{base}/object/instance/4000000000")),
        (404, "not_found".into())
    );
    assert_eq!(
        code(&format!("{base}/object/instance/x")),
        (400, "bad_request".into())
    );
    assert_eq!(code(&format!("{base}/nothing")), (404, "not_found".into()));
    assert_eq!(code("/v1/00/search?q=u"), (404, "not_found".into()));
    assert_eq!(code("/other"), (404, "not_found".into()));
    // A request target over the limit.
    let long = format!("{base}/search?q={}", "a".repeat(9000));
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
    assert_eq!(send("PUT", &format!("{base}/search?q=u"), "").0, 405);
    assert_eq!(send("DELETE", "/v1/command", "").0, 405);
    assert_eq!(send("POST", &format!("{base}/search?q=u"), "").0, 404);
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
    assert_eq!(get(&server, &format!("{base}/search?q=u")).status, 200);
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
    let r = conn.get(&format!("/v1/{cid}/search?q=u")).unwrap();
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
