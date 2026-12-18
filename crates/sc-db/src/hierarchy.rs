//! The recorded hierarchy of a design: the instance tree that [`flatten`](crate::flatten())
//! took out of the netlist, the definition each instance is a copy of, and the blocks.
//!
//! A [`HierRecord`] is the extension `hier` of the design. It holds no row IDs of the
//! netlist: objects are named by their flat name (the path of instance names joined with `/`,
//! then the local name), so compaction cannot invalidate it. A flat cell or net belongs to
//! the scope whose path is the longest prefix of its name that ends in `/`
//! ([`HierRecord::scope_of`]).
//!
//! The record has two parts. The markers (the `blocks`, the copy links `origins`, the parameter-set links `sets` and the modules
//! `guarded` by a block with more than one occurrence) exist before any flatten:
//! `design.block` sets a marker, the `uniquify` stage of `synthesize` records the module each copy was made from.
//! The tree (`insts` and the rows that hang on them) is written by flatten. The tree is shared (`Arc`) between
//! records, so changing a marker copies only the markers.

use std::collections::HashMap;
use std::sync::Arc;

use sc_core::hier_name;
use sc_core::id::DpRegionId;
pub use sc_core::scope::ScopeState;
use sc_core::scope::ScopeTree;
use serde::{Deserialize, Serialize};

use crate::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use crate::column::Column;
use crate::ext::{Absorbed, CommitCx, ExtReader, Extension, ExtensionDef};
use crate::journal::Op;
use crate::tables::MasterRef;

/// The definitions that are blocks, sorted by name. The one reader of the markers: every pass
/// that needs the blocks reads them here.
pub fn blocks(d: &HierRecord) -> impl Iterator<Item = &str> {
    d.markers.blocks.iter().map(|&n| d.markers.text(n))
}

/// The record of `d` when it holds scopes (the design was flattened, or the stage `map` wrote the
/// scopes of an inlined body). The one test of "has a tree": a reader that takes scopes starts here.
#[must_use]
pub fn scoped(d: &crate::Design) -> Option<&HierRecord> {
    d.ext::<HierRecord>(&HIER)
        .filter(|r| !r.scopes().is_empty())
}

/// Marks "no parent" and "no representative" in the stored rows.
pub const NONE: u32 = u32::MAX;

/// One logical instance of the tree, in depth-first order. Row 0 is the top module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HInst {
    /// String of the path: `""` for the top, `u1/u2` for a nested instance.
    pub path: u32,
    /// String of the instance name in its parent.
    pub name: u32,
    /// Row of the parent instance, [`NONE`] for the top.
    pub parent: u32,
    /// String of the name of the module the instance was of when it was flattened.
    pub module: u32,
    /// String of the name of the definition that module is a copy of (the module itself when
    /// it is no copy).
    pub def: u32,
    /// How many cells of the parent precede this instance in the instance order of the
    /// parent. It keeps the order of the netlist when the hierarchy is written back.
    pub before_cells: u32,
    /// The place of the instance among the instances of its parent that have the same
    /// `before_cells`.
    pub seq: u32,
    /// What the record holds of the border of the scope: a kept scope has its ports, pins and
    /// nets in the rows below, a dissolved one has none. The top is kept.
    pub state: ScopeState,
}

/// A net as a scope names it: a string and a bit.
pub type NetKey = (u32, Option<i32>);

/// A port of the module of one logical instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HPort {
    /// Row of the instance.
    pub inst: u32,
    /// String of the port name.
    pub name: u32,
    /// Bit of a vector port.
    pub bit: Option<i32>,
    /// Direction code: input 0, output 1, inout 2.
    pub dir: u8,
    /// The net inside the module the port is on, as the module names it.
    pub local: Option<NetKey>,
}

/// A pin of a logical instance: the connection of one port in the parent scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HPin {
    /// Row of the instance.
    pub inst: u32,
    /// String of the port name.
    pub name: u32,
    /// Bit of a vector port.
    pub bit: Option<i32>,
    /// The net in the parent scope, as the parent names it.
    pub local: Option<NetKey>,
}

/// A net of the module of one logical instance, as the module names it, and the flat net it
/// is part of.
///
/// The flat net is not stored by name. `rep` is the row of the net of the class whose name the
/// flat net has: the row itself when this net is the representative. The flat name of a
/// representative row is derived: `<const0>` or `<const1>` for a net tied to a constant, else
/// the path of its instance and its local name. Only a net whose representative is not in the
/// rows of the same flatten (a net of the top module found again by a later flatten) has
/// `rep` equal to [`NONE`] and the name in `ext`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HNet {
    /// Row of the instance.
    pub inst: u32,
    /// String of the local name.
    pub name: u32,
    /// Bit of a vector net.
    pub bit: Option<i32>,
    /// The constant the net is tied to.
    pub constant: Option<bool>,
    /// Row of the representative net of the class, or [`NONE`].
    pub rep: u32,
    /// The flat name when `rep` is [`NONE`].
    pub ext: Option<NetKey>,
}

/// The declared range of a vector port or net of the module of one logical instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HBus {
    /// Row of the instance.
    pub inst: u32,
    /// String of the name.
    pub name: u32,
    /// The most significant bit as declared.
    pub msb: i32,
    /// The least significant bit as declared.
    pub lsb: i32,
    /// 0 for a vector port, 1 for a vector net.
    pub kind: u8,
}

/// A boundary buffer: the cell that keeps one port bit of a dissolved scope as an object, because a
/// constraint named it. The record row is what the timer reads to give the pin of the scope
/// `scope/port[bit]` as the output pin of the buffer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HBuf {
    /// Row of the dissolved scope the port bit belongs to.
    pub inst: u32,
    /// String of the port name.
    pub name: u32,
    /// Bit of a vector port, `None` for a scalar port.
    pub bit: Option<i32>,
    /// Direction code: input 0, output 1 (an `inout` bit has no buffer).
    pub dir: u8,
    /// String of the flat name of the buffer cell.
    pub cell: u32,
}

/// A sink that was behind a pin of a kept scope when `design.flatten` removed the border: the
/// pin of a cell below the pin's scope (for an input) or beyond it (for an output), or a port of
/// the top module. The rows of one pin are its far side; the timer reads them instead of the
/// joined flat net, on which a sink that was never behind the pin can sit (two ports of a scope
/// on one net, or a sweep that merged two equal nodes).
///
/// A cell is named as the rest of the record names objects, by the scope it is in and its local
/// name there, so no flat name is stored again ([`HierRecord::sink_cell`] joins them).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HSink {
    /// Row of the pin in [`HierRecord::pins`].
    pub pin: u32,
    /// Row of the scope the cell is in, in [`HierRecord::scopes`]; 0 for a port of the top module.
    pub scope: u32,
    /// String of the local name of the cell in its scope, [`NONE`] for a port of the top module.
    pub cell: u32,
    /// String of the name of the pin of the cell, or of the port of the top module.
    pub name: u32,
    /// Bit of a vector pin or port, apart from the name.
    pub bit: Option<i32>,
}

/// The markers: small, copied when one changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Markers {
    strings: Vec<String>,
    /// The definitions that are blocks, by name, sorted.
    blocks: Vec<u32>,
    /// (copy, origin), sorted by copy name: a copy has the content of its origin. Only
    /// `uniquify` writes these. The flatten that groups scopes writes none: its scopes of
    /// different content are modules of their own.
    origins: Vec<(u32, u32)>,
    /// (parameter set, definition), sorted by name: a module of another set of parameters of a
    /// definition. Its content differs from the definition; only the definition is shared.
    sets: Vec<(u32, u32)>,
    /// (module, definition of the block that reaches it): every module a block with more than
    /// one occurrence reaches, itself and its copies included, sorted by module name. A
    /// logical edit in one is refused.
    guarded: Vec<(u32, u32)>,
}

/// The instance tree and the rows that hang on it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    strings: Vec<String>,
    insts: Vec<HInst>,
    ports: Vec<HPort>,
    pins: Vec<HPin>,
    nets: Vec<HNet>,
    buses: Vec<HBus>,
    buffers: Vec<HBuf>,
    sinks: Vec<HSink>,
    /// How many constraint files the stored constraints held when the stage `lower` looked for
    /// the pins to keep, `None` when no such look is recorded. A file with a larger index was
    /// stored after the pins were chosen (see [`HierRecord::pin_files`]).
    pin_files: Option<u32>,
}

#[derive(Serialize)]
struct BodyRef<'a> {
    markers: &'a Markers,
    tree: &'a Tree,
}

#[derive(Deserialize)]
struct Body {
    markers: Markers,
    tree: Tree,
}

/// The first byte of `hier.record`: the layout of the bytes that follow. A change of the
/// layout of an existing field bumps it.
pub const FORMAT: u8 = 1;

/// The recorded hierarchy. See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct HierRecord {
    markers: Markers,
    tree: Arc<Tree>,
}

impl PartialEq for HierRecord {
    fn eq(&self, other: &Self) -> bool {
        self.markers == other.markers && *self.tree == *other.tree
    }
}

/// The extension definition: one section with the canonical bytes of the record.
pub static HIER: ExtensionDef = ExtensionDef {
    name: "hier",
    about: "The recorded hierarchy: instance tree, copy links and block markers.",
    sections: &[SectionDoc {
        name: "hier.record",
        kind: ElemKind::U8,
        doc: "A format byte (1), then the postcard encoding of the markers (blocks, copy links, parameter-set links, guarded modules) and of the instance tree (with the state of each scope: 0 dissolved, 1 kept) with the ports, pins, nets and buses that hang on it, the boundary buffers of the dissolved scopes (scope, port, bit, direction, flat cell name), the sinks that were behind each pin (pin row, scope row and local cell name, or none for a port of the top module, pin or port name, bit) and the number of constraint files that the stage `lower` saw when it chose the pins to keep (absent when no such look is recorded). The reader checks the format byte, that encoding the decoded value gives the same bytes (canonical form), that every string, instance row, representative net, direction and scope state is valid (the top is kept, a dissolved scope has no border row, only a dissolved scope has a boundary buffer row, the rows of one scope are sorted by cell name without repeats, a sink names a pin row, a scope and strings of the record and the sinks are sorted without repeats), and that the markers are sorted by name.",
    }],
    load,
};

/// Builds a string pool with stable IDs.
#[derive(Debug, Default)]
pub struct Pool {
    strings: Vec<String>,
    index: HashMap<String, u32>,
}

impl Pool {
    fn from_strings(strings: Vec<String>) -> Pool {
        let mut index = HashMap::with_capacity(strings.len());
        for (i, s) in strings.iter().enumerate() {
            index
                .entry(s.clone())
                .or_insert(u32::try_from(i).unwrap_or(NONE));
        }
        Pool { strings, index }
    }

    /// The ID of `s`, adding it when new.
    pub fn id(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.index.get(s) {
            return i;
        }
        let i = u32::try_from(self.strings.len()).unwrap_or(NONE);
        self.strings.push(s.to_owned());
        self.index.insert(s.to_owned(), i);
        i
    }

    /// The text of string `id`.
    ///
    /// # Panics
    /// Panics when `id` is not a string of the pool; the builder only gives out its own.
    #[must_use]
    pub fn text(&self, id: u32) -> &str {
        &self.strings[id as usize]
    }
}

/// The tree under construction.
#[derive(Debug, Default)]
pub struct TreeBuilder {
    /// The string pool.
    pub pool: Pool,
    /// The instances.
    pub insts: Vec<HInst>,
    /// Ports.
    pub ports: Vec<HPort>,
    /// Pins.
    pub pins: Vec<HPin>,
    /// Nets.
    pub nets: Vec<HNet>,
    /// Buses.
    pub buses: Vec<HBus>,
    /// Boundary buffers of dissolved scopes.
    pub buffers: Vec<HBuf>,
    /// The sinks behind each pin, sorted.
    pub sinks: Vec<HSink>,
    /// The number of constraint files when the pins were chosen, see [`HierRecord::pin_files`].
    pub pin_files: Option<u32>,
}

/// One scope for [`TreeBuilder::push_scope`].
#[derive(Clone, Copy, Debug)]
pub struct NewScope<'a> {
    /// The flat text of the path, `""` for the top.
    pub path: &'a str,
    /// The instance name in the parent.
    pub name: &'a str,
    /// The row of the parent, [`NONE`] for the top.
    pub parent: u32,
    /// The module the scope is an instance of.
    pub module: &'a str,
    /// The definition that module is a copy of.
    pub def: &'a str,
    /// The cells of the parent that precede it.
    pub before_cells: u32,
    /// The place among the instances of the parent with the same `before_cells`.
    pub seq: u32,
    /// What the record holds of its border.
    pub state: ScopeState,
}

/// One boundary buffer for [`HierRecord::with_buffers`].
#[derive(Clone, Copy, Debug)]
pub struct NewBuffer<'a> {
    /// The row of the dissolved scope.
    pub scope: u32,
    /// The port name.
    pub port: &'a str,
    /// The bit of a vector port, `None` for a scalar port.
    pub bit: Option<i32>,
    /// The port is an output of the scope; else an input.
    pub output: bool,
    /// The flat name of the buffer cell.
    pub cell: &'a str,
}

impl TreeBuilder {
    /// Adds a scope and returns its row. The one place that makes the rows of the instance
    /// tree: the mapper ([`HierRecord::with_scopes`]) and `design.flatten` both come here.
    pub fn push_scope(&mut self, s: NewScope<'_>) {
        let h = HInst {
            path: self.pool.id(s.path),
            name: self.pool.id(s.name),
            parent: s.parent,
            module: self.pool.id(s.module),
            def: self.pool.id(s.def),
            before_cells: s.before_cells,
            seq: s.seq,
            state: s.state,
        };
        self.insts.push(h);
    }

    /// A builder that holds the rows of `t`; its new rows go after them.
    #[must_use]
    #[doc(hidden)]
    pub fn from_tree(t: &Tree) -> TreeBuilder {
        TreeBuilder {
            pool: Pool::from_strings(t.strings.clone()),
            insts: t.insts.clone(),
            ports: t.ports.clone(),
            pins: t.pins.clone(),
            nets: t.nets.clone(),
            buses: t.buses.clone(),
            buffers: t.buffers.clone(),
            sinks: t.sinks.clone(),
            pin_files: t.pin_files,
        }
    }

    /// Seals the rows.
    #[must_use]
    pub fn finish(self) -> Tree {
        Tree {
            strings: self.pool.strings,
            insts: self.insts,
            ports: self.ports,
            pins: self.pins,
            nets: self.nets,
            buses: self.buses,
            buffers: self.buffers,
            sinks: self.sinks,
            pin_files: self.pin_files,
        }
    }
}

impl Tree {
    /// The text of string `id`.
    ///
    /// # Panics
    /// Panics when `id` is not a string of the tree; a tree built or loaded here only names
    /// its own.
    #[must_use]
    pub fn str(&self, id: u32) -> &str {
        &self.strings[id as usize]
    }
}

impl Markers {
    fn text(&self, id: u32) -> &str {
        &self.strings[id as usize]
    }

    /// The markers rebuilt from texts, with a fresh pool.
    fn build(
        blocks: &[String],
        origins: &[(String, String)],
        sets: &[(String, String)],
        guarded: &[(String, String)],
    ) -> Markers {
        let mut pool = Pool::default();
        let mut blocks: Vec<u32> = blocks.iter().map(|n| pool.id(n)).collect();
        let mut origins: Vec<(u32, u32)> = origins
            .iter()
            .map(|(c, o)| (pool.id(c), pool.id(o)))
            .collect();
        let mut sets: Vec<(u32, u32)> =
            sets.iter().map(|(c, o)| (pool.id(c), pool.id(o))).collect();
        let mut guarded: Vec<(u32, u32)> = guarded
            .iter()
            .map(|(m, d)| (pool.id(m), pool.id(d)))
            .collect();
        let strings = pool.strings;
        blocks.sort_by(|a, b| strings[*a as usize].cmp(&strings[*b as usize]));
        blocks.dedup();
        origins.sort_by(|a, b| strings[a.0 as usize].cmp(&strings[b.0 as usize]));
        origins.dedup_by(|a, b| a.0 == b.0);
        sets.sort_by(|a, b| strings[a.0 as usize].cmp(&strings[b.0 as usize]));
        sets.dedup_by(|a, b| a.0 == b.0);
        guarded.sort_by(|a, b| strings[a.0 as usize].cmp(&strings[b.0 as usize]));
        guarded.dedup_by(|a, b| a.0 == b.0);
        Markers {
            strings,
            blocks,
            origins,
            sets,
            guarded,
        }
    }

    fn block_texts(&self) -> Vec<String> {
        self.blocks
            .iter()
            .map(|&n| self.text(n).to_owned())
            .collect()
    }

    fn origin_texts(&self) -> Vec<(String, String)> {
        self.origins
            .iter()
            .map(|&(c, o)| (self.text(c).to_owned(), self.text(o).to_owned()))
            .collect()
    }

    fn set_texts(&self) -> Vec<(String, String)> {
        self.sets
            .iter()
            .map(|&(c, o)| (self.text(c).to_owned(), self.text(o).to_owned()))
            .collect()
    }

    fn guarded_texts(&self) -> Vec<(String, String)> {
        self.guarded
            .iter()
            .map(|&(m, d)| (self.text(m).to_owned(), self.text(d).to_owned()))
            .collect()
    }
}

/// A hierarchy record with its [`HierRecord::path_index`], for the lookups of an edit that names
/// new cells.
#[derive(Clone, Debug)]
pub struct ScopeLookup {
    rec: HierRecord,
    index: HashMap<String, u32>,
}

impl ScopeLookup {
    /// The common parent scope of the flat objects `names`: the longest path that is a prefix,
    /// by segments, of the recorded scope of every name (see [`HierRecord::scope_of`]; a name in
    /// an unrecorded scope counts as its nearest recorded ancestor). The root for no name, a
    /// name at the top, or scopes with nothing in common.
    #[must_use]
    pub fn common_scope<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> hier_name::HierPath {
        let mut common: Option<&str> = None;
        for name in names {
            let path = self.rec.path_of(&self.index, name);
            common = Some(match common {
                None => path,
                Some(c) => {
                    let n: usize = hier_name::split(c)
                        .zip(hier_name::split(path))
                        .take_while(|(a, b)| a == b)
                        .map(|(a, _)| a.len() + 1)
                        .sum();
                    &c[..n.saturating_sub(1)]
                }
            });
        }
        common
            .and_then(|c| hier_name::HierPath::parse(hier_name::Form::Flat, c).ok())
            .unwrap_or_default()
    }
}

impl HierRecord {
    /// The text of string `id` of the tree.
    ///
    /// # Panics
    /// Panics when `id` is not a string of the tree.
    #[must_use]
    pub fn str(&self, id: u32) -> &str {
        self.tree.str(id)
    }

    /// The scopes of the tree in depth-first order. Row 0 is the top module. Empty when the
    /// record holds markers only.
    #[must_use]
    pub fn scopes(&self) -> &[HInst] {
        &self.tree.insts
    }

    /// The state of scope `scope` (a row of [`HierRecord::scopes`]).
    #[must_use]
    pub fn state_of(&self, scope: u32) -> Option<ScopeState> {
        self.tree.insts.get(scope as usize).map(|h| h.state)
    }

    /// The ports of the module of scope `scope`: empty for a dissolved scope.
    #[must_use]
    pub fn ports_of(&self, scope: u32) -> &[HPort] {
        rows_of_inst(&self.tree.ports, |p| p.inst, scope)
    }

    /// The pins of scope `scope` in its parent: empty for a dissolved scope.
    #[must_use]
    pub fn pins_of(&self, scope: u32) -> &[HPin] {
        rows_of_inst(&self.tree.pins, |p| p.inst, scope)
    }

    /// The boundary buffers of scope `scope`: empty unless a constraint named a port bit of the
    /// scope when it was dissolved.
    #[must_use]
    pub fn buffers_of(&self, scope: u32) -> &[HBuf] {
        rows_of_inst(&self.tree.buffers, |b| b.inst, scope)
    }

    /// The boundary buffers of every scope, grouped by scope in cell order.
    #[must_use]
    pub fn buffers(&self) -> &[HBuf] {
        &self.tree.buffers
    }

    /// How many constraint files the stored constraints held when the stage `lower` chose the
    /// pins to keep: a constraint file with an index from this number on was stored after the
    /// choice, so a pin of a dissolved scope that it names can only be found when a file before
    /// it named it too. The timer compares it with the index of a file inside its mode, so with
    /// several modes a late file can read as an early one (`TIM0241` instead of `TIM0243`), never the
    /// other way round. `None` when the record holds no such look (the scopes did not come from
    /// the stage `lower`).
    #[must_use]
    pub fn pin_files(&self) -> Option<u32> {
        self.tree.pin_files
    }

    /// The record with the number of constraint files that the stage `lower` saw, see
    /// [`HierRecord::pin_files`].
    #[must_use]
    pub fn with_pin_files(&self, files: u32) -> HierRecord {
        let mut b = TreeBuilder::from_tree(&self.tree);
        b.pin_files = Some(files);
        self.with_tree(b.finish())
    }

    /// The record with `rows` as its boundary buffers (the rows it had go) and the same scopes
    /// and markers. The rows are sorted by scope and cell name, so the bytes do not depend on
    /// the order they come in.
    #[must_use]
    pub fn with_buffers(&self, rows: &[NewBuffer<'_>]) -> HierRecord {
        let mut b = TreeBuilder::from_tree(&self.tree);
        let mut rows: Vec<&NewBuffer<'_>> = rows.iter().collect();
        rows.sort_by(|x, y| (x.scope, x.cell).cmp(&(y.scope, y.cell)));
        b.buffers = rows
            .into_iter()
            .map(|r| HBuf {
                inst: r.scope,
                name: b.pool.id(r.port),
                bit: r.bit,
                dir: u8::from(r.output),
                cell: b.pool.id(r.cell),
            })
            .collect();
        self.with_tree(b.finish())
    }

    /// The record with the scopes of `tree` in place of the tree and the same markers. The
    /// scopes have no port, pin, net or bus rows; a kept scope other than the top gets its rows
    /// from the caller, which extends the builder it takes from [`HierRecord::tree`].
    #[must_use]
    pub fn with_scopes(&self, tree: &ScopeTree) -> HierRecord {
        let mut b = TreeBuilder::default();
        let mut seen: HashMap<u32, u32> = HashMap::new();
        for (k, (row, path)) in tree.rows().iter().zip(tree.paths()).enumerate() {
            let seq = if k == 0 {
                0
            } else {
                let n = seen.entry(row.parent).or_insert(0);
                let seq = *n;
                *n += 1;
                seq
            };
            b.push_scope(NewScope {
                path: path.as_flat(),
                name: if k == 0 { "" } else { &row.name },
                parent: if k == 0 { NONE } else { row.parent },
                module: &row.module,
                def: &row.module,
                before_cells: 0,
                seq,
                state: row.state,
            });
        }
        self.with_tree(b.finish())
    }

    /// The ports of the modules of the logical instances, grouped by instance in port order.
    #[must_use]
    pub fn ports(&self) -> &[HPort] {
        &self.tree.ports
    }

    /// The pins of the logical instances, grouped by instance in pin order.
    #[must_use]
    pub fn pins(&self) -> &[HPin] {
        &self.tree.pins
    }

    /// The sinks that were behind each pin, sorted by pin row and then by cell, name and bit.
    #[must_use]
    pub fn sinks(&self) -> &[HSink] {
        &self.tree.sinks
    }

    /// The flat name of the cell of a sink, `None` for a port of the top module: the path of its
    /// scope and the local name, joined by the one rule of [`sc_core::hier_name`].
    #[must_use]
    pub fn sink_cell(&self, s: &HSink) -> Option<String> {
        if s.cell == NONE {
            return None;
        }
        let path = self.str(self.tree.insts.get(s.scope as usize)?.path);
        Some(sc_core::hier_name::object_parts(path, self.str(s.cell)).concat())
    }

    /// The sinks that were behind the pin of row `pin` of [`HierRecord::pins`] when the border
    /// was removed.
    #[must_use]
    pub fn sinks_of(&self, pin: u32) -> &[HSink] {
        let s = &self.tree.sinks;
        let lo = s.partition_point(|x| x.pin < pin);
        let hi = lo + s[lo..].partition_point(|x| x.pin == pin);
        &s[lo..hi]
    }

    /// The nets of the modules of the logical instances, grouped by instance in net order.
    #[must_use]
    pub fn nets(&self) -> &[HNet] {
        &self.tree.nets
    }

    /// The bus ranges of the modules of the logical instances.
    #[must_use]
    pub fn buses(&self) -> &[HBus] {
        &self.tree.buses
    }

    /// The strings of the tree.
    #[must_use]
    pub fn strings(&self) -> &[String] {
        &self.tree.strings
    }

    /// True when both records share one tree in memory.
    #[must_use]
    pub fn shares_tree_with(&self, other: &HierRecord) -> bool {
        Arc::ptr_eq(&self.tree, &other.tree)
    }

    /// The tree, to extend it with a [`TreeBuilder`].
    #[must_use]
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// The record with `tree` in place of the tree and the same markers.
    #[must_use]
    #[doc(hidden)]
    pub fn with_tree(&self, tree: Tree) -> HierRecord {
        HierRecord {
            markers: self.markers.clone(),
            tree: Arc::new(tree),
        }
    }

    /// The flat name of the net of row `row` of [`HierRecord::nets`]: derived from the
    /// representative row, see [`HNet`].
    #[must_use]
    pub fn flat_key(&self, row: usize) -> (String, Option<i32>) {
        let t = &*self.tree;
        let mut r = &t.nets[row];
        if r.rep == NONE {
            return r
                .ext
                .map_or_else(|| (String::new(), None), |k| (t.str(k.0).to_owned(), k.1));
        }
        if r.rep as usize != row
            && let Some(rep) = t.nets.get(r.rep as usize)
        {
            r = rep;
        }
        if let Some(v) = r.constant {
            return (format!("<const{}>", u8::from(v)), None);
        }
        let path = t.str(t.insts[r.inst as usize].path);
        let local = t.str(r.name);
        (hier_name::object_parts(path, local).concat(), r.bit)
    }

    /// The copy links (copy, origin), sorted by copy name.
    #[must_use]
    pub fn origins(&self) -> Vec<(&str, &str)> {
        self.markers
            .origins
            .iter()
            .map(|&(c, o)| (self.markers.text(c), self.markers.text(o)))
            .collect()
    }

    /// The parameter-set links (module, definition), sorted by module name.
    #[must_use]
    pub fn parameter_sets(&self) -> Vec<(&str, &str)> {
        self.markers
            .sets
            .iter()
            .map(|&(c, o)| (self.markers.text(c), self.markers.text(o)))
            .collect()
    }

    /// The module whose content `module` has: follows the content-copy links (the copies of
    /// `uniquify`) to a module that is no copy. A parameter set is no copy: it is its own
    /// content origin. Readers that need equal content (the golden side, the power intent, the
    /// guard of a block with two occurrences) use this one.
    #[must_use]
    pub fn content_origin<'a>(&'a self, module: &'a str) -> &'a str {
        let m = &self.markers;
        let mut cur = module;
        // A chain is shorter than the table; the bound only stops a crafted cycle.
        for _ in 0..=m.origins.len() {
            match m.origins.binary_search_by(|&(c, _)| m.text(c).cmp(cur)) {
                Ok(i) => cur = m.text(m.origins[i].1),
                Err(_) => break,
            }
        }
        cur
    }

    /// The definition `module` comes from: follows the content-copy links and the
    /// parameter-set links to a module that is neither. A module with no link is its own
    /// definition. Readers that group the modules of one definition (the blocks, the merge
    /// classes, the report of the merge) use this one.
    #[must_use]
    pub fn definition<'a>(&'a self, module: &'a str) -> &'a str {
        let m = &self.markers;
        let mut cur = module;
        // A chain takes each link at most once, so it is no longer than the two tables together;
        // the bound only stops a crafted cycle.
        for _ in 0..=m.origins.len() + m.sets.len() {
            if let Ok(i) = m.origins.binary_search_by(|&(c, _)| m.text(c).cmp(cur)) {
                cur = m.text(m.origins[i].1);
            } else if let Ok(i) = m.sets.binary_search_by(|&(c, _)| m.text(c).cmp(cur)) {
                cur = m.text(m.sets[i].1);
            } else {
                break;
            }
        }
        cur
    }

    /// True when the definition of `module` is a block.
    #[must_use]
    pub fn is_block(&self, module: &str) -> bool {
        let m = &self.markers;
        if m.blocks.is_empty() {
            return false;
        }
        let def = self.definition(module);
        m.blocks.binary_search_by(|&n| m.text(n).cmp(def)).is_ok()
    }

    /// The definition of the block that reaches `module`, when a logical edit in `module` is
    /// refused (a block with more than one occurrence reaches it). The set was computed when
    /// a marker, a copy link or an instance of a module last changed.
    #[must_use]
    pub fn guard_of(&self, module: &str) -> Option<&str> {
        let m = &self.markers;
        if m.guarded.is_empty() {
            return None;
        }
        let i = m
            .guarded
            .binary_search_by(|&(g, _)| m.text(g).cmp(module))
            .ok()?;
        Some(m.text(m.guarded[i].1))
    }

    /// The guarded modules with the block that reaches each, sorted by module.
    #[must_use]
    pub fn guarded(&self) -> Vec<(&str, &str)> {
        self.markers
            .guarded
            .iter()
            .map(|&(g, d)| (self.markers.text(g), self.markers.text(d)))
            .collect()
    }

    /// The record with the definition `def` a block. The guarded set is not changed; see
    /// [`HierRecord::with_guarded`].
    #[must_use]
    #[doc(hidden)]
    pub fn with_block(&self, def: &str) -> HierRecord {
        let mut blocks = self.markers.block_texts();
        blocks.push(def.to_owned());
        HierRecord {
            markers: Markers::build(
                &blocks,
                &self.markers.origin_texts(),
                &self.markers.set_texts(),
                &self.markers.guarded_texts(),
            ),
            tree: Arc::clone(&self.tree),
        }
    }

    /// The record with no block. The guarded set is not changed.
    #[must_use]
    #[doc(hidden)]
    pub fn without_blocks(&self) -> HierRecord {
        HierRecord {
            markers: Markers::build(
                &[],
                &self.markers.origin_texts(),
                &self.markers.set_texts(),
                &self.markers.guarded_texts(),
            ),
            tree: Arc::clone(&self.tree),
        }
    }

    /// The record with content-copy links added. A copy that has a link keeps the first one.
    /// One pass over the old and the new links with a set of the copies, so the cost is linear.
    #[must_use]
    pub fn with_origins(&self, links: &[(String, String)]) -> HierRecord {
        let mut origins = self.markers.origin_texts();
        let mut have: std::collections::HashSet<String> =
            origins.iter().map(|(c, _)| c.clone()).collect();
        for (c, o) in links {
            if have.insert(c.clone()) {
                origins.push((c.clone(), o.clone()));
            }
        }
        HierRecord {
            markers: Markers::build(
                &self.markers.block_texts(),
                &origins,
                &self.markers.set_texts(),
                &self.markers.guarded_texts(),
            ),
            tree: Arc::clone(&self.tree),
        }
    }

    /// The record with exactly the parameter-set links `links` (module, definition): the links
    /// of an earlier elaboration are replaced, not merged.
    #[must_use]
    pub fn with_parameter_sets(&self, links: &[(String, String)]) -> HierRecord {
        HierRecord {
            markers: Markers::build(
                &self.markers.block_texts(),
                &self.markers.origin_texts(),
                links,
                &self.markers.guarded_texts(),
            ),
            tree: Arc::clone(&self.tree),
        }
    }

    /// The record with the guarded modules set to `names` (module, block definition).
    #[must_use]
    pub fn with_guarded(&self, names: &[(String, String)]) -> HierRecord {
        HierRecord {
            markers: Markers::build(
                &self.markers.block_texts(),
                &self.markers.origin_texts(),
                &self.markers.set_texts(),
                names,
            ),
            tree: Arc::clone(&self.tree),
        }
    }

    /// An index from the flat text of the instance path to the instance row, for
    /// [`HierRecord::scope_of`]. The top has no entry. The keys are `HierPath::as_flat` text, so
    /// a `&str` is looked up without allocating.
    #[must_use]
    pub fn path_index(&self) -> HashMap<String, u32> {
        let t = &*self.tree;
        let mut m = HashMap::with_capacity(t.insts.len());
        for (i, h) in t.insts.iter().enumerate().skip(1) {
            if let Ok(i) = u32::try_from(i) {
                m.insert(t.str(h.path).to_owned(), i);
            }
        }
        m
    }

    /// The scope of the flat object `name` and its local name: the instance whose path is
    /// the longest scope prefix of `name` (see [`hier_name::scopes`]), or the top (row 0) when
    /// there is none.
    /// `index` comes from [`HierRecord::path_index`].
    #[must_use]
    pub fn scope_of<'a>(index: &HashMap<String, u32>, name: &'a str) -> (u32, &'a str) {
        hier_name::scopes(name)
            .find_map(|(scope, local)| index.get(scope).map(|&i| (i, local)))
            .unwrap_or((0, name))
    }

    /// The path of the flat object `name`'s scope, `""` for the top.
    #[must_use]
    pub fn path_of<'a>(&self, index: &HashMap<String, u32>, name: &'a str) -> &'a str {
        match HierRecord::scope_of(index, name) {
            (0, _) => "",
            // The scope text ends one separator before the local name.
            (_, local) => &name[..name.len() - local.len() - 1],
        }
    }

    /// The lookup of scopes by flat name of this record, built once and read by
    /// [`ScopeLookup::common_scope`].
    #[must_use]
    pub fn scope_lookup(&self) -> ScopeLookup {
        ScopeLookup {
            index: self.path_index(),
            rec: self.clone(),
        }
    }

    /// Checks the references of the rows.
    ///
    /// # Errors
    /// What is wrong, in words.
    pub fn validate(&self) -> Result<(), String> {
        self.check_markers()?;
        let b = &*self.tree;
        let n_str = b.strings.len();
        let s_ok = |s: u32| (s as usize) < n_str;
        let k_ok = |k: NetKey| s_ok(k.0);
        let n = b.insts.len();
        for (i, h) in b.insts.iter().enumerate() {
            let parent_ok = if i == 0 {
                h.parent == NONE
            } else {
                (h.parent as usize) < i
            };
            if !parent_ok {
                return Err(format!(
                    "instance {i} has a parent that does not precede it"
                ));
            }
            if ![h.path, h.name, h.module, h.def].into_iter().all(s_ok) {
                return Err(format!("instance {i} names a string outside the pool"));
            }
            if i == 0 && h.state != ScopeState::Kept {
                return Err("the top scope is not kept".to_owned());
            }
        }
        let inst_ok = |i: u32| (i as usize) < n;
        if !b
            .ports
            .iter()
            .all(|p| inst_ok(p.inst) && s_ok(p.name) && p.dir <= 2 && p.local.is_none_or(k_ok))
            || !non_decreasing(b.ports.iter().map(|p| p.inst))
        {
            return Err(
                "a port is out of range or the ports are not grouped by instance".to_owned(),
            );
        }
        if !b
            .pins
            .iter()
            .all(|p| inst_ok(p.inst) && s_ok(p.name) && p.local.is_none_or(k_ok))
            || !non_decreasing(b.pins.iter().map(|p| p.inst))
        {
            return Err("a pin is out of range or the pins are not grouped by instance".to_owned());
        }
        let rep_ok = |r: &HNet| {
            if r.rep == NONE {
                r.ext.is_some_and(k_ok)
            } else {
                // The representative is a row that is its own representative.
                b.nets
                    .get(r.rep as usize)
                    .is_some_and(|x| x.rep == r.rep && x.ext.is_none())
                    && r.ext.is_none()
            }
        };
        if !b
            .nets
            .iter()
            .all(|r| inst_ok(r.inst) && s_ok(r.name) && rep_ok(r))
            || !non_decreasing(b.nets.iter().map(|r| r.inst))
        {
            return Err("a net is out of range or the nets are not grouped by instance".to_owned());
        }
        if !b
            .buses
            .iter()
            .all(|x| inst_ok(x.inst) && s_ok(x.name) && x.kind <= 1)
            || !non_decreasing(b.buses.iter().map(|x| x.inst))
        {
            return Err(
                "a bus is out of range or the buses are not grouped by instance".to_owned(),
            );
        }
        self.check_buffers()?;
        self.check_sinks()?;
        self.check_dissolved_have_no_border()
    }

    /// The markers name strings of the pool and are sorted by name.
    fn check_markers(&self) -> Result<(), String> {
        let m = &self.markers;
        let mk_ok = |s: u32| (s as usize) < m.strings.len();
        if !m.blocks.iter().all(|&n| mk_ok(n)) {
            return Err("a block has an unknown string".to_owned());
        }
        if !m.origins.iter().all(|&(c, o)| mk_ok(c) && mk_ok(o))
            || !m.sets.iter().all(|&(c, o)| mk_ok(c) && mk_ok(o))
            || !m.guarded.iter().all(|&(g, d)| mk_ok(g) && mk_ok(d))
        {
            return Err("a copy link or guarded module names a string outside the pool".to_owned());
        }
        let sorted = |it: &mut dyn Iterator<Item = &str>| {
            let mut last: Option<&str> = None;
            let mut ok = true;
            for s in it {
                ok &= last.is_none_or(|l| l < s);
                last = Some(s);
            }
            ok
        };
        if !sorted(&mut m.blocks.iter().map(|&n| m.text(n))) {
            return Err("the blocks are not sorted and unique".to_owned());
        }
        if !sorted(&mut m.origins.iter().map(|&(c, _)| m.text(c))) {
            return Err("the copy links are not sorted and unique".to_owned());
        }
        if !sorted(&mut m.sets.iter().map(|&(c, _)| m.text(c))) {
            return Err("the parameter-set links are not sorted and unique".to_owned());
        }
        if !sorted(&mut m.guarded.iter().map(|&(g, _)| m.text(g))) {
            return Err("the guarded modules are not sorted and unique".to_owned());
        }
        Ok(())
    }

    /// The boundary buffer rows name a scope, strings and a direction of the record, are grouped
    /// by scope, and belong to a dissolved scope.
    fn check_buffers(&self) -> Result<(), String> {
        let b = &*self.tree;
        let n_str = b.strings.len();
        let s_ok = |s: u32| (s as usize) < n_str;
        let inst_ok = |i: u32| (i as usize) < b.insts.len();
        if !b
            .buffers
            .iter()
            .all(|x| inst_ok(x.inst) && s_ok(x.name) && s_ok(x.cell) && x.dir <= 1)
            || !non_decreasing(b.buffers.iter().map(|x| x.inst))
        {
            return Err(
                "a boundary buffer is out of range or the buffers are not grouped by scope"
                    .to_owned(),
            );
        }
        // Within a scope the rows are sorted by cell name, each cell once: one lookup is a search.
        if b.buffers.windows(2).any(|w| {
            w[0].inst == w[1].inst && b.strings[w[0].cell as usize] >= b.strings[w[1].cell as usize]
        }) {
            return Err(
                "the boundary buffers of a scope are not sorted by cell name and unique".to_owned(),
            );
        }
        if b.buffers
            .iter()
            .any(|x| b.insts[x.inst as usize].state != ScopeState::Dissolved)
        {
            return Err("a kept scope has a boundary buffer row".to_owned());
        }
        Ok(())
    }

    /// The sink rows name a pin row and strings of the record, and are sorted without repeats.
    fn check_sinks(&self) -> Result<(), String> {
        let b = &*self.tree;
        let n_str = b.strings.len();
        let s_ok = |s: u32| (s as usize) < n_str;
        if !b.sinks.iter().all(|x| {
            (x.pin as usize) < b.pins.len()
                && s_ok(x.name)
                && if x.cell == NONE {
                    x.scope == 0
                } else {
                    s_ok(x.cell) && (x.scope as usize) < b.insts.len()
                }
        }) {
            return Err("a sink is out of range".to_owned());
        }
        if b.sinks.windows(2).any(|w| w[0] >= w[1]) {
            return Err("the sinks are not sorted and unique".to_owned());
        }
        Ok(())
    }

    /// A dissolved scope has no port, pin, net or bus row.
    fn check_dissolved_have_no_border(&self) -> Result<(), String> {
        let b = &*self.tree;
        let dissolved = |i: u32| b.insts[i as usize].state == ScopeState::Dissolved;
        if b.ports.iter().any(|p| dissolved(p.inst))
            || b.pins.iter().any(|p| dissolved(p.inst))
            || b.nets.iter().any(|r| dissolved(r.inst))
            || b.buses.iter().any(|x| dissolved(x.inst))
        {
            return Err("a dissolved scope has a port, pin, net or bus row".to_owned());
        }
        Ok(())
    }

    /// The canonical bytes of `hier.record`: the format byte and the postcard encoding.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn to_bytes(&self) -> Result<Vec<u8>, postcard::Error> {
        let mut out = vec![FORMAT];
        out.extend(postcard::to_stdvec(&BodyRef {
            markers: &self.markers,
            tree: &self.tree,
        })?);
        Ok(out)
    }

    /// Decodes the bytes of `hier.record`. They must be the canonical encoding of one value.
    /// Memory use is bounded by the input: no count read from the bytes sizes an allocation.
    ///
    /// # Errors
    /// What is wrong with the bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<HierRecord, String> {
        let Some((&format, body)) = bytes.split_first() else {
            return Err("does not decode: it is empty".to_owned());
        };
        if format != FORMAT {
            return Err(format!("has an unknown hierarchy format {format}"));
        }
        let (b, rest) =
            postcard::take_from_bytes::<Body>(body).map_err(|e| format!("does not decode: {e}"))?;
        if !rest.is_empty() {
            return Err("is not in canonical form".to_owned());
        }
        let rec = HierRecord {
            markers: b.markers,
            tree: Arc::new(b.tree),
        };
        let again = rec
            .to_bytes()
            .map_err(|e| format!("does not encode: {e}"))?;
        if again[1..] != *body {
            return Err("is not in canonical form".to_owned());
        }
        rec.validate()?;
        Ok(rec)
    }
}

/// The rows of `rows` (grouped by instance, in instance order) that belong to instance `inst`.
fn rows_of_inst<T>(rows: &[T], inst: impl Fn(&T) -> u32, scope: u32) -> &[T] {
    let lo = rows.partition_point(|r| inst(r) < scope);
    let hi = rows.partition_point(|r| inst(r) <= scope);
    &rows[lo..hi]
}

fn non_decreasing(mut it: impl Iterator<Item = u32>) -> bool {
    let mut last = 0;
    it.all(|i| {
        let ok = i >= last;
        last = i;
        ok
    })
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let col = r.column("hier.record", Some::<u8>)?;
    let bytes: Vec<u8> = col.iter().copied().collect();
    let rec = HierRecord::from_bytes(&bytes).map_err(|e| r.malformed("hier.record", &e))?;
    Ok(Arc::new(rec))
}

impl Extension for HierRecord {
    fn def(&self) -> &'static ExtensionDef {
        &HIER
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let bytes = self.to_bytes().map_err(|e| CheckpointError::Malformed {
            what: format!("the hierarchy record does not encode: {e}"),
        })?;
        let mut col: Column<u8> = Column::new();
        for b in bytes {
            col.push(b);
        }
        Ok(vec![RawSection {
            name: "hier.record",
            kind: ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<HierRecord>()
            .is_some_and(|o| self == o)
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }

    fn wants_absorb(&self) -> bool {
        !self.markers.blocks.is_empty()
    }

    /// An instance of a module that is added, deleted or given another master can change how
    /// many times a block occurs, so the guarded set is computed again. A commit with no such
    /// operation and a record with no block do no work. A bulk commit (no operation list: every
    /// object may have changed) computes it again; it is design-sized anyway.
    fn absorb(&self, cx: &CommitCx<'_>) -> Absorbed {
        let module = |d: &crate::Design, i: sc_core::id::InstId| {
            matches!(d.insts.master.get(i.raw()), MasterRef::Module(_))
        };
        let moves_a_module = cx.ops.is_none_or(|ops| {
            ops.iter().any(|op| match op {
                Op::AddInst { master, .. } => matches!(master, MasterRef::Module(_)),
                Op::DeleteInst { inst, .. } => module(cx.after, *inst),
                Op::SetMaster { master, prev, .. } => {
                    matches!(master, MasterRef::Module(_)) || matches!(prev, MasterRef::Module(_))
                }
                Op::DeleteModules { .. } | Op::SetTop { .. } => true,
                _ => false,
            })
        });
        if !moves_a_module {
            return Absorbed::Keep;
        }
        match crate::flatten::guard_update(cx.after, self) {
            Some(new) => Absorbed::Replace(Arc::new(new), Vec::new()),
            None => Absorbed::Keep,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HierRecord;
    use crate::ext::Extension as _;

    fn bytes(r: &HierRecord) -> Vec<u8> {
        let sections = r.sections().unwrap();
        (sections[0].chunk)(0)
    }

    /// The parameter-set links are sorted by module without repeats, as the copy links are.
    #[test]
    fn crafted_parameter_set_links_are_rejected() {
        let good = HierRecord::default().with_parameter_sets(&[
            ("a_1".to_owned(), "a".to_owned()),
            ("b_1".to_owned(), "b".to_owned()),
        ]);
        assert_eq!(HierRecord::from_bytes(&bytes(&good)).unwrap(), good);
        let mut unsorted = good.clone();
        unsorted.markers.sets.swap(0, 1);
        assert_eq!(
            HierRecord::from_bytes(&bytes(&unsorted)).unwrap_err(),
            "the parameter-set links are not sorted and unique"
        );
        let mut repeated = good.clone();
        let first = repeated.markers.sets[0];
        repeated.markers.sets.insert(0, first);
        assert_eq!(
            HierRecord::from_bytes(&bytes(&repeated)).unwrap_err(),
            "the parameter-set links are not sorted and unique"
        );
        let mut outside = good;
        outside.markers.sets[0].1 = 99;
        assert_eq!(
            HierRecord::from_bytes(&bytes(&outside)).unwrap_err(),
            "a copy link or guarded module names a string outside the pool"
        );
    }
}
