//! Loads a DEF model into the design database.
//!
//! The checks of the netlist, the floorplan, the via definitions and the gcell grid run on the
//! model and the library set. In build mode the nets come a batch at a time ([`NetSource`]):
//! the top module and the floorplan are made once they are checked, and each net when the
//! checks meet it, so the design holds the names and no model of all the nets is held. A
//! failed check leaves the transaction part-filled, and the caller drops it. The wiring of
//! each net is checked just before its rows are added, so no plan of all the routing is held;
//! a failed check of the wiring fails the read with the diagnostics of all the wiring, in file
//! order. The only errors that can still come from the database are mapped to diagnostics with
//! the span of the item.

use std::collections::HashMap;
use std::num::NonZeroU8;
use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};
use craft_core::geom::{Orient, Point, Rect};
use craft_core::hier_name;
use craft_core::id::{InstId, LayerId, LibCellId, ModuleId, NameId, NetId, PortId, RegionId};
use craft_db::tracks::{TrackMask, TrackPattern};
use craft_db::{
    BlockageKind, DbError, Design, LibSet, MasterRef, PlaceStatus, PortDir, RegionKind, TrackDir,
    Txn,
};

use crate::Span;
use crate::codes::{
    DEF0101, DEF0105, DEF0106, DEF0107, DEF0108, DEF0109, DEF0110, DEF0111, DEF0112, DEF0113,
    DEF0114, DEF0119, DEF0120, DEF0121, DEF0124, DEF0125, DEF0126, DEF0127, DEF0132, DEF0133,
    DEF0146, DEF0156,
};
use crate::def::annotate::Annotation;
use crate::def::load_route::{Routed, Wiring};
use crate::def::model::{
    Def, DefBlockageKind, DefDir, DefOrient, DefRegionKind, DefTrackDir, Name, NameBit, NetConn,
    NetUse, Pin, Placement, Pt,
};
use crate::def::use_record::{DEF_USE, DefUse, UseClass};
use crate::folds::Folds;
use crate::glob::Pattern;
use craft_format::Spanned;
use sc_def::Tracks;
use sc_def::codes::{DEF0002, DEF0005, DEF0006, DEF0010};
use sc_def::{CompName, NetBatch};

/// The most glob steps the wildcard group members of one file may take in all. A step is one
/// pass of the matching loop, a backtrack included, and one is a few nanoseconds, so the limit is
/// seconds at worst. A pattern such as `u_core/*` costs about the length of the name per
/// component; 10^6 components of 20 characters and 100 such patterns take about 2 * 10^9 steps.
/// A crafted pattern such as `*a*a*...b` against long names costs far more per name.
pub(super) const MAX_GROUP_WORK: u64 = 1 << 32;

/// How a load treats the file.
#[derive(Clone, Debug, Default)]
pub struct LoadOptions {
    /// Every instance of the top module must be placed after the load (`DEF0111`).
    pub require_placed: bool,
    /// Annotate mode: a net whose connections differ from the netlist takes the connections of
    /// the file (`DEF0144`, a warning) instead of failing with `DEF0104`. The file is then the
    /// connectivity of the design, as when a flow reads the DEF into a database and does not
    /// link the netlist. A connection the netlist has no counterpart for is still `DEF0104`.
    pub file_nets_win: bool,
    /// A `ROW` that names a site the library set does not have is skipped, and one note
    /// (`DEF0146`) counts the skipped rows per site, instead of failing with `DEF0108`.
    pub skip_unknown_site_rows: bool,
    /// A folder for the files a large read moves the tables it made to as it goes
    /// ([`Txn::spill`]), so that they need not stay in memory; without one they do.
    pub scratch: Option<std::path::PathBuf>,
}

/// The rows a read adds to the large tables before it moves them to disk.
pub(crate) const SPILL_ROWS: u64 = if cfg!(test) { 4 } else { 1 << 22 };

/// The rows of the large tables of `d`, which [`Txn::spill`] moves.
pub(crate) fn spilled_rows(d: &craft_db::Design) -> u64 {
    [
        d.insts.len(),
        d.nets.len(),
        d.pins.len(),
        d.segs.len(),
        d.vias.len(),
    ]
    .into_iter()
    .map(u64::from)
    .sum()
}

/// What a load did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The design had no netlist, so DEF made it.
    Build,
    /// The design had a netlist, so DEF added placement and the floorplan.
    Annotate,
}

/// The counts of a load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefSummary {
    /// How the file was used.
    pub mode: Mode,
    /// Components read.
    pub components: u32,
    /// Nets made.
    pub nets: u32,
    /// Instances of the top module that are not placed.
    pub unplaced: u32,
}

/// A failure that is already in the diagnostics.
pub(super) struct Bail;

pub(super) type Step<T> = Result<T, Bail>;

pub(super) fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn orient(o: DefOrient) -> Orient {
    match o {
        DefOrient::N => Orient::N,
        DefOrient::S => Orient::S,
        DefOrient::E => Orient::E,
        DefOrient::W => Orient::W,
        DefOrient::Fn => Orient::FN,
        DefOrient::Fs => Orient::FS,
        DefOrient::Fe => Orient::FE,
        DefOrient::Fw => Orient::FW,
    }
}

/// A location and status in database units.
pub(super) struct At {
    pub(super) point: Point,
    pub(super) orient: Orient,
    pub(super) status: PlaceStatus,
}

pub(super) type NetKey = (String, Option<i32>);

pub(super) fn key(n: &NameBit) -> NetKey {
    (n.name.clone(), n.bit)
}

/// A net name and bit of the file, borrowed from the model: the plan of a large file names
/// many million nets, and a copy of each name would be as large as the names of the model.
pub(super) type FileKey<'d> = (&'d str, Option<i32>);

pub(super) fn file_key(n: &NameBit) -> FileKey<'_> {
    (&n.name, n.bit)
}

/// The order in which a build adds the ports of the `PINS` items: file order, with the bits of a
/// bus together at the place of its first item. DEF declares no range for a bus, and a file may
/// list its bits in any order (`p[0]`, `p[10]`, `p[1]`). Bits that do not step by one in file
/// order come from the highest to the lowest, so the rows of the port are those of one range.
fn port_order(pins: &[Pin]) -> Vec<usize> {
    let mut group_of: HashMap<&str, usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, p) in pins.iter().enumerate() {
        let g = *group_of.entry(&p.name.value.name).or_insert(groups.len());
        match groups.get_mut(g) {
            Some(group) => group.push(i),
            None => groups.push(vec![i]),
        }
    }
    let bit = |i: usize| pins[i].name.value.bit.map(i64::from);
    for g in &mut groups {
        let by = |step: i64| {
            g.windows(2)
                .all(|w| matches!((bit(w[0]), bit(w[1])), (Some(a), Some(b)) if b - a == step))
        };
        if !by(1) && !by(-1) {
            g.sort_by_key(|&i| std::cmp::Reverse(bit(i)));
        }
    }
    groups.concat()
}

/// The cell in [`Plan::comps`] of a component whose master is not a library cell, or that is
/// declared a second time: the read fails, and nothing builds it.
const NO_CELL: LibCellId = LibCellId::new(u32::MAX);

/// The component of a connection: the first of its name in the file.
pub(super) fn comp_of(def: &Def, c: &CompName) -> Option<usize> {
    match c {
        CompName::Declared(i) => Some(*i as usize),
        CompName::Other(n) => def.components.find(n),
    }
}

/// Items mapped on threads at once: below this, one thread maps them.
const PAR_MIN: usize = if cfg!(test) { 2 } else { 1 << 14 };

/// `f` of each item of `items`, made on threads when there are many.
#[allow(
    clippy::disallowed_methods,
    reason = "each item is mapped on its own into its own place; the result does not depend on the threads"
)]
fn par_map<T: Sync, U: Send + Copy + Default>(items: &[T], f: impl Fn(&T) -> U + Sync) -> Vec<U> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(16));
    if items.len() < PAR_MIN || threads < 2 {
        return items.iter().map(f).collect();
    }
    let mut out = vec![U::default(); items.len()];
    let chunk = items.len().div_ceil(threads);
    let f = &f;
    std::thread::scope(|s| {
        for (o, i) in out.chunks_mut(chunk).zip(items.chunks(chunk)) {
            s.spawn(move || {
                for (o, i) in o.iter_mut().zip(i) {
                    *o = f(i);
                }
            });
        }
    });
    out
}

/// Instances made in one call of the database.
const INST_BATCH: usize = if cfg!(test) { 2 } else { 1 << 16 };

/// No slot: the connection is not to a pin the checks know, and the checks of
/// [`Loader::check_conn`] say why.
const NO_SLOT: usize = usize::MAX;

/// The slot in [`Plan::pin_net`] of each connection of `conns`, or [`NO_SLOT`]; found on
/// threads. `comps` is [`Plan::comps`].
fn pin_slots(
    def: &Def,
    libs: &LibSet,
    comps: &[(LibCellId, usize)],
    conns: &[NetConn],
) -> Vec<usize> {
    let slot = |c: &NetConn| -> Option<usize> {
        let NetConn::Comp { comp, pin } = c else {
            return None;
        };
        let &(cell, base) = comps.get(comp_of(def, &comp.value)?)?;
        if cell == NO_CELL {
            return None;
        }
        let pins = &libs.master(cell).pins;
        let k = pins
            .binary_search_by(|p| p.name.as_str().cmp(&*pin.value))
            .ok()?;
        Some(base + k)
    };
    par_map(conns, |c| slot(c).unwrap_or(NO_SLOT))
}

/// What the checks found out about the file, for the database calls.
#[derive(Default)]
pub(super) struct Plan<'d> {
    /// The nets in creation order.
    pub(super) nets: PlanNets<'d>,
    /// Per component, the group it belongs to.
    pub(super) group_of: Vec<Option<usize>>,
    /// Per component, the cell and the index of its first pin in `pin_net`.
    pub(super) comps: Vec<(LibCellId, usize)>,
    /// Per instance pin, the index of the net it connects to, or [`NO_NET`].
    pub(super) pin_net: Vec<u32>,
    pub(super) unplaced: Vec<usize>,
    /// The index in `PINS` of each pin name.
    pub(super) pin_ix: HashMap<NetKey, usize>,
    /// Per pin of `PINS`, the index of its net.
    pub(super) pin_nets: Vec<usize>,
    /// What annotate mode found out about the netlist; `None` in build mode.
    pub(super) ann: Option<Annotation>,
    /// Build mode: the top module the read makes.
    pub(super) top: Option<ModuleId>,
}

/// The checks while the nets of the file come in ([`Loader::check_head`]).
pub(super) struct Checks<'a> {
    pub(super) plan: Plan<'a>,
    /// A check failed.
    pub(super) bad: bool,
    ann: Option<Annotation>,
    /// Per net of the plan, true once `NETS` declares it.
    declared: Vec<bool>,
}

/// An instance pin of [`Plan::pin_net`] that no net connects.
pub(super) const NO_NET: u32 = u32::MAX;

/// The nets of a file by name and bit, numbered as the checks meet them. In build mode each is
/// made in the design when it is met, and the design holds its name; in annotate mode the
/// model holds the names.
#[derive(Default)]
pub(super) struct PlanNets<'d> {
    /// The numbers by the hash of the name and bit.
    table: hashbrown::HashTable<u32>,
    /// The hash of each.
    hashes: Vec<u64>,
    /// Seeded keys of a fast hash, so a file cannot choose names that collide; no output
    /// depends on them.
    hasher: hashbrown::DefaultHashBuilder,
    /// Annotate mode: the names of the file.
    file: Vec<FileKey<'d>>,
    /// Build mode: the nets of the design.
    pub(super) ids: Vec<NetId>,
}

/// Whether `id` is the net of the design `n` names.
fn same_net(d: &Design, id: NetId, n: (&str, Option<i32>)) -> bool {
    d.nets.bit_of(id) == n.1 && d.net_name(id) == n.0
}

impl<'d> PlanNets<'d> {
    fn hash(&self, n: (&str, Option<i32>)) -> u64 {
        use std::hash::BuildHasher as _;
        self.hasher.hash_one(n)
    }

    /// The net of hash `h` for which `same` holds. `same` sees only nets of that hash: in
    /// build mode it reads the net from the design, whose tables may be on disk.
    fn find_by(&self, h: u64, same: impl Fn(usize) -> bool) -> Option<usize> {
        let hashes = &self.hashes;
        self.table
            .find(h, |&i| hashes[i as usize] == h && same(i as usize))
            .map(|&i| i as usize)
    }

    fn push(&mut self, h: u64) -> usize {
        let i = self.hashes.len();
        self.hashes.push(h);
        let hashes = &self.hashes;
        self.table
            .insert_unique(h, u32::try_from(i).unwrap_or(u32::MAX), |&j| {
                hashes[j as usize]
            });
        i
    }

    /// Annotate mode: the number of the net `n` of the file, given one the first time.
    pub(super) fn touch_file(&mut self, n: &'d NameBit) -> usize {
        let k = file_key(n);
        let h = self.hash(k);
        let file = &self.file;
        if let Some(i) = self.find_by(h, |i| file[i] == k) {
            return i;
        }
        self.file.push(k);
        self.push(h)
    }

    /// Build mode: the number of the net `n` of the file, made in the top module `top` of the
    /// design the first time.
    pub(super) fn touch_built(
        &mut self,
        n: &NameBit,
        top: ModuleId,
        txn: &mut Txn<'_>,
    ) -> Result<usize, DbError> {
        let k = file_key(n);
        let h = self.hash(k);
        let (d, ids) = (txn.design(), &self.ids);
        if let Some(i) = self.find_by(h, |i| same_net(d, ids[i], k)) {
            return Ok(i);
        }
        let id = txn.add_net_bit(craft_db::ROOT_SCOPE, &n.name, n.bit, top)?;
        self.ids.push(id);
        Ok(self.push(h))
    }

    /// Build mode: [`PlanNets::touch_built`] of each net of `names`, in order, pushed to
    /// `out`. The new nets are made together.
    ///
    /// # Errors
    /// The index in `names` of the first net the design refuses, and why; `out` then holds
    /// the numbers of the nets before it.
    pub(super) fn touch_all_built(
        &mut self,
        names: &[&NameBit],
        top: ModuleId,
        txn: &mut Txn<'_>,
        out: &mut Vec<usize>,
    ) -> Result<(), (usize, DbError)> {
        let keys: Vec<FileKey<'_>> = names.iter().map(|n| file_key(n)).collect();
        let hashes = par_map(&keys, |&k| self.hash(k));
        let base = self.ids.len();
        // The nets to make, and the index in `names` of each.
        let mut new: Vec<FileKey<'_>> = Vec::new();
        let mut first: Vec<usize> = Vec::new();
        out.reserve(names.len());
        for (j, (&k, &h)) in keys.iter().zip(&hashes).enumerate() {
            let (d, ids) = (txn.design(), &self.ids);
            let same = |i: usize| match i.checked_sub(base) {
                Some(m) => new[m] == k,
                None => same_net(d, ids[i], k),
            };
            if let Some(i) = self.find_by(h, same) {
                out.push(i);
                continue;
            }
            new.push(k);
            first.push(j);
            out.push(self.push(h));
        }
        txn.add_net_bits(craft_db::ROOT_SCOPE, top, &new, &mut self.ids)
            .map_err(|(m, e)| {
                out.truncate(first[m]);
                (first[m], e)
            })
    }

    /// The number of the net `n` of the file, if it has one. `design` is that of build mode.
    pub(super) fn find(&self, n: &NameBit, design: &Design) -> Option<usize> {
        let k = file_key(n);
        let h = self.hash(k);
        if self.ids.is_empty() {
            return self.find_by(h, |i| self.file.get(i) == Some(&k));
        }
        self.find_by(h, |i| same_net(design, self.ids[i], k))
    }

    /// The name of net `i`, for a message. `design` is that of build mode.
    pub(super) fn name(&self, i: usize, design: Option<&Design>) -> String {
        match (self.file.get(i), self.ids.get(i), design) {
            (Some(k), _, _) => k.0.to_owned(),
            (None, Some(&id), Some(d)) => d.net_name(id).into_owned(),
            _ => String::new(),
        }
    }
}

pub(super) struct Loader<'a> {
    pub(super) def: &'a Def,
    pub(super) libs: Arc<LibSet>,
    pub(super) factor: i32,
    pub(super) file: &'a str,
    pub(super) diags: Vec<Diagnostic>,
    pub(super) folds: Folds,
    /// The glob steps left for the group patterns.
    pub(super) group_steps: u64,
    /// Annotate mode: the nets of the file that match a netlist net of another name (`DEF0143`),
    /// the file's key (in the netlist's divider) to the netlist's key.
    pub(super) net_alias: HashMap<NetKey, NetKey>,
    /// `LoadOptions::file_nets_win`.
    pub(super) file_nets_win: bool,
    /// `LoadOptions::skip_unknown_site_rows`.
    pub(super) skip_unknown_site_rows: bool,
    /// Annotate mode with `file_nets_win`: the connections to move, each to its net of the file.
    pub(super) moves: Vec<(super::annotate::Conn, NetId)>,
    /// Annotate mode with `file_nets_win`: the connections no net of the file lists, which leave
    /// their net.
    pub(super) disconnects: Vec<super::annotate::Conn>,
    /// The `USE` of each net of the file that has one, by net of the design.
    pub(super) net_uses: Vec<(NetId, UseClass)>,
    /// The `USE` of each pin of the file that has one, by port of the design.
    pub(super) port_uses: Vec<(PortId, UseClass)>,
    /// The connections of the nets, moved out of the model; the checks take and free them.
    pub(super) conns: Vec<NetConn>,
    /// `LoadOptions::scratch`, with the rows of the large tables at the last spill.
    pub(super) spill: Option<(std::path::PathBuf, u64)>,
    /// The names of the wiring by number.
    pub(super) wire_names: Arc<[Name]>,
}

/// The class of a `USE` value of the file.
pub(super) fn use_class(u: Option<&NetUse>) -> Option<UseClass> {
    Some(match u? {
        NetUse::Signal => UseClass::Signal,
        NetUse::Clock => UseClass::Clock,
        NetUse::Ground => UseClass::Ground,
        NetUse::Power => UseClass::Power,
        NetUse::Other(w) => UseClass::from_keyword(w)?,
    })
}

impl<'a> Loader<'a> {
    /// Moves the large tables to disk once [`SPILL_ROWS`] rows were added since the last
    /// time, when the load has a scratch folder. A spill that fails leaves them in memory.
    pub(super) fn spill(&mut self, txn: &mut Txn<'_>) {
        let Some((dir, last)) = &mut self.spill else {
            return;
        };
        let rows = spilled_rows(txn.design());
        if rows.saturating_sub(*last) >= SPILL_ROWS && txn.spill(dir).is_ok() {
            *last = rows;
        }
    }

    pub(super) fn err(&mut self, code: Code, span: Span, msg: impl Into<String>) {
        self.diags
            .push(Diagnostic::new(code, msg).at(span.loc(self.file)));
    }

    pub(super) fn fail<T>(&mut self, code: Code, span: Span, msg: impl Into<String>) -> Step<T> {
        self.err(code, span, msg);
        Err(Bail)
    }

    pub(super) fn note(&mut self, code: Code, context: &str, name: &str, span: Span, msg: &str) {
        self.folds.add(code, context, name, span, || msg.to_owned());
    }

    /// Maps a database error to a diagnostic at `span`.
    pub(super) fn db<T>(&mut self, r: Result<T, DbError>, span: Span) -> Step<T> {
        r.map_err(|e| {
            let code = match &e {
                DbError::UnknownLayer(_) => DEF0109,
                DbError::BadShape(_) => DEF0005,
                _ => {
                    let mut d = Diagnostic::from(e);
                    d.locations = vec![span.loc(self.file)];
                    self.diags.push(d);
                    return Bail;
                }
            };
            self.err(code, span, e.to_string());
            Bail
        })
    }

    pub(super) fn scale(&mut self, v: i32, span: Span) -> Step<i32> {
        match v.checked_mul(self.factor) {
            Some(x) => Ok(x),
            None => self.fail(
                DEF0005,
                span,
                format!("coordinate {v} does not fit 32 bits in library units"),
            ),
        }
    }

    pub(super) fn pt(&mut self, p: Pt, span: Span) -> Step<Point> {
        Ok(Point {
            x: self.scale(p.x, span)?,
            y: self.scale(p.y, span)?,
        })
    }

    /// A rectangle from any two opposite corners (LEF/DEF 5.8 p552, Die Area).
    pub(super) fn rect(&mut self, a: Pt, b: Pt, span: Span) -> Step<Rect> {
        let lo = Pt {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
        };
        let hi = Pt {
            x: a.x.max(b.x),
            y: a.y.max(b.y),
        };
        Ok(Rect {
            lo: self.pt(lo, span)?,
            hi: self.pt(hi, span)?,
        })
    }

    pub(super) fn layer(&mut self, name: &str, span: Span) -> Step<LayerId> {
        match self.libs.layer(name) {
            Some(l) => Ok(l),
            None => self.fail(
                DEF0109,
                span,
                format!("layer `{name}` is not in the library set"),
            ),
        }
    }

    /// The mask data of the `TRACKS` statement `t` on `layer`; `DEF0156` for a mask of 0 or
    /// above the mask count of the layer.
    fn track_mask(&mut self, t: &Tracks, layer: LayerId) -> Step<Option<TrackMask>> {
        let Some(mask) = &t.mask else {
            return Ok(None);
        };
        let l = &self.libs.layers()[layer.index()];
        let first = u8::try_from(mask.value)
            .ok()
            .filter(|&m| u32::from(m) <= l.mask_count())
            .and_then(NonZeroU8::new);
        if let Some(first) = first {
            return Ok(Some(TrackMask {
                first,
                same: t.same_mask,
            }));
        }
        let msg = format!(
            "TRACKS mask {} on layer `{}`, which has {} mask(s)",
            mask.value,
            l.name,
            l.mask_count()
        );
        self.fail(DEF0156, mask.span, msg)
    }

    /// The placement of a component or pin in library units.
    pub(super) fn at(&mut self, p: Placement, ctx: &str, span: Span, note: bool) -> Step<At> {
        let (pt, o, status, cover) = match p {
            Placement::Unplaced => (Pt::default(), DefOrient::N, PlaceStatus::Unplaced, false),
            Placement::Placed(pt, o) => (pt, o, PlaceStatus::Placed, false),
            Placement::Fixed(pt, o) => (pt, o, PlaceStatus::Fixed, false),
            Placement::Cover(pt, o) => (pt, o, PlaceStatus::Fixed, true),
        };
        if cover && note {
            self.note(
                DEF0120,
                ctx,
                "COVER",
                span,
                "COVER is read as FIXED, the database has no cover status",
            );
        }
        Ok(At {
            point: self.pt(pt, span)?,
            orient: orient(o),
            status,
        })
    }

    /// True when the design has a floorplan.
    fn has_floorplan(txn: &Txn<'_>) -> bool {
        let d = txn.design();
        d.die.is_some()
            || (0..d.rows.len()).any(|i| *d.rows.alive.get(i))
            || (0..d.io_pins.len()).any(|i| *d.io_pins.alive.get(i))
    }

    /// Checks everything of a model that holds its nets and returns what the database calls
    /// need (annotate mode).
    fn check(&mut self, opts: &LoadOptions, netlist: Option<&Design>) -> Step<Plan<'a>> {
        let def = self.def;
        // Only the checks read the connections: they go with the end of the checks.
        let conns = std::mem::take(&mut self.conns);
        let mut c = self.check_head(netlist, None)?;
        for n in def.nets.iter().flatten() {
            let ni = c.plan.nets.touch_file(&n.name.value);
            let net = conns.get(n.conns.clone()).unwrap_or_default();
            self.check_net(&mut c, ni, n.name.span, net, &[], None);
        }
        self.check_tail(c, opts, netlist, &conns)
    }

    /// The checks of the file up to the nets: the floorplan, the components and the pins. In
    /// build mode, `build` is the transaction: the top module and the floorplan are made once
    /// they are checked, and each net when the checks meet it.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the sections of the file"
    )]
    fn check_head(
        &mut self,
        netlist: Option<&Design>,
        mut build: Option<&mut Txn<'_>>,
    ) -> Step<Checks<'a>> {
        let def = self.def;
        let mut plan = Plan::default();
        let mut bad = false;
        macro_rules! keep {
            ($e:expr) => {
                if $e.is_err() {
                    bad = true;
                }
            };
        }
        if let Some(die) = &def.die {
            keep!(self.rect(die.value.0, die.value.1, die.span));
        } else {
            self.err(DEF0106, def.design.span, "the file has no DIEAREA");
            bad = true;
        }
        if def.rows.is_empty() {
            self.err(DEF0107, def.design.span, "the file has no ROW");
            bad = true;
        }
        let annotating = netlist.is_some();
        let mut ann = match netlist.map(|nl| self.annotate_top(nl)) {
            Some(Ok(a)) => Some(a),
            Some(Err(Bail)) => {
                bad = true;
                None
            }
            None => None,
        };
        let mut names: HashMap<&str, Span> = HashMap::new();
        // Skipped rows per site, in file order of the first one.
        let mut skipped: Vec<(&str, usize)> = Vec::new();
        for r in &def.rows {
            keep!(self.check_dup(&mut names, &r.name.value, r.name.span, "ROW"));
            if self.skips(r) {
                match skipped.iter_mut().find(|(s, _)| *s == r.site.value) {
                    Some((_, n)) => *n += 1,
                    None => skipped.push((&r.site.value, 1)),
                }
                continue;
            }
            keep!(self.row(r));
        }
        if let Some(first) = def.rows.iter().find(|r| self.skips(r)) {
            let total: usize = skipped.iter().map(|(_, n)| n).sum();
            let per_site: Vec<String> = skipped.iter().map(|(s, n)| format!("`{s}` {n}")).collect();
            self.diags.push(
                Diagnostic::new(
                    DEF0146,
                    format!(
                        "{total} ROW statements name a site the library set does not have and are skipped: {}",
                        per_site.join(", ")
                    ),
                )
                .at(first.site.span.loc(self.file)),
            );
        }
        for t in &def.tracks {
            for l in &t.layers {
                match self.layer(&l.value, l.span) {
                    Ok(layer) => keep!(self.track_mask(t, layer)),
                    Err(_) => bad = true,
                }
            }
            if let Some(l) = t.layers.first() {
                let (start, step) = (self.scale(t.start, l.span), self.scale(t.step, l.span));
                if let (Ok(start), Ok(step)) = (start, step) {
                    keep!(self.extent(start, t.count, step, l.span));
                } else {
                    bad = true;
                }
            }
        }
        self.tracks_fit();
        if let Some(txn) = build.as_deref_mut() {
            // The read makes the whole netlist: its calls are counted, not logged one by one.
            txn.bulk();
            let top = txn.add_module(&def.design.value);
            let r = txn.set_top(Some(top));
            self.db(r, def.design.span)?;
            plan.top = Some(top);
            if !bad {
                self.floorplan(txn)?;
            }
        }
        // Components.
        // The cell of each master, by its number: the components of a master share it.
        let mut cells: Vec<Option<Option<LibCellId>>> = vec![None; def.components.masters().len()];
        let mut npins = 0usize;
        // The parts of each component are read one at a time: its name is made only for a
        // message.
        let comps = &def.components;
        for i in 0..comps.len() {
            let (Some(span), Some(place), Some(master_id)) =
                (comps.name_span(i), comps.place_of(i), comps.master_of(i))
            else {
                return Err(Bail);
            };
            if !comps.first_of_name(i) {
                let name = comps.name(i).unwrap_or_default();
                self.err(
                    DEF0114,
                    span,
                    format!("component `{name}` is declared twice"),
                );
                bad = true;
                // Keep `comps` in step with the components; the first of the name is used.
                plan.comps.push((NO_CELL, npins));
                continue;
            }
            keep!(self.at(place, "COMPONENTS", span, false));
            if matches!(place, Placement::Unplaced) {
                plan.unplaced.push(i);
            }
            let master = comps.masters().get(master_id as usize).map_or("", |m| &**m);
            let cell = match cells.get_mut(master_id as usize) {
                Some(Some(cell)) => *cell,
                Some(slot) => *slot.insert(self.libs.cell(master)),
                None => self.libs.cell(master),
            };
            if let Some(cell) = cell {
                plan.comps.push((cell, npins));
                npins += self.libs.master(cell).pins.len();
            } else if let Some(c) = comps.get(i) {
                self.err(
                    DEF0101,
                    c.master.span,
                    format!(
                        "component `{}`: master `{}` is not a library cell",
                        c.name.value, c.master.value
                    ),
                );
                bad = true;
                plan.comps.push((NO_CELL, npins));
            }
        }
        plan.pin_net = vec![NO_NET; npins];
        if let (Some(nl), Some(a)) = (netlist, ann.as_mut()) {
            keep!(self.annotate_components(nl, a));
        }
        // Pins and nets.
        for (i, p) in def.pins.iter().enumerate() {
            if plan.pin_ix.insert(key(&p.name.value), i).is_some() {
                self.err(
                    DEF0114,
                    p.name.span,
                    format!("pin `{}` is declared twice", p.name.value.name),
                );
                bad = true;
            }
            if p.dir.is_none() && !annotating {
                self.err(
                    DEF0110,
                    p.name.span,
                    format!("pin `{}` has no DIRECTION", p.name.value.name),
                );
                bad = true;
            }
            for port in &p.ports {
                for (l, a, b) in &port.shapes {
                    keep!(self.layer(&l.value, l.span));
                    keep!(self.rect(*a, *b, l.span));
                }
                keep!(self.at(port.place, "PINS", p.name.span, false));
            }
        }
        // The nets of the pins come first, in the order of the ports: a file that is written from
        // the design lists its pins so, and reads back to the same net IDs.
        plan.pin_nets = vec![0; def.pins.len()];
        for i in port_order(&def.pins) {
            let p = &def.pins[i];
            let ni = match (build.as_deref_mut(), plan.top) {
                (Some(txn), Some(top)) => {
                    let r = plan.nets.touch_built(&p.net.value, top, txn);
                    self.db(r, p.name.span)?
                }
                _ => plan.nets.touch_file(&p.net.value),
            };
            plan.pin_nets[i] = ni;
        }
        if let (Some(nl), Some(a)) = (netlist, ann.as_mut()) {
            keep!(self.annotate_pins(nl, a));
        }
        Ok(Checks {
            plan,
            bad,
            ann,
            declared: Vec::new(),
        })
    }

    /// Checks net `ni` of the plan, which `NETS` declares at `span` with the connections
    /// `conns`. `design` is that of build mode, for the names of the messages. `slots` are
    /// those of [`pin_slots`] for `conns`, or empty.
    pub(super) fn check_net(
        &mut self,
        c: &mut Checks<'a>,
        ni: usize,
        span: Span,
        conns: &[NetConn],
        slots: &[usize],
        design: Option<&Design>,
    ) {
        if c.declared.len() <= ni {
            c.declared.resize(ni + 1, false);
        }
        if std::mem::replace(&mut c.declared[ni], true) {
            let name = c.plan.nets.name(ni, design);
            self.err(DEF0114, span, format!("net `{name}` is declared twice"));
            c.bad = true;
            return;
        }
        for (j, conn) in conns.iter().enumerate() {
            let r = match (slots.get(j), conn) {
                (Some(&slot), NetConn::Comp { comp, pin }) if slot != NO_SLOT => {
                    self.put_pin(&mut c.plan, ni, slot, comp, pin, design)
                }
                _ => self.check_conn(&mut c.plan, ni, span, conn, design),
            };
            if r.is_err() {
                c.bad = true;
            }
        }
    }

    /// The checks of the file after the nets: the blockages, the regions, the groups and the
    /// placement. `conns` are the connections of annotate mode.
    fn check_tail(
        &mut self,
        c: Checks<'a>,
        opts: &LoadOptions,
        netlist: Option<&Design>,
        conns: &[NetConn],
    ) -> Step<Plan<'a>> {
        let def = self.def;
        let Checks {
            mut plan,
            mut bad,
            ann,
            declared: _,
        } = c;
        macro_rules! keep {
            ($e:expr) => {
                if $e.is_err() {
                    bad = true;
                }
            };
        }
        // Blockages and regions.
        for b in &def.blockages {
            if let Some(l) = &b.layer {
                keep!(self.layer(&l.value, l.span));
            }
            for (a, c) in &b.rects {
                keep!(self.rect(*a, *c, b.span));
            }
        }
        let mut region_names: HashMap<&str, Span> = HashMap::new();
        for r in &def.regions {
            keep!(self.check_dup(&mut region_names, &r.name.value, r.name.span, "region"));
            for (a, c) in &r.rects {
                keep!(self.rect(*a, *c, r.name.span));
            }
        }
        keep!(self.check_groups(&mut plan, &region_names));
        if let (Some(nl), Some(a)) = (netlist, ann.as_ref()) {
            keep!(self.annotate_nets(nl, a, conns));
        }
        // The number of unplaced instances and the first of them.
        let (unplaced, first): (usize, Option<(std::borrow::Cow<'_, str>, Span)>) = match &ann {
            Some(a) => (
                a.unplaced.len(),
                a.unplaced
                    .first()
                    .map(|(n, s)| (std::borrow::Cow::Borrowed(n.as_str()), *s)),
            ),
            None => (
                plan.unplaced.len(),
                plan.unplaced
                    .first()
                    .and_then(|&i| def.components.get(i))
                    .map(|c| (c.name.value, c.name.span)),
            ),
        };
        if opts.require_placed
            && let Some((name, span)) = first
        {
            self.err(
                DEF0111,
                span,
                format!(
                    "{} not placed, the first is `{name}`",
                    if unplaced == 1 {
                        "1 instance is".to_owned()
                    } else {
                        format!("{unplaced} instances are")
                    }
                ),
            );
            bad = true;
        }
        plan.ann = ann;
        if bad { Err(Bail) } else { Ok(plan) }
    }

    fn check_dup<'d>(
        &mut self,
        seen: &mut HashMap<&'d str, Span>,
        name: &'d str,
        span: Span,
        what: &str,
    ) -> Step<()> {
        if seen.insert(name, span).is_some() {
            return self.fail(DEF0114, span, format!("{what} `{name}` is declared twice"));
        }
        Ok(())
    }

    /// True when `r` names a site the library set does not have and the options skip it.
    fn skips(&self, r: &crate::def::model::Row) -> bool {
        self.skip_unknown_site_rows && self.libs.site(&r.site.value).is_none()
    }

    fn row(&mut self, r: &crate::def::model::Row) -> Step<()> {
        let span = r.name.span;
        let Some(site) = self.libs.site(&r.site.value) else {
            return self.fail(
                DEF0108,
                r.site.span,
                format!("site `{}` is not in the library set", r.site.value),
            );
        };
        self.row_geometry(r, site.index(), span).map(|_| ())
    }

    /// The count and step of a row in library units.
    fn row_geometry(
        &mut self,
        row: &crate::def::model::Row,
        site_ix: usize,
        span: Span,
    ) -> Step<(u32, Point)> {
        let (a, b) = (row.do_x, row.do_y);
        if a > 1 && b > 1 {
            return self.fail(
                DEF0005,
                span,
                format!("ROW DO {a} BY {b}: one of the values must be 1 (LEF/DEF 5.8 p605)"),
            );
        }
        let vertical = a == 1 && b > 1;
        let n = a.max(b);
        let origin = self.pt(row.origin, span)?;
        let size = self.libs.sites()[site_ix].size;
        // A row of one site is horizontal, whatever STEP says (LEF/DEF 5.8 p605), and the
        // database stores no step for it: the site gives the width.
        let step = match row.step {
            _ if n == 1 => Point::default(),
            Some(given) => self.pt(given, span)?,
            None if vertical => Point { x: 0, y: size.y },
            None => Point { x: size.x, y: 0 },
        };
        if n > 1 {
            let (along, across) = if vertical {
                (step.y, step.x)
            } else {
                (step.x, step.y)
            };
            if along == 0 || across != 0 {
                return self.fail(
                    DEF0002,
                    span,
                    format!(
                        "the database stores a {} row as a count and a step along the row, so a row of {n} sites needs a STEP along the row and none across it",
                        if vertical { "vertical" } else { "horizontal" }
                    ),
                );
            }
        }
        self.extent(origin.x, n, step.x, span)?;
        self.extent(origin.y, n, step.y, span)?;
        Ok((n, step))
    }

    /// Checks that `start + count * step` fits 32 bits.
    fn extent(&mut self, start: i32, count: u32, step: i32, span: Span) -> Step<()> {
        let end = i128::from(start) + i128::from(count) * i128::from(step);
        if i32::try_from(end).is_err() {
            return self.fail(
                DEF0005,
                span,
                format!("{count} steps of {step} from {start} do not fit 32 bits"),
            );
        }
        Ok(())
    }

    /// Puts the pin `pin` of `comp`, slot `slot` of [`Plan::pin_net`], on net `net`, unless
    /// it is on another net already.
    fn put_pin(
        &mut self,
        plan: &mut Plan<'_>,
        net: usize,
        slot: usize,
        comp: &Spanned<CompName>,
        pin: &Spanned<Name>,
        design: Option<&Design>,
    ) -> Step<()> {
        let id = u32::try_from(net).unwrap_or(NO_NET);
        match plan.pin_net[slot] {
            prev if prev != NO_NET && prev != id => {
                let msg = format!(
                    "pin `{}` of `{}` is on two nets, `{}` and `{}`",
                    pin.value,
                    self.def.comp_name(&comp.value),
                    plan.nets.name(prev as usize, design),
                    plan.nets.name(net, design)
                );
                self.fail(DEF0126, pin.span, msg)
            }
            _ => {
                plan.pin_net[slot] = id;
                Ok(())
            }
        }
    }

    fn check_conn(
        &mut self,
        plan: &mut Plan<'_>,
        net: usize,
        net_span: Span,
        conn: &NetConn,
        design: Option<&Design>,
    ) -> Step<()> {
        match conn {
            NetConn::Comp { comp, pin } => {
                let Some(ci) = comp_of(self.def, &comp.value) else {
                    let name = self.def.comp_name(&comp.value);
                    return self.fail(
                        DEF0125,
                        comp.span,
                        format!("net connection names component `{name}`, which COMPONENTS does not declare"),
                    );
                };
                let (cell, base) = plan.comps[ci];
                // The master is not a library cell: that is reported already.
                if cell == NO_CELL {
                    return Err(Bail);
                }
                let master = self.libs.master(cell);
                let Ok(k) = master
                    .pins
                    .binary_search_by(|p| p.name.as_str().cmp(&*pin.value))
                else {
                    let msg = format!(
                        "component `{}`: master `{}` has no pin `{}`",
                        self.def.comp_name(&comp.value),
                        master.name,
                        pin.value
                    );
                    return self.fail(DEF0105, pin.span, msg);
                };
                self.put_pin(plan, net, base + k, comp, pin, design)
            }
            NetConn::Pin(p) => {
                let Some(&pi) = plan.pin_ix.get(&key(&p.value)) else {
                    return self.fail(
                        DEF0125,
                        p.span,
                        format!(
                            "net connection names pin `{}`, which PINS does not declare",
                            p.value.name
                        ),
                    );
                };
                if plan.pin_nets.get(pi) != Some(&net) {
                    return self.fail(
                        DEF0126,
                        net_span,
                        format!(
                            "pin `{}` is on net `{}` in PINS but listed under net `{}`",
                            p.value.name,
                            self.def.pins[pi].net.value.name,
                            plan.nets.name(net, design)
                        ),
                    );
                }
                Ok(())
            }
        }
    }

    /// The components whose names match `pat`. Every step of the matching comes out of the
    /// shared budget; when it runs out the load fails with `DEF0133`.
    fn wildcard_hits(
        &mut self,
        pat: &Pattern,
        names: &[Vec<char>],
        span: Span,
    ) -> Step<Vec<usize>> {
        let mut hits = Vec::new();
        for (i, name) in names.iter().enumerate() {
            match pat.matches_chars(name, &mut self.group_steps) {
                Some(true) => hits.push(i),
                Some(false) => {}
                None => {
                    return self.fail(
                        DEF0133,
                        span,
                        format!(
                            "the group patterns took more than {MAX_GROUP_WORK} matching steps"
                        ),
                    );
                }
            }
        }
        Ok(hits)
    }

    fn check_groups(&mut self, plan: &mut Plan<'_>, regions: &HashMap<&str, Span>) -> Step<()> {
        let def = self.def;
        // The component names as characters, built when the first wildcard needs them.
        let mut names: Option<Vec<Vec<char>>> = None;
        plan.group_of = vec![None; def.components.len()];
        let mut bad = false;
        let mut group_names: HashMap<&str, Span> = HashMap::new();
        for (gi, g) in def.groups.iter().enumerate() {
            if self
                .check_dup(&mut group_names, &g.name.value, g.name.span, "group")
                .is_err()
            {
                bad = true;
            }
            if let Some(r) = g
                .region
                .as_ref()
                .filter(|r| !regions.contains_key(r.value.as_str()))
            {
                self.err(
                    DEF0125,
                    r.span,
                    format!(
                        "group `{}` names region `{}`, which REGIONS does not declare",
                        g.name.value, r.value
                    ),
                );
                bad = true;
            }
            for m in &g.members {
                let pat = Pattern::parse_with(&m.value, '%');
                let lit = pat.literal();
                let literal = lit.is_some();
                let hits: Vec<usize> = if let Some(lit) = lit {
                    def.components.find(lit.as_str()).into_iter().collect()
                } else {
                    let names = names.get_or_insert_with(|| {
                        def.components
                            .iter()
                            .map(|c| c.name.value.chars().collect())
                            .collect()
                    });
                    self.wildcard_hits(&pat, names, m.span)?
                };
                if hits.is_empty() && literal {
                    self.err(
                        DEF0125,
                        m.span,
                        format!(
                            "group `{}` names component `{}`, which COMPONENTS does not declare",
                            g.name.value, m.value
                        ),
                    );
                    bad = true;
                } else if hits.is_empty() {
                    self.diags.push(
                        Diagnostic::new(
                            DEF0119,
                            format!(
                                "group `{}`: `{}` matches no component",
                                g.name.value, m.value
                            ),
                        )
                        .at(m.span.loc(self.file)),
                    );
                }
                for i in hits {
                    match plan.group_of[i] {
                        Some(other) if other != gi => {
                            let msg = format!(
                                "component `{}` is in groups `{}` and `{}`",
                                def.components.name(i).unwrap_or_default(),
                                def.groups[other].name.value,
                                g.name.value
                            );
                            self.err(DEF0126, m.span, msg);
                            bad = true;
                        }
                        _ => plan.group_of[i] = Some(gi),
                    }
                }
            }
        }
        if bad { Err(Bail) } else { Ok(()) }
    }
}

/// Where a load takes the nets of `NETS` from, a batch at a time: the read that went past
/// them ([`sc_def::Streamed`]), or a model that holds them.
pub trait NetSource {
    /// The next batch of nets for `def`; `None` once all are given.
    fn next_batch(&mut self, def: &Def) -> Option<NetBatch>;
    /// The names of the wiring by number, those of the batches given so far included.
    fn wire_names(&self) -> &[Name];
}

impl NetSource for sc_def::Streamed<'_> {
    fn next_batch(&mut self, def: &Def) -> Option<NetBatch> {
        self.next(def)
    }

    fn wire_names(&self) -> &[Name] {
        sc_def::Streamed::wire_names(self)
    }
}

/// The nets a model held, moved out of it as one batch.
struct Resident {
    batch: Option<NetBatch>,
    names: Vec<Name>,
}

impl Resident {
    fn take(def: &mut Def) -> Self {
        let batch = def.nets.as_mut().map(|nets| NetBatch {
            nets: std::mem::take(nets),
            conns: std::mem::take(&mut def.conns),
        });
        Resident {
            batch,
            names: def.wire_names.clone(),
        }
    }
}

impl NetSource for Resident {
    fn next_batch(&mut self, _: &Def) -> Option<NetBatch> {
        self.batch.take()
    }

    fn wire_names(&self) -> &[Name] {
        &self.names
    }
}

/// Loads `def` into the design behind `txn`.
///
/// With no top module the load builds the netlist and the physical data (build mode). With a
/// flat top module it checks the file against the netlist and adds the placement and the
/// floorplan (annotate mode); the netlist changes only by the physical-only components. In
/// annotate mode a wrong `DESIGN` name or a netlist that is not flat stops the checks that
/// need the netlist (components, pins, nets); the checks of the file itself still run.
///
/// The nets, their connections and the wiring are moved out of `def` and freed during the
/// read; in annotate mode the nets stay. The rest of `def` stays as it was.
///
/// # Errors
///
/// The diagnostics of every check that failed, in file order within each check. A failed
/// check, a database error (a bug in the checks, mapped to a diagnostic with the span of the
/// item) or a failed check of the wiring may leave a half-built transaction, so the caller
/// must drop the transaction on any error.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the options are part of the loader interface"
)]
pub fn load(
    def: &mut Def,
    opts: LoadOptions,
    txn: &mut Txn<'_>,
) -> Result<(DefSummary, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut nets = Resident::take(def);
    load_with(def, &mut nets, &opts, txn, MAX_GROUP_WORK)
}

/// [`load`] of a model whose nets `nets` gives a batch at a time, such as a read that went past
/// them ([`sc_def::read_streamed`]): in build mode the nets of a batch are checked and made, and
/// go before the next batch comes.
///
/// # Errors
///
/// As [`load`].
#[allow(
    clippy::needless_pass_by_value,
    reason = "the options are part of the loader interface"
)]
pub fn load_streamed(
    def: &mut Def,
    nets: &mut dyn NetSource,
    opts: LoadOptions,
    txn: &mut Txn<'_>,
) -> Result<(DefSummary, Vec<Diagnostic>), Vec<Diagnostic>> {
    load_with(def, nets, &opts, txn, MAX_GROUP_WORK)
}

/// Annotate mode: moves the nets of `nets` into `def`, as a model that holds them.
fn gather(def: &mut Def, nets: &mut dyn NetSource) {
    let mut all = Vec::new();
    while let Some(b) = nets.next_batch(def) {
        let offset = def.conns.len();
        def.conns.extend(b.conns);
        all.extend(b.nets.into_iter().map(|mut n| {
            n.conns = n.conns.start + offset..n.conns.end + offset;
            n
        }));
    }
    if let Some(held) = def.nets.as_mut() {
        held.extend(all);
    }
    def.wire_names = nets.wire_names().to_vec();
}

/// What build mode notes of the nets after the checks: the spans of the `POWER` and `GROUND`
/// nets and of the names with the divider of the file.
#[derive(Default)]
pub(super) struct NetNotes {
    pub(super) supply: Vec<Span>,
    pub(super) divider: Vec<Span>,
}

/// The library set of the design behind `txn` and the factor from the units of `def` to its
/// units, or the diagnostic of why the file cannot be read into it.
fn units(def: &Def, txn: &Txn<'_>) -> Result<(Arc<LibSet>, i32), Vec<Diagnostic>> {
    let span = def.design.span;
    let fail =
        |code: Code, msg: &str| Err(vec![Diagnostic::new(code, msg).at(span.loc(&def.file))]);
    let Some(libs) = txn.design().libs.clone() else {
        return fail(DEF0113, "the design has no library set");
    };
    if Loader::has_floorplan(txn) {
        return fail(
            DEF0121,
            "the design already has a die area, a row or an I/O pin",
        );
    }
    let Some(dbu) = &def.dbu else {
        return fail(DEF0010, "the file has no UNITS DISTANCE MICRONS");
    };
    let lib_dbu = libs.dbu_per_micron();
    let factor = match (dbu.value, i32::try_from(lib_dbu)) {
        (0, _) | (_, Err(_)) => None,
        (d, Ok(l)) => i32::try_from(d).ok().filter(|d| l % d == 0).map(|d| l / d),
    };
    let Some(factor) = factor else {
        return Err(vec![
            Diagnostic::new(
                DEF0006,
                format!(
                    "DEF units of {} per micron do not divide the library units of {lib_dbu}",
                    dbu.value
                ),
            )
            .at(dbu.span.loc(&def.file)),
        ]);
    };
    Ok((libs, factor))
}

/// [`load`] with a budget of `group_steps` glob steps for the group patterns.
fn load_with(
    def: &mut Def,
    nets: &mut dyn NetSource,
    opts: &LoadOptions,
    txn: &mut Txn<'_>,
    group_steps: u64,
) -> Result<(DefSummary, Vec<Diagnostic>), Vec<Diagnostic>> {
    let annotating = txn.design().top.is_some();
    if annotating {
        gather(def, nets);
    }
    let mut wiring = Wiring::take(def);
    let conns = std::mem::take(&mut def.conns);
    let def: &Def = def;
    let (libs, factor) = units(def, txn)?;
    let mut l = Loader {
        def,
        libs,
        factor,
        file: &def.file,
        diags: Vec::new(),
        folds: Folds::default(),
        group_steps,
        net_alias: HashMap::new(),
        file_nets_win: opts.file_nets_win,
        skip_unknown_site_rows: opts.skip_unknown_site_rows,
        moves: Vec::new(),
        disconnects: Vec::new(),
        net_uses: Vec::new(),
        port_uses: Vec::new(),
        conns,
        spill: opts.scratch.clone().map(|dir| (dir, 0)),
        wire_names: def.wire_names.clone().into(),
    };
    let mut notes = NetNotes::default();
    let checked = if annotating {
        l.check(opts, Some(txn.design()))
    } else {
        l.check_built(opts, nets, &mut wiring, &mut notes, txn)
    };
    let Ok(plan) = checked else {
        return Err(l.diags);
    };
    if !annotating {
        l.wire_names = nets.wire_names().into();
    }
    let netlist = annotating.then(|| txn.design());
    let future = Loader::future_nets(netlist);
    let has_net = |k: &NetKey| future.contains(k);
    let Ok(defs) = l.route_defs(&wiring, &has_net, annotating) else {
        return Err(l.diags);
    };
    if !annotating {
        l.divider_notes(&notes.divider);
    }
    let built = if annotating {
        l.annotate(&plan, txn)
    } else {
        l.build(&plan, &notes.supply, txn)
    };
    if built.is_ok() {
        l.spill(txn);
    }
    let built = built.and_then(|summary| {
        l.add_routes(&wiring, plan, &has_net, annotating, defs, txn)
            .map(|()| summary)
    });
    let built = built.and_then(|summary| l.store_uses(txn).map(|()| summary));
    match built {
        Ok(summary) => {
            let mut diags = l.diags;
            diags.extend(l.folds.finish(&def.file));
            Ok((summary, diags))
        }
        Err(Bail) => Err(l.diags),
    }
}

impl<'a> Loader<'a> {
    /// Build mode: the checks of the file with the nets of `nets`, which are made in the
    /// design as the checks meet them, a batch at a time. The wiring of the nets goes to
    /// `wiring`, and what later notes need to `notes`.
    fn check_built(
        &mut self,
        opts: &LoadOptions,
        nets: &mut dyn NetSource,
        wiring: &mut Wiring,
        notes: &mut NetNotes,
        txn: &mut Txn<'_>,
    ) -> Step<Plan<'a>> {
        let def = self.def;
        let mut c = self.check_head(None, Some(txn))?;
        let Some(top) = c.plan.top else {
            return Err(Bail);
        };
        while let Some(batch) = nets.next_batch(def) {
            self.take_batch(&mut c, batch, top, wiring, notes, txn)?;
            self.spill(txn);
        }
        let mut plan = self.check_tail(c, opts, None, &[])?;
        // A net that only SPECIALNETS declares and that has wiring is a net of the design.
        for sn in &def.special_wiring {
            let r = plan.nets.touch_built(&sn.name.value, top, txn);
            self.db(r, sn.name.span)?;
        }
        Ok(plan)
    }

    /// Build mode: checks the nets of `batch` and makes them in the top module `top`.
    fn take_batch(
        &mut self,
        c: &mut Checks<'a>,
        batch: NetBatch,
        top: ModuleId,
        wiring: &mut Wiring,
        notes: &mut NetNotes,
        txn: &mut Txn<'_>,
    ) -> Step<()> {
        let d = self.def.divider;
        let sep = hier_name::is_sep(d);
        let NetBatch { nets, conns } = batch;
        let names: Vec<&NameBit> = nets.iter().map(|n| &n.name.value).collect();
        let mut numbers = Vec::new();
        let made = c.plan.nets.touch_all_built(&names, top, txn, &mut numbers);
        drop(names);
        let slots = pin_slots(self.def, &self.libs, &c.plan.comps, &conns);
        // The nets before one the design refuses are checked first, as one at a time.
        let refused = made.err();
        let upto = refused.as_ref().map_or(nets.len(), |r| r.0);
        let mut nets = nets.into_iter();
        for (n, ni) in nets.by_ref().take(upto).zip(numbers) {
            let of = conns.get(n.conns.clone()).unwrap_or_default();
            let at = slots.get(n.conns.clone()).unwrap_or_default();
            self.check_net(c, ni, n.name.span, of, at, Some(txn.design()));
            if let Some(u) = use_class(n.use_.as_ref()) {
                self.net_uses.push((c.plan.nets.ids[ni], u));
            }
            if matches!(n.use_, Some(NetUse::Power | NetUse::Ground)) {
                notes.supply.push(n.name.span);
            }
            if !sep && n.name.value.name.contains(d) {
                notes.divider.push(n.name.span);
            }
            if !n.wiring.is_empty() {
                wiring.regular.push(Routed {
                    name: n.name,
                    ndr: n.ndr,
                    wires: n.wiring,
                    net: Some(ni),
                });
            }
        }
        if let (Some((_, e)), Some(n)) = (refused, nets.next()) {
            self.db::<()>(Err(e), n.name.span)?;
        }
        Ok(())
    }
}

impl Loader<'_> {
    /// The database calls of build mode.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the sections of the file"
    )]
    fn build(&mut self, plan: &Plan<'_>, supply: &[Span], txn: &mut Txn<'_>) -> Step<DefSummary> {
        let def = self.def;
        let libs = self.libs.clone();
        let Some(top) = plan.top else {
            return Err(Bail);
        };
        // The nets are made: the checks made each as they met it.
        let nets = &plan.nets.ids;
        let mut ports: Vec<(PortId, NetKey)> = Vec::new();
        for i in port_order(&def.pins) {
            let p = &def.pins[i];
            let dir = match p.dir {
                Some(DefDir::Input) => PortDir::Input,
                Some(DefDir::Output) => PortDir::Output,
                Some(DefDir::Inout) => PortDir::Inout,
                Some(DefDir::Feedthru) => {
                    self.note(
                        DEF0127,
                        "PINS",
                        "FEEDTHRU",
                        p.name.span,
                        "DIRECTION FEEDTHRU is stored as INOUT",
                    );
                    PortDir::Inout
                }
                None => return self.fail(DEF0110, p.name.span, "a pin has no DIRECTION"),
            };
            let r = txn.add_port(top, &p.name.value.name, p.name.value.bit, dir);
            let port = self.db(r, p.name.span)?;
            let net = nets[plan.pin_nets[i]];
            let r = txn.connect_port(port, Some(net));
            self.db(r, p.name.span)?;
            ports.push((port, key(&p.name.value)));
        }
        // Instances.
        let mut insts: Vec<InstId> = Vec::with_capacity(def.components.len());
        // The names of the pins of each cell, numbered at its first instance; and the nets of
        // the pins of one instance.
        let mut cell_ports: Vec<Option<Vec<NameId>>> = vec![None; libs.cell_count() as usize];
        let mut pin_nets: Vec<Option<NetId>> = Vec::new();
        let mut comps = def.components.iter().zip(&plan.comps);
        let mut made: Vec<InstId> = Vec::new();
        loop {
            // A batch ends at the first instance of a cell: the names of the pins of the cell
            // follow the name of that instance in the names of the design.
            let mut batch = Vec::new();
            while batch.len() < INST_BATCH {
                let Some(item) = comps.next() else { break };
                let first = cell_ports
                    .get(item.1.0.index())
                    .is_some_and(Option::is_none);
                batch.push(item);
                if first {
                    break;
                }
            }
            if batch.is_empty() {
                break;
            }
            let adds: Vec<(&str, MasterRef)> = batch
                .iter()
                .map(|(c, cb)| (&*c.name.value, MasterRef::LibCell(cb.0)))
                .collect();
            made.clear();
            let refused = txn
                .add_insts(craft_db::ROOT_SCOPE, top, &adds, &mut made)
                .err();
            drop(adds);
            for ((c, cb), &inst) in batch.iter().zip(&made) {
                let (cell, base) = **cb;
                // The checks found each master a cell of the library set.
                let Some(slot) = cell_ports.get_mut(cell.index()) else {
                    return Err(Bail);
                };
                let ports = slot.get_or_insert_with(|| {
                    let pins = &libs.master(cell).pins;
                    pins.iter().map(|mp| txn.name_id(&mp.name)).collect()
                });
                pin_nets.clear();
                pin_nets.extend(
                    plan.pin_net[base..base + ports.len()]
                        .iter()
                        .map(|&n| (n != NO_NET).then(|| nets[n as usize])),
                );
                let r = txn.add_pins(inst, ports, &pin_nets);
                self.db(r, c.name.span)?;
                let at = self.at(c.place, "COMPONENTS", c.name.span, true)?;
                if at.status != PlaceStatus::Unplaced {
                    let r = txn.place(inst, at.point, at.orient, at.status);
                    self.db(r, c.name.span)?;
                }
                insts.push(inst);
                self.spill(txn);
            }
            // An instance the design refuses ends the load after the instances before it, as
            // one at a time would.
            if let Some((k, e)) = refused {
                let span = batch.get(k).map_or(def.design.span, |b| b.0.name.span);
                return self.db(Err(e), span);
            }
        }
        for &span in supply {
            self.note(
                DEF0124,
                "NETS",
                "USE",
                span,
                "a POWER or GROUND net is loaded as a plain net, not a logic constant",
            );
        }
        self.io_pins(txn, &ports, &plan.pin_ix)?;
        self.blockages(txn)?;
        let regions = self.regions(txn)?;
        self.groups(txn, plan, &insts, &regions)?;
        let summary = DefSummary {
            mode: Mode::Build,
            components: count(def.components.len()),
            nets: count(nets.len()),
            unplaced: count(plan.unplaced.len()),
        };
        Ok(summary)
    }

    /// Stores the `USE` of the nets and pins in the design (the extension `def_use`), or
    /// removes the record of an earlier read when the file has none.
    fn store_uses(&mut self, txn: &mut Txn<'_>) -> Step<()> {
        let nets = std::mem::take(&mut self.net_uses);
        let ports = std::mem::take(&mut self.port_uses);
        if let Some(rec) = DefUse::new(nets, ports) {
            let r = txn.set_extension(Arc::new(rec));
            self.db(r, self.def.design.span)
        } else {
            txn.remove_extension(&DEF_USE);
            Ok(())
        }
    }

    /// The die area, the rows and the tracks.
    pub(super) fn floorplan(&mut self, txn: &mut Txn<'_>) -> Step<()> {
        let def = self.def;
        if let Some(die) = &def.die {
            let rect = self.rect(die.value.0, die.value.1, die.span)?;
            let r = txn.set_die(Some(rect));
            self.db(r, die.span)?;
        }
        for row in &def.rows {
            if self.skips(row) {
                continue;
            }
            let span = row.name.span;
            let Some(site) = self.libs.site(&row.site.value) else {
                return self.fail(DEF0108, row.site.span, "unknown site");
            };
            let (n, step) = self.row_geometry(row, site.index(), span)?;
            let origin = self.pt(row.origin, span)?;
            txn.add_row(
                &row.name.value,
                &row.site.value,
                origin,
                orient(row.orient),
                n,
                step,
            );
        }
        for t in &def.tracks {
            let dir = match t.dir {
                DefTrackDir::X => TrackDir::X,
                DefTrackDir::Y => TrackDir::Y,
            };
            for l in &t.layers {
                let layer = self.layer(&l.value, l.span)?;
                let start = self.scale(t.start, l.span)?;
                let step = self.scale(t.step, l.span)?;
                let pattern = TrackPattern {
                    start,
                    count: t.count,
                    step,
                    mask: self.track_mask(t, layer)?,
                };
                let r = txn.add_track_pattern(layer, dir, &pattern);
                self.db(r, l.span)?;
            }
        }
        Ok(())
    }

    /// The I/O pins of every top port, in port order. A `PINS` entry gives one I/O pin per
    /// shape of each of its ports, in file order, each at the location of its port, and one
    /// I/O pin without a shape for a port without shapes. A top port without a `PINS` entry
    /// (with a note), or an entry without ports, gets one unplaced I/O pin.
    pub(super) fn io_pins(
        &mut self,
        txn: &mut Txn<'_>,
        ports: &[(PortId, NetKey)],
        pin_ix: &HashMap<NetKey, usize>,
    ) -> Step<()> {
        let def = self.def;
        for (port, name) in ports {
            if let Some(u) = pin_ix
                .get(name)
                .and_then(|&pi| use_class(def.pins[pi].use_.as_ref()))
            {
                self.port_uses.push((*port, u));
            }
            let Some(&pi) = pin_ix.get(name) else {
                let r = txn.add_io_pin(*port);
                self.db(r, def.design.span)?;
                self.note(
                    DEF0112,
                    "PINS",
                    "port",
                    def.design.span,
                    "a top port has no PINS entry, so its I/O pin stays unplaced",
                );
                continue;
            };
            let p = &def.pins[pi];
            if p.ports.is_empty() {
                let r = txn.add_io_pin(*port);
                self.db(r, p.name.span)?;
            }
            for pp in &p.ports {
                let at = self.at(pp.place, "PINS", p.name.span, true)?;
                let shapes: Vec<Option<&_>> = if pp.shapes.is_empty() {
                    vec![None]
                } else {
                    pp.shapes.iter().map(Some).collect()
                };
                for shape in shapes {
                    let r = txn.add_io_pin(*port);
                    let pin = self.db(r, p.name.span)?;
                    if let Some((l, a, b)) = shape {
                        let layer = self.layer(&l.value, l.span)?;
                        let rect = self.rect(*a, *b, l.span)?;
                        let r = txn.set_io_pin_shape(pin, Some(layer), rect);
                        self.db(r, l.span)?;
                    }
                    if at.status != PlaceStatus::Unplaced {
                        let r = txn.place_io_pin(pin, at.point, at.orient, at.status);
                        self.db(r, p.name.span)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Notes every name that has a divider other than `/`: a build stores it as written.
    /// Notes the names of the components, the pins and the nets (at `nets`) that have the
    /// divider of the file when it is not `/`.
    fn divider_notes(&mut self, nets: &[Span]) {
        let def = self.def;
        let d = def.divider;
        if hier_name::is_sep(d) {
            return;
        }
        let msg = format!(
            "a name has the divider `{d}` of the file and is stored as written, the writer declares `/`"
        );
        let mut seen: Vec<Span> = Vec::new();
        seen.extend(
            def.components
                .iter()
                .filter(|c| c.name.value.contains(d))
                .map(|c| c.name.span),
        );
        seen.extend(
            def.pins
                .iter()
                .filter(|p| p.name.value.name.contains(d))
                .map(|p| p.name.span),
        );
        seen.extend(nets);
        for span in seen {
            self.note(DEF0132, "top", "DIVIDERCHAR", span, &msg);
        }
    }

    pub(super) fn blockages(&mut self, txn: &mut Txn<'_>) -> Step<()> {
        let def = self.def;
        for b in &def.blockages {
            let span = b.span;
            let layer = match &b.layer {
                Some(l) => Some(self.layer(&l.value, l.span)?),
                None => None,
            };
            let (kind, density) = match b.kind {
                DefBlockageKind::Layer => (BlockageKind::Routing, 0.0),
                DefBlockageKind::Placement => (BlockageKind::Placement, 0.0),
                DefBlockageKind::Soft => {
                    if b.max_density < 100.0 {
                        self.note(
                            DEF0127,
                            "BLOCKAGES",
                            "SOFT",
                            span,
                            "the maxDensity of SOFT, a density for a later phase, is dropped (LEF/DEF 6.0 p549)",
                        );
                    }
                    (BlockageKind::PlacementSoft, 0.0)
                }
                DefBlockageKind::Partial => (BlockageKind::PlacementPartial, b.max_density),
            };
            for (a, c) in &b.rects {
                let rect = self.rect(*a, *c, span)?;
                let r = txn.add_blockage(kind, rect, density, layer);
                self.db(r, span)?;
            }
        }
        Ok(())
    }

    pub(super) fn regions(&mut self, txn: &mut Txn<'_>) -> Step<HashMap<String, RegionId>> {
        let def: &Def = self.def;
        let mut ids = HashMap::new();
        for reg in &def.regions {
            let kind = match reg.kind {
                DefRegionKind::Fence => RegionKind::Fence,
                DefRegionKind::Guide => RegionKind::Guide,
                DefRegionKind::Untyped => RegionKind::Inclusive,
            };
            let id = txn.add_region(&reg.name.value, kind);
            for (a, c) in &reg.rects {
                let rect = self.rect(*a, *c, reg.name.span)?;
                let r = txn.add_region_rect(id, rect);
                self.db(r, reg.name.span)?;
            }
            ids.insert(reg.name.value.clone(), id);
        }
        Ok(ids)
    }

    pub(super) fn groups(
        &mut self,
        txn: &mut Txn<'_>,
        plan: &Plan<'_>,
        insts: &[InstId],
        regions: &HashMap<String, RegionId>,
    ) -> Step<()> {
        let def = self.def;
        let mut ids = Vec::with_capacity(def.groups.len());
        for g in &def.groups {
            let region = g
                .region
                .as_ref()
                .and_then(|r| regions.get(r.value.as_str()));
            let r = txn.add_group(&g.name.value, region.copied());
            ids.push(self.db(r, g.name.span)?);
        }
        for (ci, g) in plan.group_of.iter().enumerate() {
            if let Some(gi) = g {
                let r = txn.set_inst_group(insts[ci], Some(ids[*gi]));
                self.db(r, def.groups[*gi].name.span)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(in crate::def) mod tests {
    use std::sync::Arc;

    use craft_api::diag::Severity;
    use craft_core::id::{FootprintId, SiteId};
    use craft_db::library::{
        DelayKind, Direction, Footprint, Layer, LayerKind, Library, Master, MasterClass, MasterPin,
        PinDirection, PinUse, Site, SiteClass, Symmetry,
    };
    use craft_db::{Db, LoadedLib};

    use std::fmt::Write as _;

    use super::*;
    use crate::def::read;

    pub(in crate::def) const HEAD: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\n";

    fn pin(name: &str, direction: PinDirection) -> MasterPin {
        MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: name.to_owned(),
            direction,
            use_: PinUse::Signal,
            cap_ff: 0.0,
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: None,
            max_fanout: None,
            fanout_load: None,
            function: None,
            three_state: None,
            thresholds: craft_db::library::PinThresholds::default(),
            shapes: vec![],
            pad: None,
            antenna: craft_db::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: craft_db::library::RelatedPins::default(),
            power_down: None,
            low_power: craft_db::library::PinLowPower::default(),
            pulse: craft_db::library::PinPulse::default(),
        }
    }

    fn master(name: &str) -> Master {
        Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: name.to_owned(),
            class: MasterClass::Core,
            size: Point { x: 460, y: 2720 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: false,
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: Vec::new(),
            pins: vec![
                pin("A", PinDirection::Input),
                pin("Y", PinDirection::Output),
            ],
            obstructions: vec![],
            seq: None,
            arcs: vec![],
            family: None,
            footprint: FootprintId::new(0),
            io: None,
            frame: craft_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: craft_db::library::MasterLowPower::default(),
        }
    }

    /// A signal cell that also has a supply pin.
    fn with_supply(mut m: Master, footprint: u32) -> Master {
        let mut p = pin("VDD", PinDirection::Inout);
        p.use_ = PinUse::Power;
        m.pins.push(p);
        m.pins.sort_by(|a, b| a.name.cmp(&b.name));
        m.footprint = FootprintId::new(footprint);
        m
    }

    /// A cell without signal pins: only a supply pin when `supply` is set.
    fn physical(name: &str, class: MasterClass, footprint: u32, supply: bool) -> Master {
        let mut m = master(name);
        m.class = class;
        m.footprint = FootprintId::new(footprint);
        m.pins = if supply {
            let mut p = pin("VDD", PinDirection::Inout);
            p.use_ = PinUse::Power;
            vec![p]
        } else {
            vec![]
        };
        m
    }

    /// A library set with site `core` (460 by 2720), layers `M1`, `M2` and the cut layer
    /// `V12` with the library via `VIA12` between `M1` and `M2`, 2000 database
    /// units per micron, and the cells `BUF`, `INV`, `PWRBUF` (a signal cell with a supply
    /// pin), `DECAP` (a supply pin only), `FILL` (class `CoreSpacer`, no pin) and `TAPCELL`
    /// (class `CoreWelltap`, a supply pin).
    pub(in crate::def) fn libs() -> LibSet {
        libs_with_masks(Some(2))
    }

    /// [`libs`] with `masks` on every layer.
    pub(in crate::def) fn libs_with_masks(masks: Option<u32>) -> LibSet {
        let layer = |n: &str| Layer {
            masks,
            name: n.to_owned(),
            kind: LayerKind::Routing,
            direction: Some(Direction::Horizontal),
            pitch: Point { x: 340, y: 340 },
            offset: Point { x: 170, y: 170 },
            width: 140,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let lib = Library {
            fixed_mask: false,
            mask_shift: Vec::new(),
            rcx_rules: None,
            rc_model: None,
            extra: craft_db::library::LibraryExtra::default(),
            route: craft_db::library::RouteRules {
                vias: vec![craft_db::library::ViaDef {
                    name: "VIA12".to_owned(),
                    default: true,
                    bottom: craft_core::id::LayerId::new(0),
                    cut: craft_core::id::LayerId::new(2),
                    top: craft_core::id::LayerId::new(1),
                    shapes: Vec::new(),
                    r_kohm: None,
                    generated: None,
                }],
                ..craft_db::library::RouteRules::default()
            },
            name: "t".to_owned(),
            dbu_per_micron: 2000,
            manufacturing_grid: 5,
            delay: DelayKind::Unit { delay_ps: 1.0 },
            ref_slew: None,
            thresholds: craft_db::library::Thresholds::default(),
            design_rules: craft_db::library::DesignRules::default(),
            wire_loads: craft_db::library::WireLoads::default(),
            nom_voltage_v: None,
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
            source_units: None,
            inputs: vec![],
            layers: vec![
                layer("M1"),
                layer("M2"),
                Layer {
                    kind: LayerKind::Cut,
                    direction: None,
                    ..layer("V12")
                },
            ],
            sites: vec![Site {
                name: "core".to_owned(),
                class: SiteClass::Core,
                size: Point { x: 460, y: 2720 },
                symmetry: Symmetry::default(),
            }],
            masters: vec![
                master("BUF"),
                physical("DECAP", MasterClass::Core, 1, true),
                physical("FILL", MasterClass::CoreSpacer, 2, false),
                master("INV"),
                with_supply(master("PWRBUF"), 3),
                physical("TAPCELL", MasterClass::CoreWelltap, 4, true),
            ],
            families: vec![],
            footprints: vec![
                Footprint {
                    members: vec![LibCellId::new(0), LibCellId::new(3)],
                },
                Footprint {
                    members: vec![LibCellId::new(1)],
                },
                Footprint {
                    members: vec![LibCellId::new(2)],
                },
                Footprint {
                    members: vec![LibCellId::new(4)],
                },
                Footprint {
                    members: vec![LibCellId::new(5)],
                },
            ],
        };
        LibSet::from_libraries(
            "tt",
            vec![LoadedLib {
                path: "t.sclib".to_owned(),
                digest: [1; 32],
                library: Arc::new(lib),
            }],
        )
        .unwrap()
    }

    pub(in crate::def) fn db_with_libs() -> Db {
        let mut db = Db::new();
        let mut txn = db.begin();
        txn.set_libs(libs()).unwrap();
        let _ = txn.commit("libs");
        db
    }

    pub(in crate::def) const FLOORPLAN: &str =
        "DIEAREA ( 0 0 ) ( 20000 10000 ) ;\nROW r0 core 0 0 N DO 10 BY 1 STEP 230 0 ;\n";

    pub(in crate::def) fn parse(src: &str) -> Def {
        read::read(src.as_bytes(), "t.def")
            .unwrap_or_else(|d| panic!("{d:#?}"))
            .0
    }

    pub(in crate::def) fn opts() -> LoadOptions {
        LoadOptions {
            require_placed: false,
            file_nets_win: false,
            skip_unknown_site_rows: false,
            scratch: None,
        }
    }

    pub(in crate::def) fn body(rest: &str) -> String {
        format!("{HEAD}{FLOORPLAN}{rest}END DESIGN\n")
    }

    /// [`load`] with a budget of `steps` glob steps.
    fn load_budget(
        def: &mut Def,
        txn: &mut Txn<'_>,
        steps: u64,
    ) -> Result<(DefSummary, Vec<Diagnostic>), Vec<Diagnostic>> {
        let mut nets = Resident::take(def);
        load_with(def, &mut nets, &opts(), txn, steps)
    }

    fn load_in(db: &mut Db, src: &str) -> Result<(DefSummary, Vec<Diagnostic>), Vec<Diagnostic>> {
        let mut txn = db.begin();
        load(&mut parse(src), opts(), &mut txn)
    }

    fn load_ok(src: &str) -> (Db, DefSummary, Vec<Diagnostic>) {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let (s, d) = load(&mut parse(src), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
        let _ = txn.commit("def");
        (db, s, d)
    }

    fn load_err(src: &str) -> Vec<Diagnostic> {
        let mut db = db_with_libs();
        let mut txn = db.begin();
        load(&mut parse(src), opts(), &mut txn)
            .err()
            .unwrap_or_else(|| panic!("expected errors"))
    }

    pub(in crate::def) fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|x| x.code().as_str()).collect()
    }

    pub(in crate::def) fn has(d: &[Diagnostic], code: &Code) -> usize {
        d.iter().filter(|x| x.code() == *code).count()
    }

    pub(in crate::def) const NETLIST: &str = "COMPONENTS 2 ;\n - u1 BUF + PLACED ( 1000 2000 ) FS ;\n - u2 INV + UNPLACED ;\nEND COMPONENTS\nPINS 2 ;\n - a + NET n1 + DIRECTION INPUT + LAYER M2 ( -50 0 ) ( 50 100 ) + PLACED ( 500 0 ) N ;\n - y + NET n2 + DIRECTION OUTPUT ;\nEND PINS\nNETS 3 ;\n - n1 ( PIN a ) ( u1 A ) ;\n - n2 ( u1 Y ) ( u2 A ) ( PIN y ) ;\n - n3 ( u2 Y ) ;\nEND NETS\n";

    #[test]
    fn the_bits_of_a_bus_port_are_rows_of_one_range() {
        let pin = |n: &str| format!(" - {n} + NET {n} + DIRECTION INPUT ;\n");
        let read = |names: &[&str]| {
            let pins: String = names.iter().map(|n| pin(n)).collect();
            let n = names.len();
            let (db, _, _) = load_ok(&body(&format!("PINS {n} ;\n{pins}END PINS\n")));
            let d = db.snapshot().design;
            let ports: Vec<String> = (0..d.ports.len())
                .map(|i| {
                    let p = PortId::new(i);
                    let net = d.ports.net_of(p).unwrap();
                    // Each port keeps the net of its own item.
                    assert_eq!(d.net_name(net), db.name(*d.ports.name.get(i)));
                    assert_eq!(d.nets.bit_of(net), d.ports.bit_of(p));
                    match d.ports.bit_of(p) {
                        Some(b) => format!("{}[{b}]", d.net_name(net)),
                        None => d.net_name(net).into_owned(),
                    }
                })
                .collect();
            let text = crate::verilog::write(&d).unwrap_or_else(|e| panic!("{e:#?}"));
            (ports, text)
        };
        let (ports, text) = read(&["p[0]", "p[2]", "q", "p[1]"]);
        assert_eq!(ports, ["p[2]", "p[1]", "p[0]", "q"]);
        assert!(text.contains("input [2:0] p;"), "{text}");
        // A bus that is in order already keeps its direction.
        let (ports, text) = read(&["q", "p[0]", "p[1]", "p[2]"]);
        assert_eq!(ports, ["q", "p[0]", "p[1]", "p[2]"]);
        assert!(text.contains("input [0:2] p;"), "{text}");
    }

    #[test]
    fn build_mode_creates_netlist() {
        let (db, s, diags) = load_ok(&body(NETLIST));
        assert_eq!(
            s,
            DefSummary {
                mode: Mode::Build,
                components: 2,
                nets: 3,
                unplaced: 1
            }
        );
        assert!(diags.iter().all(|d| d.severity() != Severity::Error));
        // A read that makes the netlist counts its netlist calls: the group marks the whole
        // netlist changed.
        let ops = &db.history().last().unwrap().ops;
        assert!(
            matches!(ops.last(), Some(craft_db::Op::Bulk(b)) if b.insts == 2 && b.nets == 3),
            "{ops:?}"
        );
        let d = db.snapshot().design;
        let top = d.top.unwrap();
        assert_eq!(db.name(*d.modules.name.get(top.raw())), "top");
        // Ports in file order, then nets: PINS first, then the rest of NETS.
        let ports: Vec<_> = (0..d.ports.len())
            .map(|i| {
                (
                    db.name(*d.ports.name.get(i)).to_owned(),
                    *d.ports.dir.get(i),
                    d.ports
                        .net_of(PortId::new(i))
                        .map(|n| d.net_name(n).into_owned()),
                )
            })
            .collect();
        assert_eq!(ports[0].0, "a");
        assert_eq!(ports[0].1, PortDir::Input);
        assert_eq!(ports[1].0, "y");
        assert_eq!(ports[1].1, PortDir::Output);
        assert_eq!(ports[0].2.as_deref(), Some("n1"));
        assert_eq!(ports[1].2.as_deref(), Some("n2"));
        let nets: Vec<_> = (0..d.nets.len())
            .map(|i| d.net_name(i).into_owned())
            .collect();
        assert_eq!(nets, ["n1", "n2", "n3"]);
        // Instances with one pin per master pin, in file order.
        let insts: Vec<_> = (0..d.insts.len())
            .map(|i| d.inst_name(i).into_owned())
            .collect();
        assert_eq!(insts, ["u1", "u2"]);
        let u1 = InstId::new(0);
        let pins = d.pins_of(u1);
        let pin_names: Vec<_> = pins
            .iter()
            .map(|p| db.name(*d.pins.port.get(p.raw())).to_owned())
            .collect();
        assert_eq!(pin_names, ["A", "Y"]);
        let nets_of: Vec<_> = pins
            .iter()
            .map(|p| d.pins.net.get(p.raw()).map(NetId::raw))
            .collect();
        assert_eq!(nets_of, [Some(0), Some(1)]);
        // Placement: DEF 1000 DBU is 2000 library units.
        assert_eq!(
            (
                *d.insts.x.get(0),
                *d.insts.y.get(0),
                *d.insts.orient.get(0),
                *d.insts.status.get(0)
            ),
            (2000, 4000, Orient::FS, PlaceStatus::Placed)
        );
        assert_eq!(*d.insts.status.get(1), PlaceStatus::Unplaced);
        // The I/O pins: one per port, shape relative to the location.
        assert_eq!(d.io_pins.len(), 2);
        assert_eq!(
            (
                *d.io_pins.at.get(0),
                *d.io_pins.status.get(0),
                d.io_pins
                    .layer_of(craft_core::id::IoPinId::new(0))
                    .map(LayerId::raw)
            ),
            (Point { x: 1000, y: 0 }, PlaceStatus::Placed, Some(1))
        );
        assert_eq!(
            *d.io_pins.shape.get(0),
            Rect {
                lo: Point { x: -100, y: 0 },
                hi: Point { x: 100, y: 200 }
            }
        );
        assert_eq!(*d.io_pins.status.get(1), PlaceStatus::Unplaced);
        assert_eq!(d.die.unwrap().hi, Point { x: 40000, y: 20000 });
    }

    #[test]
    fn pin_ports_give_one_io_pin_per_shape() {
        let (db, _, _) = load_ok(&body(
            "PINS 2 ;\n - p + NET n + DIRECTION INOUT + PORT + LAYER M1 ( 0 0 ) ( 10 10 ) + LAYER M2 ( -5 -5 ) ( 5 5 ) + FIXED ( 100 200 ) N + PORT + LAYER M2 ( 0 0 ) ( 1 1 ) + COVER ( 300 400 ) S + PORT ;\n - q + NET n + DIRECTION INPUT ;\nEND PINS\n",
        ));
        let d = db.snapshot().design;
        let r = |a: i32, b: i32, c: i32, e: i32| Rect {
            lo: Point { x: a, y: b },
            hi: Point { x: c, y: e },
        };
        let rows: Vec<_> = (0..d.io_pins.len())
            .map(|i| {
                (
                    d.ports.name.get(d.io_pins.port.get(i).raw()).raw(),
                    d.io_pins
                        .layer_of(craft_core::id::IoPinId::new(i))
                        .map(LayerId::raw),
                    *d.io_pins.shape.get(i),
                    *d.io_pins.at.get(i),
                    *d.io_pins.orient.get(i),
                    *d.io_pins.status.get(i),
                )
            })
            .collect();
        let p = *d.ports.name.get(0);
        let q = *d.ports.name.get(1);
        let (fixed, none) = (PlaceStatus::Fixed, PlaceStatus::Unplaced);
        // DEF 1000 DBU is 2000 library units; `COVER` is read as fixed.
        assert_eq!(
            rows,
            [
                (
                    p.raw(),
                    Some(0),
                    r(0, 0, 20, 20),
                    Point { x: 200, y: 400 },
                    Orient::N,
                    fixed
                ),
                (
                    p.raw(),
                    Some(1),
                    r(-10, -10, 10, 10),
                    Point { x: 200, y: 400 },
                    Orient::N,
                    fixed
                ),
                (
                    p.raw(),
                    Some(1),
                    r(0, 0, 2, 2),
                    Point { x: 600, y: 800 },
                    Orient::S,
                    fixed
                ),
                // The empty port.
                (
                    p.raw(),
                    None,
                    r(0, 0, 0, 0),
                    Point::default(),
                    Orient::N,
                    none
                ),
                // A pin without ports.
                (
                    q.raw(),
                    None,
                    r(0, 0, 0, 0),
                    Point::default(),
                    Orient::N,
                    none
                ),
            ]
        );
    }

    #[test]
    fn every_pin_shape_layer_is_checked() {
        let e = load_err(&body(
            "PINS 1 ;\n - p + NET n + DIRECTION INOUT + PORT + LAYER M1 ( 0 0 ) ( 1 1 ) + FIXED ( 0 0 ) N + PORT + LAYER M9 ( 0 0 ) ( 1 1 ) + FIXED ( 0 0 ) N ;\nEND PINS\n",
        ));
        assert_eq!(codes(&e), ["DEF0109"], "{e:#?}");
        assert!(e[0].message.contains("layer `M9`"), "{e:#?}");
    }

    #[test]
    fn units_scale_exactly() {
        let (db, _, _) = load_ok(&body(
            "COMPONENTS 1 ;\n - u1 BUF + PLACED ( 5 7 ) N ;\nEND COMPONENTS\n",
        ));
        let d = db.snapshot().design;
        assert_eq!((*d.insts.x.get(0), *d.insts.y.get(0)), (10, 14));
    }

    #[test]
    fn units_not_a_multiple() {
        let src = format!(
            "{}{FLOORPLAN}END DESIGN\n",
            HEAD.replace("MICRONS 1000", "MICRONS 3")
        );
        let e = load_err(&src);
        assert_eq!(codes(&e), ["DEF0006"]);
        assert!(matches!(
            e[0].locations[0],
            craft_api::diag::Location::Span { .. }
        ));
    }

    #[test]
    fn row_shapes() {
        let src =
            |rows: &str| format!("{HEAD}DIEAREA ( 0 0 ) ( 20000 10000 ) ;\n{rows}END DESIGN\n");
        let (db, _, _) = load_ok(&src(
            "ROW a core 0 0 N DO 10 BY 1 STEP 200 0 ;\nROW b core 0 0 N DO 1 BY 4 STEP 0 2720 ;\nROW c core 0 0 N DO 3 BY 1 ;\nROW d core 0 0 N DO 1 BY 3 ;\nROW e core 0 0 N ;\n",
        ));
        let d = db.snapshot().design;
        let r: Vec<_> = (0..d.rows.len())
            .map(|i| (*d.rows.count.get(i), *d.rows.step.get(i)))
            .collect();
        assert_eq!(
            r,
            [
                (10, Point { x: 400, y: 0 }),
                (4, Point { x: 0, y: 5440 }),
                (3, Point { x: 460, y: 0 }),
                (3, Point { x: 0, y: 2720 }),
                (1, Point { x: 0, y: 0 }),
            ]
        );
        let e = load_err(&src("ROW a core 0 0 N DO 2 BY 2 ;\n"));
        assert_eq!(codes(&e), ["DEF0005"]);
        assert!(e[0].message.contains("p605"));
        let e = load_err(&src("ROW a core 0 0 N DO 3 BY 1 STEP 0 0 ;\n"));
        assert_eq!(codes(&e), ["DEF0002"]);
    }

    #[test]
    fn floorplan_checks() {
        let e = load_err(&format!("{HEAD}ROW a core 0 0 N ;\nEND DESIGN\n"));
        assert_eq!(codes(&e), ["DEF0106"]);
        let e = load_err(&format!("{HEAD}DIEAREA ( 0 0 ) ( 1 1 ) ;\nEND DESIGN\n"));
        assert_eq!(codes(&e), ["DEF0107"]);
        let e = load_err(&format!(
            "{HEAD}DIEAREA ( 0 0 ) ( 1 1 ) ;\nROW a nosite 0 0 N ;\nTRACKS X 0 DO 2 STEP 5 LAYER M9 ;\nEND DESIGN\n"
        ));
        assert_eq!(codes(&e), ["DEF0108", "DEF0109"]);
    }

    #[test]
    fn rows_of_an_unknown_site_are_skipped_only_when_asked() {
        let rows = "DIEAREA ( 0 0 ) ( 20000 10000 ) ;\nROW r0 core 0 0 N DO 10 BY 1 STEP 230 0 ;\nROW x1 nosite 0 2000 N DO 10 BY 1 STEP 230 0 ;\nROW x2 other 0 4000 N ;\nROW x3 nosite 0 6000 N ;\n";
        let src = format!("{HEAD}{rows}END DESIGN\n");
        // By default each such row is an error.
        let e = load_err(&src);
        assert_eq!(codes(&e), ["DEF0108", "DEF0108", "DEF0108"]);
        assert_eq!(e[0].message, "site `nosite` is not in the library set");
        // Asked for, the rows are skipped with one note that counts them per site.
        let skip = LoadOptions {
            skip_unknown_site_rows: true,
            ..opts()
        };
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let (_, diags) = load(&mut parse(&src), skip.clone(), &mut txn).unwrap();
        let _ = txn.commit("def");
        assert_eq!(codes(&diags), ["DEF0146"]);
        assert_eq!(
            diags[0].message,
            "3 ROW statements name a site the library set does not have and are skipped: `nosite` 2, `other` 1"
        );
        let d = db.snapshot().design;
        let names: Vec<&str> = (0..d.rows.len())
            .map(|i| db.name(*d.rows.name.get(i)))
            .collect();
        assert_eq!(names, ["r0"]);
        // A file whose rows all name unknown sites gives a design with a die and no row.
        let src =
            format!("{HEAD}DIEAREA ( 0 0 ) ( 20000 10000 ) ;\nROW x1 nosite 0 0 N ;\nEND DESIGN\n");
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let (_, diags) = load(&mut parse(&src), skip.clone(), &mut txn).unwrap();
        let _ = txn.commit("def");
        assert_eq!(codes(&diags), ["DEF0146"]);
        let d = db.snapshot().design;
        assert_eq!((d.rows.len(), d.die.is_some()), (0, true));
        // A file with no ROW at all is still `DEF0107`.
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let src = format!("{HEAD}DIEAREA ( 0 0 ) ( 1 1 ) ;\nEND DESIGN\n");
        let e = load(&mut parse(&src), skip, &mut txn).err().unwrap();
        assert_eq!(codes(&e), ["DEF0107"]);
    }

    #[test]
    fn an_escaped_divider_is_part_of_the_flat_name() {
        let (db, _, _) = load_ok(&body(
            "COMPONENTS 1 ;\n - u\\/a/x BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n",
        ));
        let d = db.snapshot().design;
        assert_eq!(d.inst_name(0u32), "u/a/x");
    }

    #[test]
    fn no_library_set() {
        let mut db = Db::new();
        let mut txn = db.begin();
        let e = load(&mut parse(&body("")), opts(), &mut txn).err().unwrap();
        assert_eq!(codes(&e), ["DEF0113"]);
    }

    #[test]
    fn second_floorplan_rejected() {
        let src = body("");
        // A die.
        let mut db = db_with_libs();
        let mut txn = db.begin();
        txn.set_die(Some(Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 5, y: 5 },
        }))
        .unwrap();
        let _ = txn.commit("die");
        let before = db.snapshot().design;
        let mut txn = db.begin();
        let e = load(&mut parse(&src), opts(), &mut txn).err().unwrap();
        assert_eq!(codes(&e), ["DEF0121"]);
        assert!(txn.design().content_eq(&before));
        // A live row.
        let mut db = db_with_libs();
        let mut txn = db.begin();
        txn.add_row(
            "r",
            "core",
            Point::default(),
            Orient::N,
            1,
            Point { x: 460, y: 0 },
        );
        let _ = txn.commit("row");
        let before = db.snapshot().design;
        let mut txn = db.begin();
        let e = load(&mut parse(&src), opts(), &mut txn).err().unwrap();
        assert_eq!(codes(&e), ["DEF0121"]);
        assert!(txn.design().content_eq(&before));
        // A live I/O pin; a deleted row does not count.
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let m = txn.add_module("m");
        txn.set_top(Some(m)).unwrap();
        let p = txn.add_port(m, "p", None, PortDir::Input).unwrap();
        txn.add_io_pin(p).unwrap();
        let _ = txn.commit("pin");
        let before = db.snapshot().design;
        let mut txn = db.begin();
        let e = load(&mut parse(&src), opts(), &mut txn).err().unwrap();
        assert_eq!(codes(&e), ["DEF0121"]);
        assert!(txn.design().content_eq(&before));
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let r = txn.add_row(
            "r",
            "core",
            Point::default(),
            Orient::N,
            1,
            Point { x: 460, y: 0 },
        );
        txn.delete_row(r).unwrap();
        let _ = txn.commit("row");
        assert!(load_in(&mut db, &src).is_ok());
    }

    #[test]
    fn groups_and_regions() {
        let rest = "COMPONENTS 3 ;\n - u1 BUF ;\n - u2 INV ;\n - v1 INV ;\nEND COMPONENTS\nREGIONS 2 ;\n - fence ( 0 0 ) ( 10 10 ) ( 20 20 ) ( 30 30 ) + TYPE FENCE ;\n - plain ( 0 0 ) ( 1 1 ) ;\nEND REGIONS\nGROUPS 1 ;\n - g1 u* + REGION fence ;\nEND GROUPS\n";
        let (db, _, _) = load_ok(&body(rest));
        let d = db.snapshot().design;
        assert_eq!(d.regions.len(), 2);
        assert_eq!(*d.regions.kind.get(0), RegionKind::Fence);
        assert_eq!(*d.regions.kind.get(1), RegionKind::Inclusive);
        assert_eq!(d.region_rects.len(), 3);
        assert_eq!(d.groups.len(), 1);
        let g = craft_core::id::GroupId::new(0);
        assert_eq!(d.groups.region_of(g).map(RegionId::raw), Some(0));
        let members: Vec<_> = (0..3).map(|i| d.insts.group_of(InstId::new(i))).collect();
        assert_eq!(members, [Some(g), Some(g), None]);
        let rest2 = "COMPONENTS 1 ;\n - u1 BUF ;\nEND COMPONENTS\nGROUPS 2 ;\n - g1 u1 ;\n - g2 u* ;\nEND GROUPS\n";
        assert_eq!(codes(&load_err(&body(rest2))), ["DEF0126"]);
        let rest3 = "COMPONENTS 1 ;\n - u1 BUF ;\nEND COMPONENTS\nGROUPS 1 ;\n - g1 u1 + REGION nowhere ;\nEND GROUPS\n";
        assert_eq!(codes(&load_err(&body(rest3))), ["DEF0125"]);
    }

    /// Loads `rows` on layers of `masks` masks.
    fn load_masked(masks: Option<u32>, rows: &str) -> Result<Db, Vec<Diagnostic>> {
        let mut db = Db::new();
        let mut txn = db.begin();
        txn.set_libs(libs_with_masks(masks)).unwrap();
        load(&mut parse(&body(rows)), opts(), &mut txn)?;
        let _ = txn.commit("def");
        Ok(db)
    }

    fn masks_of(db: &Db) -> Vec<Option<(u8, bool)>> {
        let d = db.snapshot().design;
        d.tracks
            .mask
            .iter()
            .map(|m| m.map(|m| (m.first.get(), m.same)))
            .collect()
    }

    /// Both forms of `TRACKS ... MASK` on three masks come back as written, in 5.8 and 6.0,
    /// with the database units doubled.
    #[test]
    fn track_masks_round_trip() {
        let rows = "TRACKS X 10 DO 20 STEP 340 MASK 2 LAYER M1 ;\nTRACKS Y 170 DO 5 STEP 340 MASK 3 SAMEMASK LAYER M1 M2 ;\nTRACKS X 5 DO 4 STEP 340 LAYER M2 ;\n";
        let db = load_masked(Some(3), rows).unwrap_or_else(|d| panic!("{d:#?}"));
        assert_eq!(
            masks_of(&db),
            [Some((2, false)), Some((3, true)), Some((3, true)), None]
        );
        for v in [crate::def::Version::V5_8, crate::def::Version::V6_0] {
            let text = crate::def::write(&db.snapshot().design, v, None)
                .unwrap_or_else(|d| panic!("{d:#?}"))
                .text;
            let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("TRACKS")).collect();
            assert_eq!(
                lines,
                [
                    "TRACKS X 20 DO 20 STEP 680 MASK 2 LAYER M1 ;",
                    "TRACKS Y 340 DO 5 STEP 680 MASK 3 SAMEMASK LAYER M1 ;",
                    "TRACKS Y 340 DO 5 STEP 680 MASK 3 SAMEMASK LAYER M2 ;",
                    "TRACKS X 10 DO 4 STEP 680 LAYER M2 ;",
                ]
            );
            let mut back = Db::new();
            let mut txn = back.begin();
            txn.set_libs(libs_with_masks(Some(3))).unwrap();
            load(&mut parse(&text), opts(), &mut txn).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
            let _ = txn.commit("def");
            assert!(
                back.snapshot().design.content_eq(&db.snapshot().design),
                "{text}"
            );
            assert_eq!(masks_of(&back), masks_of(&db));
        }
    }

    #[test]
    fn a_track_mask_the_layer_does_not_have_is_an_error() {
        let rows = |m: &str| format!("TRACKS X 0 DO 2 STEP 340 MASK {m} LAYER M1 ;\n");
        for (masks, m, count) in [
            (Some(3), "0", 3),
            (Some(3), "4", 3),
            (Some(2), "3", 2),
            (None, "2", 1),
            (Some(3), "300", 3),
        ] {
            let d = load_masked(masks, &rows(m)).err().unwrap();
            assert_eq!(codes(&d), ["DEF0156"], "{m}");
            assert_eq!(
                d[0].message,
                format!("TRACKS mask {m} on layer `M1`, which has {count} mask(s)")
            );
        }
        // A layer without the `MASK` statement has one mask.
        let db = load_masked(None, &rows("1")).unwrap_or_else(|d| panic!("{d:#?}"));
        assert_eq!(masks_of(&db), [Some((1, false))]);
    }

    #[test]
    fn escaped_star_is_literal() {
        let rest = "COMPONENTS 2 ;\n - u\\*1 BUF ;\n - ux1 BUF ;\nEND COMPONENTS\nGROUPS 1 ;\n - g1 u\\*1 ;\nEND GROUPS\n";
        let (db, _, _) = load_ok(&body(rest));
        let d = db.snapshot().design;
        assert_eq!(
            d.insts
                .group_of(InstId::new(0))
                .map(craft_core::id::GroupId::raw),
            Some(0)
        );
        assert_eq!(d.insts.group_of(InstId::new(1)), None);
    }

    #[test]
    fn blockages_load_with_kinds() {
        let rest = "BLOCKAGES 3 ;\n - LAYER M1 RECT ( 0 0 ) ( 10 10 ) ;\n - PLACEMENT + PARTIAL 60 RECT ( 0 0 ) ( 5 5 ) RECT ( 1 1 ) ( 2 2 ) ;\n - PLACEMENT + SOFT RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n";
        let (db, _, _) = load_ok(&body(rest));
        let d = db.snapshot().design;
        let kinds: Vec<_> = (0..d.blockages.len())
            .map(|i| *d.blockages.kind.get(i))
            .collect();
        assert_eq!(
            kinds,
            [
                BlockageKind::Routing,
                BlockageKind::PlacementPartial,
                BlockageKind::PlacementPartial,
                BlockageKind::PlacementSoft
            ]
        );
        assert_eq!(*d.blockages.max_density.get(1), 60.0);
        let e = load_err(&body(
            "BLOCKAGES 1 ;\n - LAYER M9 RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n",
        ));
        assert_eq!(codes(&e), ["DEF0109"]);
    }

    #[test]
    fn tracks_load_per_layer() {
        let (db, _, _) = load_ok(&body("TRACKS X 230 DO 40 STEP 460 LAYER M1 M2 ;\n"));
        let d = db.snapshot().design;
        assert_eq!(d.tracks.len(), 2);
        assert_eq!(
            (
                *d.tracks.start.get(0),
                *d.tracks.step.get(0),
                *d.tracks.count.get(0)
            ),
            (460, 920, 40)
        );
        assert_eq!(*d.tracks.dir.get(1), TrackDir::X);
    }

    #[test]
    fn rectangles_take_any_two_corners() {
        let src = format!(
            "{HEAD}DIEAREA ( 20000 10000 ) ( 0 0 ) ;\nROW r0 core 0 0 N ;\nBLOCKAGES 1 ;\n - PLACEMENT RECT ( 10 10 ) ( 0 0 ) ;\nEND BLOCKAGES\nREGIONS 1 ;\n - r ( 9 9 ) ( 1 1 ) ;\nEND REGIONS\nPINS 1 ;\n - p + NET n + DIRECTION INPUT + LAYER M1 ( 50 100 ) ( -50 0 ) + PLACED ( 0 0 ) N ;\nEND PINS\nEND DESIGN\n"
        );
        let (db, _, _) = load_ok(&src);
        let d = db.snapshot().design;
        let r = |lx, ly, hx, hy| Rect {
            lo: Point { x: lx, y: ly },
            hi: Point { x: hx, y: hy },
        };
        assert_eq!(d.die, Some(r(0, 0, 40000, 20000)));
        assert_eq!(*d.blockages.rect.get(0), r(0, 0, 20, 20));
        assert_eq!(*d.region_rects.rect.get(0), r(2, 2, 18, 18));
        assert_eq!(*d.io_pins.shape.get(0), r(-100, 0, 100, 200));
    }

    #[test]
    fn bad_rect_has_the_span_of_its_blockage() {
        let rest = "BLOCKAGES 1 ;\n - PLACEMENT RECT ( 0 0 ) ( 2000000000 5 ) ;\nEND BLOCKAGES\n";
        let src = body(rest);
        let e = load_err(&src);
        assert_eq!(codes(&e), ["DEF0005"]);
        let craft_api::diag::Location::Span { start, end, .. } = &e[0].locations[0] else {
            panic!("not a span")
        };
        assert_eq!(
            &src[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)],
            "- PLACEMENT RECT ( 0 0 ) ( 2000000000 5 ) ;"
        );
    }

    #[test]
    fn database_errors_map_to_diagnostics() {
        // A bad rectangle and an unknown layer reach the database only when the checks
        // let them through; the mapping must still give DEF codes with the span.
        let def = parse(&body(""));
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let mut l = Loader {
            def: &def,
            libs: txn.design().libs.clone().unwrap(),
            factor: 2,
            file: "t.def",
            diags: Vec::new(),
            folds: Folds::default(),
            group_steps: MAX_GROUP_WORK,
            net_alias: HashMap::new(),
            file_nets_win: false,
            skip_unknown_site_rows: false,
            spill: None,
            moves: Vec::new(),
            disconnects: Vec::new(),
            net_uses: Vec::new(),
            port_uses: Vec::new(),
            conns: Vec::new(),
            wire_names: Arc::default(),
        };
        let span = Span { start: 3, end: 9 };
        let bad = Rect {
            lo: Point { x: 5, y: 5 },
            hi: Point { x: 0, y: 0 },
        };
        assert!(l.db(txn.set_die(Some(bad)), span).is_err());
        assert!(
            l.db(txn.add_track(LayerId::new(9), TrackDir::X, 0, 1, 1), span)
                .is_err()
        );
        assert_eq!(codes(&l.diags), ["DEF0005", "DEF0109"]);
        assert!(
            l.diags
                .iter()
                .all(|d| d.locations == vec![span.loc("t.def")])
        );
    }

    #[test]
    fn power_ground_nets_are_plain() {
        let rest = "COMPONENTS 1 ;\n - u1 BUF ;\nEND COMPONENTS\nNETS 2 ;\n - vss ( u1 A ) + USE GROUND ;\n - vdd ( u1 Y ) + USE POWER ;\nEND NETS\n";
        let (db, _, diags) = load_ok(&body(rest));
        let d = db.snapshot().design;
        assert_eq!(d.nets.len(), 2);
        assert!((0..2).all(|i| d.nets.constant_of(craft_core::id::NetId::new(i)).is_none()));
        let notes: Vec<_> = diags.iter().filter(|x| x.code() == DEF0124).collect();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].payload["count"], 2);
    }

    #[test]
    fn cover_is_fixed_with_a_note() {
        let rest = "COMPONENTS 1 ;\n - u1 BUF + COVER ( 0 0 ) N ;\nEND COMPONENTS\n";
        let (db, _, diags) = load_ok(&body(rest));
        assert_eq!(
            *db.snapshot().design.insts.status.get(0),
            PlaceStatus::Fixed
        );
        assert_eq!(has(&diags, &DEF0120), 1);
        let n = diags.iter().find(|x| x.code() == DEF0120).unwrap();
        assert_eq!(n.payload["count"], 1);
        // A COVER pin and a COVER component are two uses of the same note.
        let rest = "COMPONENTS 1 ;\n - u1 BUF + COVER ( 0 0 ) N ;\nEND COMPONENTS\nPINS 1 ;\n - p + NET n + DIRECTION INPUT + COVER ( 0 0 ) N ;\nEND PINS\n";
        let (_, _, diags) = load_ok(&body(rest));
        let n: Vec<_> = diags.iter().filter(|x| x.code() == DEF0120).collect();
        assert_eq!(n.len(), 2, "one note per context: {n:#?}");
        assert!(n.iter().all(|x| x.payload["count"] == 1));
    }

    #[test]
    fn io_pins_for_every_port() {
        // Every port of a built netlist has a PINS entry; the shared step also serves ports
        // that come from an existing netlist, so call it with a port the file lacks.
        let def = parse(&body(NETLIST));
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        txn.set_top(Some(top)).unwrap();
        let a = txn.add_port(top, "a", None, PortDir::Input).unwrap();
        let z = txn.add_port(top, "z", None, PortDir::Output).unwrap();
        let mut l = Loader {
            def: &def,
            libs: txn.design().libs.clone().unwrap(),
            factor: 2,
            file: "t.def",
            diags: Vec::new(),
            folds: Folds::default(),
            group_steps: MAX_GROUP_WORK,
            net_alias: HashMap::new(),
            file_nets_win: false,
            skip_unknown_site_rows: false,
            spill: None,
            moves: Vec::new(),
            disconnects: Vec::new(),
            net_uses: Vec::new(),
            port_uses: Vec::new(),
            conns: Vec::new(),
            wire_names: Arc::default(),
        };
        let pin_ix: HashMap<NetKey, usize> = [(("a".to_owned(), None), 0)].into_iter().collect();
        let ports = [(a, ("a".to_owned(), None)), (z, ("z".to_owned(), None))];
        assert!(l.io_pins(&mut txn, &ports, &pin_ix).is_ok());
        assert_eq!(txn.design().io_pins.len(), 2);
        let notes = l.folds.finish("t.def");
        assert_eq!(codes(&notes), ["DEF0112"]);
        assert_eq!(notes[0].severity(), Severity::Note);
        assert_eq!(notes[0].payload["count"], 1);
    }

    #[test]
    fn a_load_that_spills_or_streams_saves_what_one_in_memory_saves() {
        let n = 40;
        let mut rest = format!("COMPONENTS {n} ;\n");
        for i in 0..n {
            let _ = writeln!(rest, " - u{i} BUF + PLACED ( {} 0 ) N ;", i * 230);
        }
        rest.push_str("END COMPONENTS\nPINS 1 ;\n - a + NET n1 + DIRECTION INPUT ;\nEND PINS\n");
        let _ = writeln!(rest, "NETS {} ;", n - 1);
        for i in 1..n {
            let x = i * 230;
            let _ = writeln!(
                rest,
                " - n{i} ( u{} Y ) ( u{i} A ){} + ROUTED M1 ( {x} 0 ) ( {} 0 ) ;",
                i - 1,
                if i == 1 { " ( PIN a )" } else { "" },
                x + 30
            );
        }
        rest.push_str("END NETS\n");
        let src = body(&rest);
        let tmp = std::env::temp_dir().join(format!("sc-io-def-spill-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        // `batch`: the nets come from a read that went past them, that many bytes at a time.
        let saved = |scratch: Option<std::path::PathBuf>, batch: Option<usize>, name: &str| {
            let mut db = db_with_libs();
            let mut txn = db.begin();
            let o = LoadOptions { scratch, ..opts() };
            if let Some(batch) = batch {
                let (def, mut nets) = sc_def::read_streamed(src.as_bytes(), "t.def", None, None);
                let mut def = def.unwrap_or_else(|| panic!("no model"));
                nets.set_batch(batch);
                load_streamed(&mut def, &mut nets, o, &mut txn)
                    .unwrap_or_else(|d| panic!("{d:#?}"));
                let (read, _) = nets.finish(Some(def));
                read.unwrap_or_else(|d| panic!("{d:#?}"));
            } else {
                load(&mut parse(&src), o, &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
            }
            let _ = txn.commit("def");
            let lead = db.snapshot().design.insts.x.lazy_lead();
            let path = tmp.join(name);
            let hash = craft_db::checkpoint::CheckpointHash::root(b"t");
            craft_db::checkpoint::writer::write(
                &db,
                hash,
                "t",
                craft_api::fact::FactSet::new(),
                &path,
            )
            .unwrap();
            (lead, std::fs::read(&path).unwrap())
        };
        let (kept, held) = saved(None, None, "a.sckpt");
        let (spilled, moved) = saved(Some(tmp.clone()), None, "b.sckpt");
        let (_, streamed) = saved(None, Some(200), "c.sckpt");
        let (_, both) = saved(Some(tmp.clone()), Some(200), "d.sckpt");
        let left = std::fs::read_dir(&tmp).unwrap().count();
        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(
            (kept, spilled),
            (0, 1),
            "only the second load moved its rows to disk"
        );
        assert!(held == moved, "a load that spills saves another checkpoint");
        assert!(held == streamed, "a streamed load saves another checkpoint");
        assert!(
            held == both,
            "a streamed load that spills saves another checkpoint"
        );
        assert_eq!(left, 4, "a spill leaves no file behind");
    }

    #[test]
    fn require_placed_counts_unplaced() {
        let rest = "COMPONENTS 3 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\n - u2 BUF + UNPLACED ;\n - u3 BUF ;\nEND COMPONENTS\n";
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let o = LoadOptions {
            require_placed: true,
            file_nets_win: false,
            skip_unknown_site_rows: false,
            scratch: None,
        };
        let e = load(&mut parse(&body(rest)), o, &mut txn).err().unwrap();
        assert_eq!(codes(&e), ["DEF0111"]);
        assert!(e[0].message.contains("2 instances") && e[0].message.contains("`u2`"));
        let (s, _) = load_in(&mut db, &body(rest)).unwrap();
        assert_eq!(s.unplaced, 2);
    }

    #[test]
    fn build_notes_a_divider_other_than_slash() {
        let rest = "COMPONENTS 2 ;\n - h|u1 BUF + PLACED ( 0 0 ) N ;\n - u2 INV + PLACED ( 460 0 ) N ;\nEND COMPONENTS\nPINS 1 ;\n - p|q + NET m|n + DIRECTION INPUT ;\nEND PINS\nNETS 1 ;\n - m|n ( PIN p|q ) ( h|u1 A ) ;\nEND NETS\n";
        let src = body(rest).replace("DIVIDERCHAR \"/\"", "DIVIDERCHAR \"|\"");
        let (db, _, diags) = load_ok(&src);
        let n: Vec<_> = diags.iter().filter(|x| x.code() == DEF0132).collect();
        assert_eq!(n.len(), 1, "{diags:#?}");
        assert_eq!(n[0].severity(), craft_api::diag::Severity::Note);
        // The component, the pin and the net: three names with the divider.
        assert_eq!(n[0].payload["count"], 3);
        assert!(n[0].message.contains('|') && n[0].message.contains('/'));
        // Names are stored as written.
        let d = db.snapshot().design;
        assert_eq!(d.inst_name(0), "h|u1");
        // The divider `/` gives no note, and neither does a file without the character.
        let (_, _, diags) = load_ok(&body(rest.replace('|', "_").as_str()));
        assert_eq!(has(&diags, &DEF0132), 0);
        let src = body(NETLIST).replace("DIVIDERCHAR \"/\"", "DIVIDERCHAR \"|\"");
        assert_eq!(has(&load_ok(&src).2, &DEF0132), 0);
    }

    /// A file of `n` components named `prefix` and a number, and one group with `members`.
    fn named(n: usize, prefix: &str, members: &str) -> String {
        let mut comps = format!("COMPONENTS {n} ;\n");
        for i in 0..n {
            let _ = writeln!(comps, " - {prefix}{i:0>6} BUF ;");
        }
        comps.push_str("END COMPONENTS\n");
        body(&format!(
            "{comps}GROUPS 1 ;\n - g {members} ;\nEND GROUPS\n"
        ))
    }

    /// The glob steps `pat` takes against `name`, or `None` when `budget` is too small.
    fn steps(pat: &str, name: &str, budget: u64) -> Option<(bool, u64)> {
        let mut left = budget;
        let hit = Pattern::parse_with(pat, '%').matches(name, &mut left)?;
        Some((hit, budget - left))
    }

    #[test]
    fn glob_steps_count_every_pass_and_backtrack() {
        // One call step, one step per pass of the loop, and the rest of the pattern.
        assert_eq!(steps("abc", "abc", 1000), Some((true, 4)));
        assert_eq!(steps("a*", "abc", 1000), Some((true, 5)));
        // `*ab` against `aaaa`: the star, then each start position matches `a`, fails on `b`
        // and backtracks, so the backtrack passes are in the count.
        let (hit, n) = steps("*ab", "aaaa", 1000).unwrap();
        assert!(!hit);
        assert_eq!(n, 10);
        // The hostile shape against a long name takes far more than the name length.
        let name = "a".repeat(200);
        let pat = format!("*{}b", "a".repeat(50));
        let (hit, n) = steps(&pat, &name, u64::MAX).unwrap();
        assert!(!hit && n > 150 * 50, "{n}");
        // The exact budget is enough and one less is not.
        assert_eq!(steps(&pat, &name, n).map(|r| r.1), Some(n));
        assert_eq!(steps(&pat, &name, n - 1), None);
    }

    #[test]
    fn group_patterns_have_a_step_limit() {
        // 200 names of 300 characters, 294 of them `a`, and the shape `*aaaa...b`: about
        // 200 * 100 steps per name against a budget of 10^5. The load stops at the first
        // name that runs out.
        let pat = format!("*{}b", "a".repeat(100));
        let src = named(200, &"a".repeat(294), &pat);
        let mut def = parse(&src);
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let e = load_budget(&mut def, &mut txn, 100_000).err().unwrap();
        assert_eq!(codes(&e), ["DEF0133"]);
        assert!(e[0].message.contains("4294967296"), "{}", e[0].message);
        drop(txn);
        // The budget is exact: a file with one such name fails with one step less than the
        // glob takes, and loads with exactly that many. Uncharged backtrack passes would
        // lower the count, and the first load would then pass.
        let name = format!("{}000000", "a".repeat(294));
        let (_, taken) = steps(&pat, &name, u64::MAX).unwrap();
        // About 100 matches and one backtrack for each start of the run of `a`; pinned so
        // that dropping the backtrack charge is seen.
        assert_eq!(taken, 24_853);
        let one = named(1, &"a".repeat(294), &pat);
        for (budget, fails) in [(taken - 1, true), (taken, false)] {
            let mut def = parse(&one);
            let mut db = db_with_libs();
            let mut txn = db.begin();
            let r = load_budget(&mut def, &mut txn, budget);
            assert_eq!(r.is_err(), fails, "budget {budget}, taken {taken}");
        }
        // The same file is within the real limit (about 4 * 10^6 steps).
        let (_, _, diags) = load_ok(&src);
        assert_eq!(has(&diags, &DEF0133), 0);
    }

    #[test]
    fn many_normal_patterns_stay_under_the_limit() {
        // 5000 components of 20 characters and 100 patterns such as `u_core/*`: about
        // 5000 * 100 * 12 steps, far below 2^32.
        let mut comps = String::from("COMPONENTS 5000 ;\n");
        for i in 0..5000 {
            let _ = writeln!(comps, " - u_core{}/cell{i:0>8} BUF ;", i % 100);
        }
        comps.push_str("END COMPONENTS\n");
        let members: Vec<String> = (0..100).map(|k| format!("u_core{k}/*")).collect();
        let src = body(&format!(
            "{comps}GROUPS 1 ;\n - g {} ;\nEND GROUPS\n",
            members.join(" ")
        ));
        let mut def = parse(&src);
        let mut db = db_with_libs();
        let mut txn = db.begin();
        let (_, diags) =
            load_budget(&mut def, &mut txn, 100 * 5000 * 20).unwrap_or_else(|e| panic!("{e:#?}"));
        assert_eq!(has(&diags, &DEF0133), 0);
    }

    #[test]
    fn component_and_connection_errors() {
        let rest = "COMPONENTS 3 ;\n - u1 NOPE ;\n - u2 BUF ;\n - u2 BUF ;\nEND COMPONENTS\nNETS 1 ;\n - n ( u2 Q ) ( u9 A ) ( PIN x ) ;\nEND NETS\n";
        let e = load_err(&body(rest));
        assert_eq!(
            codes(&e),
            ["DEF0101", "DEF0114", "DEF0105", "DEF0125", "DEF0125"]
        );
        let rest = "COMPONENTS 1 ;\n - u2 BUF ;\nEND COMPONENTS\nNETS 2 ;\n - n ( u2 A ) ;\n - m ( u2 A ) ;\nEND NETS\n";
        assert_eq!(codes(&load_err(&body(rest))), ["DEF0126"]);
        let rest = "PINS 1 ;\n - p + NET n ;\nEND PINS\n";
        assert_eq!(codes(&load_err(&body(rest))), ["DEF0110"]);
        let rest = "NETS 2 ;\n - n ;\n - n ;\nEND NETS\n";
        assert_eq!(codes(&load_err(&body(rest))), ["DEF0114"]);
    }

    /// The checks of the connections, found on threads, and the nets, made together, say what
    /// one net at a time says, in its order; a net the design refuses ends the load after the
    /// messages of the nets before it.
    #[test]
    fn the_nets_of_a_batch_are_checked_in_order() {
        let rest = "COMPONENTS 2 ;\n - u1 BUF ;\n - u2 BUF ;\nEND COMPONENTS\nNETS 6 ;\n - a ( u1 A ) ( u2 Y ) ;\n - b ( u1 A ) ( u2 Q ) ;\n - c ( u9 A ) ( u2 Y ) ;\n - a ( u2 A ) ;\n - d[-2147483648] ( u2 A ) ;\n - e ( u1 Y ) ( u1 Y ) ( u7 A ) ;\nEND NETS\n";
        let src = body(rest);
        let e = load_err(&src);
        assert_eq!(
            codes(&e),
            [
                "DEF0126", "DEF0105", "DEF0125", "DEF0126", "DEF0114", "DB0008"
            ]
        );
        assert!(e[3].message.contains("`a` and `c`"));
        for batch in [1, 40, 1 << 20] {
            let mut db = db_with_libs();
            let mut txn = db.begin();
            let (def, mut nets) = sc_def::read_streamed(src.as_bytes(), "t.def", None, None);
            let mut def = def.unwrap_or_else(|| panic!("no model"));
            nets.set_batch(batch);
            let d = load_streamed(&mut def, &mut nets, opts(), &mut txn).unwrap_err();
            assert_eq!(d, e, "batch {batch}");
        }
    }

    /// The instances are made a batch at a time, and the names of the design are in the order
    /// one at a time gives them: the pins of a cell after the name of its first instance.
    #[test]
    fn the_names_of_the_instances_and_their_pins_are_in_file_order() {
        let rest = "COMPONENTS 4 ;\n - u1 BUF ;\n - u2 BUF ;\n - u3 PWRBUF ;\n - u4 BUF ;\nEND COMPONENTS\n";
        let (db, _, _) = load_ok(&body(rest));
        let d = db.snapshot().design;
        let inst = |i: u32| d.inst_local_id(InstId::new(i)).raw();
        let port = |i: u32, k: usize| d.pins.port.get(d.pins_of(InstId::new(i))[k].raw()).raw();
        assert!(
            inst(0) < port(0, 0) && port(0, 1) < inst(1),
            "the pins of BUF follow u1"
        );
        let vdd = (0..3).map(|k| port(2, k)).max().unwrap();
        assert!(
            inst(2) < vdd && vdd < inst(3),
            "the new pin of PWRBUF follows u3"
        );
    }

    #[test]
    fn coordinate_overflow_is_a_diagnostic() {
        let rest = "COMPONENTS 1 ;\n - u1 BUF + PLACED ( 2000000000 0 ) N ;\nEND COMPONENTS\n";
        assert_eq!(codes(&load_err(&body(rest))), ["DEF0005"]);
    }

    #[test]
    fn soft_density_note_only_when_below_100() {
        let src = |soft: &str| {
            format!(
                "VERSION 6.0 ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 10 10 ) ;\nROW r core 0 0 N ;\nBLOCKAGES 1 ;\n - PLACEMENT + SOFT{soft} RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\nEND DESIGN\n"
            )
        };
        for (soft, notes) in [(" 100", 0), (" 40", 1), (" 0", 1)] {
            let (_, _, diags) = load_ok(&src(soft));
            assert_eq!(has(&diags, &DEF0127), notes, "{soft}");
        }
        // DEF 5.8 `SOFT` has no density, so nothing is dropped.
        let rest = "BLOCKAGES 1 ;\n - PLACEMENT + SOFT RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n";
        let (_, _, diags) = load_ok(&body(rest));
        assert_eq!(has(&diags, &DEF0127), 0);
    }

    #[test]
    fn soft_density_of_6_0_is_dropped_with_a_note() {
        let src = "VERSION 6.0 ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 10 10 ) ;\nROW r core 0 0 N ;\nBLOCKAGES 1 ;\n - PLACEMENT + NAME b + SOFT 40 RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\nEND DESIGN\n";
        let (db, _, diags) = load_ok(src);
        let d = db.snapshot().design;
        assert_eq!(*d.blockages.kind.get(0), BlockageKind::PlacementSoft);
        assert_eq!(*d.blockages.max_density.get(0), 0.0);
        let n: Vec<_> = diags.iter().filter(|x| x.code() == DEF0127).collect();
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].payload["count"], 1);
        assert!(n[0].message.contains("6.0 p549"));
    }

    #[test]
    fn feedthru_is_inout_with_a_note() {
        let rest = "PINS 1 ;\n - p + NET n + DIRECTION FEEDTHRU ;\nEND PINS\n";
        let (db, _, diags) = load_ok(&body(rest));
        assert_eq!(*db.snapshot().design.ports.dir.get(0), PortDir::Inout);
        assert!(diags.iter().all(|x| x.code() != sc_def::codes::DEF0003));
        let n: Vec<_> = diags.iter().filter(|x| x.code() == DEF0127).collect();
        assert_eq!((n.len(), n[0].payload["count"].clone()), (1, 1.into()));
    }

    #[test]
    fn duplicate_components_do_not_panic() {
        let rest = "COMPONENTS 3 ;\n - a BUF ;\n - a BUF ;\n - b INV ;\nEND COMPONENTS\nNETS 1 ;\n - n ( b A ) ;\nEND NETS\n";
        let e = load_err(&body(rest));
        assert_eq!(codes(&e), ["DEF0114"]);
    }

    #[test]
    fn row_limits_and_extents() {
        let src =
            |rows: &str| format!("{HEAD}DIEAREA ( 0 0 ) ( 20000 10000 ) ;\n{rows}END DESIGN\n");
        // A database limit, not a DEF error.
        let e = load_err(&src("ROW a core 0 0 N DO 3 BY 1 STEP 0 0 ;\n"));
        assert_eq!(codes(&e), ["DEF0002"]);
        assert!(e[0].message.contains("database"));
        // A row of one site is horizontal, whatever STEP says, and stores no step.
        let (db, _, _) = load_ok(&src("ROW a core 0 0 N DO 1 BY 1 STEP 0 5 ;\n"));
        assert_eq!(*db.snapshot().design.rows.step.get(0), Point { x: 0, y: 0 });
        let e = load_err(&src("ROW a core 0 0 N DO 4294967295 BY 1 STEP 1000 0 ;\n"));
        assert_eq!(codes(&e), ["DEF0005"]);
        let e = load_err(&body("TRACKS X 0 DO 4294967295 STEP 1000000 LAYER M1 ;\n"));
        assert_eq!(codes(&e), ["DEF0005"]);
    }

    #[test]
    fn group_members_that_match_nothing() {
        let comps = "COMPONENTS 1 ;\n - u1 BUF ;\nEND COMPONENTS\n";
        // An empty wildcard match is a warning: an empty group is allowed.
        let (db, _, diags) = load_ok(&body(&format!(
            "{comps}GROUPS 1 ;\n - g w* ;\nEND GROUPS\n"
        )));
        let w: Vec<_> = diags.iter().filter(|x| x.code() == DEF0119).collect();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].severity(), Severity::Warning);
        assert_eq!(db.snapshot().design.groups.len(), 1);
        // A literal name that is not a component is an error.
        let e = load_err(&body(&format!(
            "{comps}GROUPS 1 ;\n - g nope ;\nEND GROUPS\n"
        )));
        assert_eq!(codes(&e), ["DEF0125"]);
    }

    #[test]
    fn glob_matches() {
        let m = |p: &str, s: &str| {
            let mut left = u64::MAX;
            Pattern::parse_with(p, '%').matches(s, &mut left).unwrap()
        };
        assert!(m("u*", "u1/x") && m("*", "") && m("a*b*c", "aXbYc") && m("u%", "u1"));
        assert!(!m("u%", "u") && !m("a*b", "ac") && !m("u", "uu"));
        // `%` is the one-character wildcard and `?` is a plain character (LEF/DEF 5.8 p536).
        assert!(m("u?", "u?") && !m("u?", "u1") && m("u\\%", "u%") && !m("u\\%", "u1"));
        assert!(m("u\\*", "u*") && !m("u\\*", "ux"));
    }
}
