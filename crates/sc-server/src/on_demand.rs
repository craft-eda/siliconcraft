//! The layout tiles of a view that has no pyramid: each is built when it is asked for.
//!
//! A build reads every shape of the design, however many tiles it fills. So the requests that
//! arrive together share one build, and a build also fills what costs no second reading: every
//! group of a tile, and the tiles above it, which a client asks for next. The last tiles built
//! stay in memory up to a limit. One build runs at a time.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_db::Snapshot;
use rayon::ThreadPool;
use sc_tiles::{Meta, Survey, TileBlobs, TileId};
use tokio::sync::oneshot;

use crate::hub::lock;

/// The limits of the tiles built on request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How long a build waits for the requests that arrive with the first one.
    pub gather: Duration,
    /// The most asked tiles of one build. The tiles above them come on top: less than a third
    /// more, and one for each level.
    pub batch: usize,
    /// The bytes of the built tiles that stay in memory.
    pub kept_bytes: usize,
    /// The bytes of the rectangles of the rasters a build keeps in memory; the rest go to a
    /// scratch file of the run directory ([`sc_tiles::Spill`]).
    pub spill_bytes: usize,
    /// About the most bytes the tiles of one build take while they are built
    /// ([`sc_tiles::Survey::build_bytes_per_tile`]). A design of many layers gets fewer asked
    /// tiles in a build than `batch`, at least one; the tiles above them still come on top.
    pub build_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            gather: Duration::from_millis(20),
            batch: 64,
            kept_bytes: 256 << 20,
            spill_bytes: 1 << 30,
            build_bytes: 1 << 30,
        }
    }
}

type Answer = oneshot::Sender<Arc<TileBlobs>>;

/// The built tiles and the requests that wait.
#[derive(Default)]
struct Desk {
    /// The tiles in memory with the number of the last request for each.
    kept: BTreeMap<TileId, (Arc<TileBlobs>, u64)>,
    bytes: usize,
    asked: u64,
    waiting: BTreeMap<TileId, Vec<Answer>>,
    /// True while a task answers `waiting`.
    busy: bool,
    /// The builds started.
    #[cfg(test)]
    builds: u64,
}

impl Desk {
    fn find(&mut self, id: TileId) -> Option<Arc<TileBlobs>> {
        self.asked += 1;
        let (tile, last) = self.kept.get_mut(&id)?;
        *last = self.asked;
        Some(Arc::clone(tile))
    }

    /// Keeps `tiles` and lets the ones go that nobody asked for the longest, beyond `limit` bytes.
    fn keep(&mut self, tiles: &[Arc<TileBlobs>], limit: usize) {
        for t in tiles {
            self.bytes += t.bytes();
            if let Some(old) = self.kept.insert(t.id, (Arc::clone(t), self.asked)) {
                self.bytes -= old.0.bytes();
            }
        }
        if self.bytes <= limit {
            return;
        }
        let mut by_age: Vec<(u64, TileId)> = self.kept.iter().map(|(id, k)| (k.1, *id)).collect();
        by_age.sort_unstable();
        for (_, id) in by_age {
            if self.bytes <= limit {
                break;
            }
            if let Some(old) = self.kept.remove(&id) {
                self.bytes -= old.0.bytes();
            }
        }
    }

    /// Answers the waiting requests that a build has met since, and takes the next ones: at most
    /// `batch` tiles with who asked for them.
    fn next(&mut self, batch: usize) -> BTreeMap<TileId, Vec<Answer>> {
        for (id, answers) in std::mem::take(&mut self.waiting) {
            match self.find(id) {
                Some(tile) => answer(&tile, answers),
                None => {
                    self.waiting.insert(id, answers);
                }
            }
        }
        let rest = self.waiting.keys().nth(batch.max(1)).copied();
        let later = rest.map(|id| self.waiting.split_off(&id));
        std::mem::replace(&mut self.waiting, later.unwrap_or_default())
    }

    /// The asked tiles and the ones above them that are not in memory.
    fn to_build(&self, asked: &BTreeMap<TileId, Vec<Answer>>) -> Vec<TileId> {
        let mut ids: Vec<TileId> = asked.keys().copied().collect();
        for id in asked.keys() {
            let above = (0..id.z).map(|z| TileId {
                z,
                x: id.x >> (id.z - z),
                y: id.y >> (id.z - z),
            });
            ids.extend(above.filter(|a| !self.kept.contains_key(a)));
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

fn answer(tile: &Arc<TileBlobs>, to: Vec<Answer>) {
    for a in to {
        // A client that hung up does not wait any more.
        let _ = a.send(Arc::clone(tile));
    }
}

/// The tiles of one design, built on request.
pub(crate) struct OnDemand {
    snapshot: Arc<Snapshot>,
    survey: Survey,
    pool: ThreadPool,
    limits: Limits,
    /// The folder of the scratch files of the builds; `None` keeps everything in memory.
    scratch: Option<PathBuf>,
    desk: Mutex<Desk>,
    /// Why the last build failed (`TIL0005`), for the reply of its requests.
    failed: Mutex<Option<String>>,
}

impl OnDemand {
    pub(crate) fn new(
        snapshot: Arc<Snapshot>,
        survey: Survey,
        pool: ThreadPool,
        limits: Limits,
        scratch: Option<PathBuf>,
    ) -> Self {
        Self {
            snapshot,
            survey,
            pool,
            limits,
            scratch,
            desk: Mutex::default(),
            failed: Mutex::default(),
        }
    }

    /// Why the last build failed, when it did.
    pub(crate) fn failure(&self) -> Option<String> {
        lock(&self.failed).clone()
    }

    pub(crate) fn meta(&self) -> &Meta {
        self.survey.meta()
    }

    /// The tile `id`, built now unless it is in memory; empty when the grid does not have it.
    /// `None` when the build failed.
    pub(crate) async fn tile(self: &Arc<Self>, id: TileId) -> Option<Arc<TileBlobs>> {
        if !self.meta().world.has(id) {
            return Some(Arc::new(TileBlobs::empty(id)));
        }
        let rx = {
            let mut desk = lock(&self.desk);
            if let Some(tile) = desk.find(id) {
                return Some(tile);
            }
            let (tx, rx) = oneshot::channel();
            desk.waiting.entry(id).or_default().push(tx);
            if !std::mem::replace(&mut desk.busy, true) {
                tokio::spawn(Arc::clone(self).work());
            }
            rx
        };
        rx.await.ok()
    }

    /// The most asked tiles of one build: `batch`, fewer when their layers would take more than
    /// `build_bytes`, and at least one.
    fn batch(&self) -> usize {
        let per_tile = self.survey.build_bytes_per_tile().max(1);
        self.limits
            .batch
            .min(self.limits.build_bytes / per_tile)
            .max(1)
    }

    /// Builds what is asked for until nothing waits.
    async fn work(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.limits.gather).await;
            let (asked, ids) = {
                let mut desk = lock(&self.desk);
                let asked = desk.next(self.batch());
                if asked.is_empty() {
                    desk.busy = false;
                    return;
                }
                #[cfg(test)]
                {
                    desk.builds += 1;
                }
                let ids = desk.to_build(&asked);
                (asked, ids)
            };
            let me = Arc::clone(&self);
            let built = tokio::task::spawn_blocking(move || {
                let spill = sc_tiles::Spill {
                    dir: me.scratch.clone(),
                    budget: me.limits.spill_bytes,
                };
                me.pool.install(|| {
                    sc_tiles::build_tiles_with(&me.snapshot.design, &me.survey, &ids, &spill)
                })
            })
            .await;
            // A build that panicked or failed drops the senders, so its requests fail and the next
            // go on.
            let built = match built {
                Ok(Ok(built)) => built.tiles,
                Ok(Err(e)) => {
                    let why = format!("error[{}]: {e}", sc_tiles::codes::TIL0005.as_str());
                    *lock(&self.failed) = Some(why);
                    continue;
                }
                Err(_) => continue,
            };
            let built: Vec<Arc<TileBlobs>> = built.into_iter().map(Arc::new).collect();
            lock(&self.desk).keep(&built, self.limits.kept_bytes);
            let mut asked = asked;
            for tile in &built {
                if let Some(to) = asked.remove(&tile.id) {
                    answer(tile, to);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(z: u8, x: u32, y: u32) -> TileId {
        TileId { z, x, y }
    }

    /// The tiles of a small routed design on one thread, with the design kept by its folder.
    fn tiles(limits: Limits) -> (tempfile::TempDir, Arc<OnDemand>) {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = Arc::new(crate::testing::wired_db(dir.path()).snapshot());
        let survey = Survey::of(&snapshot.design, b"t", &sc_tiles::BuildOptions::default());
        let pool = craft_kernel::pool::pool(1).unwrap();
        let tiles = OnDemand::new(snapshot, survey, pool, limits, None);
        assert!(tiles.meta().world.zmax >= 2, "{:?}", tiles.meta().world);
        (dir, Arc::new(tiles))
    }

    /// Asks for all of `ids` at once.
    async fn ask(tiles: &Arc<OnDemand>, ids: &[TileId]) -> Vec<Arc<TileBlobs>> {
        let asked: Vec<_> = ids
            .iter()
            .map(|id| {
                let (tiles, id) = (Arc::clone(tiles), *id);
                tokio::spawn(async move { tiles.tile(id).await })
            })
            .collect();
        let mut out = Vec::new();
        for a in asked {
            out.push(a.await.unwrap().unwrap());
        }
        out
    }

    fn builds(tiles: &OnDemand) -> u64 {
        lock(&tiles.desk).builds
    }

    #[tokio::test]
    async fn requests_that_arrive_together_share_one_build_which_keeps_the_tiles_above() {
        let (_dir, tiles) = tiles(Limits {
            gather: Duration::from_millis(500),
            ..Limits::default()
        });
        let ids = [at(2, 0, 0), at(2, 3, 1), at(2, 0, 0), at(1, 0, 1)];
        let got = ask(&tiles, &ids).await;
        assert_eq!(got.iter().map(|t| t.id).collect::<Vec<_>>(), ids);
        assert!(got.iter().any(|t| !t.blobs.is_empty()));
        assert_eq!(builds(&tiles), 1);
        // The asked tiles and those above them are in memory; another one is not.
        ask(
            &tiles,
            &[at(0, 0, 0), at(1, 0, 0), at(1, 1, 0), at(2, 3, 1)],
        )
        .await;
        assert_eq!(builds(&tiles), 1);
        ask(&tiles, &[at(2, 1, 0)]).await;
        assert_eq!(builds(&tiles), 2);
        // What is in memory is what a build of its own gives.
        let alone = sc_tiles::build_tiles(&tiles.snapshot.design, &tiles.survey, &[at(1, 0, 0)]);
        assert_eq!(*ask(&tiles, &[at(1, 0, 0)]).await[0], alone[0]);
    }

    #[tokio::test]
    async fn a_build_has_at_most_the_batch_of_asked_tiles_and_all_are_answered() {
        let (_dir, tiles) = tiles(Limits {
            gather: Duration::from_millis(200),
            batch: 3,
            ..Limits::default()
        });
        let ids: Vec<TileId> = (0..8).map(|i| at(2, i % 4, i / 4)).collect();
        let got = ask(&tiles, &ids).await;
        assert_eq!(got.iter().map(|t| t.id).collect::<Vec<_>>(), ids);
        assert_eq!(builds(&tiles), 3);
    }

    #[tokio::test]
    async fn the_build_bytes_lower_the_batch_to_what_fits_and_never_below_one() {
        let with = |build_bytes| Limits {
            gather: Duration::from_millis(200),
            build_bytes,
            ..Limits::default()
        };
        let (_d1, wide) = tiles(with(usize::MAX));
        assert_eq!(wide.batch(), Limits::default().batch);
        let per_tile = wide.survey.build_bytes_per_tile();
        assert!(per_tile > 0);
        let (_d2, none) = tiles(with(0));
        assert_eq!(none.batch(), 1);
        let (_d3, two) = tiles(with(2 * per_tile + per_tile / 2));
        assert_eq!(two.batch(), 2);
        let ids: Vec<TileId> = (0..6).map(|i| at(2, i % 4, i / 4)).collect();
        let got = ask(&two, &ids).await;
        assert_eq!(got.iter().map(|t| t.id).collect::<Vec<_>>(), ids);
        assert_eq!(builds(&two), 3);
    }

    #[tokio::test]
    async fn a_tile_outside_the_grid_is_empty_and_costs_no_build() {
        let (_dir, tiles) = tiles(Limits::default());
        for id in [at(255, 0, 0), at(1, 2, 0), at(0, 0, u32::MAX)] {
            assert_eq!(*ask(&tiles, &[id]).await[0], TileBlobs::empty(id));
        }
        assert_eq!(builds(&tiles), 0);
    }

    #[test]
    fn the_tile_asked_for_the_longest_ago_goes_first() {
        let tile = |x: u32, bytes: usize| {
            Arc::new(TileBlobs {
                id: at(9, x, 0),
                blobs: vec![(0, vec![0; bytes], [0; 16])],
            })
        };
        let mut desk = Desk::default();
        for x in 0..3 {
            desk.keep(&[tile(x, 10)], 30);
            assert!(desk.find(at(9, x, 0)).is_some());
        }
        assert!(desk.find(at(9, 0, 0)).is_some());
        desk.keep(&[tile(3, 10)], 30);
        let kept = |d: &Desk| d.kept.keys().map(|t| t.x).collect::<Vec<_>>();
        assert_eq!(kept(&desk), [0, 2, 3]);
        assert_eq!(desk.bytes, 30);
        // The same tile again counts once.
        desk.keep(&[tile(3, 10)], 30);
        assert_eq!((kept(&desk), desk.bytes), (vec![0, 2, 3], 30));
        desk.keep(&[tile(4, 50)], 30);
        assert_eq!((kept(&desk), desk.bytes), (vec![], 0));
    }
}
