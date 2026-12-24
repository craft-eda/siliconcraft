//! A static snapshot of a design: `sc-ui --local CHECKPOINT --export-web DIR`.
//!
//! The export opens the checkpoint through the same `Session` and `Connected` the window uses and
//! works the panels the way a user opens them (the hierarchy to a depth, the timing summary and
//! its first paths), with a recording client under the session. Whatever the UI asks for is
//! therefore what is saved; no request is written a second time here. The tiles of the layout
//! groups are walked from the top level down and saved as the server sends them. The files are
//! named by `webfiles`, which the browser transport (`webnet`) reads back.
//!
//! The output is bounded (`Options`) and does not depend on the order or the speed of the
//! answers. It holds no path of this machine: the title is the one given.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use sc_tiles::TileId;

use crate::model::Connected;
use crate::session::{LocalSpec, Session};
use crate::tiles::{HttpSource, TileSource};
use crate::webfiles::{INDEX_FILE, Index, Recorder, tile_file};

/// The seconds to wait for one step of the panels.
const PATIENCE: Duration = Duration::from_secs(300);

/// The time to wait for the timer of the design, which is built for the whole design.
const TIMING_PATIENCE: Duration = Duration::from_mins(30);

/// What the export saves.
#[derive(Clone, Debug)]
pub struct Options {
    /// The folder to write.
    pub out: PathBuf,
    /// The title of the design on the page.
    pub title: String,
    /// The levels of the hierarchy that are opened.
    pub hier_depth: u32,
    /// How many of the first timing paths are opened in full.
    pub paths: usize,
}

impl Default for Options {
    /// Three levels of the hierarchy and twenty paths, into no folder yet.
    fn default() -> Self {
        Self {
            out: PathBuf::new(),
            title: String::new(),
            hier_depth: 3,
            paths: 20,
        }
    }
}

/// What was written.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// The files, the index included.
    pub files: usize,
    /// Their size in bytes.
    pub bytes: u64,
    /// The size of the largest file and its name.
    pub largest: (u64, String),
    /// The files of tiles.
    pub tiles: usize,
    /// The bytes of the files of tiles.
    pub tile_bytes: u64,
    /// The answers of the JSON routes.
    pub answers: usize,
}

/// Pumps the model until `done` holds, then until nothing is in flight for a moment.
#[allow(
    clippy::disallowed_methods,
    reason = "a wait for a server is bounded by a timeout, and no result depends on the clock"
)]
fn settle(
    c: &mut Connected,
    what: &str,
    patience: Duration,
    done: impl Fn(&mut Connected) -> bool,
) -> Result<(), String> {
    let start = Instant::now();
    let mut calm = 0;
    loop {
        c.clock = start.elapsed().as_secs_f64();
        c.hier.touch(c.clock);
        c.timing.touch(c.clock);
        c.pump();
        if done(c) && c.idle() {
            calm += 1;
            if calm >= 10 {
                return Ok(());
            }
        } else {
            calm = 0;
        }
        if start.elapsed() > patience {
            return Err(format!("timed out waiting for {what}"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The timing panel has what it will get: the summary of a timer that is ready, or the end of the
/// attempt (the server has no timer, or it failed). `settle` also waits for the requests to end.
fn timing_done(c: &mut Connected) -> bool {
    match &c.timing.state {
        Some(s) if s.state == "ready" => c.timing.summary.is_some(),
        Some(s) => !s.is_running() && s.state != "not_run",
        // The first state has not come, or the server has no timer: the wait is for idle.
        None => true,
    }
}

/// Walks the pyramid of `group` from its top tile down, keeping the tiles that have content. A
/// tile without content has none below it.
fn walk_group(
    source: &HttpSource,
    cid: &str,
    group: u16,
    zmax: u8,
    out: &Path,
    index: &mut Index,
    report: &mut Report,
) -> Result<(), String> {
    let name = sc_tiles::group_name(group);
    let mut stack = vec![TileId { z: 0, x: 0, y: 0 }];
    while let Some(id) = stack.pop() {
        let Some(bytes) = source.get(cid, group, id)? else {
            continue;
        };
        let file = out.join(tile_file(&name, id.z, id.x, id.y));
        write(&file, &bytes)?;
        index.add_tile(&name, id.z, id.x, id.y);
        report.tiles += 1;
        report.tile_bytes += bytes.len() as u64;
        if id.z < zmax {
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                stack.push(TileId {
                    z: id.z + 1,
                    x: id.x * 2 + dx,
                    y: id.y * 2 + dy,
                });
            }
        }
    }
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// The text of the paths of this machine that must not be in the files: the checkpoint, the
/// folder of the export and the home folder.
fn private_marks(checkpoint: &Path, out: &Path) -> Vec<String> {
    let mut marks = vec![checkpoint.display().to_string(), out.display().to_string()];
    if let Some(h) = std::env::var_os("HOME") {
        marks.push(h.to_string_lossy().into_owned());
    }
    marks.retain(|m| m.len() > 3);
    marks
}

/// Exports the design of `spec`.
///
/// # Errors
/// The server does not start or answer, a file cannot be written, or a file holds a path of this
/// machine.
pub fn run(spec: &LocalSpec, o: &Options) -> Result<Report, String> {
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let cancel = AtomicBool::new(false);
    let rec = Arc::new(Recorder::default());
    let session = Session::open_local_recording(spec, repaint, &cancel, Some(rec.clone()))?;
    let marks = private_marks(&spec.checkpoint, &o.out);
    export_session(session, &rec, o, &marks)
}

/// Exports the design of `session`, which records into `rec`. No file may hold any of `marks`.
///
/// # Errors
/// As [`run`].
pub fn export_session(
    session: Session,
    rec: &Recorder,
    o: &Options,
    marks: &[String],
) -> Result<Report, String> {
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let target = session
        .api()
        .target()
        .cloned()
        .ok_or("the session has no server")?;
    let source = HttpSource::new(target);
    let mut c = Connected::new(session, repaint);
    let cid = c.cid();
    let meta = c.core.meta().clone();

    drive_panels(&mut c, o)?;
    finish_answers(&c, rec, TIMING_PATIENCE)?;

    // The tiles of the layout groups.
    let mut index = Index::new(&cid, &o.title);
    let mut report = Report::default();
    for group in &meta.groups {
        walk_group(
            &source,
            &cid,
            *group,
            meta.world.zmax,
            &o.out,
            &mut index,
            &mut report,
        )?;
    }

    save_answers(rec, marks, &o.out, &mut index, &mut report)?;
    index.finish();
    let bytes = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
    write(&o.out.join(INDEX_FILE), &bytes)?;
    tally(&o.out, &mut report)?;
    Ok(report)
}

/// Works the panels as a user does, so that the recording client sees what they ask: the
/// hierarchy opened to a depth, the timing summary and its first paths.
fn drive_panels(c: &mut Connected, o: &Options) -> Result<(), String> {
    // The hierarchy, opened to a depth, as the button of the tree does.
    // A design without a hierarchy answers with a failure, which is also an end.
    settle(c, "the top of the hierarchy", PATIENCE, |_| true)?;
    c.hier.expand_to(o.hier_depth);
    settle(c, "the hierarchy", PATIENCE, |_| true)?;

    // The timing: the summary and the list of paths come when the panel is shown; the first
    // paths are opened in full, as a click on a row does.
    settle(c, "the timing", TIMING_PATIENCE, timing_done)?;
    for n in 0..o.paths.min(c.timing.rows.len()) {
        c.timing.select(n);
        settle(c, "a timing path", PATIENCE, |_| true)?;
    }
    Ok(())
}

/// Asks again every request whose answer was the state of a running job, until none is left: a
/// page over files would show the job running for ever.
///
/// # Errors
/// The server does not answer, or a job still runs after `patience`.
#[allow(
    clippy::disallowed_methods,
    reason = "a wait for a server is bounded by a timeout, and no result depends on the clock"
)]
fn finish_answers(c: &Connected, rec: &Recorder, patience: Duration) -> Result<(), String> {
    let start = Instant::now();
    loop {
        let open = rec.running();
        let Some((method, path, _)) = open.first() else {
            return Ok(());
        };
        if start.elapsed() > patience {
            return Err(format!("a job still runs behind {method} {path}"));
        }
        for (method, path, body) in &open {
            c.session
                .api()
                .call_raw(method, path, body.as_ref())
                .map_err(|e| e.to_string())?;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Writes the answers that the recorder holds and notes them in the index.
fn save_answers(
    rec: &Recorder,
    marks: &[String],
    out: &Path,
    index: &mut Index,
    report: &mut Report,
) -> Result<(), String> {
    for (name, status, body) in rec.files()? {
        let text = String::from_utf8_lossy(&body);
        if let Some(m) = marks.iter().find(|m| text.contains(m.as_str())) {
            return Err(format!("{name} holds a path of this machine ({m})"));
        }
        write(&out.join(&name), &body)?;
        index.answers.insert(name, status);
        report.answers += 1;
    }
    Ok(())
}

/// Counts the files below `dir`.
fn tally(dir: &Path, report: &mut Report) -> Result<(), String> {
    report.files = 0;
    report.bytes = 0;
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))? {
            let e = e.map_err(|e| e.to_string())?;
            let len = e.metadata().map_err(|e| e.to_string())?.len();
            if e.path().is_dir() {
                stack.push(e.path());
                continue;
            }
            report.files += 1;
            report.bytes += len;
            if len > report.largest.0 {
                report.largest = (
                    len,
                    e.path()
                        .strip_prefix(dir)
                        .map_or_else(|_| String::new(), |p| p.display().to_string()),
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use sc_server::testing;

    use super::*;
    use crate::session::{Req, Resp};
    use crate::webnet::Store;

    type Callback = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;
    /// The fetches asked for: the file name and where its bytes go.
    type Asked = Arc<Mutex<Vec<(String, Callback)>>>;

    /// Exports the hierarchy fixture; returns the folder of the files and the content id.
    fn exported(base: &Path) -> (PathBuf, Report, String) {
        let ckpt = testing::write_hier_checkpoint(base);
        let run = testing::run_dir(base, "run");
        let server = testing::start(&testing::options(&ckpt, &run));
        let rec = Arc::new(Recorder::default());
        let session =
            Session::open_socket_recording(&server.sock, Arc::new(|| {}), Some(Arc::clone(&rec)))
                .unwrap();
        let out = base.join("snapshot");
        let o = Options {
            out: out.clone(),
            title: "fixture".into(),
            hier_depth: 2,
            paths: 0,
        };
        let marks = private_marks(&ckpt, &out);
        let report = export_session(session, &rec, &o, &marks).unwrap();
        (out, report, server.cid.clone())
    }

    /// A store over the files of `dir`, with the fetches that are asked for kept to be answered.
    fn store_of(dir: &Path) -> (Arc<Store>, Asked) {
        let index = Index::parse(&std::fs::read(dir.join(INDEX_FILE)).unwrap()).unwrap();
        let asked: Asked = Arc::default();
        let a = Arc::clone(&asked);
        let store = Store::new(
            index,
            Box::new(move |name, done| a.lock().unwrap().push((name.to_owned(), done))),
        );
        (store, asked)
    }

    /// Answers every fetch asked for, from the files; false when there was none.
    fn deliver(dir: &Path, asked: &Mutex<Vec<(String, Callback)>>) -> bool {
        let batch: Vec<_> = std::mem::take(&mut *asked.lock().unwrap());
        let any = !batch.is_empty();
        for (name, done) in batch {
            done(std::fs::read(dir.join(&name)).map_err(|e| e.to_string()));
        }
        any
    }

    fn land_first_view(store: &Store, dir: &Path) {
        for name in ["a/meta.json", "a/status.json"] {
            store.land(name, Ok(std::fs::read(dir.join(name)).unwrap()));
            store.pin(name);
        }
    }

    #[test]
    fn a_snapshot_answers_what_the_server_answered_and_says_so_for_the_rest() {
        let base = tempfile::tempdir().unwrap();
        let (out, report, cid) = exported(base.path());
        assert!(
            report.files > 3 && report.tiles > 0 && report.answers > 2,
            "{report:?}"
        );
        let (store, asked) = store_of(&out);
        assert_eq!(store.index().cid, cid);
        land_first_view(&store, &out);
        let session = Session::open_snapshot(Arc::clone(&store), Arc::new(|| {})).unwrap();

        // The top of the hierarchy was asked by the export: the snapshot answers it, after the
        // fetch it had to wait for.
        let top = session.request(Req::Hier(crate::hier::Ask::Top { cid: cid.clone() }));
        // A request the export never made is "not served", at once.
        let prop = session.request(Req::Properties {
            cid: cid.clone(),
            kind: "instance".into(),
            id: 3,
        });
        let mut got = std::collections::HashMap::new();
        for _ in 0..50 {
            for (t, r) in session.replies() {
                got.insert(t, r);
            }
            if got.len() == 2 {
                break;
            }
            deliver(&out, &asked);
        }
        match &got[&top] {
            Resp::Hier(a) => assert!(!format!("{a:?}").contains("Down"), "{a:?}"),
            other => panic!("{other:?}"),
        }
        match &got[&prop] {
            Resp::Failed(m) => assert!(m.contains("not served in this snapshot"), "{m}"),
            other => panic!("{other:?}"),
        }
        // Nothing but the pinned first view stays in memory once the jobs are done.
        assert_eq!(store.held(), 2);
    }

    #[test]
    fn a_pick_the_snapshot_does_not_hold_says_so_and_is_not_asked_again() {
        let base = tempfile::tempdir().unwrap();
        let (out, _, _) = exported(base.path());
        let (store, asked) = store_of(&out);
        land_first_view(&store, &out);
        let session = Session::open_snapshot(store, Arc::new(|| {})).unwrap();
        let mut c = Connected::new(session, Arc::new(|| {}));
        for (kind, id) in [("net", 0), ("instance", 3)] {
            c.select(kind, id);
            assert_eq!(c.props_failed, None);
            for n in 0..60 {
                c.clock += f64::from(n);
                c.pump();
                deliver(&out, &asked);
            }
            assert_eq!(
                c.props_failed.as_deref(),
                Some("not served in this snapshot"),
                "{kind}"
            );
            assert_eq!(c.links.failure_text(), None, "{kind}");
        }
    }

    #[test]
    fn the_tiles_of_a_snapshot_come_through_the_web_source() {
        use crate::tiles::{TileSource, WebSource};
        let base = tempfile::tempdir().unwrap();
        let (out, _, cid) = exported(base.path());
        let (store, asked) = store_of(&out);
        let source = WebSource::new(Arc::clone(&store));
        let top = TileId { z: 0, x: 0, y: 0 };
        let g = sc_tiles::PLACEMENT;
        // The first read waits; the file arrives; the second read has the bytes.
        assert_eq!(
            source.get(&cid, g, top).unwrap_err(),
            crate::webnet::PENDING
        );
        let g0 = source.generation();
        assert!(deliver(&out, &asked));
        assert!(source.generation() > g0);
        let bytes = source.get(&cid, g, top).unwrap().unwrap();
        assert_eq!(bytes, std::fs::read(out.join("t/p/0/0/0")).unwrap());
        // A tile the index does not list is empty without a request.
        let far = TileId {
            z: 9,
            x: 400,
            y: 400,
        };
        assert_eq!(source.get(&cid, g, far).unwrap(), None);
        assert!(asked.lock().unwrap().is_empty());
        // Another content id is refused.
        assert!(source.get(&"0".repeat(64), g, top).is_err());
    }

    #[test]
    fn an_export_holds_no_path_of_this_machine() {
        let base = tempfile::tempdir().unwrap();
        let (out, _, _) = exported(base.path());
        let b = base.path().display().to_string();
        let mut stack = vec![out];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
                assert!(!text.contains(&b), "{} holds {b}", p.display());
            }
        }
    }
}
