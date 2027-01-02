//! The recorded hierarchy of a design: the instance tree that [`flatten`](crate::flatten())
//! took out of the netlist, the definition each instance is a copy of, and the blocks.
//!
//! A [`HierRecord`] is the extension `hier` of the design. It holds no row IDs of the
//! netlist: objects are named by their flat name (the path of instance names joined with `/`,
//! then the local name), so compaction cannot invalidate it. A flat cell or net belongs to
//! the scope its `scope` column says ([`TopScopes`]), never to one read off its name.
//!
//! The record has two parts. The markers (the `blocks`, the copy links `origins`, the parameter-set links `sets` and the modules
//! `guarded` by a block with more than one occurrence) exist before any flatten:
//! `design.block` sets a marker, the `uniquify` stage of `synthesize` records the module each copy was made from.
//! The tree (`insts` and the rows that hang on them) is written by flatten. The tree is shared (`Arc`) between
//! records, so changing a marker copies only the markers.

use std::collections::HashMap;
use std::sync::Arc;

use craft_core::hier_name;
use craft_core::id::{DpRegionId, InstId, ModuleId};
pub use craft_core::scope::ScopeState;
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
    d.ext::<HierRecord>(&HIER).filter(|r| r.rooted())
}

/// Marks "no parent" and "no representative" in the stored rows.
pub const NONE: u32 = u32::MAX;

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
    /// Row of the scope the cell is in, in the scope table of the top module ([`TopScopes`]); 0 for a port of the top module.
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
    /// one occurrence reaches, sorted by module name (a copy of `uniquify` is a module of its
    /// own and is counted on its own). A logical edit in one is refused.
    guarded: Vec<(u32, u32)>,
}

/// The instance tree and the rows that hang on it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    strings: Vec<String>,
    /// The design has the scopes of its top module (the scope table, rows of the top)
    /// that the rows of this tree are about, even when the top has no scope below it.
    rooted: bool,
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
    /// See [`Tree`]: the rows of the scopes of the top module are in the design.
    pub rooted: bool,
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
    /// A builder that holds the rows of `t`; its new rows go after them.
    #[must_use]
    #[doc(hidden)]
    pub fn from_tree(t: &Tree) -> TreeBuilder {
        TreeBuilder {
            pool: Pool::from_strings(t.strings.clone()),
            rooted: t.rooted,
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
    pub fn finish(mut self) -> Tree {
        self.group_rows();
        self.into_tree()
    }

    /// [`TreeBuilder::finish`] with the rows as they were pushed: a crafted record for a test of
    /// the reader.
    #[cfg(test)]
    pub(crate) fn finish_unsorted(self) -> Tree {
        self.into_tree()
    }

    /// Groups the rows by the number of their scope, ascending, each group keeping its order.
    fn group_rows(&mut self) {
        // The rows are grouped by the number of their scope, ascending: a reader finds the rows
        // of a scope by a search. A builder that walks the scopes in preorder (which is not the
        // order of the numbers when scopes were added to a tree later) may push them in any
        // order, so they are sorted here, each group keeping its order. The sinks name a pin by
        // its row, so they follow the pins.
        let mut order: Vec<u32> = (0..self.pins.len()).map(row_u32).collect();
        if !non_decreasing(self.pins.iter().map(|p| p.inst)) {
            order.sort_by_key(|&k| (self.pins[k as usize].inst, k));
            let mut to = vec![0_u32; order.len()];
            for (new, &old) in order.iter().enumerate() {
                to[old as usize] = row_u32(new);
            }
            self.pins = order
                .iter()
                .map(|&k| self.pins[k as usize].clone())
                .collect();
            for k in &mut self.sinks {
                if let Some(&n) = to.get(k.pin as usize) {
                    k.pin = n;
                }
            }
            self.sinks.sort_unstable();
            self.sinks.dedup();
        }
        self.ports.sort_by_key(|p| p.inst);
        if !non_decreasing(self.nets.iter().map(|n| n.inst)) {
            let mut order: Vec<u32> = (0..self.nets.len()).map(row_u32).collect();
            order.sort_by_key(|&k| (self.nets[k as usize].inst, k));
            let mut to = vec![0_u32; order.len()];
            for (new, &old) in order.iter().enumerate() {
                to[old as usize] = row_u32(new);
            }
            self.nets = order
                .iter()
                .map(|&k| {
                    let mut n = self.nets[k as usize].clone();
                    if n.rep != NONE {
                        n.rep = to.get(n.rep as usize).copied().unwrap_or(n.rep);
                    }
                    n
                })
                .collect();
        }
        self.buses.sort_by_key(|b| b.inst);
        // Within a scope the rows are sorted by the text of the cell name.
        let strings = &self.pool.strings;
        self.buffers.sort_by(|a, b| {
            (a.inst, &strings[a.cell as usize]).cmp(&(b.inst, &strings[b.cell as usize]))
        });
    }

    fn into_tree(self) -> Tree {
        Tree {
            strings: self.pool.strings,
            rooted: self.rooted,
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

impl HierRecord {
    /// The text of string `id` of the tree.
    ///
    /// # Panics
    /// Panics when `id` is not a string of the tree.
    #[must_use]
    pub fn str(&self, id: u32) -> &str {
        self.tree.str(id)
    }

    /// True when the record is about the scopes of the top module of the design: the rows of the
    /// scope table that the top owns, which the design holds. A record that holds markers only is
    /// not.
    #[must_use]
    pub fn rooted(&self) -> bool {
        self.tree.rooted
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
    /// it named it too. The index is the one in the stored constraints, not the one inside a mode
    /// ([`crate::constraints::Constraints::stored_file`]). `None` when the record holds no such
    /// look (the scopes did not come from the stage `lower`).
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

    /// The record of a design whose scopes are rows of the scope table and that has no border:
    /// the same markers and an empty tree with [`HierRecord::rooted`] set. The rows the record
    /// had (ports, pins, nets, buses, buffers, sinks of an earlier flatten or map) go.
    #[must_use]
    pub fn with_scopes_only(&self) -> HierRecord {
        let b = TreeBuilder {
            rooted: true,
            ..TreeBuilder::default()
        };
        self.with_tree(b.finish())
    }

    /// The record with the flag [`HierRecord::rooted`] set and the same rows and markers.
    #[must_use]
    pub fn with_rooted(&self, rooted: bool) -> HierRecord {
        let mut b = TreeBuilder::from_tree(&self.tree);
        b.rooted = rooted;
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
    /// scope and the local name, joined by the one rule of [`craft_core::hier_name`].
    #[must_use]
    pub fn sink_cell(&self, d: &crate::Design, s: &HSink) -> Option<String> {
        if s.cell == NONE {
            return None;
        }
        let path = scope_path(d, s.scope)?;
        Some(craft_core::hier_name::object_parts(path, self.str(s.cell)).concat())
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
    pub fn flat_key(&self, d: &crate::Design, row: usize) -> (String, Option<i32>) {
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
        let path = scope_path(d, r.inst).unwrap_or("");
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

    /// The record with the boundary buffers of the scopes `copies` (old scope row, new scope row)
    /// also on the new scope: a copy of a module (uniquify) has the scopes of its original, so
    /// the buffers of a scope that a constraint named stand in the copy of the scope too, with the
    /// same cell names (the cells are local to the module).
    #[must_use]
    pub fn with_buffers_copied(&self, copies: &[(u32, u32)]) -> HierRecord {
        let mut b = TreeBuilder::from_tree(&self.tree);
        let mut added = false;
        for &(old, new) in copies {
            for x in self.buffers_of(old) {
                let mut y = x.clone();
                y.inst = new;
                b.buffers.push(y);
                added = true;
            }
        }
        if !added {
            return self.clone();
        }
        self.with_tree(b.finish())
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

    /// Checks the rows against the pool of the record and against each other: the strings, the
    /// directions, the grouping of the rows by scope and the order of the rows. The scopes the
    /// rows name are rows of the design, so the check of those is [`HierRecord::validate_against`].
    ///
    /// # Errors
    /// What is wrong, in words.
    pub fn validate(&self) -> Result<(), String> {
        self.check_markers()?;
        let b = &*self.tree;
        let n_str = b.strings.len();
        let s_ok = |s: u32| (s as usize) < n_str;
        let k_ok = |k: NetKey| s_ok(k.0);
        if !b
            .ports
            .iter()
            .all(|p| s_ok(p.name) && p.dir <= 2 && p.local.is_none_or(k_ok))
            || !non_decreasing(b.ports.iter().map(|p| p.inst))
        {
            return Err(
                "a port is out of range or the ports are not grouped by instance".to_owned(),
            );
        }
        if !b
            .pins
            .iter()
            .all(|p| s_ok(p.name) && p.local.is_none_or(k_ok))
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
        if !b.nets.iter().all(|r| s_ok(r.name) && rep_ok(r))
            || !non_decreasing(b.nets.iter().map(|r| r.inst))
        {
            return Err("a net is out of range or the nets are not grouped by instance".to_owned());
        }
        if !b.buses.iter().all(|x| s_ok(x.name) && x.kind <= 1)
            || !non_decreasing(b.buses.iter().map(|x| x.inst))
        {
            return Err(
                "a bus is out of range or the buses are not grouped by instance".to_owned(),
            );
        }
        if !b
            .buffers
            .iter()
            .all(|x| s_ok(x.name) && s_ok(x.cell) && x.dir <= 1)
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
        self.check_sinks()
    }

    /// Checks the scopes the rows name against the scope table of `d`: each is the top (0) or a
    /// scope of the top module, the top is kept, only a dissolved scope has a boundary buffer
    /// and a dissolved scope has no port, pin, net or bus row. A boundary buffer may also stand
    /// in a dissolved scope of another module (the content of a block or a shared content that
    /// the flatten has not expanded yet).
    ///
    /// # Errors
    /// What is wrong, in words.
    pub fn validate_against(&self, d: &crate::Design) -> Result<(), String> {
        let b = &*self.tree;
        if !b.rooted {
            let any = !b.ports.is_empty()
                || !b.pins.is_empty()
                || !b.nets.is_empty()
                || !b.buses.is_empty()
                || !b.buffers.is_empty()
                || !b.sinks.is_empty();
            return if any {
                Err("a record that is not rooted has rows".to_owned())
            } else {
                Ok(())
            };
        }
        let in_top = |i: u32| {
            i == 0
                || (i <= d.scopes.len()
                    && d.scopes.owner_of(craft_core::id::ScopeId::new(i)) == d.top)
        };
        let state = |i: u32| d.scopes.state_of(craft_core::id::ScopeId::new(i));
        if !b.ports.iter().all(|p| in_top(p.inst))
            || !b.pins.iter().all(|p| in_top(p.inst))
            || !b.nets.iter().all(|r| in_top(r.inst))
            || !b.buses.iter().all(|x| in_top(x.inst))
        {
            return Err("a row names a scope that is not a scope of the top module".to_owned());
        }
        if !b.buffers.is_empty() {
            // Only module to module edges, in one pass over the instance column: no list of
            // the leaf cells of a module.
            let mut edges: std::collections::BTreeMap<ModuleId, Vec<ModuleId>> =
                std::collections::BTreeMap::new();
            for i in 0..d.insts.len() {
                if let (true, MasterRef::Module(c)) =
                    (d.insts.is_alive(InstId::new(i)), *d.insts.master.get(i))
                {
                    edges.entry(*d.insts.parent.get(i)).or_default().push(c);
                }
            }
            let reach: std::collections::BTreeSet<ModuleId> =
                crate::occurrence::callee_first(d.top.into_iter().collect(), |m| {
                    edges.get(&m).cloned().unwrap_or_default()
                })
                .into_iter()
                .collect();
            let ok = |i: u32| {
                i >= 1
                    && i <= d.scopes.len()
                    && d.scopes
                        .owner_of(craft_core::id::ScopeId::new(i))
                        .is_some_and(|o| d.modules.is_alive(o) && reach.contains(&o))
            };
            if !b.buffers.iter().all(|x| ok(x.inst)) {
                return Err(
                    "a boundary buffer names a scope that is not a scope of a live module reachable from the top"
                        .to_owned(),
                );
            }
        }
        if !b
            .sinks
            .iter()
            .all(|x| (x.cell == NONE && x.scope == 0) || (x.cell != NONE && in_top(x.scope)))
        {
            return Err("a sink names a scope that is not a scope of the top module".to_owned());
        }
        if b.buffers
            .iter()
            .any(|x| state(x.inst) != ScopeState::Dissolved)
        {
            return Err("a kept scope has a boundary buffer row".to_owned());
        }
        let dissolved = |i: u32| state(i) == ScopeState::Dissolved;
        if b.ports.iter().any(|p| dissolved(p.inst))
            || b.pins.iter().any(|p| dissolved(p.inst))
            || b.nets.iter().any(|r| dissolved(r.inst))
            || b.buses.iter().any(|x| dissolved(x.inst))
        {
            return Err("a dissolved scope has a port, pin, net or bus row".to_owned());
        }
        Ok(())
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

    /// The sink rows name a pin row and strings of the record, and are sorted without repeats.
    fn check_sinks(&self) -> Result<(), String> {
        let b = &*self.tree;
        let n_str = b.strings.len();
        let s_ok = |s: u32| (s as usize) < n_str;
        if !b.sinks.iter().all(|x| {
            (x.pin as usize) < b.pins.len() && s_ok(x.name) && (x.cell == NONE || s_ok(x.cell))
        }) {
            return Err("a sink is out of range".to_owned());
        }
        if b.sinks.windows(2).any(|w| w[0] >= w[1]) {
            return Err("the sinks are not sorted and unique".to_owned());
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

/// The flat path text of scope `scope` (a number of the scope table, 0 for the top), `None`
/// when the table has no such scope.
#[must_use]
pub fn scope_path(d: &crate::Design, scope: u32) -> Option<&str> {
    use craft_core::names::NameLookup;
    let id = craft_core::id::ScopeId::new(scope);
    if id.is_root() {
        return Some("");
    }
    d.scopes.path_of(id).map(|p| d.name(p))
}

/// The rows of `rows` (grouped by instance, in instance order) that belong to instance `inst`.
/// A row number as the record stores it.
fn row_u32(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(u32::MAX)
}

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
            stored: None,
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
        // A block needs its guarded set kept; a tree that names the scopes of the top module
        // needs to go when the top changes.
        !self.markers.blocks.is_empty() || *self.tree != Tree::default()
    }

    /// An instance of a module that is added, deleted or given another master can change how
    /// many times a block occurs, so the guarded set is computed again. A commit with no such
    /// operation and a record with no block do no work. A bulk commit (no operation list: every
    /// object may have changed) computes it again; it is design-sized anyway.
    fn absorb(&self, cx: &CommitCx<'_>) -> Absorbed {
        let module = |d: &crate::Design, i: craft_core::id::InstId| {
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
        // The rows of the tree name the scopes of the top module: another top has none of them,
        // so the tree goes (the markers stay) and the checkpoint written next loads.
        let changes_top = cx.before.top != cx.after.top;
        if changes_top && *self.tree != Tree::default() {
            let new = self.with_tree(Tree::default());
            return match crate::flatten::guard_update(cx.after, &new) {
                Some(g) => Absorbed::Replace(Arc::new(g), Vec::new()),
                None => Absorbed::Replace(Arc::new(new), Vec::new()),
            };
        }
        if !moves_a_module || self.markers.blocks.is_empty() {
            return Absorbed::Keep;
        }
        match crate::flatten::guard_update(cx.after, self) {
            Some(new) => Absorbed::Replace(Arc::new(new), Vec::new()),
            None => Absorbed::Keep,
        }
    }
}

/// One scope of the top module, as the scope table of the design holds it.
#[derive(Clone, Copy, Debug)]
pub struct ScopeView<'a> {
    /// The scope.
    pub id: craft_core::id::ScopeId,
    /// The flat path, `""` for the top.
    pub path: &'a str,
    /// The instance name in the parent, `""` for the top.
    pub name: &'a str,
    /// The parent scope, [`craft_core::id::ScopeId::ROOT`] for a scope at the top and for the top.
    pub parent: craft_core::id::ScopeId,
    /// The module the scope is an instance of (the top module for the top).
    pub module: &'a str,
    /// The definition of that module.
    pub def: &'a str,
    /// The cells of the parent that precede it.
    pub before_cells: u32,
    /// The place among the scopes of the parent with the same `before_cells`.
    pub seq: u32,
    /// What the record holds of its border.
    pub state: ScopeState,
}

/// The scopes of the top module of a design in preorder: the top itself (scope 0) and
/// every row of the scope table that the top module owns. The one list of the tree that
/// `design.flatten` made or the map kept: the record names a scope by its number in the table,
/// and the scopes of the other modules (the insides of blocks) are not in it.
#[derive(Clone, Debug)]
pub struct TopScopes<'a> {
    d: &'a crate::Design,
    /// The scope of each position; position 0 is the top.
    ids: Vec<craft_core::id::ScopeId>,
    /// The position of each scope by its number, `u32::MAX` for one that is not the top's.
    pos: Vec<u32>,
}

impl<'a> TopScopes<'a> {
    /// The scopes of the top module of `d`, in preorder: a scope, then each of its children
    /// (in the order of the table) with their subtrees. Only the top when it has none, and none at
    /// all when `d` has no top.
    #[must_use]
    pub fn of(d: &'a crate::Design) -> TopScopes<'a> {
        let mut ids = Vec::new();
        if let Some(top) = d.top {
            // The children of each scope of the top module, by the number of the parent, in the
            // order of the table (a dense list of the scopes of the top only).
            let mut kids: std::collections::HashMap<u32, Vec<u32>> =
                std::collections::HashMap::new();
            for i in 0..d.scopes.len() {
                if *d.scopes.owner.get(i) == top {
                    let id = craft_core::id::ScopeId::new(i + 1);
                    let parent = d
                        .scopes
                        .parent_of(id)
                        .map_or(0, craft_core::id::ScopeId::raw);
                    kids.entry(parent).or_default().push(id.raw());
                }
            }
            let mut stack: Vec<u32> = vec![0];
            while let Some(s) = stack.pop() {
                ids.push(craft_core::id::ScopeId::new(s));
                if let Some(k) = kids.get(&s) {
                    stack.extend(k.iter().rev());
                }
            }
        }
        let mut pos = vec![u32::MAX; d.scopes.len() as usize + 1];
        for (k, id) in ids.iter().enumerate() {
            pos[id.index()] = u32::try_from(k).unwrap_or(u32::MAX);
        }
        TopScopes { d, ids, pos }
    }

    /// The number of scopes, the top included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// True when the design has no top.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// The scope at position `k`.
    #[must_use]
    pub fn id(&self, k: usize) -> craft_core::id::ScopeId {
        self.ids[k]
    }

    /// The position of scope `id`, `None` when it is not a scope of the top module.
    #[must_use]
    pub fn position(&self, id: craft_core::id::ScopeId) -> Option<usize> {
        self.pos
            .get(id.index())
            .filter(|&&k| k != u32::MAX)
            .map(|&k| k as usize)
    }

    /// The scope at position `k`.
    ///
    /// # Panics
    /// Panics when `k` is not a position.
    #[must_use]
    pub fn view(&self, k: usize) -> ScopeView<'a> {
        use craft_core::names::NameLookup;
        let d = self.d;
        let id = self.ids[k];
        let top_name = || d.top.map_or("", |t| d.name(*d.modules.name.get(t.raw())));
        let text = |n: Option<craft_core::id::NameId>| n.map_or("", |n| d.name(n));
        ScopeView {
            id,
            path: text(d.scopes.path_of(id)),
            name: text(d.scopes.name_of(id)),
            parent: d
                .scopes
                .parent_of(id)
                .unwrap_or(craft_core::id::ScopeId::ROOT),
            module: if id.is_root() {
                top_name()
            } else {
                text(d.scopes.module_of(id))
            },
            def: if id.is_root() {
                top_name()
            } else {
                text(d.scopes.def_of(id))
            },
            before_cells: d.scopes.before_cells_of(id),
            seq: d.scopes.seq_of(id),
            state: d.scopes.state_of(id),
        }
    }

    /// The position of every scope of the table by its number (the root, 0, is position 0),
    /// `u32::MAX` for a scope of another module: one array to look the position of the scope of
    /// many objects up.
    #[must_use]
    pub fn positions(&self) -> Vec<u32> {
        self.pos.clone()
    }

    /// The scopes in order.
    pub fn iter(&self) -> impl Iterator<Item = ScopeView<'a>> + '_ {
        (0..self.ids.len()).map(|k| self.view(k))
    }

    /// The scope of each flat path, the top excluded.
    #[must_use]
    pub fn by_path(&self) -> HashMap<&'a str, craft_core::id::ScopeId> {
        self.iter().skip(1).map(|v| (v.path, v.id)).collect()
    }
}

/// The common parent scope of `scopes`: the deepest scope that is the scope or an ancestor of
/// each. The root (the top) for no scope or scopes with nothing in common.
#[must_use]
pub fn common_scope(
    d: &crate::Design,
    scopes: impl IntoIterator<Item = craft_core::id::ScopeId>,
) -> craft_core::id::ScopeId {
    use craft_core::id::ScopeId;
    let chain = |mut s: ScopeId| {
        let mut up = vec![s];
        while let Some(p) = d.scopes.parent_of(s) {
            up.push(p);
            s = p;
        }
        up.reverse();
        up
    };
    let mut common: Option<Vec<ScopeId>> = None;
    for s in scopes {
        let c = chain(s);
        common = Some(match common {
            None => c,
            Some(prev) => prev
                .iter()
                .zip(&c)
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| *a)
                .collect(),
        });
    }
    common
        .and_then(|c| c.last().copied())
        .unwrap_or(ScopeId::ROOT)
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
