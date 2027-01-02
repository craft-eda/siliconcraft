//! The tiles of a design that are asked for, built without the others.
//!
//! One pass over the shapes of the design gives each rectangle to the asked tiles it overlaps
//! ([`Shapes`], the same rectangles as those of the whole pyramid). A layer is a list of
//! rectangles or a raster, as the pyramid decides it for the level ([`Survey`]).
//!
//! A raster is what the pyramid makes of it: the coverage of the tiles of the first level that is a
//! list, where a sample is never more than full, and from there the mean of four samples for each
//! level up. So the rectangles of the raster layers are kept, cut at the edges of a region of the
//! grid ([`Pile`]), and the regions are then drawn one by one from that level up ([`Drawing`]).
//!
//! Memory: 8 bytes for each piece of a rectangle of a raster layer in the asked tiles (24 bytes for
//! a layer of large shapes, which has few), up to the budget of a [`Spill`]; past it the full
//! blocks of pieces go to a scratch file and are read back when their region is drawn, so a pile
//! holds one block at most. Then one raster for each raster layer of an asked tile, and for each
//! thread one raster per level between a region and the first level that is a list. What a tile
//! holds is the same whatever tiles are built with it, at any thread count and whether its pieces
//! went to the scratch file or not.
//!
//! The pyramid differs only where a tile of the finest level holds more than the cap of a layer:
//! it adds levels there, and this builder makes that layer of that tile a raster. The levels that
//! are lists can differ when only rectangles that an object has twice take a tile over the cap.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a piece is cut to a region of the grid, and its corners are offsets in the region"
)]

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use craft_db::Design;
use rayon::prelude::*;

use crate::build::{Ln, Node, groups_of, halve, is_named, keep_overlay, quarter, rasterize, span};
use crate::geometry::{Leaf, Shapes};
use crate::survey::Survey;
use crate::{Feature, Layer, RASTER, RASTER_LEN, TileId, World, encode, zeroed_raster};

/// The level of the regions: 4096 of them at most, and few enough levels above it that a region
/// has a sample in the raster of the root.
const REGION_LEVEL: u8 = 6;
/// Pieces in a block of a pile: 4 KiB.
const BLOCK: usize = 512;
/// Whole rectangles in a block of a pile: about 4 KiB.
const WHOLE_BLOCK: usize = 170;
/// The buffers that gather full blocks for the scratch file, so that it is written a stripe at a
/// time and the writes of the threads seldom meet.
const STRIPES: usize = 64;
/// The bytes of a stripe: its blocks go to the file together.
const STRIPE_BYTES: usize = 1 << 20;

/// The blobs of one tile: one for each group that has something in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileBlobs {
    /// Where the tile is.
    pub id: TileId,
    /// The group, the compressed blob and the first 16 bytes of its `blake3` hash, by group.
    pub blobs: Vec<(u16, Vec<u8>, [u8; 16])>,
}

impl TileBlobs {
    /// An empty tile.
    #[must_use]
    pub fn empty(id: TileId) -> TileBlobs {
        TileBlobs {
            id,
            blobs: Vec::new(),
        }
    }

    /// The bytes of the blobs.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.blobs.iter().map(|b| b.1.len()).sum()
    }
}

type Raster = Box<[u8; RASTER_LEN]>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A layer of a tile while it is built.
#[derive(Default)]
struct Cell {
    /// The rectangles, or, when the layer is a raster, those that stay vectors on top of it.
    feats: Mutex<Vec<Feature>>,
    /// Something of the layer is in the tile.
    touched: AtomicBool,
    /// The raster of a raster layer, once something is drawn.
    raster: Mutex<Option<Raster>>,
}

impl Cell {
    fn finish(self, raster: bool, cap: usize, id: TileId, world: &World) -> Ln {
        let own = |m: Mutex<Vec<Feature>>| m.into_inner().unwrap_or_else(PoisonError::into_inner);
        if !self.touched.into_inner() {
            return Ln::Empty;
        }
        let mut feats = own(self.feats);
        feats.sort_unstable();
        // As in the pyramid: the finest level has a rectangle as often as its object has it.
        if id.z < world.zmax {
            feats.dedup();
        }
        let drawn = self
            .raster
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        if raster {
            if feats.len() > cap {
                feats.clear();
            }
            return Ln::Raster(feats, drawn.unwrap_or_else(zeroed_raster));
        }
        if feats.len() <= cap {
            return Ln::Vector(feats);
        }
        // Only a tile of the finest level: a coarser level with such a tile is a raster.
        let rects = feats.iter().map(|f| f.rect);
        Ln::Raster(
            Vec::new(),
            rasterize(rects, id.bounds(world), world.tile_side(id.z)),
        )
    }
}

/// A tile while it is built.
struct Open {
    id: TileId,
    /// By slot of the layer.
    cells: Vec<Cell>,
    /// The objects that are named in the tile and the ids of their names.
    names: Mutex<Vec<(u64, u32)>>,
}

/// The asked tiles of one level.
struct Level {
    z: u8,
    /// Row, column and index of each tile, in order.
    tiles: Vec<(u32, u32, usize)>,
    /// First and last column and row of them.
    window: [u32; 4],
}

impl Level {
    fn new(z: u8, mut tiles: Vec<(u32, u32, usize)>) -> Self {
        tiles.sort_unstable();
        let window = tiles.iter().fold([u32::MAX, u32::MAX, 0, 0], |w, t| {
            [w[0].min(t.1), w[1].min(t.0), w[2].max(t.1), w[3].max(t.0)]
        });
        Self { z, tiles, window }
    }

    /// The asked tiles in `span` (columns and rows, inclusive), with their indices.
    fn each(&self, span: [u32; 4]) -> impl Iterator<Item = &(u32, u32, usize)> {
        let [x0, y0, x1, y1] = [
            span[0].max(self.window[0]),
            span[1].max(self.window[1]),
            span[2].min(self.window[2]),
            span[3].min(self.window[3]),
        ];
        let from = if x0 > x1 || y0 > y1 {
            self.tiles.len()
        } else {
            self.tiles.partition_point(|t| (t.0, t.1) < (y0, x0))
        };
        self.tiles[from..]
            .iter()
            .take_while(move |t| t.0 <= y1)
            .filter(move |t| t.1 >= x0 && t.1 <= x1)
    }

    /// The index of the tile at `(x, y)`, if it is asked for.
    fn find(&self, x: u32, y: u32) -> Option<usize> {
        self.each([x, y, x, y]).next().map(|t| t.2)
    }
}

/// A rectangle with its object.
type Whole = (u64, [i32; 4]);

/// What a raster is drawn from: a whole rectangle, or a piece of one in a region.
trait Drawn: Copy + Ord + Send {
    /// The rectangle in database units; `origin` is the lower-left corner of the region.
    fn rect(&self, origin: [i64; 2]) -> [i32; 4];
}

impl Drawn for Whole {
    fn rect(&self, _: [i64; 2]) -> [i32; 4] {
        self.1
    }
}

impl Drawn for [u16; 4] {
    fn rect(&self, origin: [i64; 2]) -> [i32; 4] {
        let at = |v: u16, axis: usize| (origin[axis] + i64::from(v)) as i32;
        [
            at(self[0], 0),
            at(self[1], 1),
            at(self[2], 0) + 1,
            at(self[3], 1) + 1,
        ]
    }
}

/// Where a build keeps the rectangles of its rasters: in memory up to `budget` bytes, past it in
/// an unlinked file of `dir`. Without a folder everything stays in memory.
#[derive(Clone, Debug)]
pub struct Spill {
    /// The folder of the scratch file.
    pub dir: Option<PathBuf>,
    /// The bytes of the blocks of pieces that stay in memory.
    pub budget: usize,
}

impl Spill {
    /// Everything in memory.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            dir: None,
            budget: usize::MAX,
        }
    }
}

/// The scratch file of a build could not be written or read again (`TIL0005`).
#[derive(Debug, thiserror::Error)]
#[error("the scratch file of a tile build in {dir} cannot be {what}: {error}")]
pub struct SpillError {
    /// The folder of the scratch file.
    pub dir: String,
    /// `written` or `read`.
    pub what: &'static str,
    /// The error of the operating system.
    pub error: std::io::Error,
}

/// The tiles of a build and the bytes it wrote to its scratch file.
#[derive(Debug)]
pub struct Built {
    /// One entry for each different address asked for, in order.
    pub tiles: Vec<TileBlobs>,
    /// The bytes written to the scratch file; 0 when everything stayed in memory.
    pub spilled: u64,
}

/// The blocks of a build: those in memory against the budget, and the scratch file.
struct Store<'a> {
    spill: &'a Spill,
    /// The bytes of the full blocks in memory.
    held: AtomicUsize,
    file: OnceLock<std::io::Result<File>>,
    /// The end of the scratch file: the stripes take their room there before they are written.
    end: AtomicU64,
    stripes: Vec<Mutex<Stripe>>,
    failed: Mutex<Option<SpillError>>,
}

/// Blocks on their way to the scratch file, and where they go.
#[derive(Default)]
struct Stripe {
    bytes: Vec<u8>,
    at: u64,
}

impl<'a> Store<'a> {
    fn new(spill: &'a Spill) -> Self {
        Self {
            spill,
            held: AtomicUsize::new(0),
            file: OnceLock::new(),
            end: AtomicU64::new(0),
            stripes: (0..STRIPES).map(|_| Mutex::default()).collect(),
            failed: Mutex::new(None),
        }
    }

    fn file(&self) -> Option<&File> {
        let dir = self.spill.dir.as_deref()?;
        match self.file.get_or_init(|| tempfile::tempfile_in(dir)) {
            Ok(f) => Some(f),
            Err(e) => {
                self.fail("written", std::io::Error::new(e.kind(), e.to_string()));
                None
            }
        }
    }

    /// Writes the blocks of `stripe` and empties it.
    fn flush(&self, stripe: &mut Stripe) {
        if stripe.bytes.is_empty() {
            return;
        }
        if let Some(file) = self.file()
            && let Err(e) = write_at(file, &stripe.bytes, stripe.at)
        {
            self.fail("written", e);
        }
        stripe.bytes.clear();
    }

    /// Writes the blocks that wait in the stripes: before a block is read again.
    fn flush_all(&self) {
        for s in &self.stripes {
            self.flush(&mut lock(s));
        }
    }

    fn fail(&self, what: &'static str, error: std::io::Error) {
        let dir = self
            .spill
            .dir
            .as_deref()
            .unwrap_or(Path::new(""))
            .display()
            .to_string();
        lock(&self.failed).get_or_insert(SpillError { dir, what, error });
    }

    /// Puts `bytes` on their way to the scratch file when the blocks in memory are over the
    /// budget, and gives where they go; `None` keeps the block in memory. `key` picks the stripe.
    fn put(&self, bytes: &[u8], key: usize) -> Option<u64> {
        self.spill.dir.as_ref()?;
        if self.held.fetch_add(bytes.len(), Ordering::Relaxed) + bytes.len() <= self.spill.budget {
            return None;
        }
        self.held.fetch_sub(bytes.len(), Ordering::Relaxed);
        let mut stripe = lock(&self.stripes[key % STRIPES]);
        if stripe.bytes.len() + bytes.len() > STRIPE_BYTES {
            self.flush(&mut stripe);
        }
        if stripe.bytes.is_empty() {
            stripe.at = self.end.fetch_add(STRIPE_BYTES as u64, Ordering::Relaxed);
        }
        let at = stripe.at + stripe.bytes.len() as u64;
        stripe.bytes.extend_from_slice(bytes);
        Some(at)
    }

    /// The `len` bytes at `at` of the scratch file.
    fn get(&self, at: u64, len: usize) -> Vec<u8> {
        let mut out = vec![0; len];
        if let Some(Ok(file)) = self.file.get()
            && let Err(e) = read_at(file, &mut out, at)
        {
            self.fail("read", e);
        }
        out
    }
}

#[cfg(unix)]
fn write_at(file: &File, bytes: &[u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, at)
}

#[cfg(unix)]
fn read_at(file: &File, out: &mut [u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, out, at)
}

#[cfg(not(unix))]
fn write_at(_: &File, _: &[u8], _: u64) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(not(unix))]
fn read_at(_: &File, _: &mut [u8], _: u64) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// A block of a pile in the scratch file: where, and how many entries.
#[derive(Clone, Copy)]
struct Out {
    at: u64,
    len: u32,
}

/// The rectangles over one region.
#[derive(Default)]
struct Pile {
    /// The pieces of rectangles in a region of at most 2^16 units: the lower-left corner and the
    /// last unit, as offsets in the region. In blocks, so that a long list is not copied when it
    /// grows; the last block takes the next pieces.
    pieces: Vec<Vec<[u16; 4]>>,
    /// The rectangles of a larger region, and those of which each object counts once, in blocks.
    whole: Vec<Vec<Whole>>,
    /// The blocks of pieces in the scratch file, in order before those in memory.
    pieces_out: Vec<Out>,
    /// The blocks of whole rectangles in the scratch file, in order before those in memory.
    whole_out: Vec<Out>,
}

/// Adds `v` to the last block of `blocks`. A full block goes to the scratch file when the store
/// takes it, else a new block starts.
fn add<T>(
    blocks: &mut Vec<Vec<T>>,
    out: &mut Vec<Out>,
    v: T,
    cap: usize,
    (store, key): (&Store<'_>, usize),
    encode: impl Fn(&[T]) -> Vec<u8>,
) {
    if blocks.last().is_some_and(|b| b.len() == cap)
        && let Some(full) = blocks.last_mut()
        && let Some(at) = store.put(&encode(full), key)
    {
        out.push(Out {
            at,
            len: u32::try_from(full.len()).unwrap_or(u32::MAX),
        });
        full.clear();
    } else if blocks.last().is_none_or(|b| b.len() == cap) {
        blocks.push(Vec::with_capacity(cap));
    }
    if let Some(block) = blocks.last_mut() {
        block.push(v);
    }
}

fn piece_bytes(p: &[[u16; 4]]) -> Vec<u8> {
    p.iter().flatten().flat_map(|v| v.to_le_bytes()).collect()
}

fn whole_bytes(w: &[Whole]) -> Vec<u8> {
    let mut out = Vec::with_capacity(w.len() * 24);
    for (object, r) in w {
        out.extend(object.to_le_bytes());
        for v in r {
            out.extend(v.to_le_bytes());
        }
    }
    out
}

impl Pile {
    /// Adds the part of `rect` in the region `b`.
    fn push(&mut self, rect: [i32; 4], b: [i64; 4], store: (&Store<'_>, usize)) {
        let r = rect.map(i64::from);
        let cut = [
            r[0].max(b[0]) - b[0],
            r[1].max(b[1]) - b[1],
            r[2].min(b[2]) - 1 - b[0],
            r[3].min(b[3]) - 1 - b[1],
        ];
        if cut[2] < cut[0] || cut[3] < cut[1] {
            return;
        }
        let piece = cut.map(|v| v as u16);
        add(
            &mut self.pieces,
            &mut self.pieces_out,
            piece,
            BLOCK,
            store,
            piece_bytes,
        );
    }

    fn push_whole(&mut self, w: Whole, store: (&Store<'_>, usize)) {
        add(
            &mut self.whole,
            &mut self.whole_out,
            w,
            WHOLE_BLOCK,
            store,
            whole_bytes,
        );
    }

    fn is_empty(&self) -> bool {
        self.pieces.is_empty() && self.whole.is_empty()
    }

    /// The pieces, as they are kept: a raster is drawn from them as they are.
    fn pieces(&mut self, store: &Store<'_>) -> Vec<[u16; 4]> {
        let mut out = Vec::new();
        for o in std::mem::take(&mut self.pieces_out) {
            let bytes = store.get(o.at, o.len as usize * 8);
            for c in bytes.as_chunks::<8>().0 {
                let v = |k: usize| u16::from_le_bytes([c[2 * k], c[2 * k + 1]]);
                out.push([v(0), v(1), v(2), v(3)]);
            }
        }
        out.extend(std::mem::take(&mut self.pieces).into_iter().flatten());
        out
    }

    /// The whole rectangles.
    fn wholes(self, store: &Store<'_>) -> Vec<Whole> {
        let mut out = Vec::new();
        for o in self.whole_out {
            let bytes = store.get(o.at, o.len as usize * 24);
            for c in bytes.as_chunks::<24>().0 {
                let (object, rect) = c.split_at(8);
                let object = object
                    .iter()
                    .rev()
                    .fold(0u64, |o, b| (o << 8) | u64::from(*b));
                let v = |k: usize| {
                    let x = &rect[4 * k..4 * k + 4];
                    i32::from_le_bytes([x[0], x[1], x[2], x[3]])
                };
                out.push((object, [v(0), v(1), v(2), v(3)]));
            }
        }
        out.extend(self.whole.into_iter().flatten());
        out
    }
}

/// The rasters of one layer in the asked tiles.
struct Drawing<'a> {
    slot: usize,
    /// The first level that is a list: the rasters start from its tiles.
    from: u8,
    /// An object counts once in a tile of `from`: it is not the finest level.
    once: bool,
    /// The level of the regions, at most `from`.
    region: u8,
    /// The regions are kept in pieces.
    cut: bool,
    /// The asked levels above `from`.
    levels: &'a [Level],
    /// By row and column of the regions: nothing for one that no asked tile needs.
    piles: Vec<Option<Mutex<Pile>>>,
}

impl<'a> Drawing<'a> {
    /// `None` when no asked tile is a raster for the layer.
    fn new(slot: usize, world: &World, from: u8, levels: &'a [Level]) -> Option<Drawing<'a>> {
        let levels = &levels[..levels.partition_point(|l| l.z < from)];
        if levels.is_empty() {
            return None;
        }
        let region = from.min(REGION_LEVEL);
        let once = from < world.zmax;
        let mut d = Drawing {
            slot,
            from,
            once,
            region,
            cut: !once && world.tile_side(region) <= 1 << 16,
            levels,
            piles: Vec::new(),
        };
        let side = 1u32 << region;
        d.piles = (0..side * side)
            .map(|i| {
                let (x, y, z) = (i % side, i / side, region);
                let id = TileId { z, x, y };
                (d.whole(id) || d.inside(id)).then(Mutex::default)
            })
            .collect();
        Some(d)
    }

    /// An asked tile covers all of `id`.
    fn whole(&self, id: TileId) -> bool {
        let above = self.levels.iter().take_while(|l| l.z <= id.z);
        above
            .map(|l| l.find(id.x >> (id.z - l.z), id.y >> (id.z - l.z)))
            .any(|t| t.is_some())
    }

    /// An asked tile is a part of `id`.
    fn inside(&self, id: TileId) -> bool {
        self.levels.iter().filter(|l| l.z > id.z).any(|l| {
            let down = |v: u32| (v << (l.z - id.z), ((v + 1) << (l.z - id.z)) - 1);
            let ((x0, x1), (y0, y1)) = (down(id.x), down(id.y));
            l.each([x0, y0, x1, y1]).next().is_some()
        })
    }

    fn add(&self, world: &World, object: u64, rect: [i32; 4], store: &Store<'_>) {
        let [x0, y0, x1, y1] = span(world, self.region, rect);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let at = ((y << self.region) + x) as usize;
                if let Some(pile) = &self.piles[at] {
                    let z = self.region;
                    // The stripe of the blocks of the region and the layer.
                    let store = (store, at * 31 + self.slot);
                    if self.cut {
                        lock(pile).push(rect, TileId { z, x, y }.bounds(world), store);
                    } else {
                        lock(pile).push_whole((object, rect), store);
                    }
                }
            }
        }
    }

    /// The raster of the tile `id` over `rects`, with those of the asked tiles in it stored on the
    /// way. A part that no asked tile needs is left out.
    fn draw<R: Drawn>(
        &self,
        open: &[Open],
        world: &World,
        id: TileId,
        origin: [i64; 2],
        mut rects: Vec<R>,
    ) -> Raster {
        if id.z == self.from {
            if self.once {
                rects.sort_unstable();
                rects.dedup();
            }
            let rects = rects.iter().map(|r| r.rect(origin));
            return rasterize(rects, id.bounds(world), world.tile_side(id.z));
        }
        let whole = self.whole(id);
        let mut out = zeroed_raster();
        for (cx, cy) in [(0u32, 0u32), (1, 0), (0, 1), (1, 1)] {
            let child = TileId {
                z: id.z + 1,
                x: id.x * 2 + cx,
                y: id.y * 2 + cy,
            };
            if !whole && !self.whole(child) && !self.inside(child) {
                continue;
            }
            let b = child.bounds(world);
            let over = |r: &&R| {
                let r = r.rect(origin);
                i64::from(r[0]) < b[2]
                    && i64::from(r[2]) > b[0]
                    && i64::from(r[1]) < b[3]
                    && i64::from(r[3]) > b[1]
            };
            let part: Vec<R> = rects.iter().filter(over).copied().collect();
            if part.is_empty() {
                continue;
            }
            let raster = self.draw(open, world, child, origin, part);
            let at = quarter(cx as usize, cy as usize);
            halve(&raster[..], RASTER, &mut out[..], at, RASTER);
        }
        let asked = self.levels.iter().find(|l| l.z == id.z);
        if let Some(tile) = asked.and_then(|l| l.find(id.x, id.y)) {
            *lock(&open[tile].cells[self.slot].raster) = Some(out.clone());
        }
        out
    }

    /// Draws the region `at` of the pile and gives each asked tile above it its part.
    fn region(&self, open: &[Open], world: &World, at: usize, mut pile: Pile, store: &Store<'_>) {
        if pile.is_empty() {
            return;
        }
        let side = 1usize << self.region;
        let id = TileId {
            z: self.region,
            x: (at % side) as u32,
            y: (at / side) as u32,
        };
        let b = id.bounds(world);
        // A region is kept in pieces or in whole rectangles, never in both.
        let raster = if self.cut {
            self.draw(open, world, id, [b[0], b[1]], pile.pieces(store))
        } else {
            self.draw(open, world, id, [b[0], b[1]], pile.wholes(store))
        };
        let (mut part, mut width) = (raster.to_vec(), RASTER);
        for z in (0..self.region).rev() {
            let half = width / 2;
            let mut next = vec![0; half * half];
            halve(&part, width, &mut next, 0, half);
            (part, width) = (next, half);
            let up = self.region - z;
            let level = self.levels.iter().find(|l| l.z == z);
            let Some(tile) = level.and_then(|l| l.find(id.x >> up, id.y >> up)) else {
                continue;
            };
            let within = |v: u32| (v & ((1 << up) - 1)) as usize * width;
            let mut out = lock(&open[tile].cells[self.slot].raster);
            let out = out.get_or_insert_with(zeroed_raster);
            for (j, row) in part.chunks_exact(width).enumerate() {
                let to = (within(id.y) + j) * RASTER + within(id.x);
                out[to..to + width].copy_from_slice(row);
            }
        }
    }
}

struct Grid<'a> {
    world: World,
    survey: &'a Survey,
    levels: &'a [Level],
    /// By slot of the layer.
    drawings: Vec<Option<Drawing<'a>>>,
    /// The finest level with an asked tile.
    finest: u8,
}

/// Builds the tiles `ids` of `design`, of which `survey` is the survey, in memory: one entry for
/// each different address, in order. A tile outside the grid is empty. Runs on the current rayon
/// pool.
#[must_use]
pub fn build_tiles(design: &Design, survey: &Survey, ids: &[TileId]) -> Vec<TileBlobs> {
    // Without a scratch folder nothing is written, so the build cannot fail.
    build_tiles_with(design, survey, ids, &Spill::none()).map_or_else(|_| Vec::new(), |b| b.tiles)
}

/// [`build_tiles`] that keeps the rectangles of its rasters as `spill` says.
///
/// # Errors
/// [`SpillError`] when the scratch file cannot be made, written or read.
pub fn build_tiles_with(
    design: &Design,
    survey: &Survey,
    ids: &[TileId],
    spill: &Spill,
) -> Result<Built, SpillError> {
    let store = Store::new(spill);
    let world = survey.meta.world;
    let layers = survey.meta.layers.as_slice();
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let open: Vec<Open> = ids
        .iter()
        .filter(|t| world.has(**t))
        .map(|id| Open {
            id: *id,
            cells: layers.iter().map(|_| Cell::default()).collect(),
            names: Mutex::default(),
        })
        .collect();
    let mut by_level: BTreeMap<u8, Vec<(u32, u32, usize)>> = BTreeMap::new();
    for (at, t) in open.iter().enumerate() {
        let tiles = by_level.entry(t.id.z).or_default();
        tiles.push((t.id.y, t.id.x, at));
    }
    let levels: Vec<Level> = by_level
        .into_iter()
        .map(|(z, tiles)| Level::new(z, tiles))
        .collect();
    let mut grid = Grid {
        world,
        survey,
        levels: &levels,
        drawings: (0..layers.len())
            .map(|slot| Drawing::new(slot, &world, survey.vector_from[slot], &levels))
            .collect(),
        finest: levels.last().map_or(0, |l| l.z),
    };
    if !open.is_empty() {
        let shapes = Shapes::of(design);
        shapes.jobs.par_iter().for_each(|job| {
            // The survey has the notes.
            let _ = shapes.each(*job, |leaves| scatter(&grid, &open, leaves, &store));
        });
    }
    store.flush_all();
    if let Some(e) = lock(&store.failed).take() {
        return Err(e);
    }
    // A region is let go when it is drawn.
    grid.drawings.par_iter_mut().flatten().for_each(|d| {
        let piles = std::mem::take(&mut d.piles);
        let d = &*d;
        piles.into_par_iter().enumerate().for_each(|(at, pile)| {
            if let Some(pile) = pile {
                let pile = pile.into_inner().unwrap_or_else(PoisonError::into_inner);
                d.region(&open, &world, at, pile, &store);
            }
        });
    });
    let mut built: BTreeMap<TileId, TileBlobs> = open
        .into_par_iter()
        .map(|t| (t.id, close(design, survey, t)))
        .collect::<Vec<_>>()
        .into_iter()
        .collect();
    if let Some(e) = lock(&store.failed).take() {
        return Err(e);
    }
    let tiles = ids
        .into_iter()
        .map(|id| built.remove(&id).unwrap_or_else(|| TileBlobs::empty(id)))
        .collect();
    Ok(Built {
        tiles,
        spilled: store.end.load(Ordering::Relaxed),
    })
}

/// Gives each of `leaves` to the open tiles it overlaps and to the drawing of its layer.
fn scatter(grid: &Grid<'_>, open: &[Open], leaves: &[Leaf], store: &Store<'_>) {
    let world = &grid.world;
    for run in leaves.chunk_by(|a, b| a.layer == b.layer) {
        let layer = run[0].layer;
        let Ok(slot) = grid.survey.meta.layers.binary_search(&layer) else {
            continue;
        };
        let (from, macro_h) = (grid.survey.vector_from[slot], grid.survey.macro_h);
        // A macro is named in every tile it touches at every level, any other object only at the
        // finest level of the grid, in the tile of its lower-left corner.
        let everywhere = layer == Layer::MACROS;
        for leaf in run {
            let f = Feature {
                layer,
                object: leaf.object,
                rect: leaf.rect,
            };
            let finest = span(world, grid.finest, leaf.rect);
            let on_top = keep_overlay(macro_h, &f);
            for level in grid.levels {
                let up = grid.finest - level.z;
                let at = finest.map(|v| v >> up);
                for &(y, x, tile) in level.each(at) {
                    let t = &open[tile];
                    let cell = &t.cells[slot];
                    if !cell.touched.load(Ordering::Relaxed) {
                        cell.touched.store(true, Ordering::Relaxed);
                    }
                    if level.z >= from || on_top {
                        lock(&cell.feats).push(f);
                    }
                    if everywhere
                        || level.z == world.zmax && is_named(layer) && [x, y] == [at[0], at[1]]
                    {
                        lock(&t.names).push((leaf.object, leaf.name));
                    }
                }
            }
            if let Some(drawing) = &grid.drawings[slot] {
                drawing.add(world, leaf.object, leaf.rect, store);
            }
        }
    }
}

/// The blobs of a tile that has all its rectangles.
fn close(design: &Design, survey: &Survey, t: Open) -> TileBlobs {
    let mut names = std::mem::take(&mut *lock(&t.names));
    names.sort_unstable();
    names.dedup();
    let (id, cap, world) = (t.id, survey.feature_cap, &survey.meta.world);
    let mut node = Node {
        layers: t
            .cells
            .into_iter()
            .zip(&survey.vector_from)
            .map(|(c, from)| c.finish(id.z < *from, cap, id, world))
            .collect(),
        labels: names
            .into_iter()
            .map(|(object, name)| (object, design.names.get(name).to_string()))
            .collect(),
    };
    let (tiles, _) = groups_of(&survey.meta.layers, id, &mut node);
    TileBlobs {
        id,
        blobs: tiles
            .iter()
            .map(|(group, tile)| {
                let blob = encode(tile);
                let mut hash = [0u8; 16];
                hash.copy_from_slice(&blake3::hash(&blob).as_bytes()[..16]);
                (*group, blob, hash)
            })
            .collect(),
    }
}
