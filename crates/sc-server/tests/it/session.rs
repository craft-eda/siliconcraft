use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use sc_app::codes::{SERVE_BUSY, SERVE_RUN_DIR, SERVE_SESSION_FILE};
use sc_server::discovery::{Discovery, discover};

use sc_tiles::http::{Conn, Target};

use crate::fixture::{options, run_dir, start, write_checkpoint, write_wired_checkpoint};

fn mode(p: &std::path::Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().mode() & 0o777
}

#[test]
fn socket_and_discovery_are_0600_and_owner_checked() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let mut server = start(&options(&ck, &run));

    for name in ["session.sock", "session.json", "session.lock"] {
        assert_eq!(mode(&run.join(name)), 0o600, "{name}");
        assert_eq!(
            std::fs::symlink_metadata(run.join(name)).unwrap().uid(),
            rustix::process::geteuid().as_raw(),
            "{name}"
        );
    }
    let record: Discovery =
        serde_json::from_slice(&std::fs::read(run.join("session.json")).unwrap()).unwrap();
    assert_eq!(record.content_id, server.cid);
    assert_eq!(record.schema, 1);
    assert_eq!(record.socket, "session.sock");
    assert_eq!(record.pid, std::process::id());
    // The sidecar is private too.
    let sidecar = std::fs::read_dir(run.join("tiles"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(mode(&sidecar), 0o600);
    assert_eq!(mode(&run.join("tiles")), 0o700);

    // A reader finds the live server and checks its id.
    assert_eq!(discover(&run).unwrap(), record);

    // A second server on the same directory is refused, and the first is not disturbed.
    let e = sc_server::prepare(&options(&ck, &run)).err().expect("busy");
    assert_eq!(e.code().as_str(), SERVE_BUSY.as_str(), "{}", e.message);
    assert_eq!(discover(&run).unwrap(), record);

    // A record with a wider mode is not trusted.
    std::fs::set_permissions(
        run.join("session.json"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let e = discover(&run).unwrap_err();
    assert_eq!(e.code().as_str(), SERVE_SESSION_FILE.as_str());
    assert_eq!(e.message, "session file mode must be 0600");
    std::fs::set_permissions(
        run.join("session.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    // A record of a content id that the server does not have is stale.
    let mut other = record.clone();
    other.content_id = "00".repeat(32);
    std::fs::write(
        run.join("session.json"),
        serde_json::to_vec(&other).unwrap(),
    )
    .unwrap();
    let e = discover(&run).unwrap_err();
    assert_eq!(e.code().as_str(), SERVE_SESSION_FILE.as_str());
    assert!(e.message.contains("content id"), "{}", e.message);
    // An unknown field is refused.
    std::fs::write(
        run.join("session.json"),
        br#"{"schema":1,"socket":"session.sock","content_id":"","pid":1,"x":1}"#,
    )
    .unwrap();
    assert_eq!(
        discover(&run).unwrap_err().code().as_str(),
        SERVE_SESSION_FILE.as_str()
    );
    std::fs::write(
        run.join("session.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    assert_eq!(discover(&run).unwrap(), record);

    // Stopping removes the socket and the record, and the lock stays only as a file.
    server.stop();
    assert!(!run.join("session.sock").exists());
    assert!(!run.join("session.json").exists());
    let e = discover(&run).unwrap_err();
    assert_eq!(e.code().as_str(), SERVE_SESSION_FILE.as_str());
    assert_eq!(e.message, "there is no session.json: no server runs here");
}

#[test]
fn a_run_directory_is_trusted_only_when_private() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    // A directory that others can write.
    let open = run_dir(dir.path(), "open");
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let e = sc_server::prepare(&options(&ck, &open))
        .err()
        .expect("refused");
    assert_eq!(e.code().as_str(), SERVE_RUN_DIR.as_str());
    assert_eq!(e.message, "the run directory is writable by another user");
    // A symbolic link to a good directory.
    let real = run_dir(dir.path(), "real");
    let link = dir.path().join("link");
    symlink(&real, &link).unwrap();
    let e = sc_server::prepare(&options(&ck, &link))
        .err()
        .expect("refused");
    assert_eq!(e.code().as_str(), SERVE_RUN_DIR.as_str());
    assert_eq!(e.message, "the run directory is a symbolic link");
    assert_eq!(
        discover(&link).unwrap_err().code().as_str(),
        SERVE_RUN_DIR.as_str()
    );
    // A lock file that is a symbolic link.
    let bad = run_dir(dir.path(), "bad");
    symlink(dir.path().join("elsewhere"), bad.join("session.lock")).unwrap();
    let e = sc_server::prepare(&options(&ck, &bad))
        .err()
        .expect("refused");
    assert_eq!(e.code().as_str(), SERVE_SESSION_FILE.as_str());
    assert_eq!(e.message, "session.lock is a symbolic link");
    // A stale socket file of the wrong mode is refused, not replaced.
    let stale = run_dir(dir.path(), "stale");
    let _old = std::os::unix::net::UnixListener::bind(stale.join("session.sock")).unwrap();
    std::fs::set_permissions(
        stale.join("session.sock"),
        std::fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    let e = sc_server::prepare(&options(&ck, &stale))
        .err()
        .expect("refused");
    assert_eq!(e.code().as_str(), SERVE_SESSION_FILE.as_str());
    assert_eq!(e.message, "session file mode must be 0600");
}

#[test]
fn the_pyramid_is_reused_and_a_damaged_sidecar_is_built_again() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let mut first = start(&options(&ck, &run));
    assert!(!first.reused);
    let cid = first.cid.clone();
    first.stop();
    // The same checkpoint: the sidecar is reused and the id is the same.
    let mut again = start(&options(&ck, &run));
    assert!(again.reused);
    assert_eq!(again.cid, cid);
    again.stop();
    // A damaged sidecar is replaced, with a note.
    let sidecar = std::fs::read_dir(run.join("tiles"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&sidecar, b"not an archive").unwrap();
    let ready = sc_server::prepare(&options(&ck, &run)).unwrap();
    assert!(!ready.reused);
    assert!(
        ready
            .notes
            .iter()
            .any(|n| n.code().as_str() == sc_app::codes::SERVE_PYRAMID_REBUILT.as_str()),
        "{:?}",
        ready.notes
    );
    assert_eq!(ready.state.content_id(), cid);
}

#[test]
fn tiles_on_request_are_the_tiles_of_the_pyramid_and_leave_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_wired_checkpoint(dir.path());
    let whole = start(&options(&ck, &run_dir(dir.path(), "whole")));
    let run = run_dir(dir.path(), "lazy");
    let mut opts = options(&ck, &run);
    opts.on_demand = true;
    let lazy = start(&opts);
    assert!(!run.join("tiles").exists());
    // The two are not mixed up in a cache: a dense layer may be stored another way.
    assert_ne!(lazy.cid, whole.cid);

    let connect =
        |s: &crate::fixture::Running| Conn::connect(&Target::Unix(s.sock.clone())).unwrap();
    let (mut a, mut b) = (connect(&whole), connect(&lazy));
    let meta = |c: &mut Conn| -> serde_json::Value {
        let mut m: serde_json::Value =
            serde_json::from_slice(&c.get("/v1/meta").unwrap().body).unwrap();
        m.as_object_mut().unwrap().remove("content_id").unwrap();
        m
    };
    let (mut m, mut n) = (meta(&mut a), meta(&mut b));
    // What the tiles weigh is not known before they are built.
    for (key, unknown) in [
        ("group_bytes", serde_json::json!([])),
        ("tiles", serde_json::json!(0)),
    ] {
        assert_eq!(n.as_object_mut().unwrap().remove(key).unwrap(), unknown);
        assert_ne!(m.as_object_mut().unwrap().remove(key).unwrap(), unknown);
    }
    assert_eq!(m, n);

    let groups: Vec<&str> = m["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g.as_str().unwrap())
        .collect();
    let list = groups.join(",");
    let mut paths = vec![
        "0/0/0?g=nope".to_string(),
        "0/0/0".into(),
        "0/0/zz?g=p".into(),
    ];
    // Outside the grid, and a level that no grid has.
    paths.extend(["p/0/1/0".into(), "p/200/0/0".into(), "nope/0/0/0".into()]);
    for z in 0..=2 {
        for (x, y) in (0..1 << z).flat_map(|x| (0..1 << z).map(move |y| (x, y))) {
            paths.push(format!("{z}/{x}/{y}?g={list}"));
            paths.extend(groups.iter().map(|g| format!("{g}/{z}/{x}/{y}")));
        }
    }
    let mut full = 0;
    for p in &paths {
        let want = a.get(&format!("/v1/t/{}/{p}", whole.cid)).unwrap();
        let got = b.get(&format!("/v1/t/{}/{p}", lazy.cid)).unwrap();
        assert_eq!((got.status, &got.body), (want.status, &want.body), "{p}");
        full += u32::from(got.status == 200);
    }
    assert!(full > 20, "{full}");
}
