use crate::{Rect, Scene, SceneError, SceneVisibility};
use sc_view::{ObjectKind, ObjectRef, ViewKey, request::LayerKind};
use std::collections::{BTreeMap, BTreeSet};

const LAYERS: [LayerKind; LayerKind::COUNT] = crate::scene::LAYERS;

/// One layer in a world-space partition of a scene cover.
#[derive(Clone, Debug)]
pub struct CoverRegion {
    pub scene: Scene,
    pub clip: Rect,
    pub layer: LayerKind,
}

/// Immutable scenes from one view, partitioned into visible regions.
#[derive(Clone, Debug)]
pub struct SceneCover {
    key: ViewKey,
    regions: Vec<CoverRegion>,
}
/// Detached, previously validated cover storage for a non-reentrant transaction.
pub struct SceneCoverParts {
    key: ViewKey,
    regions: Vec<CoverRegion>,
}
impl SceneCoverParts {
    /// Mutable scene slots; geometry and partition clips remain unchanged.
    pub fn scenes_mut(&mut self) -> impl Iterator<Item = &mut Scene> {
        self.regions.iter_mut().map(|region| &mut region.scene)
    }
    /// Restore a previously enumerated scene slot without changing its clip.
    pub fn scene_mut(&mut self, index: usize) -> Option<&mut Scene> {
        self.regions.get_mut(index).map(|region| &mut region.scene)
    }
    /// Restore cover storage without allocation after checking scene identities.
    ///
    /// # Errors
    /// Returns the original parts if a replacement belongs to another view.
    pub fn restore(self) -> Result<SceneCover, Self> {
        if self
            .regions
            .iter()
            .any(|region| region.scene.key() != self.key)
        {
            return Err(self);
        }
        Ok(SceneCover {
            key: self.key,
            regions: self.regions,
        })
    }
}

impl SceneCover {
    /// Detach cover storage for a transaction which restores original slots on refusal.
    #[must_use]
    pub fn into_parts(self) -> SceneCoverParts {
        SceneCoverParts {
            key: self.key,
            regions: self.regions,
        }
    }
    /// Source identity shared by every region of this cover.
    #[must_use]
    pub const fn view_key(&self) -> ViewKey {
        self.key
    }
    /// The disjoint per-layer regions making up this cover.
    #[must_use]
    pub fn regions(&self) -> &[CoverRegion] {
        &self.regions
    }
    pub(crate) fn key(&self) -> ViewKey {
        self.key
    }
    /// Construct a cover for one source identity.
    ///
    /// # Errors
    /// Rejects mismatched source identities, invalid bounds, or overlapping
    /// regions within the same layer.
    pub fn new(key: ViewKey, regions: Vec<CoverRegion>) -> Result<Self, SceneError> {
        for region in &regions {
            if region.scene.key() != key {
                return Err(SceneError::WrongKey {
                    expected: key,
                    actual: region.scene.key(),
                });
            }
        }
        if let Some(first) = regions.first() {
            let catalog = &first.scene.metadata().data.technology_layers;
            if regions
                .iter()
                .any(|region| region.scene.metadata().data.technology_layers != *catalog)
            {
                return Err(SceneError::InconsistentTechnologyCatalog);
            }
        }
        validate_partition(&regions)?;
        Ok(Self { key, regions })
    }

    #[must_use]
    pub fn pick(
        &self,
        point: [f64; 2],
        tolerance: f64,
        visible: &SceneVisibility,
    ) -> Option<ObjectRef> {
        let pick_layer = |layer| {
            if !visible.show(layer) {
                return None;
            }
            let mut only = visible.clone();
            for other in LAYERS {
                only.set(other, other == layer && visible.show(other));
            }
            self.regions
                .iter()
                .filter(|region| region.layer == layer && touches(region.clip, point))
                .filter_map(|region| region.scene.pick(point, tolerance, &only))
                .max_by_key(|hit| hit.object)
        };
        for layer in LAYERS.into_iter().rev() {
            if let Some(hit) = pick_layer(layer) {
                if layer == LayerKind::Pins && hit.object.kind == ObjectKind::Pin {
                    let cell = self
                        .regions
                        .iter()
                        .filter(|region| {
                            region.layer == LayerKind::Instances && touches(region.clip, point)
                        })
                        .filter_map(|region| {
                            region.scene.paint_records().rev().find_map(|record| {
                                let object = record.object?;
                                (record.layer == LayerKind::Instances
                                    && object.kind == ObjectKind::Instance
                                    && record.value.is_rectangle()
                                    && visible.show_record(record)
                                    && crate::scene::record_bounds(record).contains(point))
                                .then_some(object)
                            })
                        })
                        .max();
                    return cell
                        .map(|object| ObjectRef {
                            key: self.key,
                            object,
                        })
                        .or(Some(hit));
                }
                return Some(hit);
            }
        }
        None
    }

    #[must_use]
    pub fn pick_many(&self, area: Rect, visible: &SceneVisibility) -> Vec<ObjectRef> {
        if ![
            area.x,
            area.y,
            area.width,
            area.height,
            area.x + area.width,
            area.y + area.height,
        ]
        .into_iter()
        .all(f64::is_finite)
            || area.width <= 0.0
            || area.height <= 0.0
        {
            return Vec::new();
        }
        let mut objects = BTreeSet::new();
        for region in self
            .regions
            .iter()
            .filter(|region| region.layer == LayerKind::Instances)
        {
            if let Some(clipped) = intersection(area, region.clip) {
                objects.extend(
                    region
                        .scene
                        .pick_many(clipped, visible)
                        .into_iter()
                        .map(|hit| hit.object),
                );
            }
        }
        objects
            .into_iter()
            .map(|object| ObjectRef {
                key: self.key,
                object,
            })
            .collect()
    }
}

fn touches(rect: Rect, point: [f64; 2]) -> bool {
    point[0] >= rect.x
        && point[0] <= rect.x + rect.width
        && point[1] >= rect.y
        && point[1] <= rect.y + rect.height
}

// Ordered finite f64 values, with both zero encodings mapped to the same key.
fn ordered(value: f64) -> u64 {
    let bits = if value == 0.0 {
        0.0_f64.to_bits()
    } else {
        value.to_bits()
    };
    if bits >> 63 == 0 {
        bits ^ (1 << 63)
    } else {
        !bits
    }
}

fn validate_partition(regions: &[CoverRegion]) -> Result<(), SceneError> {
    for (index, region) in regions.iter().enumerate() {
        let r = region.clip;
        if ![r.x, r.y, r.width, r.height, r.x + r.width, r.y + r.height]
            .into_iter()
            .all(f64::is_finite)
            || r.width <= 0.0
            || r.height <= 0.0
            || r.x + r.width <= r.x
            || r.y + r.height <= r.y
        {
            return Err(SceneError::InvalidCoverRegion { index });
        }
    }
    // Sweep each layer by x. Active y intervals are disjoint by induction, so
    // only their immediate neighbors can overlap a new interval. O(n log n)
    // time and O(n) temporary space, bounded by the admitted cover size.
    for layer in LAYERS {
        let mut indices: Vec<_> = regions
            .iter()
            .enumerate()
            .filter_map(|(i, r)| (r.layer == layer).then_some(i))
            .collect();
        indices.sort_unstable_by_key(|&i| (ordered(regions[i].clip.x), i));
        let mut ends: BTreeSet<(u64, usize)> = BTreeSet::new();
        let mut active: BTreeMap<(u64, usize), (f64, usize)> = BTreeMap::new();
        for i in indices {
            let r = regions[i].clip;
            while let Some(&(end, old)) = ends.first() {
                if end > ordered(r.x) {
                    break;
                }
                ends.remove(&(end, old));
                active.remove(&(ordered(regions[old].clip.y), old));
            }
            let key = (ordered(r.y), i);
            if let Some((_, &(end_y, old))) = active.range(..=key).next_back()
                && end_y > r.y
            {
                return Err(SceneError::OverlappingCoverRegions {
                    first: old,
                    second: i,
                });
            }
            if let Some((&(start_y, old), _)) = active.range(key..).next()
                && start_y < ordered(r.y + r.height)
            {
                return Err(SceneError::OverlappingCoverRegions {
                    first: old,
                    second: i,
                });
            }
            active.insert(key, (r.y + r.height, i));
            ends.insert((ordered(r.x + r.width), i));
        }
    }
    Ok(())
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    (x < x1 && y < y1).then_some(Rect {
        x,
        y,
        width: x1 - x,
        height: y1 - y,
    })
}
