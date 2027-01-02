//! The self-check of the pass `inline`: the hierarchy against the copy, on the cut points.
//!
//! [`InlineRefinement`] lists the cut points of the Bit IR before the copy and of the copy: for
//! each output port of the top, register, latch and clock gate its data, enable, clock and
//! controls, for each fixed cell its input pins and for each instance that stays its input
//! pins, each named by the instance path and its name in its module (the flat name of the copy,
//! `craft_core::hier_name`). It also lists what the copy promises about each element: its kind,
//! polarity of the controls, keep flag, library cell, the origin (the instance path of its
//! occurrence and the module of it) and its region tag (a tag of a copied module is a new tag,
//! one for each occurrence and tag; a tag of a module that stays is the same tag). A boundary
//! buffer of the copy (`BitIr::pin_cell_of`) reads as the wire it is and is no cut point. Every
//! cut point of the hierarchy must be in the copy, and the copy has no other.
//!
//! The values at the cut points are proved by a structural hash (the hash phase below) or else
//! simulated with `craft-sim` on the patterns of `sc_check::patterns::keyed`, 64 to a word,
//! `patterns` of the knob `synth.self_check_patterns`.
//! The sources are free values keyed by name: the inputs of the top, the outputs of registers and
//! of fixed cells. The graph of a cut point is built on demand, one occurrence of a module at a
//! time, from the cut point back to its sources, crossing instance ports by an explicit stack:
//! an instance output reads the driver of the output port of the callee in the occurrence of
//! the instance, an input port of the callee reads the input of the instance in the parent. A
//! loop between sibling instances that is no loop of bits has no cycle in this walk. A loop of
//! bits is a difference of its own.
//!
//! Hash phase first (`prove`): each pair of values is hashed on both sides by the structure of
//! its cone (a gate is the mix of its kind and the hashes of its inputs, an instance output
//! and an input port of a callee are the hash of the driver they read, a source is the hash of
//! its flat name; `HashCone`), with the constants and the equal operands folded as the copy has
//! them folded (`hv_and`, `hv_xor`), and the complement a flag of the hash. Two cones with one hash are one term over the same free values,
//! so the pair counts as proved. The risk is a collision of the hashes of two different cones: 2^-64
//! for each pair of values, so the cone pairs x 2^-64 for the check (the mix is fixed
//! and not cryptographic). The other pairs, and the pairs whose walk fails (a loop of bits), go
//! to the simulation below unchanged: a structure that differs with the function the same
//! passes there, a function that differs is found there. The step counts both kinds of pair as
//! the metrics `synth.lower.inline_check.hash_proved` and `.simulated`, and the phases are
//! `inline_check_hash` and `inline_check_cones`. The memos of the hash are not shared between
//! occurrences of a module: a source is keyed by its flat name, so the hash of a cone differs
//! by occurrence.
//!
//! Cut points are sorted and joined by a hash key, not by text (`name_key`): the hash of the
//! scope of the name (the text before its last separator), then the hash of the whole name, 64
//! bits each. The cut points of one scope are next to each other, so a unit reads the cones that
//! its cut points share. Differences are listed in key order, at most `MAX_LISTED`. Two names of
//! one scope that have one key would be taken for one cut point: the scan of each side for equal
//! neighbours (`Side::clashes`) finds them within a side and reports the ones whose texts
//! differ. What stays is a pair of different names of one scope, one on each side, that have
//! one key: 2^-64 for each such pair (2^-128 for names of two scopes).
//!
//! Parallel: the occurrences, the tables of the modules, and the cut points in tasks of
//! `CHUNK` elements (the flat copy is one occurrence of all the design, so a task is a chunk of
//! a list, not an occurrence) are made on all threads (`Side::new`), sorted with the stable
//! parallel sort and joined by key in chunks; the matched cut points are cut by their estimated
//! cost (`split`) into at most `MAX_UNITS` units of at least `UNIT` cut points (except the
//! last), each unit builds its own two graphs, in batches of about `BATCH_BYTES`, and compares
//! them. The cut depends only on the two designs, so the answer does not depend on the thread
//! count. A unit returns indices and values only; the texts of the at most `MAX_LISTED`
//! differences are made at the end, serially, once for each distinct module (`Describer`).
//! Serial: the lists of the live nodes, cells and instances of each module (a scan of the rows
//! of the module, the flat copy included), moving the made records into their tables, the
//! concatenation of the results of the units, and the texts of the reported differences.
//!
//! Memory, in bytes for a cut point (`Item`, 48): while a side is made, the lists of its tasks
//! that are not moved yet, its list and the buffer of the stable sort, at most 3 x 48; then
//! 48 for each cut point of both sides, 16 for each matched pair and 8 for its cost (24 with
//! the unit cut), the lists of the modules while a side is made (4 for each live node, cell and
//! instance of each module, once for each module), the scope paths of `scopes_of` (a string for
//! each scope of each module, and the path of each occurrence: one for each occurrence of the
//! flat copy, which is one), and the texts of `CHUNK` elements for each running task. On a
//! failure `Describer` makes the lists and scopes of the module of a reported cut point again,
//! serially: for the flat copy that is the cost of the whole design, on the failure path only. For each running unit one batch: at most `BATCH_BYTES` (a node of
//! a batch costs `PER_NODE + words x 8` bytes, see `batch_nodes`) plus the cone of the cut point that
//! ended it, which no cut point can avoid. The peak is the cut point part plus that sum times
//! the threads. The check runs only with `run.self_check`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_bit::{BInstId, BModuleId, BitIr, BitPortDir, CellId, Lit, NodeId, NodeKind, SetReset};
use craft_core::hier_name;
use craft_core::sorted::SortedMap;
use craft_kernel::Env;
use craft_pass::{Check, Mismatch};
use craft_sim::{Builder, Edge, Id, Values};
use sc_check::patterns::keyed;

use crate::dce::BitSubject;
use crate::inline::single_top;

/// The most words of 64 patterns that the check runs.
const MAX_WORDS: u32 = 64;

/// The most differences that the check lists.
const MAX_LISTED: usize = 8;

/// The fewest matched cut points of one parallel unit, except the last unit, which takes the rest.
const UNIT: usize = 256;

/// The most units of one check. A unit builds the cones of its cut points on its own, so a cone
/// that several units share is built once for each batch of each unit that reads it, so in at
/// most `MAX_UNITS` units. The number does not depend on the thread count.
const MAX_UNITS: usize = 64;

/// The bytes that a unit holds before it simulates what it has and starts new graphs, see
/// `batch_nodes` and `unit`.
const BATCH_BYTES: usize = 128 << 20;

/// The bytes of a node of a batch besides its values, derived from the sizes of the structures
/// (a table entry of the cone memo is 12 bytes, a hash table holds at most 8/7 of its
/// capacity and doubles when it grows: 32; the builder holds 24 bytes of node and level, grown
/// by doubling: 48; the graph made of it 28 (node 20, slot 4, prefix 4)). Not counted: the
/// sources of a batch, its expanded set and the copy of the patterns.
const PER_NODE: usize = 112;

/// The elements of one occurrence that one task of the cut points takes.
const CHUNK: usize = 2048;

/// The equal neighbours that one chunk of the scan of a side lists, at most.
const CLASHES: usize = 16;

/// The cut points of the hierarchy that one task of the join by name takes.
const JOIN_CHUNK: usize = 4096;

/// The scope (a node of the origin tree) that has no parent.
const NO_PARENT: u32 = u32::MAX;

/// An occurrence of a module below the top.
struct Occ {
    module: BModuleId,
    /// The flat instance path, empty for the top.
    path: String,
    /// The occurrence of the parent and the instance in it, `NO_PARENT` for the top.
    parent: u32,
    inst: u32,
    /// The state of the hash of the names of the sources of the occurrence (`key_state`).
    key_state: u64,
    /// The occurrences of the instances of the module, by instance, ascending.
    kids: Vec<(u32, u32)>,
}

/// The ports of a module as the walk reads them.
#[derive(Default)]
struct Ports {
    /// The driver node of each input port bit: its position among the inputs and whether the
    /// driver is complemented.
    ins: BTreeMap<u32, (u32, bool)>,
    /// The driver of each output port bit, in order.
    outs: Vec<Lit>,
}

/// The origin tree of a module as text: the path of each scope and the module it was.
struct Scopes {
    paths: Vec<String>,
    modules: Vec<Option<String>>,
}

/// A hash of a text, so that the text is not kept: 128 bits of blake3 for a text, the pair of
/// the hashes of its scope and of the whole name (64 bits each) for a name, see `name_key`.
type Hash = [u64; 2];

/// The key of a flat name: the hash of its scope (the text before the last separator) and the
/// hash of the whole name. The sort and the join compare the scope first, so the cut points of
/// one scope are next to each other, as they are in a sort by text: a unit then reads cones
/// that its cut points share, and a batch of the unit builds each of them once. Two names of
/// one scope are told apart by 64 bits, the scope is 64 bits more.
fn name_key(name: &str) -> Hash {
    let scope = craft_core::hier_name::scopes(name)
        .next()
        .map_or("", |(p, _)| p);
    [hash_text(scope)[0], hash_text(name)[0]]
}

fn hash_text(text: &str) -> Hash {
    let h = blake3::hash(text.as_bytes());
    let b = h.as_bytes();
    let word = |i: usize| {
        u64::from_le_bytes([
            b[i],
            b[i + 1],
            b[i + 2],
            b[i + 3],
            b[i + 4],
            b[i + 5],
            b[i + 6],
            b[i + 7],
        ])
    };
    [word(0), word(8)]
}

/// What a cut point holds.
enum What {
    /// A literal of the occurrence of the item: its value is simulated.
    Val(Lit),
    /// A description that must be the same text, by 64 bits of its hash.
    Props(u64),
    /// The region tag of the element in the occurrence of the item.
    Tag(Option<u32>),
}

/// A cut point of one side, kept as a hash of its name (48 bytes), never as text: a flat design
/// of millions of cut points holds the names of both sides in the memory of the check
/// otherwise. The text of a name and of a description is made again by `Describer`, only
/// for a cut point that is reported.
struct Item {
    /// The hash of the flat name of the cut point: the key of the sort and the join.
    key: Hash,
    /// The occurrence that holds it and the place of its element: the list (see `Lists`) in
    /// the top two bits, the position in it in the others.
    occ: u32,
    elem: u32,
    what: What,
    /// The hierarchy may lack it in the copy (an instance that the copy dissolved).
    optional: bool,
}

/// An element of an occurrence that has cut points.
#[derive(Clone, Copy)]
enum Elem {
    /// The output port `k` of the top and its driver.
    Out(u32, Lit),
    /// A register, latch or clock gate.
    Seq(NodeId),
    Cell(CellId),
    Inst(BInstId),
}

/// The live rows of a module that have cut points, listed once for each module and shared by
/// its occurrences. 4 bytes for each row.
#[derive(Default)]
struct Lists {
    /// The output ports of the module (`Elem::Out`), in order.
    outs: Vec<Lit>,
    nodes: Vec<NodeId>,
    cells: Vec<CellId>,
    insts: Vec<BInstId>,
}

/// The first list of an element: the outputs, the nodes, the cells, the instances.
const LISTS: u32 = 4;

/// The place of position `pos` of list `list`.
fn place(list: u32, pos: usize) -> u32 {
    (list << 30) | u32::try_from(pos).unwrap_or(0)
}

impl Lists {
    fn of(ir: &BitIr, module: BModuleId) -> Lists {
        let outs = ir
            .ports_of(module)
            .into_iter()
            .map(|p| ir.port_info(p))
            .filter(|i| i.dir == BitPortDir::Out)
            .map(|i| Lit::from_raw(i.driver))
            .collect();
        Lists {
            outs,
            nodes: ir.nodes_of(module),
            cells: ir.cells_of(module),
            insts: ir.insts_of(module),
        }
    }

    fn len(&self, list: u32) -> usize {
        match list {
            0 => self.outs.len(),
            1 => self.nodes.len(),
            2 => self.cells.len(),
            _ => self.insts.len(),
        }
    }

    /// The element at a place, `None` when it has no cut points (a node that is no live
    /// register, a boundary buffer of the copy).
    fn elem(&self, ir: &BitIr, at: u32) -> Option<Elem> {
        let pos = (at & ((1 << 30) - 1)) as usize;
        match at >> 30 {
            0 => {
                let l = self.outs.get(pos)?;
                Some(Elem::Out(u32::try_from(pos).ok()?, *l))
            }
            1 => {
                let n = *self.nodes.get(pos)?;
                let s = ir.seq_of(n)?;
                ir.seq_live(s).map(|_| Elem::Seq(n))
            }
            2 => {
                let c = *self.cells.get(pos)?;
                ir.pin_cell_of(c).is_none().then_some(Elem::Cell(c))
            }
            _ => self.insts.get(pos).map(|i| Elem::Inst(*i)),
        }
    }
}

/// A cut point with its name and its description as text, made for one occurrence.
struct Full {
    name: String,
    what: FullWhat,
    optional: bool,
}

enum FullWhat {
    Val(Lit),
    Props(String),
    Tag(Option<u32>),
}

/// One side of the check: a Bit IR, its occurrences and its cut points.
struct Side<'a> {
    ir: &'a BitIr,
    occs: Vec<Occ>,
    ports: BTreeMap<u32, Ports>,
    /// The live nodes of each module (by module), the estimate of the size of a cone there.
    sizes: BTreeMap<u32, u64>,
    items: Vec<Item>,
}

fn flat(scope: &str, local: &str) -> String {
    hier_name::object_parts(scope, local).concat()
}

/// FNV-1a over `bytes`, continued from the state `h`.
fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// FNV-1a over the decimal text of `n`, continued from the state `h`, without making the text.
fn fnv_decimal(h: u64, mut n: u32) -> u64 {
    let mut digits = [0u8; 10];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + u8::try_from(n % 10).unwrap_or(0);
        n /= 10;
        if n == 0 {
            break;
        }
    }
    fnv(h, &digits[at..])
}

/// The state of the hash of the flat name of an object of the occurrence at `path`, after the
/// path and its separator: the name of a source goes on from there.
fn key_state(path: &str) -> u64 {
    craft_core::hier_name::object_parts(path, "")
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, part| fnv(h, part.as_bytes()))
}

impl<'a> Side<'a> {
    /// The occurrences below `top`, then the cut points. `Err` names a recursive hierarchy.
    ///
    /// Parallel: the occurrences are made level by level (the children of the occurrences of a
    /// level, with their paths, on all threads; the ids follow the order of the parents and
    /// instances, so they do not depend on the thread count), the port and scope tables once
    /// for each module, and the cut points of each occurrence on their own. Serial: moving
    /// the made occurrences into the table, a few words each, and the ids of the children.
    fn new(ir: &'a BitIr, top: BModuleId) -> Result<Side<'a>, String> {
        let limit = ir.modules().len();
        let mut s = Side {
            ir,
            occs: vec![Occ {
                module: top,
                path: String::new(),
                key_state: key_state(""),
                parent: NO_PARENT,
                inst: NO_PARENT,
                kids: Vec::new(),
            }],
            ports: BTreeMap::new(),
            sizes: BTreeMap::new(),
            items: Vec::new(),
        };
        let mut level: std::ops::Range<usize> = 0..1;
        let mut depth = 0usize;
        while !level.is_empty() {
            let occs = &s.occs;
            let ids: Vec<usize> = level.clone().collect();
            let made =
                craft_kernel::try_map(&ids, |_, &o| Ok(children_of(ir, occs, o, depth, limit)))
                    .map_err(|d| d.message)?;
            let start = s.occs.len();
            for (o, kids) in level.clone().zip(made) {
                let kids = kids?;
                s.occs[o].kids = kids
                    .iter()
                    .enumerate()
                    .map(|(j, c)| (c.inst, u32::try_from(s.occs.len() + j).unwrap_or(u32::MAX)))
                    .collect();
                s.occs.extend(kids);
            }
            if s.occs.len() >= 1 << 31 {
                // The key of a memo slot holds the occurrence in 31 bits.
                return Err("the hierarchy has 2^31 occurrences or more".into());
            }
            level = start..s.occs.len();
            depth += 1;
        }
        let mut modules: Vec<BModuleId> = s.occs.iter().map(|o| o.module).collect();
        modules.sort_unstable();
        modules.dedup();
        // The lists of each module (one scan of its rows, serial for one module: craft-bit lists
        // the rows of a module whole, so the flat copy is one scan), the port and scope tables,
        // then the cut points in tasks of `CHUNK` rows of a list of an occurrence: the flat copy
        // is one occurrence of all the rows of the design, so a task is a chunk and not an
        // occurrence, and the texts of a task are those of its chunk.
        let lists =
            craft_kernel::try_map(&modules, |_, &m| Ok(Lists::of(ir, m))).map_err(|d| d.message)?;
        let tables =
            craft_kernel::try_map(&modules, |_, &m| Ok((ports_of(ir, m), scopes_of(ir, m))))
                .map_err(|d| d.message)?;
        let mut scopes: BTreeMap<u32, Scopes> = BTreeMap::new();
        for ((m, l), (p, sc)) in modules.iter().zip(&lists).zip(tables) {
            s.ports.insert(m.raw(), p);
            s.sizes.insert(m.raw(), l.nodes.len() as u64);
            scopes.insert(m.raw(), sc);
        }
        let by_module: BTreeMap<u32, &Lists> =
            modules.iter().map(|m| m.raw()).zip(lists.iter()).collect();
        let tasks: Vec<(usize, u32, usize)> = s
            .occs
            .iter()
            .enumerate()
            .flat_map(|(o, occ)| {
                let l = by_module[&occ.module.raw()];
                // The output ports are cut points of the top only.
                (u32::from(o != 0)..LISTS).flat_map(move |list| {
                    (0..l.len(list))
                        .step_by(CHUNK)
                        .map(move |from| (o, list, from))
                })
            })
            .collect();
        let per_task = craft_kernel::try_map(&tasks, |_, &(o, list, from)| {
            let l = by_module[&s.occs[o].module.raw()];
            let to = (from + CHUNK).min(l.len(list));
            let part: Vec<(u32, Elem)> = (from..to)
                .filter_map(|pos| {
                    let at = place(list, pos);
                    l.elem(ir, at).map(|e| (at, e))
                })
                .collect();
            Ok(s.items_of(o, &part, &scopes))
        })
        .map_err(|d| d.message)?;
        drop(by_module);
        drop(lists);
        // Each list is freed as it is moved, so the peak is the list and the lists not yet moved.
        let mut items = Vec::with_capacity(per_task.iter().map(Vec::len).sum());
        for list in per_task {
            items.extend(list);
        }
        s.items = items;
        craft_kernel::sort_by(&mut s.items, |a, b| a.key.cmp(&b.key));
        Ok(s)
    }

    /// The places in `items` where a key is the one of the next cut point, at most `CLASHES` of
    /// each chunk, in order. A parallel scan of neighbours.
    fn clashes(&self) -> Result<Vec<usize>, Diagnostic> {
        let starts: Vec<usize> = (0..self.items.len()).step_by(JOIN_CHUNK).collect();
        let found = craft_kernel::try_map(&starts, |_, &lo| {
            let hi = (lo + JOIN_CHUNK + 1).min(self.items.len());
            Ok(self.items[lo..hi]
                .windows(2)
                .enumerate()
                .filter(|(_, w)| w[0].key == w[1].key)
                .map(|(i, _)| lo + i)
                .take(CLASHES)
                .collect::<Vec<usize>>())
        })?;
        Ok(found.into_iter().flatten().collect())
    }

    fn origin_text(&self, scopes: &BTreeMap<u32, Scopes>, o: usize, origin: u32) -> String {
        let occ = &self.occs[o];
        let sc = &scopes[&occ.module.raw()];
        let path = match sc.paths.get(origin as usize) {
            Some(p) if !p.is_empty() => flat(&occ.path, p),
            Some(_) => occ.path.clone(),
            None if origin == 0 => occ.path.clone(),
            None => flat(&occ.path, &format!("#{origin}")),
        };
        let module = match sc.modules.get(origin as usize) {
            Some(Some(m)) => m.as_str(),
            _ if origin == 0 => self.ir.module_name(occ.module),
            _ => "?",
        };
        format!("{path}:{module}")
    }

    /// The cut points of the elements `part` of occurrence `o`, each with its place, as hashes.
    /// Memory: the texts of `CHUNK` elements on one thread, freed at the end of the call; the
    /// list is 48 bytes for each cut point.
    fn items_of(
        &self,
        o: usize,
        part: &[(u32, Elem)],
        scopes: &BTreeMap<u32, Scopes>,
    ) -> Vec<Item> {
        let occ = u32::try_from(o).unwrap_or(u32::MAX);
        let mut out = Vec::with_capacity(part.len() * 3);
        for (at, elem) in part {
            out.extend(
                self.full_items_of(o, std::slice::from_ref(elem), scopes)
                    .into_iter()
                    .map(|f| Item {
                        key: name_key(&f.name),
                        occ,
                        elem: *at,
                        what: match f.what {
                            FullWhat::Val(l) => What::Val(l),
                            FullWhat::Props(t) => What::Props(hash_text(&t)[0]),
                            FullWhat::Tag(t) => What::Tag(t),
                        },
                        optional: f.optional,
                    }),
            );
        }
        out
    }

    /// The cut points of `elems` of occurrence `o` with their texts.
    fn full_items_of(&self, o: usize, elems: &[Elem], scopes: &BTreeMap<u32, Scopes>) -> Vec<Full> {
        let ir = self.ir;
        let path = self.occs[o].path.as_str();
        let mut new: Vec<Full> = Vec::new();
        let mut val = |name: String, l: Lit, optional: bool| {
            new.push(Full {
                name,
                what: FullWhat::Val(l),
                optional,
            });
        };
        let mut texts: Vec<(String, FullWhat)> = Vec::new();
        for elem in elems {
            match *elem {
                Elem::Out(k, l) => val(format!("out{k}"), l, false),
                Elem::Seq(n) => {
                    let Some(s) = ir.seq_of(n) else { continue };
                    let info = ir.seq_info(s);
                    let base = flat(path, ir.str(ir.seq_name(s)));
                    let mut pins: Vec<(&str, Lit)> = vec![("d", info.data)];
                    let sr = |c: Option<(Lit, SetReset)>| c.map(|(_, k)| k);
                    if let Some(l) = info.en {
                        pins.push(("en", l));
                    }
                    if let Some(l) = info.clk {
                        pins.push(("clk", l));
                    }
                    if let Some((l, _)) = info.async_ctrl {
                        pins.push(("async", l));
                    }
                    if let Some((l, _)) = info.sync_ctrl {
                        pins.push(("sync", l));
                    }
                    for (what, l) in pins {
                        val(format!("{base}#{what}"), l, false);
                    }
                    let props = format!(
                        "{:?} keep={} async={:?} sync={:?} origin={}",
                        info.kind,
                        info.keep,
                        sr(info.async_ctrl),
                        sr(info.sync_ctrl),
                        self.origin_text(scopes, o, ir.node_origin(n)),
                    );
                    texts.push((format!("{base}#props"), FullWhat::Props(props)));
                    let tag = ir.node_dp_region(n).map(craft_core::id::DpRegionId::raw);
                    texts.push((format!("{base}#tag"), FullWhat::Tag(tag)));
                }
                Elem::Cell(c) => {
                    let base = flat(path, ir.str(ir.cell_name(c)));
                    for (k, l) in ir.cell_inputs(c).into_iter().enumerate() {
                        val(format!("{base}#in{k}"), l, false);
                    }
                    let props = format!(
                        "{:?} cell={} outputs={} pins={:?} origin={}",
                        ir.cell_kind(c),
                        ir.cell_libcell(c).raw(),
                        ir.cell_output_count(c),
                        ir.cell_master_pins(c),
                        self.origin_text(scopes, o, ir.cell_origin(c)),
                    );
                    texts.push((format!("{base}#cell_props"), FullWhat::Props(props)));
                    let tag = ir.cell_dp_region(c).map(craft_core::id::DpRegionId::raw);
                    texts.push((format!("{base}#cell_tag"), FullWhat::Tag(tag)));
                }
                Elem::Inst(i) => {
                    let base = flat(path, ir.str(ir.inst_name(i)));
                    for (k, l) in ir.inst_inputs(i).into_iter().enumerate() {
                        val(format!("{base}#inst_in{k}"), l, true);
                    }
                }
            }
        }
        new.extend(texts.into_iter().map(|(name, what)| Full {
            name,
            what,
            optional: false,
        }));
        new
    }
}

/// The texts of the cut points that are reported, made again from the design, one side. Serial.
/// The lists and the scope table of a module are made once, for the first cut point of the
/// module that is described, so the cost is that of the distinct modules that are reported
/// (at most `MAX_LISTED` of them), not of the cut points.
struct Describer<'s, 'a> {
    side: &'s Side<'a>,
    by_module: BTreeMap<u32, (Lists, BTreeMap<u32, Scopes>)>,
}

impl<'s, 'a> Describer<'s, 'a> {
    fn new(side: &'s Side<'a>) -> Self {
        Describer {
            side,
            by_module: BTreeMap::new(),
        }
    }

    /// The name of a cut point and, for a description, its text.
    fn describe(&mut self, item: &Item) -> (String, Option<String>) {
        let side = self.side;
        let o = item.occ as usize;
        let module = side.occs[o].module;
        let (lists, scopes) = self.by_module.entry(module.raw()).or_insert_with(|| {
            (
                Lists::of(side.ir, module),
                BTreeMap::from([(module.raw(), scopes_of(side.ir, module))]),
            )
        });
        let Some(elem) = lists.elem(side.ir, item.elem) else {
            return ("?".to_owned(), None);
        };
        for f in side.full_items_of(o, std::slice::from_ref(&elem), scopes) {
            if name_key(&f.name) == item.key {
                let text = match f.what {
                    FullWhat::Props(t) => Some(t),
                    _ => None,
                };
                return (f.name, text);
            }
        }
        ("?".to_owned(), None)
    }

    fn name_of(&mut self, item: &Item) -> String {
        self.describe(item).0
    }
}

/// The children of occurrence `o` (instance order), at `depth` levels below the top: an
/// instance at a depth of `limit` modules means a recursive hierarchy.
fn children_of(
    ir: &BitIr,
    occs: &[Occ],
    o: usize,
    depth: usize,
    limit: usize,
) -> Result<Vec<Occ>, String> {
    let module = occs[o].module;
    let mut out = Vec::new();
    for i in ir.insts_of(module) {
        if depth >= limit {
            return Err(format!(
                "the module {} instantiates itself",
                ir.module_name(module)
            ));
        }
        let path = flat(&occs[o].path, ir.str(ir.inst_name(i)));
        out.push(Occ {
            module: ir.inst_callee(i),
            key_state: key_state(&path),
            path,
            parent: u32::try_from(o).unwrap_or(u32::MAX),
            inst: i.raw(),
            kids: Vec::new(),
        });
    }
    Ok(out)
}

fn ports_of(ir: &BitIr, module: BModuleId) -> Ports {
    let mut p = Ports::default();
    let mut next_in = 0u32;
    for port in ir.ports_of(module) {
        let info = ir.port_info(port);
        let driver = Lit::from_raw(info.driver);
        match info.dir {
            BitPortDir::In => {
                p.ins
                    .insert(driver.node().raw(), (next_in, driver.is_compl()));
                next_in += 1;
            }
            BitPortDir::Out => p.outs.push(driver),
            BitPortDir::TriOut | BitPortDir::Inout => {}
        }
    }
    p
}

fn scopes_of(ir: &BitIr, module: BModuleId) -> Scopes {
    let Some((parents, names)) = ir.scope_tree(module) else {
        return Scopes {
            paths: Vec::new(),
            modules: Vec::new(),
        };
    };
    let mut paths: Vec<String> = Vec::with_capacity(parents.len());
    for (s, &parent) in parents.iter().enumerate() {
        let name = ir.str(names[s]);
        let path = match paths.get(parent as usize) {
            _ if s == 0 || parent == NO_PARENT => String::new(),
            Some(p) => flat(p, name),
            None => name.to_owned(),
        };
        paths.push(path);
    }
    let modules = ir
        .scope_modules(module)
        .into_iter()
        .map(|m| m.map(|m| ir.str(m).to_owned()))
        .collect();
    Scopes { paths, modules }
}

/// The graph of the cut points of one unit on one side, built on demand.
struct Cone<'a, 'b> {
    side: &'b Side<'a>,
    b: Builder,
    zero: Option<Id>,
    /// Only looked up, never iterated: no output depends on its order.
    memo: SortedMap<(u32, u32), Edge>,
    sources: BTreeMap<u64, Id>,
}

/// A reason that no graph was made.
struct Fail(String);

fn not(e: Edge) -> Edge {
    Edge::new(e.id(), !e.inv())
}

fn flip(e: Edge, c: bool) -> Edge {
    if c { not(e) } else { e }
}

/// The key of the free value of a source: the hash of its flat name. The two sides share it, so
/// a source is one value on both.
fn source_key(side: &Side<'_>, o: u32, n: NodeId) -> u64 {
    // The hash of the pieces of the flat name, from the state after the path of the occurrence.
    let mut h = side.occs[o as usize].key_state;
    if let Some((name, bit)) = side.ir.leaf_label(n) {
        h = fnv(h, name.as_bytes());
        h = fnv(h, b"#");
        h = fnv_decimal(h, bit);
    } else {
        h = fnv(h, b"?");
        h = fnv_decimal(h, n.raw());
    }
    h
}

impl<'a, 'b> Cone<'a, 'b> {
    fn new(side: &'b Side<'a>) -> Self {
        Cone {
            side,
            b: Builder::new(),
            zero: None,
            memo: SortedMap::new(),
            sources: BTreeMap::new(),
        }
    }

    fn source(&mut self, o: u32, n: NodeId) -> Result<Edge, Fail> {
        let key = source_key(self.side, o, n);
        if let Some(&id) = self.sources.get(&key) {
            return Ok(Edge::new(id, false));
        }
        let id = self.b.input().map_err(|e| Fail(format!("{e:?}")))?;
        self.sources.insert(key, id);
        Ok(Edge::new(id, false))
    }

    fn kid(&self, o: u32, inst: u32) -> Option<u32> {
        let kids = &self.side.occs[o as usize].kids;
        kids.binary_search_by_key(&inst, |k| k.0)
            .ok()
            .map(|i| kids[i].1)
    }

    fn edge(&mut self, o: u32, l: Lit) -> Result<Edge, Fail> {
        Ok(flip(self.node(o, l.node())?, l.is_compl()))
    }

    /// The value of the node `root` of occurrence `o0`: the stack holds the (occurrence, node)
    /// pairs still to do. A pair that comes back with its dependencies still open is a loop.
    fn node(&mut self, o0: u32, root: NodeId) -> Result<Edge, Fail> {
        let mut stack = vec![(o0, root.raw())];
        let mut expanded: BTreeSet<(u32, u32)> = BTreeSet::new();
        while let Some(&(o, raw)) = stack.last() {
            if self.memo.contains_key(&(o, raw)) {
                stack.pop();
                continue;
            }
            let mut want: Vec<(u32, u32)> = Vec::new();
            if let Some(e) = self.step(o, raw, &mut want)? {
                self.memo.insert((o, raw), e);
                stack.pop();
            } else {
                if !expanded.insert((o, raw)) {
                    return Err(Fail(format!(
                        "a loop of bits through node {raw} of {}",
                        self.side.occs[o as usize].path
                    )));
                }
                stack.extend(want);
            }
        }
        self.memo
            .get(&(o0, root.raw()))
            .copied()
            .ok_or_else(|| Fail(format!("node {} has no value after its walk", root.raw())))
    }

    /// The value of node `raw` of occurrence `o` when every node it reads has one; else `None`
    /// and the missing ones are added to `want`.
    fn step(&mut self, o: u32, raw: u32, want: &mut Vec<(u32, u32)>) -> Result<Option<Edge>, Fail> {
        let ir = self.side.ir;
        let node = NodeId::new(raw);
        // The value of the pair `t` with the complement `c`, or a note that it is wanted.
        let mut alias = |t: (u32, u32), memo: &SortedMap<(u32, u32), Edge>, c: bool| {
            memo.get(&t).map(|&e| flip(e, c)).or_else(|| {
                want.push(t);
                None
            })
        };
        let kind = ir.node_kind(node);
        if raw == 0 {
            let zero = if let Some(z) = self.zero {
                z
            } else {
                let z = self.b.zero().map_err(|e| Fail(format!("{e:?}")))?;
                self.zero = Some(z);
                z
            };
            return Ok(Some(Edge::new(zero, false)));
        }
        Ok(match kind {
            NodeKind::And | NodeKind::Xor => {
                let [fa, fb] = ir.fanins(node);
                let va = alias((o, fa.node().raw()), &self.memo, fa.is_compl());
                let vb = alias((o, fb.node().raw()), &self.memo, fb.is_compl());
                match (va, vb) {
                    (Some(ea), Some(eb)) => {
                        let id = if kind == NodeKind::And {
                            self.b.and(ea, eb)
                        } else {
                            self.b.xor(ea, eb)
                        };
                        Some(Edge::new(id.map_err(|e| Fail(format!("{e:?}")))?, false))
                    }
                    _ => None,
                }
            }
            NodeKind::InstOut => {
                let [i, k] = ir.fanins(node).map(Lit::raw);
                let child = self.kid(o, i).ok_or_else(|| Fail("no instance".into()))?;
                let callee = self.side.occs[child as usize].module;
                let d = self.side.ports[&callee.raw()]
                    .outs
                    .get(k as usize)
                    .copied()
                    .ok_or_else(|| Fail("no output port".into()))?;
                alias((child, d.node().raw()), &self.memo, d.is_compl())
            }
            NodeKind::CellOut
                if ir
                    .pin_cell_of(CellId::new(ir.fanins(node)[0].raw()))
                    .is_some() =>
            {
                let input = ir.cell_inputs(CellId::new(ir.fanins(node)[0].raw()))[0];
                alias((o, input.node().raw()), &self.memo, input.is_compl())
            }
            _ => {
                let occ = &self.side.occs[o as usize];
                let port = self.side.ports[&occ.module.raw()].ins.get(&raw).copied();
                match (port, occ.parent) {
                    (Some((k, c)), p) if p != NO_PARENT => {
                        let lit = ir.inst_inputs(BInstId::new(occ.inst))[k as usize];
                        alias((p, lit.node().raw()), &self.memo, lit.is_compl() ^ c)
                    }
                    _ => Some(self.source(o, node)?),
                }
            }
        })
    }
}

/// The structural hash of a value: a fixed 64-bit mix of what the value is made of. Two values
/// with one hash are the one term over the same free sources, up to a collision of 2^-64 for a
/// pair (the mix is not a cryptographic hash; it is fixed, so the answer is the same in every
/// run).
fn mix(a: u64, b: u64) -> u64 {
    let mut x = (a ^ b.rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 32;
    x = x.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    x ^ (x >> 29)
}

/// The tags of the kinds of node in a hash.
const H_AND: u64 = 0x01;
const H_XOR: u64 = 0x02;
const H_ZERO: u64 = 0x03;
const H_SRC: u64 = 0x04;
const H_NEG: u64 = 0x05;

/// The hash of a value: the hash of its node and whether it is complemented. A complement is a
/// flag and not a part of the hash, so two complements cancel.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Hv {
    h: u64,
    neg: bool,
}

impl Hv {
    fn flip(self, c: bool) -> Hv {
        Hv {
            neg: self.neg ^ c,
            ..self
        }
    }

    /// The code of a value as an operand.
    fn code(self) -> u64 {
        mix(mix(self.h, H_NEG), u64::from(self.neg))
    }
}

fn zero() -> Hv {
    Hv {
        h: mix(H_ZERO, 0),
        neg: false,
    }
}

/// The hash of the AND of two values, in the normal form of the constants: `x & 0` is 0,
/// `x & 1` is `x`, `x & x` is `x` and `x & ~x` is 0, and the operands are in the order of their
/// codes, as AND commutes. The copy of the pass `inline` has these folded where a port is a
/// constant, so the hierarchy is hashed the same way.
fn hv_and(left: Hv, right: Hv) -> Hv {
    let zero = zero();
    if left == zero || right == zero || (left.h == right.h && left.neg != right.neg) {
        return zero;
    }
    if left == zero.flip(true) || left == right {
        return right;
    }
    if right == zero.flip(true) {
        return left;
    }
    let (lo, hi) = (left.code().min(right.code()), left.code().max(right.code()));
    Hv {
        h: mix(mix(H_AND, lo), hi).min(IN_PROGRESS - 1),
        neg: false,
    }
}

/// The hash of the XOR of two values: a constant operand folds into the complement, equal
/// operands give a constant, and the complements of the operands are one flag of the result.
fn hv_xor(left: Hv, right: Hv) -> Hv {
    let zero = zero();
    if left.h == zero.h {
        return right.flip(left.neg);
    }
    if right.h == zero.h {
        return left.flip(right.neg);
    }
    if left.h == right.h {
        return zero.flip(left.neg != right.neg);
    }
    Hv {
        h: mix(mix(H_XOR, left.h.min(right.h)), left.h.max(right.h)).min(IN_PROGRESS - 1),
        neg: left.neg ^ right.neg,
    }
}

/// The most hashes that the memo of a `HashCone` holds. A walk that would pass it stops and its
/// pair goes to the simulation, so the bound is real and not "the limit plus one cone". A slot is
/// 16 bytes and the table is kept at most half full, so the table has at most 2^21 slots
/// (32 MiB), 48 MiB while it grows (the old table is live then), and the stack and the list of
/// wanted nodes hold at most two entries of 8 bytes for each node of the memo (16 MiB): a
/// `HashCone` is at most 64 MiB, a unit holds two (one for each side) and the check holds one
/// unit for each thread. A unit starts its memo again after the cut point that took it to half
/// of the limit, so a cone of up to half the limit is hashed with room.
const HASH_ENTRIES: usize = 1 << 20;

/// The hash of a node that the walk has entered and not finished. A real hash is never it.
const IN_PROGRESS: u64 = u64::MAX;

/// The slot that is free.
const FREE: u64 = u64::MAX;

/// The bit of a slot key that holds the complement of the value.
const NEG_BIT: u64 = 1 << 63;

/// A table of the hashes of the nodes `(occurrence, node)` of one side: open addressing on one
/// array, so a lookup is a few instructions and no allocation. Only looked up, never iterated:
/// no output depends on its order.
struct HashMemo {
    /// The key of a slot is `occurrence << 32 | node` (the occurrence is below 2^31) with the
    /// complement of the value in its top bit; `FREE` for a free slot.
    slots: Vec<(u64, u64)>,
    len: usize,
}

impl HashMemo {
    fn new() -> Self {
        HashMemo {
            slots: vec![(FREE, 0); 1 << 10],
            len: 0,
        }
    }

    fn key(o: u32, raw: u32) -> u64 {
        (u64::from(o) << 32) | u64::from(raw)
    }

    fn at(&self, key: u64) -> usize {
        let mask = self.slots.len() - 1;
        // The top bits of the product: every bit of the key reaches them.
        let shift = 64 - self.slots.len().trailing_zeros();
        let mut i = usize::try_from(key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> shift).unwrap_or(0);
        while self.slots[i].0 != FREE && self.slots[i].0 & !NEG_BIT != key {
            i = (i + 1) & mask;
        }
        i
    }

    fn get(&self, o: u32, raw: u32) -> Option<Hv> {
        let key = Self::key(o, raw);
        let slot = self.slots[self.at(key)];
        (slot.0 != FREE).then_some(Hv {
            h: slot.1,
            neg: slot.0 & NEG_BIT != 0,
        })
    }

    fn set(&mut self, o: u32, raw: u32, v: Hv) {
        if (self.len + 1) * 2 > self.slots.len() {
            let bigger = vec![(FREE, 0); self.slots.len() * 2];
            let old = std::mem::replace(&mut self.slots, bigger);
            for slot in old.into_iter().filter(|s| s.0 != FREE) {
                let i = self.at(slot.0 & !NEG_BIT);
                self.slots[i] = slot;
            }
        }
        let key = Self::key(o, raw);
        let i = self.at(key);
        if self.slots[i].0 == FREE {
            self.len += 1;
        }
        self.slots[i] = (key | if v.neg { NEG_BIT } else { 0 }, v.h);
    }
}

/// What one step of the hash walk gives.
enum Step {
    /// The hash of the node.
    Value(Hv),
    /// The nodes it reads have no hash yet.
    Wait,
    /// The walk cannot say.
    Fail,
}

/// The structural hash of the cones of one side, the walk of `Cone` without a graph: an
/// instance output and an input port of a callee are the hash of the driver they read, a source
/// is the hash of its flat name, a gate is the hash of its kind and the hashes of its inputs
/// (`hv_and`, `hv_xor`).
struct HashCone<'a, 'b> {
    side: &'b Side<'a>,
    memo: HashMemo,
    /// The nodes still to do and the nodes a step wants, kept between walks.
    stack: Vec<(u32, u32)>,
    want: Vec<(u32, u32)>,
}

impl<'a, 'b> HashCone<'a, 'b> {
    fn new(side: &'b Side<'a>) -> Self {
        HashCone {
            side,
            memo: HashMemo::new(),
            stack: Vec::new(),
            want: Vec::new(),
        }
    }

    /// The hash of the literal `l` of occurrence `o`. `None` when the walk cannot say (a loop of
    /// bits, a missing instance or port): the pair is then left to the simulation.
    fn lit(&mut self, o: u32, l: Lit) -> Option<Hv> {
        let h = self.node(o, l.node());
        if h.is_none() || self.memo.len >= HASH_ENTRIES / 2 {
            // After a failure the table holds nodes that were entered and not finished.
            self.memo = HashMemo::new();
        }
        Some(h?.flip(l.is_compl()))
    }

    /// The hash of a node: a walk on an explicit stack. A node is entered (marked
    /// `IN_PROGRESS`) when its inputs are wanted and finished when they have hashes; a wanted
    /// node that is entered and not finished is a loop.
    fn node(&mut self, o0: u32, root: NodeId) -> Option<Hv> {
        let mut stack = std::mem::take(&mut self.stack);
        let mut want = std::mem::take(&mut self.want);
        stack.clear();
        stack.push((o0, root.raw()));
        let mut failed = false;
        let open = |h: Option<Hv>| h.is_some_and(|h| h.h == IN_PROGRESS);
        while let Some(&(o, raw)) = stack.last() {
            let seen = self.memo.get(o, raw);
            if seen.is_some() && !open(seen) {
                stack.pop();
                continue;
            }
            want.clear();
            if self.memo.len + 1 >= HASH_ENTRIES {
                // A cone that does not fit: the pair is left to the simulation.
                failed = true;
                break;
            }
            match self.step(o, raw, &mut want) {
                Step::Value(h) => {
                    self.memo.set(o, raw, h);
                    stack.pop();
                }
                Step::Wait if seen.is_none() => {
                    let progress = Hv {
                        h: IN_PROGRESS,
                        neg: false,
                    };
                    self.memo.set(o, raw, progress);
                    if want.iter().any(|t| open(self.memo.get(t.0, t.1))) {
                        failed = true;
                        break;
                    }
                    stack.extend(want.iter().copied());
                }
                // Entered before and its inputs are still open: a loop.
                Step::Wait | Step::Fail => {
                    failed = true;
                    break;
                }
            }
        }
        let result = if failed {
            None
        } else {
            self.memo.get(o0, root.raw())
        };
        self.stack = stack;
        self.want = want;
        result
    }

    /// The hash of node `raw` when every node it reads has one; else the missing ones are added
    /// to `want`.
    fn step(&mut self, o: u32, raw: u32, want: &mut Vec<(u32, u32)>) -> Step {
        let side = self.side;
        let ir = side.ir;
        let node = NodeId::new(raw);
        let memo = &self.memo;
        let mut alias = |t: (u32, u32), c: bool| match memo.get(t.0, t.1) {
            Some(h) if h.h != IN_PROGRESS => Some(h.flip(c)),
            _ => {
                want.push(t);
                None
            }
        };
        if raw == 0 {
            return Step::Value(zero());
        }
        let kind = ir.node_kind(node);
        let got = match kind {
            NodeKind::And | NodeKind::Xor => {
                let [fa, fb] = ir.fanins(node);
                let ha = alias((o, fa.node().raw()), fa.is_compl());
                let hb = alias((o, fb.node().raw()), fb.is_compl());
                match (ha, hb) {
                    (Some(x), Some(y)) => Some(if kind == NodeKind::And {
                        hv_and(x, y)
                    } else {
                        hv_xor(x, y)
                    }),
                    _ => None,
                }
            }
            NodeKind::InstOut => {
                let [i, k] = ir.fanins(node).map(Lit::raw);
                let kids = &side.occs[o as usize].kids;
                let Some(child) = kids
                    .binary_search_by_key(&i, |c| c.0)
                    .ok()
                    .map(|j| kids[j].1)
                else {
                    return Step::Fail;
                };
                let callee = side.occs[child as usize].module;
                let Some(d) = side.ports[&callee.raw()].outs.get(k as usize).copied() else {
                    return Step::Fail;
                };
                alias((child, d.node().raw()), d.is_compl())
            }
            NodeKind::CellOut
                if ir
                    .pin_cell_of(CellId::new(ir.fanins(node)[0].raw()))
                    .is_some() =>
            {
                let input = ir.cell_inputs(CellId::new(ir.fanins(node)[0].raw()))[0];
                alias((o, input.node().raw()), input.is_compl())
            }
            _ => {
                let occ = &side.occs[o as usize];
                let port = side.ports[&occ.module.raw()].ins.get(&raw).copied();
                match (port, occ.parent) {
                    (Some((k, c)), p) if p != NO_PARENT => {
                        let lit = ir.inst_inputs(BInstId::new(occ.inst))[k as usize];
                        alias((p, lit.node().raw()), lit.is_compl() ^ c)
                    }
                    _ => Some(Hv {
                        h: mix(H_SRC, source_key(side, o, node)).min(IN_PROGRESS - 1),
                        neg: false,
                    }),
                }
            }
        };
        got.map_or(Step::Wait, Step::Value)
    }
}

/// What the hash phase leaves for `compare`.
struct Hashed {
    /// The pairs that are not proved, in the order of the pairs: the pairs of values whose
    /// hashes differ (or whose walk failed) and the pairs that hold no value, which `compare`
    /// handles in key order, so the report is in the order of the pairs as before.
    rest: Vec<(usize, usize)>,
    /// The pairs of values with equal hashes, which count as proved.
    proved: usize,
    /// The pairs of values left to the simulation.
    simulated: usize,
}

/// The hash phase of one unit: the pairs that are left and the counts of proved and simulated
/// pairs of values.
fn prove_unit(
    before: &Side<'_>,
    after: &Side<'_>,
    pairs: &[(usize, usize)],
) -> (Vec<(usize, usize)>, usize, usize) {
    let (mut cb, mut ca) = (HashCone::new(before), HashCone::new(after));
    let mut rest = Vec::new();
    let (mut proved, mut simulated) = (0, 0);
    for &(b, a) in pairs {
        let (ib, ia) = (&before.items[b], &after.items[a]);
        if let (What::Val(l1), What::Val(l2)) = (&ib.what, &ia.what) {
            match (cb.lit(ib.occ, *l1), ca.lit(ia.occ, *l2)) {
                (Some(x), Some(y)) if x == y => proved += 1,
                _ => {
                    simulated += 1;
                    rest.push((b, a));
                }
            }
        } else {
            rest.push((b, a));
        }
    }
    (rest, proved, simulated)
}

/// The hash phase: the pairs of values whose cones have one structural hash on both sides are
/// proved, the others are left for the simulation (`compare`). Parallel in units cut by the cost
/// of the pairs, as `compare`; the answer does not depend on the thread count. Memory: for
/// each running unit the two memos of `HASH_ENTRIES` (see there); in all the pairs that are
/// left, 16 bytes each, at most the pairs of the design.
fn prove(
    sb: &Side<'_>,
    sa: &Side<'_>,
    pairs: &[(usize, usize)],
    job: &craft_kernel::Job,
    tune: Tune,
) -> Result<Hashed, Diagnostic> {
    let costs = pair_costs(sb, pairs);
    let units: Vec<(&[(usize, usize)], u64)> = split(&costs, tune)
        .into_iter()
        .map(|r| (&pairs[r.clone()], costs[r].iter().sum()))
        .collect();
    let made = craft_kernel::try_map_costed(
        &units,
        |u| u.1,
        |_, u| {
            job.check()?;
            Ok(prove_unit(sb, sa, u.0))
        },
    )?;
    let mut out = Hashed {
        rest: Vec::new(),
        proved: 0,
        simulated: 0,
    };
    for (rest, proved, simulated) in made {
        out.rest.extend(rest);
        out.proved += proved;
        out.simulated += simulated;
    }
    Ok(out)
}

/// The two graphs of a unit have their values here.
struct Sim {
    graph: craft_sim::Graph,
    values: Values,
}

fn simulate(cone: Cone<'_, '_>, seed: u64, words: u32) -> Result<Sim, Fail> {
    let keys: Vec<u64> = cone.sources.keys().copied().collect();
    let rows: Vec<Id> = cone.sources.values().copied().collect();
    let graph = cone.b.build();
    let mut values =
        Values::new(&graph, words as usize).ok_or_else(|| Fail("the values do not fit".into()))?;
    let pats = keyed(seed, keys, words);
    for (i, id) in rows.iter().enumerate() {
        let slot = graph.slot(*id);
        let row = values.row_mut(slot);
        row.copy_from_slice(pats.row(u32::try_from(i).unwrap_or(u32::MAX)));
        // Lane 0 of word 0 is all zeros and lane 1 all ones.
        row[0] = (row[0] & !3) | 2;
    }
    graph.evaluate(&mut values);
    Ok(Sim { graph, values })
}

impl Sim {
    fn word(&self, e: Edge, w: usize) -> u64 {
        let v = self.values.row(self.graph.slot(e.id()))[w];
        if e.inv() { !v } else { v }
    }
}

/// A region tag seen in a unit: the occurrence path and the tag of the hierarchy, the tag of
/// the copy.
type TagRow = (String, u32, u32);

fn text(w: u64) -> String {
    format!("{w:#018x}")
}

fn mismatch(unit: &str, what: &str, before: String, after: String) -> Mismatch {
    Mismatch {
        unit: unit.to_owned(),
        what: what.to_owned(),
        pattern: 0,
        before,
        after,
    }
}

/// A difference by the places of its cut points and its values: a unit makes no text. The
/// texts are made by `resolve`, once the differences are cut to `MAX_LISTED`.
enum Diff {
    /// A cut point that only one side has: `true` for the hierarchy, and its place in the list.
    Lone(bool, usize),
    /// The values of the cut point `at` of the hierarchy differ at a pattern.
    Value {
        at: usize,
        pattern: u32,
        before: u64,
        after: u64,
    },
    /// The descriptions of the cut points `(b, a)` differ.
    Props(usize, usize),
    /// A difference of the cut point `at` of the hierarchy, with its two texts.
    Plain {
        at: usize,
        before: String,
        after: String,
    },
    /// The two cut points of a side that have one key but not one name, by their places.
    Clash(bool, usize),
    /// A difference that is text already.
    Done(Mismatch),
}

/// What one unit found.
#[derive(Default)]
struct Found {
    /// The batches that were simulated.
    batches: usize,
    diffs: Vec<Diff>,
    /// The distinct rows, so that a unit holds one for each occurrence and tag, not for each element.
    tags: BTreeSet<TagRow>,
}

impl Found {
    /// Lists a difference: a report holds `MAX_LISTED`, so a unit keeps no more than that.
    fn diff(&mut self, d: Diff) {
        if self.diffs.len() < MAX_LISTED {
            self.diffs.push(d);
        }
    }
}

impl Found {
    /// Compares a pair that holds no value: the descriptions, the region tags, or two cut points
    /// of different kinds. `at` is the pair `(hierarchy, copy)`.
    fn text_pair(
        &mut self,
        before: &Side<'_>,
        after: &Side<'_>,
        at: (usize, usize),
        new_from: u32,
    ) {
        let (b, a) = at;
        let (ib, ia) = (&before.items[b], &after.items[a]);
        match (&ib.what, &ia.what) {
            (What::Props(x), What::Props(y)) => {
                if x != y {
                    self.diff(Diff::Props(b, a));
                }
            }
            (What::Tag(old), What::Tag(new)) => match (old, new) {
                (None, None) => {}
                (Some(old), Some(new)) if *new < new_from => {
                    if old != new {
                        self.diff(plain(b, old.to_string(), new.to_string()));
                    }
                }
                (Some(old), Some(new)) => {
                    self.tags
                        .insert((before.occs[ib.occ as usize].path.clone(), *old, *new));
                }
                (old, new) => self.diff(plain(b, format!("{old:?}"), format!("{new:?}"))),
            },
            _ => self.diff(plain(b, "a different cut point".into(), "-".into())),
        }
    }
}

/// The graphs of a batch of cut points, one for each side, and the values to compare.
struct Batch<'a, 'b> {
    cb: Cone<'a, 'b>,
    ca: Cone<'a, 'b>,
    vals: Vec<(usize, Edge, Edge)>,
}

impl<'a, 'b> Batch<'a, 'b> {
    fn new(before: &'b Side<'a>, after: &'b Side<'a>) -> Self {
        Batch {
            cb: Cone::new(before),
            ca: Cone::new(after),
            vals: Vec::new(),
        }
    }

    /// The nodes of both graphs so far.
    fn size(&self) -> usize {
        self.cb.memo.len() + self.ca.memo.len()
    }
}

/// Simulates a batch and compares its values.
fn flush(batch: Batch<'_, '_>, found: &mut Found, name: &str, (seed, words): (u64, u32)) {
    let Batch { cb, ca, vals } = batch;
    if vals.is_empty() {
        return;
    }
    found.batches += 1;
    let (sb, sa) = match (simulate(cb, seed, words), simulate(ca, seed, words)) {
        (Ok(b), Ok(a)) => (b, a),
        (Err(Fail(m)), _) | (_, Err(Fail(m))) => {
            found.diff(Diff::Done(mismatch(name, "the simulation", m, "-".into())));
            return;
        }
    };
    for (item, eb, ea) in vals {
        for w in 0..words as usize {
            let (x, y) = (sb.word(eb, w), sa.word(ea, w));
            if x != y {
                let lane = (x ^ y).trailing_zeros();
                found.diff(Diff::Value {
                    at: item,
                    pattern: u32::try_from(w).unwrap_or(0) * 64 + lane,
                    before: x,
                    after: y,
                });
                break;
            }
        }
    }
}

/// The nodes of both graphs of a batch together at `words` words of values for each node: a node
/// costs `PER_NODE + 8 x words` bytes. At least one, so that a batch always makes progress.
fn batch_nodes(words: u32) -> usize {
    (BATCH_BYTES / (PER_NODE + 8 * words as usize)).max(1)
}

/// The estimated cost of the pair `(b, a)`: the nodes of the module that holds the cut point of
/// the hierarchy for a value (this understates a cone that crosses instances), one for a text
/// that is only compared.
fn pair_cost(before: &Side<'_>, b: usize) -> u64 {
    let item = &before.items[b];
    match &item.what {
        What::Val(_) => {
            let module = before.occs[item.occ as usize].module.raw();
            before.sizes.get(&module).copied().unwrap_or(1).max(1)
        }
        _ => 1,
    }
}

/// What a unit needs besides its pairs.
#[derive(Clone, Copy)]
struct Run {
    /// The seed of the patterns.
    seed: u64,
    /// The words of 64 patterns.
    words: u32,
    /// The first region tag that the copy made.
    new_from: u32,
    /// The nodes of a batch.
    limit: usize,
}

/// The estimated cost of each pair.
fn pair_costs(before: &Side<'_>, pairs: &[(usize, usize)]) -> Vec<u64> {
    pairs.iter().map(|&(b, _)| pair_cost(before, b)).collect()
}

/// How the cut points are cut into units and batched: the defaults in every flow, set by the
/// tests.
#[derive(Clone, Copy)]
struct Tune {
    /// The most units.
    max_units: usize,
    /// The fewest cut points of a unit.
    min_len: usize,
    /// The nodes of a batch; `None` for `batch_nodes(words)`.
    batch: Option<usize>,
}

impl Default for Tune {
    fn default() -> Self {
        Tune {
            max_units: MAX_UNITS,
            min_len: UNIT,
            batch: None,
        }
    }
}

/// The cut of the pairs into units of about equal cost: the ranges of `pairs`, in order. A unit
/// ends when its cost reaches the total over `max_units` and it holds `min_len` pairs; the last
/// takes the rest. The cut depends on the pairs and the costs only.
fn split(costs: &[u64], tune: Tune) -> Vec<std::ops::Range<usize>> {
    let total: u64 = costs.iter().sum();
    let target = total.div_ceil(tune.max_units.max(1) as u64).max(1);
    let mut out = Vec::new();
    let (mut from, mut acc) = (0usize, 0u64);
    for (i, c) in costs.iter().enumerate() {
        acc += c;
        let last = out.len() + 1 >= tune.max_units;
        if !last && acc >= target && i + 1 - from >= tune.min_len {
            out.push(from..i + 1);
            from = i + 1;
            acc = 0;
        }
    }
    if from < costs.len() {
        out.push(from..costs.len());
    }
    out
}

/// A difference of the cut point `at` of the hierarchy with two texts.
fn plain(at: usize, before: String, after: String) -> Diff {
    Diff::Plain { at, before, after }
}

/// One unit: the pairs `(hierarchy item, copy item)` of the same name.
///
/// Bound of the work: a node of a cone is built once for each batch (the memo of the cone), and
/// a batch ends, after the cut point that crossed it, when the two graphs together hold
/// `batch_nodes(words)` nodes; a shared cone is therefore built again at most once for each
/// batch, and the work of a batch is at most that many nodes plus the one cone of its last cut
/// point (which no cut point can avoid).
///
/// Bound of the memory: the nodes of a batch cost `PER_NODE + words x 8` bytes each, so a unit
/// holds at most `BATCH_BYTES` plus the cone of the cut point that ended the batch; the check
/// holds that for each running unit, that is for each thread.
fn unit(
    before: &Side<'_>,
    after: &Side<'_>,
    pairs: &[(usize, usize)],
    name: &str,
    run: &Run,
) -> Found {
    let Run {
        seed,
        words,
        new_from,
        limit,
    } = *run;
    let mut found = Found::default();
    let mut batch = Batch::new(before, after);
    for &(b, a) in pairs {
        let (ib, ia) = (&before.items[b], &after.items[a]);
        match (&ib.what, &ia.what) {
            (What::Val(l1), What::Val(l2)) => {
                match (batch.cb.edge(ib.occ, *l1), batch.ca.edge(ia.occ, *l2)) {
                    (Ok(x), Ok(y)) => batch.vals.push((b, x, y)),
                    (Err(Fail(m)), _) => found.diff(plain(b, m, "-".into())),
                    (_, Err(Fail(m))) => found.diff(plain(b, "-".into(), m)),
                }
                if batch.size() >= limit {
                    let full = std::mem::replace(&mut batch, Batch::new(before, after));
                    flush(full, &mut found, name, (seed, words));
                }
            }
            _ => found.text_pair(before, after, (b, a), new_from),
        }
    }
    flush(batch, &mut found, name, (seed, words));
    found
}

/// The check of the pass `inline`: the hierarchy against the copy. It counts, for the metrics of
/// the step, the pairs of values that the structural hash proved and the pairs that the
/// simulation compared.
#[derive(Debug, Default)]
pub struct InlineRefinement {
    proved: AtomicU64,
    simulated: AtomicU64,
    /// Whether the check made its two counts.
    ran: AtomicBool,
}

impl InlineRefinement {
    /// Records the counts of the last check as the metrics of the step.
    pub fn emit_metrics(&self, env: &mut Env) {
        if !self.ran.load(Ordering::Relaxed) {
            return;
        }
        for (name, count) in [
            ("hash_proved", &self.proved),
            ("simulated", &self.simulated),
        ] {
            let v = count.load(Ordering::Relaxed);
            // Counts are exact in a float up to 2^53.
            #[allow(clippy::cast_precision_loss)]
            env.events
                .metric(None, &format!("synth.lower.inline_check.{name}"), v as f64);
        }
    }
}

impl Check<BitSubject> for InlineRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        (): &(),
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let top_b = single_top(&before.tops)?;
        let name = before.ir.module_name(top_b).to_owned();
        // The top of the copy is the module of the same name: a module that nothing instantiates
        // besides it is no second top of the check.
        let roots = after.ir.roots();
        let top_a = match roots.iter().find(|m| after.ir.module_name(**m) == name) {
            Some(m) => *m,
            None => single_top(&roots)?,
        };
        let sides = env.live.phase("inline_check_sides");
        let side = |ir, top| Side::new(ir, top);
        let (sb, sa) = match (side(&before.ir, top_b), side(&after.ir, top_a)) {
            (Ok(b), Ok(a)) => (b, a),
            (Err(m), _) | (_, Err(m)) => {
                return Ok(vec![mismatch(&name, "hierarchy", m, "-".into())]);
            }
        };
        let (pairs, lone) = join_pairs(&sb, &sa)?;
        drop(sides);
        let words = patterns.div_ceil(64).clamp(1, MAX_WORDS);
        let seed = env.rng(craft_kernel::TaskKey(2)).next_u64();
        let new_from = before.regions.len();
        let hashed = {
            let _hash = env.live.phase("inline_check_hash");
            prove(&sb, &sa, &pairs, &env.job, Tune::default())?
        };
        drop(pairs);
        let _cones = env.live.phase("inline_check_cones");
        let run = (seed, words, new_from);
        let (all, _) = compare(
            &sb,
            &sa,
            &hashed.rest,
            &name,
            run,
            &env.job,
            Tune::default(),
        )?;
        self.proved.store(hashed.proved as u64, Ordering::Relaxed);
        self.simulated
            .store(hashed.simulated as u64, Ordering::Relaxed);
        self.ran.store(true, Ordering::Relaxed);
        report(&name, &sb, &sa, lone, all)
    }
}

/// The differences in the order of the report: the cut points that one side lacks, what the
/// units found, then the keys that two cut points of a side share. A clash comes last and
/// `resolve` does not count a clash of two equal names, so it never takes the place of a
/// difference of values.
fn report(
    name: &str,
    sb: &Side<'_>,
    sa: &Side<'_>,
    lone: Vec<Lone>,
    found: Vec<Diff>,
) -> Result<Vec<Mismatch>, Diagnostic> {
    let mut diffs: Vec<Diff> = Vec::new();
    diffs.extend(lone.into_iter().map(|(hier, i)| Diff::Lone(hier, i)));
    diffs.extend(found);
    for (hier, side) in [(true, sb), (false, sa)] {
        diffs.extend(side.clashes()?.into_iter().map(|i| Diff::Clash(hier, i)));
    }
    Ok(resolve(name, sb, sa, diffs))
}

/// Compares the pairs in units of about equal cost, on all threads, and returns what the units
/// found, in the order of the pairs, with the number of batches that were simulated. `run` is
/// `(seed, words, new_from)`.
fn compare(
    sb: &Side<'_>,
    sa: &Side<'_>,
    pairs: &[(usize, usize)],
    name: &str,
    run: (u64, u32, u32),
    job: &craft_kernel::Job,
    tune: Tune,
) -> Result<(Vec<Diff>, usize), Diagnostic> {
    let (seed, words, new_from) = run;
    let limit = tune.batch.unwrap_or_else(|| batch_nodes(words)).max(1);
    let run = Run {
        seed,
        words,
        new_from,
        limit,
    };
    let costs = pair_costs(sb, pairs);
    let units: Vec<(&[(usize, usize)], u64)> = split(&costs, tune)
        .into_iter()
        .map(|r| (&pairs[r.clone()], costs[r].iter().sum()))
        .collect();
    let found = craft_kernel::try_map_costed(
        &units,
        |u| u.1,
        |_, u| {
            job.check()?;
            Ok(unit(sb, sa, u.0, name, &run))
        },
    )?;
    let mut out = Vec::new();
    let mut tags: Vec<TagRow> = Vec::new();
    let mut batches = 0;
    for f in found {
        out.extend(f.diffs);
        tags.extend(f.tags);
        batches += f.batches;
    }
    out.extend(tag_rows(name, tags).into_iter().map(Diff::Done));
    Ok((out, batches))
}

/// The texts of the first `MAX_LISTED` of `diffs`, serially. A cut point is described once for
/// each distinct module (`Describer`), so a systematic difference costs the same as a single one.
fn resolve(name: &str, sb: &Side<'_>, sa: &Side<'_>, diffs: Vec<Diff>) -> Vec<Mismatch> {
    let (mut db, mut da) = (Describer::new(sb), Describer::new(sa));
    let mut out = Vec::new();
    for d in diffs {
        // A clash of two equal names makes no entry, so it takes no place in the report.
        if out.len() >= MAX_LISTED {
            break;
        }
        match d {
            Diff::Lone(true, i) => {
                let n = db.name_of(&sb.items[i]);
                out.push(mismatch(name, &n, "present".into(), "absent".into()));
            }
            Diff::Lone(false, i) => {
                let n = da.name_of(&sa.items[i]);
                out.push(mismatch(name, &n, "absent".into(), "present".into()));
            }
            Diff::Value {
                at,
                pattern,
                before,
                after,
            } => out.push(Mismatch {
                unit: name.to_owned(),
                what: db.name_of(&sb.items[at]),
                pattern,
                before: text(before),
                after: text(after),
            }),
            Diff::Props(hier, copy) => {
                let (what, before) = db.describe(&sb.items[hier]);
                let after = da.describe(&sa.items[copy]).1;
                out.push(mismatch(
                    name,
                    &what,
                    before.unwrap_or_else(|| "?".into()),
                    after.unwrap_or_else(|| "?".into()),
                ));
            }
            Diff::Plain { at, before, after } => {
                let n = db.name_of(&sb.items[at]);
                out.push(mismatch(name, &n, before, after));
            }
            Diff::Clash(hier, i) => {
                let (side, d) = if hier { (sb, &mut db) } else { (sa, &mut da) };
                let (x, y) = (d.name_of(&side.items[i]), d.name_of(&side.items[i + 1]));
                // Two cut points of one name are no clash: the name is the key.
                if x != y {
                    out.push(mismatch(name, "one key for two names", x, y));
                }
            }
            Diff::Done(m) => out.push(m),
        }
    }
    out
}

/// A cut point that only one side has, by its place: `true` when the hierarchy has it, and its
/// index in the list of that side. Its name is made only for the ones that are reported.
type Lone = (bool, usize);

/// The pairs of the same name (hierarchy index, copy index) and the cut points that only one
/// side has, at most `MAX_LISTED` of them.
type Joined = (Vec<(usize, usize)>, Vec<Lone>);

/// The pairs of the join and the cut points that it reports.
#[cfg(test)]
type Reported = (Vec<(usize, usize)>, Vec<Mismatch>);

/// The join of the two lists by key, in chunks of the hierarchy list on all threads: a chunk
/// takes the part of the copy list between the first keys of its own and of the next chunk, so
/// the parts are disjoint and the result is the one of one pass. The pairs are 16 bytes each,
/// the matched cut points of the design.
fn join_pairs(sb: &Side<'_>, sa: &Side<'_>) -> Result<Joined, Diagnostic> {
    let starts: Vec<usize> = (0..sb.items.len()).step_by(JOIN_CHUNK).collect();
    let joined = craft_kernel::try_map(&starts, |c, &lo| {
        let hi = (lo + JOIN_CHUNK).min(sb.items.len());
        let from = if c == 0 {
            0
        } else {
            sa.items.partition_point(|x| x.key < sb.items[lo].key)
        };
        let to = if hi == sb.items.len() {
            sa.items.len()
        } else {
            sa.items.partition_point(|x| x.key < sb.items[hi].key)
        };
        Ok(join_names((sb, lo..hi), (sa, from..to)))
    })?;
    let mut lone: Vec<Lone> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (p, m) in joined {
        pairs.extend(p);
        lone.extend(m);
    }
    if sb.items.is_empty() {
        let (p, m) = join_names((sb, 0..0), (sa, 0..sa.items.len()));
        pairs.extend(p);
        lone.extend(m);
    }
    lone.truncate(MAX_LISTED);
    Ok((pairs, lone))
}

/// `join_pairs` with the texts of the cut points that only one side has.
#[cfg(test)]
fn join_sides(name: &str, sb: &Side<'_>, sa: &Side<'_>) -> Result<Reported, Diagnostic> {
    let (pairs, lone) = join_pairs(sb, sa)?;
    let diffs = lone.into_iter().map(|(h, i)| Diff::Lone(h, i)).collect();
    Ok((pairs, resolve(name, sb, sa, diffs)))
}

/// The merge join by name of a part of the hierarchy list and a part of the copy list: the
/// pairs, and the first `MAX_LISTED` cut points that only one side has (a report holds no
/// more, and the text of a name is costly to make).
fn join_names(
    (sb, hrange): (&Side<'_>, std::ops::Range<usize>),
    (sa, crange): (&Side<'_>, std::ops::Range<usize>),
) -> Joined {
    let (hier, hier_at) = (&sb.items[hrange.clone()], hrange.start);
    let (copy, copy_at) = (&sa.items[crange.clone()], crange.start);
    let mut lone: Vec<Lone> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let (mut ih, mut ic) = (0, 0);
    while ih < hier.len() || ic < copy.len() {
        let ord = match (hier.get(ih), copy.get(ic)) {
            (Some(x), Some(y)) => x.key.cmp(&y.key),
            (Some(_), None) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Greater,
        };
        match ord {
            std::cmp::Ordering::Equal => {
                pairs.push((hier_at + ih, copy_at + ic));
                ih += 1;
                ic += 1;
            }
            std::cmp::Ordering::Less => {
                if !hier[ih].optional && lone.len() < MAX_LISTED {
                    lone.push((true, hier_at + ih));
                }
                ih += 1;
            }
            std::cmp::Ordering::Greater => {
                if lone.len() < MAX_LISTED {
                    lone.push((false, copy_at + ic));
                }
                ic += 1;
            }
        }
    }
    (pairs, lone)
}

/// The new tags of the copy: one new tag for each tag of each occurrence, and the other way
/// round.
fn tag_rows(name: &str, mut tags: Vec<TagRow>) -> Vec<Mismatch> {
    let mut out = Vec::new();
    tags.sort();
    tags.dedup();
    for w in tags.windows(2) {
        if (&w[0].0, w[0].1) == (&w[1].0, w[1].1) {
            out.push(mismatch(
                name,
                &format!("tag {} of {}", w[0].1, w[0].0),
                format!("{} and {}", w[0].2, w[1].2),
                "one new tag".into(),
            ));
        }
    }
    tags.sort_by(|a, b| (a.2, &a.0, a.1).cmp(&(b.2, &b.0, b.1)));
    for w in tags.windows(2) {
        // A body that stays shared is copied once for all the occurrences of its boundary, so
        // two paths may have one new tag; one path may not have two old tags on it.
        if w[0].2 == w[1].2 && w[0].0 == w[1].0 {
            out.push(mismatch(
                name,
                &format!("new tag {}", w[0].2),
                format!("{}:{} and {}:{}", w[0].0, w[0].1, w[1].0, w[1].1),
                "one old tag".into(),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_kernel::determinism_check;

    /// A top that instantiates `n` leaves, each with a gate.
    fn design(n: usize) -> String {
        let head = "sc.bit 1\nmodule \"leaf\" {\n  %1 = input \"a\" 0\n  %2 = and %1, ~%1\n  output \"y\" 0 %2\n}\nmodule \"top\" {\n  %1 = input \"x\" 0\n";
        let insts: Vec<String> = (0..n)
            .map(|i| format!("  %{} = inst \"leaf\" \"u{i}\" (%1)\n", i + 2))
            .collect();
        format!("{head}{}  output \"o\" 0 %{}\n}}\n", insts.concat(), n + 1)
    }

    fn summary(ir: &BitIr, top: BModuleId) -> (Vec<String>, Vec<Hash>, usize, usize) {
        let side = Side::new(ir, top).unwrap();
        let (pairs, diffs) = join_sides("top", &side, &side).unwrap();
        (
            side.occs.iter().map(|o| o.path.clone()).collect(),
            side.items.iter().map(|i| i.key).collect(),
            pairs.len(),
            diffs.len(),
        )
    }

    /// A top with `n` outputs, each read from its own instance of a leaf; the instance `odd`
    /// is of a leaf that computes another value.
    fn outputs(n: usize, odd: Option<usize>) -> String {
        let head = "sc.bit 1\nmodule \"leaf\" {\n  %1 = input \"a\" 0\n  %2 = and %1, ~%1\n  output \"y\" 0 %2\n}\nmodule \"other\" {\n  %1 = input \"a\" 0\n  %2 = and %1, %1\n  output \"y\" 0 %2\n}\nmodule \"top\" {\n  %1 = input \"x\" 0\n";
        let insts: Vec<String> = (0..n)
            .map(|i| {
                let module = if odd == Some(i) { "other" } else { "leaf" };
                format!("  %{} = inst \"{module}\" \"u{i}\" (%1)\n", i + 2)
            })
            .collect();
        let outs: Vec<String> = (0..n)
            .map(|i| format!("  output \"o{i}\" 0 %{}\n", i + 2))
            .collect();
        format!("{head}{}{}}}\n", insts.concat(), outs.concat())
    }

    /// What `compare` finds between the hierarchy and a copy of it (the same design, with the
    /// instance `odd` of another leaf in the copy), and the number of batches and units.
    fn found(n: usize, odd: Option<usize>, tune: Tune) -> (Vec<(String, u32)>, usize, usize) {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let before = craft_bit::text::parse(&outputs(n, None), "b", &mut txn).unwrap();
        let after = craft_bit::text::parse(&outputs(n, odd), "a", &mut txn).unwrap();
        let top = |ir: &BitIr| {
            ir.modules()
                .into_iter()
                .find(|m| ir.module_name(*m) == "top")
                .unwrap()
        };
        let (sb, sa) = (
            Side::new(&before, top(&before)).unwrap(),
            Side::new(&after, top(&after)).unwrap(),
        );
        let (pairs, missing) = join_sides("top", &sb, &sa).unwrap();
        assert_eq!(missing.len(), 0);
        let units = split(&pair_costs(&sb, &pairs), tune).len();
        let job = craft_kernel::Job::default();
        let (diffs, batches) = compare(&sb, &sa, &pairs, "top", (7, 1, 0), &job, tune).unwrap();
        let diffs = resolve("top", &sb, &sa, diffs);
        let diffs = diffs.into_iter().map(|m| (m.what, m.pattern)).collect();
        (diffs, batches, units)
    }

    const SPLIT: Tune = Tune {
        max_units: 7,
        min_len: 4,
        batch: None,
    };

    #[test]
    fn a_flush_after_every_cut_point_gives_the_answer_of_the_default_limit() {
        let flush_each = Tune {
            batch: Some(1),
            ..SPLIT
        };
        let (plain, plain_batches, units) = found(600, Some(500), SPLIT);
        let (each, each_batches, _) = found(600, Some(500), flush_each);
        assert_eq!(plain, each);
        // A batch for each cut point at the limit of one node; one for each unit at the default.
        assert_eq!(
            each_batches, 1200,
            "the 600 outputs and the 600 instance inputs"
        );
        assert_eq!(plain_batches, units);
        assert!(units > 1 && plain_batches < 1200, "{units} {plain_batches}");
        // The difference that stands after hundreds of flushes is found, once.
        assert_eq!(each.len(), 1, "{each:?}");
        assert_eq!(each[0].0, "out500");
    }

    #[test]
    fn a_design_equal_to_its_copy_has_no_difference_at_any_limit() {
        for batch in [Some(1), Some(37), None] {
            let (diffs, _, _) = found(300, None, Tune { batch, ..SPLIT });
            assert!(diffs.is_empty(), "{batch:?}: {diffs:?}");
        }
    }

    #[test]
    fn the_units_and_their_answer_are_the_same_at_any_thread_count() {
        let tune = Tune {
            batch: Some(40),
            ..SPLIT
        };
        let (diffs, batches, units) = determinism_check(|| found(500, Some(123), tune));
        assert!(units > 1);
        assert_eq!(diffs.len(), 1, "{diffs:?}");
        assert!(batches > units);
    }

    #[test]
    fn the_units_are_cut_by_cost_and_cover_the_pairs_in_order() {
        let mut costs = vec![100u64; 8];
        costs.extend(vec![1u64; 800]);
        let tune = Tune {
            max_units: 4,
            min_len: 1,
            batch: None,
        };
        let cuts = split(&costs, tune);
        let total: u64 = costs.iter().sum();
        assert!(cuts.len() <= 4);
        assert_eq!(cuts[0].start, 0);
        assert!(cuts.windows(2).all(|w| w[0].end == w[1].start));
        assert_eq!(cuts.last().unwrap().end, costs.len());
        // No unit holds more than its share and the one pair that crossed it.
        for c in &cuts {
            let cost: u64 = costs[c.clone()].iter().sum();
            assert!(cost <= total.div_ceil(4) + 100, "{c:?} {cost}");
        }
        // The same input gives the same cut.
        assert_eq!(split(&costs, tune), cuts);
    }

    #[test]
    fn a_value_costs_the_nodes_of_its_module_and_a_text_costs_one() {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let ir = craft_bit::text::parse(&outputs(5, None), "b", &mut txn).unwrap();
        let top = ir
            .modules()
            .into_iter()
            .find(|m| ir.module_name(*m) == "top")
            .unwrap();
        let side = Side::new(&ir, top).unwrap();
        let pairs: Vec<(usize, usize)> = (0..side.items.len()).map(|i| (i, i)).collect();
        let module_nodes = ir.nodes_of(top).len() as u64;
        assert!(module_nodes > 1);
        assert!(side.items.iter().any(|i| matches!(i.what, What::Val(_))));
        for (i, c) in pair_costs(&side, &pairs).into_iter().enumerate() {
            match side.items[i].what {
                What::Val(_) if side.items[i].occ == 0 => {
                    assert_eq!(
                        c,
                        module_nodes,
                        "{}",
                        Describer::new(&side).name_of(&side.items[i])
                    );
                }
                What::Val(_) => assert!(c >= 1),
                _ => assert_eq!(c, 1),
            }
        }
    }

    #[test]
    fn a_cut_point_is_a_hash_and_its_name_is_made_again_when_it_is_reported() {
        // The memory of a side is its cut points: 48 bytes each, never the text of a name.
        assert!(
            std::mem::size_of::<Item>() <= 48,
            "{}",
            std::mem::size_of::<Item>()
        );
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let ir = craft_bit::text::parse(&outputs(5, None), "b", &mut txn).unwrap();
        let top = ir
            .modules()
            .into_iter()
            .find(|m| ir.module_name(*m) == "top")
            .unwrap();
        let side = Side::new(&ir, top).unwrap();
        let mut d = Describer::new(&side);
        let mut names: Vec<String> = side.items.iter().map(|i| d.name_of(i)).collect();
        names.sort();
        assert!(names.contains(&"out3".to_owned()), "{names:?}");
        assert!(names.contains(&"u3#inst_in0".to_owned()), "{names:?}");
        assert!(names.iter().all(|n| n != "?"), "{names:?}");
    }

    #[test]
    fn a_design_that_differs_everywhere_lists_at_most_the_listed_differences() {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let before = craft_bit::text::parse(&outputs(300, None), "b", &mut txn).unwrap();
        let after = craft_bit::text::parse(&outputs(100, None), "a", &mut txn).unwrap();
        let top = |ir: &BitIr| {
            ir.modules()
                .into_iter()
                .find(|m| ir.module_name(*m) == "top")
                .unwrap()
        };
        let (sb, sa) = (
            Side::new(&before, top(&before)).unwrap(),
            Side::new(&after, top(&after)).unwrap(),
        );
        let (_, missing) = join_sides("top", &sb, &sa).unwrap();
        assert_eq!(missing.len(), MAX_LISTED, "{}", missing.len());
        assert!(missing.iter().all(|m| m.what != "?"));
    }

    #[test]
    fn the_cut_points_of_one_scope_are_next_to_each_other() {
        // 40 copies of a module with two instances: each scope `m<i>` has two cut points.
        let mids: Vec<String> = (0..40)
            .map(|i| format!("  %{} = inst \"mid\" \"m{i}\" (%1)\n", i + 2))
            .collect();
        let text = format!(
            "sc.bit 1\nmodule \"leaf\" {{\n  %1 = input \"a\" 0\n  %2 = and %1, ~%1\n  output \"y\" 0 %2\n}}\nmodule \"mid\" {{\n  %1 = input \"a\" 0\n  %2 = inst \"leaf\" \"p\" (%1)\n  %3 = inst \"leaf\" \"q\" (%1)\n  %4 = and %2, %3\n  output \"y\" 0 %4\n}}\nmodule \"top\" {{\n  %1 = input \"x\" 0\n{}  output \"o\" 0 %2\n}}\n",
            mids.concat()
        );
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let ir = craft_bit::text::parse(&text, "b", &mut txn).unwrap();
        let top = ir
            .modules()
            .into_iter()
            .find(|m| ir.module_name(*m) == "top")
            .unwrap();
        let side = Side::new(&ir, top).unwrap();
        let mut d = Describer::new(&side);
        let scopes: Vec<String> = side
            .items
            .iter()
            .map(|i| {
                let n = d.name_of(i);
                craft_core::hier_name::split_leaf(&n)
                    .0
                    .map_or(String::new(), str::to_owned)
            })
            .collect();
        assert_eq!(
            scopes.iter().filter(|s| *s == "m7").count(),
            2,
            "{scopes:?}"
        );
        // A scope is one run of the list: its first and its last cut point have no other scope
        // between them.
        let mut seen: Vec<&String> = Vec::new();
        for s in &scopes {
            if seen.last() != Some(&s) {
                assert!(!seen.contains(&s), "{s} is split: {scopes:?}");
                seen.push(s);
            }
        }
    }

    /// A top with one latch whose description differs by its keep flag.
    fn latch(keep: bool) -> String {
        let k = if keep { " keep" } else { "" };
        format!(
            "sc.bit 1\nmodule \"top\" {{\n  %1 = input \"x\" 0\n  %2 = latch \"r\" en %1 d %1{k}\n  output \"o\" 0 %2\n}}\n"
        )
    }

    fn top_of(ir: &BitIr) -> BModuleId {
        ir.modules()
            .into_iter()
            .find(|m| ir.module_name(*m) == "top")
            .unwrap()
    }

    #[test]
    fn a_description_that_differs_is_reported_with_both_texts() {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let before = craft_bit::text::parse(&latch(true), "b", &mut txn).unwrap();
        let after = craft_bit::text::parse(&latch(false), "a", &mut txn).unwrap();
        let (sb, sa) = (
            Side::new(&before, top_of(&before)).unwrap(),
            Side::new(&after, top_of(&after)).unwrap(),
        );
        let (pairs, lone) = join_pairs(&sb, &sa).unwrap();
        assert_eq!(lone.len(), 0);
        let job = craft_kernel::Job::default();
        let (found, _) = compare(&sb, &sa, &pairs, "top", (7, 1, 0), &job, SPLIT).unwrap();
        let out = resolve("top", &sb, &sa, found);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].what, "r#props");
        assert!(out[0].before.contains("keep=true"), "{}", out[0].before);
        assert!(out[0].after.contains("keep=false"), "{}", out[0].after);
    }

    #[test]
    fn two_names_with_one_key_in_a_side_are_found_and_reported() {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let ir = craft_bit::text::parse(&outputs(40, None), "b", &mut txn).unwrap();
        let mut side = Side::new(&ir, top_of(&ir)).unwrap();
        assert_eq!(side.clashes().unwrap().len(), 0);
        // Give two different names one key, as a collision of the hash would.
        side.items[5].key = side.items[6].key;
        assert_eq!(side.clashes().unwrap(), vec![5]);
        let out = resolve("top", &side, &side, vec![Diff::Clash(true, 5)]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].what, "one key for two names");
        assert_ne!(out[0].before, out[0].after);
    }

    /// Modules `pair` that hold a latch and a fixed cell of one name, four of them, and the
    /// leaves of `outputs`; the instance `odd` is of another leaf.
    fn same_names(odd: Option<usize>) -> String {
        let head = "sc.bit 1\nmodule \"leaf\" {\n  %1 = input \"a\" 0\n  %2 = and %1, ~%1\n  output \"y\" 0 %2\n}\nmodule \"other\" {\n  %1 = input \"a\" 0\n  %2 = and %1, %1\n  output \"y\" 0 %2\n}\nmodule \"pair\" {\n  %1 = input \"a\" 0\n  %2 = latch \"r\" en %1 d %1\n  %3 = fixed lib 0 \"r\" (0 %1) -> (1)\n  output \"y\" 0 %2\n}\nmodule \"top\" {\n  %1 = input \"x\" 0\n";
        let module = if odd.is_some() { "other" } else { "leaf" };
        let mut lines: Vec<String> = (0..4)
            .map(|i| format!("  %{} = inst \"pair\" \"p{i}\" (%1)\n", i + 2))
            .collect();
        lines.push(format!("  %6 = inst \"{module}\" \"u\" (%1)\n"));
        lines.extend((0..4).map(|i| format!("  output \"q{i}\" 0 %{}\n", i + 2)));
        lines.push("  output \"o\" 0 %6\n".to_owned());
        let body = lines.concat();
        format!("{head}{body}}}\n")
    }

    #[test]
    fn equal_names_of_a_latch_and_a_cell_hide_no_difference_of_values() {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let before = craft_bit::text::parse(&same_names(None), "b", &mut txn).unwrap();
        let after = craft_bit::text::parse(&same_names(Some(0)), "a", &mut txn).unwrap();
        let (sb, sa) = (
            Side::new(&before, top_of(&before)).unwrap(),
            Side::new(&after, top_of(&after)).unwrap(),
        );
        let (pairs, lone) = join_pairs(&sb, &sa).unwrap();
        assert_eq!(lone.len(), 0);
        let job = craft_kernel::Job::default();
        let (found, _) = compare(&sb, &sa, &pairs, "top", (7, 1, 0), &job, SPLIT).unwrap();
        let out = report("top", &sb, &sa, lone, found).unwrap();
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].what, "out4");
        assert_eq!(sb.clashes().unwrap().len(), 0);
    }

    /// What the check makes of a design and its copy.
    struct Outcome {
        /// The reported differences.
        out: Vec<Mismatch>,
        /// The pairs of values proved by the hash and the pairs left to the simulation.
        proved: usize,
        simulated: usize,
        /// The pairs of values of the two designs.
        values: usize,
    }

    fn phases_of(before: &BitIr, after: &BitIr) -> Outcome {
        let (sb, sa) = (
            Side::new(before, top_of(before)).unwrap(),
            Side::new(after, top_of(after)).unwrap(),
        );
        let (pairs, lone) = join_pairs(&sb, &sa).unwrap();
        let values = pairs
            .iter()
            .filter(|(b, _)| matches!(sb.items[*b].what, What::Val(_)))
            .count();
        let job = craft_kernel::Job::default();
        let hashed = prove(&sb, &sa, &pairs, &job, SPLIT).unwrap();
        let (found, _) = compare(&sb, &sa, &hashed.rest, "top", (7, 1, 0), &job, SPLIT).unwrap();
        let out = report("top", &sb, &sa, lone, found).unwrap();
        Outcome {
            out,
            proved: hashed.proved,
            simulated: hashed.simulated,
            values,
        }
    }

    /// What the check makes of a design and its copy: the reported differences, the pairs of
    /// values proved by the hash and the pairs left to the simulation.
    fn both_phases(before: &str, after: &str) -> (Vec<Mismatch>, usize, usize) {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let before = craft_bit::text::parse(before, "b", &mut txn).unwrap();
        let after = craft_bit::text::parse(after, "a", &mut txn).unwrap();
        let o = phases_of(&before, &after);
        (o.out, o.proved, o.simulated)
    }

    /// A leaf that is the OR of its two inputs, as the AND of the complements.
    const OR_BY_AND: &str = "module \"leaf\" {\n  %1 = input \"a\" 0\n  %2 = input \"b\" 0\n  %3 = and ~%1, ~%2\n  output \"y\" 0 ~%3\n}\n";
    /// The same function as xor, and, xor: another structure.
    const OR_BY_XOR: &str = "module \"leaf\" {\n  %1 = input \"a\" 0\n  %2 = input \"b\" 0\n  %3 = xor %1, %2\n  %4 = and %1, %2\n  %5 = xor %3, %4\n  output \"y\" 0 %5\n}\n";

    fn or_design(leaf: &str, n: usize) -> String {
        let insts: Vec<String> = (0..n)
            .map(|i| format!("  %{} = inst \"leaf\" \"u{i}\" (%1, %2)\n", i + 3))
            .collect();
        let outs: Vec<String> = (0..n)
            .map(|i| format!("  output \"o{i}\" 0 %{}\n", i + 3))
            .collect();
        format!(
            "sc.bit 1\n{leaf}module \"top\" {{\n  %1 = input \"x\" 0\n  %2 = input \"y\" 0\n{}{}}}\n",
            insts.concat(),
            outs.concat()
        )
    }

    #[test]
    fn a_verbatim_copy_is_proved_by_the_hash_and_nothing_is_simulated() {
        let (out, proved, simulated) = both_phases(&outputs(40, None), &outputs(40, None));
        assert_eq!(out.len(), 0, "{out:?}");
        // The 40 outputs and the 40 instance inputs.
        assert_eq!((proved, simulated), (80, 0));
    }

    #[test]
    fn an_equal_function_of_another_structure_is_simulated_and_passes() {
        let (out, proved, simulated) =
            both_phases(&or_design(OR_BY_AND, 20), &or_design(OR_BY_XOR, 20));
        assert_eq!(out.len(), 0, "{out:?}");
        // The 20 outputs read the other structure; the 40 instance inputs are the same.
        assert_eq!((proved, simulated), (40, 20));
    }

    #[test]
    fn a_different_function_is_found_after_the_hash() {
        let (out, proved, simulated) = both_phases(&outputs(40, None), &outputs(40, Some(17)));
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].what, "out17");
        // The output of the odd leaf is the one pair that the hash leaves.
        assert_eq!((proved, simulated), (79, 1));
    }

    #[test]
    fn the_decimal_hash_is_the_hash_of_the_text() {
        for n in [0u32, 7, 10, 99, 100, 4_294_967_295] {
            assert_eq!(fnv_decimal(5, n), fnv(5, n.to_string().as_bytes()), "{n}");
        }
    }

    #[test]
    fn the_hash_folds_constants_and_equal_operands() {
        let (x, y) = (Hv { h: 10, neg: false }, Hv { h: 20, neg: false });
        let (zero, one) = (zero(), zero().flip(true));
        assert!(hv_and(x, zero) == zero && hv_and(zero, x) == zero);
        assert!(hv_and(x, one) == x && hv_and(one, x) == x);
        assert!(hv_and(x, x) == x && hv_and(x, x.flip(true)) == zero);
        assert!(hv_and(x, y) == hv_and(y, x));
        assert!(hv_xor(x, zero) == x && hv_xor(x, one) == x.flip(true));
        assert!(hv_xor(x, x) == zero && hv_xor(x, x.flip(true)) == one);
        assert!(hv_xor(x.flip(true), y) == hv_xor(x, y.flip(true)));
        assert!(hv_xor(x.flip(true), y) == hv_xor(x, y).flip(true));
        // Different operands, different hashes.
        assert!(hv_and(x, y) != hv_xor(x, y) && hv_and(x, y.flip(true)) != hv_and(x, y));
    }

    /// A hierarchy of two levels with gates and a register: the top holds two `mid`, each holds
    /// two `leaf`, and the ports are crossed and complemented on the way.
    const TWO_LEVELS: &str = "sc.bit 1
module \"leaf\" {
  %1 = input \"a\" 0
  %2 = input \"b\" 0
  %3 = and %1, %2
  %4 = dff \"q\" clk %1 d %3
  %5 = xor %3, %4
  output \"y\" 0 ~%5
}
module \"mid\" {
  %1 = input \"a\" 0
  %2 = input \"b\" 0
  %3 = inst \"leaf\" \"l0\" (%1, ~%2)
  %4 = inst \"leaf\" \"l1\" (%2, %1)
  %5 = and ~%3, %4
  output \"y\" 0 %5
}
module \"top\" {
  %1 = input \"x\" 0
  %2 = input \"y\" 0
  %3 = inst \"mid\" \"m0\" (%1, %2)
  %4 = inst \"mid\" \"m1\" (%2, ~%1)
  %5 = xor %3, %4
  output \"o\" 0 %5
}
";

    /// The design of `TWO_LEVELS` and its copy made by the pass `inline`.
    fn real_copy(text: &str) -> (BitIr, BitIr) {
        use craft_pass::Pass;
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let ir = craft_bit::text::parse(text, "b", &mut txn).unwrap();
        let mut subject = BitSubject {
            tops: ir.roots(),
            ir: ir.clone(),
            regions: craft_db::DpRegionTable::default(),
            libs: None,
            kept: Vec::new(),
        };
        let mut env = Env::default();
        crate::inline_pass::Inline::default()
            .run(&mut subject, &mut env)
            .unwrap();
        (ir, subject.ir)
    }

    #[test]
    fn the_real_copy_of_a_hierarchy_is_proved_by_the_hash_and_nothing_is_simulated() {
        let (before, after) = real_copy(TWO_LEVELS);
        let o = phases_of(&before, &after);
        assert_eq!(o.out.len(), 0, "{:?}", o.out);
        assert!(o.values >= 8, "{}", o.values);
        assert_eq!((o.proved, o.simulated), (o.values, 0));
    }

    /// A leaf whose output is its input through a gate, and a top that reads it through the
    /// output port, the input port or a boundary cell; `flip` complements that one hop.
    fn hop(kind: &str, flip: bool) -> String {
        let n = if flip { "~" } else { "" };
        match kind {
            // The driver of the output port of the callee.
            "output" => format!(
                "sc.bit 1\nmodule \"leaf\" {{\n  %1 = input \"a\" 0\n  %2 = and %1, %1\n  output \"y\" 0 {n}%2\n}}\nmodule \"top\" {{\n  %1 = input \"x\" 0\n  %2 = inst \"leaf\" \"u\" (%1)\n  output \"o\" 0 %2\n}}\n"
            ),
            // The literal that the instance binds to the input port.
            "input" => format!(
                "sc.bit 1\nmodule \"leaf\" {{\n  %1 = input \"a\" 0\n  %2 = and %1, %1\n  output \"y\" 0 %2\n}}\nmodule \"top\" {{\n  %1 = input \"x\" 0\n  %2 = inst \"leaf\" \"u\" ({n}%1)\n  output \"o\" 0 %2\n}}\n"
            ),
            // The input of a boundary cell that reads as a wire.
            _ => format!(
                "sc.bit 1\nmodule \"top\" {{\n  %1 = input \"x\" 0\n  %2 = fixed lib 0 \"b\" (0 {n}%1) -> (1) pin \"p\" scalar in\n  output \"o\" 0 %2\n}}\n"
            ),
        }
    }

    #[test]
    fn a_complement_at_a_hop_is_a_difference_and_no_proof() {
        for kind in ["output", "input", "cell"] {
            let (out, proved, simulated) = both_phases(&hop(kind, false), &hop(kind, true));
            // The output, and for the input hop the pin of the instance too.
            assert!(out.iter().any(|m| m.what == "out0"), "{kind}: {out:?}");
            assert!(out.len() <= 2, "{kind}: {out:?}");
            assert!(simulated >= 1, "{kind}: {proved} proved");
            // The same design with no flip is proved.
            let (out, _, simulated) = both_phases(&hop(kind, false), &hop(kind, false));
            assert_eq!((out.len(), simulated), (0, 0), "{kind}");
        }
    }

    /// Instances `p`, `q`, `r` of a leaf that read each other in a ring (the text refuses a loop,
    /// so the ring is closed on the rows), and an instance `s` of the same leaf of the two
    /// inputs, which the loop does not reach and which shares the sources `x` and `y`.
    fn ring(txn: &mut craft_db::Txn<'_>) -> BitIr {
        let text = "sc.bit 1\nmodule \"leaf\" {\n  %1 = input \"a\" 0\n  %2 = input \"b\" 0\n  %3 = and %1, %2\n  output \"y\" 0 %3\n}\nmodule \"top\" {\n  %1 = input \"x\" 0\n  %2 = input \"y\" 0\n  %3 = inst \"leaf\" \"p\" (%1, %2)\n  %4 = inst \"leaf\" \"q\" (%2, %3)\n  %5 = inst \"leaf\" \"r\" (%1, %4)\n  %6 = inst \"leaf\" \"s\" (%1, %2)\n  output \"o0\" 0 %4\n  output \"o1\" 0 %6\n}\n";
        let mut ir = craft_bit::text::parse(text, "b", txn).unwrap();
        let top = top_of(&ir);
        let insts = ir.insts_of(top);
        let outs: Vec<NodeId> = ir
            .nodes_of(top)
            .into_iter()
            .filter(|n| ir.node_kind(*n) == NodeKind::InstOut)
            .collect();
        // `p` reads the output of `r`.
        ir.set_inst_input(insts[0], 1, Lit::new(outs[2], false))
            .unwrap();
        ir
    }

    #[test]
    fn a_loop_of_bits_is_simulated_and_reported_and_the_next_pair_is_still_proved() {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let (before, after) = (ring(&mut txn), ring(&mut txn));
        let o = phases_of(&before, &after);
        // The cut points of the ring are left to the simulation, which finds the loop; the
        // cone of `s` and the other cut points are proved.
        assert!(o.simulated >= 1, "{} {}", o.proved, o.simulated);
        assert!(o.proved >= 1, "{} {}", o.proved, o.simulated);
        assert!(
            o.out.iter().any(|m| m.before.contains("a loop of bits")),
            "{:?}",
            o.out
        );
        assert!(o.out.iter().all(|m| m.what != "out1"), "{:?}", o.out);
    }

    #[test]
    fn the_hash_phase_leaves_the_same_pairs_at_any_thread_count() {
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let before = craft_bit::text::parse(&outputs(300, None), "b", &mut txn).unwrap();
        let after = craft_bit::text::parse(&outputs(300, Some(123)), "a", &mut txn).unwrap();
        let (sb, sa) = (
            Side::new(&before, top_of(&before)).unwrap(),
            Side::new(&after, top_of(&after)).unwrap(),
        );
        let (pairs, _) = join_pairs(&sb, &sa).unwrap();
        let job = craft_kernel::Job::default();
        let (rest, proved, simulated) = determinism_check(|| {
            let h = prove(&sb, &sa, &pairs, &job, SPLIT).unwrap();
            (h.rest, h.proved, h.simulated)
        });
        assert_eq!((proved, simulated), (599, 1));
        assert_eq!(rest.len(), 1);
    }

    #[test]
    fn a_batch_holds_the_bytes_of_its_nodes_and_values() {
        for words in [1, 4, MAX_WORDS] {
            let nodes = batch_nodes(words);
            assert!(nodes * (PER_NODE + 8 * words as usize) <= BATCH_BYTES);
            assert!((nodes + 1) * (PER_NODE + 8 * words as usize) > BATCH_BYTES);
        }
    }

    #[test]
    fn the_sides_and_their_join_are_the_same_at_any_thread_count() {
        let n = 3 * JOIN_CHUNK;
        let mut db = craft_db::Db::new();
        let mut txn = db.begin();
        let ir = craft_bit::text::parse(&design(n), "t", &mut txn).unwrap();
        let top = ir
            .modules()
            .into_iter()
            .find(|m| ir.module_name(*m) == "top")
            .unwrap();
        let (occs, items, pairs, diffs) = determinism_check(|| summary(&ir, top));
        assert_eq!(occs.len(), n + 1);
        assert!(items.len() > 2 * JOIN_CHUNK, "{}", items.len());
        assert!(items.windows(2).all(|w| w[0] < w[1]), "sorted and unique");
        assert_eq!((pairs, diffs), (items.len(), 0));
    }
}
