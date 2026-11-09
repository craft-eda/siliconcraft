use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use sc_tiles::{Feature, Layer, Tile, TileId, World};

use super::*;

fn id(z: u8, x: u32, y: u32) -> TileId {
    TileId { z, x, y }
}

fn empty_tile(i: TileId) -> Tile {
    Tile {
        id: i,
        vectors: vec![],
        rasters: vec![],
        labels: vec![],
    }
}

fn labelled(i: TileId, text: &str) -> Tile {
    Tile {
        id: i,
        vectors: vec![],
        rasters: vec![],
        labels: vec![(1, text.to_owned())],
    }
}

fn world() -> World {
    World {
        origin: [-1000, -2000],
        log2_side: 20,
        zmax: 6,
    }
}

/// A well-formed content id for tests: `n` as two hex digits, 32 times.
fn hex(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

fn meta(cid: &str) -> ClientMeta {
    ClientMeta {
        cid: cid.into(),
        world: world(),
        die: None,
    }
}

/// A source with the tiles it is told to have, a count of the requests it got, a switch that
/// makes it fail like a server that is gone, and tiles that wait until they are released.
#[derive(Default)]
struct Script {
    tiles: Mutex<HashMap<(String, TileId), Vec<u8>>>,
    held: Mutex<HashSet<(String, TileId)>>,
    calls: AtomicUsize,
    down: AtomicBool,
}

impl Script {
    fn put(&self, cid: &str, tile: &Tile) {
        self.tiles
            .lock()
            .unwrap()
            .insert((cid.into(), tile.id), sc_tiles::encode(tile));
    }

    fn hold(&self, cid: &str, t: TileId) {
        self.held.lock().unwrap().insert((cid.into(), t));
    }

    fn release(&self, cid: &str, t: TileId) {
        self.held.lock().unwrap().remove(&(cid.into(), t));
    }
}

impl TileSource for Script {
    fn get(&self, cid: &str, t: TileId) -> Result<Option<Vec<u8>>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        for _ in 0..1000 {
            if !self.held.lock().unwrap().contains(&(cid.to_owned(), t)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if self.down.load(Ordering::SeqCst) {
            return Err("connection refused".into());
        }
        Ok(self
            .tiles
            .lock()
            .unwrap()
            .get(&(cid.to_owned(), t))
            .cloned())
    }
}

/// The GPU work of this frame, acknowledged at once like a callback that was applied.
fn acked(c: &mut Core) -> GpuWork {
    let work = c.take_gpu_work();
    work.ack.fetch_max(work.seq, Ordering::SeqCst);
    work
}

fn has_clear(w: &GpuWork) -> bool {
    w.ops.iter().any(|o| matches!(o, GpuOp::Clear))
}

fn uploaded(w: &GpuWork) -> Vec<TileId> {
    w.ops
        .iter()
        .filter_map(|o| match o {
            GpuOp::Upload(l) => Some(l.id),
            _ => None,
        })
        .collect()
}

fn core(cap: usize) -> Core {
    // No workers: requests only queue.
    Core::new(
        Arc::new(Script::default()),
        meta("c"),
        0,
        cap,
        Arc::new(|| {}),
    )
}

#[test]
fn cache_evicts_by_bytes_lru() {
    let mut c: ByteLru<u32, &str> = ByteLru::new(100);
    assert_eq!(c.insert(1, "a", 40), Vec::<u32>::new());
    assert_eq!(c.insert(2, "b", 40), Vec::<u32>::new());
    // touch 1 so 2 is the oldest
    assert_eq!(c.get(&1), Some(&"a"));
    let ev = c.insert(3, "c", 40);
    assert_eq!(ev, vec![2]);
    assert_eq!(c.used(), 80);
    assert!(c.peek(&2).is_none() && c.peek(&1).is_some() && c.peek(&3).is_some());
    // an entry larger than the cap evicts everything else but stays itself
    let ev = c.insert(4, "d", 500);
    assert_eq!(ev.len(), 2);
    assert_eq!(c.len(), 1);
    assert_eq!(c.used(), 500);
    // replacing an entry adjusts the total
    c.insert(4, "e", 10);
    assert_eq!(c.used(), 10);
}

#[test]
fn fallback_picks_nearest_cached_ancestor() {
    let slots = |loaded: &[TileId], empty: &[TileId]| {
        let (l, e) = (loaded.to_vec(), empty.to_vec());
        move |t: TileId| {
            if l.contains(&t) {
                Slot::Loaded
            } else if e.contains(&t) {
                Slot::Empty
            } else {
                Slot::Missing
            }
        }
    };
    let leaf = id(3, 5, 2);
    // own tile wins
    let s = slots(&[leaf, id(2, 2, 1), id(0, 0, 0)], &[]);
    assert_eq!(fallback(leaf, &s), Fallback::Own);
    // nearest ancestor (level 2), not the root
    let s = slots(&[id(2, 2, 1), id(0, 0, 0)], &[]);
    assert_eq!(fallback(leaf, &s), Fallback::Ancestor(id(2, 2, 1)));
    // only the root
    let s = slots(&[id(0, 0, 0)], &[]);
    assert_eq!(fallback(leaf, &s), Fallback::Ancestor(id(0, 0, 0)));
    // an empty ancestor means nothing below it
    let s = slots(&[id(0, 0, 0)], &[id(1, 1, 0)]);
    assert_eq!(fallback(leaf, &s), Fallback::Nothing);
    // nothing cached: a hole
    let s = slots(&[], &[]);
    assert_eq!(fallback(leaf, &s), Fallback::Hole);
    // a sibling branch does not count
    let s = slots(&[id(2, 3, 1)], &[]);
    assert_eq!(fallback(leaf, &s), Fallback::Hole);
}

#[test]
fn fetch_queue_drops_unsent_offscreen() {
    let mut q = FetchQueue::default();
    for (p, t) in [(5, id(4, 0, 0)), (1, id(4, 1, 0)), (3, id(4, 2, 0))] {
        assert!(q.push(p, t));
    }
    // a duplicate does not queue again but keeps the better priority
    assert!(!q.push(0, id(4, 2, 0)));
    assert_eq!(q.pop(), Some(id(4, 2, 0)));
    assert_eq!(q.in_flight(), 1);
    // in flight is not queued again
    assert!(!q.push(1, id(4, 2, 0)));
    let visible: HashSet<TileId> = [id(4, 1, 0)].into_iter().collect();
    assert_eq!(q.retain_visible(&visible), 1);
    assert_eq!(q.queued(), 1);
    assert_eq!(q.pop(), Some(id(4, 1, 0)));
    assert_eq!(q.pop(), None);
    // the in-flight request survives the drop and ends with finish
    assert_eq!(q.in_flight(), 2);
    q.finish(id(4, 2, 0));
    q.finish(id(4, 1, 0));
    assert_eq!(q.in_flight(), 0);
}

#[test]
fn instance_data_is_exact_within_2_pow_24_of_the_tile_origin() {
    let origin = [2_000_000_000i64 - (1 << 24), -2_000_000_000];
    // a rectangle 2^24 - 1 DBU from the origin on x, and a 1 x 1 pin next to it
    let x0 = (origin[0] + (1 << 24) - 8) as i32;
    let r = instance_rect(
        [
            x0,
            (origin[1] + 12_345) as i32,
            x0 + 1,
            (origin[1] + 12_346) as i32,
        ],
        origin,
    );
    assert_eq!(r, [((1u32 << 24) - 8) as f32, 12_345.0, 1.0, 1.0]);
    assert_eq!(r[0] as i64, (1 << 24) - 8);
    // the absolute coordinate would not be exact in f32
    assert_ne!(f64::from(x0 as f32), f64::from(x0) + 0.0);
    // the offset is subtracted in f64 before the cast, so a view deep in the die keeps 1 DBU
    let mut c = core(1 << 20);
    c.insert(id(0, 0, 0), Some(empty_tile(id(0, 0, 0))));
    let cam = Camera {
        center: [1_000_000.5, 700_000.25],
        scale: 4.0,
    };
    let plan = c.plan(&cam, [800.0, 600.0], 1.0, 0.0);
    let d = plan.draws[0];
    assert_eq!(f64::from(d.offset[0]), -1000.0 - 1_000_000.5);
    assert_eq!(f64::from(d.offset[1]), -2000.0 - 700_000.25);
}

#[test]
fn plan_draws_the_ancestor_clipped_and_queues_the_missing_tiles() {
    let mut c = core(1 << 24);
    let root = id(0, 0, 0);
    c.insert(root, Some(empty_tile(root)));
    // zoomed in at the centre: many tiles needed, only the root known
    let cam = Camera {
        center: [-1000.0 + 524_288.0, -2000.0 + 524_288.0],
        scale: 512.0 * 16.0 / 1_048_576.0 * 0.9,
    };
    let plan = c.plan(&cam, [1024.0, 768.0], 1.0, 0.0);
    assert!(plan.z >= 3, "z = {}", plan.z);
    assert!(plan.no_hole);
    assert!(!plan.sharp);
    assert!(!plan.draws.is_empty());
    assert!(plan.draws.iter().all(|d| d.source == root));
    // each draw is clipped to its own area, so the clips do not overlap
    for (i, a) in plan.draws.iter().enumerate() {
        for b in &plan.draws[i + 1..] {
            let overlap = a.clip[0] < b.clip[2]
                && b.clip[0] < a.clip[2]
                && a.clip[1] < b.clip[3]
                && b.clip[1] < a.clip[3];
            assert!(!overlap, "{a:?} overlaps {b:?}");
        }
    }
    let (queued, _) = c.pyramid().fetcher.counts();
    assert_eq!(queued, plan.needed.len());
    assert_eq!(c.pyramid().requested as usize, plan.needed.len());
    // a finer tile that arrives replaces the ancestor in its own area
    let t = plan.needed[0];
    c.insert(t, Some(empty_tile(t)));
    let plan2 = c.plan(&cam, [1024.0, 768.0], 1.0, 0.0);
    assert!(plan2.draws.iter().any(|d| d.source == t && d.area == t));
    assert_eq!(plan2.draws.iter().filter(|d| d.area == t).count(), 1);
}

#[test]
fn plan_with_nothing_cached_asks_for_the_root_first_and_reports_a_hole() {
    let mut c = core(1 << 20);
    let cam = Camera {
        center: [-1000.0 + 524_288.0, -2000.0 + 524_288.0],
        scale: 512.0 * 4.0 / 1_048_576.0,
    };
    let plan = c.plan(&cam, [1024.0, 768.0], 1.0, 0.0);
    assert!(!plan.no_hole);
    assert!(plan.draws.is_empty());
    // the root is queued with the best priority
    let first = {
        let (queued, _) = c.pyramid().fetcher.counts();
        assert!(queued >= 2);
        c.pyramid().fetcher.pending(id(0, 0, 0))
    };
    assert!(first);
}

#[test]
fn pick_prefers_pins_and_uses_the_tolerance() {
    let feat = |layer, object, rect| Feature {
        layer,
        object,
        rect,
    };
    let tile = Tile {
        id: id(6, 0, 0),
        vectors: vec![
            (
                Layer::Instances,
                vec![feat(Layer::Instances, (2 << 56) | 7, [0, 0, 100, 200])],
            ),
            (
                Layer::Pins,
                vec![feat(Layer::Pins, (3 << 56) | 9, [10, 10, 12, 12])],
            ),
        ],
        rasters: vec![],
        labels: vec![],
    };
    let hit = pick(&tile, [11.0, 11.0], 0.0).unwrap();
    assert_eq!(describe(hit.object), ("Pin", 9));
    let hit = pick(&tile, [50.0, 50.0], 0.0).unwrap();
    assert_eq!(describe(hit.object), ("Instance", 7));
    assert!(pick(&tile, [150.0, 50.0], 0.0).is_none());
    // a pin 3 DBU away is hit with a 4 DBU tolerance
    let hit = pick(&tile, [15.0, 11.0], 4.0).unwrap();
    assert_eq!(describe(hit.object), ("Pin", 9));
}

const NEW: &str = "new";
const OLD: &str = "old";

/// A camera that needs the four tiles of level 1.
fn level1() -> (Camera, [f64; 2]) {
    let w = world();
    let side = w.side() as f64;
    (
        Camera {
            center: [
                f64::from(w.origin[0]) + side / 2.0,
                f64::from(w.origin[1]) + side / 2.0,
            ],
            scale: w.px_per_dbu(1),
        },
        [1024.0, 1024.0],
    )
}

fn level1_tiles() -> [TileId; 4] {
    [id(1, 0, 0), id(1, 1, 0), id(1, 0, 1), id(1, 1, 1)]
}

fn wait_until(core: &mut Core, mut done: impl FnMut(&mut Core) -> bool) -> bool {
    let (cam, view) = level1();
    for step in 0..1500 {
        core.poll(f64::from(step));
        core.plan(&cam, view, 1.0, f64::from(step));
        if done(core) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// A script with the root and the four tiles of level 1 for `cid`, labelled with `tag`.
fn full(script: &Script, cid: &str, tag: &str) {
    script.put(cid, &labelled(id(0, 0, 0), &format!("{tag} root")));
    for t in level1_tiles() {
        script.put(cid, &labelled(t, &format!("{tag} {}{}", t.x, t.y)));
    }
}

fn label(core: &mut Core, t: TileId) -> String {
    core.loaded(t).unwrap().tile.labels[0].1.clone()
}

#[test]
fn content_id_switch_is_atomic() {
    let script = Arc::new(Script::default());
    full(&script, OLD, "old");
    full(&script, NEW, "new");
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    let (cam, view) = level1();
    assert!(wait_until(&mut c, |c| c.pyramid().fetcher.counts()
        == (0, 0)
        && c.cache_len() >= 4));
    let first = c.plan(&cam, view, 1.0, 0.0);
    assert!(
        first.sharp && first.z == 1,
        "z {} sharp {}",
        first.z,
        first.sharp
    );
    let _ = acked(&mut c);

    // The new pyramid differs in one tile; that tile is held back.
    let held = id(1, 0, 0);
    script.hold(NEW, held);
    let before = script.calls.load(Ordering::SeqCst);
    c.begin_switch(meta(NEW), Some(&[held]));
    assert_eq!(c.staging_cid(), Some(NEW));
    for step in 0..60 {
        c.poll(f64::from(step));
        let p = c.plan(&cam, view, 1.0, f64::from(step));
        // Until the new pyramid covers the view, the old one stays on screen, whole.
        assert_eq!(c.active_cid(), OLD);
        assert!(
            p.sharp && p.no_hole,
            "the old pyramid keeps the view complete"
        );
        assert!(p.draws.iter().all(|d| d.source.z <= 1));
        assert_eq!(label(&mut c, held), "old 00");
        let work = acked(&mut c);
        assert!(
            !has_clear(&work) && uploaded(&work).is_empty(),
            "nothing of the new pyramid reaches the GPU"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    // Only the tile that changed was asked for: the rest came from the old pyramid.
    assert_eq!(script.calls.load(Ordering::SeqCst) - before, 1);
    assert_eq!(c.switches, 0);

    // The tile arrives: the new pyramid replaces the old one in one step.
    script.release(NEW, held);
    assert!(wait_until(&mut c, |c| c.switches == 1));
    assert_eq!(c.active_cid(), NEW);
    assert_eq!(c.staging_cid(), None);
    assert_eq!(label(&mut c, held), "new 00");
    // The unchanged tiles are the same data (taken over, not fetched again).
    assert_eq!(label(&mut c, id(1, 1, 1)), "old 11");
    let work = acked(&mut c);
    assert!(
        has_clear(&work) && &*work.cid == NEW,
        "the GPU drops the old pyramid and takes the new one together"
    );
    let ids: HashSet<TileId> = uploaded(&work).into_iter().collect();
    assert!(ids.contains(&held) && ids.contains(&id(0, 0, 0)));
    assert!(ids.len() >= 5);
    assert!(!has_clear(&acked(&mut c)));
}

#[test]
fn a_switch_without_a_list_of_changes_waits_for_the_whole_view() {
    let script = Arc::new(Script::default());
    full(&script, OLD, "old");
    full(&script, NEW, "new");
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    assert!(wait_until(&mut c, |c| c.pyramid().fetcher.counts()
        == (0, 0)
        && c.cache_len() >= 4));
    let (cam, view) = level1();
    let _ = acked(&mut c);
    // Any of the four tiles may differ, so all of them are fetched; one is held back.
    script.hold(NEW, id(1, 1, 1));
    c.begin_switch(meta(NEW), None);
    for step in 0..60 {
        c.poll(f64::from(step));
        c.plan(&cam, view, 1.0, f64::from(step));
        assert_eq!(c.active_cid(), OLD);
        std::thread::sleep(Duration::from_millis(2));
    }
    script.release(NEW, id(1, 1, 1));
    assert!(wait_until(&mut c, |c| c.switches == 1));
    for t in level1_tiles() {
        assert!(label(&mut c, t).starts_with("new"), "{t:?}");
    }
    // The same content id again is no switch.
    c.begin_switch(meta(NEW), None);
    assert_eq!(c.staging_cid(), None);
}

#[test]
fn a_failing_source_keeps_the_tiles_and_is_asked_again_only_after_a_pause() {
    let script = Arc::new(Script::default());
    full(&script, OLD, "old");
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 1, 1 << 24, Arc::new(|| {}));
    assert!(wait_until(&mut c, |c| c.pyramid().fetcher.counts()
        == (0, 0)
        && c.cache_len() >= 4));
    let (cam, view) = level1();
    // The server goes away; a finer view needs tiles that are not cached.
    script.down.store(true, Ordering::SeqCst);
    let zoomed = Camera {
        scale: cam.scale * 4.0,
        ..cam
    };
    let mut now = 100.0;
    c.poll(now);
    let p = c.plan(&zoomed, view, 1.0, now);
    assert!(
        p.no_hole,
        "the cached tiles are drawn in place of the ones that cannot be fetched"
    );
    assert!(!p.draws.is_empty());
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(2));
        c.poll(now);
        if c.pyramid().errors > 0 {
            break;
        }
    }
    assert!(c.pyramid().errors > 0, "the failure is counted");
    assert!(
        c.pyramid()
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains("refused"))
    );
    let calls = script.calls.load(Ordering::SeqCst);
    // Within the pause no tile is asked for again, however often the frame is planned.
    for _ in 0..50 {
        now += 0.01;
        c.poll(now);
        c.plan(&zoomed, view, 1.0, now);
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(script.calls.load(Ordering::SeqCst), calls);
    // The cached tiles are still there.
    assert_eq!(label(&mut c, id(1, 0, 0)), "old 00");
    // After the pause, with the server back, they are asked for again and arrive.
    script.down.store(false, Ordering::SeqCst);
    script.put(OLD, &labelled(id(2, 0, 0), "old fine"));
    now += 10.0;
    for _ in 0..400 {
        now += 0.0;
        c.poll(now);
        c.plan(&zoomed, view, 1.0, now);
        std::thread::sleep(Duration::from_millis(2));
        if script.calls.load(Ordering::SeqCst) > calls {
            break;
        }
    }
    assert!(
        script.calls.load(Ordering::SeqCst) > calls,
        "the tiles are asked for again"
    );
}

struct Shared(Arc<Script>);

impl TileSource for Shared {
    fn get(&self, cid: &str, t: TileId) -> Result<Option<Vec<u8>>, String> {
        self.0.get(cid, t)
    }
}

#[test]
fn disk_cache_hits_skip_network() {
    let dir = tempfile::tempdir().unwrap();
    let script = Arc::new(Script::default());
    script.put(&hex(1), &labelled(id(2, 1, 1), "stored"));
    let cached = CachedSource::new(
        Shared(script.clone()),
        DiskCache::new(dir.path().to_owned()),
    );
    let t = id(2, 1, 1);
    let first = cached.get(&hex(1), t).unwrap().unwrap();
    assert_eq!(script.calls.load(Ordering::SeqCst), 1);
    // A hit never reaches the source, even when the source is gone.
    script.down.store(true, Ordering::SeqCst);
    assert_eq!(cached.get(&hex(1), t).unwrap().unwrap(), first);
    assert_eq!(script.calls.load(Ordering::SeqCst), 1);
    // The absence of a tile is cached too.
    script.down.store(false, Ordering::SeqCst);
    assert_eq!(cached.get(&hex(1), id(2, 0, 0)).unwrap(), None);
    assert_eq!(script.calls.load(Ordering::SeqCst), 2);
    script.down.store(true, Ordering::SeqCst);
    assert_eq!(cached.get(&hex(1), id(2, 0, 0)).unwrap(), None);
    assert_eq!(script.calls.load(Ordering::SeqCst), 2);
    // A failure is not cached, and another content id has its own folder.
    assert!(cached.get(&hex(1), id(2, 0, 1)).is_err());
    script.down.store(false, Ordering::SeqCst);
    assert_eq!(cached.get(&hex(2), t).unwrap(), None);
    assert!(dir.path().join(hex(1)).is_dir() && dir.path().join(hex(2)).is_dir());
    // The cache survives the process: a new cache over the folder hits.
    let again = CachedSource::new(
        Shared(script.clone()),
        DiskCache::new(dir.path().to_owned()),
    );
    script.down.store(true, Ordering::SeqCst);
    let n = script.calls.load(Ordering::SeqCst);
    assert_eq!(again.get(&hex(1), t).unwrap().unwrap(), first);
    assert_eq!(script.calls.load(Ordering::SeqCst), n);
}

#[test]
fn the_disk_cache_prunes_other_content_ids_oldest_first() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskCache::new(dir.path().to_owned());
    let blob = vec![7u8; 1000];
    for (i, cid) in [hex(10), hex(11), hex(12), hex(13)].into_iter().enumerate() {
        disk.write(&cid, id(1, 0, 0), Some(&blob));
        disk.write(&cid, id(1, 1, 0), Some(&blob));
        // distinct ages
        let age = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1000 + i as u64);
        let f = std::fs::File::open(dir.path().join(&cid)).unwrap();
        f.set_modified(age).unwrap();
    }
    // 2000 bytes each, 8000 in all.
    let (a, b, c, keep) = (hex(10), hex(11), hex(12), hex(13));
    // A folder that is not named like a content id is not the cache's to remove.
    std::fs::create_dir(dir.path().join("other")).unwrap();
    disk.prune(&keep, 7000);
    assert!(!dir.path().join(&a).exists(), "the oldest goes first");
    assert!(dir.path().join(&b).exists() && dir.path().join(&c).exists());
    disk.prune(&keep, 5000);
    assert!(!dir.path().join(&b).exists());
    assert!(dir.path().join(&c).exists() && dir.path().join(&keep).exists());
    disk.prune(&keep, 0);
    assert!(!dir.path().join(&c).exists());
    assert!(dir.path().join(&keep).exists(), "the folder in use stays");
    assert!(dir.path().join("other").exists(), "not a content id folder");
}

#[test]
fn a_content_id_is_64_lowercase_hex_digits_and_nothing_else() {
    assert!(valid_cid(&hex(0xab)));
    for bad in [
        "",
        "..",
        "../..",
        "/etc",
        "/tmp/x",
        &hex(1)[..63],
        &format!("{}0", hex(1)),
        &"A".repeat(64),
        &format!("{}/{}", &hex(1)[..31], "x".repeat(32)),
    ] {
        assert!(!valid_cid(bad), "{bad:?}");
    }
}

#[test]
fn the_disk_cache_never_leaves_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let inner = dir.path().join("cache");
    let disk = DiskCache::new(inner.clone());
    let blob = [1u8, 2, 3];
    for bad in ["..", "../escape", "/tmp/sc-ui-escape", "short"] {
        disk.write(bad, id(1, 0, 0), Some(&blob));
        assert_eq!(disk.read(bad, id(1, 0, 0)), None, "{bad}");
    }
    assert!(!dir.path().join("escape").exists());
    assert!(!inner.exists(), "nothing was created for a bad name");
    // Through the source the same names are a miss that reaches the origin only as itself.
    let script = Arc::new(Script::default());
    let cached = CachedSource::new(Shared(script.clone()), DiskCache::new(inner.clone()));
    assert_eq!(cached.get("../x", id(1, 0, 0)).unwrap(), None);
    assert!(!inner.exists());
}

#[test]
fn a_cached_tile_that_does_not_decode_is_deleted_and_fetched_again() {
    let dir = tempfile::tempdir().unwrap();
    let cid = hex(7);
    let t = id(2, 1, 1);
    let disk = DiskCache::new(dir.path().to_owned());
    // A truncated copy of a good tile is on disk.
    let good = sc_tiles::encode(&labelled(t, "fresh"));
    disk.write(&cid, t, Some(&good[..good.len() / 2]));
    let script = Arc::new(Script::default());
    script.put(&cid, &labelled(t, "fresh"));
    let source: Arc<dyn TileSource> = Arc::new(CachedSource::new(Shared(script.clone()), disk));
    let fetcher = Fetcher::new(
        &source,
        &cid,
        1,
        &(Arc::new(|| {}) as Arc<dyn Fn() + Send + Sync>),
    );
    fetcher.request(0, t);
    let mut done = Vec::new();
    for _ in 0..2000 {
        done = fetcher.poll();
        if !done.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let done = done.pop().expect("the request finished");
    assert!(
        done.result.as_ref().is_ok_and(Option::is_some),
        "{:?}",
        done.result
    );
    assert_eq!(
        script.calls.load(Ordering::SeqCst),
        1,
        "the origin was asked once"
    );
    // The bad copy is gone: the file now holds the good tile.
    let again = DiskCache::new(dir.path().to_owned())
        .read(&cid, t)
        .unwrap()
        .unwrap();
    assert_eq!(again, good);
}

fn one_tile(c: &mut Core, t: TileId, text: &str) {
    c.insert(t, Some(labelled(t, text)));
}

#[test]
fn work_the_gpu_did_not_acknowledge_is_sent_again() {
    let mut c = core(1 << 20);
    let mut gpu: Residency<TileId> = Residency::default();
    one_tile(&mut c, id(1, 0, 0), "a");
    // The callback of this frame is dropped: nothing is applied, nothing acknowledged.
    let lost = c.take_gpu_work();
    assert_eq!(uploaded(&lost), vec![id(1, 0, 0)]);
    one_tile(&mut c, id(1, 1, 0), "b");
    // The next frame carries the lost upload again, with the new one, in order.
    let work = c.take_gpu_work();
    assert_eq!(uploaded(&work), vec![id(1, 0, 0), id(1, 1, 0)]);
    gpu.apply(&work, |l| l.id);
    assert_eq!(gpu.tiles.len(), 2);
    // Once acknowledged the work is gone.
    one_tile(&mut c, id(1, 0, 1), "c");
    let work = c.take_gpu_work();
    assert_eq!(uploaded(&work), vec![id(1, 0, 1)]);
    // Applying the same list twice changes nothing.
    gpu.apply(&work, |l| l.id);
    gpu.apply(&work, |l| l.id);
    assert_eq!(gpu.tiles.len(), 3);
}

#[test]
fn a_lost_clear_cannot_leave_tiles_of_the_old_pyramid_on_the_gpu() {
    let script = Arc::new(Script::default());
    full(&script, OLD, "old");
    full(&script, NEW, "new");
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    assert!(wait_until(&mut c, |c| c.pyramid().fetcher.counts()
        == (0, 0)
        && c.cache_len() >= 4));
    let (cam, view) = level1();
    let _ = c.plan(&cam, view, 1.0, 0.0);
    let mut gpu: Residency<(String, TileId)> = Residency::default();
    let work = c.take_gpu_work();
    gpu.apply(&work, |l| (label_of(l), l.id));
    assert!(gpu.tiles.values().all(|(text, _)| text.starts_with("old")));
    c.begin_switch(meta(NEW), None);
    assert!(wait_until(&mut c, |c| c.switches == 1));
    // The callback with the clear and the new tiles is dropped. Draws of the next frame refer
    // to the same tile ids as before, so a GPU that kept its tiles would show the old ones.
    let lost = c.take_gpu_work();
    assert!(has_clear(&lost) && &*lost.cid == NEW);
    let next = c.take_gpu_work();
    assert!(
        has_clear(&next),
        "the clear is sent until it is acknowledged"
    );
    gpu.apply(&next, |l| (label_of(l), l.id));
    assert!(!gpu.tiles.is_empty());
    assert!(
        gpu.tiles.values().all(|(text, _)| text.starts_with("new")),
        "no tile of the old pyramid is left"
    );
    // Even a list without the clear moves a GPU that holds another content id.
    let mut stale: Residency<(String, TileId)> = Residency::default();
    stale.apply(&work, |l| (label_of(l), l.id));
    let mut later = next.clone();
    later.ops.retain(|o| !matches!(o, GpuOp::Clear));
    stale.apply(&later, |l| (label_of(l), l.id));
    assert!(
        stale
            .tiles
            .values()
            .all(|(text, _)| text.starts_with("new"))
    );
}

fn label_of(l: &Loaded) -> String {
    l.tile.labels[0].1.clone()
}
