//! Immutable, byte-admitted geometry for an exact published view.

mod geometry;
pub(super) use geometry::{endpoint_geometry, instance_box};
mod output;
#[cfg(test)]
mod tests;

use super::{PublishedView, ViewBudget, ViewCatalog, ViewReservation};
use geometry::hierarchy::{Owner, Prepared};
use rstar::{AABB, Envelope, RStarInsertionStrategy, RTree, RTreeNode, RTreeObject, RTreeParams};
use sc_core::geom::Rect;
use sc_kernel::Job;
use sc_view::{
    ObjectId, Validate, ViewKey,
    error::{ErrorKind, ViewError},
    limits::Limits,
    request::{LayerKind, TileQuery},
};
use std::{cmp::Ordering, mem::size_of};

pub use output::{TileData, TileOutput};

#[derive(Debug)]
struct Parameters;
impl RTreeParams for Parameters {
    const MIN_SIZE: usize = 2;
    const MAX_SIZE: usize = 4;
    const REINSERTION_COUNT: usize = 0;
    type DefaultInsertionStrategy = RStarInsertionStrategy;
}

/// Heap-free leaf. Shape ordinals disambiguate rectangles belonging to one pin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Leaf {
    layer: LayerKind,
    object: Option<ObjectId>,
    coordinates: [i32; 4],
    shape: usize,
    technology: Option<u32>,
    via_cut: Option<u32>,
}
impl Ord for Leaf {
    fn cmp(&self, other: &Self) -> Ordering {
        (
            self.layer,
            self.object,
            self.shape,
            self.coordinates,
            self.technology,
            self.via_cut,
        )
            .cmp(&(
                other.layer,
                other.object,
                other.shape,
                other.coordinates,
                other.technology,
                other.via_cut,
            ))
    }
}
impl PartialOrd for Leaf {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl RTreeObject for Leaf {
    type Envelope = AABB<[i128; 2]>;
    fn envelope(&self) -> Self::Envelope {
        envelope(self.coordinates)
    }
}
impl RTreeObject for Owner {
    type Envelope = AABB<[i128; 2]>;
    fn envelope(&self) -> Self::Envelope {
        envelope(self.bounds)
    }
}

enum GeometryTree {
    Shapes(RTree<Leaf, Parameters>),
    Owners {
        tree: RTree<Owner, Parameters>,
        prepared: Prepared,
    },
}
impl GeometryTree {
    fn size(&self) -> usize {
        match self {
            Self::Shapes(tree) => tree.size(),
            Self::Owners { tree, .. } => tree.size(),
        }
    }
}
fn envelope(c: [i32; 4]) -> AABB<[i128; 2]> {
    AABB::from_corners(
        [i128::from(c[0]), i128::from(c[1])],
        [i128::from(c[2]), i128::from(c[3])],
    )
}
fn coordinates(r: Rect) -> [i32; 4] {
    [r.lo.x, r.lo.y, r.hi.x, r.hi.y]
}
fn exhausted(message: &'static str) -> ViewError {
    ViewError::new(ErrorKind::ResourceExhausted, message)
}
fn charge(job: &Job, visits: u64) -> Result<(), ViewError> {
    job.charge(visits).map_err(|_| {
        if job.is_cancelled() {
            ViewError::new(ErrorKind::Cancelled, "view query cancelled")
        } else {
            exhausted("view query work exhausted")
        }
    })
}

// This mirrors rstar 0.13.0's private InsertionAction on the pinned compiler.
// Neither variant is constructed; only its audited requested layout is used.
#[allow(
    dead_code,
    reason = "accounting-only mirror of pinned private insertion action"
)]
enum InsertionActionLayout {
    Reinsert(RTreeNode<Leaf>),
    Split(RTreeNode<Leaf>),
}

fn tree_bytes(count: usize) -> Result<(usize, usize), ViewError> {
    let retained = count
        .saturating_sub(1)
        .max(1)
        .checked_mul(8)
        .and_then(|n| n.checked_mul(size_of::<RTreeNode<Leaf>>()))
        .ok_or_else(|| exhausted("scene tree size overflow"))?;
    let scratch = size_of::<RTreeNode<Leaf>>()
        .checked_add(size_of::<InsertionActionLayout>())
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| exhausted("scene scratch size overflow"))?;
    Ok((retained, scratch))
}
fn insertion_visits(count: usize) -> u64 {
    let height = count.max(1).ilog2().max(1);
    u64::from(height) * 7 + 3
}
fn validate_tree_layout() -> Result<(), ViewError> {
    if !sc_db::accounting::supported_layout()
        || size_of::<RTreeNode<Leaf>>() != 96
        || size_of::<RTreeNode<Owner>>() != 96
        || size_of::<InsertionActionLayout>() != 112
    {
        return Err(ViewError::new(
            ErrorKind::Unavailable,
            "unverified scene tree layout",
        ));
    }
    Ok(())
}

/// A private tree and its credit; fields drop in this order.
pub struct SceneIndex {
    tree: GeometryTree,
    key: ViewKey,
    availability: geometry::Availability,
    budget: ViewBudget,
    _credit: ViewReservation,
}
impl std::fmt::Debug for SceneIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SceneIndex")
            .field("key", &self.key)
            .field("records", &self.tree.size())
            .finish_non_exhaustive()
    }
}
impl SceneIndex {
    pub(super) fn key(&self) -> ViewKey {
        self.key
    }
    /// Project stored die geometry without building or populating the full index.
    pub(super) fn die_tile(
        catalog: &ViewCatalog,
        query: &TileQuery,
        limits: &Limits,
        job: &Job,
    ) -> Result<TileOutput, ViewError> {
        let view = catalog.get(query.lease, query.key)?;
        limits.validate_config()?;
        query.validate(limits)?;
        if query.layers != [LayerKind::Die] {
            return Err(ViewError::new(
                ErrorKind::InvalidParams,
                "die projection requires only the die layer",
            ));
        }
        charge(job, 0)?;
        validate_tree_layout()?;
        let die = view.snapshot().design.die;
        if die.is_some() && insertion_visits(0) > limits.query_check_visits {
            return Err(exhausted(
                "configured stride is below the indivisible scene insertion visit bound",
            ));
        }
        let budget = catalog.budget();
        let (retained, scratch) = tree_bytes(usize::from(die.is_some()))?;
        let retained = retained
            .checked_add(size_of::<Self>())
            .ok_or_else(|| exhausted("scene wrapper size overflow"))?;
        // The same insertion certificate covers this private empty/singleton tree.
        // It is never installed in the catalog's full-scene cache.
        let credit = budget.reserve(retained)?;
        let scratch_credit = budget.reserve(scratch)?;
        let mut tree = RTree::new_with_params();
        let mut availability = geometry::Availability::default();
        if let Some(die) = die {
            charge(job, insertion_visits(0))?;
            tree.insert(Leaf {
                layer: LayerKind::Die,
                object: None,
                coordinates: coordinates(die),
                shape: 0,
                technology: None,
                via_cut: None,
            });
            availability.represented[0] = true;
            charge(job, 0)?;
        } else {
            availability.reasons[0] = 1;
        }
        drop(scratch_credit);
        Self {
            tree: GeometryTree::Shapes(tree),
            key: query.key,
            availability,
            budget,
            _credit: credit,
        }
        .tile(catalog, query, limits, job)
    }
    /// Build real geometry after validating the lease and complete view key.
    /// The captured view and shared byte budget come from this catalog.
    ///
    /// # Errors
    /// Rejects expired or unknown leases, stale keys, unsupported layouts or insertion
    /// strides, exhausted work or byte credit, cancellation and coordinate overflow.
    pub fn build(
        catalog: &ViewCatalog,
        lease: sc_view::LeaseId,
        key: ViewKey,
        limits: &Limits,
        job: &Job,
    ) -> Result<Self, ViewError> {
        let view = catalog.get(lease, key)?;
        Self::build_captured(&view, &catalog.budget(), limits, job)
    }

    fn build_captured(
        view: &PublishedView,
        budget: &ViewBudget,
        limits: &Limits,
        job: &Job,
    ) -> Result<Self, ViewError> {
        if !view.matches_budget(budget) {
            return Err(ViewError::new(
                ErrorKind::InvalidParams,
                "view budget does not match publication",
            ));
        }
        limits.validate_config()?;
        charge(job, 0)?;
        validate_tree_layout()?;
        let prepared = Prepared::new(&view.snapshot().design, budget, job)?;
        let mut count = 0usize;
        let availability =
            geometry::hierarchy::enumerate_owners(&view.snapshot().design, &prepared, job, |_| {
                count = count
                    .checked_add(1)
                    .ok_or_else(|| exhausted("scene leaf count overflow"))?;
                Ok(())
            })?;
        if count > 0 && insertion_visits(count) > limits.query_check_visits {
            return Err(exhausted(
                "configured stride is below the indivisible scene insertion visit bound",
            ));
        }
        let (retained, scratch) = tree_bytes(count)?;
        let retained = retained
            .checked_add(size_of::<Self>())
            .ok_or_else(|| exhausted("scene wrapper size overflow"))?;
        // Both reservations precede even the empty root allocation. Local variables
        // drop in reverse order: tree first, then scratch, then retained credit.
        let credit = budget.reserve(retained)?;
        let scratch_credit = budget.reserve(scratch)?;
        let mut tree = RTree::<Owner, Parameters>::new_with_params();
        geometry::hierarchy::enumerate_owners(&view.snapshot().design, &prepared, job, |leaf| {
            charge(job, insertion_visits(tree.size()))?;
            tree.insert(leaf);
            charge(job, 0)
        })?;
        drop(scratch_credit);
        Ok(Self {
            tree: GeometryTree::Owners { tree, prepared },
            key: view.key(),
            availability,
            budget: budget.clone(),
            _credit: credit,
        })
    }

    /// Query a tile, validating its lease and complete key on every request.
    ///
    /// # Errors
    /// Rejects stale or expired leases, invalid requests, cancellation, and exhausted
    /// work, string, frame or shared byte limits.
    pub fn tile(
        &self,
        catalog: &ViewCatalog,
        query: &TileQuery,
        limits: &Limits,
        job: &Job,
    ) -> Result<TileOutput, ViewError> {
        let view = catalog.get(query.lease, query.key)?;
        if query.key != self.key {
            return Err(ViewError::new(
                ErrorKind::StaleView,
                "scene key does not match query key",
            ));
        }
        if !view.matches_budget(&self.budget) {
            return Err(ViewError::new(
                ErrorKind::InvalidParams,
                "scene budget does not match catalog",
            ));
        }
        limits.validate_config()?;
        query.validate(limits)?;
        charge(job, 0)?;
        output::project(self, &view, query, limits, job)
    }

    fn visit(
        &self,
        design: &sc_db::Design,
        query: &TileQuery,
        job: &Job,
        mut emit: impl FnMut(Leaf) -> Result<(), ViewError>,
    ) -> Result<(), ViewError> {
        match &self.tree {
            GeometryTree::Shapes(tree) => visit_tree(tree, query.rect, job, emit),
            GeometryTree::Owners { tree, prepared } => visit_tree(tree, query.rect, job, |owner| {
                geometry::hierarchy::expand_owner(design, prepared, owner, query, job, &mut emit)
            }),
        }
    }
}

fn visit_tree<T: RTreeObject<Envelope = AABB<[i128; 2]>> + Copy>(
    tree: &RTree<T, Parameters>,
    rect: Rect,
    job: &Job,
    mut emit: impl FnMut(T) -> Result<(), ViewError>,
) -> Result<(), ViewError> {
    let bounds = envelope(coordinates(rect));
    // With at least two children per parent, the depth is <= usize::BITS.
    // A fixed stack requests no heap storage and never hides rejected nodes.
    let mut stack = [None; usize::BITS as usize + 1];
    charge(job, 1)?;
    stack[0] = Some((tree.root(), 0usize));
    let mut depth = 1usize;
    while depth > 0 {
        let Some((parent, next)) = stack[depth - 1].as_mut() else {
            return Err(exhausted("scene traversal invariant"));
        };
        let Some(child) = parent.children().get(*next) else {
            depth -= 1;
            continue;
        };
        *next += 1;
        charge(job, 1)?;
        if !child.envelope().intersects(&bounds) {
            continue;
        }
        match child {
            RTreeNode::Leaf(leaf) => emit(*leaf)?,
            RTreeNode::Parent(parent) => {
                if depth == stack.len() {
                    return Err(exhausted("scene traversal depth exceeded"));
                }
                stack[depth] = Some((parent, 0));
                depth += 1;
            }
        }
    }
    Ok(())
}
