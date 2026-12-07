//! Sharing of equal arc records.
//!
//! A library of N masters with the same shape has N copies of each arc record. The interner
//! keeps the first record it sees for each value and hands out that record again, so a build
//! holds each distinct record once. Records are compared by the blake3 hash of their
//! `.sclib` body bytes, so "equal" means "encodes to the same bytes". "First seen" is the
//! order of the masters and of their arcs; the maps are only looked up, never iterated, so
//! the result does not depend on a hash order. The `.sclib` bytes do not
//! change: a shared record is written once per arc, as before.

use std::collections::HashMap;
use std::sync::Arc;

use super::model::{FittedDelay, Library, Nldm};

/// Interns arc records by value.
#[derive(Debug, Default)]
pub struct ArcInterner {
    tables: HashMap<[u8; 32], Arc<Nldm>>,
    fits: HashMap<[u8; 32], Arc<FittedDelay>>,
}

impl ArcInterner {
    /// An interner that has seen nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The first record seen that equals `v`, or `v` itself when it is the first.
    ///
    /// A record that cannot be encoded is returned as it is, unshared.
    pub fn tables(&mut self, v: &Arc<Nldm>) -> Arc<Nldm> {
        let Ok(bytes) = postcard::to_stdvec(&**v) else {
            return Arc::clone(v);
        };
        let key = *blake3::hash(&bytes).as_bytes();
        Arc::clone(self.tables.entry(key).or_insert_with(|| Arc::clone(v)))
    }

    /// Like [`ArcInterner::tables`], for a fitted delay.
    pub fn fit(&mut self, v: &Arc<FittedDelay>) -> Arc<FittedDelay> {
        let Ok(bytes) = postcard::to_stdvec(&**v) else {
            return Arc::clone(v);
        };
        let key = *blake3::hash(&bytes).as_bytes();
        Arc::clone(self.fits.entry(key).or_insert_with(|| Arc::clone(v)))
    }

    /// Makes every arc of `lib` share its records with the first equal arc, in master order.
    pub fn share(&mut self, lib: &mut Library) {
        for arc in lib.masters.iter_mut().flat_map(|m| m.arcs.iter_mut()) {
            arc.tables = self.tables(&arc.tables);
            if let Some(f) = &arc.fit {
                arc.fit = Some(self.fit(f));
            }
        }
    }

    /// The number of distinct table records and fit records seen.
    #[must_use]
    pub fn distinct(&self) -> (usize, usize) {
        (self.tables.len(), self.fits.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::model::Table;

    fn nldm(first: f64) -> Arc<Nldm> {
        Arc::new(Nldm {
            cell_rise: Some(Table {
                var_1: None,
                index_1: Vec::new(),
                var_2: None,
                index_2: Vec::new(),
                values: vec![first],
            }),
            ..Nldm::default()
        })
    }

    #[test]
    fn equal_values_share_the_first_record() {
        let mut i = ArcInterner::new();
        let (a, b, c) = (nldm(1.0), nldm(1.0), nldm(2.0));
        let first = i.tables(&a);
        assert!(Arc::ptr_eq(&first, &a));
        // `b` equals `a`, so the first record comes back, not `b`.
        let second = i.tables(&b);
        assert!(Arc::ptr_eq(&second, &a));
        assert!(!Arc::ptr_eq(&second, &b));
        // A different value is its own record.
        let third = i.tables(&c);
        assert!(Arc::ptr_eq(&third, &c));
        assert_eq!(i.distinct(), (2, 0));
    }

    #[test]
    fn values_that_differ_in_the_bits_do_not_share() {
        // 0.0 and -0.0 compare equal as floats but encode differently.
        let mut i = ArcInterner::new();
        let (a, b) = (nldm(0.0), nldm(-0.0));
        i.tables(&a);
        assert!(Arc::ptr_eq(&i.tables(&b), &b));
        assert_eq!(i.distinct().0, 2);
    }

    #[test]
    fn records_that_differ_only_in_their_waves_do_not_share() {
        use crate::library::model::{DriverWaves, WaveSource};
        let w = |t: f64| DriverWaves {
            slew: vec![10.0],
            load: vec![1.0],
            levels: vec![0.5],
            time: vec![t],
            current: vec![0.25],
            reference: vec![0.0],
            swing: 0.75,
            source: WaveSource::Ccs,
        };
        let with = |wave: Option<DriverWaves>, fall: Option<DriverWaves>| {
            Arc::new(Nldm {
                rise_wave: wave,
                fall_wave: fall,
                ..Nldm::default()
            })
        };
        let mut i = ArcInterner::new();
        let a = with(Some(w(1.0)), None);
        let same = with(Some(w(1.0)), None);
        assert!(Arc::ptr_eq(&i.tables(&a), &a));
        assert!(Arc::ptr_eq(&i.tables(&same), &a));
        // Another time, the wave on the other edge, or no wave at all: each is a record.
        for other in [
            with(Some(w(2.0)), None),
            with(None, Some(w(1.0))),
            with(None, None),
        ] {
            assert!(Arc::ptr_eq(&i.tables(&other), &other));
        }
        assert_eq!(i.distinct().0, 4);
    }
}
