//! Flatten: one flat set of cells and nets in the top module, with the logical hierarchy
//! recorded in the [`HierRecord`] of the design; and the way back, [`unflatten`], which builds
//! the hierarchical design from the flat one and its record.
//!
//! # Flatten
//!
//! The walk starts at the top module and visits the instances of each module in ID order,
//! depth first. An instance of a module is expanded unless the definition of the module is
//! a block ([`set_block`]); a block instance becomes a cell of the flat view with the module as its
//! master, and the module with its inside stays in the design. Each expanded instance is a
//! scope. A shared module is expanded once per instance, so no uniquify is needed first; a
//! module that [`uniquify`](crate::uniquify()) copied keeps the link to its definition.
//!
//! Nets are joined across every boundary: a pin of the instance and the port of its module
//! with the same name and bit are one net. The flat net of a class is the net of the
//! shallowest scope (then the lowest scope and net number) that is in it, so the name is the
//! one the top module gives, or else the path of instance names joined with `/` and the local
//! name. A class tied to a constant is the constant net of the top module; a class tied to
//! both constants is refused. Every cell of an expanded scope is added to the top module with
//! the same joined name; the expanded instances and the modules nothing else uses are
//! deleted.
//!
//! A design that was flattened can be flattened again: an instance of a definition that is no
//! longer kept is a cell named by its path, and it becomes a scope below the scope its path
//! names.
//!
//! # Write-back
//!
//! [`unflatten`] reads the cells and nets of the flat design as they are now, not as they were
//! when the record was made. A cell or net the record does not know belongs to the scope its
//! name names, a port added to the top module is written, and scopes of one module whose
//! contents differ are written as separate modules (`<module>_<k>`, the first scope keeping
//! the name).
//!
//! # Cost
//!
//! Time and memory are linear in the size of the expanded hierarchy: one union-find element
//! per net of every scope, one pass over the pins, one over the cells. Every pass over a table
//! is a single pass for all modules; the tests count the rows scanned.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::hier_name::{self, Form, HierPath};
use craft_core::id::{DpRegionId, InstId, ModuleId, NetId, PinId, PortId, ScopeId};
use craft_core::names::NameLookup;
use craft_core::work::Probe;

use crate::db::Db;
use crate::design::Design;
use crate::error::{DB0033, DbError};
use crate::hier_walk::{self, Edge, Graph, Leaf, Sink};
use crate::hierarchy::{
    HBuf, HBus, HNet, HPin, HPort, HSink, HierRecord, NONE, TopScopes, TreeBuilder, blocks,
};
use crate::join::Classes;
use crate::tables::{BusKind, MasterRef, PlaceStatus, PortDir};
use crate::txn::Txn;
use crate::uniquify::Index;
use craft_core::scope::ScopeState;

/// What [`flatten`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flattened {
    /// Instances of modules that were expanded.
    pub scopes: u32,
    /// Cells added to the top module.
    pub cells: u32,
    /// Nets added to the top module.
    pub nets: u32,
    /// Instances of kept definitions that were not expanded.
    pub kept: u32,
    /// Modules deleted.
    pub modules: u32,
    /// Nets of the top module that a boundary joined into other nets and that now have no
    /// pin, in net order. See [`merged_note`].
    pub merged: Vec<String>,
}

const NO_BIT: i32 = i32::MIN;

/// The net and direction of the port of a module by name and bit.
type PortMap = HashMap<(u32, i32), (u32, PortDir)>;

/// A sink pin by its parent scope row, local cell name, pin name and bit.
type SinkKey<'a> = (u32, &'a str, &'a str, Option<i32>);

/// A flat net name to the local name of the net that carries it in one scope.
type OldLocal = HashMap<(String, Option<i32>), (String, Option<i32>)>;

/// The rows `0..n` of a table. Every pass over a whole table of the design goes through it,
/// so a test can count the rows a call scans.
pub(crate) fn rows(n: u32, scan: &Probe) -> std::ops::Range<u32> {
    scan.add(u64::from(n));
    0..n
}

/// A row count or index as `u32`; callers have checked that counts fit.
fn idx(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn record_of(d: &Design) -> Option<&HierRecord> {
    d.extensions
        .get(crate::hierarchy::HIER.name)
        .and_then(|e| e.downcast_ref::<HierRecord>())
}

/// The note `DB0033` for the top nets a flatten merged into other nets.
#[must_use]
pub fn merged_note(names: &[String]) -> Diagnostic {
    const SHOWN: usize = 8;
    let mut list = names
        .iter()
        .take(SHOWN)
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > SHOWN {
        let _ = write!(list, " and {} more", names.len() - SHOWN);
    }
    Diagnostic::new(
        DB0033,
        format!(
            "{} top net(s) were joined into other nets across a module boundary and have no pin: {list}",
            names.len()
        ),
    )
}

/// The modules a block with more than one occurrence reaches, with the definition of the block,
/// sorted by module name. Occurrences are counted on the definition graph: the top is one, and
/// a module occurs as often as the instances of it in each module above, times the occurrences
/// of that module. A copy that `uniquify` made is a module of its own, so it is counted on its own.
/// A count stops at 2, which is all the rule needs. A pass over the instances and the modules happens only when a
/// block is marked.
fn guarded_set(d: &Design, rec: &HierRecord, scan: &Probe) -> Vec<(String, String)> {
    if blocks(rec).next().is_none() {
        return Vec::new();
    }
    let n = d.modules.len() as usize;
    // One entry per instance of a module: parent to child.
    let mut children: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut has_parent = vec![false; n];
    for i in rows(d.insts.len(), scan).filter(|&i| *d.insts.alive.get(i)) {
        if let MasterRef::Module(c) = *d.insts.master.get(i) {
            let p = d.insts.parent.get(i).index();
            if p < n && c.index() < n && *d.modules.alive.get(idx(p)) {
                children[p].push(c.raw());
                has_parent[c.index()] = true;
            }
        }
    }
    // The modules the occurrences are counted from: the top, else every module no one uses.
    let roots: Vec<u32> = match d.top {
        Some(t) => vec![t.raw()],
        None => (0..n)
            .filter(|&m| *d.modules.alive.get(idx(m)) && !has_parent[m])
            .map(idx)
            .collect(),
    };
    // The counts of the one walk (`occurrence::occurrence_counts`, on the definition graph),
    // stopped at 2.
    let counts = crate::occurrence::occurrence_counts(&Children {
        children: &children,
        roots,
    });
    let name = |m: usize| d.name(*d.modules.name.get(idx(m))).to_owned();
    // A module is guarded when it is a block and has more than one occurrence. The count is by
    // module: a copy of a block (`uniquify`) is a module of its own with its own occurrences, so
    // a copy with one occurrence stays editable.
    let multiple: Vec<usize> = counts
        .iter()
        .filter(|&(&m, &c)| {
            c > 1
                && *d.modules.alive.get(idx(m as usize))
                && rec.is_block(rec.content_origin(&name(m as usize)))
        })
        .map(|(&m, _)| m as usize)
        .collect();
    if multiple.is_empty() {
        return Vec::new();
    }
    let mut seen: HashMap<usize, String> = HashMap::new();
    for m in multiple {
        let module = name(m);
        let def = rec.definition(&module).to_owned();
        let mut work = vec![m];
        while let Some(x) = work.pop() {
            if seen.contains_key(&x) {
                continue;
            }
            seen.insert(x, def.clone());
            work.extend(children[x].iter().map(|&c| c as usize));
        }
    }
    let mut out: Vec<(String, String)> = seen.into_iter().map(|(m, def)| (name(m), def)).collect();
    out.sort();
    out
}

/// The module instances of a design as `children` lists, from `roots`, for the occurrence counts
/// of [`guarded_set`].
struct Children<'a> {
    children: &'a [Vec<u32>],
    roots: Vec<u32>,
}

impl crate::occurrence::HierSource for Children<'_> {
    type Module = u32;

    fn tops(&self) -> Vec<u32> {
        self.roots.clone()
    }

    fn instances(&self, m: u32) -> Vec<(&str, Option<u32>)> {
        self.children
            .get(m as usize)
            .map_or_else(Vec::new, |c| c.iter().map(|&k| ("", Some(k))).collect())
    }
}

/// `rec` with the guarded set of the design `d` computed again, or `None` when it is the same.
pub(crate) fn guard_update(d: &Design, rec: &HierRecord) -> Option<HierRecord> {
    guard_update_counted(d, rec, &Probe::off())
}

/// As [`guard_update`], counting the rows of the tables it scans into `scan`.
pub(crate) fn guard_update_counted(
    d: &Design,
    rec: &HierRecord,
    scan: &Probe,
) -> Option<HierRecord> {
    let g = guarded_set(d, rec, scan);
    let same = rec.guarded().len() == g.len()
        && rec
            .guarded()
            .iter()
            .zip(&g)
            .all(|(a, b)| a.0 == b.0 && a.1 == b.1);
    (!same).then(|| rec.with_guarded(&g))
}

/// `rec` with the guarded modules of the design `d` set.
pub(crate) fn refresh_guard(d: &Design, rec: HierRecord) -> HierRecord {
    guard_update(d, &rec).unwrap_or(rec)
}

/// Makes the definition `module` is a copy of a block, and computes the modules a block with
/// more than one occurrence guards.
///
/// The name is not checked here: in the RTL flow the design has no module yet, and the
/// definition is named by its RTL name. The command checks the name against the IRs.
///
/// # Errors
/// [`DbError`] when the record does not set.
pub fn set_block(txn: &mut Txn, module: &str) -> Result<(), DbError> {
    let d = txn.design();
    let old = record_of(d).cloned().unwrap_or_default();
    let def = old.definition(module).to_owned();
    let new = refresh_guard(d, old.with_block(&def));
    if new != old {
        txn.set_extension(Arc::new(new))?;
    }
    Ok(())
}

/// Removes every block marker and computes the guarded set again. For a trial that expands
/// the whole hierarchy; `design.block` has no remove.
///
/// # Errors
/// [`DbError`] when the record does not set.
pub fn clear_blocks(txn: &mut Txn) -> Result<(), DbError> {
    let d = txn.design();
    let Some(old) = record_of(d) else {
        return Ok(());
    };
    if blocks(old).next().is_none() {
        return Ok(());
    }
    let new = refresh_guard(d, old.without_blocks());
    txn.set_extension(Arc::new(new))?;
    Ok(())
}

/// One expanded instance.
struct Scope {
    module: ModuleId,
    parent: u32,
    inst: Option<InstId>,
    /// The path of the instance, the root for the top.
    path: HierPath,
    depth: u32,
    net_base: u32,
    before_cells: u32,
    seq: u32,
    /// For a scope below the top that an earlier flatten left as a cell: the scope that cell lay
    /// in (a number of the scope table); the root for the first flatten.
    old_parent: u32,
    /// The name of the instance in its parent: the local name of the cell.
    rec_name: String,
    /// The scope of the module of the parent in which the instance lies (the root for an instance
    /// at the level of its module).
    inner: ScopeId,
}

fn code_of(dir: PortDir) -> u8 {
    match dir {
        PortDir::Input => 0,
        PortDir::Output => 1,
        PortDir::Inout => 2,
    }
}

fn dir_of(code: u8) -> PortDir {
    match code {
        0 => PortDir::Input,
        1 => PortDir::Output,
        _ => PortDir::Inout,
    }
}

fn bus_kind(code: u8) -> BusKind {
    if code == 0 {
        BusKind::Port
    } else {
        BusKind::Net
    }
}

/// The scope `scope` when it is kept, else the nearest kept scope above it (0, the top, when
/// there is none): the scope whose module has the objects of a dissolved scope.
fn nearest_kept(d: &Design, scope: u32) -> u32 {
    let mut row = scope;
    while row != 0 && d.scopes.state_of(ScopeId::new(row)) != ScopeState::Kept {
        row = d
            .scopes
            .parent_of(ScopeId::new(row))
            .map_or(0, ScopeId::raw);
    }
    row
}

/// True when the pieces, joined, are `full`. No text is built.
fn parts_eq(parts: &[&str], full: &str) -> bool {
    let mut rest = full;
    for part in parts {
        match rest.strip_prefix(part) {
            Some(r) => rest = r,
            None => return false,
        }
    }
    rest.is_empty()
}

/// The object `local` of the scope with the flat text `scope` for a message: "cell `x` in
/// `a/b`", or "of the top module".
fn object_at(kind: &str, scope: &str, local: &str) -> String {
    if scope.is_empty() {
        format!("{kind} `{local}` of the top module")
    } else {
        format!("{kind} `{local}` in `{scope}`")
    }
}

/// [`DbError::NameCollision`] when the flat name of the object `local` of the scope with the flat
/// text `scope` reads as a path into a scope that does not hold it: a prefix of the flat name
/// that ends before a `/` of `local` is one of `paths`, the flat texts of the scopes of the flat
/// design. Only a name with a `/` builds any text.
fn reads_into(
    paths: &HashSet<String>,
    kind: &str,
    scope: &str,
    local: &str,
) -> Result<(), DbError> {
    let Some(into) = hier_name::scopes(local)
        .map(|(prefix, _)| hier_name::object(scope, prefix))
        .find(|q| paths.contains(q))
    else {
        return Ok(());
    };
    let what = if kind == "instance" {
        "path"
    } else {
        "flat name"
    };
    Err(DbError::NameCollision(format!(
        "{} has the {what} `{}`, which reads as a path into the scope `{into}`",
        object_at(kind, scope, local),
        hier_name::object(scope, local),
    )))
}

/// A 64-bit FNV-1a hash of the flat name of `local` in the scope with the flat text `scope` and
/// the bit, the same for any split of the text. It only decides whether the names are compared.
fn name_hash(scope: &str, local: &str, bit: Option<i32>) -> u64 {
    const BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut h = BASIS;
    let bytes = hier_name::object_parts(scope, local)
        .into_iter()
        .flat_map(str::bytes)
        .chain(match bit {
            Some(b) => [1].into_iter().chain(b.to_le_bytes()),
            None => [0].into_iter().chain([0; 4]),
        });
    for byte in bytes {
        h = (h ^ u64::from(byte)).wrapping_mul(PRIME);
    }
    h
}

fn too_big(what: &'static str) -> DbError {
    DbError::HierTooBig(what)
}

fn encode_err(e: impl std::fmt::Display) -> DbError {
    DbError::HierEncode(e.to_string())
}

/// Flattens the design of `txn`. See the module documentation.
///
/// Nothing changes when there is no instance to expand.
///
/// # Errors
/// [`DbError::NoTop`] without a top module. [`DbError::HierCycle`] when a module contains
/// itself. [`DbError::NameCollision`] when two instances, cells or nets would get one flat
/// name, or a flat name reads as a path into a scope that does not hold the object (a name
/// may hold a `/`). [`DbError::ConstantConflict`] when a
/// boundary joins a net tied to 0 with one tied to 1. [`DbError::NetRouted`] when a net of a
/// module that goes has routing. [`DbError::HierTooBig`] and [`DbError::HierInvariant`] for a
/// design beyond the row numbers or a broken record. Every check runs before the first change.
///
/// It makes `txn` a bulk transaction ([`Txn::bulk`](crate::Txn::bulk)), whether or not it
/// finds work.
pub fn flatten(txn: &mut Txn) -> Result<Flattened, DbError> {
    flatten_counted(txn, &Probe::off())
}

/// As [`flatten`], counting the rows of the tables it scans into `scan`.
///
/// # Errors
/// As [`flatten`].
pub fn flatten_counted(txn: &mut Txn, scan: &Probe) -> Result<Flattened, DbError> {
    flatten_with(txn, scan, &hier_walk::serial)
}

/// As [`flatten_counted`], with the walks to the sinks behind the pins of the kept scopes run by
/// `walk`: the one walk of each pin is independent of the others, so a caller that has threads
/// (`craft_kernel::map_range`) gives a runner that uses them; this layer has none of its own. The
/// result does not depend on the runner as long as it returns the results in index order.
///
/// # Errors
/// As [`flatten`].
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per table, kept in order"
)]
pub fn flatten_with(
    txn: &mut Txn,
    scan: &Probe,
    walk: hier_walk::MapRange<'_>,
) -> Result<Flattened, DbError> {
    txn.bulk();
    let d = txn.design().clone();
    let top = d.top.ok_or(DbError::NoTop)?;
    let old = record_of(&d).cloned().unwrap_or_default();
    let reflat = old.rooted();
    let old_scopes = TopScopes::of(&d);
    let ix = Index::counted(&d, scan);
    let none: Vec<InstId> = Vec::new();
    let insts_of = |m: ModuleId| ix.insts.get(&m).unwrap_or(&none);
    let mod_name = |m: ModuleId| d.name(*d.modules.name.get(m.raw())).to_owned();

    // Which module instances are expanded.
    let mut kept_cache: HashMap<ModuleId, bool> = HashMap::new();
    let mut is_kept = |m: ModuleId| {
        *kept_cache
            .entry(m)
            .or_insert_with(|| old.is_block(&mod_name(m)))
    };
    let expands =
        |is_kept: &mut dyn FnMut(ModuleId) -> bool, i: InstId| match *d.insts.master.get(i.raw()) {
            MasterRef::Module(c) if !is_kept(c) => Some(c),
            _ => None,
        };
    if !insts_of(top)
        .iter()
        .any(|&i| expands(&mut is_kept, i).is_some())
    {
        return Ok(Flattened::default());
    }

    // For a design that was flattened already, the place of each instance to expand in the
    // recorded tree: the row of its parent, its local name and the cells before it.
    let mut again: HashMap<InstId, (u32, String, u32, u32)> = HashMap::new();
    let mut shift: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut old_seq: HashMap<u32, u32> = HashMap::new();
    if reflat {
        let mut seen: HashMap<u32, u32> = HashMap::new();
        let mut news: HashMap<u32, Vec<(u32, InstId)>> = HashMap::new();
        for &i in insts_of(top) {
            let local = d.inst_local(i);
            let s = d.insts.scope.get(i.raw()).raw();
            let at = seen.entry(s).or_insert(0);
            if expands(&mut is_kept, i).is_some() {
                let gone = shift.entry(s).or_default();
                let before = *at - idx(gone.len());
                gone.push(*at);
                news.entry(s).or_default().push((*at, i));
                again.insert(i, (s, local.to_owned(), before, 0));
            }
            *at += 1;
        }
        // The new instances take the place of the cells they were among the instances of the
        // parent: an instance that came before the cell (`before_cells` up to its place)
        // stays before it, one that came after stays after.
        for (parent, list) in &news {
            let mut items: Vec<(u32, u8, usize, u32)> = Vec::new();
            for k in 1..old_scopes.len() {
                let v = old_scopes.view(k);
                if v.parent.raw() == *parent {
                    items.push((v.before_cells, 0, v.seq as usize, v.id.raw()));
                }
            }
            for &(p, i) in list {
                items.push((p, 1, i.raw() as usize, i.raw()));
            }
            items.sort_unstable();
            for (rank, &(_, kind, _, who)) in items.iter().enumerate() {
                if kind == 0 {
                    old_seq.insert(who, idx(rank));
                } else if let Some(e) = again.get_mut(&InstId::new(who)) {
                    e.3 = idx(rank);
                }
            }
        }
    }

    // The scopes, depth first.
    let mut net_pos = vec![NONE; d.nets.len() as usize];
    let mut scopes: Vec<Scope> = Vec::new();
    let mut stack: Vec<(ModuleId, u32, Option<InstId>, u32, u32)> = vec![(top, NONE, None, 0, 0)];
    let mut next_base = 0_u32;
    let no_nets: Vec<NetId> = Vec::new();
    while let Some((m, parent, inst, before, seq)) = stack.pop() {
        let at = idx(scopes.len());
        let (path, depth, old_parent, rec_name, before, seq, inner) = match inst {
            None => (HierPath::root(), 0, 0, String::new(), 0, 0, ScopeId::ROOT),
            Some(i) => {
                let p = &scopes[parent as usize];
                let name = d.inst_local(i);
                if let Some((row, local, b, sq)) = again.get(&i) {
                    // The cell lay in the scope `row`: its instance is a scope below it.
                    let above = old_scopes
                        .position(ScopeId::new(*row))
                        .map_or("", |k| old_scopes.view(k).path);
                    let path = kept_path(&mod_name(m), above, local)?;
                    (
                        path,
                        p.depth + 1,
                        *row,
                        local.clone(),
                        *b,
                        *sq,
                        ScopeId::ROOT,
                    )
                } else {
                    // A name with a `/` (an escaped identifier) is a path of several levels
                    // below the parent; `instance_collisions` checks that it meets no other.
                    let rel = instance_path(&mod_name(m), name)?;
                    // An instance in a scope of its module is below the copy of that scope.
                    let inner = *d.insts.scope.get(i.raw());
                    let mut chain = Vec::new();
                    let mut at_scope = inner;
                    while !at_scope.is_root() {
                        chain.push(at_scope);
                        at_scope = d.scopes.parent_of(at_scope).unwrap_or(ScopeId::ROOT);
                    }
                    let mut path = p.path.clone();
                    for &sid in chain.iter().rev() {
                        let seg_name = d.scopes.name_of(sid).map_or("", |n| d.name(n));
                        path = path.concat(&instance_path(&mod_name(m), seg_name)?);
                    }
                    (
                        path.concat(&rel),
                        p.depth + 1,
                        0,
                        name.to_owned(),
                        before,
                        seq,
                        inner,
                    )
                }
            }
        };
        let mut up = parent;
        while up != NONE {
            if scopes[up as usize].module == m {
                return Err(DbError::HierCycle {
                    inst: path.as_flat().to_owned(),
                    module: mod_name(m),
                });
            }
            up = scopes[up as usize].parent;
        }
        let nets = ix.nets.get(&m).unwrap_or(&no_nets);
        for (k, n) in nets.iter().enumerate() {
            net_pos[n.index()] = u32::try_from(k).map_err(|_| too_big("nets"))?;
        }
        scopes.push(Scope {
            module: m,
            parent,
            inst,
            path,
            depth,
            net_base: next_base,
            before_cells: before,
            seq,
            old_parent,
            rec_name,
            inner,
        });
        next_base = u32::try_from(nets.len())
            .ok()
            .and_then(|n| next_base.checked_add(n))
            .ok_or_else(|| too_big("nets"))?;
        let mut cells = 0_u32;
        let mut kids = Vec::new();
        for &i in insts_of(m) {
            match expands(&mut is_kept, i) {
                Some(c) => kids.push((c, at, Some(i), cells, idx(kids.len()))),
                None => cells += 1,
            }
        }
        stack.extend(kids.into_iter().rev());
    }
    let total = next_base;
    let emit_from = usize::from(reflat);
    let emit_base = scopes.get(emit_from).map_or(0, |s| s.net_base);
    // The scope that holds net `g` of the numbering of all scopes.
    let scope_of = |g: u32| scopes.partition_point(|sc| sc.net_base <= g) - 1;
    let g_name = |g: u32| {
        let sc = &scopes[scope_of(g)];
        let n = ix.nets[&sc.module][(g - sc.net_base) as usize];
        sc.path.object(&d.net_name(n))
    };

    // Net classes.
    let classes = Classes::unbounded(total as usize);
    let mut port_maps: HashMap<ModuleId, PortMap> = HashMap::new();
    let mut edges: Vec<Edge> = Vec::new();
    let no_ports: Vec<PortId> = Vec::new();
    let no_buses: Vec<craft_core::id::BusId> = Vec::new();
    for (c_pos, c) in scopes.iter().enumerate().skip(1) {
        let Some(inst) = c.inst else { continue };
        let pm = port_maps.entry(c.module).or_insert_with(|| {
            let mut m = HashMap::new();
            for &p in ix.ports.get(&c.module).unwrap_or(&no_ports) {
                if let Some(n) = d.ports.net_of(p) {
                    m.entry((
                        d.ports.name.get(p.raw()).raw(),
                        d.ports.bit_of(p).unwrap_or(NO_BIT),
                    ))
                    .or_insert((n.raw(), *d.ports.dir.get(p.raw())));
                }
            }
            m
        });
        let p = &scopes[c.parent as usize];
        for pin in d.pins_of(inst) {
            let Some(outer) = *d.pins.net.get(pin.raw()) else {
                continue;
            };
            let key = (
                d.pins.port.get(pin.raw()).raw(),
                d.pins.bit_of(pin).unwrap_or(NO_BIT),
            );
            if let Some(&(inner, dir)) = pm.get(&key) {
                let (outer, inner) = (
                    p.net_base + net_pos[outer.index()],
                    c.net_base + net_pos[inner as usize],
                );
                classes.union(outer, inner);
                edges.push(Edge {
                    outer,
                    inner,
                    input: dir != PortDir::Output,
                    output: dir != PortDir::Input,
                    scope: idx(c_pos),
                    pin: pin.raw(),
                });
            }
        }
    }
    // The class of each net and the net that names it: the shallowest scope, then the lowest net
    // (`join`, the one rule of every reader of a joined hierarchy).
    let depth_of = |g: u32| Some(scopes[scope_of(g)].depth);
    let joined = classes.finish_unbounded(Some(&depth_of));
    let name_of = joined.name;
    let roots = joined.root;
    // The constant of each class.
    let mut class_const: Vec<Option<bool>> = vec![None; total as usize];
    let mut const_first = vec![NONE; total as usize];
    for sc in &scopes {
        for (k, &n) in ix
            .nets
            .get(&sc.module)
            .unwrap_or(&no_nets)
            .iter()
            .enumerate()
        {
            let g = sc.net_base + idx(k);
            let root = roots[g as usize] as usize;
            if let Some(v) = d.nets.constant_of(n) {
                match class_const[root] {
                    None => {
                        class_const[root] = Some(v);
                        const_first[root] = g;
                    }
                    Some(w) if w != v => {
                        let (a, b) = (g_name(const_first[root]), g_name(g));
                        let (zero, one) = if w { (b, a) } else { (a, b) };
                        return Err(DbError::ConstantConflict { zero, one });
                    }
                    Some(_) => {}
                }
            }
        }
    }

    // The plan: the new nets and the cells, with the checks.
    let top_nets = ix.nets.get(&top).unwrap_or(&no_nets);
    let mut paths: HashSet<String> = scopes
        .iter()
        .skip(1)
        .map(|s| s.path.as_flat().to_owned())
        .collect();
    paths.extend(old_scopes.iter().skip(1).map(|v| v.path.to_owned()));
    // The flat text of the scope `inner` (a scope of the module of scope `s`, or the root) of the
    // scopes below: the path of the instance and the path inside its module.
    let inner_path = |inner: ScopeId| -> &str { d.scopes.path_of(inner).map_or("", |p| d.name(p)) };
    for sc in &scopes {
        for &inner in ix.scopes.get(&sc.module).map_or(&[][..], Vec::as_slice) {
            paths.insert(hier_name::object(sc.path.as_flat(), inner_path(inner)));
        }
    }
    let scope_text = |s: usize, inner: ScopeId| -> std::borrow::Cow<'_, str> {
        if inner.is_root() {
            std::borrow::Cow::Borrowed(scopes[s].path.as_flat())
        } else {
            std::borrow::Cow::Owned(hier_name::object(
                scopes[s].path.as_flat(),
                inner_path(inner),
            ))
        }
    };
    instance_collisions(&scopes, &again, &paths, &scope_text)?;
    // The names the flat design will have, by hash: a copy of each name would make the plan as
    // large as the flat design (a hash that is seen twice is checked against the names).
    let mut seen_nets: HashSet<u64> = top_nets
        .iter()
        .map(|&n| {
            name_hash(
                &scope_text(0, *d.nets.scope.get(n.raw())),
                d.net_local(n),
                d.nets.bit_of(n),
            )
        })
        .collect();
    let mut seen_cells: HashSet<u64> = HashSet::new();
    for &i in insts_of(top) {
        let name = d.inst_local(i);
        if expands(&mut is_kept, i).is_none() {
            seen_cells.insert(name_hash(
                &scope_text(0, *d.insts.scope.get(i.raw())),
                name,
                None,
            ));
            reads_into(
                &paths,
                "cell",
                &scope_text(0, *d.insts.scope.get(i.raw())),
                name,
            )?;
        }
    }
    for &n in top_nets {
        reads_into(
            &paths,
            "net",
            &scope_text(0, *d.nets.scope.get(n.raw())),
            d.net_local(n),
        )?;
    }
    // The flat net of each class, by root. New nets are listed in ascending order of the
    // first member of the class.
    let mut flat_of: Vec<Option<NetId>> = vec![None; total as usize];
    let mut planned = vec![false; total as usize];
    // The class, the scope and the net whose name the flat net takes.
    let mut new_nets: Vec<(u32, u32, NetId)> = Vec::new();
    let mut const_roots: Vec<(u32, bool)> = Vec::new();
    for sc in &scopes {
        for k in 0..ix.nets.get(&sc.module).map_or(0, Vec::len) {
            let root = roots[(sc.net_base + idx(k)) as usize];
            if std::mem::replace(&mut planned[root as usize], true) {
                continue;
            }
            if let Some(v) = class_const[root as usize] {
                const_roots.push((root, v));
                continue;
            }
            let g0 = name_of[root as usize];
            let best_scope = scope_of(g0);
            let sc0 = &scopes[best_scope];
            let n0 = ix.nets[&sc0.module][(g0 - sc0.net_base) as usize];
            if best_scope == 0 {
                flat_of[root as usize] = Some(n0);
                continue;
            }
            let local = d.net_local(n0);
            let bit = d.nets.bit_of(n0);
            let text = scope_text(best_scope, *d.nets.scope.get(n0.raw()));
            if !seen_nets.insert(name_hash(&text, local, bit)) {
                let full = hier_name::object(&text, local);
                let same = |sc_text: &str, l: &str, b: Option<i32>| {
                    b == bit && parts_eq(&hier_name::object_parts(sc_text, l), &full)
                };
                let other =
                    top_nets
                        .iter()
                        .map(|&n| (scope_text(0, *d.nets.scope.get(n.raw())), n))
                        .chain(new_nets.iter().map(|&(_, s, n)| {
                            (scope_text(s as usize, *d.nets.scope.get(n.raw())), n)
                        }))
                        .find(|(t, n)| same(t, d.net_local(*n), d.nets.bit_of(*n)));
                if let Some((t, n)) = other {
                    return Err(DbError::NameCollision(format!(
                        "{} and {} both get the flat name `{full}`",
                        object_at("net", &t, d.net_local(n)),
                        object_at("net", &text, local),
                    )));
                }
            }
            reads_into(&paths, "net", &text, local)?;
            new_nets.push((root, idx(best_scope), n0));
        }
    }
    let mut cell_plan: Vec<(usize, InstId)> = Vec::new();
    for (s, sc) in scopes.iter().enumerate().skip(1) {
        for &i in insts_of(sc.module) {
            if expands(&mut is_kept, i).is_some() {
                continue;
            }
            let local = d.inst_local(i);
            let text = scope_text(s, *d.insts.scope.get(i.raw()));
            if !seen_cells.insert(name_hash(&text, local, None)) {
                let full = hier_name::object(&text, local);
                let same =
                    |sc_text: &str, l: &str| parts_eq(&hier_name::object_parts(sc_text, l), &full);
                let top_cells: Vec<InstId> = insts_of(top)
                    .iter()
                    .copied()
                    .filter(|&j| expands(&mut is_kept, j).is_none())
                    .collect();
                let other = top_cells
                    .iter()
                    .map(|&j| (scope_text(0, *d.insts.scope.get(j.raw())), j))
                    .chain(
                        cell_plan
                            .iter()
                            .map(|&(t, j)| (scope_text(t, *d.insts.scope.get(j.raw())), j)),
                    )
                    .find(|(t, j)| same(t, d.inst_local(*j)));
                if let Some((t, j)) = other {
                    return Err(DbError::NameCollision(format!(
                        "{} and {} both get the flat name `{full}`",
                        object_at("cell", &t, d.inst_local(j)),
                        object_at("cell", &text, local),
                    )));
                }
            }
            reads_into(&paths, "cell", &text, local)?;
            cell_plan.push((s, i));
        }
    }

    // The pins of the cells a later flatten expands are on flat nets. The parent scope names
    // each by the net of its own that carries the flat net, or, for a net added since, by the
    // local part of its name when the name is in that scope. Any other net the scope cannot
    // name.
    let mut pin_locals: HashMap<InstId, Vec<Option<LKey>>> = HashMap::new();
    if reflat {
        let mut old_local: HashMap<u32, OldLocal> = HashMap::new();
        for sc in scopes.iter().skip(1).filter(|sc| sc.parent == 0) {
            let Some(inst) = sc.inst else { continue };
            // The cell lay in the scope `old_parent`; a dissolved scope has no border and no
            // nets of its own, so its pins are named by the nearest kept scope above it.
            let row = nearest_kept(&d, sc.old_parent);
            let carried = old_local.entry(row).or_insert_with(|| {
                let (r0, slice) = rows_of(old.nets(), |r| r.inst, row);
                let mut m = HashMap::new();
                for (k, r) in slice.iter().enumerate() {
                    m.entry(old.flat_key(&d, r0 + k))
                        .or_insert((old.str(r.name).to_owned(), r.bit));
                }
                m
            });
            let mut keys = Vec::new();
            for pin in d.pins_of(inst) {
                let key = match *d.pins.net.get(pin.raw()) {
                    None => None,
                    Some(n) => {
                        let flat = (d.net_name(n).into_owned(), d.nets.bit_of(n));
                        if let Some(l) = carried.get(&flat) {
                            Some(l.clone())
                        } else if nearest_kept(&d, d.nets.scope.get(n.raw()).raw()) == row {
                            // A net of the scope itself added since, or a net of a dissolved
                            // scope below it: the module of the kept scope names it by its
                            // flat name inside the scope (path of the dissolved scope and local
                            // name).
                            let above = if row == 0 {
                                ""
                            } else {
                                d.scopes
                                    .path_of(ScopeId::new(row))
                                    .map_or("", |p| d.name(p))
                            };
                            let local = hier_name::local_in(above, &flat.0).unwrap_or(&flat.0);
                            Some((local.to_owned(), flat.1))
                        } else {
                            return Err(DbError::ScopeNetUnnamed {
                                cell: d.inst_name(inst).into_owned(),
                                net: flat.0,
                                scope: old_scopes
                                    .position(ScopeId::new(row))
                                    .map_or("", |k| old_scopes.view(k).path)
                                    .to_owned(),
                            });
                        }
                    }
                };
                keys.push(key);
            }
            pin_locals.insert(inst, keys);
        }
    }

    // The modules to delete: those the expansion reaches, except the ones a module that
    // stays still uses.
    let expanded: HashSet<ModuleId> = scopes.iter().skip(1).map(|s| s.module).collect();
    let mut retained: HashSet<ModuleId> = HashSet::new();
    let mut work: Vec<ModuleId> = Vec::new();
    for m in rows(d.modules.len(), scan).map(ModuleId::new) {
        if !d.modules.is_alive(m) || m == top || expanded.contains(&m) {
            continue;
        }
        work.push(m);
    }
    while let Some(m) = work.pop() {
        for &i in insts_of(m) {
            if let MasterRef::Module(c) = *d.insts.master.get(i.raw())
                && expanded.contains(&c)
                && retained.insert(c)
            {
                work.push(c);
            }
        }
    }
    let mut doomed: Vec<ModuleId> = expanded.difference(&retained).copied().collect();
    doomed.sort_unstable();
    // `Txn::delete_modules` refuses routing on a net of a deleted module; it is found here,
    // before the first change.
    if !doomed.is_empty() {
        crate::txn::check_unrouted(&d, |n| {
            doomed.binary_search(d.nets.parent.get(n.raw())).is_ok()
        })?;
    }

    // Changes.
    let mut out = Flattened {
        scopes: u32::try_from(scopes.len() - 1).map_err(|_| too_big("instances"))?,
        modules: u32::try_from(doomed.len()).map_err(|_| too_big("modules"))?,
        ..Flattened::default()
    };
    // The scope of every instance, below the top: one row of the scope table of the top module
    // each, and below each a copy of the scopes inside its module (the insides of a block that
    // the map kept, dissolved).
    let mut scope_ids: Vec<ScopeId> = vec![ScopeId::ROOT; scopes.len()];
    // The copy of an inside scope of the module of scope `s`: (s, scope of the module) to the row.
    let mut inside: HashMap<(usize, u32), ScopeId> = HashMap::new();
    for (s, sc) in scopes.iter().enumerate().skip(1) {
        let above = if sc.parent == 0 {
            // An instance of the top lies in the scope of the top it was made in: the scope a
            // cell that an earlier flatten left lay in, else its own scope column.
            if sc.old_parent != 0 {
                ScopeId::new(sc.old_parent)
            } else {
                sc.inner
            }
        } else if sc.inner.is_root() {
            scope_ids[sc.parent as usize]
        } else {
            inside[&(sc.parent as usize, sc.inner.raw())]
        };
        let mname = mod_name(sc.module);
        let def = old.definition(&mname).to_owned();
        scope_ids[s] = txn.add_scope(
            above,
            top,
            &sc.rec_name,
            &crate::tables::ScopeInfo {
                module: &mname,
                def: &def,
                state: ScopeState::Kept,
                before_cells: sc.before_cells,
                seq: sc.seq,
            },
        )?;
        for &inner in ix.scopes.get(&sc.module).map_or(&[][..], Vec::as_slice) {
            let parent = d.scopes.parent_of(inner).unwrap_or(ScopeId::ROOT);
            let parent = if parent.is_root() {
                scope_ids[s]
            } else {
                inside[&(s, parent.raw())]
            };
            let module = d.scopes.module_of(inner).map_or("", |n| d.name(n));
            let def = d.scopes.def_of(inner).map_or("", |n| d.name(n));
            let name = d.scopes.name_of(inner).map_or("", |n| d.name(n));
            inside.insert(
                (s, inner.raw()),
                txn.add_scope(
                    parent,
                    top,
                    name,
                    &crate::tables::ScopeInfo {
                        module,
                        def,
                        state: d.scopes.state_of(inner),
                        before_cells: d.scopes.before_cells_of(inner),
                        seq: d.scopes.seq_of(inner),
                    },
                )?,
            );
        }
    }
    // The scope in the top module of an object that lies in `inner` of the module of scope `s`.
    let target = |s: usize, inner: ScopeId| {
        if inner.is_root() {
            scope_ids[s]
        } else {
            inside[&(s, inner.raw())]
        }
    };
    for &(root, v) in &const_roots {
        flat_of[root as usize] = Some(txn.add_const_net(top, v)?);
    }
    for &(root, scope, n0) in &new_nets {
        let at = target(scope as usize, *d.nets.scope.get(n0.raw()));
        flat_of[root as usize] =
            Some(txn.add_net_bit(at, d.net_local(n0), d.nets.bit_of(n0), top)?);
        out.nets += 1;
    }
    let unresolved = || DbError::HierInvariant("a net class has no flat net".to_owned());
    // The arithmetic regions of the cells: each scope gets a region of its own with the record and
    // the boundary nets on the flat nets of the scope, as `uniquify` does for a copy.
    let mut copies: HashMap<usize, crate::uniquify::RegionCopies> = HashMap::new();
    let mut superseded: Vec<DpRegionId> = Vec::new();
    for &(s, i) in &cell_plan {
        let sc = &scopes[s];
        let local = d.inst_local(i);
        let master = *d.insts.master.get(i.raw());
        if matches!(master, MasterRef::Module(_)) {
            out.kept += 1;
        }
        let cell = txn.add_inst(target(s, *d.insts.scope.get(i.raw())), local, top, master)?;
        out.cells += 1;
        let status = *d.insts.status.get(i.raw());
        if status != PlaceStatus::Unplaced {
            let at = Point {
                x: *d.insts.x.get(i.raw()),
                y: *d.insts.y.get(i.raw()),
            };
            txn.place(cell, at, *d.insts.orient.get(i.raw()), status)?;
        }
        if let Some(r) = d.insts.dp_region_of(i) {
            let target = if d.dp_regions.record(r).is_some() {
                let mut to: HashMap<NetId, NetId> = HashMap::new();
                // The boundary nets of the region and of its parents, which the copy makes too.
                let mut chain = vec![r];
                let mut up = r;
                while let Some(p) = d
                    .dp_regions
                    .record(up)
                    .and_then(|rec| rec.parent)
                    .filter(|p| p.raw() < d.dp_regions.len() && d.dp_regions.is_alive(*p))
                {
                    if chain.contains(&p) {
                        break;
                    }
                    chain.push(p);
                    up = p;
                }
                for n in chain
                    .iter()
                    .flat_map(|&q| d.dp_regions.ports(q).iter().filter_map(|p| p.1))
                {
                    // A net of another module has no place in this scope: the copy of the region
                    // says so (`DB0030`).
                    if *d.nets.parent.get(n.raw()) != sc.module {
                        continue;
                    }
                    let root = roots[(sc.net_base + net_pos[n.index()]) as usize];
                    if let Some(f) = flat_of[root as usize] {
                        to.insert(n, f);
                    }
                }
                let made = copies.entry(s).or_default();
                if !made.contains_key(&r) {
                    superseded.push(r);
                }
                crate::uniquify::copy_region(txn, &d, &|n| to.get(&n).copied(), made, r).map_err(
                    |e| match e {
                        DbError::HierInvariant(m) => DbError::HierInvariant(format!(
                            "{m}; the cell `{}` of module {} lies in scope `{}` of module {}",
                            d.inst_name(i),
                            d.name(*d.modules.name.get(d.insts.parent.get(i.raw()).raw())),
                            scope_text(s, ScopeId::ROOT),
                            mod_name(sc.module),
                        )),
                        e => e,
                    },
                )?
            } else {
                r
            };
            txn.set_inst_dp_region(cell, Some(target))?;
        }
        txn.set_inst_origin(cell, d.insts.origin_of(i))?;
        txn.set_inst_keep(cell, d.insts.keep_of(i))?;
        if let Some(g) = d.insts.group_of(i) {
            txn.set_inst_group(cell, Some(g))?;
        }
        for pin in d.pins_of(i) {
            let np = txn.add_pin_bit(
                cell,
                d.name(*d.pins.port.get(pin.raw())),
                d.pins.bit_of(pin),
            )?;
            if let Some(n) = *d.pins.net.get(pin.raw()) {
                let root = roots[(sc.net_base + net_pos[n.index()]) as usize];
                txn.connect(np, Some(flat_of[root as usize].ok_or_else(unresolved)?))?;
            }
        }
    }
    // The regions the scopes copied no longer name nets: the copies carry the boundary now.
    superseded.sort_unstable();
    superseded.dedup();
    for r in superseded {
        txn.set_dp_ports(r, Vec::new())?;
    }
    // The cells that stay in the top module may be on a net that has a new flat net.
    let mut to_delete = Vec::new();
    for &i in insts_of(top) {
        if expands(&mut is_kept, i).is_some() {
            to_delete.push(i);
            continue;
        }
        if matches!(*d.insts.master.get(i.raw()), MasterRef::Module(_)) {
            out.kept += 1;
        }
        for pin in d.pins_of(i) {
            if let Some(n) = *d.pins.net.get(pin.raw()) {
                let root = roots[net_pos[n.index()] as usize];
                let to = flat_of[root as usize].ok_or_else(unresolved)?;
                if to != n {
                    txn.connect(pin, Some(to))?;
                }
            }
        }
    }
    for &p in ix.ports.get(&top).unwrap_or(&no_ports) {
        if let Some(n) = d.ports.net_of(p) {
            let root = roots[net_pos[n.index()] as usize];
            let to = flat_of[root as usize].ok_or_else(unresolved)?;
            if to != n {
                txn.connect_port(p, Some(to))?;
            }
        }
    }
    for &n in top_nets {
        let root = roots[net_pos[n.index()] as usize];
        if flat_of[root as usize] != Some(n) {
            out.merged.push(d.net_name(n).into_owned());
        }
    }

    // What is behind each pin of the scopes, from the hierarchy as it is before the joins.
    let graph = {
        let mut leaves: Vec<(u32, Leaf)> = Vec::new();
        let mut add = |s: usize, i: InstId| {
            let sc = &scopes[s];
            for pin in d.pins_of(i) {
                if let Some(n) = *d.pins.net.get(pin.raw()) {
                    leaves.push((
                        sc.net_base + net_pos[n.index()],
                        Leaf {
                            scope: idx(s),
                            inst: i.raw(),
                            pin: pin.raw(),
                        },
                    ));
                }
            }
        };
        for &i in insts_of(top) {
            if expands(&mut is_kept, i).is_none() {
                add(0, i);
            }
        }
        for &(s, i) in &cell_plan {
            add(s, i);
        }
        let mut top_ports: Vec<(u32, u32)> = Vec::new();
        for &p in ix.ports.get(&top).unwrap_or(&no_ports) {
            if *d.ports.dir.get(p.raw()) != PortDir::Input
                && let Some(n) = d.ports.net_of(p)
            {
                top_ports.push((scopes[0].net_base + net_pos[n.index()], p.raw()));
            }
        }
        Graph::new(total as usize, &leaves, &edges, &top_ports)
    };
    let sink_rows = |b: &mut TreeBuilder, pin_row: u32, sinks: Vec<Sink>| {
        for k in sinks {
            let h = match k {
                Sink::Leaf(l) => {
                    let name = d.inst_local(InstId::new(l.inst));
                    // A cell of the top module that an earlier flatten made lies in a scope of
                    // its own: the record names every cell by its scope and its local name.
                    let inner = *d.insts.scope.get(l.inst);
                    let scope = if l.scope == 0 {
                        inner.raw()
                    } else {
                        target(l.scope as usize, inner).raw()
                    };
                    let local = name;
                    HSink {
                        pin: pin_row,
                        scope,
                        cell: b.pool.id(local),
                        name: b.pool.id(d.name(*d.pins.port.get(l.pin))),
                        bit: d.pins.bit_of(PinId::new(l.pin)),
                    }
                }
                Sink::Port(p) => HSink {
                    pin: pin_row,
                    scope: 0,
                    cell: NONE,
                    // The port and its bit, as the port table has them.
                    name: b.pool.id(d.name(*d.ports.name.get(p))),
                    bit: d.ports.bit_of(PortId::new(p)),
                },
            };
            b.sinks.push(h);
        }
    };
    // The walks, each for the sinks behind or below one pin: (record pin row, scope, pin row,
    // behind). Run together after the rows are made.
    let mut walks: Vec<(u32, u32, u32, bool)> = Vec::new();

    // The record.
    let mut b = if reflat {
        TreeBuilder::from_tree(old.tree())
    } else {
        TreeBuilder::default()
    };
    b.rooted = true;
    // The boundary buffers of a module that this flatten expands (a content of the shared copy
    // that held a scope a constraint names) are rows of the scopes of that module, which go with
    // it: each expansion has its own rows, in the copy of those scopes below its scope, with the
    // flat name of the cell.
    {
        let gone: HashSet<ModuleId> = doomed.iter().copied().collect();
        b.buffers.retain(|x| {
            d.scopes
                .owner_of(ScopeId::new(x.inst))
                .is_none_or(|o| !gone.contains(&o))
        });
        let mut copies: Vec<HBuf> = Vec::new();
        for (s, sc) in scopes.iter().enumerate().skip(1) {
            for &inner in ix.scopes.get(&sc.module).map_or(&[][..], Vec::as_slice) {
                for x in old.buffers_of(inner.raw()) {
                    let cell = hier_name::object(sc.path.as_flat(), old.str(x.cell));
                    copies.push(HBuf {
                        inst: inside[&(s, inner.raw())].raw(),
                        name: b.pool.id(old.str(x.name)),
                        bit: x.bit,
                        dir: x.dir,
                        cell: b.pool.id(&cell),
                    });
                }
            }
        }
        b.buffers.extend(copies);
    }
    if reflat {
        // The instances of a parent that follow an expanded cell move up by one place for
        // each expanded cell before them.
        for k in 1..old_scopes.len() {
            let v = old_scopes.view(k);
            let seq = old_seq.get(&v.id.raw()).copied().unwrap_or(v.seq);
            let before = shift.get(&v.parent.raw()).map_or(0, |gone| {
                u32::try_from(gone.iter().filter(|&&p| p < v.before_cells).count()).unwrap_or(0)
            });
            txn.set_scope_place(v.id, v.before_cells - before, seq)?;
        }
    }
    let n0 = idx(b.nets.len());
    let row_of = |g: u32| n0 + (g - emit_base);
    let mut ext_key: HashMap<u32, (u32, Option<i32>)> = HashMap::new();
    for (s, sc) in scopes.iter().enumerate().skip(emit_from) {
        let s_row = scope_ids[s].raw();
        let local = |b: &mut TreeBuilder, n: NetId| (b.pool.id(&d.net_name(n)), d.nets.bit_of(n));
        for &p in ix.ports.get(&sc.module).unwrap_or(&no_ports) {
            let h = HPort {
                inst: s_row,
                name: b.pool.id(d.name(*d.ports.name.get(p.raw()))),
                bit: d.ports.bit_of(p),
                dir: code_of(*d.ports.dir.get(p.raw())),
                local: d.ports.net_of(p).map(|n| local(&mut b, n)),
            };
            b.ports.push(h);
        }
        if let Some(inst) = sc.inst {
            let named = pin_locals.get(&inst);
            for (k, pin) in d.pins_of(inst).into_iter().enumerate() {
                let local_key = match named {
                    Some(keys) => keys[k].as_ref().map(|(name, bit)| (b.pool.id(name), *bit)),
                    None => d.pins.net.get(pin.raw()).map(|n| local(&mut b, n)),
                };
                let h = HPin {
                    inst: s_row,
                    name: b.pool.id(d.name(*d.pins.port.get(pin.raw()))),
                    bit: d.pins.bit_of(pin),
                    local: local_key,
                };
                let pin_row = idx(b.pins.len());
                b.pins.push(h);
                walks.push((pin_row, idx(s), pin.raw(), true));
            }
        }
        for (k, &n) in ix
            .nets
            .get(&sc.module)
            .unwrap_or(&no_nets)
            .iter()
            .enumerate()
        {
            let root = roots[(sc.net_base + idx(k)) as usize];
            let rep_g = match class_const[root as usize] {
                Some(_) => const_first[root as usize],
                None => name_of[root as usize],
            };
            let (rep, ext) = if rep_g >= emit_base {
                (row_of(rep_g), None)
            } else {
                let key = if let Some(&key) = ext_key.get(&root) {
                    key
                } else {
                    let net = flat_of[root as usize].ok_or_else(unresolved)?;
                    let key = (
                        b.pool.id(&txn.design().net_name(net)),
                        txn.design().nets.bit_of(net),
                    );
                    ext_key.insert(root, key);
                    key
                };
                (NONE, Some(key))
            };
            let h = HNet {
                inst: s_row,
                name: b.pool.id(&d.net_name(n)),
                bit: d.nets.bit_of(n),
                constant: d.nets.constant_of(n),
                rep,
                ext,
            };
            b.nets.push(h);
        }
        for &bus in ix.buses.get(&sc.module).unwrap_or(&no_buses) {
            let h = HBus {
                inst: s_row,
                name: b.pool.id(d.name(*d.buses.name.get(bus.raw()))),
                msb: *d.buses.msb.get(bus.raw()),
                lsb: *d.buses.lsb.get(bus.raw()),
                kind: match *d.buses.kind.get(bus.raw()) {
                    BusKind::Port => 0,
                    BusKind::Net => 1,
                },
            };
            b.buses.push(h);
        }
    }
    if reflat && !again.is_empty() {
        // A sink that was a cell this flatten expands is what is below the same pin of it now.
        // The cell is named by its parent scope and its local name, the pin by name and bit.
        let mut pins_of: HashMap<SinkKey<'_>, (u32, u32)> = HashMap::new();
        for (k, sc) in scopes.iter().enumerate().skip(1) {
            let Some(i) = sc.inst.filter(|i| again.contains_key(i)) else {
                continue;
            };
            for pin in d.pins_of(i) {
                // An instance that a flatten before expanded is a cell of the top: its parent is
                // the top, and the cell lay in the scope `old_parent`.
                pins_of.insert(
                    (
                        sc.old_parent,
                        sc.rec_name.as_str(),
                        d.name(*d.pins.port.get(pin.raw())),
                        d.pins.bit_of(pin),
                    ),
                    (idx(k), pin.raw()),
                );
            }
        }
        let rows = std::mem::take(&mut b.sinks);
        let mut kept: Vec<HSink> = Vec::new();
        for h in rows {
            let at = (h.cell != NONE)
                .then(|| (h.scope, b.pool.text(h.cell), b.pool.text(h.name), h.bit))
                .and_then(|k| pins_of.get(&k).copied());
            match at {
                Some((scope, pin)) => walks.push((h.pin, scope, pin, false)),
                None => kept.push(h),
            }
        }
        b.sinks = kept;
    }
    let found = walk(walks.len(), &|k| {
        let (_, scope, pin, behind) = walks[k];
        if behind {
            graph.behind(scope, pin)
        } else {
            graph.below(scope, pin)
        }
    });
    for (&(pin_row, ..), sinks) in walks.iter().zip(found) {
        sink_rows(&mut b, pin_row, sinks);
    }
    b.sinks.sort_unstable();
    b.sinks.dedup();
    let rec = old.with_tree(b.finish());
    rec.validate().map_err(DbError::HierInvariant)?;
    rec.to_bytes().map_err(encode_err)?;

    for i in to_delete {
        txn.delete_inst(i)?;
    }
    txn.delete_modules(&doomed)?;
    rec.validate_against(txn.design())
        .map_err(DbError::HierInvariant)?;
    txn.set_extension(Arc::new(rec))?;
    Ok(out)
}

/// The path of an instance that an earlier flatten left as a cell: the path of the scope the
/// cell lies in and its local name.
fn kept_path(module: &str, scope_path: &str, local: &str) -> Result<HierPath, DbError> {
    let rel = instance_path(module, local)?;
    HierPath::parse(Form::Flat, scope_path)
        .map(|p| p.concat(&rel))
        .map_err(|_| empty_instance(module, local))
}

/// The path that the instance name `name` adds below its parent: one level, or several for a
/// name with a `/` (an escaped identifier of a netlist that kept an old hierarchy path).
fn instance_path(module: &str, name: &str) -> Result<HierPath, DbError> {
    HierPath::parse(Form::Flat, name)
        .ok()
        .filter(|p| !p.is_root())
        .ok_or_else(|| empty_instance(module, name))
}

/// The instance checks of a flatten: no two instances get one path, and no path of an instance
/// reads as a path into a scope that is not above it (an instance `a/b` beside an instance `a`:
/// the common scope of their cells would be `a`). An instance that an earlier flatten kept was
/// checked then. `scope_text` gives the flat text of a scope of a module below a scope.
fn instance_collisions<'b>(
    scopes: &[Scope],
    again: &HashMap<InstId, (u32, String, u32, u32)>,
    paths: &HashSet<String>,
    scope_text: &impl Fn(usize, ScopeId) -> std::borrow::Cow<'b, str>,
) -> Result<(), DbError> {
    let kept = |sc: &Scope| sc.inst.is_some_and(|i| again.contains_key(&i));
    let describe = |sc: &Scope| {
        if kept(sc) {
            format!("instance `{}`", sc.path.as_flat())
        } else {
            object_at(
                "instance",
                &scope_text(sc.parent as usize, sc.inner),
                &sc.rec_name,
            )
        }
    };
    let mut first: HashMap<&str, usize> = HashMap::with_capacity(scopes.len());
    for (s, sc) in scopes.iter().enumerate().skip(1) {
        if let Some(&o) = first.get(sc.path.as_flat()) {
            return Err(DbError::NameCollision(format!(
                "{} and {} both get the path `{}`",
                describe(&scopes[o]),
                describe(sc),
                sc.path.as_flat()
            )));
        }
        first.insert(sc.path.as_flat(), s);
    }
    for sc in scopes.iter().skip(1).filter(|sc| !kept(sc)) {
        reads_into(
            paths,
            "instance",
            &scope_text(sc.parent as usize, sc.inner),
            &sc.rec_name,
        )?;
    }
    Ok(())
}

/// The error for an instance name that is empty or has an empty level.
fn empty_instance(module: &str, name: &str) -> DbError {
    DbError::EmptyInstanceName(format!(
        "instance `{name}` of module `{module}` has an empty name or an empty level in its name"
    ))
}

/// The rows of a slice sorted by `inst` that belong to instance `s`, and the index of the
/// first one.
fn rows_of<T>(rows: &[T], inst: impl Fn(&T) -> u32, s: u32) -> (usize, &[T]) {
    let lo = rows.partition_point(|r| inst(r) < s);
    let hi = rows.partition_point(|r| inst(r) <= s);
    (lo, &rows[lo..hi])
}

/// A net as a scope names it.
type LKey = (String, Option<i32>);

struct NetDef {
    name: String,
    bit: Option<i32>,
    constant: Option<bool>,
}

#[derive(Default)]
struct ScopeNets {
    defs: Vec<NetDef>,
    /// Flat net name to the net of the scope that carries it, first wins.
    flat: HashMap<LKey, usize>,
    /// Local name to the net, first wins.
    local: HashMap<LKey, usize>,
}

/// A pin of a cell or instance: its port, bit and the net of the scope it is on.
type PinDef = (String, Option<i32>, Option<usize>);

enum Item {
    Cell {
        inst: InstId,
        local: String,
        pins: Vec<PinDef>,
    },
    Kid {
        scope: usize,
        pins: Vec<PinDef>,
    },
}

/// Everything one scope writes.
#[derive(Default)]
struct Body {
    ports: Vec<(String, Option<i32>, PortDir, Option<usize>)>,
    buses: Vec<(String, i32, i32, BusKind)>,
    items: Vec<Item>,
}

fn put_u64(h: &mut blake3::Hasher, v: u64) {
    h.update(&v.to_le_bytes());
}

/// A string with its length, so that two fields cannot run together.
fn put_str(h: &mut blake3::Hasher, s: &str) {
    put_u64(h, s.len() as u64);
    h.update(s.as_bytes());
}

/// A bit with a tag, so that no bit is the absence of one.
fn put_bit(h: &mut blake3::Hasher, b: Option<i32>) {
    match b {
        None => put_u64(h, 0),
        Some(v) => {
            put_u64(h, 1);
            h.update(&v.to_le_bytes());
        }
    }
}

/// Builds the hierarchical design from a flat one and its record: one module for each
/// distinct module the scopes use, the cells of each scope in the order of the netlist, and
/// the modules that were kept, copied as they are.
///
/// The cells, nets and ports are those of the flat design now. A cell or net the record does
/// not know belongs to the scope its name names; a port of the top module is written whether
/// the record knows it or not. Scopes of one module whose contents differ are written as
/// separate modules: the first keeps the name of the module, the others are named
/// `<module>_<k>` with the smallest `k` from 1 that no other module of the result has. A scope
/// whose module name is the name of a kept module is written under a new name too.
///
/// The result has the library set of `d` and no placement. Writing it with the Verilog writer
/// gives the netlist the design had before [`flatten`], when the netlist was read from text and
/// the flat design was not edited: the same modules, ports, nets, instances and connections
/// in the same order.
///
/// # Errors
/// [`DbError::NoTop`] without a top module. [`DbError::NoHierRecord`] when the design has no
/// recorded tree. [`DbError::ScopeNetUnnamed`] when a cell is on a net its scope does not name.
/// [`DbError::MissingModule`] when a cell is an instance of a module the design lacks.
/// [`DbError::HierInvariant`] when the record fails its checks. [`DbError::ScopeDissolved`] when a
/// scope of the record is dissolved.
pub fn unflatten(d: &Design) -> Result<Design, DbError> {
    Ok(unflatten_db(d)?.snapshot().design)
}

/// As [`unflatten`], and returns the database the design was built in, so that it can be
/// changed or flattened again.
///
/// # Errors
/// As [`unflatten`].
pub fn unflatten_db(d: &Design) -> Result<Db, DbError> {
    unflatten_db_counted(d, &Probe::off())
}

/// As [`unflatten_db`], counting the rows of the tables it scans into `scan`.
///
/// # Errors
/// As [`unflatten`].
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per table, kept in order"
)]
pub fn unflatten_db_counted(d: &Design, scan: &Probe) -> Result<Db, DbError> {
    let top = d.top.ok_or(DbError::NoTop)?;
    let rec = crate::hierarchy::scoped(d).ok_or(DbError::NoHierRecord)?;
    rec.validate().map_err(DbError::HierInvariant)?;
    rec.validate_against(d).map_err(DbError::HierInvariant)?;
    let tops = TopScopes::of(d);
    let insts: Vec<crate::hierarchy::ScopeView<'_>> = tops.iter().collect();
    let n = insts.len();
    let ix = Index::counted(d, scan);
    // A scope with no border cannot be written as a module.
    if let Some(h) = insts.iter().find(|h| h.state == ScopeState::Dissolved) {
        return Err(DbError::ScopeDissolved {
            path: h.path.to_owned(),
            scopes: n,
        });
    }
    // The position of the scope of an object, which the record names by its number.
    let at = |scope: ScopeId| tops.position(scope).unwrap_or(0);
    let no_i: Vec<InstId> = Vec::new();
    let no_n: Vec<NetId> = Vec::new();
    let no_p: Vec<PortId> = Vec::new();
    let no_b: Vec<craft_core::id::BusId> = Vec::new();
    let module_name = |m: ModuleId| d.name(*d.modules.name.get(m.raw())).to_owned();
    let top_name = module_name(top);

    // The cells of the top module by scope.
    let mut cells: Vec<Vec<(InstId, &str)>> = vec![Vec::new(); n];
    for &i in ix.insts.get(&top).unwrap_or(&no_i) {
        cells[at(*d.insts.scope.get(i.raw()))].push((i, d.inst_local(i)));
    }

    // The nets of each scope: those the record lists, then the flat nets it does not know.
    let mut sn: Vec<ScopeNets> = (0..n).map(|_| ScopeNets::default()).collect();
    for (s, scope) in sn.iter_mut().enumerate() {
        let (r0, slice) = rows_of(rec.nets(), |r| r.inst, tops.id(s).raw());
        for (k, r) in slice.iter().enumerate() {
            let di = scope.defs.len();
            let name = rec.str(r.name).to_owned();
            scope.local.entry((name.clone(), r.bit)).or_insert(di);
            scope.flat.entry(rec.flat_key(d, r0 + k)).or_insert(di);
            scope.defs.push(NetDef {
                name,
                bit: r.bit,
                constant: r.constant,
            });
        }
    }
    for &net in ix.nets.get(&top).unwrap_or(&no_n) {
        let name = d.net_name(net);
        let bit = d.nets.bit_of(net);
        let (s, local) = (at(*d.nets.scope.get(net.raw())), d.net_local(net));
        let scope = &mut sn[s];
        let key = (name.into_owned(), bit);
        if scope.flat.contains_key(&key) || scope.local.contains_key(&(local.to_owned(), bit)) {
            continue;
        }
        let di = scope.defs.len();
        scope.local.entry((local.to_owned(), bit)).or_insert(di);
        scope.flat.insert(key, di);
        scope.defs.push(NetDef {
            name: local.to_owned(),
            bit,
            constant: d.nets.constant_of(net),
        });
    }

    // What each scope writes.
    let mut bodies: Vec<Body> = Vec::with_capacity(n);
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (s, h) in insts.iter().enumerate().skip(1) {
        kids[at(h.parent)].push(s);
    }
    for list in &mut kids {
        list.sort_by_key(|&k| (insts[k].before_cells, insts[k].seq));
    }
    for s in 0..n {
        let scope = &sn[s];
        let su = tops.id(s).raw();
        let path = insts[s].path;
        let local_net = |k: (u32, Option<i32>), what: &str| {
            let key = (rec.str(k.0).to_owned(), k.1);
            scope.local.get(&key).copied().ok_or_else(|| {
                DbError::HierInvariant(format!(
                    "{what} in scope `{path}` is on net `{}`, which the record does not list",
                    key.0
                ))
            })
        };
        let mut body = Body::default();
        if s == 0 {
            for &p in ix.ports.get(&top).unwrap_or(&no_p) {
                let net = match d.ports.net_of(p) {
                    None => None,
                    Some(nt) => {
                        let key = (d.net_name(nt).into_owned(), d.nets.bit_of(nt));
                        Some(scope.flat.get(&key).copied().ok_or_else(|| {
                            DbError::TopPortNetUnnamed {
                                port: d.name(*d.ports.name.get(p.raw())).to_owned(),
                                net: key.0.clone(),
                            }
                        })?)
                    }
                };
                body.ports.push((
                    d.name(*d.ports.name.get(p.raw())).to_owned(),
                    d.ports.bit_of(p),
                    *d.ports.dir.get(p.raw()),
                    net,
                ));
            }
            for &bus in ix.buses.get(&top).unwrap_or(&no_b) {
                body.buses.push((
                    d.name(*d.buses.name.get(bus.raw())).to_owned(),
                    *d.buses.msb.get(bus.raw()),
                    *d.buses.lsb.get(bus.raw()),
                    *d.buses.kind.get(bus.raw()),
                ));
            }
        } else {
            for p in rows_of(rec.ports(), |p| p.inst, su).1 {
                let net = p.local.map(|k| local_net(k, "a port")).transpose()?;
                body.ports
                    .push((rec.str(p.name).to_owned(), p.bit, dir_of(p.dir), net));
            }
            for b in rows_of(rec.buses(), |b| b.inst, su).1 {
                body.buses
                    .push((rec.str(b.name).to_owned(), b.msb, b.lsb, bus_kind(b.kind)));
            }
        }
        // Cells and instances in the order of the netlist.
        let own = &cells[s];
        let mut next_kid = 0;
        let kid_item = |k: usize| -> Result<Item, DbError> {
            let mut pins = Vec::new();
            for p in rows_of(rec.pins(), |p| p.inst, tops.id(k).raw()).1 {
                let net = p
                    .local
                    .map(|l| local_net(l, "an instance pin"))
                    .transpose()?;
                pins.push((rec.str(p.name).to_owned(), p.bit, net));
            }
            Ok(Item::Kid { scope: k, pins })
        };
        for k in 0..=own.len() {
            while next_kid < kids[s].len()
                && (insts[kids[s][next_kid]].before_cells as usize <= k || k == own.len())
            {
                body.items.push(kid_item(kids[s][next_kid])?);
                next_kid += 1;
            }
            let Some(&(cell, local)) = own.get(k) else {
                continue;
            };
            let mut pins = Vec::new();
            for pin in d.pins_of(cell) {
                let net = match *d.pins.net.get(pin.raw()) {
                    None => None,
                    Some(nt) => {
                        let key = (d.net_name(nt).into_owned(), d.nets.bit_of(nt));
                        Some(scope.flat.get(&key).copied().ok_or_else(|| {
                            DbError::ScopeNetUnnamed {
                                cell: d.inst_name(cell).into_owned(),
                                net: key.0.clone(),
                                scope: path.to_owned(),
                            }
                        })?)
                    }
                };
                pins.push((
                    d.name(*d.pins.port.get(pin.raw())).to_owned(),
                    d.pins.bit_of(pin),
                    net,
                ));
            }
            body.items.push(Item::Cell {
                inst: cell,
                local: local.to_owned(),
                pins,
            });
        }
        bodies.push(body);
    }

    // Scopes with the same module and the same contents are one module. A scope is looked at
    // after the scopes below it, so it can name the module of each of them. The contents of a
    // scope are hashed in a form that keeps a name and a bit apart (a scalar `a[1]` is not the
    // bit 1 of `a`) and names a net by its place in the list of nets of the scope. The top
    // module is alone in its group and is not hashed.
    let mut gid = vec![n; n];
    let mut group_of: HashMap<(String, [u8; 16]), usize> = HashMap::new();
    for s in (1..n).rev() {
        let scope = &sn[s];
        let b = &bodies[s];
        let mut h = blake3::Hasher::new();
        let net = |h: &mut blake3::Hasher, o: Option<usize>| {
            put_u64(h, o.map_or(0, |i| i as u64 + 1));
        };
        for def in &scope.defs {
            put_str(&mut h, &def.name);
            put_bit(&mut h, def.bit);
            put_u64(&mut h, def.constant.map_or(2, u64::from));
        }
        put_u64(&mut h, u64::MAX);
        for (name, bit, dir, o) in &b.ports {
            put_str(&mut h, name);
            put_bit(&mut h, *bit);
            put_u64(&mut h, u64::from(code_of(*dir)));
            net(&mut h, *o);
        }
        put_u64(&mut h, u64::MAX);
        for (name, msb, lsb, kind) in &b.buses {
            put_str(&mut h, name);
            put_u64(&mut h, i64::from(*msb).cast_unsigned());
            put_u64(&mut h, i64::from(*lsb).cast_unsigned());
            put_u64(&mut h, u64::from(*kind == BusKind::Net));
        }
        put_u64(&mut h, u64::MAX);
        for item in &b.items {
            match item {
                Item::Cell { inst, local, pins } => {
                    put_u64(&mut h, 1);
                    put_str(&mut h, local);
                    match *d.insts.master.get(inst.raw()) {
                        MasterRef::LibCell(c) => {
                            put_u64(&mut h, 0);
                            put_u64(&mut h, u64::from(c.raw()));
                        }
                        MasterRef::Module(c) => {
                            put_u64(&mut h, 1);
                            put_str(&mut h, &module_name(c));
                        }
                    }
                    for (p, bit, o) in pins {
                        put_str(&mut h, p);
                        put_bit(&mut h, *bit);
                        net(&mut h, *o);
                    }
                }
                Item::Kid { scope: k, pins } => {
                    put_u64(&mut h, 2);
                    put_str(&mut h, insts[*k].name);
                    put_u64(&mut h, gid[*k] as u64);
                    put_u64(&mut h, u64::from(insts[*k].before_cells));
                    for (p, bit, o) in pins {
                        put_str(&mut h, p);
                        put_bit(&mut h, *bit);
                        net(&mut h, *o);
                    }
                }
            }
            put_u64(&mut h, u64::MAX);
        }
        let mut digest = [0_u8; 16];
        digest.copy_from_slice(&h.finalize().as_bytes()[..16]);
        let key = (insts[s].module.to_owned(), digest);
        let fresh = group_of.len();
        gid[s] = *group_of.entry(key).or_insert(fresh);
    }

    // Names. The first group of a module name, in tree order, keeps the name unless a kept
    // module has it. The others, and those, are `<module>_<k>` with the smallest `k` from 1 that
    // no module of the record, no kept module and no library cell has.
    let kept_mods: Vec<ModuleId> = rows(d.modules.len(), scan)
        .map(ModuleId::new)
        .filter(|&m| d.modules.is_alive(m) && m != top)
        .collect();
    let mut taken: HashSet<String> = kept_mods.iter().map(|&m| module_name(m)).collect();
    taken.insert(top_name.clone());
    let mut reserved: HashSet<String> = taken.clone();
    reserved.extend(insts.iter().map(|h| h.module.to_owned()));
    // Every name of a copy link is taken: a new copy never takes the name of an older one.
    for (c, o) in rec.origins().into_iter().chain(rec.parameter_sets()) {
        reserved.insert(c.to_owned());
        reserved.insert(o.to_owned());
    }
    let is_cell = |name: &str| d.libs.as_ref().is_some_and(|l| l.cell(name).is_some());
    let mut group_name: HashMap<usize, String> = HashMap::new();
    let mut group_rep: Vec<usize> = Vec::new();
    group_name.insert(gid[0], top_name.clone());
    group_rep.push(0);
    let mut plain: HashSet<&str> = HashSet::new();
    for s in 1..n {
        let base = insts[s].module;
        if !group_name.contains_key(&gid[s])
            && !taken.contains(base)
            && !is_cell(base)
            && plain.insert(base)
        {
            group_name.insert(gid[s], base.to_owned());
            group_rep.push(s);
        }
    }
    for s in 1..n {
        if group_name.contains_key(&gid[s]) {
            continue;
        }
        let base = insts[s].module;
        let name = craft_core::copy_name::fresh_copy_name(base, &mut 1, |n| {
            reserved.contains(n) || is_cell(n)
        });
        reserved.insert(name.clone());
        group_name.insert(gid[s], name);
        group_rep.push(s);
    }
    group_rep.sort_unstable();

    let mut db = Db::new();
    let mut t = db.begin();
    if let Some(libs) = &d.libs {
        t.set_libs((**libs).clone())?;
    }
    let mut kept_id: HashMap<String, ModuleId> = HashMap::new();
    for &m in &kept_mods {
        let name = module_name(m);
        kept_id.insert(name.clone(), t.add_module(&name));
    }
    let mut mod_of_group: HashMap<usize, ModuleId> = HashMap::new();
    for &s in &group_rep {
        mod_of_group.insert(gid[s], t.add_module(&group_name[&gid[s]]));
    }
    let top_m = mod_of_group[&gid[0]];

    // The module of each group.
    for &s in &group_rep {
        let m = mod_of_group[&gid[s]];
        let scope = &sn[s];
        let b = &bodies[s];
        let mut ids: Vec<NetId> = Vec::with_capacity(scope.defs.len());
        for def in &scope.defs {
            let id = match def.constant {
                Some(v)
                    if def.bit.is_none() && (def.name == "<const0>" || def.name == "<const1>") =>
                {
                    t.add_const_net(m, v)?
                }
                v => {
                    let id = t.add_net_bit(crate::ROOT_SCOPE, &def.name, def.bit, m)?;
                    if v.is_some() {
                        t.set_net_constant(id, v)?;
                    }
                    id
                }
            };
            ids.push(id);
        }
        for (name, bit, dir, o) in &b.ports {
            let p = t.add_port(m, name, *bit, *dir)?;
            if let Some(i) = o {
                t.connect_port(p, Some(ids[*i]))?;
            }
        }
        for (name, msb, lsb, kind) in &b.buses {
            t.add_bus(m, name, *msb, *lsb, *kind)?;
        }
        for item in &b.items {
            match item {
                Item::Kid { scope: k, pins } => {
                    let inst = t.add_inst(
                        crate::ROOT_SCOPE,
                        insts[*k].name,
                        m,
                        MasterRef::Module(mod_of_group[&gid[*k]]),
                    )?;
                    for (p, bit, o) in pins {
                        let pin = t.add_pin_bit(inst, p, *bit)?;
                        if let Some(i) = o {
                            t.connect(pin, Some(ids[*i]))?;
                        }
                    }
                }
                Item::Cell { inst, local, pins } => {
                    let master = master_of(
                        d,
                        &kept_id,
                        *d.insts.master.get(inst.raw()),
                        &d.inst_name(*inst),
                    )?;
                    let ni = t.add_inst(crate::ROOT_SCOPE, local, m, master)?;
                    for (p, bit, o) in pins {
                        let pin = t.add_pin_bit(ni, p, *bit)?;
                        if let Some(i) = o {
                            t.connect(pin, Some(ids[*i]))?;
                        }
                    }
                }
            }
        }
    }

    // The modules that stay, copied.
    for &old in &kept_mods {
        let new = kept_id[&module_name(old)];
        copy_module(d, &ix, &mut t, old, new, &kept_id)?;
    }
    t.set_top(Some(top_m))?;
    let _ = t.commit("unflatten");
    Ok(db)
}

/// The master of a copied cell: a library cell stays, a module is the copy of that name.
fn master_of(
    d: &Design,
    kept_id: &HashMap<String, ModuleId>,
    master: MasterRef,
    cell: &str,
) -> Result<MasterRef, DbError> {
    match master {
        MasterRef::LibCell(c) => Ok(MasterRef::LibCell(c)),
        MasterRef::Module(c) => {
            let name = d.name(*d.modules.name.get(c.raw()));
            kept_id
                .get(name)
                .map(|&m| MasterRef::Module(m))
                .ok_or_else(|| DbError::MissingModule {
                    cell: cell.to_owned(),
                    module: name.to_owned(),
                })
        }
    }
}

/// Copies the ports, buses, nets, instances and pins of module `old` of `d` into `new`, from
/// the lists of `ix`.
fn copy_module(
    d: &Design,
    ix: &Index,
    t: &mut Txn,
    old: ModuleId,
    new: ModuleId,
    kept_id: &HashMap<String, ModuleId>,
) -> Result<(), DbError> {
    let scope_map = crate::uniquify::copy_scopes(t, d, ix, old, new)?;
    let mut net_map: HashMap<NetId, NetId> = HashMap::new();
    for &id in ix.nets.get(&old).map_or(&[][..], Vec::as_slice) {
        let copy = t.add_net_bit(
            scope_map[d.nets.scope.get(id.raw())],
            d.name(*d.nets.name.get(id.raw())),
            d.nets.bit_of(id),
            new,
        )?;
        if let Some(v) = d.nets.constant_of(id) {
            t.set_net_constant(copy, Some(v))?;
        }
        net_map.insert(id, copy);
    }
    for &id in ix.ports.get(&old).map_or(&[][..], Vec::as_slice) {
        let copy = t.add_port(
            new,
            d.name(*d.ports.name.get(id.raw())),
            d.ports.bit_of(id),
            *d.ports.dir.get(id.raw()),
        )?;
        if let Some(n) = d.ports.net_of(id) {
            t.connect_port(copy, net_map.get(&n).copied())?;
        }
    }
    for &b in ix.buses.get(&old).map_or(&[][..], Vec::as_slice) {
        t.add_bus(
            new,
            d.name(*d.buses.name.get(b.raw())),
            *d.buses.msb.get(b.raw()),
            *d.buses.lsb.get(b.raw()),
            *d.buses.kind.get(b.raw()),
        )?;
    }
    for &id in ix.insts.get(&old).map_or(&[][..], Vec::as_slice) {
        let name = d.inst_local(id);
        let copy = t.add_inst(
            scope_map[d.insts.scope.get(id.raw())],
            name,
            new,
            master_of(d, kept_id, *d.insts.master.get(id.raw()), name)?,
        )?;
        for pin in d.pins_of(id) {
            let np = t.add_pin_bit(
                copy,
                d.name(*d.pins.port.get(pin.raw())),
                d.pins.bit_of(pin),
            )?;
            if let Some(n) = *d.pins.net.get(pin.raw()) {
                t.connect(np, net_map.get(&n).copied())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::many_single_char_names, reason = "short names in test designs")]
mod tests {
    use std::collections::BTreeMap;

    use craft_api::diag::Diagnostic;
    use craft_core::id::LibCellId;

    use super::*;
    use crate::checkpoint::{CheckpointHash, read_owned, write};
    use crate::error::{DB0022, DB0023, DB0047};
    use crate::ext::{Extension, SectionRegistry};
    use crate::hierarchy::{HIER, HNet, HPort, HierRecord, ScopeState, TopScopes, TreeBuilder};

    const G: MasterRef = MasterRef::LibCell(LibCellId::new(0));
    const H: MasterRef = MasterRef::LibCell(LibCellId::new(1));

    fn load_libs(t: &mut Txn) {
        thread_local! {
            /// The folder of the library file and its path. The checkpoint tests reopen the file,
            /// so the folder stays until the thread of the test ends.
            static LIB: (tempfile::TempDir, String) = {
                let dir = tempfile::tempdir().unwrap();
                let path = crate::libset::testlib::write_lib(
                    dir.path(),
                    "g.sclib",
                    &crate::libset::testlib::tiny("g", &["G", "H"], &[]),
                );
                (dir, path)
            };
        }
        let path = LIB.with(|l| l.1.clone());
        t.set_libs(crate::libset::LibSet::load("tt", &[path]).unwrap())
            .unwrap();
    }

    /// `top(in, out)` has `m0` and `m1` of `mid` and a cell `top_g`. `mid(i, o)` has a cell
    /// `c` first, then `l0` of `leaf`. `leaf(a, y)` has a cell `g`. `m0` joins `in` and `x`,
    /// `m1` joins `x` and `out`.
    fn build() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let leaf = t.add_module("leaf");
        let a = t.add_net(crate::ROOT_SCOPE, "a", leaf).unwrap();
        let y = t.add_net(crate::ROOT_SCOPE, "y", leaf).unwrap();
        for (n, net, dir) in [("a", a, PortDir::Input), ("y", y, PortDir::Output)] {
            let p = t.add_port(leaf, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let g = t.add_inst(crate::ROOT_SCOPE, "g", leaf, G).unwrap();
        for (pn, net) in [("A", a), ("Z", y)] {
            let p = t.add_pin(g, pn).unwrap();
            t.connect(p, Some(net)).unwrap();
        }
        let mid = t.add_module("mid");
        let i = t.add_net(crate::ROOT_SCOPE, "i", mid).unwrap();
        let o = t.add_net_bit(crate::ROOT_SCOPE, "o", Some(1), mid).unwrap();
        let tt = t.add_net(crate::ROOT_SCOPE, "t", mid).unwrap();
        let p = t.add_port(mid, "i", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(i)).unwrap();
        let p = t.add_port(mid, "o", Some(1), PortDir::Output).unwrap();
        t.connect_port(p, Some(o)).unwrap();
        t.add_bus(mid, "o", 1, 1, BusKind::Port).unwrap();
        let c = t.add_inst(crate::ROOT_SCOPE, "c", mid, G).unwrap();
        for (pn, net) in [("A", tt), ("Z", o)] {
            let p = t.add_pin(c, pn).unwrap();
            t.connect(p, Some(net)).unwrap();
        }
        let l0 = t
            .add_inst(crate::ROOT_SCOPE, "l0", mid, MasterRef::Module(leaf))
            .unwrap();
        for (pn, net) in [("a", i), ("y", tt)] {
            let p = t.add_pin(l0, pn).unwrap();
            t.connect(p, Some(net)).unwrap();
        }
        let top = t.add_module("top");
        let tin = t.add_net(crate::ROOT_SCOPE, "in", top).unwrap();
        let tout = t
            .add_net_bit(crate::ROOT_SCOPE, "out", Some(1), top)
            .unwrap();
        let x = t.add_net(crate::ROOT_SCOPE, "x", top).unwrap();
        for (n, net, bit, dir) in [
            ("in", tin, None, PortDir::Input),
            ("out", tout, Some(1), PortDir::Output),
        ] {
            let p = t.add_port(top, n, bit, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        for (name, from, to) in [("m0", tin, x), ("m1", x, tout)] {
            let m = t
                .add_inst(crate::ROOT_SCOPE, name, top, MasterRef::Module(mid))
                .unwrap();
            let p = t.add_pin(m, "i").unwrap();
            t.connect(p, Some(from)).unwrap();
            let p = t.add_pin_bit(m, "o", Some(1)).unwrap();
            t.connect(p, Some(to)).unwrap();
        }
        let tg = t.add_inst(crate::ROOT_SCOPE, "top_g", top, G).unwrap();
        let p = t.add_pin(tg, "A").unwrap();
        t.connect(p, Some(x)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    fn flatten_db(db: &mut Db) -> Result<Flattened, DbError> {
        let mut t = db.begin();
        let r = flatten(&mut t)?;
        let _ = t.commit("flatten");
        Ok(r)
    }

    /// The flat copies of a cell that a repair inserted are marked as inserted too; the
    /// others stay netlist cells.
    #[test]
    fn flatten_keeps_the_origin_of_each_cell() {
        let mut db = build();
        let d = db.snapshot().design;
        let g = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "g")
            .map(InstId::new)
            .unwrap();
        let mut t = db.begin();
        t.set_inst_origin(g, crate::InstOrigin::Repair).unwrap();
        let _ = t.commit("mark");
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let mut marked = Vec::new();
        for i in 0..d.insts.len() {
            let id = InstId::new(i);
            if d.insts.is_alive(id) && d.insts.origin_of(id) == crate::InstOrigin::Repair {
                marked.push(d.inst_name(i).into_owned());
            }
        }
        marked.sort();
        assert_eq!(marked, ["m0/l0/g", "m1/l0/g"]);
    }

    /// The datapath region of a cell in a leaf scope is the region of each flat copy. Mutation:
    /// deleting the `set_inst_dp_region` call of the copy loop fails it.
    #[test]
    fn flatten_keeps_the_datapath_region_of_each_cell() {
        let mut db = build();
        let d = db.snapshot().design;
        let g = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "g")
            .map(InstId::new)
            .unwrap();
        let mut t = db.begin();
        let r = t.add_dp_region("mul");
        t.set_inst_dp_region(g, Some(r)).unwrap();
        let _ = t.commit("tag");
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let mut tagged = Vec::new();
        for i in 0..d.insts.len() {
            let id = InstId::new(i);
            if d.insts.is_alive(id) && d.insts.dp_region_of(id) == Some(r) {
                tagged.push(d.inst_name(i).into_owned());
            }
        }
        tagged.sort();
        assert_eq!(tagged, ["m0/l0/g", "m1/l0/g"]);
    }

    /// The boundary nets of a region follow its scope to the flat nets. A region of a module
    /// that was uniquified has one scope and keeps its ports; one that two scopes share loses
    /// them. Mutation: the port mapping of the copy loop removed fails both.
    #[test]
    fn flatten_maps_the_boundary_nets_of_a_region_by_its_scope() {
        use crate::dp_region::{ArithKind, ArithRecord, Role};
        for unique in [false, true] {
            let mut db = build();
            let d = db.snapshot().design;
            let g = (0..d.insts.len())
                .find(|&i| d.inst_name(i) == "g")
                .map(InstId::new)
                .unwrap();
            let leaf = *d.insts.parent.get(g.raw());
            let net = (0..d.nets.len())
                .map(NetId::new)
                .find(|&n| d.nets.is_alive(n) && *d.nets.parent.get(n.raw()) == leaf)
                .unwrap();
            let rec = ArithRecord {
                kind: ArithKind::Sum,
                width: 1,
                parent: None,
                arch: 0,
            };
            let mut t = db.begin();
            let r = t.add_dp_region_with("add", rec);
            t.set_dp_addends(r, crate::dp_region::sample_fused().to_vec())
                .unwrap();
            t.set_inst_dp_region(g, Some(r)).unwrap();
            t.set_dp_ports(
                r,
                vec![
                    (Role::A(0), Some(net), false),
                    (Role::FuseA(1, 2), Some(net), false),
                ],
            )
            .unwrap();
            let _ = t.commit("tag");
            if unique {
                let mut t = db.begin();
                crate::uniquify::uniquify(&mut t).unwrap();
                let _ = t.commit("uniquify");
            }
            flatten_db(&mut db).unwrap();
            let d = db.snapshot().design;
            let top = d.top.unwrap();
            let mut seen = 0;
            let mut regions = Vec::new();
            for i in 0..d.insts.len() {
                let id = InstId::new(i);
                if !d.insts.is_alive(id)
                    || craft_core::hier_name::split_leaf(&d.inst_name(i)).1 != "g"
                {
                    continue;
                }
                let Some(ri) = d.insts.dp_region_of(id) else {
                    continue;
                };
                seen += 1;
                let ports = d.dp_regions.ports(ri);
                // Every scope has a region of its own with its boundary on the flat nets.
                assert_eq!(ports.len(), 2, "{ri}");
                for p in ports {
                    let n = p.1.unwrap();
                    assert!(d.nets.is_alive(n) && *d.nets.parent.get(n.raw()) == top);
                }
                assert_eq!(ports[1].0, Role::FuseA(1, 2));
                assert_eq!(
                    d.dp_regions.addends(ri),
                    &crate::dp_region::sample_fused()[..]
                );
                regions.push(ri);
            }
            assert_eq!(seen, 2);
            regions.sort_unstable();
            regions.dedup();
            assert_eq!(
                regions.len(),
                2,
                "one region for each scope (unique {unique})"
            );
        }
    }

    /// The final adder of a multiplier keeps its sum region through the flatten: each scope has
    /// a sum region of its own (with the addends) and the adder region of the scope has it as its
    /// parent. Mutation: a parent that `copy_region` does not map fails the per-scope checks.
    #[test]
    fn flatten_keeps_the_sum_region_of_a_final_adder_in_each_scope() {
        use crate::dp_region::{ArithKind, ArithRecord};
        let mut db = build();
        let d = db.snapshot().design;
        let g = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "g")
            .map(InstId::new)
            .unwrap();
        let mut t = db.begin();
        let sum = ArithRecord {
            kind: ArithKind::Sum,
            width: 1,
            parent: None,
            arch: 0,
        };
        let s = t.add_dp_region_with("top.sum0", sum);
        t.set_dp_addends(s, crate::dp_region::sample_fused().to_vec())
            .unwrap();
        // The sum region names a net of its module that the adder region does not: the copy of
        // the parent needs the net map of the parent too.
        let module = *t.design().insts.parent.get(g.raw());
        let net = (0..t.design().nets.len())
            .find(|&n| *t.design().nets.parent.get(n) == module && t.design().net_name(n) == "a")
            .map(NetId::new)
            .unwrap();
        t.set_dp_ports(s, vec![(crate::dp_region::Role::Cout, Some(net), false)])
            .unwrap();
        let add = ArithRecord {
            kind: ArithKind::Add,
            width: 1,
            parent: Some(s),
            arch: 0,
        };
        let r = t.add_dp_region_with("top.add0", add);
        t.set_inst_dp_region(g, Some(r)).unwrap();
        let _ = t.commit("tag");
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let mut sums = Vec::new();
        for i in (0..d.insts.len()).map(InstId::new) {
            if !d.insts.is_alive(i) || craft_core::hier_name::split_leaf(&d.inst_name(i)).1 != "g" {
                continue;
            }
            let ri = d.insts.dp_region_of(i).unwrap();
            let p = d
                .dp_regions
                .record(ri)
                .unwrap()
                .parent
                .expect("the parent link");
            let prec = d.dp_regions.record(p).unwrap();
            assert_eq!(prec.kind, ArithKind::Sum);
            assert_eq!(
                d.dp_regions.addends(p),
                &crate::dp_region::sample_fused()[..]
            );
            assert_eq!(d.dp_regions.addends(ri).len(), 0);
            sums.push(p);
        }
        sums.sort_unstable();
        sums.dedup();
        assert_eq!(sums.len(), 2, "one sum region for each scope");
    }

    /// A flatten is a bulk transaction: one counted operation for its netlist calls, the
    /// whole netlist dirty, and undo gives the hierarchical design back.
    #[test]
    fn flatten_logs_one_bulk_operation_and_undo_restores_the_hierarchy() {
        use crate::journal::Op;
        let mut db = build();
        let hier = db.snapshot();
        flatten_db(&mut db).unwrap();
        let flat = db.snapshot();
        let g = db.history().last().unwrap();
        let bulks: Vec<_> = g
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Bulk(b) => Some(**b),
                _ => None,
            })
            .collect();
        assert_eq!(bulks.len(), 1, "{:?}", g.ops);
        assert!(bulks[0].insts > 0 && bulks[0].pins > 0, "{:?}", bulks[0]);
        assert!(
            !g.ops.iter().any(|op| matches!(
                op,
                Op::AddInst { .. } | Op::AddNet { .. } | Op::AddPin { .. } | Op::Connect { .. }
            )),
            "{:?}",
            g.ops
        );
        let d = g.dirty();
        assert!(
            d.netlist && d.topology && d.names && d.all_placement,
            "{d:?}"
        );
        db.undo().unwrap();
        assert!(db.snapshot().design.content_eq(&hier.design));
        db.redo().unwrap();
        assert!(db.snapshot().design.content_eq(&flat.design));
    }

    fn rec(d: &Design) -> &HierRecord {
        record_of(d).unwrap()
    }

    /// The scope of the top module with the flat path `path`.
    fn sc(d: &Design, path: &str) -> ScopeId {
        TopScopes::of(d)
            .iter()
            .find(|h| h.path == path)
            .unwrap_or_else(|| panic!("no scope `{path}`"))
            .id
    }

    /// Live cells of the top module as `name -> [(pin, net)]`.
    fn cells(d: &Design) -> BTreeMap<String, Vec<(String, String)>> {
        let top = d.top.unwrap();
        let mut out = BTreeMap::new();
        for i in 0..d.insts.len() {
            if !*d.insts.alive.get(i) || *d.insts.parent.get(i) != top {
                continue;
            }
            let pins = d
                .pins_of(InstId::new(i))
                .into_iter()
                .map(|p| {
                    let net = d
                        .pins
                        .net
                        .get(p.raw())
                        .map_or_else(|| "-".to_owned(), |n| d.net_name(n).into_owned());
                    (d.name(*d.pins.port.get(p.raw())).to_owned(), net)
                })
                .collect();
            out.insert(d.inst_name(i).into_owned(), pins);
        }
        out
    }

    fn live_modules(d: &Design) -> Vec<String> {
        (0..d.modules.len())
            .filter(|&m| *d.modules.alive.get(m))
            .map(|m| d.name(*d.modules.name.get(m)).to_owned())
            .collect()
    }

    fn pin_net(c: &BTreeMap<String, Vec<(String, String)>>, cell: &str, pin: &str) -> String {
        c[cell].iter().find(|p| p.0 == pin).unwrap().1.clone()
    }

    #[test]
    fn flat_view_has_joined_names_and_nets() {
        let mut db = build();
        let r = flatten_db(&mut db).unwrap();
        assert_eq!(
            r,
            Flattened {
                scopes: 4,
                cells: 4,
                nets: 2,
                kept: 0,
                modules: 2,
                // The net `q` of the top module is not joined away here.
                merged: Vec::new()
            }
        );
        let d = db.snapshot().design;
        assert_eq!(live_modules(&d), ["top"]);
        let c = cells(&d);
        let names: Vec<&str> = c.keys().map(String::as_str).collect();
        assert_eq!(names, ["m0/c", "m0/l0/g", "m1/c", "m1/l0/g", "top_g"]);
        // The boundary nets take the name the top module gives them.
        assert_eq!(pin_net(&c, "m0/c", "Z"), "x");
        assert_eq!(pin_net(&c, "m1/c", "Z"), "out");
        assert_eq!(pin_net(&c, "m0/l0/g", "A"), "in");
        assert_eq!(pin_net(&c, "m1/l0/g", "A"), "x");
        // A net inside a block is named by its path. `leaf.y` and `mid.t` are one net, and the
        // shallower name is `m0/t`.
        assert_eq!(pin_net(&c, "m0/l0/g", "Z"), "m0/t");
        assert_eq!(pin_net(&c, "m0/c", "A"), "m0/t");
        assert_eq!(pin_net(&c, "m1/c", "A"), "m1/t");
        assert_eq!(pin_net(&c, "top_g", "A"), "x");
        // The top ports are on the nets.
        let top = d.top.unwrap();
        let port = (0..d.ports.len())
            .find(|&p| {
                *d.ports.alive.get(p)
                    && *d.ports.module.get(p) == top
                    && d.name(*d.ports.name.get(p)) == "in"
            })
            .unwrap();
        let n = d.ports.net_of(PortId::new(port)).unwrap();
        assert_eq!(d.net_name(n), "in");
    }

    #[test]
    fn record_holds_the_tree() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let r = rec(&d);
        let rows: Vec<(String, String, u32, String, u32)> = TopScopes::of(&d)
            .iter()
            .map(|h| {
                (
                    h.path.to_owned(),
                    h.module.to_owned(),
                    if h.id.is_root() { NONE } else { h.parent.raw() },
                    h.def.to_owned(),
                    h.before_cells,
                )
            })
            .collect();
        let want = |p: &str, m: &str, parent: u32, before: u32| {
            (p.to_owned(), m.to_owned(), parent, m.to_owned(), before)
        };
        assert_eq!(
            rows,
            [
                want("", "top", NONE, 0),
                // `mid` has its cell `c` first, then `l0`: one cell precedes the instance.
                want("m0", "mid", 0, 0),
                want("m0/l0", "leaf", 1, 1),
                want("m1", "mid", 0, 0),
                want("m1/l0", "leaf", 3, 1),
            ]
        );
        // A cell is in the scope its column says, with its local name.
        let place = |flat: &str| {
            let i = (0..d.insts.len())
                .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == flat)
                .unwrap();
            (d.insts.scope.get(i).raw(), d.inst_local(i).to_owned())
        };
        assert_eq!(place("m0/l0/g"), (2, "g".to_owned()));
        assert_eq!(place("m1/c"), (3, "c".to_owned()));
        assert_eq!(place("top_g"), (0, "top_g".to_owned()));
        // The ports of `mid` are listed under both of its instances, with the bit and the bus.
        let mid_ports: Vec<_> = r
            .ports()
            .iter()
            .filter(|p| p.inst == 1)
            .map(|p| (r.str(p.name).to_owned(), p.bit, p.dir))
            .collect();
        assert_eq!(
            mid_ports,
            [("i".to_owned(), None, 0), ("o".to_owned(), Some(1), 1)]
        );
        assert_eq!(r.buses().iter().filter(|b| b.inst == 3).count(), 1);
        // Each pin of an instance names the net the parent connects.
        let pins: Vec<_> = r
            .pins()
            .iter()
            .filter(|p| p.inst == 3)
            .map(|p| {
                (
                    r.str(p.name).to_owned(),
                    r.str(p.local.unwrap().0).to_owned(),
                )
            })
            .collect();
        assert_eq!(
            pins,
            [
                ("i".to_owned(), "x".to_owned()),
                ("o".to_owned(), "out".to_owned())
            ]
        );
    }

    #[test]
    fn flatten_is_deterministic_and_checkpoint_bytes_equal() {
        let (mut a, mut b) = (build(), build());
        flatten_db(&mut a).unwrap();
        flatten_db(&mut b).unwrap();
        let (da, dbb) = (a.snapshot().design, b.snapshot().design);
        assert_eq!(rec(&da), rec(&dbb));
        assert!(da.content_eq(&dbb));
        assert_eq!(sorted(&da), sorted(&dbb));
    }

    #[test]
    fn flat_design_and_record_survive_a_checkpoint() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let hash = CheckpointHash::root(b"hier");
        let a = dir.path().join("a.sccp");
        let written = write(&db, hash, "t", craft_api::fact::FactSet::new(), &a).unwrap();
        // A build that does not register the extension refuses the section.
        let e = read_owned(&written.file, &SectionRegistry::core()).unwrap_err();
        assert_eq!(Diagnostic::from(e).code().as_str(), "DB0108");
        let mut reg = SectionRegistry::core();
        reg.register(&HIER).unwrap();
        let (loaded, _) = read_owned(&written.file, &reg).unwrap();
        let (x, y) = (db.snapshot().design, loaded.snapshot().design);
        assert!(x.content_eq(&y));
        assert_eq!(rec(&x), rec(&y));
        // The written bytes are canonical: writing the loaded database gives the same file.
        let b = dir.path().join("b.sccp");
        write(&loaded, hash, "t", craft_api::fact::FactSet::new(), &b).unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    }

    fn section_bytes(r: &HierRecord) -> Vec<u8> {
        let sections = r.sections().unwrap();
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].name, "hier.record");
        (sections[0].chunk)(0)
    }

    #[test]
    fn nothing_to_expand_changes_nothing() {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "g", top, G).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("flat");
        let mut t = db.begin();
        assert_eq!(flatten(&mut t).unwrap(), Flattened::default());
        assert!(t.design().extensions.is_empty());
    }

    #[test]
    fn a_module_that_contains_itself_is_a_cycle() {
        let mut db = Db::new();
        let mut t = db.begin();
        let a = t.add_module("a");
        let b = t.add_module("b");
        t.add_inst(crate::ROOT_SCOPE, "ub", a, MasterRef::Module(b))
            .unwrap();
        t.add_inst(crate::ROOT_SCOPE, "ua", b, MasterRef::Module(a))
            .unwrap();
        t.set_top(Some(a)).unwrap();
        let _ = t.commit("cycle");
        let epoch = db.snapshot().epoch;
        let e = flatten_db(&mut db).unwrap_err();
        assert_eq!(
            e,
            DbError::HierCycle {
                inst: "ub/ua".to_owned(),
                module: "a".to_owned()
            }
        );
        assert_eq!(Diagnostic::from(e).code().as_str(), DB0023.as_str());
        assert_eq!(db.snapshot().epoch, epoch);
    }

    /// The module named `name` of `d`.
    fn module_named(d: &Design, name: &str) -> ModuleId {
        (0..d.modules.len())
            .find(|&m| d.name(*d.modules.name.get(m)) == name)
            .map(ModuleId::new)
            .unwrap()
    }

    /// Flattens `db`, expects a collision and checks that nothing changed.
    fn collision(mut db: Db) -> String {
        let epoch = db.snapshot().epoch;
        let dg = Diagnostic::from(flatten_db(&mut db).unwrap_err());
        assert_eq!(dg.code().as_str(), DB0047.as_str());
        assert_eq!(db.snapshot().epoch, epoch);
        assert!(db.snapshot().design.extensions.is_empty());
        dg.message.clone()
    }

    #[test]
    fn a_flat_name_that_reads_as_a_path_into_another_instance_is_a_collision() {
        // A top-level cell named like the cell `c` inside `m0`.
        let mut db = build();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        t.add_inst(crate::ROOT_SCOPE, "m0/c", top, G).unwrap();
        let _ = t.commit("clash");
        assert_eq!(
            collision(db),
            "cell `m0/c` of the top module has the flat name `m0/c`, which reads as a path into the scope `m0`"
        );
        // A cell and a net inside a block whose names read into the instance `l0` beside them.
        for (what, add) in [("net", true), ("cell", false)] {
            let mut db = build();
            let mut t = db.begin();
            let mid = module_named(t.design(), "mid");
            if add {
                t.add_net(crate::ROOT_SCOPE, "l0/q", mid).unwrap();
            } else {
                t.add_inst(crate::ROOT_SCOPE, "l0/q", mid, G).unwrap();
            }
            let _ = t.commit("clash");
            assert_eq!(
                collision(db),
                format!(
                    "{what} `l0/q` in `m0` has the flat name `m0/l0/q`, which reads as a path into the scope `m0/l0`"
                )
            );
        }
        // An instance whose path reads as a path into another instance.
        let mut db = build();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let leaf = module_named(t.design(), "leaf");
        t.add_inst(crate::ROOT_SCOPE, "a", top, MasterRef::Module(leaf))
            .unwrap();
        t.add_inst(crate::ROOT_SCOPE, "a/b", top, MasterRef::Module(leaf))
            .unwrap();
        let _ = t.commit("clash");
        assert_eq!(
            collision(db),
            "instance `a/b` of the top module has the path `a/b`, which reads as a path into the scope `a`"
        );
    }

    #[test]
    fn two_instances_with_one_path_are_a_collision() {
        // The instance `a` holds `b`, and the top module also has an instance `a/b`.
        let mut db = build();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let leaf = module_named(t.design(), "leaf");
        let w = t.add_module("w");
        t.add_inst(crate::ROOT_SCOPE, "b", w, MasterRef::Module(leaf))
            .unwrap();
        t.add_inst(crate::ROOT_SCOPE, "a", top, MasterRef::Module(w))
            .unwrap();
        t.add_inst(crate::ROOT_SCOPE, "a/b", top, MasterRef::Module(leaf))
            .unwrap();
        let _ = t.commit("clash");
        assert_eq!(
            collision(db),
            "instance `b` in `a` and instance `a/b` of the top module both get the path `a/b`"
        );
    }

    #[test]
    fn a_cell_name_with_a_divider_is_a_name_in_its_scope() {
        let mut db = build();
        let mut t = db.begin();
        let leaf = (0..t.design().modules.len())
            .map(ModuleId::new)
            .find(|&m| t.name(*t.design().modules.name.get(m.raw())) == "leaf")
            .unwrap();
        t.add_inst(crate::ROOT_SCOPE, "a/b", leaf, G).unwrap();
        let _ = t.commit("slash");
        // A local name with a divider is a name: the cell lies in the scope `m0/l0` and its flat
        // name is the path and the whole text.
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let at = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "m0/l0/a/b")
            .unwrap();
        assert_eq!(d.insts.scope.get(at), &sc(&d, "m0/l0"));
        assert_eq!(d.inst_local(at), "a/b");
    }

    fn clear(db: &mut Db) {
        let mut t = db.begin();
        clear_blocks(&mut t).unwrap();
        let _ = t.commit("clear");
    }

    fn block(db: &mut Db, module: &str) -> Result<(), DbError> {
        let mut t = db.begin();
        set_block(&mut t, module)?;
        let _ = t.commit("block");
        Ok(())
    }

    #[test]
    fn a_kept_definition_is_not_flattened() {
        let mut db = build();
        block(&mut db, "mid").unwrap();
        let r = flatten_db(&mut db).unwrap();
        // Only the two kept instances remain as cells; nothing below the top is expanded.
        assert_eq!(r, Flattened::default());
        // With `leaf` inside `mid` also kept off, a design that expands `top` into `mid`
        // keeps `mid` itself: mark `leaf` instead and `mid` is expanded.
        let mut db = build();
        block(&mut db, "leaf").unwrap();
        let r = flatten_db(&mut db).unwrap();
        assert_eq!(
            r,
            Flattened {
                scopes: 2,
                cells: 4,
                nets: 2,
                kept: 2,
                modules: 1,
                merged: Vec::new()
            }
        );
        let d = db.snapshot().design;
        assert_eq!(live_modules(&d), ["leaf", "top"]);
        let c = cells(&d);
        // The kept instances are cells of the flat view with the module as master, on the
        // flat nets.
        assert_eq!(pin_net(&c, "m0/l0", "a"), "in");
        assert_eq!(pin_net(&c, "m0/l0", "y"), "m0/t");
        let idx = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "m1/l0")
            .unwrap();
        assert!(matches!(*d.insts.master.get(idx), MasterRef::Module(_)));
        // Only the expanded scopes are in the tree.
        let paths: Vec<_> = TopScopes::of(&d).iter().map(|h| h.path).collect();
        assert_eq!(paths, ["", "m0", "m1"]);
        assert_eq!(blocks(rec(&d)).collect::<Vec<_>>(), ["leaf"]);
    }

    #[test]
    fn an_edit_inside_a_block_with_two_instances_is_refused_and_a_copy_is_free() {
        let mut db = build();
        block(&mut db, "mid").unwrap();
        let d = db.snapshot().design;
        let module = |d: &Design, n: &str| {
            (0..d.modules.len())
                .find(|&m| *d.modules.alive.get(m) && d.name(*d.modules.name.get(m)) == n)
                .map(ModuleId::new)
                .unwrap()
        };
        let code = |e: DbError| Diagnostic::from(e).code().as_str().to_owned();
        let epoch = db.snapshot().epoch;
        {
            // Before the copies the block module has two instances: it is guarded.
            let mid = module(&d, "mid");
            let mut t = db.begin();
            assert_eq!(
                code(t.add_net(crate::ROOT_SCOPE, "w", mid).unwrap_err()),
                "DB0021"
            );
            let want = DbError::MibEdit {
                module: "mid".to_owned(),
                def: "mid".to_owned(),
            };
            assert_eq!(
                t.add_inst(crate::ROOT_SCOPE, "extra", mid, G).unwrap_err(),
                want
            );
            // A module that is no block is free.
            let top = module(&d, "top");
            t.add_net(crate::ROOT_SCOPE, "free", top).unwrap();
        }
        assert_eq!(db.snapshot().epoch, epoch);
        let mut t = db.begin();
        assert_eq!(crate::uniquify(&mut t).unwrap(), 2);
        let _ = t.commit("uniquify");
        let d = db.snapshot().design;
        // Each copy knows its definition and is a block.
        assert_eq!(rec(&d).origins(), [("leaf_1", "leaf"), ("mid_1", "mid")]);
        assert_eq!(rec(&d).definition("mid_1"), "mid");
        assert!(rec(&d).is_block("mid_1"));
        // Every module has one occurrence now: the original and its copy can be edited.
        let mut t = db.begin();
        for name in ["mid", "mid_1", "leaf", "leaf_1"] {
            t.add_net(crate::ROOT_SCOPE, "w", module(&d, name)).unwrap();
        }
        let copy = module(&d, "mid_1");
        let c = (0..d.insts.len())
            .find(|&i| {
                *d.insts.alive.get(i) && *d.insts.parent.get(i) == copy && d.inst_name(i) == "c"
            })
            .map(InstId::new)
            .unwrap();
        t.delete_inst(c).unwrap();
        drop(t);
        // A second instance of a copy guards it again.
        let mut t = db.begin();
        let top = d.top.unwrap();
        t.add_inst(crate::ROOT_SCOPE, "again", top, MasterRef::Module(copy))
            .unwrap();
        let _ = t.commit("another use of the copy");
        let mut t = db.begin();
        assert_eq!(
            code(t.add_net(crate::ROOT_SCOPE, "w2", copy).unwrap_err()),
            "DB0021"
        );
    }

    #[test]
    fn flatten_after_uniquify_records_the_definition() {
        let mut db = build();
        let mut t = db.begin();
        crate::uniquify(&mut t).unwrap();
        let _ = t.commit("uniquify");
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let defs: Vec<(&str, &str)> = TopScopes::of(&d)
            .iter()
            .map(|h| (h.module, h.def))
            .collect();
        // Copies are named `<def>_<k>`; each instance of a copy is linked to the original.
        assert_eq!(
            defs,
            [
                ("top", "top"),
                ("mid", "mid"),
                ("leaf", "leaf"),
                ("mid_1", "mid"),
                ("leaf_1", "leaf")
            ]
        );
        assert_eq!(cells(&d).len(), 5);
    }

    #[test]
    fn block_marks_a_definition_whether_or_not_the_design_has_the_module() {
        let mut db = build();
        // The name is checked by the command, which sees the Word IR too.
        block(&mut db, "nope").unwrap();
        block(&mut db, "mid").unwrap();
        block(&mut db, "leaf").unwrap();
        let d = db.snapshot().design;
        assert_eq!(blocks(rec(&d)).collect::<Vec<_>>(), ["leaf", "mid", "nope"]);
        clear(&mut db);
        assert_eq!(blocks(rec(&db.snapshot().design)).count(), 0);
        // A design with no module takes the marker.
        let mut empty = Db::new();
        block(&mut empty, "rtl_only").unwrap();
        assert_eq!(
            blocks(rec(&empty.snapshot().design)).collect::<Vec<_>>(),
            ["rtl_only"]
        );
    }

    #[test]
    fn flatten_can_be_undone() {
        let mut db = build();
        let before = db.snapshot().design;
        flatten_db(&mut db).unwrap();
        db.undo().unwrap();
        let after = db.snapshot().design;
        assert!(before.content_eq(&after));
        assert!(after.extensions.is_empty());
    }

    /// Routing on a net inside an expanded module has no place in the flat design.
    #[test]
    fn flatten_refuses_routing_in_an_expanded_module_before_any_change() {
        use craft_core::geom::Point;
        let mut db = Db::new();
        let mut t = db.begin();
        let leaf = t.add_module("leaf");
        let net = t.add_net(crate::ROOT_SCOPE, "n", leaf).unwrap();
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(leaf))
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let (from, to) = (Point { x: 0, y: 0 }, Point { x: 0, y: 8 });
        let layer = craft_core::id::LayerId::new(1);
        let seg = t
            .add_seg(crate::Seg::wire(net, layer, from, to, 2))
            .unwrap();
        let _ = t.commit("routed");
        let before = db.snapshot().design;
        let mut t = db.begin();
        assert_eq!(
            flatten(&mut t).unwrap_err(),
            DbError::NetRouted {
                net,
                obj: craft_api::diag::ObjRef::Seg(seg)
            }
        );
        assert!(t.design().content_eq(&before));
        // Without the routing the module is expanded.
        t.delete_seg(seg).unwrap();
        assert_eq!(flatten(&mut t).unwrap().modules, 1);
    }

    #[test]
    fn delete_modules_refuses_the_top_and_modules_in_use() {
        let mut db = build();
        let d = db.snapshot().design;
        let id = |n: &str| {
            (0..d.modules.len())
                .find(|&m| d.name(*d.modules.name.get(m)) == n)
                .map(ModuleId::new)
                .unwrap()
        };
        let epoch = db.snapshot().epoch;
        let mut t = db.begin();
        let e = t.delete_modules(&[id("top")]).unwrap_err();
        assert!(matches!(&e, DbError::ModuleInUse { why, .. } if why.contains("top module")));
        assert_eq!(Diagnostic::from(e).code().as_str(), DB0022.as_str());
        let e = t.delete_modules(&[id("mid")]).unwrap_err();
        assert!(
            matches!(&e, DbError::ModuleInUse { why, .. } if why.contains("instance `m0`")),
            "{e:?}"
        );
        drop(t);
        assert_eq!(db.snapshot().epoch, epoch);
    }

    #[test]
    fn unflatten_restores_the_hierarchy() {
        let mut db = build();
        let original = db.snapshot().design;
        flatten_db(&mut db).unwrap();
        let back = unflatten(&db.snapshot().design).unwrap();
        assert_eq!(dump(&back), dump(&original));
        // Without a record there is nothing to rebuild.
        assert_eq!(unflatten(&original).unwrap_err(), DbError::NoHierRecord);
    }
    #[test]
    fn unflatten_keeps_kept_modules() {
        let mut db = build();
        block(&mut db, "leaf").unwrap();
        let original = db.snapshot().design;
        flatten_db(&mut db).unwrap();
        let back = unflatten(&db.snapshot().design).unwrap();
        assert_eq!(dump(&back), dump(&original));
    }

    /// A design with the top module `top`, the scope `m0` of module `mid` below it in the given
    /// state, and the record that is about them (no row).
    fn scopes_design(state: ScopeState) -> Design {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        t.add_module("mid");
        t.set_top(Some(top)).unwrap();
        t.add_scope(
            crate::ROOT_SCOPE,
            top,
            "m0",
            &crate::tables::ScopeInfo {
                module: "mid",
                def: "mid",
                state,
                before_cells: 0,
                seq: 0,
            },
        )
        .unwrap();
        t.set_extension(Arc::new(HierRecord::default().with_rooted(true)))
            .unwrap();
        let _ = t.commit("scopes");
        db.snapshot().design
    }

    #[test]
    fn flatten_keeps_every_scope_and_a_dissolved_scope_cannot_be_written_back() {
        let mut db = build();
        let original = db.snapshot().design;
        flatten_db(&mut db).unwrap();
        let flat = db.snapshot().design;
        let states: Vec<ScopeState> = TopScopes::of(&flat).iter().map(|h| h.state).collect();
        assert!(states.len() > 1 && states.iter().all(|s| *s == ScopeState::Kept));
        // Every scope of the flatten has its border, so it is written back.
        assert_eq!(dump(&unflatten(&flat).unwrap()), dump(&original));
        // The same design with the scopes of an inlined body: no border to write.
        let e = unflatten(&scopes_design(ScopeState::Dissolved)).unwrap_err();
        assert_eq!(
            e,
            DbError::ScopeDissolved {
                path: "m0".to_owned(),
                scopes: 2
            }
        );
        let dg = Diagnostic::from(e);
        assert_eq!(dg.code().as_str(), "DB0046");
        assert!(
            dg.message.contains("scope `m0`") && dg.message.contains("2 scopes"),
            "{}",
            dg.message
        );
    }

    #[test]
    fn the_state_of_a_scope_is_in_the_table_and_a_dissolved_scope_has_no_border_row() {
        let d = scopes_design(ScopeState::Dissolved);
        let dissolved = rec(&d).clone();
        assert_eq!(
            d.scopes.state_of(craft_core::id::ScopeId::ROOT),
            ScopeState::Kept
        );
        assert_eq!(
            d.scopes.state_of(craft_core::id::ScopeId::new(1)),
            ScopeState::Dissolved
        );
        let bytes = section_bytes(&dissolved);
        assert_eq!(&HierRecord::from_bytes(&bytes).unwrap(), &dissolved);
        assert_eq!(dissolved.validate_against(&d), Ok(()));
        // A dissolved scope with a border row is a broken record.
        let mut b = TreeBuilder::from_tree(dissolved.tree());
        let s = b.pool.id("p");
        b.ports.push(HPort {
            inst: 1,
            name: s,
            bit: None,
            dir: 0,
            local: None,
        });
        let e = dissolved
            .with_tree(b.finish())
            .validate_against(&d)
            .unwrap_err();
        assert_eq!(e, "a dissolved scope has a port, pin, net or bus row");
        // A row of a scope that is not a scope of the top module.
        let mut b = TreeBuilder::from_tree(dissolved.tree());
        let s = b.pool.id("p");
        b.ports.push(HPort {
            inst: 9,
            name: s,
            bit: None,
            dir: 0,
            local: None,
        });
        let e = dissolved
            .with_tree(b.finish())
            .validate_against(&d)
            .unwrap_err();
        assert_eq!(
            e,
            "a row names a scope that is not a scope of the top module"
        );
    }

    #[test]
    fn boundary_buffers_are_rows_of_a_dissolved_scope_and_round_trip() {
        use crate::hierarchy::NewBuffer;
        let d = scopes_design(ScopeState::Dissolved);
        let dissolved = rec(&d).clone();
        let row = |cell| NewBuffer {
            scope: 1,
            port: "y",
            bit: Some(3),
            output: true,
            cell,
        };
        // The rows are sorted by cell name, whatever order they come in.
        let rec = dissolved.with_buffers(&[row("m0/y[3]$pin"), row("m0/a[3]$pin")]);
        let names: Vec<&str> = rec.buffers().iter().map(|b| rec.str(b.cell)).collect();
        assert_eq!(names, ["m0/a[3]$pin", "m0/y[3]$pin"]);
        assert_eq!(rec.buffers_of(1).len(), 2);
        assert_eq!(rec.buffers_of(0), []);
        let b = &rec.buffers_of(1)[1];
        assert_eq!((rec.str(b.name), b.bit, b.dir), ("y", Some(3), 1));
        assert_eq!(&HierRecord::from_bytes(&section_bytes(&rec)).unwrap(), &rec);
        // A kept scope has no buffer row: its pins are real.
        let kept_design = scopes_design(ScopeState::Kept);
        let kept = crate::hierarchy::scoped(&kept_design)
            .unwrap()
            .with_buffers(&[row("m0/y[3]$pin")]);
        assert_eq!(
            kept.validate_against(&kept_design).unwrap_err(),
            "a kept scope has a boundary buffer row"
        );
        // A row of a scope the tree does not have, and a direction that is no direction.
        let mut b = TreeBuilder::from_tree(rec.tree());
        b.buffers[0].inst = 9;
        assert_eq!(
            rec.with_tree(b.finish()).validate_against(&d).unwrap_err(),
            "a boundary buffer names a scope that is not a scope of a live module reachable from the top"
        );
        // A row of a scope of a live module that the top does not reach.
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        t.add_module("mid");
        let orphan = t.add_module("orphan");
        t.set_top(Some(top)).unwrap();
        let info = |state| crate::tables::ScopeInfo {
            module: "mid",
            def: "mid",
            state,
            before_cells: 0,
            seq: 0,
        };
        t.add_scope(crate::ROOT_SCOPE, top, "m0", &info(ScopeState::Dissolved))
            .unwrap();
        t.add_scope(
            crate::ROOT_SCOPE,
            orphan,
            "o0",
            &info(ScopeState::Dissolved),
        )
        .unwrap();
        t.set_extension(Arc::new(HierRecord::default().with_rooted(true)))
            .unwrap();
        let _ = t.commit("orphan");
        let d2 = db.snapshot().design;
        let r2 = record_of(&d2).unwrap().with_buffers(&[row("m0/y[3]$pin")]);
        assert!(r2.validate_against(&d2).is_ok());
        let mut b = TreeBuilder::from_tree(r2.tree());
        b.buffers[0].inst = 2;
        assert_eq!(
            r2.with_tree(b.finish()).validate_against(&d2).unwrap_err(),
            "a boundary buffer names a scope that is not a scope of a live module reachable from the top"
        );
        let mut b = TreeBuilder::from_tree(rec.tree());
        b.buffers[0].dir = 2;
        assert!(rec.with_tree(b.finish()).validate().is_err());
        // The rows of one scope are sorted by cell name and each cell has one row.
        let mut b = TreeBuilder::from_tree(rec.tree());
        b.buffers.swap(0, 1);
        let e = rec.with_tree(b.finish_unsorted()).validate().unwrap_err();
        assert_eq!(
            e,
            "the boundary buffers of a scope are not sorted by cell name and unique"
        );
        let mut b = TreeBuilder::from_tree(rec.tree());
        b.buffers[1] = b.buffers[0].clone();
        assert!(rec.with_tree(b.finish()).validate().is_err());
        // The number of constraint files that `lower` saw is part of the bytes.
        assert_eq!(rec.pin_files(), None);
        let seen = rec.with_pin_files(3);
        assert_eq!(seen.pin_files(), Some(3));
        assert_eq!(seen.buffers(), rec.buffers());
        assert_eq!(
            &HierRecord::from_bytes(&section_bytes(&seen)).unwrap(),
            &seen
        );
        assert_ne!(section_bytes(&seen), section_bytes(&rec));
    }

    #[test]
    fn the_ports_and_pins_of_a_scope_are_its_own_rows() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let r = rec(&d);
        let m0 = TopScopes::of(&d)
            .iter()
            .find(|h| h.path == "m0")
            .unwrap()
            .id
            .raw();
        let ports: Vec<&str> = r.ports_of(m0).iter().map(|p| r.str(p.name)).collect();
        assert_eq!(ports, ["i", "o"]);
        assert!(r.ports_of(m0).iter().all(|p| p.inst == m0));
        assert!(!r.pins_of(m0).is_empty() && r.pins_of(m0).iter().all(|p| p.inst == m0));
        // A scope with no row of its own, and a row that is not a scope.
        assert_eq!(rec(&scopes_design(ScopeState::Dissolved)).pins_of(1), []);
        assert_eq!(r.pins_of(999), []);
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one case for each rule of the reader"
    )]
    fn crafted_records_are_rejected() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let bytes = section_bytes(rec(&d));
        assert_eq!(bytes[0], crate::hierarchy::FORMAT);
        assert_eq!(&HierRecord::from_bytes(&bytes).unwrap(), rec(&d));
        let err = |b: &[u8]| HierRecord::from_bytes(b).unwrap_err();
        assert_eq!(err(&[]), "does not decode: it is empty");
        let mut bad = bytes.clone();
        bad[0] = 9;
        assert_eq!(err(&bad), "has an unknown hierarchy format 9");
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(err(&trailing), "is not in canonical form");
        // A non-minimal varint for the length of the first string pool is not canonical.
        let mut wide = vec![bytes[0], bytes[1] | 0x80, 0x00];
        wide.extend_from_slice(&bytes[2..]);
        let e = err(&wide);
        assert!(
            e == "is not in canonical form" || e.starts_with("does not decode"),
            "{e}"
        );
        // A truncated record does not decode.
        assert!(err(&bytes[..bytes.len() - 1]).starts_with("does not decode"));

        let record = |f: &dyn Fn(&mut TreeBuilder, u32)| {
            let mut b = TreeBuilder::default();
            let s = b.pool.id("x");
            f(&mut b, s);
            section_bytes(&HierRecord::default().with_tree(b.finish_unsorted()))
        };
        // A row that names a string outside the pool.
        let e = err(&record(&|b, s| {
            b.ports.push(HPort {
                inst: 0,
                name: s + 5,
                bit: None,
                dir: 0,
                local: None,
            });
        }));
        assert_eq!(
            e,
            "a port is out of range or the ports are not grouped by instance"
        );
        // Ports that are not grouped by instance.
        let e = err(&record(&|b, s| {
            for inst in [1, 0] {
                b.ports.push(HPort {
                    inst,
                    name: s,
                    bit: None,
                    dir: 0,
                    local: None,
                });
            }
        }));
        assert_eq!(
            e,
            "a port is out of range or the ports are not grouped by instance"
        );
        // A direction code that does not exist.
        let e = err(&record(&|b, s| {
            b.ports.push(HPort {
                inst: 0,
                name: s,
                bit: None,
                dir: 3,
                local: None,
            });
        }));
        assert_eq!(
            e,
            "a port is out of range or the ports are not grouped by instance"
        );
        // A representative that is not its own representative.
        let e = err(&record(&|b, s| {
            let net = |rep| HNet {
                inst: 0,
                name: s,
                bit: None,
                constant: None,
                rep,
                ext: None,
            };
            b.nets.push(net(1));
            b.nets.push(net(0));
        }));
        assert_eq!(
            e,
            "a net is out of range or the nets are not grouped by instance"
        );
        // A net with no representative and no explicit name.
        let e = err(&record(&|b, s| {
            b.nets.push(HNet {
                inst: 0,
                name: s,
                bit: None,
                constant: None,
                rep: NONE,
                ext: None,
            });
        }));
        assert_eq!(
            e,
            "a net is out of range or the nets are not grouped by instance"
        );
    }

    #[test]
    fn a_flattened_design_can_be_flattened_again_after_a_marker_is_cleared() {
        let mut db = build();
        block(&mut db, "leaf").unwrap();
        let first = flatten_db(&mut db).unwrap();
        assert_eq!(first.scopes, 2);
        let mid_way = db.snapshot().design;
        assert_eq!(live_modules(&mid_way), ["leaf", "top"]);
        // Nothing to expand while the marker stands.
        let mut t = db.begin();
        assert_eq!(flatten(&mut t).unwrap(), Flattened::default());
        drop(t);
        clear(&mut db);
        let second = flatten_db(&mut db).unwrap();
        assert_eq!(
            second,
            Flattened {
                scopes: 2,
                cells: 2,
                nets: 0,
                kept: 0,
                modules: 1,
                merged: Vec::new()
            }
        );
        let d = db.snapshot().design;
        assert_eq!(live_modules(&d), ["top"]);
        // The result is the flat design that one flatten of the whole tree makes.
        let mut direct = build();
        flatten_db(&mut direct).unwrap();
        assert_eq!(sorted(&d), sorted(&direct.snapshot().design));
        // The tree has the four levels, the new ones below the ones they were cells of.
        let r = rec(&d);
        let rows: Vec<(String, u32, u32)> = TopScopes::of(&d)
            .iter()
            .map(|h| {
                (
                    h.path.to_owned(),
                    if h.id.is_root() { NONE } else { h.parent.raw() },
                    h.before_cells,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (String::new(), NONE, 0),
                ("m0".to_owned(), 0, 0),
                ("m0/l0".to_owned(), 1, 1),
                ("m1".to_owned(), 0, 0),
                ("m1/l0".to_owned(), 2, 1),
            ]
        );
        // And the hierarchy comes back as it was.
        let original = build().snapshot().design;
        assert_eq!(dump(&unflatten(&d).unwrap()), dump(&original));
        // The markers were cleared.
        assert_eq!(blocks(r).count(), 0);
    }

    #[test]
    fn mib_guard_reaches_every_module_below_the_block() {
        let mut db = build();
        block(&mut db, "mid").unwrap();
        let d = db.snapshot().design;
        assert_eq!(rec(&d).guarded(), [("leaf", "mid"), ("mid", "mid")]);
        let module = |n: &str| {
            (0..d.modules.len())
                .find(|&m| *d.modules.alive.get(m) && d.name(*d.modules.name.get(m)) == n)
                .map(ModuleId::new)
                .unwrap()
        };
        let leaf1 = module("leaf");
        let cell = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == leaf1)
            .map(InstId::new)
            .unwrap();
        let epoch = db.snapshot().epoch;
        let want = DbError::MibEdit {
            module: "leaf".to_owned(),
            def: "mid".to_owned(),
        };
        let mut t = db.begin();
        assert_eq!(t.delete_inst(cell).unwrap_err(), want);
        assert_eq!(t.set_master(cell, G).unwrap_err(), want);
        assert_eq!(t.add_bus(leaf1, "v", 1, 0, BusKind::Net).unwrap_err(), want);
        let port = (0..d.ports.len())
            .find(|&p| *d.ports.alive.get(p) && *d.ports.module.get(p) == leaf1)
            .map(PortId::new)
            .unwrap();
        assert_eq!(t.delete_port(port).unwrap_err(), want);
        let msg = Diagnostic::from(want).message.as_str().to_owned();
        assert_eq!(
            msg,
            "module `leaf` belongs to the multiply instantiated block `mid`; it has more than one occurrence, so one occurrence cannot be edited"
        );
        drop(t);
        assert_eq!(db.snapshot().epoch, epoch);
        // The module of the top is free.
        let mut t = db.begin();
        let top = d.top.unwrap();
        t.add_net(crate::ROOT_SCOPE, "free", top).unwrap();
        drop(t);
        // Clearing the marker lifts the refusal everywhere.
        clear(&mut db);
        assert_eq!(
            rec(&db.snapshot().design).guarded(),
            Vec::<(&str, &str)>::new()
        );
        let mut t = db.begin();
        t.delete_inst(cell).unwrap();
    }

    #[test]
    fn a_mib_with_a_nested_shared_module_can_be_uniquified() {
        let mut db = build();
        block(&mut db, "mid").unwrap();
        let mut t = db.begin();
        // `leaf` is shared by `mid` and its copy: the copy is made inside the block.
        assert_eq!(crate::uniquify(&mut t).unwrap(), 2);
        let _ = t.commit("uniquify");
        let d = db.snapshot().design;
        // Each copy has one occurrence: nothing is guarded any more, and every copy is a block.
        assert_eq!(rec(&d).guarded(), Vec::<(&str, &str)>::new());
        assert!(rec(&d).is_block("mid_1"));
        assert_eq!(live_modules(&d), ["leaf", "mid", "top", "mid_1", "leaf_1"]);
    }

    #[test]
    fn edits_after_the_flatten_are_written_back_in_their_scope() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        // A buffer and its net inside `m1`, between the net `m1/t` and the cell `m1/c`.
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let w = t.add_net(sc(t.design(), "m1"), "w", top).unwrap();
        let d = t.design().clone();
        let net = |name: &str| {
            (0..d.nets.len())
                .find(|&n| *d.nets.alive.get(n) && d.net_name(n) == name)
                .map(NetId::new)
                .unwrap()
        };
        let cell = |name: &str| {
            (0..d.insts.len())
                .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == name)
                .map(InstId::new)
                .unwrap()
        };
        let buf = t.add_inst(sc(&d, "m1"), "buf", top, G).unwrap();
        let p = t.add_pin(buf, "A").unwrap();
        t.connect(p, Some(net("m1/t"))).unwrap();
        let p = t.add_pin(buf, "Z").unwrap();
        t.connect(p, Some(w)).unwrap();
        let c_a = d.pins_of(cell("m1/c"))[0];
        t.connect(c_a, Some(w)).unwrap();
        let _ = t.commit("edit");
        let flat = db.snapshot().design;
        let mut back = unflatten_db(&flat).unwrap();
        let h = back.snapshot().design;
        // `m1` differs from `m0` now, so it has a module of its own.
        assert_eq!(live_modules(&h), ["top", "mid", "leaf", "mid_1"]);
        let lines = dump(&h);
        assert_eq!(
            lines["mid_1"],
            [
                "port i Input -> i",
                "port o#1 Output -> o#1",
                "bus o 1 1 port",
                "net i",
                "net o#1",
                "net t",
                "net w",
                "inst c G A=w,Z=o#1",
                "inst l0 leaf a=i,y=t",
                "inst buf G A=t,Z=w",
            ]
        );
        assert_eq!(lines["mid"], dump(&build().snapshot().design)["mid"]);
        // Flattening what was written gives the edited flat design again.
        flatten_db(&mut back).unwrap();
        assert_eq!(sorted(&back.snapshot().design), sorted(&flat));
    }

    #[test]
    fn a_resized_copy_gets_a_module_of_its_own() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let cell = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "m1/l0/g")
            .map(InstId::new)
            .unwrap();
        let mut t = db.begin();
        t.set_master(cell, H).unwrap();
        let _ = t.commit("resize");
        let flat = db.snapshot().design;
        let mut back = unflatten_db(&flat).unwrap();
        let h = back.snapshot().design;
        assert_eq!(live_modules(&h), ["top", "mid", "leaf", "mid_1", "leaf_1"]);
        let lines = dump(&h);
        assert_eq!(
            lines["leaf_1"],
            [
                "port a Input -> a",
                "port y Output -> y",
                "net a",
                "net y",
                "inst g H A=a,Z=y",
            ]
        );
        assert_eq!(lines["leaf"], dump(&build().snapshot().design)["leaf"]);
        assert_eq!(lines["mid_1"].last().unwrap(), "inst l0 leaf_1 a=i,y=t");
        flatten_db(&mut back).unwrap();
        assert_eq!(sorted(&back.snapshot().design), sorted(&flat));
    }

    #[test]
    fn a_port_added_to_the_top_after_the_flatten_is_written() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let d = t.design().clone();
        let x = (0..d.nets.len())
            .find(|&n| *d.nets.alive.get(n) && d.net_name(n) == "x")
            .map(NetId::new)
            .unwrap();
        let p = t.add_port(top, "en", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(x)).unwrap();
        let _ = t.commit("port");
        let h = unflatten(&db.snapshot().design).unwrap();
        let lines = dump(&h);
        assert_eq!(
            &lines["top"][..3],
            [
                "port in Input -> in",
                "port out#1 Output -> out#1",
                "port en Input -> x",
            ]
        );
    }

    /// `top` has `u1` of the kept module `kept`, which holds `l` of `leaf`, and `u2` of `leaf`.
    fn kept_with_shared_leaf() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let leaf = t.add_module("leaf");
        let a = t.add_net(crate::ROOT_SCOPE, "a", leaf).unwrap();
        let p = t.add_port(leaf, "a", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(a)).unwrap();
        let g = t.add_inst(crate::ROOT_SCOPE, "g", leaf, G).unwrap();
        let pin = t.add_pin(g, "A").unwrap();
        t.connect(pin, Some(a)).unwrap();
        let kept = t.add_module("kept");
        let ka = t.add_net(crate::ROOT_SCOPE, "ka", kept).unwrap();
        let p = t.add_port(kept, "ka", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(ka)).unwrap();
        let l = t
            .add_inst(crate::ROOT_SCOPE, "l", kept, MasterRef::Module(leaf))
            .unwrap();
        let pin = t.add_pin(l, "a").unwrap();
        t.connect(pin, Some(ka)).unwrap();
        let top = t.add_module("top");
        let s = t.add_net(crate::ROOT_SCOPE, "s", top).unwrap();
        for (name, m, port) in [("u1", kept, "ka"), ("u2", leaf, "a")] {
            let u = t
                .add_inst(crate::ROOT_SCOPE, name, top, MasterRef::Module(m))
                .unwrap();
            let pin = t.add_pin(u, port).unwrap();
            t.connect(pin, Some(s)).unwrap();
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    #[test]
    fn an_expanded_scope_is_written_beside_a_kept_module_that_uses_its_module() {
        let mut db = kept_with_shared_leaf();
        block(&mut db, "kept").unwrap();
        let original = db.snapshot().design;
        let r = flatten_db(&mut db).unwrap();
        assert_eq!(r.scopes, 1);
        assert_eq!(r.kept, 1);
        let flat = db.snapshot().design;
        // `leaf` stays: the kept module uses it.
        assert_eq!(live_modules(&flat), ["leaf", "kept", "top"]);
        // Unedited, the written hierarchy has the scope under a name of its own and is the
        // same design otherwise.
        let mut t = db.begin();
        let g = (0..flat.insts.len())
            .find(|&i| *flat.insts.alive.get(i) && flat.inst_name(i) == "u2/g")
            .map(InstId::new)
            .unwrap();
        t.set_master(g, H).unwrap();
        let _ = t.commit("resize");
        let edited = db.snapshot().design;
        let mut back = unflatten_db(&edited).unwrap();
        let h = back.snapshot().design;
        let lines = dump(&h);
        // The kept module and its copy of `leaf` are as they were; the resized cell is in the
        // module of the expanded scope.
        assert_eq!(lines["leaf"], dump(&original)["leaf"]);
        assert_eq!(lines["kept"], dump(&original)["kept"]);
        assert_eq!(
            lines["leaf_1"],
            ["port a Input -> a", "net a", "inst g H A=a",]
        );
        assert_eq!(
            lines["top"],
            ["net s", "inst u1 kept ka=s", "inst u2 leaf_1 a=s"]
        );
        block(&mut back, "kept").unwrap();
        flatten_db(&mut back).unwrap();
        assert_eq!(sorted(&back.snapshot().design), sorted(&edited));
    }

    /// `top` has `u` of `leaf`, whose port `p` is tied to `<const1>` inside.
    fn tied_leaf(top_value: Option<bool>) -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let leaf = t.add_module("leaf");
        let one = t.add_const_net(leaf, true).unwrap();
        let q = t.add_net(crate::ROOT_SCOPE, "q", leaf).unwrap();
        let p = t.add_port(leaf, "p", None, PortDir::Inout).unwrap();
        t.connect_port(p, Some(one)).unwrap();
        let g = t.add_inst(crate::ROOT_SCOPE, "g", leaf, G).unwrap();
        for (pn, net) in [("A", one), ("Z", q)] {
            let pin = t.add_pin(g, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let top = t.add_module("top");
        let n = match top_value {
            Some(v) => t.add_const_net(top, v).unwrap(),
            None => t.add_net(crate::ROOT_SCOPE, "n", top).unwrap(),
        };
        let u = t
            .add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(leaf))
            .unwrap();
        let pin = t.add_pin(u, "p").unwrap();
        t.connect(pin, Some(n)).unwrap();
        let tg = t.add_inst(crate::ROOT_SCOPE, "tg", top, G).unwrap();
        let pin = t.add_pin(tg, "A").unwrap();
        t.connect(pin, Some(n)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    #[test]
    fn constants_and_inout_ports_cross_a_boundary_and_come_back() {
        let mut db = tied_leaf(None);
        let original = db.snapshot().design;
        flatten_db(&mut db).unwrap();
        let flat = db.snapshot().design;
        // The net `n` of the top module is the constant net: its class is tied to 1.
        let c = cells(&flat);
        assert_eq!(pin_net(&c, "u/g", "A"), "<const1>");
        assert_eq!(pin_net(&c, "tg", "A"), "<const1>");
        let h = unflatten(&flat).unwrap();
        assert_eq!(dump(&h), dump(&original));
        assert_eq!(dump(&h)["leaf"][0], "port p Inout -> <const1>");
    }

    #[test]
    fn a_boundary_that_joins_two_constants_is_refused() {
        let mut db = tied_leaf(Some(false));
        let epoch = db.snapshot().epoch;
        let e = flatten_db(&mut db).unwrap_err();
        assert_eq!(
            e,
            DbError::ConstantConflict {
                zero: "<const0>".to_owned(),
                one: "u/<const1>".to_owned()
            }
        );
        let dg = Diagnostic::from(e);
        assert_eq!(dg.code().as_str(), "DB0032");
        assert_eq!(
            dg.message.as_str(),
            "net `<const0>` is tied to 0 and net `u/<const1>` to 1, and a module boundary joins them"
        );
        assert_eq!(db.snapshot().epoch, epoch);
        // The same constant on both sides is fine.
        let mut db = tied_leaf(Some(true));
        assert_eq!(flatten_db(&mut db).unwrap().merged, Vec::<String>::new());
    }

    /// `ft(a, b)` has both ports on one net; `top` has `u` of it between the nets `p` and `q`,
    /// a port `po` on `p` and a port `qo` on `q`.
    fn feedthrough() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let ft = t.add_module("ft");
        let n = t.add_net(crate::ROOT_SCOPE, "n", ft).unwrap();
        for name in ["a", "b"] {
            let p = t.add_port(ft, name, None, PortDir::Inout).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        }
        let top = t.add_module("top");
        let p = t.add_net(crate::ROOT_SCOPE, "p", top).unwrap();
        let q = t.add_net(crate::ROOT_SCOPE, "q", top).unwrap();
        for (name, net) in [("po", p), ("qo", q)] {
            let port = t.add_port(top, name, None, PortDir::Inout).unwrap();
            t.connect_port(port, Some(net)).unwrap();
        }
        let u = t
            .add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(ft))
            .unwrap();
        for (pn, net) in [("a", p), ("b", q)] {
            let pin = t.add_pin(u, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let g = t.add_inst(crate::ROOT_SCOPE, "g", top, G).unwrap();
        let pin = t.add_pin(g, "A").unwrap();
        t.connect(pin, Some(q)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    #[test]
    fn a_feedthrough_merges_top_nets_and_says_which() {
        let mut db = feedthrough();
        let r = flatten_db(&mut db).unwrap();
        assert_eq!(r.merged, ["q"]);
        let note = merged_note(&r.merged);
        assert_eq!(note.code().as_str(), "DB0033");
        assert_eq!(
            note.message.as_str(),
            "1 top net(s) were joined into other nets across a module boundary and have no pin: `q`"
        );
        let flat = db.snapshot().design;
        // Every pin and port moved to `p`; `q` is still a net, with nothing on it.
        let c = cells(&flat);
        assert_eq!(pin_net(&c, "g", "A"), "p");
        let top = flat.top.unwrap();
        let ports: Vec<String> = (0..flat.ports.len())
            .filter(|&i| *flat.ports.alive.get(i) && *flat.ports.module.get(i) == top)
            .map(|i| {
                let n = flat.ports.net_of(PortId::new(i)).unwrap();
                format!(
                    "{}={}",
                    flat.name(*flat.ports.name.get(i)),
                    flat.net_name(n)
                )
            })
            .collect();
        assert_eq!(ports, ["po=p", "qo=p"]);
        let q = (0..flat.nets.len())
            .find(|&n| flat.net_name(n) == "q")
            .unwrap();
        assert!(flat.net_pins().row(q as usize).is_empty(), "q has no pin");
        // The hierarchy still has both nets, and the instance keeps its two pins.
        let lines = dump(&unflatten(&flat).unwrap());
        assert_eq!(
            lines["top"],
            [
                "port po Inout -> p",
                "port qo Inout -> p",
                "net p",
                "net q",
                "inst u ft a=p,b=q",
                "inst g G A=p",
            ]
        );
    }

    /// `top` has `u` of `leaf`; the vector `v` is declared ascending, `[0:2]`, and the cell
    /// has an unconnected pin.
    fn ascending() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let leaf = t.add_module("leaf");
        let mut nets = Vec::new();
        for bit in 0..3 {
            let n = t
                .add_net_bit(crate::ROOT_SCOPE, "v", Some(bit), leaf)
                .unwrap();
            let p = t.add_port(leaf, "v", Some(bit), PortDir::Input).unwrap();
            t.connect_port(p, Some(n)).unwrap();
            nets.push(n);
        }
        t.add_bus(leaf, "v", 0, 2, BusKind::Port).unwrap();
        let g = t.add_inst(crate::ROOT_SCOPE, "g", leaf, G).unwrap();
        let pin = t.add_pin(g, "A").unwrap();
        t.connect(pin, Some(nets[2])).unwrap();
        t.add_pin(g, "Z").unwrap();
        let top = t.add_module("top");
        let mut outer = Vec::new();
        for bit in 0..3 {
            let n = t
                .add_net_bit(crate::ROOT_SCOPE, "w", Some(bit), top)
                .unwrap();
            let p = t.add_port(top, "w", Some(bit), PortDir::Input).unwrap();
            t.connect_port(p, Some(n)).unwrap();
            outer.push(n);
        }
        t.add_bus(top, "w", 0, 2, BusKind::Port).unwrap();
        let u = t
            .add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(leaf))
            .unwrap();
        for (bit, n) in outer.iter().enumerate() {
            let pin = t
                .add_pin_bit(u, "v", Some(i32::try_from(bit).unwrap()))
                .unwrap();
            t.connect(pin, Some(*n)).unwrap();
        }
        t.add_pin(u, "unused").unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    #[test]
    fn ascending_buses_and_unconnected_pins_come_back() {
        let mut db = ascending();
        let original = db.snapshot().design;
        flatten_db(&mut db).unwrap();
        let flat = db.snapshot().design;
        let c = cells(&flat);
        assert_eq!(
            c["u/g"],
            [
                ("A".to_owned(), "w".to_owned()),
                ("Z".to_owned(), "-".to_owned())
            ]
        );
        let h = unflatten(&flat).unwrap();
        assert_eq!(dump(&h), dump(&original));
        assert_eq!(dump(&h)["leaf"][3], "bus v 0 2 port");
    }

    #[test]
    fn a_net_of_another_scope_cannot_be_written_into_a_scope() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        // A net added to the top module and connected to a cell inside `m1`.
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let n = t.add_net(crate::ROOT_SCOPE, "late", top).unwrap();
        let d = t.design().clone();
        let cell = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "m1/c")
            .unwrap();
        t.connect(d.pins_of(InstId::new(cell))[0], Some(n)).unwrap();
        let _ = t.commit("late");
        let e = unflatten(&db.snapshot().design).unwrap_err();
        assert_eq!(
            e,
            DbError::ScopeNetUnnamed {
                cell: "m1/c".to_owned(),
                net: "late".to_owned(),
                scope: "m1".to_owned()
            }
        );
        let dg = Diagnostic::from(e);
        assert_eq!(dg.code().as_str(), "DB0026");
        assert_eq!(
            dg.message.as_str(),
            "cell `m1/c` is on net `late`, which scope `m1` does not name"
        );
    }

    #[test]
    fn unflatten_errors_have_their_codes_and_messages() {
        let mut db = build();
        let e = unflatten(&db.snapshot().design).unwrap_err();
        assert_eq!(e, DbError::NoHierRecord);
        let dg = Diagnostic::from(e);
        assert_eq!(
            (dg.code().as_str(), dg.message.as_str()),
            (
                "DB0025",
                "the design has no recorded hierarchy; run design.flatten first"
            )
        );
        // A crafted record that fails its own checks.
        let mut b = TreeBuilder {
            rooted: true,
            ..TreeBuilder::default()
        };
        let s = b.pool.id("x");
        b.ports.push(HPort {
            inst: 9,
            name: s,
            bit: None,
            dir: 0,
            local: None,
        });
        let mut t = db.begin();
        t.set_extension(Arc::new(HierRecord::default().with_tree(b.finish())))
            .unwrap();
        let _ = t.commit("crafted");
        let e = unflatten(&db.snapshot().design).unwrap_err();
        let dg = Diagnostic::from(e);
        assert_eq!(
            (dg.code().as_str(), dg.message.as_str()),
            (
                "DB0030",
                "hierarchy invariant broken: a row names a scope that is not a scope of the top module"
            )
        );
        // A cell that is an instance of the top module has no module to be written under.
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        t.add_inst(crate::ROOT_SCOPE, "loop", top, MasterRef::Module(top))
            .unwrap();
        let _ = t.commit("loop");
        let e = unflatten(&db.snapshot().design).unwrap_err();
        assert_eq!(
            e,
            DbError::MissingModule {
                cell: "loop".to_owned(),
                module: "top".to_owned()
            }
        );
        let dg = Diagnostic::from(e);
        assert_eq!(dg.code().as_str(), "DB0031");
        assert_eq!(
            dg.message.as_str(),
            "cell `loop` is an instance of module `top`, which the design lacks"
        );
        // The two codes no input reaches are checked for their text.
        let dg = Diagnostic::from(DbError::HierEncode("e".to_owned()));
        assert_eq!(
            (dg.code().as_str(), dg.message.as_str()),
            ("DB0028", "the hierarchy record does not encode: e")
        );
        let dg = Diagnostic::from(DbError::HierTooBig("nets"));
        assert_eq!(
            (dg.code().as_str(), dg.message.as_str()),
            ("DB0029", "the hierarchy has more than 2^32 nets")
        );
    }

    #[test]
    fn an_instance_name_with_a_divider_is_a_path_of_levels_and_comes_back() {
        // An instance `a/b` of the top module and an instance `x/y` inside `mid`, as a netlist
        // with escaped names keeps them.
        let mut db = build();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let (leaf, mid) = (
            module_named(t.design(), "leaf"),
            module_named(t.design(), "mid"),
        );
        t.add_inst(crate::ROOT_SCOPE, "a/b", top, MasterRef::Module(leaf))
            .unwrap();
        t.add_inst(crate::ROOT_SCOPE, "x/y", mid, MasterRef::Module(leaf))
            .unwrap();
        let _ = t.commit("slash");
        let original = db.snapshot().design;
        flatten_db(&mut db).unwrap();
        let flat = db.snapshot().design;
        let names: Vec<String> = cells(&flat).into_keys().collect();
        assert_eq!(
            names,
            [
                "a/b/g", "m0/c", "m0/l0/g", "m0/x/y/g", "m1/c", "m1/l0/g", "m1/x/y/g", "top_g"
            ]
        );
        // The scope of a flat cell is its instance, and the scope keeps the instance name.
        for (cell, scope, name) in [("m1/x/y/g", "m1/x/y", "x/y"), ("a/b/g", "a/b", "a/b")] {
            let i = (0..flat.insts.len())
                .find(|&i| flat.inst_name(i) == cell)
                .unwrap();
            let s = sc(&flat, scope);
            assert_eq!(*flat.insts.scope.get(i), s, "{cell}");
            assert_eq!(flat.inst_local(i), "g");
            assert_eq!(flat.name(flat.scopes.name_of(s).unwrap()), name);
        }
        // The scope names of several levels survive a checkpoint.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.sccp");
        let hash = CheckpointHash::root(b"slash");
        let written = write(&db, hash, "t", craft_api::fact::FactSet::new(), &file).unwrap();
        let mut reg = SectionRegistry::core();
        reg.register(&HIER).unwrap();
        let (loaded, _) = read_owned(&written.file, &reg).unwrap();
        let back = loaded.snapshot().design;
        assert!(flat.content_eq(&back));
        assert_eq!(rec(&flat), rec(&back));
        assert_eq!(
            back.name(back.scopes.name_of(sc(&back, "a/b")).unwrap()),
            "a/b"
        );
        // The way back gives the instances their names again.
        let h = unflatten(&flat).unwrap();
        assert_eq!(sorted(&h), sorted(&original));
    }

    #[test]
    fn the_record_bytes_are_the_golden_bytes() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let bytes = rec(&d).to_bytes().unwrap();
        let mut hex = String::new();
        for b in &bytes {
            write!(hex, "{b:02x}").unwrap();
        }
        assert_eq!(
            hex,
            "0100000000000c02696e036f757401780169016f0174016101790167014105746f705f670163010a00000000010000000101020101010102010300000103000104010201010401020206000001060002070001010700030300000103000304010201010401020406000001060004070001010700080103000100000104010201020002060001030002070001050003030001020003040102010101020406000103000407000105000d000000000000000101020001000002000002000103000000000104010200020001050000050002060000000002070000050003030000020003040102000100030500000a00040600000200040700000a0002010402020003040202000009000208090001000a09000104080900020208090003010b090004040809000500ffffffff0f010102060408090007030b090000"
        );
    }

    /// The scope of an object is its column, never read from its name: a local name that
    /// begins with the path of another scope stays in the scope it was made in.
    #[test]
    fn a_name_that_looks_like_a_path_is_in_the_scope_its_column_says() {
        for (what, add) in [("net", true), ("cell", false)] {
            let mut db = build();
            let mut t = db.begin();
            let d = t.design().clone();
            let mid = (0..d.modules.len())
                .find(|&m| d.name(*d.modules.name.get(m)) == "mid")
                .map(ModuleId::new)
                .unwrap();
            // `mid` has the instance `l0`, so `m0/l0` is a scope of the flat design: a name `l0/q`
            // in `m0` would read as a path through it and is refused, before any change.
            if add {
                t.add_net(crate::ROOT_SCOPE, "l0/q", mid).unwrap();
            } else {
                t.add_inst(crate::ROOT_SCOPE, "l0/q", mid, G).unwrap();
            }
            let _ = t.commit("path-like");
            let e = flatten_db(&mut db).unwrap_err();
            assert_eq!(
                Diagnostic::from(e.clone()).code().as_str(),
                "DB0047",
                "{what}"
            );
            assert!(e.to_string().contains("`l0/q`"), "{what}: {e}");
            // A name that begins like a path that is no scope is read as it is.
            let mut db = build();
            let mut t = db.begin();
            if add {
                t.add_net(crate::ROOT_SCOPE, "zz/q", mid).unwrap();
            } else {
                t.add_inst(crate::ROOT_SCOPE, "zz/q", mid, G).unwrap();
            }
            let _ = t.commit("path-like");
            flatten_db(&mut db).unwrap();
            let d = db.snapshot().design;
            let (m0, l0) = (sc(&d, "m0"), sc(&d, "m0/l0"));
            let (scope, local, flat) = if add {
                let n = (0..d.nets.len())
                    .find(|&n| d.net_name(n) == "m0/zz/q")
                    .unwrap_or_else(|| panic!("no flat {what}"));
                (
                    *d.nets.scope.get(n),
                    d.net_local(n).to_owned(),
                    d.net_name(n),
                )
            } else {
                let i = (0..d.insts.len())
                    .find(|&i| d.inst_name(i) == "m0/zz/q")
                    .unwrap_or_else(|| panic!("no flat {what}"));
                (
                    *d.insts.scope.get(i),
                    d.inst_local(i).to_owned(),
                    d.inst_name(i),
                )
            };
            assert_eq!(flat, "m0/zz/q");
            assert_eq!((scope, local.as_str()), (m0, "zz/q"), "{what}");
            assert_ne!(scope, l0, "{what}: not the scope the text names");
            // And it is written back where it was, under the text it had.
            let back = dump(&unflatten(&d).unwrap());
            assert!(
                back["mid"].iter().any(|l| l.contains("zz/q")),
                "{what}: {back:?}"
            );
        }
    }

    /// `top` has `u1` and `u2` of `blk`. `blk` has the scopes `a` (dissolved, from the module `x`)
    /// and `a/b`, a cell `c0` at its root, `c1` in `a` and `g` in `a/b`, and a net `n` in `a`.
    fn forest() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let blk = t.add_module("blk");
        let info = |state, seq| crate::tables::ScopeInfo {
            module: "x",
            def: "x",
            state,
            before_cells: 0,
            seq,
        };
        let a = t
            .add_scope(crate::ROOT_SCOPE, blk, "a", &info(ScopeState::Dissolved, 0))
            .unwrap();
        let ab = t
            .add_scope(a, blk, "b", &info(ScopeState::Dissolved, 0))
            .unwrap();
        let n = t.add_net(a, "n", blk).unwrap();
        for (scope, name) in [(crate::ROOT_SCOPE, "c0"), (a, "c1"), (ab, "g")] {
            let c = t.add_inst(scope, name, blk, G).unwrap();
            let p = t.add_pin(c, "A").unwrap();
            t.connect(p, Some(n)).unwrap();
        }
        let top = t.add_module("top");
        for name in ["u1", "u2"] {
            t.add_inst(crate::ROOT_SCOPE, name, top, MasterRef::Module(blk))
                .unwrap();
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("forest");
        db
    }

    /// The scopes inside a module are copied under each instance that flatten expands, and the
    /// cells and nets that lay in them lie in the copies.
    #[test]
    fn flatten_copies_the_scopes_inside_a_module_under_each_instance() {
        let mut db = forest();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let tops = TopScopes::of(&d);
        let rows: Vec<(&str, &str, ScopeState)> =
            tops.iter().map(|h| (h.path, h.module, h.state)).collect();
        assert_eq!(
            rows,
            [
                ("", "top", ScopeState::Kept),
                ("u1", "blk", ScopeState::Kept),
                ("u1/a", "x", ScopeState::Dissolved),
                ("u1/a/b", "x", ScopeState::Dissolved),
                ("u2", "blk", ScopeState::Kept),
                ("u2/a", "x", ScopeState::Dissolved),
                ("u2/a/b", "x", ScopeState::Dissolved),
            ]
        );
        // The parent of each copy is the copy of the parent.
        let parents: Vec<(&str, &str)> = tops
            .iter()
            .skip(1)
            .map(|h| (h.path, d.scopes.path_of(h.parent).map_or("", |p| d.name(p))))
            .collect();
        assert_eq!(
            parents,
            [
                ("u1", ""),
                ("u1/a", "u1"),
                ("u1/a/b", "u1/a"),
                ("u2", ""),
                ("u2/a", "u2"),
                ("u2/a/b", "u2/a"),
            ]
        );
        let place = |flat: &str| {
            let i = (0..d.insts.len())
                .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == flat)
                .unwrap_or_else(|| panic!("no cell {flat}"));
            (
                d.scopes
                    .path_of(*d.insts.scope.get(i))
                    .map_or("", |p| d.name(p)),
                d.inst_local(i).to_owned(),
            )
        };
        assert_eq!(place("u1/c0"), ("u1", "c0".to_owned()));
        assert_eq!(place("u1/a/c1"), ("u1/a", "c1".to_owned()));
        assert_eq!(place("u2/a/b/g"), ("u2/a/b", "g".to_owned()));
        // The net of `a` lies in the copy of `a`, under the name `u1/a/n`.
        let n = (0..d.nets.len())
            .find(|&n| d.net_name(n) == "u1/a/n")
            .unwrap();
        assert_eq!(d.net_local(n), "n");
        assert_eq!(
            d.scopes.path_of(*d.nets.scope.get(n)).map(|p| d.name(p)),
            Some("u1/a")
        );
        // The record is about the scopes of the top module and holds no row for the dissolved ones.
        assert_eq!(rec(&d).validate_against(&d), Ok(()));
    }

    /// A copy that `uniquify` makes has a copy of the scopes of its original, and the cells and nets
    /// of the copy lie in them.
    #[test]
    fn uniquify_copies_the_scopes_of_a_module() {
        let mut db = forest();
        let mut t = db.begin();
        crate::uniquify(&mut t).unwrap();
        let _ = t.commit("uniquify");
        let d = db.snapshot().design;
        let owners: Vec<String> = (0..d.scopes.len())
            .map(|i| {
                let id = ScopeId::new(i + 1);
                let owner = d.scopes.owner_of(id).unwrap();
                format!(
                    "{}:{}",
                    d.name(*d.modules.name.get(owner.raw())),
                    d.name(d.scopes.path_of(id).unwrap())
                )
            })
            .collect();
        assert_eq!(owners, ["blk:a", "blk:a/b", "blk_1:a", "blk_1:a/b"]);
        // Every cell of a copy lies in a scope of the tree of its own module.
        for i in 0..d.insts.len() {
            let scope = *d.insts.scope.get(i);
            if *d.insts.alive.get(i) && !scope.is_root() {
                assert_eq!(d.scopes.owner_of(scope), Some(*d.insts.parent.get(i)));
            }
        }
        // And the design flattens as before.
        flatten_db(&mut db).unwrap();
        let flat = db.snapshot().design;
        assert!(
            (0..flat.insts.len()).any(|i| flat.inst_name(i) == "u2/a/b/g"),
            "{:?}",
            (0..flat.insts.len())
                .map(|i| flat.inst_name(i).into_owned())
                .collect::<Vec<_>>()
        );
    }

    /// `blk(i)` has the scope `a` with the cell `c1` on its input `i`, `top` has `u1` of `blk`.
    fn ported_block() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let blk = t.add_module("blk");
        let i = t.add_net(crate::ROOT_SCOPE, "i", blk).unwrap();
        let p = t.add_port(blk, "i", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(i)).unwrap();
        let a = t
            .add_scope(
                crate::ROOT_SCOPE,
                blk,
                "a",
                &crate::tables::ScopeInfo {
                    module: "x",
                    def: "x",
                    state: ScopeState::Dissolved,
                    before_cells: 0,
                    seq: 0,
                },
            )
            .unwrap();
        let c1 = t.add_inst(a, "c1", blk, G).unwrap();
        let pin = t.add_pin(c1, "A").unwrap();
        t.connect(pin, Some(i)).unwrap();
        let top = t.add_module("top");
        let n = t.add_net(crate::ROOT_SCOPE, "in", top).unwrap();
        let u1 = t
            .add_inst(crate::ROOT_SCOPE, "u1", top, MasterRef::Module(blk))
            .unwrap();
        let pin = t.add_pin(u1, "i").unwrap();
        t.connect(pin, Some(n)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("ported");
        db
    }

    /// The sink behind a pin of a block is the cell in the copy of the inside scope: `u1/a/c1`,
    /// not a cell of the scope `u1`.
    #[test]
    fn a_sink_in_an_inside_scope_is_named_by_the_copy_of_that_scope() {
        let mut db = ported_block();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let r = rec(&d);
        let sinks: Vec<String> = r
            .sinks()
            .iter()
            .filter_map(|s| r.sink_cell(&d, s))
            .collect();
        assert_eq!(sinks, ["u1/a/c1"]);
        assert_eq!(r.validate_against(&d), Ok(()));
    }

    /// Instances of a block that lie in scopes of the top (a map that kept two blocks under scopes
    /// `w/m1` and `w/m2`, with no record yet) expand below those scopes, and the names say so.
    #[test]
    fn an_instance_in_a_top_scope_expands_below_that_scope() {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let blk = t.add_module("blk");
        t.add_inst(crate::ROOT_SCOPE, "c", blk, G).unwrap();
        let top = t.add_module("top");
        let info = crate::tables::ScopeInfo::default();
        let w = t.add_scope(crate::ROOT_SCOPE, top, "w", &info).unwrap();
        let m1 = t.add_scope(w, top, "m1", &info).unwrap();
        let m2 = t.add_scope(w, top, "m2", &info).unwrap();
        for scope in [m1, m2] {
            t.add_inst(scope, "s", top, MasterRef::Module(blk)).unwrap();
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("top scopes");
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let names: Vec<String> = (0..d.insts.len())
            .filter(|&i| *d.insts.alive.get(i))
            .map(|i| d.inst_name(i).into_owned())
            .collect();
        assert_eq!(names, ["w/m1/s/c", "w/m2/s/c"]);
        let paths: Vec<&str> = TopScopes::of(&d).iter().map(|h| h.path).collect();
        assert_eq!(
            paths,
            ["", "w", "w/m1", "w/m1/s", "w/m2", "w/m2/s"],
            "{paths:?}"
        );
    }

    /// The top has a cell named like a path into the inside scope `a` of a block that the flatten
    /// expands: the flat name would be that of a cell of the scope.
    #[test]
    fn a_top_cell_that_reads_through_an_inside_scope_is_db0047() {
        let mut db = ported_block();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        t.add_inst(crate::ROOT_SCOPE, "u1/a/z", top, G).unwrap();
        let _ = t.commit("odd");
        let e = flatten_db(&mut db).unwrap_err();
        assert_eq!(
            Diagnostic::from(e.clone()).code().as_str(),
            "DB0047",
            "{e:?}"
        );
        assert!(e.to_string().contains("u1/a/z"), "{e}");
    }

    /// The scopes of the top in preorder, whatever the order of the table: `c` was made before the
    /// child `b` of `a`.
    #[test]
    fn the_scopes_of_the_top_are_listed_in_preorder() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let info = crate::tables::ScopeInfo::default();
        let a = t.add_scope(crate::ROOT_SCOPE, top, "a", &info).unwrap();
        t.add_scope(crate::ROOT_SCOPE, top, "c", &info).unwrap();
        t.add_scope(a, top, "b", &info).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("scopes");
        let d = db.snapshot().design;
        let tops = TopScopes::of(&d);
        let paths: Vec<&str> = tops.iter().map(|h| h.path).collect();
        assert_eq!(paths, ["", "a", "a/b", "c"]);
        assert_eq!(tops.position(ScopeId::new(3)), Some(2));
        assert_eq!(tops.positions()[2], 3);
    }

    /// A record of the top module does not survive another top: the tree goes (the markers stay)
    /// and the checkpoint written next loads.
    #[test]
    fn a_new_top_drops_the_tree_of_the_record() {
        let mut db = ported_block();
        flatten_db(&mut db).unwrap();
        assert!(record_of(&db.snapshot().design).is_some());
        let mut t = db.begin();
        let other = t.add_module("other");
        t.set_top(Some(other)).unwrap();
        let _ = t.commit("top");
        let d = db.snapshot().design;
        assert!(crate::hierarchy::scoped(&d).is_none());
        let dir = tempfile::tempdir().unwrap();
        let written = crate::checkpoint::write(
            &db,
            crate::checkpoint::CheckpointHash::root(b"top"),
            "t",
            craft_api::fact::FactSet::new(),
            &dir.path().join("t.sccp"),
        )
        .unwrap();
        let mut reg = crate::ext::SectionRegistry::core();
        reg.register(&crate::hierarchy::HIER).unwrap();
        let (loaded, _) = crate::checkpoint::read_owned(&written.file, &reg).unwrap();
        assert!(loaded.snapshot().design.content_eq(&d));
    }

    /// The names the definition graph gets are those of the instances of modules (the flat name
    /// from the scope), and a leaf cell keeps its local name: no flat name is built for it.
    #[test]
    fn the_definition_graph_names_module_instances_by_scope_and_leaf_cells_locally() {
        use crate::occurrence::{DesignHier, HierSource};
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let sub = t.add_module("sub");
        let top = t.add_module("top");
        let a = t
            .add_scope(
                crate::ROOT_SCOPE,
                top,
                "a",
                &crate::tables::ScopeInfo::default(),
            )
            .unwrap();
        t.add_inst(a, "c", top, G).unwrap();
        t.add_inst(a, "s", top, MasterRef::Module(sub)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("graph");
        let d = db.snapshot().design;
        let h = DesignHier::new(&d);
        let mut got: Vec<(String, bool)> = h
            .instances(top)
            .into_iter()
            .map(|(n, child)| (n.to_owned(), child.is_some()))
            .collect();
        got.sort();
        assert_eq!(got, [("a/s".to_owned(), true), ("c".to_owned(), false)]);
    }

    /// A shared module that the map kept as a cell in a dissolved scope (`b`) is on a net of
    /// another dissolved scope (`a`): the expand names the net by its flat name inside the top,
    /// the nearest kept scope, and the cell expands below its own scope.
    #[test]
    fn a_cell_in_a_dissolved_scope_on_a_net_of_another_one_expands() {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let blk = t.add_module("blk");
        let i = t.add_net(crate::ROOT_SCOPE, "i", blk).unwrap();
        let p = t.add_port(blk, "i", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(i)).unwrap();
        let c = t.add_inst(crate::ROOT_SCOPE, "c", blk, G).unwrap();
        let pin = t.add_pin(c, "A").unwrap();
        t.connect(pin, Some(i)).unwrap();
        let top = t.add_module("top");
        let dissolved = crate::tables::ScopeInfo {
            module: "x",
            def: "x",
            state: ScopeState::Dissolved,
            before_cells: 0,
            seq: 0,
        };
        let a = t
            .add_scope(crate::ROOT_SCOPE, top, "a", &dissolved)
            .unwrap();
        let b = t
            .add_scope(crate::ROOT_SCOPE, top, "b", &dissolved)
            .unwrap();
        let n = t.add_net(a, "n", top).unwrap();
        let s = t.add_inst(b, "s", top, MasterRef::Module(blk)).unwrap();
        let pin = t.add_pin(s, "i").unwrap();
        t.connect(pin, Some(n)).unwrap();
        t.set_top(Some(top)).unwrap();
        t.set_extension(Arc::new(HierRecord::default().with_scopes_only()))
            .unwrap();
        let _ = t.commit("map");
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let names: Vec<String> = (0..d.insts.len())
            .filter(|&i| *d.insts.alive.get(i))
            .map(|i| d.inst_name(i).into_owned())
            .collect();
        assert_eq!(names, ["b/s/c"]);
        assert_eq!(net_of_pin(&d, "b/s/c", "A").as_deref(), Some("a/n"));
        assert_eq!(rec(&d).validate_against(&d), Ok(()));
    }

    /// The name of the net on pin `pin` of the cell `cell`, `None` for a pin on no net.
    fn net_of_pin(d: &Design, cell: &str, pin: &str) -> Option<String> {
        let Some(i) = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == cell)
            .map(InstId::new)
        else {
            panic!("no cell {cell}");
        };
        let p = d
            .pins_of(i)
            .into_iter()
            .find(|&p| d.name(*d.pins.port.get(p.raw())) == pin)
            .unwrap_or_else(|| panic!("no pin {pin}"));
        d.pins
            .net
            .get(p.raw())
            .map(|n| d.net_name(n.raw()).into_owned())
    }

    /// The nearest kept scope is not the top: the scope `u` (kept, an instance of `outer`) holds
    /// the dissolved scopes `a` and `b`, and a block `blk` cell in `b` on a net of `a`. A second
    /// flatten that expands it names that net inside `u` (as `a/n`) and puts the cell below `u/b`.
    #[test]
    fn a_dissolved_scope_under_a_kept_scope_that_is_not_the_top_expands() {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let blk = t.add_module("blk");
        let i = t.add_net(crate::ROOT_SCOPE, "i", blk).unwrap();
        let p = t.add_port(blk, "i", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(i)).unwrap();
        let c = t.add_inst(crate::ROOT_SCOPE, "c", blk, G).unwrap();
        let pin = t.add_pin(c, "A").unwrap();
        t.connect(pin, Some(i)).unwrap();
        let outer = t.add_module("outer");
        let dissolved = crate::tables::ScopeInfo {
            module: "x",
            def: "x",
            state: ScopeState::Dissolved,
            before_cells: 0,
            seq: 0,
        };
        let a = t
            .add_scope(crate::ROOT_SCOPE, outer, "a", &dissolved)
            .unwrap();
        let b = t
            .add_scope(crate::ROOT_SCOPE, outer, "b", &dissolved)
            .unwrap();
        let n = t.add_net(a, "n", outer).unwrap();
        let s = t.add_inst(b, "s", outer, MasterRef::Module(blk)).unwrap();
        let pin = t.add_pin(s, "i").unwrap();
        t.connect(pin, Some(n)).unwrap();
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(outer))
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("design");
        block(&mut db, "blk").unwrap();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        assert!(
            (0..d.insts.len()).any(|i| *d.insts.alive.get(i) && d.inst_name(i) == "u/b/s"),
            "the block stays one cell below the dissolved scope"
        );
        clear(&mut db);
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        assert_eq!(net_of_pin(&d, "u/b/s/c", "A").as_deref(), Some("u/a/n"));
        assert_eq!(rec(&d).validate_against(&d), Ok(()));
    }

    /// A boundary net of a region that belongs to another module is `DB0030`, never a wrong net
    /// or a panic: the cell `g` of `leaf` has a region that names a net of `mid`.
    #[test]
    fn a_region_that_names_a_net_of_another_module_is_db0030() {
        use crate::dp_region::{ArithKind, ArithRecord, Role};
        let mut db = build();
        let d = db.snapshot().design;
        let g = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "g")
            .map(InstId::new)
            .unwrap();
        let other = (0..d.nets.len())
            .find(|&n| d.net_name(n) == "i")
            .map(NetId::new)
            .unwrap();
        assert_ne!(d.nets.parent.get(other.raw()), d.insts.parent.get(g.raw()));
        let mut t = db.begin();
        let r = t.add_dp_region_with(
            "leaf.add0",
            ArithRecord {
                kind: ArithKind::Add,
                width: 1,
                parent: None,
                arch: 0,
            },
        );
        t.set_dp_ports(r, vec![(Role::Cout, Some(other), false)])
            .unwrap();
        t.set_inst_dp_region(g, Some(r)).unwrap();
        let _ = t.commit("tag");
        let e = flatten_db(&mut db).unwrap_err();
        assert_eq!(Diagnostic::from(e.clone()).code().as_str(), "DB0030");
        assert!(e.to_string().contains("names a boundary net"), "{e}");
    }

    #[test]
    fn parts_eq_compares_the_joined_pieces() {
        assert!(parts_eq(&["a", "/", "b"], "a/b"));
        assert!(!parts_eq(&["a", "/", "b"], "a/bc"));
        assert!(!parts_eq(&["a", "/", "bc"], "a/b"));
        assert!(parts_eq(&["", "", "x"], "x"));
    }

    #[test]
    fn an_empty_instance_name_or_level_has_its_own_code() {
        let mut db = build();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let leaf = {
            let d = t.design().clone();
            (0..d.modules.len())
                .find(|&m| d.name(*d.modules.name.get(m)) == "leaf")
                .map(ModuleId::new)
                .unwrap()
        };
        t.add_inst(crate::ROOT_SCOPE, "", top, MasterRef::Module(leaf))
            .unwrap();
        let _ = t.commit("empty");
        let dg = Diagnostic::from(flatten_db(&mut db).unwrap_err());
        assert_eq!(dg.code().as_str(), "DB0043");
        assert_eq!(
            dg.message.as_str(),
            "instance `` of module `leaf` has an empty name or an empty level in its name"
        );
        // The name of a kept instance that is expanded in a second flatten is a path.
        for name in ["", "a//b", "a/", "/a"] {
            let dg = Diagnostic::from(kept_path("leaf", "", name).unwrap_err());
            assert_eq!(dg.code().as_str(), "DB0043", "{name}");
            assert_eq!(
                dg.message.as_str(),
                format!(
                    "instance `{name}` of module `leaf` has an empty name or an empty level in its name"
                )
            );
        }
        assert_eq!(
            kept_path("leaf", "g[0].u", "v").unwrap().as_flat(),
            "g[0].u/v"
        );
    }

    #[test]
    fn markers_change_without_copying_the_tree() {
        let mut db = build();
        block(&mut db, "leaf").unwrap();
        flatten_db(&mut db).unwrap();
        let before = rec(&db.snapshot().design).clone();
        block(&mut db, "mid").unwrap();
        let after = rec(&db.snapshot().design).clone();
        assert!(after.shares_tree_with(&before));
        assert_eq!(blocks(&after).collect::<Vec<_>>(), ["leaf", "mid"]);
        // No flat net name is stored: only instance paths and local names are strings.
        let strings = before.strings();
        assert!(
            strings.iter().all(|s| s != "m0/t" && s != "m1/t"),
            "{strings:?}"
        );
        let mut sorted: Vec<&String> = strings.iter().collect();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), strings.len(), "a string is stored twice");
    }

    /// `n` kept modules with one cell each, instantiated in `top` with a module `e` that is
    /// expanded, so that the design has a record.
    fn many_kept(n: usize) -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let e = t.add_module("e");
        t.add_inst(crate::ROOT_SCOPE, "g", e, G).unwrap();
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "ue", top, MasterRef::Module(e))
            .unwrap();
        for k in 0..n {
            let m = t.add_module(&format!("k{k}"));
            let net = t.add_net(crate::ROOT_SCOPE, "n", m).unwrap();
            let p = t.add_port(m, "p", None, PortDir::Input).unwrap();
            t.connect_port(p, Some(net)).unwrap();
            let g = t.add_inst(crate::ROOT_SCOPE, "g", m, G).unwrap();
            let pin = t.add_pin(g, "A").unwrap();
            t.connect(pin, Some(net)).unwrap();
            t.add_inst(
                crate::ROOT_SCOPE,
                &format!("u{k}"),
                top,
                MasterRef::Module(m),
            )
            .unwrap();
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    /// `n` instances of `leaf(a, y)`, each between its own two top nets.
    fn many_instances(n: usize) -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let leaf = t.add_module("leaf");
        let a = t.add_net(crate::ROOT_SCOPE, "a", leaf).unwrap();
        let y = t.add_net(crate::ROOT_SCOPE, "y", leaf).unwrap();
        for (name, net, dir) in [("a", a, PortDir::Input), ("y", y, PortDir::Output)] {
            let p = t.add_port(leaf, name, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let g = t.add_inst(crate::ROOT_SCOPE, "g", leaf, G).unwrap();
        for (pn, net) in [("A", a), ("Z", y)] {
            let pin = t.add_pin(g, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let top = t.add_module("top");
        for k in 0..n {
            let u = t
                .add_inst(
                    crate::ROOT_SCOPE,
                    &format!("u{k}"),
                    top,
                    MasterRef::Module(leaf),
                )
                .unwrap();
            for pn in ["a", "y"] {
                let net = t
                    .add_net(crate::ROOT_SCOPE, &format!("{pn}{k}"), top)
                    .unwrap();
                let pin = t.add_pin(u, pn).unwrap();
                t.connect(pin, Some(net)).unwrap();
            }
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    /// `top` has `o` of `outer`, which has `u0` of `inner`; `inner` has the cell `g` and the
    /// net `w` that only it names.
    fn nested() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let inner = t.add_module("inner");
        let w = t.add_net(crate::ROOT_SCOPE, "w", inner).unwrap();
        let g = t.add_inst(crate::ROOT_SCOPE, "g", inner, G).unwrap();
        let p = t.add_pin(g, "A").unwrap();
        t.connect(p, Some(w)).unwrap();
        let outer = t.add_module("outer");
        t.add_inst(crate::ROOT_SCOPE, "u0", outer, MasterRef::Module(inner))
            .unwrap();
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "o", top, MasterRef::Module(outer))
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    /// The first flatten expands `outer` and keeps `inner`; `add` puts something in the top
    /// module; the second flatten expands `inner`, whose names then meet it.
    fn clash(add: impl FnOnce(&mut Txn, ModuleId)) -> Result<Flattened, DbError> {
        let mut db = nested();
        block(&mut db, "inner").unwrap();
        flatten_db(&mut db).unwrap();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        add(&mut t, top);
        let _ = t.commit("add");
        clear(&mut db);
        let epoch = db.snapshot().epoch;
        let r = flatten_db(&mut db);
        if r.is_err() {
            assert_eq!(db.snapshot().epoch, epoch, "nothing changed");
        }
        r
    }

    #[test]
    fn two_flat_nets_with_one_name_are_refused() {
        let err = clash(|t, top| {
            t.add_net(sc(t.design(), "o"), "u0/w", top).unwrap();
        })
        .unwrap_err();
        // The name `u0/w` in `o` reads as a path through the scope `o/u0` the flatten makes:
        // the check before the first change refuses it, before the two names are compared.
        assert_eq!(
            err.to_string(),
            "net `u0/w` in `o` has the flat name `o/u0/w`, which reads as a path into the scope `o/u0`"
        );
    }

    #[test]
    fn a_net_that_reads_through_the_scope_of_an_expanded_cell_is_refused_even_for_another_bit() {
        // The bits make the flat names differ, but the name `u0/w` in `o` still reads as a path
        // through the scope `o/u0` that the second flatten makes.
        let err = clash(|t, top| {
            t.add_net_bit(sc(t.design(), "o"), "u0/w", Some(3), top)
                .unwrap();
        })
        .unwrap_err();
        assert_eq!(Diagnostic::from(err.clone()).code().as_str(), "DB0047");
        // The message is the one of the check before the first change (`clash` has already
        // asserted that the epoch is the same).
        assert!(
            err.to_string()
                .starts_with("net `u0/w` in `o` has the flat name `o/u0/w`, which reads as a path"),
            "{err}"
        );
    }

    #[test]
    fn two_flat_cells_with_one_name_are_refused() {
        let err = clash(|t, top| {
            t.add_inst(sc(t.design(), "o"), "u0/g", top, G).unwrap();
        })
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "cell `u0/g` in `o` has the flat name `o/u0/g`, which reads as a path into the scope `o/u0`"
        );
    }

    #[test]
    fn name_hash_reads_the_joined_text_and_the_bit() {
        let path = |t: &str| HierPath::parse(Form::Flat, t).unwrap();
        let root = HierPath::root();
        let root = root.as_flat();
        assert_eq!(
            name_hash(path("a/b").as_flat(), "c", None),
            name_hash(path("a").as_flat(), "b/c", None)
        );
        assert_eq!(
            name_hash(root, "a/b/c", Some(3)),
            name_hash(path("a").as_flat(), "b/c", Some(3))
        );
        assert_ne!(
            name_hash(root, "a/b/c", None),
            name_hash(root, "a/b/d", None)
        );
        assert_ne!(name_hash(root, "n", None), name_hash(root, "n", Some(0)));
        assert_ne!(name_hash(root, "n", Some(1)), name_hash(root, "n", Some(2)));
    }

    #[test]
    fn the_record_grows_with_the_scopes_and_not_with_the_flat_net_names() {
        // One cell and four net rows (two of the top module, two of the scope) per instance.
        let sizes: Vec<usize> = [1000_usize, 2000]
            .into_iter()
            .map(|n| {
                let mut db = many_instances(n);
                flatten_db(&mut db).unwrap();
                let bytes = rec(&db.snapshot().design).to_bytes().unwrap().len();
                eprintln!("{n} instances: {bytes} bytes, {} per instance", bytes / n);
                bytes
            })
            .collect();
        // Linear: the bytes per instance are the same at 1000 and 2000 instances to a few
        // bytes (the longer names of the larger design); the two pins of a scope have a sink row each,
        // which names the scope, the local cell and the pin, not the flat name of the cell.
        let (per1, per2) = (sizes[0] / 1000, sizes[1] / 2000);
        assert!(per1.abs_diff(per2) <= 4, "{sizes:?}");
        assert!(per2 <= 112, "{per2} bytes per instance");
    }

    /// A runner on four threads that take the indices in turns, the last first: the schedule
    /// differs from the serial one, the result must not.
    fn threaded(n: usize, f: &(dyn Fn(usize) -> Vec<Sink> + Sync)) -> Vec<Vec<Sink>> {
        let mut parts: Vec<Vec<(usize, Vec<Sink>)>> = Vec::new();
        #[allow(clippy::disallowed_methods, reason = "a test of the schedule")]
        std::thread::scope(|sc| {
            let hands: Vec<_> = (0..4)
                .map(|w| {
                    sc.spawn(move || {
                        (0..n)
                            .rev()
                            .filter(|i| i % 4 == w)
                            .map(|i| (i, f(i)))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            parts.extend(hands.into_iter().map(|h| h.join().unwrap()));
        });
        let mut all: Vec<_> = parts.into_iter().flatten().collect();
        all.sort_by_key(|x| x.0);
        all.into_iter().map(|x| x.1).collect()
    }

    /// The record is the same bytes whether the walks run on one thread or on several, in a
    /// first flatten and in a second one that expands a kept block.
    #[test]
    fn the_sinks_are_the_same_at_any_thread_count() {
        let run = |walk: hier_walk::MapRange<'_>| {
            let mut out = Vec::new();
            let flat = |db: &mut Db| {
                let mut t = db.begin();
                flatten_with(&mut t, &Probe::off(), walk).unwrap();
                let _ = t.commit("flatten");
                let r = rec(&db.snapshot().design).clone();
                assert!(r.sinks().len() > 1);
                section_bytes(&r)
            };
            // Many scopes in one flatten.
            let mut db = many_instances(600);
            out.push(flat(&mut db));
            assert!(rec(&db.snapshot().design).sinks().len() >= 600);
            // A kept block that a second flatten expands.
            let mut db = build();
            block(&mut db, "leaf").unwrap();
            out.push(flat(&mut db));
            clear(&mut db);
            out.push(flat(&mut db));
            out
        };
        assert_eq!(run(&hier_walk::serial), run(&threaded));
    }

    fn table_rows(d: &Design) -> u64 {
        u64::from(d.modules.len() + d.insts.len() + d.nets.len() + d.ports.len() + d.buses.len())
    }

    #[test]
    fn flatten_and_unflatten_scan_each_table_once_whatever_the_number_of_kept_modules() {
        let mut db = many_kept(300);
        for k in 0..300 {
            block(&mut db, &format!("k{k}")).unwrap();
        }
        let total = table_rows(&db.snapshot().design);
        let scan = Probe::counting();
        let mut t = db.begin();
        let r = flatten_counted(&mut t, &scan).unwrap();
        let _ = t.commit("flatten");
        assert_eq!(r.scopes, 1);
        let for_flatten = scan.get();
        // The index (every table once) and two passes over the modules, nothing per module. The
        // probe counts: the pass over the modules is at least one scan of them.
        assert!(
            for_flatten >= 300,
            "{for_flatten}: the probe counted nothing"
        );
        assert!(for_flatten <= 2 * total, "{for_flatten} rows of {total}");
        let flat = db.snapshot().design;
        let total = table_rows(&flat);
        let scan = Probe::counting();
        let h = unflatten_db_counted(&flat, &scan)
            .unwrap()
            .snapshot()
            .design;
        let for_unflatten = scan.get();
        assert!(for_unflatten > 0, "the probe counted nothing");
        assert!(
            for_unflatten <= 2 * total,
            "{for_unflatten} rows of {total}"
        );
        assert_eq!(live_modules(&h).len(), 302);
    }

    /// The guarded set is computed with one pass over the instances and the modules, whatever
    /// the number of kept modules, and with none when no block is marked.
    #[test]
    fn the_guarded_set_scans_each_table_once_and_not_at_all_without_a_block() {
        let mut db = many_kept(300);
        let d = db.snapshot().design;
        let scan = Probe::counting();
        assert!(
            guard_update_counted(&d, &record_of(&d).cloned().unwrap_or_default(), &scan).is_none()
        );
        assert_eq!(scan.get(), 0, "a design with no block is not scanned");
        for k in 0..300 {
            block(&mut db, &format!("k{k}")).unwrap();
        }
        let d = db.snapshot().design;
        let total = table_rows(&d);
        let scan = Probe::counting();
        // The guarded set of the record as it stands is the one it holds: nothing to replace.
        assert!(guard_update_counted(&d, rec(&d), &scan).is_none());
        let rows = scan.get();
        assert!(rows >= 300, "{rows}: the probe counted nothing");
        assert!(rows <= 2 * total, "{rows} rows of {total}");
    }

    /// Every row of the record names, by its derived flat key, a net the flat design has.
    fn assert_flat_keys_name_real_nets(d: &Design) {
        let r = rec(d);
        let top = d.top.unwrap();
        let live: Vec<(String, Option<i32>)> = (0..d.nets.len())
            .filter(|&n| *d.nets.alive.get(n) && *d.nets.parent.get(n) == top)
            .map(|n| (d.net_name(n).into_owned(), d.nets.bit_of(NetId::new(n))))
            .collect();
        assert_ne!(r.nets().len(), 0);
        for row in 0..r.nets().len() {
            let key = r.flat_key(d, row);
            assert!(
                live.contains(&key),
                "row {row}: {key:?} is no net of the flat design"
            );
        }
    }

    #[test]
    fn derived_flat_keys_name_real_nets_also_after_a_second_flatten_and_with_constants() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        assert_flat_keys_name_real_nets(&db.snapshot().design);
        let mut db = build();
        block(&mut db, "leaf").unwrap();
        flatten_db(&mut db).unwrap();
        clear(&mut db);
        flatten_db(&mut db).unwrap();
        assert_flat_keys_name_real_nets(&db.snapshot().design);
        let mut db = tied_leaf(None);
        flatten_db(&mut db).unwrap();
        assert_flat_keys_name_real_nets(&db.snapshot().design);
        let mut db = ascending();
        flatten_db(&mut db).unwrap();
        assert_flat_keys_name_real_nets(&db.snapshot().design);
    }

    /// `blk(p)` has `k` of `leaf` on its port and on its own net `n5`; `top` has `u1` of
    /// `blk` on the net `s`, and its own net `n5`.
    fn inner_n5() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let leaf = t.add_module("leaf");
        let a = t.add_net(crate::ROOT_SCOPE, "a", leaf).unwrap();
        let y = t.add_net(crate::ROOT_SCOPE, "y", leaf).unwrap();
        for (n, net, dir) in [("a", a, PortDir::Input), ("y", y, PortDir::Output)] {
            let p = t.add_port(leaf, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let g = t.add_inst(crate::ROOT_SCOPE, "g", leaf, G).unwrap();
        for (pn, net) in [("A", a), ("Z", y)] {
            let pin = t.add_pin(g, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let blk = t.add_module("blk");
        let p = t.add_net(crate::ROOT_SCOPE, "p", blk).unwrap();
        let n5 = t.add_net(crate::ROOT_SCOPE, "n5", blk).unwrap();
        let port = t.add_port(blk, "p", None, PortDir::Input).unwrap();
        t.connect_port(port, Some(p)).unwrap();
        let k = t
            .add_inst(crate::ROOT_SCOPE, "k", blk, MasterRef::Module(leaf))
            .unwrap();
        for (pn, net) in [("a", p), ("y", n5)] {
            let pin = t.add_pin(k, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let top = t.add_module("top");
        let s = t.add_net(crate::ROOT_SCOPE, "s", top).unwrap();
        let tn5 = t.add_net(crate::ROOT_SCOPE, "n5", top).unwrap();
        let u1 = t
            .add_inst(crate::ROOT_SCOPE, "u1", top, MasterRef::Module(blk))
            .unwrap();
        let pin = t.add_pin(u1, "p").unwrap();
        t.connect(pin, Some(s)).unwrap();
        let tg = t.add_inst(crate::ROOT_SCOPE, "tg", top, G).unwrap();
        let pin = t.add_pin(tg, "A").unwrap();
        t.connect(pin, Some(tn5)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    /// The pin `a` of the cell `u1/k` of the flat design of [`inner_n5`] moved onto `net`.
    fn move_k_onto(db: &mut Db, net: &str, create: bool) {
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let n = if create {
            let (above, local) = net.rsplit_once('/').unwrap();
            t.add_net(sc(t.design(), above), local, top).unwrap()
        } else {
            let d = t.design().clone();
            (0..d.nets.len())
                .find(|&n| *d.nets.alive.get(n) && d.net_name(n) == net)
                .map(NetId::new)
                .unwrap()
        };
        let d = t.design().clone();
        let k = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "u1/k")
            .map(InstId::new)
            .unwrap();
        let pin = d.pins_of(k)[0];
        t.connect(pin, Some(n)).unwrap();
        let _ = t.commit("move");
    }

    #[test]
    fn a_second_flatten_does_not_put_a_cell_on_a_net_the_scope_has_by_the_same_name() {
        let mut db = inner_n5();
        block(&mut db, "leaf").unwrap();
        flatten_db(&mut db).unwrap();
        // The top net `n5` is not the net `n5` inside `u1` (flat name `u1/n5`).
        move_k_onto(&mut db, "n5", false);
        clear(&mut db);
        let epoch = db.snapshot().epoch;
        let e = flatten_db(&mut db).unwrap_err();
        assert_eq!(
            e,
            DbError::ScopeNetUnnamed {
                cell: "u1/k".to_owned(),
                net: "n5".to_owned(),
                scope: "u1".to_owned()
            }
        );
        assert_eq!(
            Diagnostic::from(e).message,
            "cell `u1/k` is on net `n5`, which scope `u1` does not name"
        );
        assert_eq!(db.snapshot().epoch, epoch);
    }

    #[test]
    fn a_net_added_to_a_scope_gets_its_local_name_in_a_second_flatten() {
        let mut db = inner_n5();
        block(&mut db, "leaf").unwrap();
        flatten_db(&mut db).unwrap();
        move_k_onto(&mut db, "u1/w", true);
        clear(&mut db);
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let r = rec(&d);
        let pins: Vec<(String, String)> = r
            .pins()
            .iter()
            .filter(|p| sc_path(&d, p.inst) == "u1/k")
            .map(|p| {
                (
                    r.str(p.name).to_owned(),
                    p.local.map_or("-".to_owned(), |l| r.str(l.0).to_owned()),
                )
            })
            .collect();
        assert_eq!(
            pins,
            [
                ("a".to_owned(), "w".to_owned()),
                ("y".to_owned(), "n5".to_owned())
            ]
        );
        let lines = dump(&unflatten(&d).unwrap());
        assert_eq!(
            lines["blk"],
            [
                "port p Input -> p",
                "net p",
                "net n5",
                "net w",
                "inst k leaf a=w,y=n5"
            ]
        );
    }

    /// `mid` has `l0` of `leaf`, then `m2` of `inner`, then a cell `c`; `top` has `u` of `mid`.
    fn ordered() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let leaf = t.add_module("leaf");
        let a = t.add_net(crate::ROOT_SCOPE, "a", leaf).unwrap();
        let y = t.add_net(crate::ROOT_SCOPE, "y", leaf).unwrap();
        for (n, net, dir) in [("a", a, PortDir::Input), ("y", y, PortDir::Output)] {
            let p = t.add_port(leaf, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let g = t.add_inst(crate::ROOT_SCOPE, "g", leaf, G).unwrap();
        for (pn, net) in [("A", a), ("Z", y)] {
            let pin = t.add_pin(g, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let inner = t.add_module("inner");
        let x = t.add_net(crate::ROOT_SCOPE, "x", inner).unwrap();
        let p = t.add_port(inner, "x", None, PortDir::Inout).unwrap();
        t.connect_port(p, Some(x)).unwrap();
        let h = t.add_inst(crate::ROOT_SCOPE, "h", inner, G).unwrap();
        let pin = t.add_pin(h, "A").unwrap();
        t.connect(pin, Some(x)).unwrap();
        let mid = t.add_module("mid");
        let mp = t.add_net(crate::ROOT_SCOPE, "p", mid).unwrap();
        let mq = t.add_net(crate::ROOT_SCOPE, "q", mid).unwrap();
        for (n, net) in [("p", mp), ("q", mq)] {
            let port = t.add_port(mid, n, None, PortDir::Inout).unwrap();
            t.connect_port(port, Some(net)).unwrap();
        }
        let l0 = t
            .add_inst(crate::ROOT_SCOPE, "l0", mid, MasterRef::Module(leaf))
            .unwrap();
        for (pn, net) in [("a", mp), ("y", mq)] {
            let pin = t.add_pin(l0, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let m2 = t
            .add_inst(crate::ROOT_SCOPE, "m2", mid, MasterRef::Module(inner))
            .unwrap();
        let pin = t.add_pin(m2, "x").unwrap();
        t.connect(pin, Some(mq)).unwrap();
        let c = t.add_inst(crate::ROOT_SCOPE, "c", mid, G).unwrap();
        for (pn, net) in [("A", mp), ("Z", mq)] {
            let pin = t.add_pin(c, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let top = t.add_module("top");
        let s = t.add_net(crate::ROOT_SCOPE, "s", top).unwrap();
        let tt = t.add_net(crate::ROOT_SCOPE, "t", top).unwrap();
        let u = t
            .add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(mid))
            .unwrap();
        for (pn, net) in [("p", s), ("q", tt)] {
            let pin = t.add_pin(u, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    #[test]
    fn a_second_flatten_keeps_the_order_of_a_kept_cell_and_the_instances_after_it() {
        let original = ordered().snapshot().design;
        let mut db = ordered();
        block(&mut db, "leaf").unwrap();
        flatten_db(&mut db).unwrap();
        clear(&mut db);
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        assert_eq!(dump(&unflatten(&d).unwrap()), dump(&original));
        assert_eq!(dump(&original)["mid"].last().unwrap(), "inst c G A=p,Z=q");
    }

    #[test]
    fn a_second_flatten_after_an_edit_between_the_two_keeps_the_order() {
        let mut db = ordered();
        block(&mut db, "leaf").unwrap();
        flatten_db(&mut db).unwrap();
        // A buffer and its net inside `u`, then the kept cell is expanded.
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let w = t.add_net(sc(t.design(), "u"), "w", top).unwrap();
        let d = t.design().clone();
        let q = (0..d.nets.len())
            .find(|&n| *d.nets.alive.get(n) && d.net_name(n) == "t")
            .map(NetId::new)
            .unwrap();
        let buf = t.add_inst(sc(&d, "u"), "buf", top, G).unwrap();
        for (pn, net) in [("A", q), ("Z", w)] {
            let pin = t.add_pin(buf, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let _ = t.commit("edit");
        clear(&mut db);
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let lines = dump(&unflatten(&d).unwrap());
        assert_eq!(
            lines["mid"],
            [
                "port p Inout -> p",
                "port q Inout -> q",
                "net p",
                "net q",
                "net w",
                "inst l0 leaf a=p,y=q",
                "inst m2 inner x=q",
                "inst c G A=p,Z=q",
                "inst buf G A=q,Z=w",
            ]
        );
    }

    /// `top` has `a` and `b` of `leaf`, and `c` of the user's module `leaf_1`.
    fn user_leaf_1() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let mut mods = Vec::new();
        for (name, master) in [("leaf", G), ("leaf_1", H)] {
            let m = t.add_module(name);
            t.add_inst(crate::ROOT_SCOPE, "g", m, master).unwrap();
            mods.push(m);
        }
        let top = t.add_module("top");
        for (name, m) in [("a", mods[0]), ("b", mods[0]), ("c", mods[1])] {
            t.add_inst(crate::ROOT_SCOPE, name, top, MasterRef::Module(m))
                .unwrap();
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        db
    }

    /// The name `leaf_1` is a link of the record, though no module has it: a copy made for
    /// `b` is `leaf_2`, never a name that an older link already gives to another module.
    #[test]
    fn a_copy_never_takes_the_name_of_a_link() {
        let mut db = user_leaf_1();
        // The user's `leaf_1` is gone from the design; the record still has it as a set of `leaf`.
        let mut t = db.begin();
        let c = (0..t.design().insts.len())
            .find(|&i| t.design().inst_name(i) == "c")
            .map(InstId::new)
            .unwrap();
        t.delete_inst(c).unwrap();
        let ids: Vec<ModuleId> = (0..t.design().modules.len())
            .filter(|&m| t.design().name(*t.design().modules.name.get(m)) == "leaf_1")
            .map(ModuleId::new)
            .collect();
        t.delete_modules(&ids).unwrap();
        let _ = t.commit("drop the user's leaf_1");
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let b = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "b/g")
            .map(InstId::new)
            .unwrap();
        let mut t = db.begin();
        t.set_master(b, H).unwrap();
        let with_link =
            rec(t.design()).with_parameter_sets(&[("leaf_1".to_owned(), "leaf".to_owned())]);
        t.set_extension(Arc::new(with_link)).unwrap();
        let _ = t.commit("resize and link");
        let lines = dump(&unflatten(&db.snapshot().design).unwrap());
        assert!(!lines.contains_key("leaf_1"), "{:?}", lines.keys());
        assert_eq!(lines["leaf_2"], ["inst g H "]);
        assert_eq!(lines["top"], ["inst a leaf ", "inst b leaf_2 "]);
    }

    #[test]
    fn a_copy_never_takes_the_name_of_a_module_of_the_design() {
        let mut db = user_leaf_1();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let b = (0..d.insts.len())
            .find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == "b/g")
            .map(InstId::new)
            .unwrap();
        let mut t = db.begin();
        t.set_master(b, H).unwrap();
        let _ = t.commit("resize");
        let lines = dump(&unflatten(&db.snapshot().design).unwrap());
        // The user's `leaf_1` is as it was; the copy for `b` is `leaf_2`.
        assert_eq!(lines["leaf"], ["inst g G "]);
        assert_eq!(lines["leaf_1"], ["inst g H "]);
        assert_eq!(lines["leaf_2"], ["inst g H "]);
        assert_eq!(
            lines["top"],
            ["inst a leaf ", "inst b leaf_2 ", "inst c leaf_1 "]
        );
    }

    #[test]
    fn a_port_of_the_top_on_a_net_of_a_block_is_refused_with_its_own_code() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let d = t.design().clone();
        let inner = (0..d.nets.len())
            .find(|&n| *d.nets.alive.get(n) && d.net_name(n) == "m1/t")
            .map(NetId::new)
            .unwrap();
        let p = t.add_port(top, "px", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(inner)).unwrap();
        let _ = t.commit("port");
        let e = unflatten(&db.snapshot().design).unwrap_err();
        assert_eq!(
            e,
            DbError::TopPortNetUnnamed {
                port: "px".to_owned(),
                net: "m1/t".to_owned()
            }
        );
        let dg = Diagnostic::from(e);
        assert_eq!(dg.code().as_str(), "DB0034");
        assert_eq!(
            dg.message,
            "port `px` of the top module is on net `m1/t`, which the top module does not name"
        );
    }

    #[test]
    fn a_scalar_named_like_a_bus_bit_is_not_that_bit() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        // `m0` gets a scalar net `a[1]`, `m1` gets bit 1 of the bus `a`: the scopes differ.
        let mut t = db.begin();
        let top = t.design().top.unwrap();
        let (m0, m1) = (sc(t.design(), "m0"), sc(t.design(), "m1"));
        t.add_net(m0, "a[1]", top).unwrap();
        t.add_net_bit(m1, "a", Some(1), top).unwrap();
        let _ = t.commit("nets");
        let h = unflatten(&db.snapshot().design).unwrap();
        assert_eq!(live_modules(&h), ["top", "mid", "leaf", "mid_1"]);
        let lines = dump(&h);
        assert!(lines["mid"].contains(&"net a[1]".to_owned()));
        assert!(lines["mid_1"].contains(&"net a#1".to_owned()));
    }

    /// The lines of every live module, in the order of the tables.
    fn dump(d: &Design) -> BTreeMap<String, Vec<String>> {
        crate::view::view(d, crate::view::ViewOpts::default())
    }

    /// The same, sorted, for designs whose rows are in another order.
    fn sorted(d: &Design) -> BTreeMap<String, Vec<String>> {
        crate::view::view(
            d,
            crate::view::ViewOpts {
                sorted: true,
                connected_only: false,
            },
        )
    }

    /// The sinks of each pin of the record as `scope/port[bit]` to sorted `cell/pin` texts (a
    /// port of the top module is `port NAME`).
    fn sink_map(d: &Design) -> BTreeMap<String, Vec<String>> {
        let r = rec(d);
        let mut out = BTreeMap::new();
        for (row, p) in (0_u32..).zip(r.pins()) {
            let scope = sc_path(d, p.inst);
            let bit = p.bit.map_or(String::new(), |b| format!("[{b}]"));
            let mut sinks: Vec<String> = r
                .sinks_of(row)
                .iter()
                .map(|k| match r.sink_cell(d, k) {
                    None => {
                        let bit = k.bit.map_or(String::new(), |b| format!("[{b}]"));
                        format!("port {}{bit}", r.str(k.name))
                    }
                    Some(cell) => format!("{cell}/{}", r.str(k.name)),
                })
                .collect();
            sinks.sort();
            out.insert(format!("{scope}/{}{bit}", r.str(p.name)), sinks);
        }
        out
    }

    /// The flat path of scope number `id`.
    fn sc_path(d: &Design, id: u32) -> &str {
        crate::hierarchy::scope_path(d, id).unwrap()
    }

    fn texts(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The sinks behind a pin are what the hierarchy reaches from the border: below an input,
    /// beyond an output (the cells and the inputs of the instances on its net, then what the
    /// parent reaches through its own ports, then the ports of the top module).
    #[test]
    fn the_record_lists_the_sinks_behind_each_pin() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let m = sink_map(&db.snapshot().design);
        assert_eq!(m["m0/i"], texts(&["m0/l0/g/A"]));
        assert_eq!(m["m0/o[1]"], texts(&["m1/l0/g/A", "top_g/A"]));
        assert_eq!(m["m1/i"], texts(&["m1/l0/g/A"]));
        assert_eq!(m["m1/o[1]"], texts(&["port out[1]"]));
        // The bit of a port is a field of the row and not part of its name, and a cell is its
        // scope and its local name.
        let d = db.snapshot().design;
        let r = rec(&d);
        let port: Vec<_> = r.sinks().iter().filter(|k| k.cell == NONE).collect();
        assert_eq!(port.len(), 1);
        assert_eq!((r.str(port[0].name), port[0].bit), ("out", Some(1)));
        let cell = r.sinks().iter().find(|k| k.cell != NONE).unwrap();
        assert_eq!(
            r.sink_cell(&d, cell).unwrap(),
            format!("{}/{}", sc_path(&d, cell.scope), r.str(cell.cell)).trim_start_matches('/')
        );
        assert!(!r.str(cell.cell).contains('/'));
        assert_eq!(m["m0/l0/a"], texts(&["m0/l0/g/A"]));
        assert_eq!(m["m0/l0/y"], texts(&["m0/c/A"]));
        assert_eq!(m["m1/l0/y"], texts(&["m1/c/A"]));
        assert_eq!(m.len(), 8, "{m:?}");
    }

    /// Two output ports of a scope on one net: the sinks behind one are not those behind the
    /// other, though the flat net joins them.
    #[test]
    fn two_ports_of_a_scope_on_one_net_have_their_own_sinks() {
        let mut db = Db::new();
        let mut t = db.begin();
        load_libs(&mut t);
        let sub = t.add_module("sub");
        let (m, y) = (
            t.add_net(crate::ROOT_SCOPE, "m", sub).unwrap(),
            t.add_net(crate::ROOT_SCOPE, "y", sub).unwrap(),
        );
        let pin = t.add_port(sub, "in", None, PortDir::Input).unwrap();
        t.connect_port(pin, Some(m)).unwrap();
        for n in ["p", "q"] {
            let port = t.add_port(sub, n, None, PortDir::Output).unwrap();
            t.connect_port(port, Some(y)).unwrap();
        }
        let c = t.add_inst(crate::ROOT_SCOPE, "c", sub, G).unwrap();
        for (pn, net) in [("A", m), ("Z", y)] {
            let pin = t.add_pin(c, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let top = t.add_module("top");
        let nets: Vec<_> = ["a", "np", "nq"]
            .iter()
            .map(|n| t.add_net(crate::ROOT_SCOPE, n, top).unwrap())
            .collect();
        let u = t
            .add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(sub))
            .unwrap();
        for (pn, net) in [("in", nets[0]), ("p", nets[1]), ("q", nets[2])] {
            let pin = t.add_pin(u, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        for (name, net) in [("gp", nets[1]), ("gq", nets[2])] {
            let g = t.add_inst(crate::ROOT_SCOPE, name, top, G).unwrap();
            let pin = t.add_pin(g, "A").unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("build");
        flatten_db(&mut db).unwrap();
        let m = sink_map(&db.snapshot().design);
        assert_eq!(m["u/in"], texts(&["u/c/A"]));
        assert_eq!(m["u/p"], texts(&["gp/A"]));
        assert_eq!(m["u/q"], texts(&["gq/A"]));
    }

    /// A kept block that a later flatten expands: what was behind a pin is the block instance
    /// pin, and becomes the pins below it.
    #[test]
    fn a_second_flatten_puts_the_pins_below_an_expanded_sink() {
        let mut db = build();
        block(&mut db, "leaf").unwrap();
        flatten_db(&mut db).unwrap();
        let m = sink_map(&db.snapshot().design);
        assert_eq!(m["m0/i"], texts(&["m0/l0/a"]));
        assert_eq!(m["m0/o[1]"], texts(&["m1/l0/a", "top_g/A"]));
        clear(&mut db);
        flatten_db(&mut db).unwrap();
        let m = sink_map(&db.snapshot().design);
        assert_eq!(m["m0/i"], texts(&["m0/l0/g/A"]));
        assert_eq!(m["m0/o[1]"], texts(&["m1/l0/g/A", "top_g/A"]));
        assert_eq!(m["m1/i"], texts(&["m1/l0/g/A"]));
        // A cell that the first flatten made is named by its scope and local name in the
        // second, never by its flat name.
        assert_eq!(m["m0/l0/y"], texts(&["m0/c/A"]));
        let d = db.snapshot().design;
        let r = rec(&d);
        assert!(
            r.sinks()
                .iter()
                .all(|k| k.cell == NONE || !r.str(k.cell).contains('/'))
        );
        let c = r
            .sinks()
            .iter()
            .find(|k| r.sink_cell(&d, k).as_deref() == Some("m0/c"))
            .unwrap();
        assert_eq!((sc_path(&d, c.scope), r.str(c.cell)), ("m0", "c"));
    }

    #[test]
    fn crafted_sink_rows_are_rejected() {
        let mut db = build();
        flatten_db(&mut db).unwrap();
        let d = db.snapshot().design;
        let r = rec(&d);
        let with = |f: &dyn Fn(&mut TreeBuilder)| {
            let mut b = TreeBuilder::from_tree(r.tree());
            f(&mut b);
            r.with_tree(b.finish()).validate().unwrap_err()
        };
        assert_eq!(
            with(&|b| b.sinks[0].pin = 9999),
            "a sink is out of range".to_owned()
        );
        assert_eq!(
            with(&|b| b.sinks[0].name = 99_999),
            "a sink is out of range".to_owned()
        );
        assert_eq!(
            with(&|b| b.sinks.swap(0, 1)),
            "the sinks are not sorted and unique".to_owned()
        );
        assert_eq!(
            with(&|b| {
                let first = b.sinks[0];
                b.sinks.insert(0, first);
            }),
            "the sinks are not sorted and unique".to_owned()
        );
    }

    /// A parameter-set link survives a checkpoint, and the bytes are canonical.
    #[test]
    fn a_parameter_set_link_survives_a_checkpoint() {
        let mut db = Db::new();
        let mut t = db.begin();
        let record = HierRecord::default()
            .with_parameter_sets(&[("leaf_1".to_owned(), "leaf".to_owned())])
            .with_origins(&[("leaf_2".to_owned(), "leaf".to_owned())]);
        t.set_extension(Arc::new(record)).unwrap();
        let _ = t.commit("record");
        let dir = tempfile::tempdir().unwrap();
        let hash = CheckpointHash::root(b"sets");
        let a = dir.path().join("a1843-a.sccp");
        let written = write(&db, hash, "t", craft_api::fact::FactSet::new(), &a).unwrap();
        let mut reg = SectionRegistry::core();
        reg.register(&HIER).unwrap();
        let (loaded, _) = read_owned(&written.file, &reg).unwrap();
        let d = loaded.snapshot().design;
        let r = rec(&d);
        assert_eq!(r.parameter_sets(), [("leaf_1", "leaf")]);
        assert_eq!(r.origins(), [("leaf_2", "leaf")]);
        assert_eq!(r.definition("leaf_1"), "leaf");
        assert_eq!(r.content_origin("leaf_1"), "leaf_1");
        let b = dir.path().join("a1843-b.sccp");
        write(&loaded, hash, "t", craft_api::fact::FactSet::new(), &b).unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    }
}
