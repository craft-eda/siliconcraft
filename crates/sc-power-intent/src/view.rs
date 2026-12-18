//! The [`DesignView`] of `sc-upf` on a design and its hierarchy.
//!
//! Scopes are the module instances, expanded from the top module; a leaf cell instance (a
//! library cell) is an instance of its scope and no scope. Each scope has sorted tables of its
//! instances, ports and nets, so a lookup bisects. The names are the names the modules give
//! (a vector port or net is one object by its declared name).
//!
//! Two shapes of design are read:
//!
//! - A design with modules (a netlist as read, also after the `uniquify` stage of `synthesize`): the scopes of a
//!   module share one table, built once per module.
//! - A flattened design (the `hier` record holds a tree): the scopes are the instances of the
//!   tree, with the cells of the flat top module placed by the scope their column says
//!   ([`sc_db::TopScopes`]), the nets and ports of each instance from the rows of the
//!   record (a net that a boundary joined is still there under the name its scope gives), and
//!   below every cell that has a module as its master (a kept instance) the hierarchy of that
//!   module, which flatten did not expand.
//!
//! So a name resolves the same way before and after `design.flatten`.
//!
//! Cost: one pass over the instance, net and port tables, parallel by row ranges and sorted by
//! module (or by scope for a flattened design); the tables are built per module or per scope
//! in parallel, the scope tree level by level with each level in parallel. The serial parts
//! are the assignment of the scope ids and the push of the table of a scope, one push per
//! scope, and the check of a module of a design with modules, one step per module: the size of
//! the hierarchy, not of the netlist. The output does not depend on the thread count.

use std::collections::BTreeMap;

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::hier_name::{self, HierPath};
use sc_core::id::{LibCellId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::library::{Master, SpecialRole};
use sc_db::{Design, HierRecord, LibSet, MasterRef, PortDir};
use sc_upf::model::Direction;
use sc_upf::{DesignView, LibAttr, Name, ObjectKind, ScopeId, SupplyPin};

use crate::codes::{
    BAD_INSTANCE_NAME, DEPTH_LIMIT, DUPLICATE_INSTANCE, NO_LIBRARY, NO_TOP, TOO_DEEP,
};

/// The deepest hierarchy the view expands.
pub const MAX_DEPTH: usize = 1024;

/// What an instance of a table is, for the expansion of the scopes.
#[derive(Clone, Copy, Debug)]
enum Kid {
    /// A library cell: a leaf.
    Leaf,
    /// An instance of the module with this row: a scope, expanded from the module.
    Module(u32),
    /// An instance of the recorded tree of a flattened design: a scope that exists already.
    Row(u32),
}

/// The sorted tables of one scope.
#[derive(Default, Debug)]
struct Tables {
    instances: Vec<Name>,
    modules: Vec<Name>,
    kids: Vec<Kid>,
    ports: Vec<Name>,
    dirs: Vec<Option<Direction>>,
    nets: Vec<Name>,
}

/// The rows of a table that a [`Tables`] is made of, before the sort.
#[derive(Default)]
struct Raw {
    insts: Vec<(Name, Name, Kid)>,
    ports: Vec<(Name, Option<Direction>)>,
    nets: Vec<Name>,
}

impl Raw {
    fn finish(mut self) -> Result<Tables, Diagnostic> {
        self.insts.sort_by(|a, b| a.0.cmp(&b.0));
        self.ports.sort_by(|a, b| a.0.cmp(&b.0));
        self.ports.dedup_by(|a, b| a.0 == b.0);
        self.nets.sort();
        self.nets.dedup();
        let mut t = Tables::default();
        for (name, module, kid) in self.insts {
            t.instances.push(name);
            t.modules.push(module);
            t.kids.push(kid);
        }
        for (name, dir) in self.ports {
            t.ports.push(name);
            t.dirs.push(dir);
        }
        t.nets = self.nets;
        for w in t.instances.windows(2) {
            if w[0] == w[1] {
                return Err(Diagnostic::new(
                    DUPLICATE_INSTANCE,
                    format!("the instance name `{}` is used twice in one module", w[0]),
                ));
            }
        }
        Ok(t)
    }
}

/// One scope.
#[derive(Debug)]
struct ScopeRow {
    name: Name,
    module: Name,
    children: Vec<ScopeId>,
    table: usize,
}

/// A library cell the design uses.
#[derive(Debug, Default)]
struct Cell {
    pins: Vec<SupplyPin>,
    attrs: Vec<LibAttr>,
}

/// The design as `sc-upf` reads it. It owns its tables.
#[derive(Debug)]
pub struct DesignViewOf {
    top: String,
    scopes: Vec<ScopeRow>,
    tables: Vec<Tables>,
    cells: BTreeMap<Name, Cell>,
}

fn dir_of(d: PortDir) -> Direction {
    match d {
        PortDir::Input => Direction::In,
        PortDir::Output => Direction::Out,
        PortDir::Inout => Direction::Inout,
    }
}

fn true_false(b: bool) -> String {
    if b { "TRUE" } else { "FALSE" }.to_owned()
}

/// The supply pins of a cell and the attributes its library implies (8.3.1, Annex F): the
/// related supply pins of a pin, `is_macro_cell` and `switch_cell_type`. Liberty attributes
/// the compiled library does not keep (`is_isolated`, `is_analog`, `short`) give nothing.
fn cell_of(m: &Master) -> Cell {
    let pins = m
        .pins
        .iter()
        .filter_map(|p| {
            p.supply.as_ref().map(|s| SupplyPin {
                name: p.name.as_str().into(),
                pg_type: s.pg_type.liberty().into(),
            })
        })
        .collect();
    let mut attrs: Vec<LibAttr> = Vec::new();
    let cell_attr = |name: &str, value: String| LibAttr {
        port: None,
        part: None,
        name: name.to_owned(),
        value,
    };
    if let Some(b) = m.low_power.is_macro {
        attrs.push(cell_attr("UPF_is_hard_macro", true_false(b)));
    }
    for r in &m.special {
        if let SpecialRole::Switch(t) = r {
            attrs.push(cell_attr("UPF_switch_cell_type", t.clone()));
        }
    }
    for p in &m.pins {
        let mut related = |name: &str, idx: Option<u16>| {
            if let Some(q) = idx.and_then(|i| m.pins.get(usize::from(i))) {
                attrs.push(LibAttr {
                    port: Some(p.name.as_str().into()),
                    part: None,
                    name: name.to_owned(),
                    value: q.name.clone(),
                });
            }
        };
        related("UPF_related_power_port", p.related.power);
        related("UPF_related_ground_port", p.related.ground);
        related("UPF_related_bias_ports", p.related.bias);
    }
    attrs.sort_by(|a, b| (&a.port, &a.name).cmp(&(&b.port, &b.name)));
    Cell { pins, attrs }
}

/// The live rows `(parent, row)` of a table, sorted by parent then row.
fn live_rows(
    n: u32,
    alive: impl Fn(u32) -> bool + Sync,
    parent: impl Fn(u32) -> u32 + Sync,
) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = (0..n)
        .into_par_iter()
        .filter(|&i| alive(i))
        .map(|i| (parent(i), i))
        .collect();
    #[allow(
        clippy::disallowed_methods,
        reason = "the elements are totally ordered, so the sorted list is the same at any thread count"
    )]
    v.par_sort_unstable();
    v
}

/// The rows of `parent` in `rows` (sorted by parent).
fn of_parent(rows: &[(u32, u32)], parent: u32) -> &[(u32, u32)] {
    let lo = rows.partition_point(|r| r.0 < parent);
    let hi = rows.partition_point(|r| r.0 <= parent);
    &rows[lo..hi]
}

/// What the build reads of the design, shared by the shapes.
struct Source<'a> {
    d: &'a Design,
    libs: &'a LibSet,
}

impl Source<'_> {
    fn master_name(&self, m: MasterRef) -> Name {
        match m {
            MasterRef::LibCell(id) => self.libs.master(id).name.as_str().into(),
            MasterRef::Module(id) => self.d.name(*self.d.modules.name.get(id.raw())).into(),
        }
    }

    fn kid(m: MasterRef) -> Kid {
        match m {
            MasterRef::LibCell(_) => Kid::Leaf,
            MasterRef::Module(id) => Kid::Module(id.raw()),
        }
    }

    fn inst(&self, row: u32, local: &str) -> Result<(Name, Name, Kid), Diagnostic> {
        let m = *self.d.insts.master.get(row);
        if hier_name::seg(local).is_err() {
            return Err(Diagnostic::new(
                BAD_INSTANCE_NAME,
                format!(
                    "the instance `{local}` of `{}` cannot be a part of a path",
                    self.master_name(m)
                ),
            ));
        }
        Ok((local.into(), self.master_name(m), Self::kid(m)))
    }

    fn port(&self, row: u32) -> (Name, Option<Direction>) {
        let name = self.d.name(*self.d.ports.name.get(row));
        (name.into(), Some(dir_of(*self.d.ports.dir.get(row))))
    }

    fn net(&self, row: u32) -> Name {
        self.d.net_name(row).into()
    }
}

/// The scope tree under construction.
struct Build {
    scopes: Vec<ScopeRow>,
    parent: Vec<u32>,
    /// The module a scope was expanded from, for the cycle check.
    from_module: Vec<Option<u32>>,
    depth: Vec<u32>,
}

impl DesignViewOf {
    /// The view of `design` with the cells of `libs`.
    ///
    /// # Errors
    /// `PWI0002` without a top module, `PWI0003` is for a caller without libraries, `PWI0005`
    /// for a module that contains itself or a hierarchy past [`MAX_DEPTH`], `PWI0006` for an
    /// instance name that is no part of a path.
    pub fn new(design: &Design, libs: &LibSet) -> Result<Self, Vec<Diagnostic>> {
        let top = design.top.ok_or_else(|| {
            vec![Diagnostic::new(
                NO_TOP,
                "the design has no top module".to_owned(),
            )]
        })?;
        let src = Source { d: design, libs };
        let top_name = design.name(*design.modules.name.get(top.raw())).to_owned();
        let flat = sc_db::hierarchy::scoped(design);
        let tops = flat.map(|_| sc_db::TopScopes::of(design));
        let (tables, roots) = match flat {
            Some(rec) => flat_tables(&src, rec, top)?,
            None => module_tables(&src, None)?,
        };
        let mut view = DesignViewOf {
            top: top_name.clone(),
            scopes: Vec::new(),
            tables,
            cells: BTreeMap::new(),
        };
        view.expand(&roots, &top_name, top, tops.as_ref())?;
        view.cells = used_cells(&src);
        Ok(view)
    }

    /// Expands the scope tree.
    #[allow(clippy::too_many_lines, reason = "one pass over the scopes")]
    fn expand(
        &mut self,
        roots: &Roots,
        top_name: &str,
        top: ModuleId,
        flat: Option<&sc_db::TopScopes<'_>>,
    ) -> Result<(), Vec<Diagnostic>> {
        let mut b = Build {
            scopes: Vec::new(),
            parent: Vec::new(),
            from_module: Vec::new(),
            depth: Vec::new(),
        };
        let mut frontier: Vec<u32> = Vec::new();
        if let (Some(tops), Some(rows)) = (flat, &roots.rows) {
            for (r, &table) in rows.iter().enumerate().take(tops.len()) {
                let h = tops.view(r);
                let (name, module) = if r == 0 {
                    (String::new(), top_name.to_owned())
                } else {
                    (h.name.to_owned(), h.module.to_owned())
                };
                b.scopes.push(ScopeRow {
                    name: name.into(),
                    module: module.into(),
                    children: Vec::new(),
                    table,
                });
                b.parent.push(if r == 0 {
                    u32::MAX
                } else {
                    tops.position(h.parent)
                        .map_or(u32::MAX, |p| u32::try_from(p).unwrap_or(u32::MAX))
                });
                b.from_module.push(Some(top.raw()));
                b.depth.push(0);
                frontier.push(u32::try_from(r).unwrap_or(u32::MAX));
            }
            // Depth of the rows: parents come first in the depth-first order.
            for r in 1..b.scopes.len() {
                let p = b.parent[r] as usize;
                b.depth[r] = b.depth[p] + 1;
            }
        } else {
            b.scopes.push(ScopeRow {
                name: Name::default(),
                module: top_name.into(),
                children: Vec::new(),
                table: top.raw() as usize,
            });
            b.parent.push(u32::MAX);
            b.from_module.push(Some(top.raw()));
            b.depth.push(0);
            frontier.push(0);
        }
        while !frontier.is_empty() {
            let level: Vec<Vec<Child>> = frontier
                .par_iter()
                .map(|&s| children_of(&self.tables[b.scopes[s as usize].table]))
                .collect();
            let mut next: Vec<u32> = Vec::new();
            for (&s, kids) in frontier.iter().zip(level) {
                let mut ids: Vec<ScopeId> = Vec::with_capacity(kids.len());
                for kid in kids {
                    match kid {
                        Child::Existing(r) => ids.push(ScopeId(r)),
                        Child::New { name, module, row } => {
                            let depth = b.depth[s as usize] + 1;
                            let mut a = s;
                            let mut cyclic = false;
                            while a != u32::MAX {
                                if b.from_module[a as usize] == Some(row) {
                                    cyclic = true;
                                    break;
                                }
                                a = b.parent[a as usize];
                            }
                            if cyclic || depth as usize > MAX_DEPTH {
                                let mut chain: Vec<&str> = Vec::new();
                                let mut a = s;
                                while a != u32::MAX {
                                    chain.push(&b.scopes[a as usize].name);
                                    a = b.parent[a as usize];
                                }
                                chain.reverse();
                                let at = sc_core::hier_name::join(
                                    chain.iter().copied().chain(std::iter::once(&*name)),
                                );
                                let (code, why) = if cyclic {
                                    (TOO_DEEP, "is the module of one of its parents")
                                } else {
                                    (DEPTH_LIMIT, "is deeper than the limit")
                                };
                                return Err(vec![Diagnostic::new(
                                    code,
                                    format!("the instance `{at}` of `{module}` {why}"),
                                )]);
                            }
                            let id = u32::try_from(b.scopes.len()).unwrap_or(u32::MAX);
                            b.scopes.push(ScopeRow {
                                name,
                                module,
                                children: Vec::new(),
                                table: row as usize,
                            });
                            b.parent.push(s);
                            b.from_module.push(Some(row));
                            b.depth.push(depth);
                            next.push(id);
                            ids.push(ScopeId(id));
                        }
                    }
                }
                b.scopes[s as usize].children = ids;
            }
            // The rows of a flattened design are all in the first frontier.
            frontier = next;
        }
        self.scopes = b.scopes;
        Ok(())
    }

    /// The number of scopes.
    #[must_use]
    pub fn scopes(&self) -> usize {
        self.scopes.len()
    }

    fn tables_of(&self, s: ScopeId) -> &Tables {
        &self.tables[self.scopes[s.0 as usize].table]
    }
}

/// Where the scopes start: for a flattened design, the table of each row of the tree.
struct Roots {
    rows: Option<Vec<usize>>,
}

/// A child of a scope.
enum Child {
    Existing(u32),
    New { name: Name, module: Name, row: u32 },
}

fn children_of(t: &Tables) -> Vec<Child> {
    let mut out = Vec::new();
    for (i, k) in t.kids.iter().enumerate() {
        match *k {
            Kid::Leaf => {}
            Kid::Row(r) => out.push(Child::Existing(r)),
            Kid::Module(m) => out.push(Child::New {
                name: t.instances[i].clone(),
                module: t.modules[i].clone(),
                row: m,
            }),
        }
    }
    out
}

/// The tables of a design with modules: one per live module, indexed by the module row.
fn module_tables(
    src: &Source<'_>,
    skip: Option<ModuleId>,
) -> Result<(Vec<Tables>, Roots), Vec<Diagnostic>> {
    let d = src.d;
    let insts = live_rows(
        d.insts.len(),
        |i| *d.insts.alive.get(i),
        |i| d.insts.parent.get(i).raw(),
    );
    let nets = live_rows(
        d.nets.len(),
        |i| *d.nets.alive.get(i),
        |i| d.nets.parent.get(i).raw(),
    );
    let ports = live_rows(
        d.ports.len(),
        |i| *d.ports.alive.get(i),
        |i| d.ports.module.get(i).raw(),
    );
    let built: Vec<Result<Tables, Diagnostic>> = (0..d.modules.len())
        .into_par_iter()
        .map(|m| {
            let mut raw = Raw::default();
            if !*d.modules.alive.get(m) || skip.is_some_and(|s| s.raw() == m) {
                return raw.finish();
            }
            for &(_, i) in of_parent(&insts, m) {
                let local = d.inst_name(i);
                raw.insts.push(src.inst(i, &local)?);
            }
            for &(_, i) in of_parent(&ports, m) {
                raw.ports.push(src.port(i));
            }
            for &(_, i) in of_parent(&nets, m) {
                raw.nets.push(src.net(i));
            }
            raw.finish()
        })
        .collect();
    let tables = built
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| vec![e])?;
    Ok((tables, Roots { rows: None }))
}

/// The rows of `v` (sorted by the first field) whose first field is `key`.
fn rows_of<T>(v: &[(u32, T)], key: u32) -> &[(u32, T)] {
    let lo = v.partition_point(|r| r.0 < key);
    let hi = v.partition_point(|r| r.0 <= key);
    &v[lo..hi]
}

/// The tables of a flattened design: the module tables first (for the kept instances), then
/// one per row of the tree.
///
/// Every part of the build is parallel by cells, nets, ports or rows: the contributions are
/// collected in parallel in input order, sorted by row (stable, so ties keep their order and
/// the output does not depend on the thread count), cut into one range per row by bisection,
/// and each row is built from its ranges in parallel. An error is the first one in row order.
/// The serial part is one push per row of the tree (the table of the row), the size of the
/// instance tree and not of the netlist.
///
/// Nets and ports are those the design has now. A net row of the record is a net of its scope
/// only while the flat net it joined is a net of the flat top module; a deleted net does not
/// resolve. A port of the top module is the design's port. The ports of the other rows exist
/// only in the record (the flat design has no module for them), so they are the record's.
#[allow(clippy::too_many_lines, reason = "one pass over the tables")]
fn flat_tables(
    src: &Source<'_>,
    rec: &HierRecord,
    top: ModuleId,
) -> Result<(Vec<Tables>, Roots), Vec<Diagnostic>> {
    let d = src.d;
    // The modules that stay: the hierarchy of a kept instance. The top module is the flat one;
    // its scopes are the rows, so its own table is not used.
    let (mut tables, _) = module_tables(src, Some(top))?;
    let base = tables.len();
    let tops = sc_db::TopScopes::of(d);
    let n = tops.len();
    // The position of a scope the record names by its number, `u32::MAX` for none.
    let at = |s: u32| {
        tops.position(sc_core::id::ScopeId::new(s))
            .map_or(u32::MAX, |p| u32::try_from(p).unwrap_or(u32::MAX))
    };
    // The cells of the flat top module, by the scope their column names.
    let cells = live_rows(
        d.insts.len(),
        |i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == top,
        |_| 0,
    );
    let mut split: Vec<(u32, u32, String)> = cells
        .par_iter()
        .map(|&(_, i)| {
            (
                at(d.insts.scope.get(i).raw()),
                i,
                d.inst_local(i).to_owned(),
            )
        })
        .collect();
    #[allow(
        clippy::disallowed_methods,
        reason = "the elements are totally ordered, so the sorted list is the same at any thread count"
    )]
    split.par_sort_unstable();
    #[allow(clippy::type_complexity, reason = "one use")]
    let made: Vec<(u32, Result<(Name, Name, Kid), Diagnostic>)> = split
        .par_iter()
        .map(|(row, i, local)| (*row, src.inst(*i, local)))
        .collect();
    if let Some((_, Err(e))) = made.par_iter().find_first(|(_, r)| r.is_err()) {
        return Err(vec![e.clone()]);
    }
    let cell_insts: Vec<(u32, (Name, Name, Kid))> = made
        .into_par_iter()
        .filter_map(|(row, r)| r.ok().map(|x| (row, x)))
        .collect();
    // The child instances of the tree are instances of their parent.
    let mut child_insts: Vec<(u32, (Name, Name, Kid))> = (1..n)
        .into_par_iter()
        .map(|k| {
            let h = tops.view(k);
            (
                at(h.parent.raw()),
                (
                    h.name.into(),
                    h.module.into(),
                    Kid::Row(u32::try_from(k).unwrap_or(u32::MAX)),
                ),
            )
        })
        .collect();
    child_insts.par_sort_by_key(|r| r.0);
    // The flat nets and ports of the top module, as they are now.
    let nets = live_rows(
        d.nets.len(),
        |i| *d.nets.alive.get(i),
        |i| d.nets.parent.get(i).raw(),
    );
    let top_nets = of_parent(&nets, top.raw());
    let mut live: Vec<(std::borrow::Cow<'_, str>, Option<i32>)> = top_nets
        .par_iter()
        .map(|&(_, i)| (d.net_name(i), d.nets.bit_of(NetId::new(i))))
        .collect();
    #[allow(
        clippy::disallowed_methods,
        reason = "the elements are totally ordered, so the sorted list is the same at any thread count"
    )]
    live.par_sort_unstable();
    // The nets of each instance as its module names them, kept while the flat net they are
    // part of is there (a row without a flat name is kept), and the nets the top module has
    // now under the name of their scope (a net a later step added).
    let mut net_rows: Vec<(u32, Name)> = (0..rec.nets().len())
        .into_par_iter()
        .filter(|&k| {
            let (name, bit) = rec.flat_key(d, k);
            name.is_empty()
                || live
                    .binary_search(&(std::borrow::Cow::Borrowed(name.as_str()), bit))
                    .is_ok()
        })
        .filter_map(|k| {
            let h = &rec.nets()[k];
            (at(h.inst) != u32::MAX).then(|| (at(h.inst), rec.str(h.name).into()))
        })
        .collect();
    let added: Vec<(u32, Name)> = top_nets
        .par_iter()
        .map(|&(_, i)| {
            (
                at(d.nets.scope.get(i).raw()),
                d.net_local(NetId::new(i)).into(),
            )
        })
        .collect();
    net_rows.extend(added);
    net_rows.par_sort_by_key(|r| r.0);
    // The ports: the record's rows of the other instances, then the top ports of the design.
    // The record's row wins over a port of the same name (the first of the two is kept).
    let mut port_rows: Vec<(u32, (Name, Option<Direction>))> = rec
        .ports()
        .par_iter()
        .filter(|p| p.inst != 0 && at(p.inst) != u32::MAX)
        .map(|p| {
            let dir = match p.dir {
                0 => Some(Direction::In),
                1 => Some(Direction::Out),
                2 => Some(Direction::Inout),
                _ => None,
            };
            (at(p.inst), (rec.str(p.name).into(), dir))
        })
        .collect();
    let ports = live_rows(
        d.ports.len(),
        |i| *d.ports.alive.get(i),
        |i| d.ports.module.get(i).raw(),
    );
    let top_ports: Vec<(u32, (Name, Option<Direction>))> = of_parent(&ports, top.raw())
        .par_iter()
        .map(|&(_, i)| (0, src.port(i)))
        .collect();
    port_rows.extend(top_ports);
    port_rows.par_sort_by_key(|r| r.0);
    let built: Vec<Result<Tables, Diagnostic>> = (0..u32::try_from(n).unwrap_or(u32::MAX))
        .into_par_iter()
        .map(|r| {
            let mut raw = Raw::default();
            raw.insts
                .extend(rows_of(&cell_insts, r).iter().map(|x| x.1.clone()));
            raw.insts
                .extend(rows_of(&child_insts, r).iter().map(|x| x.1.clone()));
            raw.nets
                .extend(rows_of(&net_rows, r).iter().map(|x| x.1.clone()));
            raw.ports
                .extend(rows_of(&port_rows, r).iter().map(|x| x.1.clone()));
            raw.finish()
        })
        .collect();
    let mut rows = Vec::with_capacity(n);
    for t in built {
        rows.push(tables.len());
        tables.push(t.map_err(|e| vec![e])?);
    }
    debug_assert_eq!(rows[0], base);
    Ok((tables, Roots { rows: Some(rows) }))
}

/// The library cells the instances use, with their supply pins and attributes.
fn used_cells(src: &Source<'_>) -> BTreeMap<Name, Cell> {
    let d = src.d;
    let mut ids: Vec<u32> = (0..d.insts.len())
        .into_par_iter()
        .filter(|&i| *d.insts.alive.get(i))
        .filter_map(|i| match *d.insts.master.get(i) {
            MasterRef::LibCell(id) => Some(id.raw()),
            MasterRef::Module(_) => None,
        })
        .collect();
    #[allow(
        clippy::disallowed_methods,
        reason = "the elements are totally ordered, so the sorted list is the same at any thread count"
    )]
    ids.par_sort_unstable();
    ids.dedup();
    let rows: Vec<(Name, Cell)> = ids
        .par_iter()
        .map(|&id| {
            let m = src.libs.master(LibCellId::new(id));
            (m.name.as_str().into(), cell_of(m))
        })
        .collect();
    let mut out = BTreeMap::new();
    for (n, c) in rows {
        out.entry(n).or_insert(c);
    }
    out
}

impl DesignView for DesignViewOf {
    fn top_module(&self) -> &str {
        &self.top
    }

    fn scope_count(&self) -> usize {
        self.scopes.len()
    }

    fn scope_name(&self, s: ScopeId) -> &str {
        &self.scopes[s.0 as usize].name
    }

    fn scope(&self, path: &HierPath) -> Option<ScopeId> {
        let mut at = ScopeId(0);
        for seg in path.segments() {
            let kids = &self.scopes[at.0 as usize].children;
            let i = kids
                .binary_search_by(|k| self.scopes[k.0 as usize].name.as_ref().cmp(seg))
                .ok()?;
            at = kids[i];
        }
        Some(at)
    }

    fn module_of(&self, s: ScopeId) -> &str {
        &self.scopes[s.0 as usize].module
    }

    fn children(&self, s: ScopeId) -> &[ScopeId] {
        &self.scopes[s.0 as usize].children
    }

    fn objects(&self, s: ScopeId, kind: ObjectKind) -> &[Name] {
        let t = self.tables_of(s);
        match kind {
            ObjectKind::Instance => &t.instances,
            ObjectKind::Port => &t.ports,
            ObjectKind::Net => &t.nets,
            ObjectKind::Process => &[],
        }
    }

    fn instance_modules(&self, s: ScopeId) -> &[Name] {
        &self.tables_of(s).modules
    }

    fn port_directions(&self, s: ScopeId) -> &[Option<Direction>] {
        &self.tables_of(s).dirs
    }

    fn supply_pins(&self, cell: &Name) -> &[SupplyPin] {
        self.cells.get(cell).map_or(&[], |c| c.pins.as_slice())
    }

    fn attributes(&self, _: ScopeId, _: &Name) -> &[(String, String)] {
        // The netlist carries no attributes of its own: `UPF_*` attributes in it are refused
        // by the Verilog reader, and other attributes are not stored.
        &[]
    }

    fn cell_attributes(&self, cell: &Name) -> &[LibAttr] {
        self.cells.get(cell).map_or(&[], |c| c.attrs.as_slice())
    }
}

/// The error for a design with no library set.
#[must_use]
pub(crate) fn no_library() -> Diagnostic {
    Diagnostic::new(
        NO_LIBRARY,
        "the design has no library set: run `lib.load` first".to_owned(),
    )
}
