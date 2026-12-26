//! The computed table: `cuddCache.c`.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.
//!
//! The cache is a direct-mapped table. A two-operand operator is identified by a small code in
//! the field `h` (the function pointer `DD_CTFP` in C). A three-operand operator stores its tag
//! in the free low bits of the handles `f` and `g`, as in C.

use crate::Bdd;
use crate::manager::{
    CacheEntry, DD_MAX_CACHE_TO_SLOTS_RATIO, DD_MIN_HIT, Manager, SIZEOF_CACHE, floor_log2,
};
use crate::table::{DD_P1, DD_P2};

// The codes of the two-operand operators. They stand for the function pointers of C. A code is
// below 16 and not 0, so it cannot be mistaken for a handle or for an unused slot.
pub(crate) const OP_AND: u32 = 1;
pub(crate) const OP_XOR: u32 = 2;
pub(crate) const OP_EXIST_ABSTRACT: u32 = 3;
pub(crate) const OP_LEQ: u32 = 4;
pub(crate) const OP_RESTRICT: u32 = 5;
pub(crate) const OP_CONSTRAIN: u32 = 6;
pub(crate) const OP_COFACTOR: u32 = 7;

// The tags of the three-operand operators (cuddInt.h).
pub(crate) const DD_BDD_ITE_TAG: u32 = 0x0e;
pub(crate) const DD_BDD_COMPOSE_RECUR_TAG: u32 = 0x2e;

/// `ddCHash2`: the hash function of the cache.
fn dd_chash2(o: u32, f: u32, g: u32, s: u32) -> usize {
    (f.wrapping_add(o)
        .wrapping_mul(DD_P1)
        .wrapping_add(g)
        .wrapping_mul(DD_P2)
        >> s) as usize
}

impl Manager {
    /// `cuddInitCache`: initializes the computed table.
    pub(crate) fn init_cache(&mut self, cache_size: u32, max_cache_size: u32) {
        // Round cacheSize to largest power of 2 not greater than the requested initial cache size.
        let log_size = floor_log2(cache_size.max(self.slots / 2));
        let cache_size = 1u32 << log_size;
        self.cache = vec![CacheEntry::default(); cache_size as usize];
        self.memused += (cache_size as usize + 1) * SIZEOF_CACHE;
        self.cache_slots = cache_size;
        self.cache_shift = 32 - log_size;
        self.max_cache_hard = max_cache_size;
        // If cacheSlack is non-negative, we can resize.
        self.cache_slack = max_cache_size.min(DD_MAX_CACHE_TO_SLOTS_RATIO.wrapping_mul(self.slots))
            as i32
            - 2 * cache_size as i32;
        self.min_hit = DD_MIN_HIT / (100.0 - DD_MIN_HIT); // Cudd_SetMinHit(DD_MIN_HIT)
        // Initialize to avoid division by 0 and immediate resizing.
        self.cache_misses = f64::from((f64::from(cache_size) * self.min_hit + 1.0) as i32);
        self.cache_hits = 0.0;
        self.tot_cache_hits = 0.0;
        // The sum of cacheMisses and totCacheMisses is always correct, even though cacheMisses
        // is larger than it should for the reasons explained above.
        self.tot_cache_misses = -self.cache_misses;
        self.cache_collisions = 0.0;
        self.cache_inserts = 0.0;
        self.cache_last_inserts = 0.0;
        self.cache_deletions = 0.0;
    }

    /// `cuddCacheInsert`: inserts a result for a function with three operands. The operator tag
    /// is split and stored into unused bits of the first two handles.
    pub(crate) fn cache_insert(&mut self, op: u32, f: Bdd, g: Bdd, h: Bdd, data: Bdd) {
        let uf = f.0 | (op & 0xe);
        let ug = g.0 | (op >> 4);
        let uh = h.0;
        let posn = dd_chash2(uh, uf, ug, self.cache_shift);
        let entry = &mut self.cache[posn];
        self.cache_collisions += f64::from(u32::from(entry.data != 0));
        self.cache_inserts += 1.0;
        entry.f = uf;
        entry.g = ug;
        entry.h = uh;
        entry.data = data.0;
    }

    /// `cuddCacheInsert2`: inserts a result for a function with two operands.
    pub(crate) fn cache_insert2(&mut self, op: u32, f: Bdd, g: Bdd, data: Bdd) {
        let posn = dd_chash2(op, f.0, g.0, self.cache_shift);
        let entry = &mut self.cache[posn];
        if entry.data != 0 {
            self.cache_collisions += 1.0;
        }
        self.cache_inserts += 1.0;
        entry.f = f.0;
        entry.g = g.0;
        entry.h = op;
        entry.data = data.0;
    }

    /// `cuddCacheLookup`: the result of `op` applied to `f`, `g` and `h`, or `None`.
    pub(crate) fn cache_lookup(&mut self, op: u32, f: Bdd, g: Bdd, h: Bdd) -> Option<Bdd> {
        let uf = f.0 | (op & 0xe);
        let ug = g.0 | (op >> 4);
        let uh = h.0;
        let posn = dd_chash2(uh, uf, ug, self.cache_shift);
        let en = self.cache[posn];
        if en.data != 0 && en.f == uf && en.g == ug && en.h == uh {
            let data = Bdd(en.data).regular();
            self.cache_hits += 1.0;
            if self.nodes[data.id()].rf == 0 {
                self.reclaim(data);
            }
            return Some(Bdd(en.data));
        }
        self.cache_miss();
        None
    }

    /// `cuddCacheLookup2`: the result of `op` applied to `f` and `g`, or `None`.
    pub(crate) fn cache_lookup2(&mut self, op: u32, f: Bdd, g: Bdd) -> Option<Bdd> {
        let posn = dd_chash2(op, f.0, g.0, self.cache_shift);
        let en = self.cache[posn];
        if en.data != 0 && en.f == f.0 && en.g == g.0 && en.h == op {
            let data = Bdd(en.data).regular();
            self.cache_hits += 1.0;
            if self.nodes[data.id()].rf == 0 {
                self.reclaim(data);
            }
            return Some(Bdd(en.data));
        }
        self.cache_miss();
        None
    }

    /// The tail of the lookups: a cache miss decides whether to resize.
    fn cache_miss(&mut self) {
        self.cache_misses += 1.0;
        if self.cache_slack >= 0 && self.cache_hits > self.cache_misses * self.min_hit {
            self.cache_resize();
        }
    }

    /// `cuddCacheResize`: doubles the cache.
    pub(crate) fn cache_resize(&mut self) {
        let oldslots = self.cache_slots;
        let slots = oldslots << 1;
        self.cache_slots = slots;
        let mut cache = vec![CacheEntry::default(); slots as usize];
        self.cache_shift -= 1;
        let shift = self.cache_shift;
        self.memused += (slots - oldslots) as usize * SIZEOF_CACHE;
        self.cache_slack -= slots as i32; // need these many slots to double again
        // Copy from old cache to new one.
        let mut moved = 0;
        for old in &self.cache {
            if old.data != 0 {
                let posn = dd_chash2(old.h, old.f, old.g, shift);
                cache[posn] = *old;
                moved += 1;
            }
        }
        self.cache = cache;
        // Reinitialize measurements so as to avoid division by 0 and immediate resizing.
        let offset = f64::from((f64::from(slots) * self.min_hit + 1.0) as i32);
        self.tot_cache_misses += self.cache_misses - offset;
        self.cache_misses = offset;
        self.tot_cache_hits += self.cache_hits;
        self.cache_hits = 0.0;
        self.cache_last_inserts = self.cache_inserts - f64::from(moved);
    }

    /// `cuddCacheFlush`: flushes the cache.
    pub(crate) fn cache_flush(&mut self) {
        for c in &mut self.cache {
            self.cache_deletions += f64::from(u32::from(c.data != 0));
            c.data = 0;
        }
        self.cache_last_inserts = self.cache_inserts;
    }
}
