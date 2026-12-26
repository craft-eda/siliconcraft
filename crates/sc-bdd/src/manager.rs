//! The manager: `DdManager` of `cuddInt.h`, `Cudd_Init` of `cuddInit.c` and the reading
//! functions of `cuddAPI.c`.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.

use crate::{Bdd, Error};

/// `CUDD_UNIQUE_SLOTS` of `cudd.h`.
pub(crate) const CUDD_UNIQUE_SLOTS: u32 = 256;
/// `CUDD_CACHE_SLOTS` of `cudd.h`.
pub(crate) const CUDD_CACHE_SLOTS: u32 = 262_144;
/// `DD_MAXREF` is not needed: on 64-bit machines `cuddSatInc` is a plain increment.
/// `CUDD_CONST_INDEX` for a 32-bit `DdHalfWord` on a 64-bit machine.
pub(crate) const CONST_INDEX: u32 = u32::MAX >> 1;
/// `DD_DEFAULT_RESIZE`.
pub(crate) const DD_DEFAULT_RESIZE: usize = 10;
/// `DD_MEM_CHUNK`.
pub(crate) const DD_MEM_CHUNK: usize = 1022;
/// `DD_EPSILON`.
pub(crate) const DD_EPSILON: f64 = 1.0e-12;
/// `DD_MAX_SUBTABLE_DENSITY`.
pub(crate) const DD_MAX_SUBTABLE_DENSITY: u32 = 4;
/// `DD_GC_FRAC_LO` (`DD_MAX_SUBTABLE_DENSITY * 0.25`).
pub(crate) const DD_GC_FRAC_LO: f64 = 1.0;
/// `DD_GC_FRAC_HI` (`DD_MAX_SUBTABLE_DENSITY * 1.0`).
pub(crate) const DD_GC_FRAC_HI: f64 = 4.0;
/// `DD_GC_FRAC_MIN`.
pub(crate) const DD_GC_FRAC_MIN: f64 = 0.2;
/// `DD_MIN_HIT`.
pub(crate) const DD_MIN_HIT: f64 = 30.0;
/// `DD_MAX_LOOSE_FRACTION`.
const DD_MAX_LOOSE_FRACTION: usize = 5;
/// `DD_MAX_CACHE_FRACTION`.
const DD_MAX_CACHE_FRACTION: usize = 3;
/// `DD_MAX_CACHE_TO_SLOTS_RATIO`.
pub(crate) const DD_MAX_CACHE_TO_SLOTS_RATIO: u32 = 4;
/// `DD_SIFT_MAX_VAR`.
const DD_SIFT_MAX_VAR: i32 = 1000;
/// `DD_SIFT_MAX_SWAPS`.
const DD_SIFT_MAX_SWAPS: i32 = 2_000_000;
/// `DD_MAX_REORDER_GROWTH`.
const DD_MAX_REORDER_GROWTH: f64 = 1.2;
/// `DD_FIRST_REORDER`.
const DD_FIRST_REORDER: u32 = 4004;
/// `RLIMIT_DATA_DEFAULT` of `util/datalimit.c`: the value of `getSoftDataLimit` when the
/// resource limit is infinite. The limit of the process is not read, so runs are reproducible.
const RLIMIT_DATA_DEFAULT: usize = 268_435_456;
/// `sizeof(DdNode)` on a 64-bit machine.
pub(crate) const SIZEOF_NODE: usize = 32;
/// `sizeof(DdCache)` on a 64-bit machine without `DD_CACHE_PROFILE`.
pub(crate) const SIZEOF_CACHE: usize = 32;
/// `sizeof(DdSubtable)` on a 64-bit machine.
const SIZEOF_SUBTABLE: usize = 56;
/// `sizeof(DdManager)`: only used for the `memused` estimate, which steers the GC fraction.
const SIZEOF_MANAGER: usize = 1280;
/// The handle limit: a handle keeps the arena index in 28 bits.
pub(crate) const MAX_NODES: usize = 1 << 28;

/// A node: `DdNode` of `cuddInt.h`. The links are handles (arena index shifted by 4).
///
/// For a constant node `t` and `e` hold the low and high word of the `f64` value, as the union
/// `type` does in C.
#[derive(Clone, Copy, Default)]
pub(crate) struct Node {
    /// `index`: the variable index, `CONST_INDEX` for a constant.
    pub(crate) index: u32,
    /// `ref`.
    pub(crate) rf: u32,
    /// `next`: the next node of the collision chain or of the free list.
    pub(crate) next: u32,
    /// `type.kids.T`.
    pub(crate) t: u32,
    /// `type.kids.E`.
    pub(crate) e: u32,
}

/// `DdSubtable` of `cuddInt.h` (the fields of lazy sifting are not ported).
pub(crate) struct Subtable {
    /// `nodelist`: the hash table of collision chains.
    pub(crate) nodelist: Vec<u32>,
    /// `shift`.
    pub(crate) shift: u32,
    /// `slots`.
    pub(crate) slots: u32,
    /// `keys`.
    pub(crate) keys: u32,
    /// `maxKeys`.
    pub(crate) max_keys: u32,
    /// `dead`.
    pub(crate) dead: u32,
    /// `next`: the next variable of the group.
    pub(crate) next: u32,
    /// `bindVar`.
    pub(crate) bind_var: i32,
}

/// `DdCache` of `cuddInt.h`: one slot of the computed table.
#[derive(Clone, Copy, Default)]
pub(crate) struct CacheEntry {
    pub(crate) f: u32,
    pub(crate) g: u32,
    pub(crate) h: u32,
    pub(crate) data: u32,
}

/// The arguments of `Cudd_Init` (the number of ZDD variables is always 0).
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Initial number of variables (`numVars`).
    pub num_vars: u32,
    /// Initial size of a subtable (`numSlots`).
    pub unique_slots: u32,
    /// Initial size of the cache (`cacheSize`).
    pub cache_slots: u32,
    /// Target maximum memory (`maxMemory`); 0 takes the default of `getSoftDataLimit`.
    pub max_memory: usize,
}

impl Default for Params {
    /// `Cudd_Init(0, 0, CUDD_UNIQUE_SLOTS, CUDD_CACHE_SLOTS, 0)`.
    fn default() -> Params {
        Params {
            num_vars: 0,
            unique_slots: CUDD_UNIQUE_SLOTS,
            cache_slots: CUDD_CACHE_SLOTS,
            max_memory: 0,
        }
    }
}

/// Visited stamps of `dag_size` and `support_indices`: the stand-in for the flag bits that CUDD
/// sets in the `next` pointers. A node is visited when its stamp equals `epoch`; a new call
/// takes a new epoch, so a call costs the size of the function, not of the arena.
#[derive(Default)]
pub(crate) struct Marks {
    pub(crate) stamps: Vec<u32>,
    pub(crate) epoch: u32,
}

/// `DdManager` of `cuddInt.h`, limited to the fields that the BDD core uses.
pub struct Manager {
    /// The node arena. Node 0 is the sentinel of the collision chains (`sentinel`).
    pub(crate) nodes: Vec<Node>,
    pub(crate) one: Bdd,
    pub(crate) zero: Bdd,
    pub(crate) plusinfinity: Bdd,
    pub(crate) minusinfinity: Bdd,
    pub(crate) background: Bdd,
    // Computed table.
    pub(crate) cache: Vec<CacheEntry>,
    pub(crate) cache_slots: u32,
    pub(crate) cache_shift: u32,
    pub(crate) cache_misses: f64,
    pub(crate) cache_hits: f64,
    pub(crate) min_hit: f64,
    /// Scratch stamps of the read-only traversals.
    pub(crate) marks: std::cell::RefCell<Marks>,
    pub(crate) cache_slack: i32,
    pub(crate) max_cache_hard: u32,
    // Unique table.
    pub(crate) size: usize,
    pub(crate) max_size: usize,
    pub(crate) subtables: Vec<Subtable>,
    pub(crate) constants: Subtable,
    pub(crate) slots: u32,
    pub(crate) keys: u32,
    pub(crate) dead: u32,
    pub(crate) max_live: u32,
    pub(crate) min_dead: u32,
    pub(crate) gc_enabled: bool,
    pub(crate) gc_frac: f64,
    pub(crate) loose_up_to: u32,
    pub(crate) init_slots: u32,
    pub(crate) allocated: f64,
    pub(crate) reclaimed: f64,
    pub(crate) perm: Vec<i32>,
    pub(crate) invperm: Vec<i32>,
    pub(crate) vars: Vec<Bdd>,
    pub(crate) isolated: u32,
    /// `interact`: the interaction matrix while reordering.
    pub(crate) interact: Vec<u64>,
    // Memory management.
    /// The start of the free list (handle, 0 for empty).
    pub(crate) next_free: u32,
    /// The number of chunks of `DD_MEM_CHUNK` nodes in the arena (`memoryList`).
    pub(crate) chunks: usize,
    /// `stash`: the memory reserve; it is never given up here.
    pub(crate) stash: bool,
    // Parameters of reordering.
    pub(crate) reordered: bool,
    pub(crate) reorderings: u32,
    pub(crate) sift_max_var: i32,
    pub(crate) sift_max_swap: i32,
    pub(crate) dd_total_number_swapping: i32,
    pub(crate) max_growth: f64,
    pub(crate) next_dyn: u32,
    pub(crate) peak_live_nodes: u32,
    // General.
    pub(crate) epsilon: f64,
    pub(crate) error_code: Option<Error>,
    /// Set when an operation met an argument that CUDD reports as `CUDD_INVALID_ARG`.
    pub(crate) invalid_arg: bool,
    // Statistics.
    pub(crate) memused: usize,
    pub(crate) maxmem: usize,
    pub(crate) maxmemhard: usize,
    pub(crate) garbage_collections: i32,
    pub(crate) tot_cache_hits: f64,
    pub(crate) tot_cache_misses: f64,
    pub(crate) cache_collisions: f64,
    pub(crate) cache_inserts: f64,
    pub(crate) cache_last_inserts: f64,
    pub(crate) cache_deletions: f64,
}

/// `Manager::new` cannot fail in C unless memory is exhausted; here the handle space is.
fn init_failed<T>() -> T {
    panic!("sc-bdd: out of handle space in Manager::new")
}

/// `cuddComputeFloorLog2` of `cuddCache.c`.
pub(crate) fn floor_log2(mut value: u32) -> u32 {
    let mut floor_log = 0;
    while value > 1 {
        floor_log += 1;
        value >>= 1;
    }
    floor_log
}

impl Manager {
    /// `Cudd_Init` with `cuddInitTable` and `cuddInitCache`: creates the manager, the
    /// constants and `num_vars` projection functions.
    ///
    /// # Panics
    ///
    /// Panics when the handle space is too small for the initial variables.
    #[must_use]
    pub fn new(p: Params) -> Manager {
        let max_memory = if p.max_memory == 0 {
            RLIMIT_DATA_DEFAULT
        } else {
            p.max_memory
        };
        let loose_up_to = ((max_memory / SIZEOF_NODE) / DD_MAX_LOOSE_FRACTION) as u32;
        let mut m = Manager::init_table(p.num_vars, p.unique_slots, loose_up_to);
        m.maxmem = max_memory / 10 * 9;
        let max_cache_size = ((max_memory / SIZEOF_CACHE) / DD_MAX_CACHE_FRACTION) as u32;
        m.init_cache(p.cache_slots, max_cache_size);
        // Initialize constants.
        m.one = m.unique_const(1.0).unwrap_or_else(init_failed);
        m.cudd_ref(m.one);
        m.zero = m.unique_const(0.0).unwrap_or_else(init_failed);
        m.cudd_ref(m.zero);
        m.plusinfinity = m.unique_const(f64::INFINITY).unwrap_or_else(init_failed);
        m.cudd_ref(m.plusinfinity);
        m.minusinfinity = m
            .unique_const(f64::NEG_INFINITY)
            .unwrap_or_else(init_failed);
        m.cudd_ref(m.minusinfinity);
        m.background = m.zero;
        // Create the projection functions.
        let (one, zero) = (m.one, m.one.inv());
        for i in 0..m.size {
            let v = m
                .unique_inter(i as u32, one, zero)
                .unwrap_or_else(init_failed);
            m.vars.push(v);
            m.cudd_ref(v);
        }
        m.memused += std::mem::size_of::<usize>() * m.max_size;
        m
    }

    /// `cuddInitTable` of `cuddTable.c` (without ZDD variables).
    fn init_table(num_vars: u32, num_slots: u32, loose_up_to: u32) -> Manager {
        let mut slots: u32 = 8;
        while slots < num_slots {
            slots <<= 1;
        }
        let shift = 32 - floor_log2(slots);
        let n = num_vars as usize;
        let max_size = DD_DEFAULT_RESIZE.max(n);
        let total_slots = (num_vars + 1) * slots;
        let mut subtables = Vec::with_capacity(max_size);
        let mut perm = Vec::with_capacity(max_size);
        let mut invperm = Vec::with_capacity(max_size);
        for i in 0..n {
            subtables.push(Self::new_subtable(slots, shift, i as u32, true));
            perm.push(i as i32);
            invperm.push(i as i32);
        }
        let constants = Self::new_subtable(slots, shift, 0, false);
        // The sentinel of the collision chains is node 0: ref 0, index 0, T = E = NULL.
        let nodes = vec![Node::default()];
        let memused = SIZEOF_MANAGER
            + (max_size) * (SIZEOF_SUBTABLE + 2 * 4)
            + (n + 1) * slots as usize * 8
            + (max_size + 1) * 8;
        Manager {
            nodes,
            one: Bdd(0),
            zero: Bdd(0),
            plusinfinity: Bdd(0),
            minusinfinity: Bdd(0),
            background: Bdd(0),
            cache: Vec::new(),
            cache_slots: 0,
            cache_shift: 0,
            cache_misses: 0.0,
            cache_hits: 0.0,
            min_hit: 0.0,
            marks: std::cell::RefCell::new(Marks::default()),
            cache_slack: 0,
            max_cache_hard: 0,
            size: n,
            max_size,
            subtables,
            constants,
            slots: total_slots,
            keys: 0,
            dead: 0,
            max_live: u32::MAX,
            min_dead: (DD_GC_FRAC_HI * f64::from(total_slots)) as u32,
            gc_enabled: true,
            gc_frac: DD_GC_FRAC_HI,
            loose_up_to,
            init_slots: slots,
            allocated: 0.0,
            reclaimed: 0.0,
            perm,
            invperm,
            vars: Vec::with_capacity(max_size),
            isolated: 0,
            interact: Vec::new(),
            next_free: 0,
            chunks: 0,
            stash: true,
            reordered: false,
            reorderings: 0,
            sift_max_var: DD_SIFT_MAX_VAR,
            sift_max_swap: DD_SIFT_MAX_SWAPS,
            dd_total_number_swapping: 0,
            max_growth: DD_MAX_REORDER_GROWTH,
            next_dyn: DD_FIRST_REORDER,
            peak_live_nodes: 0,
            epsilon: DD_EPSILON,
            error_code: None,
            invalid_arg: false,
            memused,
            maxmem: 0,
            maxmemhard: usize::MAX,
            garbage_collections: 0,
            tot_cache_hits: 0.0,
            tot_cache_misses: 0.0,
            cache_collisions: 0.0,
            cache_inserts: 0.0,
            cache_last_inserts: 0.0,
            cache_deletions: 0.0,
        }
    }

    /// A fresh subtable of `slots` slots, as `cuddInitTable` and `ddResizeTable` make them.
    /// The chains of a variable subtable end in the sentinel (handle 0); the chains of the
    /// constant subtable end in NULL, which is handle 0 as well.
    pub(crate) fn new_subtable(slots: u32, shift: u32, next: u32, _variable: bool) -> Subtable {
        Subtable {
            nodelist: vec![0; slots as usize],
            shift,
            slots,
            keys: 0,
            max_keys: slots * DD_MAX_SUBTABLE_DENSITY,
            dead: 0,
            next,
            bind_var: 0,
        }
    }

    /// `Cudd_ReadOne`.
    #[must_use]
    pub fn one(&self) -> Bdd {
        self.one
    }

    /// `Cudd_ReadLogicZero`.
    #[must_use]
    pub fn zero(&self) -> Bdd {
        self.one.inv()
    }

    /// `Cudd_Not`.
    #[must_use]
    pub fn not(f: Bdd) -> Bdd {
        f.inv()
    }

    /// `Cudd_bddNewVar`: a new variable with index `size` at the bottom of the order.
    ///
    /// # Errors
    ///
    /// `Error::MemoryOut` when no node can be allocated.
    pub fn new_var(&mut self) -> Result<Bdd, Error> {
        if self.size as u32 >= CONST_INDEX - 1 {
            self.error_code = Some(Error::MemoryOut);
            return Err(Error::MemoryOut);
        }
        let (one, zero) = (self.one, self.one.inv());
        let r = self.unique_inter(self.size as u32, one, zero);
        self.result(r)
    }

    /// `Cudd_bddIthVar`: the variable with index `i`, created if it does not exist.
    ///
    /// # Errors
    ///
    /// `Error::MemoryOut` when no node can be allocated.
    pub fn ith_var(&mut self, i: u32) -> Result<Bdd, Error> {
        if i >= CONST_INDEX - 1 {
            self.error_code = Some(Error::MemoryOut);
            return Err(Error::MemoryOut);
        }
        if (i as usize) < self.size {
            return Ok(self.vars[i as usize]);
        }
        let (one, zero) = (self.one, self.one.inv());
        let r = self.unique_inter(i, one, zero);
        self.result(r)
    }

    /// Turns the `NULL` of a CUDD function into the error code of the manager.
    pub(crate) fn result(&self, r: Option<Bdd>) -> Result<Bdd, Error> {
        r.ok_or(self.error_code.unwrap_or(Error::MemoryOut))
    }

    /// `Cudd_ReadPerm` (an index out of range gives `u32::MAX`, CUDD's -1).
    #[must_use]
    pub fn read_perm(&self, i: u32) -> u32 {
        if i == CONST_INDEX {
            return CONST_INDEX;
        }
        if i as usize >= self.size {
            return u32::MAX;
        }
        self.perm[i as usize] as u32
    }

    /// `Cudd_ReadInvPerm` (a level out of range gives `u32::MAX`, CUDD's -1).
    #[must_use]
    pub fn read_inv_perm(&self, level: u32) -> u32 {
        if level == CONST_INDEX {
            return CONST_INDEX;
        }
        if level as usize >= self.size {
            return u32::MAX;
        }
        self.invperm[level as usize] as u32
    }

    /// `Cudd_SetMaxLive`.
    pub fn set_max_live(&mut self, n: u32) {
        self.max_live = n;
    }

    /// `Cudd_ReadMaxLive`.
    #[must_use]
    pub fn read_max_live(&self) -> u32 {
        self.max_live
    }

    /// `Cudd_ReadSize`.
    #[must_use]
    pub fn size(&self) -> u32 {
        self.size as u32
    }

    /// `Cudd_ReadNodeCount`: the number of live nodes, without the isolated projection
    /// functions and the unused constants.
    #[must_use]
    pub fn node_count(&self) -> usize {
        let mut count = i64::from(self.keys.wrapping_sub(self.dead));
        // Count isolated projection functions. Their number is subtracted from the node count
        // because they are not part of the BDDs.
        for v in &self.vars[..self.size] {
            if self.nodes[v.id()].rf == 1 {
                count -= 1;
            }
        }
        // Subtract from the count the unused constants.
        for c in [self.zero, self.plusinfinity, self.minusinfinity] {
            if self.nodes[c.id()].rf == 1 {
                count -= 1;
            }
        }
        count.max(0) as usize
    }

    /// `Cudd_ReadKeys`.
    #[must_use]
    pub fn keys(&self) -> u32 {
        self.keys
    }

    /// `Cudd_ReadDead`.
    #[must_use]
    pub fn dead(&self) -> u32 {
        self.dead
    }

    /// `Cudd_ReadErrorCode`: the error of the last failed operation, if there was one.
    #[must_use]
    pub fn error_code(&self) -> Option<Error> {
        self.error_code
    }

    /// `cuddGarbageCollect(dd, 1)`.
    pub fn garbage_collect(&mut self) {
        let _ = self.cudd_garbage_collect(true);
    }

    /// `Cudd_IsConstant`.
    #[must_use]
    pub fn is_constant(&self, f: Bdd) -> bool {
        self.nodes[f.id()].index == CONST_INDEX
    }

    /// `Cudd_NodeReadIndex`.
    #[must_use]
    pub fn node_index(&self, f: Bdd) -> u32 {
        self.nodes[f.id()].index
    }

    /// `Cudd_T` of the regular node (the complement bit of `f` is not applied). `f` must not be
    /// a constant: a constant has no children.
    #[must_use]
    pub fn then_child(&self, f: Bdd) -> Bdd {
        debug_assert!(!self.is_constant(f));
        Bdd(self.nodes[f.id()].t)
    }

    /// `Cudd_E` of the regular node (the complement bit of `f` is not applied). `f` must not be
    /// a constant: a constant has no children.
    #[must_use]
    pub fn else_child(&self, f: Bdd) -> Bdd {
        debug_assert!(!self.is_constant(f));
        Bdd(self.nodes[f.id()].e)
    }

    // The accessors of the C macros, on handles.

    /// `cuddT` (of the regular node).
    pub(crate) fn t(&self, f: Bdd) -> Bdd {
        Bdd(self.nodes[f.id()].t)
    }

    /// `cuddE` (of the regular node).
    pub(crate) fn e(&self, f: Bdd) -> Bdd {
        Bdd(self.nodes[f.id()].e)
    }

    /// `Cudd_Regular(f)->index`.
    pub(crate) fn idx(&self, f: Bdd) -> u32 {
        self.nodes[f.id()].index
    }

    /// `Cudd_Regular(f)->ref`.
    pub(crate) fn rf(&self, f: Bdd) -> u32 {
        self.nodes[f.id()].rf
    }

    /// `cuddIsConstant` / `Cudd_IsConstantInt`.
    pub(crate) fn is_const(&self, f: Bdd) -> bool {
        self.nodes[f.id()].index == CONST_INDEX
    }

    /// `dd->perm[index]` of a non-constant node.
    pub(crate) fn level(&self, index: u32) -> i32 {
        self.perm[index as usize]
    }

    /// `cuddI`: the level of a variable index, `CONST_INDEX` for a constant.
    pub(crate) fn cudd_i(&self, index: u32) -> i32 {
        if index == CONST_INDEX {
            index as i32
        } else {
            self.perm[index as usize]
        }
    }

    /// `cuddRef`.
    pub(crate) fn cudd_ref(&mut self, n: Bdd) {
        let r = &mut self.nodes[n.id()].rf;
        *r = r.wrapping_add(1);
    }

    /// `cuddDeref`.
    pub(crate) fn cudd_deref(&mut self, n: Bdd) {
        let r = &mut self.nodes[n.id()].rf;
        *r = r.wrapping_sub(1);
    }
}
