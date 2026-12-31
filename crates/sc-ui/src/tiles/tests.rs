use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use sc_tiles::{Feature, Kind, Layer, Tile, TileId, World};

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
    meta_with(cid, vec![2, 3, sc_tiles::PLACEMENT])
}

fn meta_with(cid: &str, groups: Vec<u16>) -> ClientMeta {
    ClientMeta {
        dbu_per_micron: None,
        cid: cid.into(),
        world: world(),
        die: None,
        groups,
        tech: Vec::new(),
        tech_cut: Vec::new(),
        tech_dir: Vec::new(),
        tech_routing: Vec::new(),
        tech_kinds: Vec::new(),
        sizes: Vec::new(),
        counts: Vec::new(),
        group_bytes: Vec::new(),
        notes: Vec::new(),
    }
}

/// A source with the tiles it is told to have, a count of the requests it got, a switch that
/// makes it fail like a server that is gone, and tiles that wait until they are released.
#[derive(Default)]
struct Script {
    tiles: Mutex<HashMap<(String, u16, TileId), Vec<u8>>>,
    held: Mutex<HashSet<(String, u16, TileId)>>,
    /// Every request, in order: group and tile.
    requests: Mutex<Vec<(u16, TileId)>>,
    calls: AtomicUsize,
    down: AtomicBool,
    /// Every message that asked for several groups of a tile at once: the tile and its groups.
    batches: Mutex<Vec<(TileId, Vec<u16>)>>,
    /// The clock tree blobs by content id, group name and tile, and the requests for them.
    ctree: Mutex<HashMap<(String, String, TileId), Vec<u8>>>,
    named: Mutex<Vec<(String, TileId)>>,
}

const P: u16 = sc_tiles::PLACEMENT;

impl Script {
    fn put(&self, cid: &str, tile: &Tile) {
        self.put_in(cid, P, tile);
    }

    fn put_in(&self, cid: &str, group: u16, tile: &Tile) {
        self.tiles
            .lock()
            .unwrap()
            .insert((cid.into(), group, tile.id), sc_tiles::encode(tile));
    }

    fn hold(&self, cid: &str, t: TileId) {
        self.held.lock().unwrap().insert((cid.into(), P, t));
    }

    fn release(&self, cid: &str, t: TileId) {
        self.held.lock().unwrap().remove(&(cid.into(), P, t));
    }

    /// The messages so far: a tile and the groups asked for in it.
    fn batches(&self) -> Vec<(TileId, Vec<u16>)> {
        self.batches.lock().unwrap().clone()
    }

    /// The blobs asked for so far.
    fn asked(&self) -> Vec<(u16, TileId)> {
        self.requests.lock().unwrap().clone()
    }
}

impl TileSource for Script {
    fn get_named(&self, cid: &str, group: &str, t: TileId) -> Result<Option<Vec<u8>>, String> {
        self.named.lock().unwrap().push((group.to_owned(), t));
        // The blob stored for the tile, else the one stored for the content id and group answers
        // every tile.
        let blobs = self.ctree.lock().unwrap();
        if let Some(v) = blobs.get(&(cid.to_owned(), group.to_owned(), t)) {
            return Ok(Some(v.clone()));
        }
        Ok(blobs
            .iter()
            .filter(|(k, _)| k.0 == cid && k.1 == group)
            .min_by_key(|(k, _)| k.2)
            .map(|(_, v)| v.clone()))
    }

    fn get_many(
        &self,
        cid: &str,
        id: TileId,
        groups: &[u16],
    ) -> Result<Vec<Option<Vec<u8>>>, String> {
        self.batches.lock().unwrap().push((id, groups.to_vec()));
        groups.iter().map(|g| self.get(cid, *g, id)).collect()
    }

    fn get(&self, cid: &str, group: u16, t: TileId) -> Result<Option<Vec<u8>>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push((group, t));
        for _ in 0..1000 {
            if !self
                .held
                .lock()
                .unwrap()
                .contains(&(cid.to_owned(), group, t))
            {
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
            .get(&(cid.to_owned(), group, t))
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
            GpuOp::Upload(l) => Some(l.loaded.id),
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
fn the_cache_counts_the_bytes_of_each_class_through_insert_replace_evict_and_remove() {
    // The class of a key is its first part (the group of a tile).
    let mut c: ByteLru<(u16, u8), ()> = ByteLru::with_class(100, |k| u64::from(k.0));
    let none = HashSet::new();
    c.insert((1, 0), (), 30, &none);
    c.insert((2, 0), (), 20, &none);
    c.insert((1, 1), (), 10, &none);
    assert_eq!(
        (c.class_bytes(1), c.class_bytes(2), c.class_bytes(3)),
        (40, 20, 0)
    );
    // A replaced entry counts once, with its new size.
    c.insert((1, 0), (), 50, &none);
    assert_eq!(c.class_bytes(1), 60);
    // An eviction takes the bytes of the oldest entry: (2, 0) is the oldest.
    let ev = c.insert((3, 0), (), 40, &none);
    assert_eq!(ev, vec![(2, 0)]);
    assert_eq!((c.class_bytes(2), c.class_bytes(3), c.used()), (0, 40, 100));
    assert!(c.remove(&(1, 1)));
    assert_eq!((c.class_bytes(1), c.used()), (50, 90));
    // The classes always add up to the total.
    let sum: usize = (0..4).map(|k| c.class_bytes(k)).sum();
    assert_eq!(sum, c.used());
}

#[test]
fn cache_evicts_by_bytes_lru() {
    let mut c: ByteLru<u32, &str> = ByteLru::new(100);
    assert_eq!(c.insert(1, "a", 40, &HashSet::new()), Vec::<u32>::new());
    assert_eq!(c.insert(2, "b", 40, &HashSet::new()), Vec::<u32>::new());
    // touch 1 so 2 is the oldest
    assert_eq!(c.get(&1), Some(&"a"));
    let ev = c.insert(3, "c", 40, &HashSet::new());
    assert_eq!(ev, vec![2]);
    assert_eq!(c.used(), 80);
    assert!(c.peek(&2).is_none() && c.peek(&1).is_some() && c.peek(&3).is_some());
    // an entry larger than the cap evicts everything else but stays itself
    let ev = c.insert(4, "d", 500, &HashSet::new());
    assert_eq!(ev.len(), 2);
    assert_eq!(c.len(), 1);
    assert_eq!(c.used(), 500);
    // replacing an entry adjusts the total
    c.insert(4, "e", 10, &HashSet::new());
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
        assert!(q.push(p, (P, t)));
    }
    // a duplicate does not queue again but keeps the better priority
    assert!(!q.push(0, (P, id(4, 2, 0))));
    assert_eq!(q.pop(), Some((P, id(4, 2, 0))));
    assert_eq!(q.in_flight(), 1);
    // in flight is not queued again
    assert!(!q.push(1, (P, id(4, 2, 0))));
    // another group of the same tile is another request
    assert!(q.push(9, (3, id(4, 2, 0))));
    let visible: HashSet<TileId> = [id(4, 1, 0)].into_iter().collect();
    // The request of group 3 and the one of the tile (4, 0, 0) are not visible.
    assert_eq!(q.retain_visible(&visible), 2);
    assert_eq!(q.queued(), 1);
    assert_eq!(q.pop(), Some((P, id(4, 1, 0))));
    assert_eq!(q.pop(), None);
    // the in-flight request survives the drop and ends with finish
    assert_eq!(q.in_flight(), 2);
    q.finish((P, id(4, 2, 0)));
    q.finish((P, id(4, 1, 0)));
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
    // The low part carries what the f32 rounding of the offset dropped, so the sum is the f64
    // difference to well under a thousandth of a DBU.
    let cam = Camera {
        center: [1_000_000.123_456, 700_000.654_321],
        scale: 1000.0,
    };
    let plan = c.plan(&cam, [800.0, 600.0], 1.0, 0.0);
    let d = plan.draws[0];
    let b = id(0, 0, 0).bounds(&c.world());
    let want = b[0] as f64 - cam.center[0];
    let sum = f64::from(d.offset[0]) + f64::from(d.offset_lo[0]);
    assert!((sum - want).abs() < 1e-4, "{sum} {want}");
    assert!(
        (f64::from(d.offset[0]) - want).abs() > 1e-3,
        "the high part alone is off by more than a screen pixel at 1000 per DBU"
    );
    assert_ne!(d.offset_lo[0], 0.0);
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
    // The tiles of the view only: the ancestors wait until the view is sharp.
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
    let mut c = core(64 << 20);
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
        c.pyramid().fetcher.pending((P, id(0, 0, 0)))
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
                Layer::INSTANCES,
                vec![feat(Layer::INSTANCES, (2 << 56) | 7, [0, 0, 100, 200])],
            ),
            (
                Layer::on(Kind::Pins, 0),
                vec![feat(
                    Layer::on(Kind::Pins, 0),
                    (3 << 56) | 9,
                    [10, 10, 12, 12],
                )],
            ),
        ],
        rasters: vec![],
        labels: vec![],
    };
    let hit = pick(&tile, [11.0, 11.0], 0.0, &|_| true).unwrap();
    assert_eq!(describe(hit.object), ("Pin", 9));
    let hit = pick(&tile, [50.0, 50.0], 0.0, &|_| true).unwrap();
    assert_eq!(describe(hit.object), ("Instance", 7));
    assert!(pick(&tile, [150.0, 50.0], 0.0, &|_| true).is_none());
    // a pin 3 DBU away is hit with a 4 DBU tolerance
    let hit = pick(&tile, [15.0, 11.0], 4.0, &|_| true).unwrap();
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
    let mut step = 0;
    crate::testwait::until("the state of the core", || {
        step += 1;
        core.poll(f64::from(step));
        core.plan(&cam, view, 1.0, f64::from(step));
        done(core).then_some(true)
    })
}

/// A script with the root and the four tiles of level 1 for `cid`, labelled with `tag`.
fn full(script: &Script, cid: &str, tag: &str) {
    script.put(cid, &labelled(id(0, 0, 0), &format!("{tag} root")));
    for t in level1_tiles() {
        script.put(cid, &labelled(t, &format!("{tag} {}{}", t.x, t.y)));
    }
}

fn label(core: &mut Core, t: TileId) -> String {
    core.loaded(P, t).unwrap().tile.labels[0].1.clone()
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
    fn get_many(
        &self,
        cid: &str,
        id: TileId,
        groups: &[u16],
    ) -> Result<Vec<Option<Vec<u8>>>, String> {
        self.0.get_many(cid, id, groups)
    }

    fn get(&self, cid: &str, group: u16, t: TileId) -> Result<Option<Vec<u8>>, String> {
        self.0.get(cid, group, t)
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
    let first = cached.get(&hex(1), P, t).unwrap().unwrap();
    assert_eq!(script.calls.load(Ordering::SeqCst), 1);
    // A hit never reaches the source, even when the source is gone.
    script.down.store(true, Ordering::SeqCst);
    assert_eq!(cached.get(&hex(1), P, t).unwrap().unwrap(), first);
    assert_eq!(script.calls.load(Ordering::SeqCst), 1);
    // The absence of a tile is cached too.
    script.down.store(false, Ordering::SeqCst);
    assert_eq!(cached.get(&hex(1), P, id(2, 0, 0)).unwrap(), None);
    assert_eq!(script.calls.load(Ordering::SeqCst), 2);
    script.down.store(true, Ordering::SeqCst);
    assert_eq!(cached.get(&hex(1), P, id(2, 0, 0)).unwrap(), None);
    assert_eq!(script.calls.load(Ordering::SeqCst), 2);
    // A failure is not cached, and another content id has its own folder.
    assert!(cached.get(&hex(1), P, id(2, 0, 1)).is_err());
    script.down.store(false, Ordering::SeqCst);
    assert_eq!(cached.get(&hex(2), P, t).unwrap(), None);
    assert!(dir.path().join(hex(1)).is_dir() && dir.path().join(hex(2)).is_dir());
    // The cache survives the process: a new cache over the folder hits.
    let again = CachedSource::new(
        Shared(script.clone()),
        DiskCache::new(dir.path().to_owned()),
    );
    script.down.store(true, Ordering::SeqCst);
    let n = script.calls.load(Ordering::SeqCst);
    assert_eq!(again.get(&hex(1), P, t).unwrap().unwrap(), first);
    assert_eq!(script.calls.load(Ordering::SeqCst), n);
}

#[test]
fn the_disk_cache_prunes_other_content_ids_oldest_first() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskCache::new(dir.path().to_owned());
    let blob = vec![7u8; 1000];
    for (i, cid) in [hex(10), hex(11), hex(12), hex(13)].into_iter().enumerate() {
        disk.write(&cid, P, id(1, 0, 0), Some(&blob));
        disk.write(&cid, P, id(1, 1, 0), Some(&blob));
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
        disk.write(bad, P, id(1, 0, 0), Some(&blob));
        assert_eq!(disk.read(bad, P, id(1, 0, 0)), None, "{bad}");
    }
    assert!(!dir.path().join("escape").exists());
    assert!(!inner.exists(), "nothing was created for a bad name");
    // Through the source the same names are a miss that reaches the origin only as itself.
    let script = Arc::new(Script::default());
    let cached = CachedSource::new(Shared(script.clone()), DiskCache::new(inner.clone()));
    assert_eq!(cached.get("../x", P, id(1, 0, 0)).unwrap(), None);
    assert!(!inner.exists());
}

#[test]
fn a_write_to_the_disk_cache_leaves_the_file_of_another_writer_alone() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskCache::new(dir.path().to_owned());
    let (cid, t) = (hex(9), id(2, 1, 1));
    disk.write(&cid, P, t, Some(b"first"));
    let folder = dir.path().join(&cid);
    let names = || -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    };
    let stored = names();
    assert_eq!(stored.len(), 1, "no temporary file is left: {stored:?}");
    // Another process is in the middle of a write of the same tile.
    let other = format!(".{}.tmp", stored[0]);
    std::fs::write(folder.join(&other), b"half").unwrap();
    disk.write(&cid, P, t, Some(b"second"));
    assert_eq!(disk.read(&cid, P, t).unwrap().unwrap(), b"second");
    assert_eq!(std::fs::read(folder.join(&other)).unwrap(), b"half");
    assert_eq!(names(), [other, stored[0].clone()]);
}

#[test]
fn a_cached_tile_that_does_not_decode_is_deleted_and_fetched_again() {
    let dir = tempfile::tempdir().unwrap();
    let cid = hex(7);
    let t = id(2, 1, 1);
    let disk = DiskCache::new(dir.path().to_owned());
    // A truncated copy of a good tile is on disk.
    let good = sc_tiles::encode(&labelled(t, "fresh"));
    disk.write(&cid, P, t, Some(&good[..good.len() / 2]));
    let script = Arc::new(Script::default());
    script.put(&cid, &labelled(t, "fresh"));
    let source: Arc<dyn TileSource> = Arc::new(CachedSource::new(Shared(script.clone()), disk));
    let fetcher = Fetcher::new(
        &source,
        &cid,
        1,
        &(Arc::new(|| {}) as Arc<dyn Fn() + Send + Sync>),
    );
    fetcher.request_all(&[(0, (P, t))]);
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
        .read(&cid, P, t)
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
    gpu.apply(&work, |l| l.loaded.id);
    assert_eq!(gpu.tiles.len(), 2);
    // Once acknowledged the work is gone.
    one_tile(&mut c, id(1, 0, 1), "c");
    let work = c.take_gpu_work();
    assert_eq!(uploaded(&work), vec![id(1, 0, 1)]);
    // Applying the same list twice changes nothing.
    gpu.apply(&work, |l| l.loaded.id);
    gpu.apply(&work, |l| l.loaded.id);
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
    gpu.apply(&work, |l| (label_of(&l.loaded), l.loaded.id));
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
    gpu.apply(&next, |l| (label_of(&l.loaded), l.loaded.id));
    assert!(!gpu.tiles.is_empty());
    assert!(
        gpu.tiles.values().all(|(text, _)| text.starts_with("new")),
        "no tile of the old pyramid is left"
    );
    // Even a list without the clear moves a GPU that holds another content id.
    let mut stale: Residency<(String, TileId)> = Residency::default();
    stale.apply(&work, |l| (label_of(&l.loaded), l.loaded.id));
    let mut later = next.clone();
    later.ops.retain(|o| !matches!(o, GpuOp::Clear));
    stale.apply(&later, |l| (label_of(&l.loaded), l.loaded.id));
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

/// A script with the blobs of technology layer 2 as well as the placement ones.
fn with_layer(script: &Script, cid: &str) {
    full(script, cid, "p");
    script.put_in(cid, 2, &labelled(id(0, 0, 0), "t2 root"));
    for t in level1_tiles() {
        script.put_in(cid, 2, &labelled(t, &format!("t2 {}{}", t.x, t.y)));
    }
}

fn plan_once(core: &mut Core, step: u32) -> Plan {
    let (cam, view) = level1();
    core.poll(f64::from(step));
    core.plan(&cam, view, 1.0, f64::from(step))
}

fn sharp(core: &mut Core) -> bool {
    let mut ok = false;
    for step in 0..1500 {
        ok = plan_once(core, step).sharp;
        if ok {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    ok
}

#[test]
fn a_hidden_group_is_never_requested() {
    let script = Arc::new(Script::default());
    with_layer(&script, OLD);
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    assert_eq!(c.groups(), [P]);
    assert!(sharp(&mut c));
    let asked = script.asked();
    assert_ne!(asked.len(), 0);
    assert!(asked.iter().all(|(g, _)| *g == P), "{asked:?}");
    // Nothing of the layer is drawn or cached either.
    let plan = plan_once(&mut c, 9000);
    assert!(plan.draws.iter().all(|d| d.group == P));
    assert!(c.loaded(2, id(0, 0, 0)).is_none());
}

#[test]
fn switching_a_group_on_fetches_only_that_group_and_off_stops_drawing_it() {
    let script = Arc::new(Script::default());
    with_layer(&script, OLD);
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    assert!(sharp(&mut c));
    let before = script.asked().len();
    c.set_groups(&[2, P]);
    // The groups are in paint order: the placement layers, then the technology layer.
    assert_eq!(c.groups(), [P, 2]);
    assert!(sharp(&mut c));
    let new: Vec<(u16, TileId)> = script.asked()[before..].to_vec();
    assert_ne!(new.len(), 0);
    assert!(
        new.iter().all(|(g, _)| *g == 2),
        "only the new group: {new:?}"
    );
    // The four tiles of the view are fetched in the layer, each once.
    let tiles: HashSet<TileId> = new.iter().map(|(_, t)| *t).collect();
    assert!(level1_tiles().iter().all(|t| tiles.contains(t)));
    assert_eq!(tiles.len(), new.len(), "no blob twice");
    let plan = plan_once(&mut c, 9000);
    let mine: Vec<&Draw> = plan.draws.iter().filter(|d| d.group == 2).collect();
    assert_eq!(mine.len(), 4);
    // Drawn after the placement group.
    let last_placement = plan.draws.iter().rposition(|d| d.group == P).unwrap();
    let first_layer = plan.draws.iter().position(|d| d.group == 2).unwrap();
    assert!(last_placement < first_layer);
    // Switched off, the layer is not drawn and nothing more is asked.
    let asked = script.asked().len();
    c.set_groups(&[P]);
    let plan = plan_once(&mut c, 9001);
    assert!(plan.draws.iter().all(|d| d.group == P));
    assert!(sharp(&mut c));
    assert_eq!(script.asked().len(), asked);
}

#[test]
fn a_group_switched_on_draws_an_ancestor_until_its_tiles_come() {
    let script = Arc::new(Script::default());
    with_layer(&script, OLD);
    // The tiles of level 1 of the layer are held back; its root is there.
    for t in level1_tiles() {
        script.held.lock().unwrap().insert((OLD.to_owned(), 2, t));
    }
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    assert!(sharp(&mut c));
    c.set_groups(&[P, 2]);
    let mut seen = false;
    for step in 0..1500 {
        let plan = plan_once(&mut c, step);
        let layer: Vec<&Draw> = plan.draws.iter().filter(|d| d.group == 2).collect();
        if layer
            .iter()
            .any(|d| d.source == id(0, 0, 0) && d.area.z == 1)
        {
            assert!(plan.no_hole, "no hole while the ancestor is drawn");
            assert!(!plan.sharp);
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        seen,
        "the root of the layer is drawn over the tiles that are on their way"
    );
    for t in level1_tiles() {
        script.held.lock().unwrap().remove(&(OLD.to_owned(), 2, t));
    }
    assert!(sharp(&mut c));
}

#[test]
fn the_disk_cache_keys_include_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let disk = DiskCache::new(dir.path().to_owned());
    let t = id(3, 1, 2);
    disk.write(&hex(5), P, t, Some(&[1, 1]));
    disk.write(&hex(5), 4, t, Some(&[2, 2, 2]));
    disk.write(&hex(5), 40, t, None);
    assert_eq!(disk.read(&hex(5), P, t), Some(Some(vec![1, 1])));
    assert_eq!(disk.read(&hex(5), 4, t), Some(Some(vec![2, 2, 2])));
    assert_eq!(disk.read(&hex(5), 40, t), Some(None));
    assert_eq!(disk.read(&hex(5), 5, t), None);
}

#[test]
fn a_tile_whose_result_waits_to_be_taken_is_not_asked_for_again() {
    // The result of a fetch is sent, and the frame that takes it comes later: a frame that plans
    // in between has to find the request in flight.
    let script = Arc::new(Script::default());
    full(&script, OLD, "p");
    let source: Arc<dyn TileSource> = script.clone();
    let (sent, wait) = std::sync::mpsc::channel();
    let sent = Mutex::new(sent);
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = sent.lock().unwrap().send(());
    });
    let f = Fetcher::new(&source, OLD, 1, &repaint);
    let key = (P, id(0, 0, 0));
    assert_eq!(f.request_all(&[(0, key)]), 1);
    // A worker asks for a frame when its results are sent.
    wait.recv_timeout(Duration::from_secs(60)).unwrap();
    assert!(f.pending(key), "the result is not taken yet");
    assert_eq!(f.counts(), (0, 1));
    assert_eq!(f.request_all(&[(0, key)]), 0, "asked for twice");
    let done = f.poll();
    assert_eq!(done.len(), 1);
    assert!(!f.pending(key));
    assert_eq!(f.counts(), (0, 0));
    assert_eq!(script.asked().len(), 1);
}

#[test]
fn the_visible_groups_of_a_tile_are_one_request() {
    let script = Arc::new(Script::default());
    with_layer(&script, OLD);
    for t in level1_tiles() {
        script.put_in(OLD, 3, &labelled(t, &format!("t3 {}{}", t.x, t.y)));
    }
    script.put_in(OLD, 3, &labelled(id(0, 0, 0), "t3 root"));
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    c.set_groups(&[P, 2, 3]);
    assert!(sharp(&mut c));
    let batches = script.batches();
    // Every tile that was fetched came in one message with all three groups, and no tile twice.
    let mut tiles: Vec<TileId> = batches.iter().map(|b| b.0).collect();
    tiles.sort();
    let n = tiles.len();
    tiles.dedup();
    assert_eq!(tiles.len(), n, "a tile in two messages: {batches:?}");
    assert!(level1_tiles().iter().all(|t| tiles.contains(t)));
    for (t, groups) in &batches {
        assert_eq!(groups, &[2, 3, P], "{t:?}");
    }
    assert_eq!(script.asked().len(), 3 * batches.len());
}

#[test]
fn a_group_switched_on_after_a_batch_fetches_only_that_group() {
    let script = Arc::new(Script::default());
    with_layer(&script, OLD);
    for t in level1_tiles() {
        script.put_in(OLD, 3, &labelled(t, &format!("t3 {}{}", t.x, t.y)));
    }
    script.put_in(OLD, 3, &labelled(id(0, 0, 0), "t3 root"));
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    c.set_groups(&[P, 2]);
    assert!(sharp(&mut c));
    assert!(script.batches().iter().all(|b| b.1 == [2, P]));
    let before = script.batches().len();
    c.set_groups(&[P, 2, 3]);
    assert!(sharp(&mut c));
    let new = script.batches()[before..].to_vec();
    assert_ne!(new.len(), 0);
    assert!(new.iter().all(|b| b.1 == [3]), "{new:?}");
    let asked: Vec<u16> = script.asked().iter().map(|a| a.0).collect();
    assert_eq!(asked.iter().filter(|g| **g == 2).count(), before);
}

#[test]
fn the_disk_cache_asks_only_for_the_groups_it_lacks_in_one_message() {
    let dir = tempfile::tempdir().unwrap();
    let script = Arc::new(Script::default());
    let t = id(1, 0, 0);
    for g in [P, 2, 3] {
        script.put_in(&hex(1), g, &labelled(t, &format!("g{g}")));
    }
    let disk = DiskCache::new(dir.path().to_owned());
    let cached = CachedSource::new(Shared(script.clone()), disk.clone());
    // The placement blob is stored already.
    let stored = cached.get(&hex(1), P, t).unwrap();
    assert!(stored.is_some());
    let got = cached.get_many(&hex(1), t, &[2, 3, P]).unwrap();
    assert_eq!(got.len(), 3);
    assert_eq!(got[2], stored);
    assert_eq!(script.batches(), vec![(t, vec![2, 3])]);
    // All three are stored now: the next call asks nobody.
    script.down.store(true, Ordering::SeqCst);
    assert_eq!(cached.get_many(&hex(1), t, &[2, 3, P]).unwrap(), got);
    assert_eq!(script.batches().len(), 1);
    assert!(disk.read(&hex(1), 3, t).is_some());
}

#[test]
fn a_new_archive_without_a_shown_group_is_asked_only_for_its_own_groups() {
    let script = Arc::new(Script::default());
    with_layer(&script, OLD);
    full(&script, NEW, "new");
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    c.set_groups(&[P, 2]);
    assert!(sharp(&mut c));
    assert!(script.asked().iter().any(|(g, _)| *g == 2));
    let before = script.asked().len();
    let batches = script.batches().len();
    // The new archive has no technology layer 2 (say, the routing was ripped up).
    c.begin_switch(meta_with(NEW, vec![P]), None);
    assert!(wait_until(&mut c, |c| c.switches == 1));
    assert_eq!(c.active_cid(), NEW);
    // Nothing asked for the new id names the group it lacks, alone or in a batch.
    assert_ne!(script.asked().len(), before);
    assert!(
        script.asked()[before..].iter().all(|(g, _)| *g == P),
        "{:?}",
        &script.asked()[before..]
    );
    assert!(script.batches()[batches..].iter().all(|b| b.1 == [P]));
    // And the view is whole in the new archive.
    assert!(sharp(&mut c));
}

#[test]
fn the_draws_are_in_group_order_and_coarse_before_fine_within_a_group() {
    let script = Arc::new(Script::default());
    with_layer(&script, OLD);
    for t in level1_tiles() {
        script.put_in(OLD, 3, &labelled(t, &format!("t3 {}{}", t.x, t.y)));
    }
    script.put_in(OLD, 3, &labelled(id(0, 0, 0), "t3 root"));
    // The level 1 tiles of layer 2 are held back, so its root is drawn in their place.
    for t in level1_tiles() {
        script.held.lock().unwrap().insert((OLD.to_owned(), 2, t));
    }
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 1 << 24, Arc::new(|| {}));
    // Asked for in the reverse order on purpose.
    c.set_groups(&[3, 2, P]);
    let mut plan = plan_once(&mut c, 0);
    for step in 1..1500 {
        if plan.draws.iter().any(|d| d.group == 3 && d.source.z == 1) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
        plan = plan_once(&mut c, step);
    }
    let order: Vec<(u16, u8)> = plan.draws.iter().map(|d| (d.group, d.source.z)).collect();
    // The placement layers first, then layer 2, then layer 3; coarse sources before fine ones.
    let rank = |g: u16| crate::tiles::group_rank(g);
    assert!(
        order
            .windows(2)
            .all(|w| (rank(w[0].0), w[0].1) <= (rank(w[1].0), w[1].1)),
        "{order:?}"
    );
    let groups: Vec<u16> = {
        let mut g: Vec<u16> = order.iter().map(|o| o.0).collect();
        g.dedup();
        g
    };
    assert_eq!(groups, [P, 2, 3], "{order:?}");
    // Layer 2 is drawn from its root, layer 3 from its own tiles.
    assert!(
        order.contains(&(2, 0)) && order.contains(&(3, 1)),
        "{order:?}"
    );
}

/// The twelve groups of a routed design: the placement group and eleven technology layers.
fn twelve() -> Vec<u16> {
    let mut g: Vec<u16> = (1..=11).collect();
    g.push(P);
    g
}

/// A camera that shows the whole die at level 3 (about 64 tiles) on a 4096 px canvas.
fn level3() -> (Camera, [f64; 2]) {
    let w = world();
    let side = w.side() as f64;
    (
        Camera {
            center: [
                f64::from(w.origin[0]) + side / 2.0,
                f64::from(w.origin[1]) + side / 2.0,
            ],
            scale: w.px_per_dbu(3),
        },
        [4096.0, 4096.0],
    )
}

/// Every tile of levels 0 to 3 in every group, each with a label of about 2 kB.
fn pyramid_of_twelve(script: &Script, cid: &str) {
    let text = "x".repeat(2000);
    for z in 0..=3u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                for g in twelve() {
                    script.put_in(cid, g, &labelled(id(z, x, y), &text));
                }
            }
        }
    }
}

/// What a steady camera costs: fetches per frame and tiles of its own plan that were evicted.
struct Run {
    /// Blobs of the plan of the last frame (needed tiles times groups).
    wanted: usize,
    /// Requests that reached the source in the last 100 frames.
    late_fetches: usize,
    /// Requests in all frames.
    fetches: usize,
    /// Evictions, in all frames, of a blob the plan of the frame before used.
    plan_evictions: usize,
    /// The last frame had no hole and drew every needed tile at its level.
    settled: bool,
    /// The plan of the last frame.
    reduced: u8,
    /// Most bytes the cache held in any frame.
    peak_bytes: usize,
}

fn steady(cap: usize, frames: u32) -> Run {
    let script = Arc::new(Script::default());
    pyramid_of_twelve(&script, OLD);
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta_with(OLD, twelve()), 4, cap, Arc::new(|| {}));
    c.set_groups(&twelve());
    let (cam, view) = level3();
    let mut prev: HashSet<Key> = HashSet::new();
    let (mut plan_evictions, mut peak_bytes) = (0, 0);
    let (mut at_late, mut last) = (0, None);
    for step in 0..frames {
        let now = f64::from(step);
        c.poll(now);
        let plan = c.plan(&cam, view, 1.0, now);
        let work = acked(&mut c);
        plan_evictions += work
            .ops
            .iter()
            .filter(|o| matches!(o, GpuOp::Evict(k) if prev.contains(k)))
            .count();
        peak_bytes = peak_bytes.max(c.cache_bytes());
        prev = plan
            .needed
            .iter()
            .flat_map(|t| twelve().into_iter().map(move |g| (g, *t)))
            .chain(plan.draws.iter().map(|d| (d.group, d.source)))
            .collect();
        if step + 100 == frames {
            at_late = script.asked().len();
        }
        last = Some(plan);
        std::thread::sleep(Duration::from_millis(2));
    }
    let plan = last.unwrap();
    Run {
        wanted: plan.needed.len() * twelve().len(),
        late_fetches: script.asked().len() - at_late,
        fetches: script.asked().len(),
        plan_evictions,
        settled: plan.no_hole && plan.sharp,
        reduced: plan.reduced,
        peak_bytes,
    }
}

#[test]
fn a_cache_larger_than_the_plan_reaches_zero_fetches() {
    // About 64 to 81 tiles times 12 groups of 4.3 kB is 3.3 to 4.2 MB; the plan may use half of
    // the cache, which has 16 MB.
    let r = steady(16 << 20, 400);
    assert!(r.settled, "no hole and sharp: {} wanted", r.wanted);
    assert_eq!(r.late_fetches, 0);
    assert_eq!(r.plan_evictions, 0);
    assert_eq!(r.reduced, 0);
}

#[test]
fn a_plan_larger_than_the_cache_never_evicts_itself_and_stops_fetching() {
    // The plan wants 3.3 MB; the cache holds 2.5 MB.
    let cap = 5 << 19;
    let r = steady(cap, 600);
    let msg = format!(
        "wanted {} blobs, {} fetches ({} in the last 100 frames), {} evictions of the plan, \
         peak {} bytes, reduced {}",
        r.wanted, r.fetches, r.late_fetches, r.plan_evictions, r.peak_bytes, r.reduced
    );
    assert_eq!(r.late_fetches, 0, "{msg}");
    assert_eq!(r.plan_evictions, 0, "{msg}");
    assert!(r.settled, "{msg}");
    assert!(r.reduced > 0, "coarser levels are shown and said so: {msg}");
    assert!(r.peak_bytes <= cap, "{msg}");
}

#[test]
fn the_cache_never_evicts_a_kept_entry() {
    let mut c: ByteLru<u32, &str> = ByteLru::new(100);
    c.insert(1, "a", 40, &HashSet::new());
    c.insert(2, "b", 40, &HashSet::new());
    let keep: HashSet<u32> = [1].into();
    // 1 is the oldest but kept: 2 goes.
    assert_eq!(c.insert(3, "c", 40, &keep), vec![2]);
    // Everything else kept: the cache grows over its cap rather than drop a kept entry.
    let keep: HashSet<u32> = [1, 3].into();
    assert_eq!(c.insert(4, "d", 40, &keep), Vec::<u32>::new());
    assert_eq!(c.used(), 120);
    // Once the keep set is gone the next insert brings it back under the cap.
    assert_eq!(c.insert(5, "e", 10, &HashSet::new()), vec![1]);
    assert_eq!(c.used(), 90);
}

/// A tile of one label of 2000 bytes, so that every blob has the same size.
fn blob(t: TileId) -> Tile {
    labelled(t, &"x".repeat(2000))
}

/// What the cache counts for the decoded [`blob`] of tile (3, 0, 0): its compressed bytes and
/// its pick data (the compressed size can differ by a byte between tiles).
fn blob_bytes() -> usize {
    let mut c = core(1 << 30);
    c.insert(id(3, 0, 0), Some(blob(id(3, 0, 0))));
    c.cache_bytes()
}

/// A tile as it arrives from the source: its encoded bytes and their decode.
fn fetched(t: TileId, tile: &Tile) -> super::Fetched {
    super::fetch::decode_blob(P, t, sc_tiles::encode(tile).into()).expect("it decodes")
}

/// A camera that shows the die at level `z`: the scale of the level, `px` canvas pixels.
fn at_level(z: u8, px: f64, shift: f64) -> (Camera, [f64; 2]) {
    let w = world();
    let side = w.side() as f64;
    (
        Camera {
            center: [
                f64::from(w.origin[0]) + side / 2.0 + shift,
                f64::from(w.origin[1]) + side / 2.0,
            ],
            scale: w.px_per_dbu(z),
        },
        [px, px],
    )
}

#[test]
fn the_blobs_of_the_last_plan_survive_the_arrival_of_others() {
    // The plan is level 1 (4 tiles) and the root of one group: 5 blobs, 21 kB, in a cache of
    // 100 kB. 40 tiles of level 3 then arrive, 172 kB. Plain LRU drops the plan, the kept set
    // does not.
    let cap = 100_000;
    let mut c = core(cap);
    for t in level1_tiles() {
        c.insert(t, Some(blob(t)));
    }
    c.insert(id(0, 0, 0), Some(blob(id(0, 0, 0))));
    let (cam, view) = level1();
    let plan = c.plan(&cam, view, 1.0, 0.0);
    assert!(plan.sharp && plan.z == 1 && plan.reduced == 0);
    for n in 0..40 {
        let t = id(3, n % 8, n / 8);
        c.insert(t, Some(blob(t)));
    }
    assert!(c.cache_bytes() <= cap, "{} bytes", c.cache_bytes());
    for t in level1_tiles().into_iter().chain([id(0, 0, 0)]) {
        assert!(c.loaded(P, t).is_some(), "{t:?} was evicted");
    }
    // A later plan elsewhere releases them.
    let (cam, view) = at_level(0, 512.0, 0.0);
    let plan = c.plan(&cam, view, 1.0, 1.0);
    assert_eq!(plan.z, 0);
    for n in 0..40 {
        let t = id(3, n % 8, n / 8);
        c.insert(t, Some(blob(t)));
    }
    assert!(c.loaded(P, id(1, 1, 1)).is_none());
    assert!(c.loaded(P, id(0, 0, 0)).is_some());
    assert!(c.cache_bytes() <= cap);
}

#[test]
fn the_cut_tightens_relaxes_and_does_not_flap_while_standing_or_panning() {
    let b = blob_bytes();
    let mut c = core(200 * b);
    // One blob seen: every blob is estimated at its size. Whole die at level 4 keeps 256 tiles
    // and 85 ancestors (341 b), over half of the cap (100 b); level 3 keeps 85 b.
    c.insert(id(3, 0, 0), Some(blob(id(3, 0, 0))));
    let mut step = 0.0;
    let mut level = |c: &mut Core, z: u8, px: f64, shift: f64| {
        step += 1.0;
        let (cam, view) = at_level(z, px, shift);
        let p = c.plan(&cam, view, 1.0, step);
        (p.z, p.reduced)
    };
    // Standing still and panning at level 4: level 3 every frame.
    for n in 0..20 {
        let shift = f64::from(n) * 20_000.0;
        assert_eq!(level(&mut c, 4, 8192.0, shift), (3, 1), "frame {n}");
    }
    for _ in 0..20 {
        assert_eq!(level(&mut c, 4, 8192.0, 0.0), (3, 1));
    }
    // Zoomed out to the level that fits: natural.
    assert_eq!(level(&mut c, 3, 4096.0, 0.0), (3, 0));
    // In again: tightened again.
    assert_eq!(level(&mut c, 4, 8192.0, 0.0), (3, 1));
    // A plan keeps its tiles and their ancestors. A view of 2560 px at level 4 keeps at most
    // 49 + 16 + 9 + 4 + 1 = 79 blobs (79 b), between 3/8 and 1/2 of the cap: the level it came
    // from stays.
    assert_eq!(level(&mut c, 4, 2560.0, 0.0), (3, 1));
    // A view of 2048 px keeps at most 36 + 16 + 9 + 4 + 1 = 66 b, under 3/8: relaxed to the
    // natural level.
    assert_eq!(level(&mut c, 4, 2048.0, 0.0), (4, 0));
    assert_eq!(level(&mut c, 4, 2560.0, 0.0), (4, 0), "held in the band");
    for n in 0..20 {
        let shift = f64::from(n) * 20_000.0;
        assert_eq!(level(&mut c, 4, 2560.0, shift), (4, 0), "frame {n}");
    }
    // The whole die again: tightened.
    assert_eq!(level(&mut c, 4, 8192.0, 0.0), (3, 1));
}

#[test]
fn the_real_bytes_of_the_kept_blobs_cut_one_more_level() {
    let b = blob_bytes();
    let cap = 400 * b;
    let mut c = core(cap);
    // One small blob seen: the estimate of level 3 (64 tiles) is far under the cap.
    c.insert(id(3, 0, 0), Some(labelled(id(3, 0, 0), "x")));
    let (cam, view) = at_level(3, 4096.0, 0.0);
    assert_eq!(c.plan(&cam, view, 1.0, 0.0).z, 3);
    // Three blobs of the plan turn out to hold 0.6 of the cap together.
    let keep = c.active.keep.clone();
    let mut kept: Vec<Key> = keep.iter().copied().filter(|k| k.1.z == 3).collect();
    kept.sort_by_key(|k| k.1);
    for k in &kept[..3] {
        c.active.cache.insert(*k, Entry::Empty, cap / 5, &keep);
    }
    assert!(c.active.kept_bytes() > cap / 2);
    assert_eq!(c.plan(&cam, view, 1.0, 1.0).z, 2);
    // The cut holds although the estimate would allow level 3.
    for step in 2..20 {
        let p = c.plan(&cam, view, 1.0, f64::from(step));
        assert_eq!((p.z, p.reduced), (2, 1));
    }
    assert!(c.active.kept_bytes() <= cap / 2);
    // Another zoom starts again from its own natural level.
    let (cam, view) = at_level(2, 2048.0, 0.0);
    assert_eq!(c.plan(&cam, view, 1.0, 30.0).z, 2);
}

#[test]
fn a_pyramid_that_is_being_fetched_pins_its_own_blobs() {
    let script = Arc::new(Script::default());
    full(&script, OLD, "o");
    full(&script, &hex(2), "n");
    let source: Arc<dyn TileSource> = script.clone();
    let cap = 100_000;
    let mut c = Core::new(source, meta(OLD), 2, cap, Arc::new(|| {}));
    assert!(sharp(&mut c));
    // Hold the new pyramid back so that it is still the staging one.
    for t in level1_tiles() {
        script.hold(&hex(2), t);
    }
    // The other tiles are taken over from the one on screen, so sizes are known.
    c.begin_switch(meta(&hex(2)), Some(&[id(1, 0, 0)]));
    let plan = plan_once(&mut c, 9000);
    assert!(plan.sharp, "the pyramid on screen is whole");
    assert_eq!(c.staging_cid(), Some(&*hex(2)));
    let want: HashSet<Key> = level1_tiles()
        .into_iter()
        .chain([id(0, 0, 0)])
        .map(|t| (P, t))
        .collect();
    let staging = c.staging.as_mut().expect("still staging");
    assert_eq!(staging.keep, want);
    // Its blobs arrive and then others in great number: the kept ones stay in the staging cache.
    for t in &want {
        staging.arrive(*t, Some(fetched(t.1, &blob(t.1))));
    }
    for n in 0..40 {
        let t = id(3, n % 8, n / 8);
        staging.take((P, t), Some(fetched(t, &blob(t))), true);
    }
    assert!(staging.cache.used() <= cap);
    for t in &want {
        assert!(staging.cache.peek(t).is_some(), "{t:?} was evicted");
    }
    // The pyramid on screen keeps its own set meanwhile and drops the staging one at the swap.
    assert_eq!(c.active.keep, want);
    for t in level1_tiles() {
        script.release(&hex(2), t);
    }
    assert!(sharp(&mut c));
    assert_eq!(c.switches, 1);
    assert_eq!(c.active.keep, want);
}

#[test]
fn the_note_says_a_cut_only_once_blobs_have_been_seen() {
    let script = Arc::new(Script::default());
    pyramid_of_twelve(&script, OLD);
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(
        source,
        meta_with(OLD, twelve()),
        4,
        5 << 19,
        Arc::new(|| {}),
    );
    c.set_groups(&twelve());
    let (cam, view) = level3();
    // The first frame rests on priors: cut, but nothing is said.
    let first = c.plan(&cam, view, 1.0, 0.0);
    assert!(first.z < 3);
    assert_eq!(first.reduced, 0);
    assert_eq!(reduced_note(&first), None);
    // Once blobs have arrived the cut is real and is said.
    let mut note = None;
    for step in 1..600 {
        c.poll(f64::from(step));
        let p = c.plan(&cam, view, 1.0, f64::from(step));
        if p.reduced > 0 {
            note = reduced_note(&p);
            assert_eq!(p.reduced, 3 - p.z);
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let note = note.expect("a note");
    assert!(
        note.contains("level coarser") || note.contains("levels coarser"),
        "{note}"
    );
    // No cut, no note: the whole die at level 1 in a large cache.
    let mut c = core(64 << 20);
    let (cam, view) = level1();
    assert_eq!(reduced_note(&c.plan(&cam, view, 1.0, 0.0)), None);
}

#[test]
fn the_cache_keeps_its_order_through_touches_and_kept_entries() {
    let none = HashSet::new();
    let mut c: ByteLru<u32, ()> = ByteLru::new(30);
    for k in 1..=3 {
        assert_eq!(c.insert(k, (), 10, &none), Vec::<u32>::new());
    }
    // Many touches of 1 make the queue long and stale; the order is still 2, 3, 1.
    for _ in 0..200 {
        let _ = c.get(&1);
    }
    assert_eq!(c.insert(4, (), 10, &none), vec![2]);
    assert_eq!(c.insert(5, (), 10, &none), vec![3]);
    // Order now 1, 4, 5. 1 is kept: 4 goes, and 1 is still the oldest after that.
    let keep: HashSet<u32> = [1].into();
    assert_eq!(c.insert(6, (), 10, &keep), vec![4]);
    assert_eq!(c.insert(7, (), 10, &none), vec![1]);
    assert_eq!(c.used(), 30);
    assert_eq!(c.bytes_of(&5), Some(10));
}

/// The clock tree layer is a group of the core: fetched on the fetch pool through the named
/// route with the build in the name, planned like any group, cached with the layout tiles,
/// handed to the GPU, and dropped with the GPU's copy when the build changes.
#[test]
fn the_clock_tree_group_goes_through_the_core_like_a_layout_group() {
    use sc_tiles::ctree::{CtreeTile, Segment};
    let src = Arc::new(Script::default());
    let root = TileId { z: 0, x: 0, y: 0 };
    let blob = sc_tiles::ctree::encode(&CtreeTile {
        id: Some(root),
        segments: vec![Segment {
            tree: 0,
            node: 4,
            at: [0, 0, 10, 10],
            arrival: [1.0; 4],
        }],
        points: vec![],
    });
    src.ctree
        .lock()
        .unwrap()
        .insert(("c".into(), "ctree-5".into(), root), blob);
    let mut c = Core::new(src.clone(), meta("c"), 1, 1 << 24, Arc::new(|| {}));
    c.set_groups(&[P, CTREE_GROUP]);
    c.set_ctree_build(Some(5));
    let cam = Camera {
        center: [500.0, 500.0],
        scale: 0.1,
    };
    let wait = |c: &mut Core, at: TileId| {
        for t in 0..500 {
            c.poll(f64::from(t));
            let _ = c.plan(&cam, [100.0, 100.0], 1.0, f64::from(t));
            if c.loaded(CTREE_GROUP, at).is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        false
    };
    let planned = c.plan(&cam, [100.0, 100.0], 1.0, 0.0).needed;
    assert!(wait(&mut c, planned[0]), "the clock tree tile arrives");
    assert!(src.named.lock().unwrap().iter().all(|n| n.0 == "ctree-5"));
    let l = c.loaded(CTREE_GROUP, planned[0]).unwrap();
    assert_eq!(l.ctree.as_ref().unwrap().segments[0].node, 4);
    // The plan draws it, and the GPU is told to upload it.
    let plan = c.plan(&cam, [100.0, 100.0], 1.0, 600.0);
    assert!(
        plan.draws.iter().any(|d| d.group == CTREE_GROUP),
        "{:?}",
        plan.needed
    );
    let work = c.take_gpu_work();
    assert!(
        work.ops
            .iter()
            .any(|o| matches!(o, GpuOp::Upload(l) if l.loaded.group == CTREE_GROUP))
    );
    // Another build drops the blob and the GPU's copy; the same build again changes nothing.
    c.set_ctree_build(Some(5));
    assert!(c.loaded(CTREE_GROUP, planned[0]).is_some());
    c.set_ctree_build(Some(6));
    assert!(c.loaded(CTREE_GROUP, planned[0]).is_none());
    let work = c.take_gpu_work();
    assert!(
        work.ops
            .iter()
            .any(|o| matches!(o, GpuOp::Evict((g, _)) if *g == CTREE_GROUP))
    );
    // With no build the layer asks for nothing.
    c.set_ctree_build(None);
    let before = src.named.lock().unwrap().len();
    for t in 700..720 {
        c.poll(f64::from(t));
        let _ = c.plan(&cam, [100.0, 100.0], 1.0, f64::from(t));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(c.loaded(CTREE_GROUP, planned[0]).is_none());
    assert_eq!(
        src.named.lock().unwrap().len(),
        before,
        "no build, no request"
    );
}

/// A clock tree blob that was in flight when the build changed does not come into the cache: the
/// group is dropped at the change, and the late result of the old build is dropped at the poll.
#[test]
fn a_blob_of_an_old_build_is_not_cached_after_the_build_changed() {
    use sc_tiles::ctree::{CtreeTile, Segment};
    let src = Arc::new(Script::default());
    let root = TileId { z: 0, x: 0, y: 0 };
    let blob = sc_tiles::ctree::encode(&CtreeTile {
        id: Some(root),
        segments: vec![Segment {
            tree: 0,
            node: 4,
            at: [0, 0, 10, 10],
            arrival: [1.0; 4],
        }],
        points: vec![],
    });
    src.ctree
        .lock()
        .unwrap()
        .insert(("c".into(), "ctree-5".into(), root), blob);
    let mut c = Core::new(src.clone(), meta("c"), 1, 1 << 24, Arc::new(|| {}));
    c.set_groups(&[P, CTREE_GROUP]);
    c.set_ctree_build(Some(5));
    let cam = Camera {
        center: [500.0, 500.0],
        scale: 0.1,
    };
    let planned = c.plan(&cam, [100.0, 100.0], 1.0, 0.0).needed;
    // The worker answers, and nobody polls yet.
    for _ in 0..500 {
        if !src.named.lock().unwrap().is_empty() && c.pyramid().fetcher.counts() == (0, 0) {
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    std::thread::sleep(Duration::from_millis(50));
    // The build changes, then the late result of build 5 is polled.
    c.set_ctree_build(Some(6));
    c.poll(1.0);
    assert!(
        c.loaded(CTREE_GROUP, planned[0]).is_none(),
        "the old blob is not cached"
    );
    assert!(
        !c.take_gpu_work()
            .ops
            .iter()
            .any(|o| matches!(o, GpuOp::Upload(l) if l.loaded.group == CTREE_GROUP)),
        "and not uploaded"
    );
}

/// The rule check layer is two groups of the core built on request, named by the scope and the
/// build: fetched through the named route, decoded with the rule check format, and dropped with
/// the GPU's copy when the name changes. The markers and the bins are kept apart.
#[test]
fn the_rule_check_groups_go_through_the_core_under_their_names() {
    use sc_tiles::drc::{Bin, DrcTile, Marker};
    let src = Arc::new(Script::default());
    let root = TileId { z: 0, x: 0, y: 0 };
    let markers = sc_tiles::drc::encode(&DrcTile {
        id: Some(root),
        markers: vec![Marker {
            id: 9,
            rule: 3,
            layer: 2,
            rect: [100, 100, 120, 400],
        }],
        bin: 0,
        bins: vec![],
    });
    let bins = sc_tiles::drc::encode(&DrcTile {
        id: Some(root),
        markers: vec![],
        bin: 40_000,
        bins: vec![Bin {
            at: [0, 0],
            counts: vec![(3, 31)],
        }],
    });
    {
        let mut m = src.ctree.lock().unwrap();
        m.insert(("c".into(), "drc-all-3".into(), root), markers);
        m.insert(("c".into(), "drcbin-all-3".into(), root), bins);
    }
    let mut c = Core::new(src.clone(), meta("c"), 1, 1 << 24, Arc::new(|| {}));
    c.set_groups(&[P, DRC_GROUP, DRC_BIN_GROUP]);
    c.set_lazy(DRC_GROUP, Some("drc-all-3"));
    c.set_lazy(DRC_BIN_GROUP, Some("drcbin-all-3"));
    let cam = Camera {
        center: [500.0, 500.0],
        scale: 0.1,
    };
    let planned = c.plan(&cam, [100.0, 100.0], 1.0, 0.0).needed;
    let at = planned[0];
    let mut got = false;
    for t in 0..500 {
        c.poll(f64::from(t));
        let _ = c.plan(&cam, [100.0, 100.0], 1.0, f64::from(t));
        if c.loaded(DRC_GROUP, at).is_some() && c.loaded(DRC_BIN_GROUP, at).is_some() {
            got = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(got, "both groups arrive");
    let m = c.loaded(DRC_GROUP, at).unwrap();
    assert_eq!(m.drc.as_ref().unwrap().markers[0].id, 9);
    assert!(m.ctree.is_none());
    let b = c.loaded(DRC_BIN_GROUP, at).unwrap();
    assert_eq!(b.drc.as_ref().unwrap().bins[0].total(), 31);
    assert_eq!(c.bin_max(DRC_BIN_GROUP, at.z), Some(31));
    let named: Vec<String> = src
        .named
        .lock()
        .unwrap()
        .iter()
        .map(|n| n.0.clone())
        .collect();
    assert!(
        named
            .iter()
            .all(|n| n == "drc-all-3" || n == "drcbin-all-3"),
        "{named:?}"
    );
    // Another scope or build is another name: the blobs of that group go, the other stays.
    c.set_lazy(DRC_GROUP, Some("drc-routed-3"));
    assert!(c.loaded(DRC_GROUP, at).is_none());
    assert!(c.loaded(DRC_BIN_GROUP, at).is_some());
    let work = c.take_gpu_work();
    assert!(
        work.ops
            .iter()
            .any(|o| matches!(o, GpuOp::Evict((g, _)) if *g == DRC_GROUP))
    );
}

/// A tile with one instance raster of every level in stripes: a few kB compressed, a sixteenth
/// of a megabyte decoded at 4 bits.
fn raster_tile(t: TileId) -> Tile {
    let mut c = vec![0u8; sc_tiles::RASTER_LEN];
    for (i, v) in c.iter_mut().enumerate() {
        *v = ((i / sc_tiles::RASTER + i % sc_tiles::RASTER) % 16) as u8 * 17;
    }
    let c: Box<[u8; sc_tiles::RASTER_LEN]> = c.into_boxed_slice().try_into().unwrap();
    Tile {
        id: t,
        vectors: vec![],
        rasters: vec![(
            Layer::placement(Kind::Instances),
            sc_tiles::Raster::from_coverage(&c),
        )],
        labels: vec![],
    }
}

#[test]
fn the_cache_counts_compressed_bytes_so_rasters_that_did_not_fit_now_fit() {
    // 64 raster tiles of level 3 in a cache of 2 MiB: decoded, each would take more than its
    // 128 kB of samples (8 MiB in all); compressed they take a few kB each.
    let cap = 2 << 20;
    let mut c = core(cap);
    let ids: Vec<TileId> = (0..64).map(|n| id(3, n % 8, n / 8)).collect();
    for t in &ids {
        c.insert(*t, Some(raster_tile(*t)));
    }
    // A plan of the root alone: the 64 tiles leave the kept set and keep their bytes only.
    c.insert(id(0, 0, 0), Some(raster_tile(id(0, 0, 0))));
    let (cam, view) = at_level(0, 256.0, 0.0);
    let _ = c.plan(&cam, view, 1.0, 0.0);
    let held = ids
        .iter()
        .filter(|t| c.pyramid().cache.peek(&(P, **t)).is_some())
        .count();
    assert_eq!(held, 64, "every tile is cached");
    assert!(
        c.cache_len() == 65 && c.cache_bytes() <= cap / 8,
        "{} bytes",
        c.cache_bytes()
    );
}

#[test]
fn no_raster_sample_stays_on_the_cpu_after_the_upload() {
    let mut c = core(16 << 20);
    let t = id(0, 0, 0);
    c.insert(t, Some(raster_tile(t)));
    let (cam, view) = at_level(0, 256.0, 0.0);
    let plan = c.plan(&cam, view, 1.0, 0.0);
    assert!(plan.sharp);
    // Before the GPU took it, the upload holds the raster.
    let work = c.take_gpu_work();
    assert_eq!(uploaded(&work), vec![t]);
    assert!(c.memory().decoded_cpu_bytes >= sc_tiles::RASTER_LEN / 2);
    work.ack.fetch_max(work.seq, Ordering::SeqCst);
    drop(work);
    let _ = c.take_gpu_work();
    // Acknowledged: what stays is the pick data, without the samples.
    let m = c.memory();
    assert!(
        m.decoded_cpu_bytes < 1024,
        "{} bytes decoded",
        m.decoded_cpu_bytes
    );
    assert!(
        c.loaded(P, t).is_some(),
        "the blob is still drawn and picked"
    );
}

#[test]
fn a_blob_that_comes_back_into_the_view_is_decoded_from_the_cache_without_a_request() {
    let script = Arc::new(Script::default());
    for z in 0..=2u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                script.put(OLD, &labelled(id(z, x, y), &format!("{z}{x}{y}")));
            }
        }
    }
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 16 << 20, Arc::new(|| {}));
    let side = world().side() as f64;
    let mut step = 0.0;
    let mut settle = |c: &mut Core, shift: f64| -> Plan {
        let (cam, view) = at_level(2, 512.0, shift);
        for _ in 0..30_000 {
            step += 1.0;
            c.poll(step);
            let p = c.plan(&cam, view, 1.0, step);
            let _ = acked(c);
            if p.sharp && c.pyramid().fetcher.counts() == (0, 0) {
                return p;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the view at {shift} never settled");
    };
    let left = settle(&mut c, -side / 4.0);
    let right = settle(&mut c, side / 4.0);
    assert!(left.needed.iter().all(|t| !right.needed.contains(t)));
    let asked = script.asked().len();
    // The tiles of the left view left the kept set: their decode and their GPU copy are gone.
    for t in &left.needed {
        assert!(c.loaded(P, *t).is_none(), "{t:?} is still decoded");
    }
    // Back: drawn again, decoded from the cached bytes and uploaded, with no request.
    let (cam, view) = at_level(2, 512.0, -side / 4.0);
    let mut uploads = Vec::new();
    for _ in 0..30_000 {
        step += 1.0;
        c.poll(step);
        let p = c.plan(&cam, view, 1.0, step);
        uploads.extend(uploaded(&acked(&mut c)));
        if p.sharp {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    for t in &left.needed {
        assert!(uploads.contains(t), "{t:?} was not uploaded again");
        assert_eq!(label(&mut c, *t), format!("2{}{}", t.x, t.y));
    }
    assert_eq!(script.asked().len(), asked, "no request reached the source");
}

#[test]
fn the_gpu_takes_the_rasters_out_of_an_upload_once_and_the_memory_stops_counting_them() {
    let mut c = core(16 << 20);
    let t = id(0, 0, 0);
    c.insert(t, Some(raster_tile(t)));
    let work = c.take_gpu_work();
    let [GpuOp::Upload(up)] = &work.ops[..] else {
        panic!("{} operations", work.ops.len());
    };
    let held = c.memory().decoded_cpu_bytes;
    assert_eq!(up.raster_bytes(), sc_tiles::RASTER_BYTES);
    assert_eq!(up.take_rasters().len(), 1);
    assert!(up.take_rasters().is_empty(), "taken twice");
    assert_eq!(up.raster_bytes(), 0);
    assert_eq!(c.memory().decoded_cpu_bytes, held - sc_tiles::RASTER_BYTES);
}

#[test]
fn the_upload_is_the_only_holder_of_the_rasters_and_goes_with_the_acknowledgement() {
    let mut c = core(16 << 20);
    let t = id(0, 0, 0);
    c.insert(t, Some(raster_tile(t)));
    let work = c.take_gpu_work();
    let up = match &work.ops[..] {
        [GpuOp::Upload(u)] => Arc::downgrade(u),
        other => panic!("{} operations", other.len()),
    };
    // The pick data has no samples, only the layers that are rasters.
    let pick = c.loaded(P, t).expect("decoded");
    assert_eq!(pick.tile.rasters.len(), 0);
    assert_eq!(pick.raster_layers, vec![Layer::placement(Kind::Instances)]);
    // Sent again until acknowledged, then dropped with its rasters.
    drop(work);
    let again = c.take_gpu_work();
    assert!(up.upgrade().is_some());
    again.ack.fetch_max(again.seq, Ordering::SeqCst);
    drop(again);
    let _ = c.take_gpu_work();
    assert!(
        up.upgrade().is_none(),
        "a decoded copy of the rasters is left"
    );
}

#[test]
fn the_cache_takes_a_sixteenth_of_the_memory_between_its_floor_and_its_ceiling() {
    let gib: u64 = 1 << 30;
    assert_eq!(cache_budget(Some(16 * gib)), 1 << 30);
    assert_eq!(cache_budget(Some(36 * gib)), (36 << 30) / 16);
    // 2 GiB of memory would give 128 MiB: the floor.
    assert_eq!(cache_budget(Some(2 * gib)), CACHE_FLOOR);
    assert_eq!(CACHE_FLOOR, 256 << 20);
    // 1 TiB would give 64 GiB: the ceiling.
    assert_eq!(cache_budget(Some(1024 * gib)), CACHE_CEILING);
    assert_eq!(CACHE_CEILING, 4 << 30);
    // Memory that cannot be read: the floor.
    assert_eq!(cache_budget(None), CACHE_FLOOR);
}

#[test]
fn the_total_of_meminfo_is_read_in_kilobytes_and_nothing_else() {
    let text = "MemTotal:       65604412 kB\nMemFree:  1 kB\n";
    assert_eq!(super::meminfo_total(text), Some(65_604_412 * 1024));
    assert_eq!(super::meminfo_total("MemFree: 1 kB\n"), None);
    assert_eq!(super::meminfo_total("MemTotal: 12 MB\n"), None);
    assert_eq!(super::meminfo_total("MemTotal: x kB\n"), None);
    assert_eq!(super::meminfo_total("MemTotal: 0 kB\n"), None);
}

/// The memory of this machine as the window reads it (a smoke test: a sandbox may hide it).
#[test]
#[ignore = "depends on the host"]
fn this_machine_says_how_much_memory_it_has() {
    let b = installed_memory().expect("readable");
    assert!(b > 1 << 30, "{b} bytes");
}

#[test]
fn a_decode_queued_before_the_build_changed_is_not_taken_under_the_new_name() {
    use sc_tiles::drc::{DrcTile, Marker};
    let script = Arc::new(Script::default());
    full(&script, OLD, "p");
    let markers = sc_tiles::drc::encode(&DrcTile {
        id: None,
        markers: vec![Marker {
            id: 1,
            rule: 0,
            layer: 0,
            rect: [10, 10, 20, 20],
        }],
        bin: 0,
        bins: vec![],
    });
    script.ctree.lock().unwrap().insert(
        (OLD.into(), "drc-all-3".into(), id(0, 0, 0)),
        markers.clone(),
    );
    // The one fetch thread waits on the root of the placement while the decode is queued.
    script.hold(OLD, id(0, 0, 0));
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 1, 16 << 20, Arc::new(|| {}));
    c.set_lazy(DRC_GROUP, Some("drc-all-3"));
    c.set_groups(&[P, DRC_GROUP]);
    // The bytes of a marker tile of build 3 are cached, not decoded.
    let t = id(1, 0, 0);
    c.active.put(
        (DRC_GROUP, t),
        Entry::Blob {
            bytes: markers.into(),
            pick: None,
        },
    );
    let (cam, view) = level1();
    let _ = c.plan(&cam, view, 1.0, 0.0);
    assert!(
        c.pyramid().fetcher.pending((DRC_GROUP, t)),
        "the decode is queued"
    );
    // The build changes before a thread takes the decode.
    c.set_lazy(DRC_GROUP, Some("drc-all-4"));
    script.release(OLD, id(0, 0, 0));
    for step in 1..30_000 {
        c.poll(f64::from(step));
        let _ = c.plan(&cam, view, 1.0, f64::from(step));
        if step > 50 && c.pyramid().fetcher.counts() == (0, 0) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        c.loaded(DRC_GROUP, t).is_none(),
        "a marker tile of build 3 is drawn as build 4"
    );
}

/// A tile of bins of the rule check with one bin of `total` markers.
fn bins(total: u32) -> Vec<u8> {
    sc_tiles::drc::encode(&sc_tiles::drc::DrcTile {
        id: None,
        markers: vec![],
        bin: 1000,
        bins: vec![sc_tiles::drc::Bin {
            at: [1, 1],
            counts: vec![(0, total)],
        }],
    })
}

#[test]
fn the_largest_bin_of_a_level_holds_while_the_view_pans_away_from_it() {
    let script = Arc::new(Script::default());
    full(&script, OLD, "p");
    {
        let mut m = script.ctree.lock().unwrap();
        for t in level1_tiles().into_iter().chain([id(0, 0, 0)]) {
            let total = if t == id(1, 0, 0) { 50 } else { 2 };
            m.insert((OLD.into(), "drcbin-all-3".into(), t), bins(total));
        }
    }
    let (mut c, _dir, _running) = crate::timing::tests::connected();
    let source: Arc<dyn TileSource> = script.clone();
    c.core = Core::new(source, meta(OLD), 2, 16 << 20, Arc::new(|| {}));
    c.core.set_lazy(DRC_BIN_GROUP, Some("drcbin-all-3"));
    c.core.set_groups(&[P, DRC_BIN_GROUP]);
    let settle = |c: &mut crate::model::Connected, cam: &Camera, view: [f64; 2]| {
        for step in 0..30_000 {
            c.core.poll(f64::from(step));
            let p = c.core.plan(cam, view, 1.0, f64::from(step));
            if p.sharp && c.core.pyramid().fetcher.counts() == (0, 0) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("not sharp");
    };
    let (cam, view) = level1();
    settle(&mut c, &cam, view);
    assert_eq!(crate::drc::tilelayer::max_bin(&c, 1), 50);
    // A view of the sparse tile (1, 1, 1) alone, at the same level.
    let w = world();
    let side = w.side() as f64;
    let sparse = Camera {
        center: [
            f64::from(w.origin[0]) + side * 0.75,
            f64::from(w.origin[1]) + side * 0.75,
        ],
        scale: w.px_per_dbu(1),
    };
    settle(&mut c, &sparse, [256.0, 256.0]);
    assert!(
        c.core.loaded(DRC_BIN_GROUP, id(1, 0, 0)).is_none(),
        "out of view"
    );
    assert_eq!(crate::drc::tilelayer::max_bin(&c, 1), 50, "the legend held");
}

/// Every tile of levels 0 to 3, labelled with its address.
fn four_levels(script: &Script, cid: &str) {
    for z in 0..=3u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                script.put(cid, &labelled(id(z, x, y), &format!("{z}{x}{y}")));
            }
        }
    }
}

#[test]
fn no_frame_between_two_plans_draws_coarser_than_the_plan_before() {
    let script = Arc::new(Script::default());
    four_levels(&script, OLD);
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 16 << 20, Arc::new(|| {}));
    let mut step = 0.0;
    let mut settle = |c: &mut Core, cam: &Camera, view: [f64; 2]| -> Plan {
        for _ in 0..30_000 {
            step += 1.0;
            c.poll(step);
            let p = c.plan(cam, view, 1.0, step);
            if p.sharp && c.pyramid().fetcher.counts() == (0, 0) {
                return p;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("not sharp");
    };
    let (far, far_view) = at_level(2, 512.0, 0.0);
    let (near, near_view) = at_level(3, 1024.0, 0.0);
    assert_eq!(settle(&mut c, &far, far_view).z, 2);
    // Zoom in: the first frame draws the tiles of level 2 over the area, not the root.
    let p = c.plan(&near, near_view, 1.0, 9000.0);
    assert_eq!(p.z, 3);
    assert!(
        p.no_hole && p.draws.iter().all(|d| d.source.z >= 2),
        "{:?}",
        p.draws
    );
    assert_eq!(settle(&mut c, &near, near_view).z, 3);
    // Zoom out: the first frame draws the tiles of level 3 it still has, not the root.
    let p = c.plan(&far, far_view, 1.0, 9001.0);
    assert_eq!(p.z, 2);
    assert!(p.no_hole && !p.draws.is_empty());
    // Each area is drawn from itself (a decoded ancestor of the plan before) or from finer
    // tiles, never from coarser ones.
    assert!(
        p.draws
            .iter()
            .all(|d| d.source == d.area || d.source.z >= 3),
        "{:?}",
        p.draws.iter().map(|d| d.source).collect::<Vec<_>>()
    );
    // Once sharp the level-3 blobs leave the kept set again.
    assert_eq!(settle(&mut c, &far, far_view).z, 2);
    assert!(c.loaded(P, id(3, 3, 3)).is_none());
}

#[test]
fn the_cut_keeps_the_gpu_bytes_of_the_plan_under_half_of_the_cap() {
    // Rasters compress to a few kB but take 128 kB each on the GPU: 64 of them and their 21
    // ancestors are 10.6 MiB, over half of a cap of 8 MiB, while their compressed bytes are far
    // under it.
    let mut c = core(8 << 20);
    c.insert(id(3, 0, 0), Some(raster_tile(id(3, 0, 0))));
    let (cam, view) = at_level(3, 4096.0, 0.0);
    let p = c.plan(&cam, view, 1.0, 0.0);
    assert!(p.reduced > 0, "level {} for 64 raster tiles", p.z);
    // A view of nine of them and their nine ancestors fits (2.25 MiB, under 3/8 of the cap).
    let (cam, view) = at_level(3, 512.0, 0.0);
    assert_eq!(c.plan(&cam, view, 1.0, 1.0).reduced, 0);
}

#[test]
fn an_upload_followed_by_the_free_of_its_blob_is_dropped_with_its_rasters() {
    let mut c = core(16 << 20);
    let t = id(3, 0, 0);
    c.insert(t, Some(raster_tile(t)));
    // Sent, not acknowledged: the GPU may not have applied it yet.
    assert_eq!(uploaded(&c.take_gpu_work()), vec![t]);
    // A plan elsewhere frees it.
    let (cam, view) = at_level(0, 256.0, 0.0);
    let _ = c.plan(&cam, view, 1.0, 0.0);
    let work = c.take_gpu_work();
    assert!(uploaded(&work).is_empty(), "the upload went with its free");
    assert!(
        work.ops
            .iter()
            .any(|o| matches!(o, GpuOp::Evict(k) if *k == (P, t)))
    );
    assert!(c.memory().decoded_cpu_bytes < sc_tiles::RASTER_LEN / 2);
}

#[test]
fn a_gpu_that_does_not_answer_is_cleared_and_the_kept_blobs_keep_their_pick_data() {
    let mut c = core(16 << 20);
    let root = id(0, 0, 0);
    c.insert(root, Some(labelled(root, "r")));
    let (cam, view) = at_level(0, 256.0, 0.0);
    assert!(c.plan(&cam, view, 1.0, 0.0).sharp);
    // More operations than the outbox holds. The first list has them all: a GPU that answers
    // takes any number of tiles at once.
    for n in 0..=OUTBOX_MAX as u32 {
        c.active.pending.push(GpuOp::Evict((P, id(12, n, 0))));
    }
    let work = c.take_gpu_work();
    assert!(!has_clear(&work) && work.ops.len() > OUTBOX_MAX);
    // None of them is acknowledged.
    let work = c.take_gpu_work();
    assert!(has_clear(&work) && work.ops.len() == 1);
    // The root is still drawn and picked, and decoded again for its upload.
    assert_eq!(label(&mut c, root), "r");
    assert!(c.pyramid().fetcher.pending((P, root)), "a decode is queued");
    assert!(
        c.plan(&cam, view, 1.0, 1.0)
            .draws
            .iter()
            .any(|d| d.source == root)
    );
}

#[test]
fn after_a_clear_the_gpu_gets_the_kept_blobs_again_also_when_their_decode_was_dropped() {
    let script = Arc::new(Script::default());
    for z in 0..=2u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                script.put(OLD, &labelled(id(z, x, y), &format!("{z}{x}{y}")));
            }
        }
    }
    let source: Arc<dyn TileSource> = script.clone();
    // One fetch thread, so a request that waits holds the decodes behind it.
    let mut c = Core::new(source, meta(OLD), 1, 16 << 20, Arc::new(|| {}));
    let side = world().side() as f64;
    let a = at_level(2, 512.0, -side / 4.0);
    let b = at_level(2, 512.0, side / 4.0);
    let mut step = 0.0;
    let mut frame = |c: &mut Core, (cam, view): (Camera, [f64; 2])| -> (Plan, GpuWork) {
        step += 1.0;
        c.poll(step);
        let p = c.plan(&cam, view, 1.0, step);
        (p, acked(c))
    };
    let mut left = None;
    for _ in 0..30_000 {
        let (p, _) = frame(&mut c, a);
        if p.sharp && c.pyramid().fetcher.counts() == (0, 0) {
            left = Some(p);
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let left = left.expect("view A settles");
    // To view B, whose tiles wait at the source: A stays kept, B is not sharp.
    for t in [id(2, 2, 1), id(2, 3, 1), id(2, 2, 2), id(2, 3, 2)] {
        script.hold(OLD, t);
    }
    let (p, _) = frame(&mut c, b);
    assert!(!p.sharp);
    // The GPU does not answer: it is cleared, and every decoded blob is decoded again.
    for n in 0..=OUTBOX_MAX as u32 {
        c.active.pending.push(GpuOp::Evict((P, id(12, n, 0))));
    }
    assert!(!has_clear(&c.take_gpu_work()), "sent for the first time");
    assert!(has_clear(&c.take_gpu_work()));
    // A plan of B drops the queued decodes of A's tiles (they are not in B's view).
    let _ = frame(&mut c, b);
    for t in [id(2, 2, 1), id(2, 3, 1), id(2, 2, 2), id(2, 3, 2)] {
        script.release(OLD, t);
    }
    // Back to A: its tiles are uploaded again.
    let mut uploads: Vec<TileId> = Vec::new();
    for _ in 0..30_000 {
        let (_, w) = frame(&mut c, a);
        uploads.extend(uploaded(&w));
        if left.needed.iter().all(|t| uploads.contains(t)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    for t in &left.needed {
        assert!(uploads.contains(t), "{t:?} has no GPU copy");
    }
}

#[test]
fn a_view_left_and_returned_to_before_the_new_one_is_sharp_is_drawn_from_itself() {
    let script = Arc::new(Script::default());
    for z in 0..=2u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                script.put(OLD, &labelled(id(z, x, y), &format!("{z}{x}{y}")));
            }
        }
    }
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 16 << 20, Arc::new(|| {}));
    let side = world().side() as f64;
    let (a, a_view) = at_level(2, 512.0, -side / 4.0);
    let (b, b_view) = at_level(2, 512.0, side / 4.0);
    let mut left = None;
    for step in 0..30_000 {
        c.poll(f64::from(step));
        let p = c.plan(&a, a_view, 1.0, f64::from(step));
        if p.sharp && c.pyramid().fetcher.counts() == (0, 0) {
            left = Some(p);
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let left = left.expect("view A settles");
    // To B, whose tiles have not come yet (no poll), and back.
    let to_b = c.plan(&b, b_view, 1.0, 5000.0);
    assert!(!to_b.sharp);
    assert!(left.needed.iter().all(|t| !to_b.needed.contains(t)));
    let back = c.plan(&a, a_view, 1.0, 5001.0);
    assert!(back.sharp, "A is still decoded");
    assert!(back.draws.iter().all(|d| d.source == d.area));
    for t in &left.needed {
        assert!(
            !c.pyramid().fetcher.pending((P, *t)),
            "{t:?} is asked for again"
        );
    }
}

#[test]
fn the_real_gpu_bytes_of_the_kept_blobs_cut_one_more_level() {
    let cap = 4 << 20;
    let mut c = core(cap);
    // One small vector blob seen: the estimate of level 3 is far under the cap.
    c.insert(id(3, 0, 0), Some(labelled(id(3, 0, 0), "x")));
    let (cam, view) = at_level(3, 4096.0, 0.0);
    assert_eq!(c.plan(&cam, view, 1.0, 0.0).z, 3);
    // Seventeen blobs of the plan turn out to hold a raster each: 2.1 MiB on the GPU, over half
    // of the cap, though their bytes in the cache are small and the estimate did not see them.
    let keep = c.active.keep.clone();
    let mut kept: Vec<Key> = keep.iter().copied().filter(|k| k.1.z == 3).collect();
    kept.sort_by_key(|k| k.1);
    for k in &kept[..17] {
        let f = fetched(k.1, &raster_tile(k.1));
        let e = Entry::Blob {
            bytes: f.bytes,
            pick: Some(Arc::new(f.loaded)),
        };
        let size = e.size();
        c.active.cache.insert(*k, e, size, &keep);
    }
    assert!(c.active.kept_bytes() < cap / 2);
    assert!(c.active.kept_gpu_bytes() > cap / 2);
    assert_eq!(c.plan(&cam, view, 1.0, 1.0).z, 2);
}

#[test]
fn the_residency_keeps_the_bytes_of_its_tiles() {
    let mut c = core(16 << 20);
    let mut gpu: Residency<u64> = Residency::default();
    let size = |t: &u64| *t;
    for (n, t) in [id(1, 0, 0), id(1, 1, 0)].into_iter().enumerate() {
        c.insert(t, Some(labelled(t, "x")));
        let w = acked(&mut c);
        gpu.apply_sized(&w, |_| 10 + n as u64, size);
    }
    assert_eq!(gpu.bytes, 21);
    let (cam, view) = at_level(0, 256.0, 0.0);
    let _ = c.plan(&cam, view, 1.0, 0.0);
    let w = acked(&mut c);
    gpu.apply_sized(&w, |_| 99, size);
    assert_eq!((gpu.tiles.len(), gpu.bytes), (0, 0));
}

#[test]
fn a_pan_back_and_a_zoom_out_draw_from_a_close_ancestor_never_from_the_root() {
    let script = Arc::new(Script::default());
    for z in 0..=4u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                script.put(OLD, &labelled(id(z, x, y), &format!("{z}{x}{y}")));
            }
        }
    }
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 64 << 20, Arc::new(|| {}));
    let side = world().side() as f64;
    let mut step = 0.0;
    let mut settle = |c: &mut Core, (cam, view): (Camera, [f64; 2])| -> Plan {
        for _ in 0..30_000 {
            step += 1.0;
            c.poll(step);
            let p = c.plan(&cam, view, 1.0, step);
            if p.sharp && c.pyramid().fetcher.counts() == (0, 0) {
                return p;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("not sharp");
    };
    // The first frame after a move, before any decode came back: no root, at most two levels
    // coarser than the plan before.
    let first = |c: &mut Core, (cam, view): (Camera, [f64; 2]), old: u8, what: &str| {
        let p = c.plan(&cam, view, 1.0, 1e6);
        let sources: Vec<TileId> = p.draws.iter().map(|d| d.source).collect();
        assert!(p.no_hole && !sources.is_empty(), "{what}");
        assert!(
            sources.iter().all(|s| s.z > 0 && s.z + 2 >= old),
            "{what}: {sources:?}"
        );
    };
    // Views four tiles of level 4 wide: columns 8 to 11, then a pan by half the view to 10 to
    // 13, and back.
    let a = at_level(4, 2048.0, side / 8.0);
    let b = at_level(4, 2048.0, side / 4.0);
    assert_eq!(settle(&mut c, a).z, 4);
    assert_eq!(settle(&mut c, b).z, 4);
    first(&mut c, a, 4, "pan back");
    // Four tiles of level 3 wide (columns 4 to 7), a zoom in by two (level 4, columns 10 to
    // 13) and out again.
    let far = at_level(3, 2048.0, side / 4.0);
    let near = at_level(4, 2048.0, side / 4.0);
    assert_eq!(settle(&mut c, far).z, 3);
    assert_eq!(settle(&mut c, near).z, 4);
    first(&mut c, far, 4, "zoom out");
}

#[test]
fn a_view_whose_other_tiles_only_wait_after_failures_releases_the_view_before() {
    let script = Arc::new(Script::default());
    for z in 0..=2u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                script.put(OLD, &labelled(id(z, x, y), &format!("{z}{x}{y}")));
            }
        }
    }
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 2, 16 << 20, Arc::new(|| {}));
    let side = world().side() as f64;
    let (a, a_view) = at_level(2, 512.0, -side / 4.0);
    let (b, b_view) = at_level(2, 512.0, side / 4.0);
    let mut left = None;
    for step in 0..30_000 {
        c.poll(f64::from(step) * 0.001);
        let p = c.plan(&a, a_view, 1.0, f64::from(step) * 0.001);
        if p.sharp && c.pyramid().fetcher.counts() == (0, 0) {
            left = Some(p);
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let left = left.expect("view A settles");
    // The server goes away: every tile of B fails and waits before it is asked again.
    script.down.store(true, Ordering::SeqCst);
    let now = 10.0;
    for _ in 0..30_000 {
        c.poll(now);
        let _ = c.plan(&b, b_view, 1.0, now);
        if c.pyramid().fetcher.counts() == (0, 0) && c.pyramid().errors >= 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let p = c.plan(&b, b_view, 1.0, now + 0.5);
    assert!(p.no_hole && !p.sharp);
    // B cannot get sharper for now: A is released, not held for good.
    for t in &left.needed {
        assert!(c.loaded(P, *t).is_none(), "{t:?} is still held");
    }
}

#[test]
fn the_first_sharp_view_asks_for_its_own_tiles_only_and_the_ancestors_after() {
    let script = Arc::new(Script::default());
    for z in 0..=3u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                script.put(OLD, &labelled(id(z, x, y), &format!("{z}{x}{y}")));
            }
        }
    }
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 4, 16 << 20, Arc::new(|| {}));
    let (cam, view) = at_level(3, 1024.0, 0.0);
    // The requests the source got before each plan: a plan that is not sharp never asks for an
    // ancestor, so the requests before the first sharp plan are those of the plan without
    // ancestors, however fast the fetch threads are. (The sharp plan asks for the ancestors,
    // and the threads may take them at once.)
    let mut sharp = None;
    for step in 0..30_000 {
        c.poll(f64::from(step));
        let before = script.asked();
        let p = c.plan(&cam, view, 1.0, f64::from(step));
        if p.sharp {
            sharp = Some((p, before));
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let (p, asked) = sharp.expect("the view gets sharp");
    // Up to the first sharp frame: the tiles of the view and the root drawn meanwhile, nothing
    // else, as a plan without ancestors asks.
    let root = id(0, 0, 0);
    assert!(
        asked
            .iter()
            .all(|(_, t)| p.needed.contains(t) || *t == root),
        "{asked:?}"
    );
    // Then the ancestors.
    let ancestors: Vec<TileId> = super::ancestors_of(&p.needed);
    for step in 30_000..60_000 {
        c.poll(f64::from(step));
        let _ = c.plan(&cam, view, 1.0, f64::from(step));
        if ancestors.iter().all(|a| c.loaded(P, *a).is_some()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("the ancestors were not decoded after the view was sharp");
}

#[test]
fn the_tiles_under_a_known_empty_ancestor_count_as_known_in_the_view() {
    // Every tile of levels 0 to 3 but the tile (2, 1, 1) and its children, which the source has
    // not: an area of the layer with no shape.
    let empty = |t: TileId| t.z >= 2 && (t.x >> (t.z - 2), t.y >> (t.z - 2)) == (1, 1);
    let script = Arc::new(Script::default());
    for z in 0..=3u8 {
        for y in 0..(1u32 << z) {
            for x in 0..(1u32 << z) {
                let t = id(z, x, y);
                if !empty(t) {
                    script.put(OLD, &labelled(t, "x"));
                }
            }
        }
    }
    let source: Arc<dyn TileSource> = script.clone();
    let mut c = Core::new(source, meta(OLD), 4, 64 << 20, Arc::new(|| {}));
    let mut step = 0.0;
    let mut settle = |c: &mut Core, (cam, view): (Camera, [f64; 2])| -> Plan {
        for _ in 0..30_000 {
            step += 1.0;
            c.poll(step);
            let p = c.plan(&cam, view, 1.0, step);
            if p.sharp && c.pyramid().fetcher.counts() == (0, 0) {
                return p;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("not sharp");
    };
    // Level 2 knows the empty tile; then level 3 at a window of 3800 by 2000 pixels.
    let _ = settle(&mut c, at_level(2, 2048.0, 0.0));
    let w = world();
    let side = w.side() as f64;
    let cam = Camera {
        center: [
            f64::from(w.origin[0]) + side / 2.0,
            f64::from(w.origin[1]) + side / 2.0,
        ],
        scale: w.px_per_dbu(3),
    };
    let p = settle(&mut c, (cam, [3800.0, 2000.0]));
    assert!(
        p.needed.iter().any(|t| empty(*t)),
        "the view covers the empty area"
    );
    let (needed, known) = c.view_tiles(&[P]);
    assert_eq!(known, needed, "the view is drawn from known tiles");
}
