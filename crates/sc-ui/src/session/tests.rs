#![allow(
    clippy::cast_precision_loss,
    reason = "test arithmetic on small values"
)]

use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicBool;

use sc_server::testing::{Running, options, run_dir, start, write_checkpoint};
use sc_tiles::TileId;
use sc_tiles::http::Target;

use super::*;
use crate::tiles::{Camera, Core, HttpSource, TileSource};

fn no_repaint() -> Repaint {
    Arc::new(|| {})
}

/// A fake `ssh`: it appends its pid and arguments to `log`. As a forward (`-N`) it links the
/// local socket of `-L local:remote` to the remote one, as the real forward would connect them;
/// as a remote start it prints the JSON line of `siliconcraft serve` for `socket`; then it waits.
/// With `fail_forward` the forward exits at once.
fn fake_ssh(dir: &Path, log: &Path, socket: &Path, fail_forward: bool) -> PathBuf {
    let script = dir.join("ssh");
    let body = format!(
        r#"#!/bin/sh
echo "$$ $*" >> '{log}'
fwd=0
local=''
remote=''
while [ $# -gt 0 ]; do
  case "$1" in
    -N) fwd=1 ;;
    -L) shift; local="${{1%%:*}}"; remote="${{1#*:}}" ;;
  esac
  shift
done
if [ "$fwd" = 1 ]; then
  [ '{fail}' = 1 ] && exit 255
  ln -s "$remote" "$local"
else
  echo '{{"socket":"{socket}"}}'
fi
exec sleep 600
"#,
        log = log.display(),
        socket = socket.display(),
        fail = u8::from(fail_forward),
    );
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

fn alive(pid: u32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn wait_dead(pids: &[u32]) -> bool {
    for _ in 0..200 {
        if pids.iter().all(|p| !alive(*p)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn logged(log: &Path) -> Vec<(u32, String)> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| {
            let (pid, rest) = l.split_once(' ').unwrap();
            (pid.parse().unwrap(), rest.to_owned())
        })
        .collect()
}

fn server() -> (tempfile::TempDir, Running, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let running = start(&options(&ck, &run));
    (dir, running, run)
}

#[test]
fn remote_open_spawns_forward_and_cleans_up() {
    let (dir, running, run) = server();
    let log = dir.path().join("ssh.log");
    let ssh = fake_ssh(dir.path(), &log, &running.sock, false);
    let cancel = AtomicBool::new(false);
    let spec = RemoteSpec {
        ssh: ssh.display().to_string(),
        host: "nas".into(),
        run_dir: run.display().to_string(),
        start: None,
    };
    let session = Session::open_remote(&spec, no_repaint(), &cancel).unwrap();
    // One process, the forward, with the arguments of `ssh -N -L local:remote host`.
    let lines = logged(&log);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let argv = &lines[0].1;
    assert!(
        argv.starts_with("-N -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 -L "),
        "{argv}"
    );
    assert!(
        argv.ends_with(&format!(
            "session.sock:{}/session.sock -- nas",
            run.display()
        )),
        "{argv}"
    );
    // The forward runs under the supervisor that ends it with the viewer: the process the session
    // owns is the supervisor, and the logged `ssh` is its child.
    let owned = session.pids();
    assert_eq!(owned.len(), 1);
    let parent = Command::new("ps")
        .args(["-o", "ppid=", "-p", &lines[0].0.to_string()])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&parent.stdout).trim(),
        owned[0].to_string()
    );
    assert!(alive(lines[0].0));
    // The session talks to the server through it.
    let shared = session.shared();
    assert_eq!(shared.status.as_ref().unwrap().content_id, running.cid);
    assert_eq!(shared.link, Link::Up);
    assert_eq!(shared.meta.as_ref().unwrap().cid, running.cid);
    // Closing stops the forward.
    drop(session);
    assert!(wait_dead(&[lines[0].0]), "the forward is still running");
}

#[test]
fn remote_open_can_start_the_server_and_stops_both_processes() {
    let (dir, running, run) = server();
    let log = dir.path().join("ssh.log");
    let ssh = fake_ssh(dir.path(), &log, &running.sock, false);
    let cancel = AtomicBool::new(false);
    let spec = RemoteSpec {
        ssh: ssh.display().to_string(),
        host: "nas".into(),
        run_dir: run.display().to_string(),
        start: Some(RemoteStart {
            sc: "/opt/sc/bin/siliconcraft".into(),
            checkpoint: "/data/it's here.sckpt".into(),
            live_work: Some("/data/work 1".into()),
            on_demand: false,
        }),
    };
    let session = Session::open_remote(&spec, no_repaint(), &cancel).unwrap();
    let lines = logged(&log);
    assert_eq!(lines.len(), 2, "{lines:?}");
    // The start: `--`, host, then one command line with every part quoted for the remote shell.
    let start = &lines[0].1;
    assert!(
        start.starts_with(
            "-- nas '/opt/sc/bin/siliconcraft' serve '/data/it'\\''s here.sckpt' --run '"
        ),
        "{start}"
    );
    assert!(
        start.ends_with("--live --work '/data/work 1' --exit-on-stdin-close"),
        "{start}"
    );
    assert!(lines[1].1.starts_with("-N "), "{}", lines[1].1);
    let pids = session.pids();
    assert_eq!(pids.len(), 2);
    assert!(pids.iter().all(|p| alive(*p)));
    drop(session);
    assert!(
        wait_dead(&pids),
        "a process of the session is still running"
    );
}

#[test]
fn remote_open_terminates_ssh_options_before_a_dash_host() {
    let (dir, running, run) = server();
    let log = dir.path().join("ssh.log");
    let ssh = fake_ssh(dir.path(), &log, &running.sock, false);
    let cancel = AtomicBool::new(false);
    let spec = RemoteSpec {
        ssh: ssh.display().to_string(),
        host: "-oProxyCommand=bad".into(),
        run_dir: run.display().to_string(),
        start: Some(RemoteStart {
            sc: "/opt/sc/bin/siliconcraft".into(),
            checkpoint: "/data/a.sckpt".into(),
            live_work: None,
            on_demand: true,
        }),
    };
    let session = Session::open_remote(&spec, no_repaint(), &cancel).unwrap();
    let lines = logged(&log);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].1.starts_with("-- -oProxyCommand=bad "),
        "{}",
        lines[0].1
    );
    assert!(
        lines[0].1.ends_with(" --on-demand --exit-on-stdin-close"),
        "{}",
        lines[0].1
    );
    assert!(
        lines[1].1.ends_with(&format!(
            "session.sock:{}/session.sock -- -oProxyCommand=bad",
            run.display()
        )),
        "{}",
        lines[1].1
    );
    let pids = session.pids();
    drop(session);
    assert!(
        wait_dead(&pids),
        "a process of the session is still running"
    );
}

#[test]
fn a_failed_forward_leaves_nothing_running() {
    let (dir, running, run) = server();
    let log = dir.path().join("ssh.log");
    let ssh = fake_ssh(dir.path(), &log, &running.sock, true);
    let cancel = AtomicBool::new(false);
    // The forward fails at once, after the remote start worked.
    let spec = RemoteSpec {
        ssh: ssh.display().to_string(),
        host: "nas".into(),
        run_dir: run.display().to_string(),
        start: Some(RemoteStart {
            sc: "siliconcraft".into(),
            checkpoint: "c.sckpt".into(),
            live_work: None,
            on_demand: false,
        }),
    };
    let err = Session::open_remote(&spec, no_repaint(), &cancel)
        .err()
        .expect("an error");
    assert!(err.contains("the ssh forward ended"), "{err}");
    let pids: Vec<u32> = logged(&log).iter().map(|l| l.0).collect();
    assert_eq!(pids.len(), 2);
    assert!(wait_dead(&pids), "the started server is still running");
    // A program that does not exist is an error, too (the supervisor shell reports 127).
    let spec = RemoteSpec {
        ssh: "/nonexistent/ssh".into(),
        host: "h".into(),
        run_dir: "/r".into(),
        start: None,
    };
    let err = Session::open_remote(&spec, no_repaint(), &cancel)
        .err()
        .expect("an error");
    assert!(err.contains("exit status: 127"), "{err}");
}

#[test]
fn a_cancelled_open_leaves_nothing_running() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ssh.log");
    // A start that never prints its line.
    let script = dir.path().join("ssh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$$ $*\" >> '{}'\nexec sleep 600\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let spec = RemoteSpec {
        ssh: script.display().to_string(),
        host: "h".into(),
        run_dir: "/r".into(),
        start: Some(RemoteStart {
            sc: "siliconcraft".into(),
            checkpoint: "c".into(),
            live_work: None,
            on_demand: false,
        }),
    };
    let c2 = Arc::clone(&cancel);
    let t = std::thread::Builder::new()
        .spawn(move || Session::open_remote(&spec, no_repaint(), &c2).err())
        .unwrap();
    for _ in 0..100 {
        if !logged(&log).is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    cancel.store(true, Ordering::SeqCst);
    assert_eq!(t.join().unwrap().as_deref(), Some("cancelled"));
    let pids: Vec<u32> = logged(&log).iter().map(|l| l.0).collect();
    assert_eq!(pids.len(), 1);
    assert!(wait_dead(&pids));
}

#[test]
fn a_local_open_that_fails_reports_what_the_server_said() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("siliconcraft");
    std::fs::write(
        &script,
        "#!/bin/sh\necho \"APP1401 the run directory is wrong: $*\" >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    for on_demand in [false, true] {
        let spec = LocalSpec {
            sc: script.clone(),
            checkpoint: "x.sckpt".into(),
            live: false,
            on_demand,
        };
        let err = Session::open_local(&spec, no_repaint(), &AtomicBool::new(false))
            .err()
            .expect("an error");
        assert!(err.contains("ended before it was ready"), "{err}");
        assert!(err.contains("APP1401 the run directory is wrong"), "{err}");
        assert_eq!(err.contains(" --on-demand"), on_demand, "{err}");
    }
}

fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..400 {
        if let Some(v) = f() {
            return v;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out");
}

/// Every "zoom to" jumps with reduced motion and moves over the camera duration without it.
#[test]
fn zoom_to_jumps_with_reduced_motion_and_tweens_without() {
    use crate::kit::motion::{CAMERA_SECS, set_reduced};
    let (_dir, running, _run) = server();
    let session = Session::open_socket(&running.sock, no_repaint()).unwrap();
    let mut conn = crate::model::Connected::new(session, no_repaint());
    let ctx = egui::Context::default();
    let frame = |time: f64, f: &mut dyn FnMut()| {
        let out = ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                ..Default::default()
            },
            |_| f(),
        );
        out.drop_without_applying_deltas();
    };
    let start = Camera {
        center: [10.0, 20.0],
        scale: 0.1,
    };
    let target = Camera {
        center: [1234.0, 567.0],
        scale: 0.4,
    };
    let near = |a: Camera, b: Camera| {
        (a.center[0] - b.center[0]).abs() < 1e-9
            && (a.center[1] - b.center[1]).abs() < 1e-9
            && (a.scale - b.scale).abs() < 1e-12
    };

    // Reduced motion: the camera is at the target at once and no move is on its way.
    set_reduced(&ctx, true);
    conn.cam = start;
    frame(10.0, &mut || conn.zoom_to(&ctx, target));
    assert!(near(conn.cam, target), "{:?}", conn.cam);
    assert!(conn.tween.is_none());

    // Without: a move starts, is between the two halfway and ends at the target after the
    // camera duration.
    set_reduced(&ctx, false);
    conn.cam = start;
    frame(20.0, &mut || conn.zoom_to(&ctx, target));
    assert!(conn.tween.is_some());
    assert!(near(conn.cam, start), "the camera has not moved yet");
    frame(20.0 + f64::from(CAMERA_SECS) / 2.0, &mut || {
        conn.step_camera(&ctx);
    });
    assert!(
        !near(conn.cam, start) && !near(conn.cam, target),
        "{:?}",
        conn.cam
    );
    assert!(conn.tween.is_some());
    frame(20.0 + f64::from(CAMERA_SECS) + 0.01, &mut || {
        conn.step_camera(&ctx);
    });
    assert!(near(conn.cam, target), "{:?}", conn.cam);
    assert!(conn.tween.is_none());
}

#[test]
fn reconnect_after_server_kill_keeps_tiles() {
    let dir = tempfile::tempdir().unwrap();
    let ck = write_checkpoint(dir.path());
    let run = run_dir(dir.path(), "run");
    let mut running = start(&options(&ck, &run));
    let cid = running.cid.clone();
    let session = Session::open_socket(&running.sock, no_repaint()).unwrap();
    let meta = session.shared().meta.clone().unwrap();
    let source: Arc<dyn TileSource> = Arc::new(HttpSource::new(Target::Unix(running.sock.clone())));
    let mut core = Core::new(source, meta.clone(), 2, 1 << 24, no_repaint());
    let w = meta.world;
    let side = w.side() as f64;
    let cam = Camera {
        center: [
            f64::from(w.origin[0]) + side / 2.0,
            f64::from(w.origin[1]) + side / 2.0,
        ],
        scale: w.px_per_dbu(0),
    };
    let view = [512.0, 512.0];
    let root = TileId { z: 0, x: 0, y: 0 };
    wait_for(|| {
        core.poll(0.0);
        core.plan(&cam, view, 1.0, 0.0).sharp.then_some(())
    });
    assert!(core.loaded(sc_tiles::PLACEMENT, root).is_some());

    // The server dies: the link goes down, the tiles stay and are drawn.
    running.stop();
    let down = wait_for(|| match session.shared().link {
        Link::Down(why) => Some(why),
        Link::Up => None,
    });
    assert_ne!(down, "");
    core.poll(1.0);
    let plan = core.plan(&cam, view, 1.0, 1.0);
    assert!(
        plan.no_hole && !plan.draws.is_empty(),
        "the cached tiles are still drawn"
    );
    assert!(core.loaded(sc_tiles::PLACEMENT, root).is_some());
    // Requests go nowhere but do not break anything.
    let id = session.request(Req::Properties {
        cid: cid.clone(),
        kind: "instance".into(),
        id: 0,
    });
    let (ticket, resp) = wait_for(|| session.replies().into_iter().next());
    assert_eq!(ticket, id);
    assert!(
        matches!(resp, Resp::Failed(ref e) if e.contains("disconnected")),
        "{resp:?}"
    );

    // The server comes back (same checkpoint, same run directory): the link is up again, with
    // the same content id, and nothing was switched.
    let again = start(&options(&ck, &run));
    assert_eq!(again.cid, cid);
    wait_for(|| (session.shared().link == Link::Up).then_some(()));
    let shared = session.shared();
    assert_eq!(shared.status.unwrap().content_id, cid);
    core.poll(2.0);
    let plan = core.plan(&cam, view, 1.0, 2.0);
    assert!(plan.sharp);
    assert_eq!(core.active_cid(), cid);
    assert_eq!(core.switches, 0);
    // And requests work again.
    session.request(Req::Properties {
        cid,
        kind: "instance".into(),
        id: 0,
    });
    let (_, resp) = wait_for(|| session.replies().into_iter().next());
    assert!(
        matches!(resp, Resp::Properties(ref p) if p.name == "u0"),
        "{resp:?}"
    );
    drop(again);
}

#[test]
fn net_highlight_overlay_from_net_endpoint() {
    let (_dir, running, _run) = server();
    let session = Session::open_socket(&running.sock, no_repaint()).unwrap();
    session.request(Req::Net {
        cid: running.cid.clone(),
        id: 0,
    });
    let (_, resp) = wait_for(|| session.replies().into_iter().next());
    let Resp::Net { id, endpoints } = resp else {
        panic!("{resp:?}")
    };
    assert_eq!(id, 0);
    let h = crate::highlight::from_endpoints(id, &endpoints);
    // Net 0 has the pins u0.a and u1.a: the boxes of the two instances, nothing else.
    assert_eq!(h.rects, vec![[100, 200, 200, 400], [500, 200, 600, 400]]);
    assert_eq!(h.ends, vec!["u0/a".to_owned(), "u1/a".to_owned()]);
    // A net that does not exist is an error, not an empty overlay.
    session.request(Req::Net {
        cid: running.cid.clone(),
        id: 99,
    });
    let (_, resp) = wait_for(|| session.replies().into_iter().next());
    assert!(
        matches!(resp, Resp::Failed(ref e) if e.contains("404")),
        "{resp:?}"
    );
}

/// A fake `siliconcraft` that notes its pid and then neither prints nor exits.
fn silent_sc(dir: &Path, pidfile: &Path) -> PathBuf {
    let script = dir.join("sc-silent");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec sleep 600\n",
            pidfile.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[test]
fn dropping_the_model_during_an_open_stops_the_server() {
    use crate::model::{Model, OpenSpec};
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let sc = silent_sc(dir.path(), &pidfile);
    let mut model = Model::default();
    model.open(
        OpenSpec::Local(LocalSpec {
            sc,
            checkpoint: dir.path().join("none.sckpt"),
            live: false,
            on_demand: false,
        }),
        no_repaint(),
    );
    let pid: u32 = wait_for(|| {
        std::fs::read_to_string(&pidfile)
            .ok()
            .and_then(|t| t.trim().parse().ok())
    });
    assert!(alive(pid));
    // The window closes while the server is still starting.
    drop(model);
    assert!(
        wait_dead(&[pid]),
        "the server started by the open outlived the model"
    );
}

#[test]
fn the_reaper_drops_off_the_calling_thread() {
    use crate::model::Reaper;
    struct Slow(Arc<AtomicBool>);
    impl Drop for Slow {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_millis(400));
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let done = Arc::new(AtomicBool::new(false));
    let mut reaper = Reaper::default();
    let t = Clock::now();
    reaper.reap(Slow(Arc::clone(&done)));
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "reap waited for the drop"
    );
    assert_eq!(reaper.running(), 1);
    assert!(!done.load(Ordering::SeqCst));
    // Dropping the reaper waits for the work that is left.
    drop(reaper);
    assert!(done.load(Ordering::SeqCst));
}

#[test]
fn the_timing_client_reads_the_state_routes_of_a_real_server() {
    use crate::timing::{Ask, Reply, serve};
    let (_dir, running, _run) = server();
    let api = Api::unix(&running.sock);
    let cid = running.cid.clone();
    // A timer that nobody asked for is not run, and the state route does not start it.
    let first = serve(&api, Ask::State { cid: cid.clone() });
    let Reply::State(s) = first.reply else {
        panic!("{:?}", first.reply);
    };
    assert_eq!(s.state, "not_run");
    // The checkpoint has no library set or no constraints: the first summary starts the build
    // and the answer is a 202 or a 409 with the state in the body, never a failure of the call.
    let mut last = None;
    for _ in 0..200 {
        let a = serve(&api, Ask::Summary { cid: cid.clone() });
        match a.reply {
            Reply::Pending(s) if s.state == "running" => {
                std::thread::sleep(Duration::from_millis(50));
            }
            other => {
                last = Some(other);
                break;
            }
        }
    }
    let Some(Reply::Pending(s)) = last else {
        panic!("the build did not end: {last:?}");
    };
    assert!(s.state == "unavailable" || s.state == "failed", "{s:?}");
    assert!(s.code.as_deref().is_some_and(|c| !c.is_empty()), "{s:?}");
    assert!(!s.line.clone().unwrap_or_default().is_empty(), "{s:?}");
    // The state route says the same and the chip shows the code.
    let Reply::State(again) = serve(&api, Ask::State { cid: cid.clone() }).reply else {
        panic!("state");
    };
    assert_eq!(again.code, s.code);
    assert_eq!(again.analysis(0.0).chip().text, s.code.unwrap());
    // Another content id is 404.
    let other = serve(
        &api,
        Ask::State {
            cid: "00000000".repeat(8),
        },
    );
    assert_eq!(other.reply, Reply::Missing);
}

#[test]
fn an_unknown_content_id_is_not_cached_as_an_empty_tile() {
    use crate::tiles::{CachedSource, DiskCache};
    let (dir, running, _run) = server();
    let api = Api::unix(&running.sock);
    let meta = api.meta().unwrap();
    let source = HttpSource::new(Target::Unix(running.sock.clone()));
    let cache = tempfile::tempdir().unwrap();
    let cached = CachedSource::new(source, DiskCache::new(cache.path().to_owned()));
    // An empty tile of the served pyramid is stored as empty.
    let zmax = u32::from(meta.world.zmax);
    let side = 1u32 << zmax;
    let empty = (0..side)
        .map(|k| TileId {
            z: meta.world.zmax,
            x: k,
            y: side - 1 - k,
        })
        .find(|t| matches!(cached.get(&meta.cid, sc_tiles::PLACEMENT, *t), Ok(None)))
        .expect("an empty tile at the finest level");
    let stored = cache
        .path()
        .join(&meta.cid)
        .join(format!("p_{}_{}_{}", empty.z, empty.x, empty.y));
    assert!(stored.is_file() && std::fs::metadata(&stored).unwrap().len() == 0);
    // An id the server does not serve is an error and leaves nothing on disk.
    let other = "0".repeat(64);
    let e = cached.get(&other, sc_tiles::PLACEMENT, empty).unwrap_err();
    assert!(e.contains("unknown content id"), "{e}");
    assert!(!cache.path().join(&other).exists());
    drop(dir);
}

fn status_of(instance: &str, epoch: u64, cid: &str) -> Status {
    serde_json::from_value(serde_json::json!({
        "mode": "live", "instance": instance, "epoch": epoch, "content_id": cid,
    }))
    .unwrap()
}

#[test]
fn a_restarted_server_with_epoch_zero_replaces_the_status_it_replaces() {
    let cid = "ab".repeat(32);
    let shared = Mutex::new(Shared {
        link: Link::Up,
        status: Some(status_of("old", 7, &cid)),
        meta: Some(sc_tiles::route::ClientMeta {
            dbu_per_micron: None,
            groups: vec![sc_tiles::PLACEMENT],
            tech: Vec::new(),
            tech_cut: Vec::new(),
            tech_dir: Vec::new(),
            tech_routing: Vec::new(),
            tech_kinds: Vec::new(),
            sizes: Vec::new(),
            counts: Vec::new(),
            group_bytes: Vec::new(),
            notes: Vec::new(),
            cid: cid.clone(),
            world: sc_tiles::World {
                origin: [0, 0],
                log2_side: 10,
                zmax: 2,
            },
            die: None,
        }),
        history: History::default(),
        observations: Vec::new(),
        version: 1,
    });
    let api = Api::unix(Path::new("/nonexistent/sc-ui-test.sock"));
    let repaint: Repaint = Arc::new(|| {});
    // The same server, an older epoch: ignored.
    apply_status(&shared, &api, &status_of("old", 3, &cid), &repaint);
    assert_eq!(lock(&shared).status.as_ref().unwrap().epoch, 7);
    // Another server process: whatever its epoch, it is the state now.
    apply_status(&shared, &api, &status_of("new", 0, &cid), &repaint);
    let s = lock(&shared);
    let st = s.status.as_ref().unwrap();
    assert_eq!((st.instance.as_str(), st.epoch), ("new", 0));
}

/// A fake `ssh` whose remote command prints the ready line, then reads its input to the end and
/// writes `marker`; a signal ends it without the marker.
fn fake_ssh_reading_input(dir: &Path, socket: &Path, marker: &Path) -> PathBuf {
    let script = dir.join("ssh-eof");
    let body = format!(
        r#"#!/bin/sh
fwd=0
local=''
remote=''
while [ $# -gt 0 ]; do
  case "$1" in
    -N) fwd=1 ;;
    -L) shift; local="${{1%%:*}}"; remote="${{1#*:}}" ;;
  esac
  shift
done
if [ "$fwd" = 1 ]; then
  ln -s "$remote" "$local"
  exec sleep 600
fi
echo '{{"socket":"{socket}"}}'
cat > /dev/null
echo eof > '{marker}'
"#,
        socket = socket.display(),
        marker = marker.display()
    );
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[test]
fn closing_the_session_ends_the_input_of_a_remote_server_before_any_signal() {
    let (dir, running, run) = server();
    let marker = dir.path().join("eof");
    let ssh = fake_ssh_reading_input(dir.path(), &running.sock, &marker);
    let cancel = AtomicBool::new(false);
    let spec = RemoteSpec {
        ssh: ssh.display().to_string(),
        host: "nas".into(),
        run_dir: run.display().to_string(),
        start: Some(RemoteStart {
            sc: "siliconcraft".into(),
            checkpoint: "/data/c.sckpt".into(),
            live_work: None,
            on_demand: false,
        }),
    };
    let session = Session::open_remote(&spec, no_repaint(), &cancel).unwrap();
    assert!(!marker.exists());
    let pids = session.pids();
    drop(session);
    assert!(
        marker.exists(),
        "the remote command never saw the end of its input"
    );
    assert!(wait_dead(&pids));
}

/// The program under the supervisor of the forward of an ssh session: its process id (a child of
/// the supervisor).
fn program_of(supervisor: u32) -> u32 {
    for _ in 0..100 {
        let out = Command::new("pgrep")
            .arg("-P")
            .arg(supervisor.to_string())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        if let Some(pid) = text
            .lines()
            .filter_map(|l| l.trim().parse::<u32>().ok())
            .find(|&p| {
                // The supervisor also has the subshell that reads the pipe; the program is `sleep`.
                Command::new("ps")
                    .args(["-o", "comm=", "-p", &p.to_string()])
                    .output()
                    .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("sleep"))
            })
        {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("no program under the supervisor");
}

/// A forward ends with the viewer: when the viewer lets go of the pipe, however it ends, the
/// supervisor kills the program; dropping the owner does the same; a program that ends by itself
/// ends the supervisor with its status.
#[test]
fn a_supervised_forward_dies_with_the_viewer() {
    // The viewer ends: only its end of the pipe goes away (as when it is killed).
    let (mut sup, input) = spawn_supervised("sleep", &["30".to_owned()]).unwrap();
    let pid = program_of(sup.id());
    assert!(alive(pid));
    drop(input);
    wait_for_exit(&mut sup, Duration::from_secs(5));
    assert!(sup.try_wait().unwrap().is_some(), "the supervisor ended");
    let mut gone = false;
    for _ in 0..100 {
        if !alive(pid) {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(gone, "the program was killed with the viewer");
    // The owner is dropped: the same.
    let (sup, input) = spawn_supervised("sleep", &["30".to_owned()]).unwrap();
    let pid = program_of(sup.id());
    let mut owned = Owned::default();
    owned.stdins.push((sup.id(), input));
    owned.adopt(sup);
    drop(owned);
    let mut gone = false;
    for _ in 0..100 {
        if !alive(pid) {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(gone, "dropping the owner kills the program");
    // A program that fails by itself: the supervisor ends with its status.
    let (mut sup, _input) =
        spawn_supervised("sh", &["-c".to_owned(), "exit 7".to_owned()]).unwrap();
    wait_for_exit(&mut sup, Duration::from_secs(5));
    assert_eq!(sup.try_wait().unwrap().and_then(|s| s.code()), Some(7));
}

/// A viewer that ends at once, before the program of the supervisor has run, still takes the
/// program with it, and the supervisor leaves no process of its own behind (it has no `cat` and
/// no `pkill`).
#[test]
fn a_viewer_that_ends_at_once_does_not_leave_the_program_running() {
    assert!(!SUPERVISOR.contains("cat") && !SUPERVISOR.contains("pkill"));
    let dir = tempfile::tempdir().unwrap();
    for i in 0..12 {
        let file = dir.path().join(format!("pid{i}"));
        let script = format!("echo $$ > {}; exec sleep 30", file.display());
        let (mut sup, input) = spawn_supervised("sh", &["-c".to_owned(), script]).unwrap();
        drop(input);
        wait_for_exit(&mut sup, Duration::from_secs(5));
        assert!(sup.try_wait().unwrap().is_some(), "the supervisor ended");
        // The program, if it started, is gone; if the viewer ended before it started it never ran.
        if let Ok(text) = std::fs::read_to_string(&file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            let mut gone = false;
            for _ in 0..100 {
                if !alive(pid) {
                    gone = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(gone, "the program {pid} of round {i} was left running");
        }
    }
}
