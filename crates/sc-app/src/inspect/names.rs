//! The name index of a design: an `fst::Map` from the full name of every instance, net, pin and
//! port to its kind and row. A reference is one `get`; `design.find` streams a range of it, or
//! runs a name pattern as an automaton over it. Nothing scans the tables of the design.
//!
//! Keys. A key is one kind byte (`0` module, `1` instance, `2` net, `3` pin, `4` port) and the
//! full name: for an object of the top module the name as stored (a flat design stores
//! `a/b/c` as one name), for an object inside an instance of a module the path of instance names
//! joined with `/` and then the local name, once for every path that reaches the module. A pin is
//! `instance/pin`, a bus bit is `name[bit]`. Keys are in byte order, so one kind is one range and
//! a prefix is a range. The value is the kind and the row (`kind << 32 | row`); a key that two
//! different objects have (a flat name that equals a hierarchical path) has the value
//! [`AMBIGUOUS`] and a lookup of it is an error.
//!
//! Cost. The build runs once per view (`ObjectIndex`, like the net index): the keys are made in
//! parallel in chunks of rows, sorted in parallel, and streamed into the builder, which is
//! serial by the design of an FST (one pass over the sorted keys, one transition set at a time).
//! Memory while it builds: the key bytes plus 24 bytes of entry per key; after it the FST bytes
//! alone, which share prefixes and suffixes (measured on the routed CVA6 checkpoint on the
//! page of the design queries). Never called from a rayon worker.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use fst::Map;
use fst::MapBuilder;
use rayon::prelude::*;
use sc_core::id::NetId;
use sc_db::{Design, MasterRef};

use super::model::{KINDS, live};
use super::{Error, ErrorKind, Kind};

/// The value of a key that more than one object has.
pub const AMBIGUOUS: u64 = u64::MAX;

/// The most prefixes (paths from the top module) one module may have: an instance tree that
/// expands beyond it is refused, not built.
const MAX_PREFIXES: usize = 1 << 20;

/// Rows made into keys together.
const CHUNK: u32 = 1 << 16;

/// The key byte of a kind.
#[must_use]
pub fn kind_byte(kind: Kind) -> u8 {
    b'0' + u8::try_from(KINDS.iter().position(|k| *k == kind).unwrap_or(0)).unwrap_or(0)
}

/// The kind of a key byte.
#[must_use]
pub fn kind_of_byte(b: u8) -> Option<Kind> {
    KINDS.get(usize::from(b.checked_sub(b'0')?)).copied()
}

/// The built index.
#[derive(Debug)]
pub struct Built {
    map: Map<Vec<u8>>,
    keys: u64,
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
    /// `InvalidParams` when the instance tree expands to more paths than 1048576 for a
    /// module.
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

/// The paths from the top module to each module, each with the closing `/`; the top module has
/// the empty path. A module that no path reaches has none, so its objects have no full name.
fn prefixes(d: &Design) -> Result<Vec<Vec<String>>, Error> {
    let modules = d.modules.len() as usize;
    let mut out: Vec<Vec<String>> = vec![Vec::new(); modules];
    let Some(top) = d.top.map(sc_core::id::ModuleId::raw) else {
        return Ok(out);
    };
    // The module instances of each module, and how many parents each module has: Kahn's order,
    // so a module is visited after all its parents.
    let mut kids: Vec<Vec<(u32, u32)>> = vec![Vec::new(); modules];
    let mut parents = vec![0u32; modules];
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        if let MasterRef::Module(m) = *d.insts.master.get(i) {
            let p = d.insts.parent.get(i).raw() as usize;
            if p < modules && (m.raw() as usize) < modules {
                kids[p].push((m.raw(), i));
                parents[m.raw() as usize] += 1;
            }
        }
    }
    out[top as usize].push(String::new());
    let mut ready = vec![top];
    while let Some(m) = ready.pop() {
        let mine = out[m as usize].clone();
        for &(child, inst) in &kids[m as usize] {
            let name = d.names.get(d.insts.name.get(inst).raw());
            for p in &mine {
                out[child as usize].push(format!("{p}{name}/"));
            }
            if out[child as usize].len() > MAX_PREFIXES {
                return Err(Error {
                    kind: ErrorKind::InvalidParams,
                    message: format!(
                        "the instance tree reaches a module by more than {MAX_PREFIXES} paths"
                    ),
                });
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
            out.extend_from_slice(d.names.get(d.insts.name.get(inst).raw()).as_bytes());
            out.push(b'/');
            out.extend_from_slice(d.names.get(d.pins.port.get(row).raw()).as_bytes());
        }
    }
}

/// The module whose paths prefix the name of the object.
fn scope(d: &Design, kind: Kind, row: u32) -> Option<u32> {
    Some(match kind {
        Kind::Module => return None,
        Kind::Instance => d.insts.parent.get(row).raw(),
        Kind::Net => d.nets.parent.get(row).raw(),
        Kind::Port => d.ports.module.get(row).raw(),
        Kind::Pin => d.insts.parent.get(d.pins.inst.get(row).raw()).raw(),
    })
}

pub(super) fn build(d: &Design) -> Result<Built, Error> {
    let pre = prefixes(d)?;
    // The keys of the live rows of every kind, a chunk of rows at a time, in parallel.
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
    let parts: Vec<Chunk> = jobs
        .par_iter()
        .map(|&(kind, lo, hi)| {
            let mut arena = Vec::new();
            let mut entries = Vec::new();
            for row in lo..hi {
                if !live(d, kind, row) {
                    continue;
                }
                let val = (u64::try_from(KINDS.iter().position(|k| *k == kind).unwrap_or(0))
                    .unwrap_or(0)
                    << 32)
                    | u64::from(row);
                let paths: &[String] = match scope(d, kind, row) {
                    None => &[String::new()],
                    Some(m) => &pre[m as usize],
                };
                for p in paths {
                    let off = arena.len();
                    arena.push(kind_byte(kind));
                    arena.extend_from_slice(p.as_bytes());
                    name_bytes(d, kind, row, &mut arena);
                    let len = arena.len() - off;
                    entries.push((
                        u32::try_from(off).unwrap_or(u32::MAX),
                        u32::try_from(len).unwrap_or(u32::MAX),
                        val,
                    ));
                }
            }
            (arena, entries)
        })
        .collect();
    let mut entries: Vec<Entry> = Vec::new();
    for (c, (_, es)) in parts.iter().enumerate() {
        for &(off, len, val) in es {
            entries.push(Entry {
                chunk: u32::try_from(c).unwrap_or(u32::MAX),
                off,
                len,
                val,
            });
        }
    }
    let key = |e: &Entry| -> &[u8] {
        let a = &parts[e.chunk as usize].0;
        &a[e.off as usize..(e.off + e.len) as usize]
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "the order is total (the key, then the value), so the result does not depend on the thread count"
    )]
    entries.par_sort_unstable_by(|a, b| key(a).cmp(key(b)).then(a.val.cmp(&b.val)));
    // The FST is built in one serial pass over the sorted keys.
    let mut builder = MapBuilder::memory();
    let mut keys = 0u64;
    let mut i = 0;
    while i < entries.len() {
        let k = key(&entries[i]);
        let mut val = entries[i].val;
        let mut j = i + 1;
        while j < entries.len() && key(&entries[j]) == k {
            if entries[j].val != val {
                val = AMBIGUOUS;
            }
            j += 1;
        }
        builder.insert(k, val).map_err(|e| Error {
            kind: ErrorKind::InvalidParams,
            message: format!("the name index cannot be built: {e}"),
        })?;
        keys += 1;
        i = j;
    }
    let bytes = builder.into_inner().map_err(|e| Error {
        kind: ErrorKind::InvalidParams,
        message: format!("the name index cannot be built: {e}"),
    })?;
    let map = Map::new(bytes).map_err(|e| Error {
        kind: ErrorKind::InvalidParams,
        message: format!("the name index cannot be read: {e}"),
    })?;
    Ok(Built { map, keys })
}
