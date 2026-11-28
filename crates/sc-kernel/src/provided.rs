//! The values the host of a command puts into the environment: the pinned workers of a session
//! and the models, indexes and hierarchy state of a served view.
//!
//! A value is stored and read by its type (and, for a family of one type such as the rule check
//! of each scope, by a key besides), so a reader names the type it wants and gets exactly that
//! type or nothing. There is no untyped slot and no cast that can fail: the type is the key.
//! This crate cannot name the types of the crates above it; it stores them by `TypeId`.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::sync::Arc;

type Value = Arc<dyn Any + Send + Sync>;

/// The values of the host, by type and by key.
#[derive(Default)]
pub struct Provided {
    values: BTreeMap<(TypeId, String), Value>,
}

impl std::fmt::Debug for Provided {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Provided")
            .field("values", &self.values.len())
            .finish()
    }
}

impl Provided {
    /// Puts the one value of type `T`; an earlier one is replaced.
    pub fn put<T: Send + Sync + 'static>(&mut self, value: Arc<T>) {
        self.put_keyed(String::new(), value);
    }

    /// The value of type `T`, if the host put one.
    #[must_use]
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.get_keyed::<T>("")
    }

    /// The value of type `T`, borrowed.
    #[must_use]
    pub fn get_ref<T: Send + Sync + 'static>(&self) -> Option<&T> {
        let v = self.values.get(&(TypeId::of::<T>(), String::new()))?;
        v.downcast_ref::<T>()
    }

    /// Puts the value of type `T` under `key` (one value of the type for each key).
    pub fn put_keyed<T: Send + Sync + 'static>(&mut self, key: impl Into<String>, value: Arc<T>) {
        self.values.insert((TypeId::of::<T>(), key.into()), value);
    }

    /// The value of type `T` under `key`, if the host put one.
    #[must_use]
    pub fn get_keyed<T: Send + Sync + 'static>(&self, key: &str) -> Option<Arc<T>> {
        let v = self.values.get(&(TypeId::of::<T>(), key.to_owned()))?;
        // The key holds the type, so the downcast cannot fail; `None` here would be a bug of this
        // module, never a case a caller can see.
        Arc::clone(v).downcast::<T>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_found_by_its_type_and_key_only() {
        let mut p = Provided::default();
        assert!(p.get::<String>().is_none());
        p.put(Arc::new(String::from("a")));
        p.put_keyed("k", Arc::new(7_u32));
        p.put_keyed("j", Arc::new(8_u32));
        assert_eq!(p.get::<String>().as_deref().map(String::as_str), Some("a"));
        assert!(p.get::<u32>().is_none());
        assert_eq!(p.get_keyed::<u32>("k").as_deref(), Some(&7));
        assert_eq!(p.get_keyed::<u32>("j").as_deref(), Some(&8));
        assert!(p.get_keyed::<u64>("k").is_none());
        p.put_keyed("k", Arc::new(9_u32));
        assert_eq!(p.get_keyed::<u32>("k").as_deref(), Some(&9));
    }
}
