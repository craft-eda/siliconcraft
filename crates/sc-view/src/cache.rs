//! Byte credit follows immutable response ownership, including caller-held handles.
use crate::{
    RequestId,
    client::ViewReply,
    error::{ErrorKind, ViewError},
};
use std::{
    collections::VecDeque,
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

#[derive(Debug)]
pub(crate) struct Budget {
    used: AtomicU64,
    limit: AtomicU64,
    _backing: Option<Credit>,
}
impl Budget {
    pub(crate) const fn arc_layout_bytes() -> usize {
        std::mem::size_of::<Budget>() + 2 * std::mem::size_of::<usize>()
    }
    pub(crate) fn new(limit: u64) -> Arc<Self> {
        Arc::new(Self {
            used: AtomicU64::new(0),
            limit: AtomicU64::new(limit),
            _backing: None,
        })
    }
    pub(crate) fn used(&self) -> u64 {
        self.used.load(Ordering::Acquire)
    }
    pub(crate) fn partition(self: &Arc<Self>, bytes: u64) -> Result<Arc<Self>, ViewError> {
        let credit = self.reserve(bytes)?;
        Ok(Arc::new(Self {
            used: AtomicU64::new(0),
            limit: AtomicU64::new(bytes),
            _backing: Some(credit),
        }))
    }
    pub(crate) fn partition_accounted(
        self: &Arc<Self>,
        usable: u64,
    ) -> Result<Arc<Self>, ViewError> {
        let overhead = u64::try_from(Self::arc_layout_bytes()).map_err(|_| exhausted())?;
        let child = self.partition(usable.checked_add(overhead).ok_or_else(exhausted)?)?;
        child.restrict(usable)?;
        Ok(child)
    }
    pub(crate) fn restrict(&self, limit: u64) -> Result<(), ViewError> {
        self.limit.fetch_min(limit, Ordering::AcqRel);
        if self.used() > limit {
            Err(exhausted())
        } else {
            Ok(())
        }
    }
    pub(crate) fn reserve(self: &Arc<Self>, bytes: u64) -> Result<Credit, ViewError> {
        self.reserve_with_limit(bytes, u64::MAX)
    }
    fn reserve_with_limit(self: &Arc<Self>, bytes: u64, cap: u64) -> Result<Credit, ViewError> {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes)
                    .filter(|next| *next <= cap.min(self.limit.load(Ordering::Acquire)))
            })
            .map_err(|_| exhausted())?;
        Ok(Credit {
            budget: self.clone(),
            bytes,
        })
    }
}
fn exhausted() -> ViewError {
    ViewError::new(ErrorKind::ResourceExhausted, "client cache_bytes exhausted")
}
#[derive(Debug)]
pub(crate) struct Credit {
    budget: Arc<Budget>,
    bytes: u64,
}
impl Credit {
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }
    pub(crate) fn shrink_to(&mut self, retained: u64) -> Result<(), ViewError> {
        let refund = self.bytes.checked_sub(retained).ok_or_else(|| {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "retained allocation exceeds prepaid credit",
            )
        })?;
        self.bytes = retained;
        self.budget.used.fetch_sub(refund, Ordering::AcqRel);
        Ok(())
    }
}
impl Drop for Credit {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub connection: u64,
    pub generation: u64,
    pub request: u64,
}
#[derive(Debug)]
struct Owned<T> {
    value: T,
    credit: Arc<Credit>,
    stamp: Stamp,
}
/// Requested layouts of the immutable owner, credit owner and both Arc headers.
pub(crate) const fn encoded_owner_bytes<T>() -> usize {
    std::mem::size_of::<Owned<T>>()
        + std::mem::size_of::<Credit>()
        + 4 * std::mem::size_of::<usize>()
}
/// Cloning shares immutable data and its byte credit. Dropping a cache entry cannot
/// refund credit still held by an event, a renderer, or another caller.
#[derive(Debug)]
pub struct ReplyHandle<T>(Arc<Owned<T>>);
impl<T> Clone for ReplyHandle<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T> Deref for ReplyHandle<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0.value
    }
}
impl<T> ReplyHandle<T> {
    pub(crate) fn new(value: T, credit: Credit, stamp: Stamp) -> Self {
        Self::prepaid(value, Arc::new(credit), stamp)
    }
    pub(crate) fn prepaid(value: T, credit: Arc<Credit>, stamp: Stamp) -> Self {
        Self(Arc::new(Owned {
            value,
            credit,
            stamp,
        }))
    }
    pub(crate) fn stamp(&self) -> Stamp {
        self.0.stamp
    }
}
impl ReplyHandle<crate::client::TileReply> {
    /// Credit guaranteed to be released if this uniquely held handle is dropped.
    /// The caller must own and drop the enclosing value, without cloning or exposing
    /// the handle or metadata between this check and that drop.
    #[must_use]
    pub(crate) fn guaranteed_reclaimable_bytes(&mut self, pool: &Arc<Budget>) -> u64 {
        if Arc::strong_count(&self.0) != 1 {
            return 0;
        }
        let tile =
            if Arc::strong_count(&self.0.credit) == 1 && Arc::ptr_eq(&self.0.credit.budget, pool) {
                self.0.credit.bytes
            } else {
                0
            };
        let metadata = &self.0.value.metadata;
        let metadata = if Arc::strong_count(&metadata.0) == 1
            && Arc::strong_count(&metadata.0.credit) == 1
            && Arc::ptr_eq(&metadata.0.credit.budget, pool)
        {
            metadata.0.credit.bytes
        } else {
            0
        };
        tile.saturating_add(metadata)
    }
}
pub(crate) fn retirement_scratch_bytes(count: usize) -> Option<u64> {
    use std::alloc::Layout;
    let pairs = Layout::array::<(usize, usize)>(count)
        .ok()?
        .size()
        .checked_mul(2)?;
    let credits = Layout::array::<(usize, bool, usize)>(count.checked_mul(2)?)
        .ok()?
        .size();
    u64::try_from(pairs.checked_add(credits)?).ok()
}
pub(crate) fn retirement_refund(
    retired: &[ReplyHandle<crate::client::TileReply>],
    pool: &Arc<Budget>,
) -> Result<u64, ViewError> {
    let count = retired.len();
    let mut owners = Vec::new();
    owners.try_reserve_exact(count).map_err(|_| exhausted())?;
    if owners.capacity() != count {
        return Err(exhausted());
    }
    owners.extend(
        retired
            .iter()
            .enumerate()
            .map(|(index, tile)| (Arc::as_ptr(&tile.0).addr(), index)),
    );
    owners.sort_unstable_by_key(|entry| entry.0);
    let mut write = 0;
    let mut at = 0;
    while at < owners.len() {
        let mut end = at + 1;
        while end < owners.len() && owners[end].0 == owners[at].0 {
            end += 1;
        }
        let index = owners[at].1;
        if Arc::strong_count(&retired[index].0) == end - at {
            owners[write] = owners[at];
            write += 1;
        }
        at = end;
    }
    owners.truncate(write);
    let mut metadata = Vec::new();
    metadata.try_reserve_exact(count).map_err(|_| exhausted())?;
    if metadata.capacity() != count {
        return Err(exhausted());
    }
    metadata.extend(owners.iter().map(|&(_, index)| {
        (
            Arc::as_ptr(&retired[index].0.value.metadata.0).addr(),
            index,
        )
    }));
    metadata.sort_unstable_by_key(|entry| entry.0);
    write = 0;
    at = 0;
    while at < metadata.len() {
        let mut end = at + 1;
        while end < metadata.len() && metadata[end].0 == metadata[at].0 {
            end += 1;
        }
        let index = metadata[at].1;
        if Arc::strong_count(&retired[index].0.value.metadata.0) == end - at {
            metadata[write] = metadata[at];
            write += 1;
        }
        at = end;
    }
    metadata.truncate(write);
    let credit_count = count.checked_mul(2).ok_or_else(exhausted)?;
    let mut credits = Vec::new();
    credits
        .try_reserve_exact(credit_count)
        .map_err(|_| exhausted())?;
    if credits.capacity() != credit_count {
        return Err(exhausted());
    }
    credits.extend(
        owners
            .iter()
            .map(|&(_, index)| (Arc::as_ptr(&retired[index].0.credit).addr(), false, index)),
    );
    credits.extend(metadata.iter().map(|&(_, index)| {
        (
            Arc::as_ptr(&retired[index].0.value.metadata.0.credit).addr(),
            true,
            index,
        )
    }));
    credits.sort_unstable_by_key(|entry| entry.0);
    let mut total = 0_u64;
    at = 0;
    while at < credits.len() {
        let mut end = at + 1;
        while end < credits.len() && credits[end].0 == credits[at].0 {
            end += 1;
        }
        let (_, meta, index) = credits[at];
        let credit = if meta {
            &retired[index].0.value.metadata.0.credit
        } else {
            &retired[index].0.credit
        };
        if Arc::ptr_eq(&credit.budget, pool) && Arc::strong_count(credit) == end - at {
            total = total.checked_add(credit.bytes).ok_or_else(exhausted)?;
        }
        at = end;
    }
    Ok(total)
}
impl std::fmt::Display for ReplyHandle<ViewError> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.message, f)
    }
}
impl std::error::Error for ReplyHandle<ViewError> {}
/// Deterministic FIFO retention. Handles returned by `get` remain charged after clear.
#[derive(Default)]
pub(crate) struct ReplyCache {
    entries: VecDeque<(RequestId, ViewReply)>,
}
impl ReplyCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn insert(&mut self, id: RequestId, reply: ViewReply) {
        self.entries.retain(|(old, _)| *old != id);
        self.entries.push_back((id, reply));
    }
    #[must_use]
    pub fn get(&self, id: RequestId) -> Option<ViewReply> {
        self.entries
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, reply)| reply.clone())
    }
    pub fn remove(&mut self, id: RequestId) {
        self.entries.retain(|(key, _)| *key != id);
        if self.entries.is_empty() {
            self.entries = VecDeque::new();
        }
    }
    pub fn evict_oldest(&mut self) -> bool {
        let removed = self.entries.pop_front().is_some();
        if self.entries.is_empty() {
            self.entries = VecDeque::new();
        }
        removed
    }
    pub fn clear(&mut self) {
        self.entries = VecDeque::new();
    }
    pub fn remove_generation(&mut self, connection: u64, generation: u64) {
        self.entries.retain(|(_, reply)| {
            let stamp = reply.stamp();
            stamp.connection != connection || stamp.generation != generation
        });
        if self.entries.is_empty() {
            self.entries = VecDeque::new();
        }
    }
}

/// One connection-wide prepaid tile pool. Its backing includes both Arc layouts.
pub(crate) struct TilePool {
    gate: Arc<AtomicBool>,
    budget: Arc<Budget>,
    resident: u64,
    replacement: u64,
}
pub(crate) struct TileTransaction {
    gate: Arc<AtomicBool>,
    budget: Arc<Budget>,
}
impl Drop for TileTransaction {
    fn drop(&mut self) {
        self.gate.store(false, Ordering::Release);
    }
}
impl TilePool {
    pub(crate) fn reserve_resident(&self, bytes: u64) -> Result<Credit, ViewError> {
        self.budget.reserve_with_limit(bytes, self.resident)
    }
    pub(crate) fn budget(&self) -> &Arc<Budget> {
        &self.budget
    }
    pub(crate) fn busy(&self) -> bool {
        self.gate.load(Ordering::Acquire)
    }
    pub(crate) fn resident_remaining(&self) -> u64 {
        self.resident.saturating_sub(self.budget.used())
    }
    pub(crate) fn overhead() -> Result<u64, ViewError> {
        let gate = std::alloc::Layout::new::<[usize; 2]>()
            .extend(std::alloc::Layout::new::<AtomicBool>())
            .map_err(|_| exhausted())?
            .0
            .pad_to_align()
            .size();
        Budget::arc_layout_bytes()
            .checked_add(gate)
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(exhausted)
    }
    pub(crate) fn new(
        root: &Arc<Budget>,
        resident: u64,
        replacement: u64,
    ) -> Result<Self, ViewError> {
        let usable = resident.checked_add(replacement).ok_or_else(exhausted)?;
        let overhead = Self::overhead()?;
        let backing = usable.checked_add(overhead).ok_or_else(exhausted)?;
        let budget = root.partition(backing)?;
        budget.restrict(usable)?;
        Ok(Self {
            budget,
            resident,
            replacement,
            gate: Arc::new(AtomicBool::new(false)),
        })
    }
    pub(crate) fn begin(&self) -> Result<TileTransaction, ViewError> {
        self.gate
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                ViewError::new(ErrorKind::Busy, "foreground work is already in progress")
            })?;
        if self.budget.used() > self.resident {
            self.gate.store(false, Ordering::Release);
            return Err(exhausted());
        }
        Ok(TileTransaction {
            gate: self.gate.clone(),
            budget: self.budget.clone(),
        })
    }
    pub(crate) fn can_settle(&self, guaranteed_refund: u64) -> bool {
        self.budget
            .used()
            .checked_sub(guaranteed_refund)
            .is_some_and(|used| used <= self.resident)
    }
    pub(crate) fn replacement(&self) -> u64 {
        self.replacement
    }
}
impl TileTransaction {
    pub(crate) fn budget(&self) -> &Arc<Budget> {
        &self.budget
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures")]
mod tests {
    use super::*;
    #[test]
    fn unique_credit_shrinks_without_rehoming_or_early_refund() {
        let root = Budget::new(1_000);
        let pool = root.partition(600).unwrap();
        let mut credit = pool.reserve(400).unwrap();
        credit.shrink_to(400).unwrap();
        assert_eq!(pool.used(), 400);
        credit.shrink_to(125).unwrap();
        assert_eq!(pool.used(), 125);
        assert_eq!(root.used(), 600, "partition backing remains reserved");
        let error = credit.shrink_to(126).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "retained allocation exceeds prepaid credit");
        assert_eq!(pool.used(), 125);
        drop(credit);
        assert_eq!(pool.used(), 0);
        drop(pool);
        assert_eq!(root.used(), 0);
    }
    #[test]
    fn foreground_resident_credit_never_spends_replacement_headroom() {
        let root = Budget::new(100_000);
        let pool = TilePool::new(&root, 8_000, 4_000).unwrap();
        let first = pool.reserve_resident(7_000).unwrap();
        assert_eq!(pool.budget.used(), 7_000);
        assert_eq!(
            pool.reserve_resident(1_001).unwrap_err().kind,
            ErrorKind::ResourceExhausted
        );
        let second = pool.reserve_resident(1_000).unwrap();
        assert_eq!(pool.budget.used(), 8_000);
        drop((first, second));
        assert_eq!(pool.budget.used(), 0);
    }
    #[test]
    fn tile_pool_backing_includes_padded_gate_arc_layout() {
        let root = Budget::new(100_000);
        let pool = TilePool::new(&root, 8_000, 4_000).unwrap();
        let gate_layout = std::alloc::Layout::new::<[usize; 2]>()
            .extend(std::alloc::Layout::new::<AtomicBool>())
            .unwrap()
            .0
            .pad_to_align()
            .size();
        let expected = 12_000 + u64::try_from(Budget::arc_layout_bytes() + gate_layout).unwrap();
        assert_eq!(root.used(), expected);
        drop(pool);
        assert_eq!(root.used(), 0);
    }
    #[test]
    fn tile_refund_counts_only_independently_unique_tile_and_metadata_owners() {
        use crate::{
            client::TileReply,
            identity::{SessionId, ViewKey},
            response::{QueryResult, TileMetadata},
            tile::Tile,
        };
        let budget = Budget::new(10_000);
        let key = ViewKey {
            session: SessionId([1; 16]),
            design: 1,
            generation: 0,
            epoch: 0,
            revision: 0,
        };
        let metadata = ReplyHandle::new(
            QueryResult {
                key,
                data: TileMetadata {
                    tile_id: 1,
                    unavailable_layers: vec![],
                    technology_layers: vec![],
                },
                truncated: false,
                next: None,
            },
            budget.reserve(1_200).unwrap(),
            Stamp::default(),
        );
        let metadata_external = metadata.clone();
        let mut tile = ReplyHandle::new(
            TileReply {
                metadata,
                tile: Tile {
                    key,
                    tile_id: 1,
                    lod: 2,
                    records: vec![],
                    label_pool: vec![],
                },
            },
            budget.reserve(2_000).unwrap(),
            Stamp::default(),
        );
        assert_eq!(tile.guaranteed_reclaimable_bytes(&budget), 2_000);
        let alias = tile.clone();
        assert_eq!(tile.guaranteed_reclaimable_bytes(&budget), 0);
        drop(alias);
        drop(metadata_external);
        assert_eq!(tile.guaranteed_reclaimable_bytes(&budget), 3_200);
        let unrelated = Budget::new(10_000);
        assert_eq!(tile.guaranteed_reclaimable_bytes(&unrelated), 0);
        assert_eq!(budget.used(), 3_200);
        drop(tile);
        assert_eq!(budget.used(), 0);
        let foreign_metadata = ReplyHandle::new(
            QueryResult {
                key,
                data: TileMetadata {
                    tile_id: 2,
                    unavailable_layers: vec![],
                    technology_layers: vec![],
                },
                truncated: false,
                next: None,
            },
            unrelated.reserve(1_200).unwrap(),
            Stamp::default(),
        );
        let mut mixed = ReplyHandle::new(
            TileReply {
                metadata: foreign_metadata,
                tile: Tile {
                    key,
                    tile_id: 2,
                    lod: 2,
                    records: vec![],
                    label_pool: vec![],
                },
            },
            budget.reserve(2_000).unwrap(),
            Stamp::default(),
        );
        assert_eq!(mixed.guaranteed_reclaimable_bytes(&budget), 2_000);
        assert_eq!(mixed.guaranteed_reclaimable_bytes(&unrelated), 1_200);
        drop(mixed);
        assert_eq!(budget.used(), 0);
        assert_eq!(unrelated.used(), 0);
    }
    #[test]
    fn tile_pool_keeps_one_shared_backing_and_replacement_headroom() {
        let root = Budget::new(100_000);
        let pool = TilePool::new(&root, 8_000, 4_000).unwrap();
        let backing = root.used();
        let first = Arc::new(pool.budget.reserve(4_000).unwrap());
        let second = Arc::new(pool.budget.reserve(4_000).unwrap());
        assert_eq!(pool.budget.used(), 8_000);
        let transaction = pool.begin().unwrap();
        let candidate = Arc::new(pool.budget.reserve(4_000).unwrap());
        assert_eq!(pool.budget.used(), 12_000);
        assert!(pool.begin().is_err());
        drop(first);
        assert_eq!(pool.budget.used(), 8_000);
        drop(transaction);
        assert!(pool.begin().is_ok());
        assert_eq!(root.used(), backing);
        drop(second);
        drop(candidate);
        drop(pool);
        assert_eq!(root.used(), 0);
    }

    #[test]
    fn tile_pool_pinned_owner_prevents_false_settlement_and_refund() {
        let root = Budget::new(100_000);
        let pool = TilePool::new(&root, 8_000, 4_000).unwrap();
        let old = Arc::new(pool.budget.reserve(8_000).unwrap());
        let external = old.clone();
        let transaction = pool.begin().unwrap();
        let candidate = Arc::new(pool.budget.reserve(4_000).unwrap());
        drop(old);
        assert!(!pool.can_settle(0));
        drop(candidate);
        drop(transaction);
        assert_eq!(pool.budget.used(), 8_000);
        assert!(pool.begin().is_ok());
        drop(external);
        assert_eq!(pool.budget.used(), 0);
    }
    #[test]
    fn partition_credit_outlives_the_worker_when_a_failure_is_retained() {
        let budget = Budget::new(5000);
        let partition = budget.partition(5000).unwrap();
        let error = ReplyHandle::new(
            ViewError::new(ErrorKind::Unavailable, "retained control failure"),
            partition.reserve(1024).unwrap(),
            Stamp::default(),
        );
        drop(partition);
        assert_eq!(budget.used(), 5000);
        assert!(budget.reserve(1).is_err());
        drop(error);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn byte_credit_refuses_before_growth_and_refunds_only_last_owner() {
        let budget = Budget::new(5000);
        let handle = ReplyHandle::new(
            vec![1u8; 4096],
            budget.reserve(4096).unwrap(),
            Stamp::default(),
        );
        let external = handle.clone();
        let error = budget.reserve(905).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "client cache_bytes exhausted");
        assert_eq!(budget.used(), 4096);
        drop(handle);
        assert_eq!(budget.used(), 4096);
        drop(external);
        assert_eq!(budget.used(), 0);
        let all = budget.reserve(5000).unwrap();
        assert_eq!(budget.used(), 5000);
        drop(all);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn fifo_eviction_cannot_spend_a_callers_retained_credit() {
        let budget = Budget::new(9000);
        let mut cache = ReplyCache::new();
        let a = ViewReply::Unit(ReplyHandle::new(
            (),
            budget.reserve(4096).unwrap(),
            Stamp {
                request: 2,
                ..Stamp::default()
            },
        ));
        let held = a.clone();
        cache.insert(RequestId(2), a);
        cache.insert(
            RequestId(3),
            ViewReply::Unit(ReplyHandle::new(
                (),
                budget.reserve(4096).unwrap(),
                Stamp {
                    request: 3,
                    ..Stamp::default()
                },
            )),
        );
        assert!(cache.evict_oldest());
        assert!(cache.get(RequestId(2)).is_none());
        assert!(cache.get(RequestId(3)).is_some());
        assert!(budget.reserve(4096).is_err());
        drop(held);
        let next = budget.reserve(4096).unwrap();
        assert!(budget.used() <= 9000);
        drop(next);
        cache.clear();
        assert_eq!(budget.used(), 0);
    }
}
