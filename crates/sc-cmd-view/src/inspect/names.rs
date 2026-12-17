//! The name index of a design: an `fst::Map` from the full name of every instance, net, pin and
//! port to its kind and row. A reference is one `get`; `design.find` walks ranges of it, or runs a
//! name pattern as an automaton over them. Nothing scans the tables of the design.
//!
//! Keys. A key is one kind byte (`0` module, `1` instance, `2` net, `3` pin, `4` port) and the
//! full name: for an object of the top module the name as stored (a flat design stores
//! `a/b/c` as one name), for an object inside an instance of a module the path of instance names
//! joined with `/` and then the local name, once for every path that reaches the module. A pin is
//! `instance/pin`, a bus bit is `name[bit]`. Keys are in byte order, so one kind is one range and
//! a prefix is a range. The value is the kind and the row (`kind << 32 | row`); a key that two
//! different objects have (a flat name that equals a hierarchical path) has the value
//! [`AMBIGUOUS`], and the objects are in a side table ([`Built::dups_of`]): a lookup of it is an
//! error, a walk lists each of them.
//!
//! Paths. Only modules that the top module reaches have paths. The paths of a module are made in
//! Kahn's order over the module instances of the reachable modules, so a module is visited after
//! all of its reachable parents. The first path in byte order is the canonical one: the full name
//! of an object that was asked for by row ([`Built::full_name`]).
//!
//! Ranges. The build records every 16384th key as a split key, so a kind is a list of key ranges
//! of about equal size ([`Built::ranges`]). The walks of `design.find` run per range, in parallel.
//!
//! Children. The same build makes the list of the live instances of each module, in row order
//! (compressed rows by parent module), which `design.object` reads to list the children of a
//! module or instance: a page costs the page, not the instance table.
//!
//! Cost. The build runs once per view (`ObjectIndex`, like the net index) or, in a session, once
//! per snapshot ([`crate::inspect::session`]). The keys are made in parallel in chunks of rows and
//! sorted in parallel; the paths, the list of children and the FST are serial: one pass over the
//! modules, the instance table and the sorted keys (an FST is built by one pass over its sorted
//! keys), small next to the key generation and sort that grow with the number of keys. Memory
//! while it builds: the key bytes plus 24 bytes of entry per key; after it the FST bytes alone,
//! the split keys, and four bytes per live instance. The numbers are on the page of the design
//! queries. Bounds: at most [`MAX_KEYS`] keys, at most [`MAX_PREFIXES`] paths to one module, and a
//! chunk of rows may hold at most 4 GiB of key bytes; a design above one is refused with the
//! error of the index. Never called from a rayon worker through [`ObjectIndex`].

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use fst::Map;
use fst::MapBuilder;
use rayon::prelude::*;
use sc_core::id::NetId;
use sc_db::{Design, MasterRef};

use super::model::{KINDS, live};
use super::{Error, ErrorKind, Kind, instance_live};

/// The value of a key that more than one object has.
pub(super) const AMBIGUOUS: u64 = u64::MAX;

/// The most prefixes (paths from the top module) one module may have: an instance tree that
/// expands beyond it is refused, not built.
const MAX_PREFIXES: usize = 1 << 20;

/// The most keys of an index: 134 million, about 3 GiB of entries while it builds.
pub(super) const MAX_KEYS: u64 = 1 << 27;

/// Rows made into keys together.
const CHUNK: u32 = 1 << 16;

/// One split key for every this many keys.
const SPLIT: u64 = 1 << 14;

/// The key byte of a kind.
#[must_use]
pub(super) fn kind_byte(kind: Kind) -> u8 {
    b'0' + u8::try_from(KINDS.iter().position(|k| *k == kind).unwrap_or(0)).unwrap_or(0)
}

/// The kind of a key byte.
#[must_use]
pub(super) fn kind_of_byte(b: u8) -> Option<Kind> {
    if b == super::ctree::KEY {
        return Some(Kind::CtreeNode);
    }
    KINDS.get(usize::from(b.checked_sub(b'0')?)).copied()
}

fn index_error(message: String) -> Error {
    Error {
        kind: ErrorKind::Index,
        message,
    }
}

/// The live instances of each module in row order.
#[derive(Debug, Default)]
pub struct Children {
    start: Vec<u32>,
    rows: Vec<u32>,
}

impl Children {
    /// The rows of the live instances whose parent is `module`, ascending.
    #[must_use]
    pub fn of(&self, module: u32) -> &[u32] {
        let m = module as usize;
        match (self.start.get(m), self.start.get(m + 1)) {
            (Some(&a), Some(&b)) => &self.rows[a as usize..b as usize],
            _ => &[],
        }
    }

    fn build(d: &Design) -> Children {
        let modules = d.modules.len() as usize;
        let mut start = vec![0u32; modules + 1];
        let live_inst = |i: u32| instance_live(d, i);
        for i in 0..d.insts.len() {
            if live_inst(i) {
                start[d.insts.parent.get(i).raw() as usize + 1] += 1;
            }
        }
        for m in 0..modules {
            start[m + 1] += start[m];
        }
        let mut fill = start.clone();
        let mut rows = vec![0u32; start[modules] as usize];
        for i in 0..d.insts.len() {
            if live_inst(i) {
                let p = d.insts.parent.get(i).raw() as usize;
                rows[fill[p] as usize] = i;
                fill[p] += 1;
            }
        }
        Children { start, rows }
    }
}

/// The built index.
#[derive(Debug)]
pub struct Built {
    map: Map<Vec<u8>>,
    keys: u64,
    splits: Vec<Vec<u8>>,
    dups: Vec<(Vec<u8>, Vec<u64>)>,
    canon: Vec<Option<String>>,
    children: Children,
}

impl Built {
    /// The FST.
    #[must_use]
    pub fn map(&self) -> &Map<Vec<u8>> {
        &self.map
    }

    /// The number of keys.
    #[must_use]
    pub fn keys(&self) -> u64 {
        self.keys
    }

    /// The size of the FST in bytes.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.map.as_fst().size()
    }

    /// The number of split keys.
    #[must_use]
    pub fn splits(&self) -> usize {
        self.splits.len()
    }

    /// The live instances of each module.
    #[must_use]
    pub fn children(&self) -> &Children {
        &self.children
    }

    /// The row of the object of `kind` with the full name `name`.
    ///
    /// # Errors
    /// `NotFound` when there is none, `Ambiguous` when two objects have the name.
    pub fn get(&self, kind: Kind, name: &str) -> Result<u32, Error> {
        let mut key = Vec::with_capacity(name.len() + 1);
        key.push(kind_byte(kind));
        key.extend_from_slice(name.as_bytes());
        match self.map.get(&key) {
            None => Err(Error {
                kind: ErrorKind::NotFound,
                message: "no live object has this name".to_owned(),
            }),
            Some(AMBIGUOUS) => Err(Error {
                kind: ErrorKind::Ambiguous,
                message: "two objects have this name (a stored name equals a hierarchical path); give `kind` and `id`".to_owned(),
            }),
            Some(v) => Ok(u32::try_from(v & 0xFFFF_FFFF).unwrap_or(u32::MAX)),
        }
    }

    /// The objects (`kind << 32 | row`, ascending) of a key that more than one object has.
    #[must_use]
    pub fn dups_of(&self, key: &[u8]) -> &[u64] {
        match self.dups.binary_search_by(|(k, _)| k.as_slice().cmp(key)) {
            Ok(i) => &self.dups[i].1,
            Err(_) => &[],
        }
    }

    /// The key ranges `[lo, hi)` of `kind`, in order, of about equal numbers of keys.
    #[must_use]
    pub fn ranges(&self, kind: Kind) -> Vec<(Vec<u8>, Vec<u8>)> {
        let kb = kind_byte(kind);
        let (lo, hi) = (vec![kb], vec![kb + 1]);
        let a = self
            .splits
            .partition_point(|s| s.as_slice() <= lo.as_slice());
        let b = self
            .splits
            .partition_point(|s| s.as_slice() < hi.as_slice());
        let mut out = Vec::with_capacity(b.saturating_sub(a) + 1);
        let mut from = lo;
        for s in &self.splits[a..b] {
            out.push((std::mem::replace(&mut from, s.clone()), s.clone()));
        }
        out.push((from, hi));
        out
    }

    /// The full name of the object: its canonical path from the top module and its name. An
    /// object of a module that the top module does not reach has its local name.
    #[must_use]
    pub fn full_name(&self, d: &Design, kind: Kind, row: u32) -> String {
        let mut bytes = Vec::new();
        let prefix = scope(d, kind, row)
            .and_then(|m| self.canon.get(m as usize))
            .and_then(|p| p.as_deref());
        if let Some(p) = prefix {
            bytes.extend_from_slice(p.as_bytes());
        }
        name_bytes(d, kind, row, &mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// The canonical path prefix of the objects of `module` (`a/b/`, empty for the top module);
    /// `None` when the top module does not reach it.
    #[must_use]
    pub fn path_of(&self, module: u32) -> Option<&str> {
        self.canon.get(module as usize)?.as_deref()
    }
}

/// The index of a view, built by the first query that needs it and shared by the others.
#[derive(Debug, Default)]
pub struct ObjectIndex {
    cell: OnceLock<Result<Built, Error>>,
    builds: AtomicU32,
}

impl ObjectIndex {
    /// The index of `d`, built by the first caller; concurrent callers wait for that build. `d`
    /// must be the same design every time. The build runs on the rayon pool, so this must never
    /// be called from a pool thread (the server calls it from the blocking threads).
    ///
    /// # Errors
    /// `Index` when the design is too large for the index or its instance tree expands to too
    /// many paths.
    pub fn get(&self, d: &Design) -> Result<&Built, Error> {
        #[allow(
            clippy::disallowed_methods,
            reason = "a guard against a deadlock, not a value that reaches a result"
        )]
        {
            debug_assert!(
                rayon::current_thread_index().is_none(),
                "ObjectIndex::get called from a rayon worker"
            );
        }
        self.cell
            .get_or_init(|| {
                self.builds.fetch_add(1, Ordering::SeqCst);
                build(d)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// How many times the index was built.
    #[must_use]
    pub fn builds(&self) -> u32 {
        self.builds.load(Ordering::SeqCst)
    }
}

/// The paths from the top module to each module reached by it, each with the closing `/`; the top
/// module has the empty path. A module that no path from the top reaches has none.
fn prefixes(d: &Design) -> Result<Vec<Vec<String>>, Error> {
    let modules = d.modules.len() as usize;
    let mut out: Vec<Vec<String>> = vec![Vec::new(); modules];
    let Some(top) = d.top.map(sc_core::id::ModuleId::raw) else {
        return Ok(out);
    };
    if top as usize >= modules {
        return Ok(out);
    }
    // The module instances of each module (one serial pass over the instances).
    let mut kids: Vec<Vec<(u32, u32)>> = vec![Vec::new(); modules];
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        if let MasterRef::Module(m) = *d.insts.master.get(i) {
            let p = d.insts.parent.get(i).raw() as usize;
            if p < modules && (m.raw() as usize) < modules {
                kids[p].push((m.raw(), i));
            }
        }
    }
    // The modules the top module reaches, and for each the number of edges from them.
    let mut reach = vec![false; modules];
    reach[top as usize] = true;
    let mut stack = vec![top];
    while let Some(m) = stack.pop() {
        for &(c, _) in &kids[m as usize] {
            if !reach[c as usize] {
                reach[c as usize] = true;
                stack.push(c);
            }
        }
    }
    let mut parents = vec![0u32; modules];
    for (p, ks) in kids.iter().enumerate() {
        if reach[p] {
            for &(c, _) in ks {
                parents[c as usize] += 1;
            }
        }
    }
    // Kahn's order: a module is visited after all its reachable parents.
    out[top as usize].push(String::new());
    let mut ready = vec![top];
    let mut total = 0usize;
    while let Some(m) = ready.pop() {
        let mine = out[m as usize].clone();
        for &(child, inst) in &kids[m as usize] {
            let name = d.names.get(d.insts.name.get(inst).raw());
            for p in &mine {
                out[child as usize].push(sc_core::hier_name::scope_prefix(p, name));
            }
            total += mine.len();
            if out[child as usize].len() > MAX_PREFIXES || total as u64 > MAX_KEYS {
                return Err(index_error(format!(
                    "the instance tree reaches a module by more than {MAX_PREFIXES} paths, or has more than {MAX_KEYS} paths in all"
                )));
            }
            parents[child as usize] -= 1;
            if parents[child as usize] == 0 {
                ready.push(child);
            }
        }
    }
    for p in &mut out {
        p.sort();
    }
    Ok(out)
}

/// The key bytes of a chunk of rows and, for each key, its offset, length and value.
type Chunk = (Vec<u8>, Vec<(u32, u32, u64)>);

/// One key: where its bytes are and its value.
struct Entry {
    chunk: u32,
    off: u32,
    len: u32,
    val: u64,
}

fn name_bytes(d: &Design, kind: Kind, row: u32, out: &mut Vec<u8>) {
    match kind {
        // Not in the name index.
        Kind::CtreeNode | Kind::Marker | Kind::HierNode => {}
        Kind::Module => {
            out.extend_from_slice(d.names.get(d.modules.name.get(row).raw()).as_bytes());
        }
        Kind::Instance => {
            out.extend_from_slice(d.names.get(d.insts.name.get(row).raw()).as_bytes());
        }
        Kind::Net => {
            out.extend_from_slice(sc_ctree::netlist::net_name(d, NetId::new(row)).as_bytes());
        }
        Kind::Port => out.extend_from_slice(d.port_names(row).0.as_bytes()),
        Kind::Pin => {
            let inst = d.pins.inst.get(row).raw();
            let name = d.names.get(d.insts.name.get(inst).raw());
            for part in
                sc_core::hier_name::object_parts(name, d.names.get(d.pins.port.get(row).raw()))
            {
                out.extend_from_slice(part.as_bytes());
            }
        }
    }
}

/// The module whose paths prefix the name of the object.
fn scope(d: &Design, kind: Kind, row: u32) -> Option<u32> {
    Some(match kind {
        Kind::Module | Kind::CtreeNode | Kind::Marker | Kind::HierNode => return None,
        Kind::Instance => d.insts.parent.get(row).raw(),
        Kind::Net => d.nets.parent.get(row).raw(),
        Kind::Port => d.ports.module.get(row).raw(),
        Kind::Pin => d.insts.parent.get(d.pins.inst.get(row).raw()).raw(),
    })
}

fn kind_index(kind: Kind) -> u64 {
    u64::try_from(KINDS.iter().position(|k| *k == kind).unwrap_or(0)).unwrap_or(0)
}

#[allow(
    clippy::too_many_lines,
    reason = "one pass per phase of the build, in order"
)]
pub(super) fn build(d: &Design) -> Result<Built, Error> {
    let pre = prefixes(d)?;
    let paths = |kind: Kind, row: u32| -> usize {
        match scope(d, kind, row) {
            None => 1,
            Some(m) => pre.get(m as usize).map_or(0, Vec::len),
        }
    };
    let mut jobs: Vec<(Kind, u32, u32)> = Vec::new();
    for kind in KINDS {
        let n = super::model::rows(d, kind);
        let mut lo = 0;
        while lo < n {
            let hi = n.min(lo.saturating_add(CHUNK));
            jobs.push((kind, lo, hi));
            lo = hi;
        }
    }
    // The number of keys first, so a design above the bound is refused before it is built.
    let counts: Vec<u64> = jobs
        .par_iter()
        .map(|&(kind, lo, hi)| {
            (lo..hi)
                .filter(|&row| live(d, kind, row))
                .map(|row| paths(kind, row) as u64)
                .sum()
        })
        .collect();
    let total: u64 = counts.iter().sum();
    if total > MAX_KEYS {
        return Err(index_error(format!(
            "the design has {total} names, more than the {MAX_KEYS} the name index takes"
        )));
    }
    // The keys of the live rows of every kind, a chunk of rows at a time, in parallel.
    let parts: Vec<Chunk> = jobs
        .par_iter()
        .map(|&(kind, lo, hi)| -> Result<Chunk, Error> {
            let too_big =
                || index_error("a chunk of rows has more than 4 GiB of key bytes".to_owned());
            let mut arena = Vec::new();
            let mut entries = Vec::new();
            for row in lo..hi {
                if !live(d, kind, row) {
                    continue;
                }
                let val = (kind_index(kind) << 32) | u64::from(row);
                let paths: &[String] = match scope(d, kind, row) {
                    None => &[String::new()],
                    Some(m) => pre.get(m as usize).map_or(&[], Vec::as_slice),
                };
                for p in paths {
                    let off = arena.len();
                    arena.push(kind_byte(kind));
                    arena.extend_from_slice(p.as_bytes());
                    name_bytes(d, kind, row, &mut arena);
                    let len = arena.len() - off;
                    entries.push((
                        u32::try_from(off).map_err(|_| too_big())?,
                        u32::try_from(len).map_err(|_| too_big())?,
                        val,
                    ));
                }
            }
            u32::try_from(arena.len()).map_err(|_| too_big())?;
            Ok((arena, entries))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let mut entries: Vec<Entry> = Vec::with_capacity(usize::try_from(total).unwrap_or(0));
    for (c, (_, es)) in parts.iter().enumerate() {
        let chunk = u32::try_from(c).map_err(|_| index_error("too many chunks".to_owned()))?;
        for &(off, len, val) in es {
            entries.push(Entry {
                chunk,
                off,
                len,
                val,
            });
        }
    }
    let key = |e: &Entry| -> &[u8] {
        let a = &parts[e.chunk as usize].0;
        &a[e.off as usize..e.off as usize + e.len as usize]
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "the order is total (the key, then the value), so the result does not depend on the thread count"
    )]
    entries.par_sort_unstable_by(|a, b| key(a).cmp(key(b)).then(a.val.cmp(&b.val)));
    // The FST is built in one serial pass over the sorted keys.
    let fail = |e: fst::Error| index_error(format!("the name index cannot be built: {e}"));
    let mut builder = MapBuilder::memory();
    let mut keys = 0u64;
    let mut splits = Vec::new();
    let mut dups = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        let k = key(&entries[i]);
        let mut val = entries[i].val;
        let mut vals = vec![val];
        let mut j = i + 1;
        while j < entries.len() && key(&entries[j]) == k {
            if entries[j].val != val {
                val = AMBIGUOUS;
                vals.push(entries[j].val);
            }
            j += 1;
        }
        if val == AMBIGUOUS {
            vals.dedup();
            dups.push((k.to_vec(), vals));
        }
        if keys > 0 && keys.is_multiple_of(SPLIT) {
            splits.push(k.to_vec());
        }
        builder.insert(k, val).map_err(fail)?;
        keys += 1;
        i = j;
    }
    let bytes = builder.into_inner().map_err(fail)?;
    let map = Map::new(bytes).map_err(fail)?;
    let canon = pre.iter().map(|p| p.first().cloned()).collect();
    Ok(Built {
        map,
        keys,
        splits,
        dups,
        canon,
        children: Children::build(d),
    })
}
