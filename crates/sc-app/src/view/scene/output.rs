use super::{
    Leaf, PublishedView, SceneIndex, ViewReservation, charge, coordinates, exhausted,
    geometry::{LAYERS, REASONS},
};
use sc_kernel::Job;
use sc_view::{
    error::ViewError,
    limits::Limits,
    request::{LayerKind, TileBounds, TileQuery},
    response::{LayerUnavailable, QueryResult, TechnologyLayer, TileMetadata},
    tile::{RecordValue, Tile, TileRecord},
};
use std::{collections::BinaryHeap, mem::size_of};

/// Canonical tile and correlated metadata, retaining allocation credit together.
pub struct TileOutput {
    data: TileData,
    _credit: ViewReservation,
}
/// Read-only contents of a credit-owning tile response.
#[derive(Debug)]
pub struct TileData {
    pub tile: Tile,
    pub metadata: QueryResult<TileMetadata>,
}
impl std::ops::Deref for TileOutput {
    type Target = TileData;
    fn deref(&self) -> &Self::Target {
        &self.data
    }
}
impl std::fmt::Debug for TileOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TileOutput")
            .field("tile", &self.tile)
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

pub(super) struct Selection {
    pub(super) heap: BinaryHeap<Leaf>,
    pub(super) cap: usize,
    pub(super) truncated: bool,
}
impl Selection {
    fn add(&mut self, leaf: Leaf) {
        if self.heap.len() < self.cap {
            self.heap.push(leaf);
        } else {
            self.truncated = true;
            if let Some(mut greatest) = self.heap.peek_mut()
                && leaf < *greatest
            {
                *greatest = leaf;
            }
        }
    }
}

fn clip(a: [i32; 4], b: [i32; 4]) -> Option<[i32; 4]> {
    let c = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (c[0] < c[2] && c[1] < c[3]).then_some(c)
}

fn metadata(
    index: &SceneIndex,
    q: &TileQuery,
    limits: &Limits,
) -> Result<Vec<LayerUnavailable>, ViewError> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(LayerKind::COUNT)
        .map_err(|_| exhausted("cannot allocate tile metadata"))?;
    for (i, layer) in LAYERS.into_iter().enumerate() {
        if !q.layers.contains(&layer) {
            continue;
        }
        let mut reasons = index.availability.reasons[i];
        let policy = layer == LayerKind::Labels && q.lod < 3;
        if policy {
            reasons |= 1 << 8;
        }
        if q.lod < 2 && index.availability.technology[i] {
            reasons |= 1 << 10;
        }
        if reasons == 0 {
            continue;
        }
        let len: usize = REASONS
            .iter()
            .enumerate()
            .filter(|(i, _)| reasons & (1 << i) != 0)
            .map(|(_, s)| s.len() + 2)
            .sum();
        if len.saturating_sub(2) as u64 > limits.string_bytes {
            return Err(exhausted("tile availability reason exceeds string limit"));
        }
        let mut reason = String::new();
        reason
            .try_reserve_exact(len)
            .map_err(|_| exhausted("cannot allocate tile availability reason"))?;
        for (bit, text) in REASONS.into_iter().enumerate() {
            if reasons & (1 << bit) != 0 {
                if !reason.is_empty() {
                    reason.push_str("; ");
                }
                reason.push_str(text);
            }
        }
        result.push(LayerUnavailable {
            layer,
            reason,
            partial: !policy
                && index.availability.represented[i]
                && (q.lod >= 2 || index.availability.nontechnology[i]),
        });
    }
    Ok(result)
}

pub(super) fn select(
    index: &SceneIndex,
    q: &TileQuery,
    job: &Job,
    selection: &mut Selection,
) -> Result<(), ViewError> {
    let bounds = coordinates(q.rect);
    // A fixed 4 x 4 maximum grid per layer. Each rectangle is the union of
    // actual clipped geometry within its bin; it carries no quantitative value.
    let mut aggregates = [[None::<[i32; 4]>; 16]; LayerKind::COUNT];
    let side = if q.lod == 0 { 1 } else { 4 };
    index.visit(q.rect, job, |mut leaf| {
        if !q.layers.contains(&leaf.layer) || (leaf.layer == LayerKind::Labels && q.lod < 3) {
            return Ok(());
        }
        if q.lod < 2 && leaf.technology.is_some() {
            return Ok(());
        }
        let Some(clipped) = clip(leaf.coordinates, bounds) else {
            return Ok(());
        };
        if q.lod >= 2 {
            if q.bounds == TileBounds::Clipped {
                leaf.coordinates = clipped;
            }
            selection.add(leaf);
        } else {
            aggregate(
                &mut aggregates[leaf.layer.tag() as usize - 1],
                clipped,
                bounds,
                side,
                job,
            )?;
        }
        Ok(())
    })?;
    if q.lod < 2 {
        for (i, layer) in LAYERS.into_iter().enumerate() {
            for (shape, rect) in aggregates[i].into_iter().enumerate() {
                charge(job, 1)?;
                if let Some(coordinates) = rect {
                    selection.add(Leaf {
                        layer,
                        object: None,
                        coordinates,
                        shape,
                        technology: None,
                    });
                }
            }
        }
    }
    Ok(())
}

fn aggregate(
    bins: &mut [Option<[i32; 4]>; 16],
    rect: [i32; 4],
    bounds: [i32; 4],
    side: u8,
    job: &Job,
) -> Result<(), ViewError> {
    let edge = |axis: usize, i: u8| -> Result<i32, ViewError> {
        // Interpolation stays within the original i32 endpoints.
        i32::try_from(
            i64::from(bounds[axis])
                + (i64::from(bounds[axis + 2]) - i64::from(bounds[axis])) * i64::from(i)
                    / i64::from(side),
        )
        .map_err(|_| exhausted("tile grid coordinate overflow"))
    };
    for y in 0..side {
        for x in 0..side {
            charge(job, 1)?;
            if let Some(c) = clip(
                rect,
                [edge(0, x)?, edge(1, y)?, edge(0, x + 1)?, edge(1, y + 1)?],
            ) {
                let bin = &mut bins[usize::from(y * side + x)];
                *bin = Some(bin.map_or(c, |old| {
                    [
                        old[0].min(c[0]),
                        old[1].min(c[1]),
                        old[2].max(c[2]),
                        old[3].max(c[3]),
                    ]
                }));
            }
        }
    }
    Ok(())
}

struct OutputBounds {
    cap: usize,
    pool: usize,
    bytes: usize,
}
fn output_bounds(
    q: &TileQuery,
    limits: &Limits,
    view: &PublishedView,
    job: &Job,
) -> Result<OutputBounds, ViewError> {
    // Fixed reason sets, escaped JSON envelope, and all retained metadata.
    let reasons: usize = REASONS.iter().map(|s| s.len() + 2).sum::<usize>() * LayerKind::COUNT;
    let layers = view
        .snapshot()
        .design
        .libs
        .as_ref()
        .map_or(&[][..], |l| l.layers());
    if layers.len() as u64 > limits.tile_records {
        return Err(exhausted("technology layer catalog exceeds record limit"));
    }
    let mut names = 0usize;
    for layer in layers {
        charge(job, 1)?;
        if layer.name.is_empty() {
            return Err(exhausted("technology layer name is empty"));
        }
        if layer.name.len() as u64 > limits.string_bytes {
            return Err(exhausted("technology layer name exceeds string limit"));
        }
        names = names
            .checked_add(layer.name.len())
            .ok_or_else(|| exhausted("technology catalog size overflow"))?;
    }
    let catalog = layers
        .len()
        .checked_mul(size_of::<TechnologyLayer>())
        .and_then(|n| n.checked_add(names))
        .ok_or_else(|| exhausted("technology catalog size overflow"))?;
    let json = reasons
        .checked_mul(6)
        .and_then(|n| n.checked_add(names.checked_mul(6)?))
        .and_then(|n| n.checked_add(layers.len().checked_mul(64)?))
        .and_then(|n| n.checked_add(4096))
        .ok_or_else(|| exhausted("tile metadata size overflow"))?;
    if json as u64 > limits.json_bytes || json as u64 > limits.frame_bytes {
        return Err(exhausted("tile metadata exceeds JSON byte limit"));
    }
    let frame = limits
        .frame_bytes
        .min(limits.output_bytes_per_client.saturating_sub(json as u64));
    if frame < 64 {
        return Err(exhausted("tile frame budget cannot hold header"));
    }
    let cap = (q.max_records as usize).min(
        usize::try_from((frame - 64) / 32).map_err(|_| exhausted("tile record size overflow"))?,
    );
    let pool = if q.lod == 3 && q.layers.contains(&LayerKind::Labels) {
        usize::try_from(limits.tile_label_bytes.min(frame - 64 - cap as u64 * 32))
            .map_err(|_| exhausted("tile pool size overflow"))?
    } else {
        0
    };
    let bytes = cap
        .checked_mul(size_of::<Leaf>() + size_of::<TileRecord>())
        .and_then(|n| n.checked_add(pool))
        .and_then(|n| {
            n.checked_add(
                LayerKind::COUNT * size_of::<LayerUnavailable>()
                    + reasons
                    + json
                    + catalog
                    + size_of::<TileOutput>(),
            )
        })
        .ok_or_else(|| exhausted("tile allocation size overflow"))?;
    Ok(OutputBounds { cap, pool, bytes })
}

pub(super) fn tile_id(q: &TileQuery) -> u64 {
    let mut hash = blake3::Hasher::new();
    hash.update(&q.key.session.0);
    hash.update(&q.key.design.to_le_bytes());
    hash.update(&q.key.generation.to_le_bytes());
    hash.update(&q.key.epoch.to_le_bytes());
    hash.update(&q.key.revision.to_le_bytes());
    for coordinate in coordinates(q.rect) {
        hash.update(&coordinate.to_le_bytes());
    }
    hash.update(&[q.lod]);
    hash.update(&[match q.bounds {
        TileBounds::Clipped => 0,
        TileBounds::Source => 1,
    }]);
    hash.update(&q.max_records.to_le_bytes());
    for layer in LAYERS {
        if q.layers.contains(&layer) {
            hash.update(&layer.tag().to_le_bytes());
        }
    }
    let mut id = [0; 8];
    id.copy_from_slice(&hash.finalize().as_bytes()[..8]);
    u64::from_le_bytes(id)
}

pub(super) fn project(
    index: &SceneIndex,
    view: &PublishedView,
    q: &TileQuery,
    limits: &Limits,
    job: &Job,
) -> Result<TileOutput, ViewError> {
    let bounds = output_bounds(q, limits, view, job)?;
    let credit = index.budget.reserve(bounds.bytes)?;
    let unavailable_layers = metadata(index, q, limits)?;
    let mut selection = Selection {
        heap: BinaryHeap::new(),
        cap: bounds.cap,
        truncated: false,
    };
    selection
        .heap
        .try_reserve_exact(bounds.cap)
        .map_err(|_| exhausted("cannot allocate tile selection"))?;
    select(index, q, job, &mut selection)?;
    let mut records = Vec::new();
    records
        .try_reserve_exact(bounds.cap)
        .map_err(|_| exhausted("cannot allocate tile records"))?;
    let mut label_pool = Vec::new();
    label_pool
        .try_reserve_exact(bounds.pool)
        .map_err(|_| exhausted("cannot allocate tile labels"))?;
    // Pop into descending identity order, then reverse with a check per pair.
    // This avoids an uninterruptible input-sized sorting call.
    while let Some(leaf) = selection.heap.pop() {
        charge(job, 1)?;
        records.push(TileRecord {
            layer: leaf.layer,
            object: leaf.object,
            coordinates: leaf.coordinates,
            value: leaf
                .technology
                .map_or(RecordValue::Rectangle, RecordValue::LayerRectangle),
        });
    }
    for i in 0..records.len() / 2 {
        charge(job, 1)?;
        let last = records.len() - 1 - i;
        records.swap(i, last);
    }
    write_labels(
        &mut records,
        &mut label_pool,
        bounds.pool,
        view,
        limits,
        job,
        &mut selection.truncated,
    )?;
    let tile_id = tile_id(q);
    let layers = view
        .snapshot()
        .design
        .libs
        .as_ref()
        .map_or(&[][..], |l| l.layers());
    let mut technology_layers = Vec::new();
    technology_layers
        .try_reserve_exact(layers.len())
        .map_err(|_| exhausted("cannot allocate technology catalog"))?;
    for (id, layer) in layers.iter().enumerate() {
        charge(job, 1)?;
        let mut name = String::new();
        name.try_reserve_exact(layer.name.len())
            .map_err(|_| exhausted("cannot allocate technology name"))?;
        name.push_str(&layer.name);
        technology_layers.push(TechnologyLayer {
            id: u32::try_from(id).map_err(|_| exhausted("technology layer ID overflow"))?,
            name,
        });
    }
    Ok(TileOutput {
        data: TileData {
            tile: Tile {
                key: q.key,
                tile_id,
                lod: q.lod,
                records,
                label_pool,
            },
            metadata: QueryResult {
                key: q.key,
                data: TileMetadata {
                    tile_id,
                    unavailable_layers,
                    technology_layers,
                },
                truncated: selection.truncated,
                next: None,
            },
        },
        _credit: credit,
    })
}

fn write_labels(
    records: &mut Vec<TileRecord>,
    pool: &mut Vec<u8>,
    cap: usize,
    view: &PublishedView,
    limits: &Limits,
    job: &Job,
    truncated: &mut bool,
) -> Result<(), ViewError> {
    let d = &view.snapshot().design;
    let mut write = 0;
    for read in 0..records.len() {
        charge(job, 1)?;
        if records[read].layer == LayerKind::Labels {
            let Some(object) = records[read].object else {
                return Err(exhausted("label identity missing"));
            };
            let name: &str = d.names.get(d.insts.name.get(object.raw).raw());
            if name.len() as u64 > limits.string_bytes {
                return Err(exhausted("tile label exceeds string limit"));
            }
            let len =
                u16::try_from(name.len()).map_err(|_| exhausted("tile label length overflow"))?;
            if name.len() + 2 > cap - pool.len() {
                *truncated = true;
                continue;
            }
            let offset =
                u32::try_from(pool.len()).map_err(|_| exhausted("tile label offset overflow"))?;
            pool.extend_from_slice(&len.to_le_bytes());
            pool.extend_from_slice(name.as_bytes());
            records[read].value = RecordValue::Label(offset);
        }
        if read != write {
            records.swap(read, write);
        }
        write += 1;
    }
    records.truncate(write);
    Ok(())
}
