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
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Debug)]
pub(crate) struct Budget {
    used: AtomicU64,
    limit: AtomicU64,
    _backing: Option<Credit>,
}
impl Budget {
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
    pub(crate) fn restrict(&self, limit: u64) -> Result<(), ViewError> {
        self.limit.fetch_min(limit, Ordering::AcqRel);
        if self.used() > limit {
            Err(exhausted())
        } else {
            Ok(())
        }
    }
    pub(crate) fn reserve(self: &Arc<Self>, bytes: u64) -> Result<Credit, ViewError> {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes)
                    .filter(|next| *next <= self.limit.load(Ordering::Acquire))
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
    _credit: Arc<Credit>,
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
            _credit: credit,
            stamp,
        }))
    }
    pub(crate) fn stamp(&self) -> Stamp {
        self.0.stamp
    }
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

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures")]
mod tests {
    use super::*;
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
