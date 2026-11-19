//! Activity from a SAIF file: the match of its entries to the nets of the design, and the
//! annotation the design stores.
//!
//! [`annotate`] takes a backward file ([`Saif`]), the instance path `scope` of the file whose
//! subtree is the top of the netlist, and the design. Every entry of the file and every net of
//! the design ends in exactly one [`Class`] (entries) or [`NetClassKind`] (nets); each class is
//! counted and keeps its first names (`FIRST`).
//!
//! # Nets and names
//!
//! The nets are every live net of every module the top reaches ([`DesignNets`]). The name of a
//! net is the path of module instances, then `name`, or `name[bit]` for a bit of a bus, with `/`
//! between the parts. A flat netlist keeps such a path inside one name (`blk/n9`), a hierarchical
//! one builds it from the instances; both give the same text, which is what the file is matched
//! to. A design in which one module has two instances has no such name and is refused
//! (`PWR0058`).
//!
//! A supply net (a supply pin of a library cell on it and no signal pin, `supply_nets`) with no
//! usable entry of its own is a class of its own and is left out of the share (`PWR0064`).
//!
//! The key of an entry is its path below the scope in the normalised form of `sc_saif::names`
//! with the escapes removed (`a\/b` and `a/b` are both `a/b`, `a\\b` is `a\b`), so the key is
//! the text of the design name whatever way the file spelled it.
//!
//! # Rules
//!
//! The rules, in order, for the first that finds a net:
//!
//! 1. `NET` entries, by the key: the label is `escape` when the file wrote a backslash,
//!    else `divider` when the file separates names with another divider than `/`, else `flat`
//!    when the entry is in an instance and the design keeps the name flat, else `name`.
//! 2. `bus_bit`: the key is `base[index]` and the design has a bit `index` of a bus `base`
//!    (`a[03]` is `a[3]`).
//! 3. `port`: a `PORT` entry of the scope instance, or of a module instance below it, names a
//!    port of that module (also by the bus bit rule); the net of the port.
//! 4. `driver_pin`: an entry (`NET` or `PORT`) in an instance that is a library cell of the
//!    netlist names an output pin of the cell; the net the pin drives. An input pin is the class
//!    `input_pin`, an output pin with no net `pin_no_net`, any other name in the cell
//!    `cell_internal`; so is every entry in an instance below a cell instance, at any depth
//!    (the simulation model of a cell holds sub-instances such as `u1/base`).
//!
//! The first usable entry of the walk (the nets of an instance, then its ports, then the
//! instances below it) owns a net; a later usable entry is a duplicate, with the same values
//! (a note) or other values (a warning). An entry that is not usable never owns a net and has
//! the class of its fault.
//!
//! # Values
//!
//! The density is `TC` over the duration in ns (`DURATION` times the `TIMESCALE`), the
//! probability `T1 / (T0 + T1)`. `TX` and `TZ` time is counted and left out of the probability;
//! `IG` and `TG` are kept per net and as totals and are not added to the density. An entry
//! without `TC`, with `TC` and no `T0` or `T1`, whose times do not add up to the duration, with
//! no time at a known value, or with a negative or not finite value, is not used.
//!
//! # Cost and parallelism
//!
//! The tree of the file is cut into tasks of at most `CHUNK` entries of one instance, in file
//! order, and the tasks run in parallel; a task keeps no strings, only the class, the net and
//! the values of each of its entries. The lookups over the nets are sorted tables built with the
//! stable parallel sort and searched by binary search. The pin counts, the supply nets, the
//! fingerprint and the optional list run in parallel by chunk.
//!
//! The serial parts, with what was measured (the tests `measure_saif_*` and `measure_hier_*` of
//! `tests/it/measure.rs`, at 8 threads on a loaded host, so the order of magnitude):
//!
//! - The walk over the instances of the file: one step per instance, with strings for its scope,
//!   its normalised path and its decoded path. It grows with the instances of the file. For
//!   202000 instances (400000 entries) it takes 66 to 87 ms of 0.46 to 0.49 s, 14 to 18 percent
//!   of the match, and it is the largest serial step of the match; it is 0 for a file of one
//!   instance. It stays serial for now: the seeds of the entries are a prefix sum over the
//!   instances, and the paths could be built per subtree.
//! - The pass that gives each net to its first usable entry: integers in file order, because the
//!   order is the rule. 28 to 41 ms for 750001 entries, with the folds of the counts.
//! - The union-find of the module boundaries (`sc_db::hier::join_nets`), for a hierarchical
//!   design only. It runs over the pins of module instances, not over every pin: 8 to 12 ms for
//!   2000 module instances in a design of 204001 nets, and one `find` for each net costs less
//!   than 1 ms.
//! - [`SaifAnnotation::apply`], run by `power.report`: the copy of the row names, 4 to 7 ms; the
//!   flags of the rows that a net took, 1 ms; the bulk build of the map from the sorted pairs,
//!   14 to 16 ms; the list of the names that no net has, below 1 ms; and the loop that
//!   collects the nets in [`DesignNets::of`], 9 to 25 ms. About 30 to 50 ms of 0.21 to 0.23 s
//!   for 750001 nets; the sorted tables, the lookups, the activities and the fingerprint are
//!   parallel.
//! - The reader is one ordered stream (`sc-saif`).
//!
//! Memory: one record of 64 bytes for each entry of the file, and a few words for each net of
//! the design.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::id::{DpRegionId, InstId, NetId, PinId};
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::library::PinDirection;
use sc_db::{Column, Design, ExtReader, Extension, ExtensionDef, MasterRef};
use sc_saif::{Activity as SaifActivity, Content, EntryKind, Instance, Kind, Saif, names};

use crate::activity::{Activity, ActivitySource};
use crate::codes::{
    SAIF_CHANGED, SAIF_LOW_SHARE, SAIF_NO_DURATION, SAIF_NONE_ANNOTATED, SAIF_NOT_BACKWARD,
    SAIF_SCOPE_EMPTY, SAIF_SHARE_LOW, SAIF_SHARED_MODULE, SAIF_STALE,
};

/// How many names a class keeps.
pub const FIRST: usize = 5;

/// The entries of one task: a task is a run of the entries of one instance.
const CHUNK: usize = 2048;

const NONE: u32 = u32::MAX;

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

/// The extension definition of [`SaifAnnotation`].
pub static SAIF: ExtensionDef = ExtensionDef {
    name: "saif",
    about: "The activity of the nets read by `io.read_saif`: the file, the scope, the \
            fingerprint of the netlist at the read, and for each annotated net its density, \
            probability and glitch counts.",
    sections: &[
        sd(
            "saif.density",
            ElemKind::U64,
            "The transition density of each net row in toggles per ns, as the bits of an f64.",
        ),
        sd(
            "saif.ig",
            ElemKind::U64,
            "The inertial glitch count `IG` of each net row (0 when the entry has none), as the bits of an f64.",
        ),
        sd(
            "saif.meta.bytes",
            ElemKind::U8,
            "The text of the file name, the scope, the design name and the fingerprint of the netlist.",
        ),
        sd(
            "saif.meta.offsets",
            ElemKind::U64,
            "The end of each of the four texts: the file, the scope, the design name, the fingerprint.",
        ),
        sd(
            "saif.meta_num",
            ElemKind::U64,
            "Three values: the duration in time units as the bits of an f64, the time unit in femtoseconds, and the number of nets of the design at the read.",
        ),
        sd(
            "saif.nets.bytes",
            ElemKind::U8,
            "The text of the net names, the hierarchical `name` or `name[bit]`.",
        ),
        sd(
            "saif.nets.offsets",
            ElemKind::U64,
            "The end of the name of each net row.",
        ),
        sd(
            "saif.prob",
            ElemKind::U64,
            "The probability of 1 of each net row, as the bits of an f64.",
        ),
        sd(
            "saif.tg",
            ElemKind::U64,
            "The transport glitch count `TG` of each net row (0 when the entry has none), as the bits of an f64.",
        ),
        sd(
            "saif.txz",
            ElemKind::U64,
            "The time at X or Z of each net row (0 when none), as the bits of an f64.",
        ),
    ],
    load,
};

/// One annotated net.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The hierarchical name of the net, `name` or `name[bit]`.
    pub net: String,
    /// The transition density in toggles per ns.
    pub density: f64,
    /// The probability that the net is 1.
    pub prob: f64,
    /// `IG`, 0 when the entry has none.
    pub ig: f64,
    /// `TG`, 0 when the entry has none.
    pub tg: f64,
    /// `TX` plus `TZ`, in time units of the file.
    pub txz: f64,
}

/// What a netlist edit left of the annotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// The nets of the design when the file was read.
    pub nets_then: u64,
    /// The nets of the design now.
    pub nets_now: u64,
}

/// The activity of the nets read from a SAIF file, stored in the design under the extension
/// `saif`. It names nets and keeps a fingerprint of the netlist at the read: a netlist edit
/// does not touch it, [`SaifAnnotation::apply`] says that the netlist changed (`PWR0061`) and
/// counts the names that no net has any more (`PWR0049`).
#[derive(Clone, Debug, Default)]
pub struct SaifAnnotation {
    meta: Column<Arc<str>>,
    num: Column<u64>,
    nets: Column<Arc<str>>,
    density: Column<u64>,
    prob: Column<u64>,
    ig: Column<u64>,
    tg: Column<u64>,
    txz: Column<u64>,
}

/// What a [`SaifAnnotation`] is made from.
pub struct AnnotationSource<'a> {
    /// The file the activity was read from.
    pub file: &'a str,
    /// The instance path of the file that is the top of the netlist.
    pub scope: &'a str,
    /// The design name of the header, empty when it has none.
    pub design: &'a str,
    /// The fingerprint of the netlist ([`fingerprint`]).
    pub fingerprint: &'a str,
    /// The duration in time units of the file.
    pub duration: f64,
    /// The time unit of the file in femtoseconds.
    pub unit_fs: u64,
    /// The number of nets of the design.
    pub design_nets: u64,
}

impl SaifAnnotation {
    /// The annotation of `rows` read from a file.
    #[must_use]
    pub fn new(src: &AnnotationSource<'_>, rows: &[Row]) -> Self {
        let mut s = Self::default();
        for t in [src.file, src.scope, src.design, src.fingerprint] {
            s.meta.push(Arc::from(t));
        }
        s.num.push(src.duration.to_bits());
        s.num.push(src.unit_fs);
        s.num.push(src.design_nets);
        // The names are made in parallel; the columns are filled in order.
        let names: Vec<Arc<str>> =
            sc_kernel::map_range(rows.len(), |i| Arc::from(rows[i].net.as_str()));
        for (r, name) in rows.iter().zip(names) {
            s.nets.push(name);
            s.density.push(r.density.to_bits());
            s.prob.push(r.prob.to_bits());
            s.ig.push(r.ig.to_bits());
            s.tg.push(r.tg.to_bits());
            s.txz.push(r.txz.to_bits());
        }
        s
    }

    fn text(&self, i: usize) -> &str {
        self.meta.iter().nth(i).map_or("", |s| &**s)
    }

    /// The SAIF file the activity was read from.
    #[must_use]
    pub fn file(&self) -> &str {
        self.text(0)
    }

    /// The instance path of the file that is the top of the netlist.
    #[must_use]
    pub fn scope(&self) -> &str {
        self.text(1)
    }

    /// The design name of the file header, empty when it has none.
    #[must_use]
    pub fn design(&self) -> &str {
        self.text(2)
    }

    /// The fingerprint of the netlist at the read.
    #[must_use]
    pub fn fingerprint(&self) -> &str {
        self.text(3)
    }

    /// The number of nets of the design at the read.
    #[must_use]
    pub fn design_nets(&self) -> u64 {
        self.num.iter().nth(2).copied().unwrap_or(0)
    }

    /// The duration of the file in ns.
    #[must_use]
    pub fn duration_ns(&self) -> f64 {
        let d = self.num.iter().next().map_or(0.0, |&b| f64::from_bits(b));
        let fs = self.num.iter().nth(1).map_or(0, |&u| u);
        duration_ns(d, fs)
    }

    /// The number of annotated nets.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.nets.len()
    }

    /// True when no net is annotated.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nets.is_empty()
    }

    /// The row `i`.
    ///
    /// # Panics
    /// When `i` is not below [`SaifAnnotation::len`].
    #[must_use]
    pub fn row(&self, i: u32) -> Row {
        let f = |c: &Column<u64>| f64::from_bits(*c.get(i));
        Row {
            net: self.nets.get(i).to_string(),
            density: f(&self.density),
            prob: f(&self.prob),
            ig: f(&self.ig),
            tg: f(&self.tg),
            txz: f(&self.txz),
        }
    }

    /// The annotation as activities of the nets of `nets` (the nets of `d`), the rows whose net
    /// `d` does not have (a netlist edit since the read), and whether the netlist changed.
    #[must_use]
    pub fn apply(&self, d: &Design, nets: &DesignNets) -> Applied {
        let names: Vec<Arc<str>> = (0..self.nets.len())
            .map(|i| Arc::clone(self.nets.get(i)))
            .collect();
        let keys = Keys::of(&names);
        let hit: Vec<Option<u32>> = sc_kernel::map_range(nets.names.len(), |k| {
            if nets.shared[k] {
                None
            } else {
                keys.get(&nets.names[k])
            }
        });
        // The rows that a net took, flagged (integers, one write each: the rows of two nets
        // differ), and the activities built in parallel from the hits, in net order, which
        // is the order of the map: one bulk build of the map from the sorted pairs.
        let mut found = vec![false; names.len()];
        for row in hit.iter().flatten() {
            found[*row as usize] = true;
        }
        let hits = sc_kernel::compact(hit.len(), |k| hit[k].is_some());
        let pairs: Vec<(NetId, Activity)> = sc_kernel::map_range(hits.len(), |i| {
            let k = hits[i] as usize;
            let row = hit[k].unwrap_or(0);
            (
                nets.nets[k],
                Activity {
                    density: f64::from_bits(*self.density.get(row)),
                    prob: f64::from_bits(*self.prob.get(row)),
                    source: ActivitySource::Annotated,
                },
            )
        });
        let out: BTreeMap<NetId, Activity> = pairs.into_iter().collect();
        let mut stale = Fold::default();
        for (i, f) in found.iter().enumerate() {
            if !f {
                let i = u32::try_from(i).unwrap_or(u32::MAX);
                if stale.wants() {
                    stale.add(None, self.nets.get(i).to_string());
                } else {
                    stale.count += 1;
                }
            }
        }
        stale.first.clone_from(&stale.detail);
        let changed = (fingerprint(d, nets) != self.fingerprint()).then(|| Changed {
            nets_then: self.design_nets(),
            nets_now: nets.names.len() as u64,
        });
        Applied {
            nets: out,
            stale,
            changed,
        }
    }
}

/// The annotation applied to a design.
#[derive(Debug)]
pub struct Applied {
    /// The activity of each annotated net.
    pub nets: BTreeMap<NetId, Activity>,
    /// The rows of the annotation whose net the design does not have.
    pub stale: Fold,
    /// Set when the netlist is not the one of the read.
    pub changed: Option<Changed>,
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = SaifAnnotation {
        meta: r.strings("saif.meta.offsets", "saif.meta.bytes")?,
        num: r.column("saif.meta_num", Some::<u64>)?,
        nets: r.strings("saif.nets.offsets", "saif.nets.bytes")?,
        density: r.column("saif.density", |v: u64| {
            let f = f64::from_bits(v);
            (f.is_finite() && f >= 0.0).then_some(v)
        })?,
        prob: r.column("saif.prob", |v: u64| {
            let f = f64::from_bits(v);
            (0.0..=1.0).contains(&f).then_some(v)
        })?,
        ig: r.column("saif.ig", Some::<u64>)?,
        tg: r.column("saif.tg", Some::<u64>)?,
        txz: r.column("saif.txz", Some::<u64>)?,
    };
    if s.meta.len() != 4 {
        return Err(r.malformed("saif.meta.offsets", "not four texts"));
    }
    if s.num.len() != 3 {
        return Err(r.malformed("saif.meta_num", "not three values"));
    }
    r.same_len(&[
        ("saif.nets.offsets", s.nets.len()),
        ("saif.density", s.density.len()),
        ("saif.prob", s.prob.len()),
        ("saif.ig", s.ig.len()),
        ("saif.tg", s.tg.len()),
        ("saif.txz", s.txz.len()),
    ])?;
    Ok(Arc::new(s))
}

impl Extension for SaifAnnotation {
    fn def(&self) -> &'static ExtensionDef {
        &SAIF
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (meta_offsets, meta_bytes) =
            RawSection::strings("saif.meta.offsets", "saif.meta.bytes", &self.meta)?;
        let (nets_offsets, nets_bytes) =
            RawSection::strings("saif.nets.offsets", "saif.nets.bytes", &self.nets)?;
        Ok(vec![
            RawSection::pod("saif.density", ElemKind::U64, &self.density),
            RawSection::pod("saif.ig", ElemKind::U64, &self.ig),
            meta_bytes,
            meta_offsets,
            RawSection::pod("saif.meta_num", ElemKind::U64, &self.num),
            nets_bytes,
            nets_offsets,
            RawSection::pod("saif.prob", ElemKind::U64, &self.prob),
            RawSection::pod("saif.tg", ElemKind::U64, &self.tg),
            RawSection::pod("saif.txz", ElemKind::U64, &self.txz),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<SaifAnnotation>().is_some_and(|o| {
            self.meta.iter().eq(o.meta.iter())
                && self.num.iter().eq(o.num.iter())
                && self.nets.iter().eq(o.nets.iter())
                && self.density.iter().eq(o.density.iter())
                && self.prob.iter().eq(o.prob.iter())
                && self.ig.iter().eq(o.ig.iter())
                && self.tg.iter().eq(o.tg.iter())
                && self.txz.iter().eq(o.txz.iter())
        })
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
}

/// The name of net `i` of the top module as `power.report` writes it (`name` or `name[bit]`),
/// or `None` for a net that is dead or of another module.
#[must_use]
pub fn net_name(d: &Design, i: u32) -> Option<String> {
    if !*d.nets.alive.get(i) || Some(*d.nets.parent.get(i)) != d.top {
        return None;
    }
    Some(local_name(d, i))
}

/// `name` or `name[bit]` of net row `i`.
fn local_name(d: &Design, i: u32) -> String {
    let name = d.names.get(d.nets.name.get(i).raw()).to_string();
    let bit = *d.nets.bit.get(i);
    if bit == i32::MIN {
        name
    } else {
        format!("{name}[{bit}]")
    }
}

/// The nets of a design as a SAIF file names them: every live net of every module the top
/// reaches, with its hierarchical name (the prefix of the module, then `name` or `name[bit]`).
#[derive(Debug)]
pub struct DesignNets {
    /// The nets, in design order.
    pub nets: Vec<NetId>,
    /// The hierarchical name of each net.
    pub names: Vec<String>,
    /// The bytes of the module prefix at the start of each name.
    prefix_len: Vec<u32>,
    /// True for a bit of a bus.
    is_bit: Vec<bool>,
    /// True for a net whose name an earlier net has.
    shared: Vec<bool>,
    /// The position in `nets` of each design net row, `NONE` for a net not in `nets`.
    index: Vec<u32>,
    /// The path prefix of each module the top reaches (`""` for the top).
    prefix: Vec<Option<String>>,
}

impl DesignNets {
    /// The nets of `d`. Work: one parallel pass over the net rows, one parallel sort of the
    /// names and one pass of integers.
    ///
    /// # Errors
    /// `PWR0058` when a module has more than one instance.
    pub fn of(d: &Design) -> Result<Self, Diagnostic> {
        let prefix = sc_db::hier::module_prefixes(d).map_err(|s| {
            Diagnostic::new(
                SAIF_SHARED_MODULE,
                format!(
                    "the module `{}` is instantiated more than once ({} instances beyond the \
                     first; the first of them is `{}`), so its nets have no one hierarchical \
                     name. Run `design.uniquify` first",
                    s.module, s.count, s.inst
                ),
            )
        })?;
        let n = d.nets.len() as usize;
        let all: Vec<Option<(String, u32)>> = sc_kernel::map_range(n, |k| {
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            if !*d.nets.alive.get(k) {
                return None;
            }
            let p = prefix[d.nets.parent.get(k).index()].as_deref()?;
            Some((
                format!("{p}{}", local_name(d, k)),
                u32::try_from(p.len()).unwrap_or(u32::MAX),
            ))
        });
        let mut s = DesignNets {
            nets: Vec::new(),
            names: Vec::new(),
            prefix_len: Vec::new(),
            is_bit: Vec::new(),
            shared: Vec::new(),
            index: vec![NONE; n],
            prefix,
        };
        for (k, e) in all.into_iter().enumerate() {
            let Some((name, plen)) = e else { continue };
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            s.index[k as usize] = u32::try_from(s.nets.len()).unwrap_or(NONE);
            s.nets.push(NetId::new(k));
            s.is_bit.push(*d.nets.bit.get(k) != i32::MIN);
            s.prefix_len.push(plen);
            s.names.push(name);
        }
        s.shared = Keys::of(&s.names).repeats(s.names.len());
        Ok(s)
    }

    /// The number of nets.
    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// True when the design has no net below the top.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// The nets with a name that an earlier net has.
    #[must_use]
    pub fn shared_names(&self) -> usize {
        self.shared.iter().filter(|s| **s).count()
    }

    fn name_of(&self, net: NetId) -> Option<&str> {
        let i = *self.index.get(net.index())?;
        self.names.get(i as usize).map(String::as_str)
    }

    fn module_prefix(&self, m: sc_core::id::ModuleId) -> Option<&str> {
        self.prefix.get(m.index())?.as_deref()
    }
}

/// A sorted table of keys with a value each (the position of the key in its source), built with
/// the stable parallel sort, so equal keys keep their source order and the first of a run is
/// the first in the source.
struct Keys<'a> {
    v: Vec<(&'a str, u32)>,
}

impl<'a> Keys<'a> {
    fn of<S: AsRef<str> + Sync>(keys: &'a [S]) -> Self {
        let mut v: Vec<(&'a str, u32)> = sc_kernel::map_range(keys.len(), |i| {
            (keys[i].as_ref(), u32::try_from(i).unwrap_or(NONE))
        });
        sc_kernel::sort_by(&mut v, |a, b| a.0.cmp(b.0));
        Keys { v }
    }

    /// The first source position of `key`.
    fn get(&self, key: &str) -> Option<u32> {
        let i = self.v.partition_point(|e| e.0 < key);
        self.v.get(i).filter(|e| e.0 == key).map(|e| e.1)
    }

    /// A flag by source position: true for a key that an earlier position has.
    fn repeats(&self, len: usize) -> Vec<bool> {
        let mut out = vec![false; len];
        for w in self.v.windows(2) {
            if w[0].0 == w[1].0 {
                out[w[1].1 as usize] = true;
            }
        }
        out
    }
}

/// The supply nets of the design: a live net with a connected supply pin of a library cell and
/// no connected signal pin of a library cell. These are the nets `VDD` and `VSS` that a flow
/// adds, which are in no netlist file. The flag is true for a net with a power pin (a net that
/// has both kinds counts as a power net). Sorted by net.
///
/// Work: two parallel passes over the pin rows. The first collects the connected supply pins,
/// the second checks the signal pins on those nets only, so the lists are as long as the number
/// of connected supply pins and no larger than that.
#[must_use]
pub(crate) fn supply_nets(d: &Design) -> Vec<(NetId, bool)> {
    let Some(libs) = d.libs.as_deref() else {
        return Vec::new();
    };
    // `Some(true)` for a power pin, `Some(false)` for a ground pin, `None` for any other pin of
    // a library cell; `None` too for a pin of a module.
    let supply_of = |p: u32| -> Option<Option<bool>> {
        let inst = *d.pins.inst.get(p);
        let MasterRef::LibCell(lc) = *d.insts.master.get(inst.raw()) else {
            return None;
        };
        let name = &**d.names.get(d.pins.port.get(p).raw());
        let kind = libs
            .master(lc)
            .pins
            .iter()
            .find(|mp| mp.name == name)
            .and_then(|mp| match mp.use_ {
                sc_db::library::PinUse::Power => Some(true),
                sc_db::library::PinUse::Ground => Some(false),
                _ => None,
            });
        Some(kind)
    };
    let np = d.pins.len() as usize;
    let chunk = sc_kernel::GRAIN;
    let blocks = np.div_ceil(chunk);
    let live = |p: u32| -> Option<NetId> {
        if *d.pins.alive.get(p) && d.insts.is_alive(*d.pins.inst.get(p)) {
            *d.pins.net.get(p)
        } else {
            None
        }
    };
    let found: Vec<Vec<(u32, bool)>> = sc_kernel::map_range(blocks, |c| {
        let mut v = Vec::new();
        for p in c * chunk..((c + 1) * chunk).min(np) {
            let p = u32::try_from(p).unwrap_or(u32::MAX);
            if let Some(net) = live(p)
                && let Some(Some(power)) = supply_of(p)
            {
                v.push((net.raw(), power));
            }
        }
        v
    });
    let mut cand: Vec<(u32, bool)> = found.into_iter().flatten().collect();
    if cand.is_empty() {
        return Vec::new();
    }
    cand.sort_unstable();
    cand.dedup_by(|b, a| {
        // `a` is the earlier entry: a net with a power pin keeps `true`.
        a.0 == b.0 && {
            a.1 |= b.1;
            true
        }
    });
    let signal: Vec<Vec<u32>> = sc_kernel::map_range(blocks, |c| {
        let mut v = Vec::new();
        for p in c * chunk..((c + 1) * chunk).min(np) {
            let p = u32::try_from(p).unwrap_or(u32::MAX);
            if let Some(net) = live(p)
                && cand.binary_search_by_key(&net.raw(), |e| e.0).is_ok()
                && supply_of(p) == Some(None)
            {
                v.push(net.raw());
            }
        }
        v
    });
    let mut signal: Vec<u32> = signal.into_iter().flatten().collect();
    signal.sort_unstable();
    cand.into_iter()
        .filter(|(n, _)| signal.binary_search(n).is_err())
        .filter(|(n, _)| *d.nets.alive.get(*n))
        .map(|(n, power)| (NetId::new(n), power))
        .collect()
}

/// A fingerprint of the netlist: the hierarchical names of the nets and, for every live pin of
/// every live instance, its instance, the master of the instance (the name of the library cell
/// or of the module, so a swap of the master changes it, a resize too, as the power depends on
/// it), its name, its bit and the net it is on. It is the same at any thread count and the
/// same after a checkpoint or a compaction: it reads names only, and the chunks are cut over
/// the live pins in row order, not over the rows.
#[must_use]
pub fn fingerprint(d: &Design, nets: &DesignNets) -> String {
    let chunk = sc_kernel::GRAIN;
    let nn = nets.names.len();
    let a = sc_kernel::map_range(nn.div_ceil(chunk), |c| {
        let mut h = blake3::Hasher::new();
        for name in &nets.names[c * chunk..((c + 1) * chunk).min(nn)] {
            h.update(name.as_bytes());
            h.update(&[0]);
        }
        *h.finalize().as_bytes()
    });
    let live = sc_kernel::compact(d.pins.len() as usize, |p| {
        let p = u32::try_from(p).unwrap_or(u32::MAX);
        let inst = *d.pins.inst.get(p);
        *d.pins.alive.get(p)
            && d.insts.is_alive(inst)
            && nets
                .module_prefix(*d.insts.parent.get(inst.raw()))
                .is_some()
    });
    let b = sc_kernel::map_range(live.len().div_ceil(chunk), |c| {
        let mut h = blake3::Hasher::new();
        for &p in &live[c * chunk..((c + 1) * chunk).min(live.len())] {
            let inst = *d.pins.inst.get(p);
            let prefix = nets
                .module_prefix(*d.insts.parent.get(inst.raw()))
                .unwrap_or("");
            h.update(prefix.as_bytes());
            h.update(d.names.get(d.insts.name.get(inst.raw()).raw()).as_bytes());
            h.update(&[0]);
            match *d.insts.master.get(inst.raw()) {
                MasterRef::LibCell(lc) => {
                    h.update(b"c");
                    if let Some(libs) = d.libs.as_deref() {
                        h.update(libs.master(lc).name.as_bytes());
                    }
                }
                MasterRef::Module(m) => {
                    h.update(b"m");
                    h.update(d.names.get(d.modules.name.get(m.raw()).raw()).as_bytes());
                }
            }
            h.update(&[0]);
            h.update(d.names.get(d.pins.port.get(p).raw()).as_bytes());
            h.update(&[0]);
            h.update(
                &d.pins
                    .bit_of(PinId::new(p))
                    .unwrap_or(i32::MIN)
                    .to_le_bytes(),
            );
            let net = (*d.pins.net.get(p)).and_then(|n| nets.name_of(n));
            h.update(net.unwrap_or("-").as_bytes());
            h.update(&[0]);
        }
        *h.finalize().as_bytes()
    });
    let mut h = blake3::Hasher::new();
    h.update(&(nn as u64).to_le_bytes());
    h.update(&(live.len() as u64).to_le_bytes());
    for x in a.iter().chain(&b) {
        h.update(x);
    }
    h.finalize().as_bytes()[..16]
        .iter()
        .fold(String::with_capacity(32), |mut out, x| {
            let _ = write!(out, "{x:02x}");
            out
        })
}

/// The time unit of the file in femtoseconds. The reader resolves an absent `TIMESCALE` of a
/// backward file to the default of the annex (1 ns, note SAF0120); a forward file has none and
/// `annotate` has refused it by then, so the default only keeps the function total.
fn timescale_fs(h: &sc_saif::Header) -> u64 {
    h.timescale
        .unwrap_or(sc_saif::Timescale::DEFAULT)
        .femtoseconds()
}

/// The duration in ns of `duration` time units of `unit_fs` femtoseconds each.
#[allow(
    clippy::cast_precision_loss,
    reason = "a time unit is at most 10^17 fs; the value only needs a relative error of 1e-16"
)]
fn duration_ns(duration: f64, unit_fs: u64) -> f64 {
    duration * unit_fs as f64 / 1e6
}

/// The class of an entry of the file: the rule that matched it, or why it did not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Matched: the name as the design writes it.
    Name,
    /// Matched: the name with the divider of the file replaced.
    Divider,
    /// Matched: an entry in an instance, to a net whose name the design keeps flat (`a/b`).
    Flat,
    /// Matched: the name with the escapes of the file removed.
    Escape,
    /// Matched: `base[index]` found as bit `index` of the bus `base`.
    BusBit,
    /// Matched: a `PORT` entry of the scope instance or of a module instance, to the net of
    /// the port.
    Port,
    /// Matched: an entry that names an output pin of a cell of the netlist, to the net the pin
    /// drives.
    DriverPin,
    /// Not matched: the entry is not under the scope.
    Outside,
    /// Not matched: no net of the design has the name.
    NoNet,
    /// Not matched: a name inside a library cell of the netlist that is no pin of the cell.
    CellInternal,
    /// Not matched: an input pin of a cell of the netlist.
    InputPin,
    /// Not matched: an output pin of a cell of the netlist that drives no net.
    PinNoNet,
    /// Not used: a usable entry earlier in the walk owns the net, with the same values.
    DuplicateSame,
    /// Not used: a usable entry earlier in the walk owns the net, with other values.
    DuplicateDiff,
    /// Not used: `TC` without `T0` or `T1`.
    TcNoTimes,
    /// Not used: no `TC`.
    NoTc,
    /// Not used: `T0 + T1 + TX + TZ` is not the duration.
    Mismatch,
    /// Not used: no time at a known value.
    AllUnknown,
    /// Not used: a negative or not finite value.
    BadValue,
}

impl Class {
    /// Every class in report order.
    pub const ALL: [Class; 19] = [
        Class::Name,
        Class::Divider,
        Class::Flat,
        Class::Escape,
        Class::BusBit,
        Class::Port,
        Class::DriverPin,
        Class::Outside,
        Class::NoNet,
        Class::CellInternal,
        Class::InputPin,
        Class::PinNoNet,
        Class::DuplicateSame,
        Class::DuplicateDiff,
        Class::TcNoTimes,
        Class::NoTc,
        Class::Mismatch,
        Class::AllUnknown,
        Class::BadValue,
    ];

    /// The name of the class as the list file writes it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Class::Name => "matched:name",
            Class::Divider => "matched:divider",
            Class::Flat => "matched:flat",
            Class::Escape => "matched:escape",
            Class::BusBit => "matched:bus_bit",
            Class::Port => "matched:port",
            Class::DriverPin => "matched:driver_pin",
            Class::Outside => "outside_scope",
            Class::NoNet => "no_net",
            Class::CellInternal => "cell_internal",
            Class::InputPin => "input_pin",
            Class::PinNoNet => "pin_no_net",
            Class::DuplicateSame => "duplicate_same",
            Class::DuplicateDiff => "duplicate",
            Class::TcNoTimes => "tc_without_times",
            Class::NoTc => "no_tc",
            Class::Mismatch => "duration_mismatch",
            Class::AllUnknown => "all_unknown",
            Class::BadValue => "bad_value",
        }
    }

    /// True for a class of a matched entry (the entry gives activity).
    #[must_use]
    pub fn is_matched(self) -> bool {
        matches!(
            self,
            Class::Name
                | Class::Divider
                | Class::Flat
                | Class::Escape
                | Class::BusBit
                | Class::Port
                | Class::DriverPin
        )
    }
}

/// A thing the matched entries have besides their class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    /// `TX` or `TZ` time: the entry is used, the time is left out of the probability.
    UnknownTime,
    /// `TB`: not used.
    Tb,
    /// `IK`: not used.
    Ik,
    /// State-dependent toggle attributes of a port: not used.
    StateToggles,
    /// Path-dependent toggle attributes of a port: not used.
    PathToggles,
}

impl Flag {
    /// Every flag in report order.
    pub const ALL: [Flag; 5] = [
        Flag::UnknownTime,
        Flag::Tb,
        Flag::Ik,
        Flag::StateToggles,
        Flag::PathToggles,
    ];
}

/// A count and the first names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fold {
    /// How many.
    pub count: u64,
    /// The first names, at most [`FIRST`], in file or design order. Until the names are read
    /// again, an entry holds its position in the file in `seq`.
    pub first: Vec<String>,
    seq: Vec<Option<usize>>,
    detail: Vec<String>,
}

impl Fold {
    /// True while the fold still keeps names: a caller builds the name only then.
    fn wants(&self) -> bool {
        self.seq.len() < FIRST
    }

    fn add(&mut self, seq: Option<usize>, detail: String) {
        self.count += 1;
        if self.wants() {
            self.seq.push(seq);
            self.detail.push(detail);
        }
    }

    /// The names with the count: `3 (a, b, c)`.
    #[must_use]
    pub fn shown(&self) -> String {
        if self.first.is_empty() {
            return self.count.to_string();
        }
        let more = if usize::try_from(self.count).map_or(true, |c| c > self.first.len()) {
            ", ..."
        } else {
            ""
        };
        format!("{} ({}{more})", self.count, self.first.join(", "))
    }
}

/// The class of a net of the design.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetClassKind {
    /// A usable entry gave it activity.
    Annotated,
    /// It has no usable entry, and a module boundary joins it to an annotated net.
    Joined,
    /// Its entries are not used (an unusable class): it takes propagation.
    Unusable,
    /// No entry names it: it takes propagation from the annotated nets.
    NoEntry,
    /// Its name is the name of an earlier net: no entry can be given to it.
    SharedName,
    /// A supply net: a supply pin of a cell is on it and no signal pin is. It has no activity.
    Supply,
}

/// What [`annotate`] found.
#[derive(Debug)]
pub struct Report {
    /// The entries of the file, in and out of the scope.
    pub entries: u64,
    classes: Vec<Fold>,
    flags: Vec<Fold>,
    /// The nets of the design (every module below the top).
    pub nets: u64,
    /// The nets with a usable entry.
    pub annotated: u64,
    /// The nets with no usable entry that a module boundary joins to an annotated net.
    pub joined: Fold,
    /// The nets whose entries are all unusable.
    pub unusable: Fold,
    /// The nets without an entry, with the first names.
    pub no_entry: Fold,
    /// The nets that share a name with an earlier net.
    pub shared_name: Fold,
    /// The supply nets: they need no entry and are not in the share.
    pub supply: Fold,
    /// The instance pins on the nets of the design.
    pub pins: u64,
    /// The instance pins on annotated or joined nets.
    pub annotated_pins: u64,
    /// The sum of `IG` over the annotated nets.
    pub ig_total: f64,
    /// The sum of `TG` over the annotated nets.
    pub tg_total: f64,
    /// The sum of `TX` and `TZ` time over the annotated nets, in ns.
    pub txz_total_ns: f64,
    /// The duration of the file in ns.
    pub duration_ns: f64,
}

impl Report {
    /// The count and first names of a class.
    #[must_use]
    pub fn class(&self, c: Class) -> &Fold {
        &self.classes[c as usize]
    }

    /// The count and first names of a flag, over the entries that give activity.
    #[must_use]
    pub fn flag(&self, f: Flag) -> &Fold {
        &self.flags[f as usize]
    }

    /// The nets that take measured activity: annotated and joined.
    #[must_use]
    pub fn covered(&self) -> u64 {
        self.annotated + self.joined.count
    }

    /// The share of the nets that are annotated or joined to an annotated net, 1 for a design
    /// without nets. The supply nets are not counted: no entry can name them.
    #[must_use]
    pub fn net_share(&self) -> f64 {
        share(self.covered(), self.nets - self.supply.count)
    }

    /// The share of the instance pins that sit on annotated nets, 1 without pins.
    #[must_use]
    pub fn pin_share(&self) -> f64 {
        share(self.annotated_pins, self.pins)
    }

    /// True when every entry and every net is in a class: the counts add up.
    #[must_use]
    pub fn adds_up(&self) -> bool {
        let entries: u64 = self.classes.iter().map(|f| f.count).sum();
        entries == self.entries
            && self.annotated
                + self.joined.count
                + self.unusable.count
                + self.no_entry.count
                + self.shared_name.count
                + self.supply.count
                == self.nets
    }

    /// The entries under the scope by class, with the first names, for a message.
    fn summary(&self) -> String {
        Class::ALL
            .iter()
            .filter(|c| **c != Class::Outside && self.class(**c).count > 0)
            .map(|c| format!("{} {}", c.name(), self.class(*c).shown()))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "counts of nets are far below 2^52"
)]
fn share(part: u64, total: u64) -> f64 {
    if total == 0 {
        1.0
    } else {
        part as f64 / total as f64
    }
}

/// The result of [`annotate`].
#[derive(Debug)]
pub struct Matched {
    /// The activity to store.
    pub annotation: SaifAnnotation,
    /// The counts and names.
    pub report: Report,
    /// One line for each entry and net, when asked: the entry or net, its class, its detail.
    pub list: Vec<String>,
}

/// The measured values of a usable entry.
#[derive(Clone, Copy, Debug)]
struct Measured {
    density: f64,
    prob: f64,
    ig: f64,
    tg: f64,
    txz: f64,
}

/// The values of an entry, or the class that says why it has none.
fn measure(a: &SaifActivity, duration: f64, dur_ns: f64) -> Result<Measured, Class> {
    let all = [a.t0(), a.t1(), a.tx(), a.tz(), a.tc(), a.ig(), a.tg()];
    if all.iter().flatten().any(|v| !v.is_finite() || *v < 0.0) {
        return Err(Class::BadValue);
    }
    let Some(tc) = a.tc() else {
        return Err(Class::NoTc);
    };
    let (Some(t0), Some(t1)) = (a.t0(), a.t1()) else {
        return Err(Class::TcNoTimes);
    };
    let txz = a.tx().unwrap_or(0.0) + a.tz().unwrap_or(0.0);
    let sum = t0 + t1 + txz;
    if (sum - duration).abs() > 1e-6 * duration.max(1.0) {
        return Err(Class::Mismatch);
    }
    let known = t0 + t1;
    if known <= 0.0 {
        return Err(Class::AllUnknown);
    }
    Ok(Measured {
        density: tc / dur_ns,
        prob: t1 / known,
        ig: a.ig().unwrap_or(0.0),
        tg: a.tg().unwrap_or(0.0),
        txz,
    })
}

/// An instance of the file, with what its entries need.
struct Inst<'a> {
    tree: &'a Instance,
    /// The path from the top as the file spells it.
    scope: String,
    /// The instance is the scope or below it.
    under: bool,
    /// The path below the scope as the design writes it (escapes removed, `/` between names).
    rel_path: String,
    /// The path below the scope has a backslash.
    esc: bool,
    /// The position in the file of the first entry.
    seq0: usize,
}

impl Inst<'_> {
    fn len(&self) -> usize {
        self.tree.nets.len() + self.tree.ports.len()
    }
}

/// Appends the instance to `out`, with `scope` and `norm` its path in the file and normalised
/// forms.
fn push_inst<'a>(
    out: &mut Vec<Inst<'a>>,
    inst: &'a Instance,
    scope: &str,
    norm: &str,
    seq: &mut usize,
    at: (&str, usize, char),
) {
    let (scope_norm, scope_segments, divider) = at;
    let under = scope_norm.is_empty()
        || norm == scope_norm
        || (norm.starts_with(scope_norm) && norm.as_bytes().get(scope_norm.len()) == Some(&b'/'));
    let rel = if scope_norm.is_empty() {
        norm
    } else {
        norm.get(scope_norm.len() + 1..).unwrap_or("")
    };
    let (rel_path, esc) = if under {
        (
            names::decode(rel),
            names::segments(scope, divider)
                .skip(scope_segments)
                .any(|s| s.contains('\\')),
        )
    } else {
        (String::new(), false)
    };
    let seq0 = *seq;
    *seq += inst.nets.len() + inst.ports.len();
    out.push(Inst {
        tree: inst,
        scope: scope.to_owned(),
        under,
        rel_path,
        esc,
        seq0,
    });
}

/// The instances of the file in the order of the walk of the reader, with the position of
/// their first entry. The walk is iterative, so a deep tree cannot overflow the stack.
fn instances<'a>(
    saif: &'a Saif,
    divider: char,
    scope_norm: &str,
    scope_segments: usize,
) -> Vec<Inst<'a>> {
    let Content::Backward(top) = &saif.content else {
        return Vec::new();
    };
    let at = (scope_norm, scope_segments, divider);
    let mut out: Vec<Inst<'a>> = Vec::new();
    let mut seq = 0_usize;
    let mut scope = String::new();
    let mut norm = String::new();
    // (instance, next child, scope length, normalised scope length) of the path above it.
    let mut stack: Vec<(&Instance, usize, usize, usize)> = Vec::new();
    let enter = |inst: &Instance, scope: &mut String, norm: &mut String| {
        if !scope.is_empty() {
            scope.push(divider);
        }
        scope.push_str(&inst.path);
        names::push_normalised(norm, &inst.path, divider);
    };
    let mut top_next = 0;
    loop {
        let Some(&(inst, next, ..)) = stack.last() else {
            let Some(inst) = top.get(top_next) else {
                return out;
            };
            top_next += 1;
            scope.clear();
            norm.clear();
            enter(inst, &mut scope, &mut norm);
            push_inst(&mut out, inst, &scope, &norm, &mut seq, at);
            stack.push((inst, 0, 0, 0));
            continue;
        };
        if let Some(child) = inst.children.get(next) {
            if let Some(f) = stack.last_mut() {
                f.1 += 1;
            }
            let (sl, nl) = (scope.len(), norm.len());
            enter(child, &mut scope, &mut norm);
            push_inst(&mut out, child, &scope, &norm, &mut seq, at);
            stack.push((child, 0, sl, nl));
        } else {
            let (_, _, sl, nl) = stack.pop().unwrap_or((inst, 0, 0, 0));
            if !stack.is_empty() {
                scope.truncate(sl);
                norm.truncate(nl);
            }
        }
    }
}

/// What the match of one entry found.
enum Found {
    /// A net of the design, by the rule of the class.
    Net(u32, Class),
    /// No net: the class says why.
    No(Class),
}

/// The result for one entry.
#[derive(Clone, Copy)]
struct Out {
    class: Class,
    /// The net the entry reached, in [`DesignNets`] order, or `NONE`.
    net: u32,
    /// The values, when the entry is usable.
    m: Option<Measured>,
    /// `TB` (1), `IK` (2), state toggles (4), path toggles (8).
    flags: u8,
}

/// A run of the entries of one instance: entries `start..end`, the nets first.
struct Task {
    inst: usize,
    start: usize,
    end: usize,
}

/// The lookups over the nets of the design and the constants of the file.
struct Matcher<'a> {
    d: &'a Design,
    nets: &'a DesignNets,
    by_name: Keys<'a>,
    ports: Keys<'a>,
    /// The net (in [`DesignNets`] order) of each port key, by position of the key.
    port_net: &'a [u32],
    /// The leaf instances by path, with their row.
    insts: Keys<'a>,
    inst_row: &'a [u32],
    divider: char,
    duration: f64,
    dur_ns: f64,
}

impl Matcher<'_> {
    /// The name as the design writes it (`names::decode` of the normalised form), and the
    /// canonical `base[index]` form of a bus bit, with the instance path in front.
    fn key(inst: &Inst<'_>, local: &str, divider: char) -> String {
        let ld: Cow<'_, str> = if divider == '/' && !local.contains('\\') {
            Cow::Borrowed(local)
        } else {
            Cow::Owned(names::decode(&names::normalised(local, divider)))
        };
        if inst.rel_path.is_empty() {
            ld.into_owned()
        } else {
            format!("{}/{ld}", inst.rel_path)
        }
    }

    /// `base[index]` of a name that ends in a bus bit, in the form of the design: the instance
    /// path, the other segments of the name, the decoded base and the index without zeros.
    fn bus_key(inst: &Inst<'_>, local: &str, divider: char) -> Option<String> {
        let ln = names::normalised(local, divider);
        let bb = names::bus_bit(&ln, '/')?;
        let last = names::segments(&ln, '/').last()?;
        let head = names::decode(&ln[..ln.len() - last.len()]);
        let sep = if inst.rel_path.is_empty() { "" } else { "/" };
        Some(format!(
            "{}{sep}{head}{}[{}]",
            inst.rel_path, bb.base, bb.index
        ))
    }

    /// The class of the rule that matched a `NET` entry by its name.
    fn name_label(&self, inst: &Inst<'_>, local: &str, net: u32) -> Class {
        let escape = inst.esc || local.contains('\\');
        let split = self.divider != '/'
            && (!inst.rel_path.is_empty() || names::segments(local, self.divider).nth(1).is_some());
        if escape {
            Class::Escape
        } else if split {
            Class::Divider
        } else if !inst.rel_path.is_empty()
            && self.nets.prefix_len[net as usize] as usize != inst.rel_path.len() + 1
        {
            Class::Flat
        } else {
            Class::Name
        }
    }

    /// Whether an instance above `rel_path` (the path below the scope) is a library cell of the
    /// netlist: the entries of an instance below a cell are inside the cell, whatever the depth.
    fn below_cell(&self, rel_path: &str) -> bool {
        rel_path
            .match_indices('/')
            .any(|(at, _)| self.insts.get(&rel_path[..at]).is_some())
    }

    /// A name in or below a library cell of the netlist: an output pin of the cell gives its
    /// net; any other name inside the cell is a cell internal.
    fn pin(&self, inst: &Inst<'_>, local: &str) -> Found {
        let Some(row) = self
            .insts
            .get(&inst.rel_path)
            .map(|k| self.inst_row[k as usize])
        else {
            return Found::No(if self.below_cell(&inst.rel_path) {
                Class::CellInternal
            } else {
                Class::NoNet
            });
        };
        let ld = names::decode(&names::normalised(local, self.divider));
        let MasterRef::LibCell(lc) = *self.d.insts.master.get(row) else {
            return Found::No(Class::NoNet);
        };
        // A library cell instance has a library, so this is not reached; a design with no
        // library has no cell instance in `insts`.
        let Some(libs) = self.d.libs.as_deref() else {
            return Found::No(Class::NoNet);
        };
        let Some(mp) = libs.master(lc).pins.iter().find(|p| p.name == ld) else {
            return Found::No(Class::CellInternal);
        };
        match mp.direction {
            PinDirection::Input => Found::No(Class::InputPin),
            PinDirection::Internal => Found::No(Class::CellInternal),
            PinDirection::Output | PinDirection::Inout => {
                let net = self
                    .d
                    .pins_of(InstId::new(row))
                    .into_iter()
                    .find(|p| **self.d.names.get(self.d.pins.port.get(p.raw()).raw()) == ld)
                    .and_then(|p| *self.d.pins.net.get(p.raw()))
                    .map(|n| self.nets.index[n.index()])
                    .filter(|&i| i != NONE);
                net.map_or(Found::No(Class::PinNoNet), |i| {
                    Found::Net(i, Class::DriverPin)
                })
            }
        }
    }

    fn find(&self, kind: EntryKind, inst: &Inst<'_>, local: &str) -> Found {
        let key = Self::key(inst, local, self.divider);
        let bus = || Self::bus_key(inst, local, self.divider);
        match kind {
            EntryKind::Net => {
                if let Some(i) = self.by_name.get(&key) {
                    return Found::Net(i, self.name_label(inst, local, i));
                }
                if let Some(i) = bus()
                    .and_then(|b| self.by_name.get(&b))
                    .filter(|&i| self.nets.is_bit[i as usize])
                {
                    return Found::Net(i, Class::BusBit);
                }
            }
            EntryKind::Port => {
                if let Some(k) = self
                    .ports
                    .get(&key)
                    .or_else(|| bus().and_then(|b| self.ports.get(&b)))
                {
                    return Found::Net(self.port_net[k as usize], Class::Port);
                }
            }
        }
        if inst.rel_path.is_empty() {
            Found::No(Class::NoNet)
        } else {
            self.pin(inst, local)
        }
    }

    /// The results of the entries of one task.
    fn task(&self, insts: &[Inst<'_>], t: &Task) -> Vec<Out> {
        let inst = &insts[t.inst];
        let nn = inst.tree.nets.len();
        (t.start..t.end)
            .map(|i| {
                let plain = |class| Out {
                    class,
                    net: NONE,
                    m: None,
                    flags: 0,
                };
                if !inst.under {
                    return plain(Class::Outside);
                }
                let (kind, local, act, toggles) = if i < nn {
                    let n = &inst.tree.nets[i];
                    (EntryKind::Net, &*n.name, n.activity, 0)
                } else {
                    let p = &inst.tree.ports[i - nn];
                    let t = u8::from(!p.cond.is_empty()) | (u8::from(!p.paths.is_empty()) << 1);
                    (EntryKind::Port, &*p.name, p.activity, t)
                };
                match self.find(kind, inst, local) {
                    Found::No(class) => plain(class),
                    Found::Net(net, rule) => match measure(&act, self.duration, self.dur_ns) {
                        Ok(m) => Out {
                            class: rule,
                            net,
                            m: Some(m),
                            flags: u8::from(act.tb().is_some())
                                | (u8::from(act.ik().is_some()) << 1)
                                | (toggles << 2),
                        },
                        Err(why) => Out {
                            class: why,
                            net,
                            m: None,
                            flags: 0,
                        },
                    },
                }
            })
            .collect()
    }
}

/// The name of entry `seq` of the file as the file spells it.
fn file_name(insts: &[Inst<'_>], seq: usize, divider: char) -> String {
    let k = insts.partition_point(|i| i.seq0 <= seq).saturating_sub(1);
    let i = &insts[k];
    let at = seq - i.seq0;
    let nn = i.tree.nets.len();
    let local = if at < nn {
        &*i.tree.nets[at].name
    } else {
        &*i.tree.ports[at - nn].name
    };
    format!("{}{divider}{local}", i.scope)
}

/// Matches the entries of `saif` under `scope` to the nets of the design `d`.
///
/// `file` is the name of the file, kept in the annotation. `want_list` asks for the lines of
/// every entry and net in [`Matched::list`].
///
/// # Errors
/// `PWR0047` for a file that is not a backward file, `PWR0046` for a header without a positive
/// `DURATION`, `PWR0048` when no entry is under the scope, `PWR0058` for a design with a module
/// of two instances.
#[allow(
    clippy::too_many_lines,
    reason = "the tables, the tasks, the owners, the folds and the names, in the order they happen"
)]
pub fn annotate(
    saif: &Saif,
    scope: &str,
    file: &str,
    d: &Design,
    want_list: bool,
) -> Result<Matched, Diagnostic> {
    if saif.kind != Kind::Backward || !matches!(saif.content, Content::Backward(_)) {
        return Err(Diagnostic::new(
            SAIF_NOT_BACKWARD,
            format!(
                "{file} is not a backward SAIF file, so it holds no activity (the header's \
                 direction is `{}`)",
                saif.header.direction
            ),
        ));
    }
    let duration = match saif.header.duration {
        Some(v) if v.is_finite() && v > 0.0 => v,
        other => {
            return Err(Diagnostic::new(
                SAIF_NO_DURATION,
                format!(
                    "{file} has a DURATION of {}, which is not above 0, so no toggle count can \
                     become a density",
                    other.map_or_else(|| "none".to_owned(), |v| v.to_string())
                ),
            ));
        }
    };
    let divider = saif.header.divider;
    let unit_fs = timescale_fs(&saif.header);
    let dur_ns = duration_ns(duration, unit_fs);
    let scope_norm = names::normalised(scope, divider);
    let scope_segments = if scope.is_empty() {
        0
    } else {
        names::segments(scope, divider).count()
    };

    // The instances of the file: one serial walk, one step per instance.
    let insts = instances(saif, divider, &scope_norm, scope_segments);
    let entries: usize = insts.iter().map(Inst::len).sum();
    if !insts.iter().any(|i| i.under && i.len() > 0) {
        let mut tops: Vec<&str> = Vec::new();
        for i in insts.iter().filter(|i| i.len() > 0) {
            if tops.len() < FIRST && !tops.contains(&i.scope.as_str()) {
                tops.push(&i.scope);
            }
        }
        let seen = if tops.is_empty() {
            "the file has no net or port entry".to_owned()
        } else {
            format!("the instances of the file include: {}", tops.join(", "))
        };
        return Err(Diagnostic::new(
            SAIF_SCOPE_EMPTY,
            format!(
                "no entry of {file} is under the scope `{scope}`; {seen}. Give the instance \
                 path of the file that is the top of the netlist, in the divider of the file"
            ),
        ));
    }

    // The nets and the lookups over them, built in parallel.
    let nets = DesignNets::of(d)?;
    let (port_keys, port_net): (Vec<String>, Vec<u32>) =
        sc_kernel::map_range(d.ports.len() as usize, |p| {
            let p = u32::try_from(p).unwrap_or(u32::MAX);
            let id = sc_core::id::PortId::new(p);
            if !d.ports.is_alive(id) {
                return None;
            }
            let prefix = nets.module_prefix(*d.ports.module.get(p))?;
            let net = d.ports.net_of(id)?;
            let i = nets.index[net.index()];
            (i != NONE).then(|| (format!("{prefix}{}", d.port_names(p).0), i))
        })
        .into_iter()
        .flatten()
        .unzip();
    let (inst_keys, inst_row): (Vec<String>, Vec<u32>) =
        sc_kernel::map_range(d.insts.len() as usize, |i| {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            if !d.insts.is_alive(InstId::new(i))
                || !matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
            {
                return None;
            }
            let prefix = nets.module_prefix(*d.insts.parent.get(i))?;
            Some((
                format!("{prefix}{}", d.names.get(d.insts.name.get(i).raw())),
                i,
            ))
        })
        .into_iter()
        .flatten()
        .unzip();
    let matcher = Matcher {
        d,
        nets: &nets,
        by_name: Keys::of(&nets.names),
        ports: Keys::of(&port_keys),
        port_net: &port_net,
        insts: Keys::of(&inst_keys),
        inst_row: &inst_row,
        divider,
        duration,
        dur_ns,
    };

    // The tasks, in file order, and their results, in parallel.
    let mut tasks: Vec<Task> = Vec::new();
    for (k, i) in insts.iter().enumerate() {
        let mut start = 0;
        while start < i.len() {
            let end = (start + CHUNK).min(i.len());
            tasks.push(Task {
                inst: k,
                start,
                end,
            });
            start = end;
        }
    }
    let mut outs: Vec<Out> = Vec::with_capacity(entries);
    for chunk in sc_kernel::map_range(tasks.len(), |t| matcher.task(&insts, &tasks[t])) {
        outs.extend(chunk);
    }

    // The owner of each net: the first usable entry of the walk; the folds of the counts.
    let n_nets = nets.len();
    let mut owner_row = vec![NONE; n_nets];
    let mut touched = vec![false; n_nets];
    let mut rows: Vec<(u32, Measured)> = Vec::new();
    let mut classes: Vec<Fold> = vec![Fold::default(); Class::ALL.len()];
    let mut flags: Vec<Fold> = vec![Fold::default(); Flag::ALL.len()];
    let (mut ig_total, mut tg_total, mut txz_total) = (0.0, 0.0, 0.0);
    for (seq, o) in outs.iter_mut().enumerate() {
        let mut detail = String::new();
        if o.net != NONE {
            let n = o.net as usize;
            touched[n] = true;
            if let Some(m) = o.m {
                if owner_row[n] == NONE {
                    owner_row[n] = u32::try_from(rows.len()).unwrap_or(NONE);
                    rows.push((o.net, m));
                } else {
                    let w = rows[owner_row[n] as usize].1;
                    let same = w.density.to_bits() == m.density.to_bits()
                        && w.prob.to_bits() == m.prob.to_bits();
                    o.class = if same {
                        Class::DuplicateSame
                    } else {
                        Class::DuplicateDiff
                    };
                    if !same && classes[o.class as usize].wants() {
                        detail = format!(
                            " (net `{}`, density {} against {})",
                            nets.names[n], m.density, w.density
                        );
                    }
                }
            }
        }
        let f = &mut classes[o.class as usize];
        if f.wants() {
            if detail.is_empty() && o.net != NONE {
                detail = if o.class.is_matched() {
                    format!(" as `{}`", nets.names[o.net as usize])
                } else {
                    format!(" (net `{}`)", nets.names[o.net as usize])
                };
            }
            f.add(Some(seq), detail);
        } else {
            f.count += 1;
        }
        if let (true, Some(m)) = (o.class.is_matched(), o.m) {
            ig_total += m.ig;
            tg_total += m.tg;
            txz_total += duration_ns(m.txz, unit_fs);
            let on = [
                (m.txz > 0.0, Flag::UnknownTime),
                (o.flags & 1 != 0, Flag::Tb),
                (o.flags & 2 != 0, Flag::Ik),
                (o.flags & 4 != 0, Flag::StateToggles),
                (o.flags & 8 != 0, Flag::PathToggles),
            ];
            for (is, flag) in on {
                if is {
                    let f = &mut flags[flag as usize];
                    if f.wants() {
                        f.add(Some(seq), String::new());
                    } else {
                        f.count += 1;
                    }
                }
            }
        }
    }
    // The rows in design order of the nets.
    sc_kernel::sort_by_key(&mut rows, |(n, _)| *n);
    let mut ann_row = vec![NONE; n_nets];
    for (k, (n, _)) in rows.iter().enumerate() {
        ann_row[*n as usize] = u32::try_from(k).unwrap_or(NONE);
    }

    // The nets joined across module boundaries to an annotated net.
    let hierarchical = nets.prefix.iter().flatten().count() > 1;
    let joined_flat: Vec<u32> = if hierarchical {
        let mut classes = sc_db::hier::join_nets(d, &nets.prefix);
        nets.nets.iter().map(|n| classes.find(n.raw())).collect()
    } else {
        Vec::new()
    };
    let mut flat_annotated = vec![
        false;
        if hierarchical {
            d.nets.len() as usize
        } else {
            0
        }
    ];
    if hierarchical {
        for (n, _) in &rows {
            flat_annotated[joined_flat[*n as usize] as usize] = true;
        }
    }
    let is_supply: Vec<bool> = {
        let mut v = vec![false; n_nets];
        for (net, _) in supply_nets(d) {
            if let Some(&k) = nets.index.get(net.index()).filter(|&&k| k != NONE) {
                v[k as usize] = true;
            }
        }
        v
    };
    let tag: Vec<NetClassKind> = sc_kernel::map_range(n_nets, |n| {
        if nets.shared[n] {
            NetClassKind::SharedName
        } else if ann_row[n] != NONE {
            NetClassKind::Annotated
        } else if hierarchical && flat_annotated[joined_flat[n] as usize] {
            NetClassKind::Joined
        } else if is_supply[n] {
            NetClassKind::Supply
        } else if touched[n] {
            NetClassKind::Unusable
        } else {
            NetClassKind::NoEntry
        }
    });
    let (mut joined, mut unusable, mut no_entry, mut shared_name, mut supply) = (
        Fold::default(),
        Fold::default(),
        Fold::default(),
        Fold::default(),
        Fold::default(),
    );
    for (n, t) in tag.iter().enumerate() {
        let f = match t {
            NetClassKind::Annotated => continue,
            NetClassKind::Joined => &mut joined,
            NetClassKind::Unusable => &mut unusable,
            NetClassKind::NoEntry => &mut no_entry,
            NetClassKind::SharedName => &mut shared_name,
            NetClassKind::Supply => &mut supply,
        };
        if f.wants() {
            f.add(None, nets.names[n].clone());
        } else {
            f.count += 1;
        }
    }
    let covered = |n: u32| {
        matches!(
            tag[n as usize],
            NetClassKind::Annotated | NetClassKind::Joined
        )
    };

    // The pins on the nets of the design and on the covered ones, in parallel by chunk.
    let n_pins = d.pins.len() as usize;
    let chunk = sc_kernel::GRAIN;
    let counted = sc_kernel::map_range(n_pins.div_ceil(chunk), |c| {
        let (mut all, mut on) = (0_u64, 0_u64);
        for p in c * chunk..((c + 1) * chunk).min(n_pins) {
            let p = u32::try_from(p).unwrap_or(u32::MAX);
            if !*d.pins.alive.get(p) {
                continue;
            }
            let Some(net) = *d.pins.net.get(p) else {
                continue;
            };
            let k = nets.index[net.index()];
            if k != NONE && !is_supply[k as usize] {
                all += 1;
                on += u64::from(covered(k));
            }
        }
        (all, on)
    });
    let (pins, annotated_pins) = counted
        .into_iter()
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));

    // The names of the entries: the first of each class, built from the tree of the file.
    for f in classes.iter_mut().chain(flags.iter_mut()) {
        f.first = f
            .seq
            .iter()
            .zip(&f.detail)
            .map(|(s, detail)| {
                format!(
                    "{}{detail}",
                    s.map_or_else(String::new, |s| file_name(&insts, s, divider))
                )
            })
            .collect();
    }
    for f in [
        &mut joined,
        &mut unusable,
        &mut no_entry,
        &mut shared_name,
        &mut supply,
    ] {
        f.first.clone_from(&f.detail);
    }

    // The list of every entry and net, in parallel by task and by chunk of nets.
    let mut list: Vec<String> = Vec::new();
    if want_list {
        let lines = sc_kernel::map_range(tasks.len(), |t| {
            let t = &tasks[t];
            let i = &insts[t.inst];
            (t.start..t.end)
                .map(|at| {
                    let seq = i.seq0 + at;
                    let o = &outs[seq];
                    let net = if o.net == NONE {
                        ""
                    } else {
                        nets.names[o.net as usize].as_str()
                    };
                    format!(
                        "entry\t{}\t{}\t{net}",
                        file_name(&insts, seq, divider),
                        o.class.name()
                    )
                })
                .collect::<Vec<_>>()
        });
        list.extend(lines.into_iter().flatten());
        let net_lines = sc_kernel::map_range(n_nets.div_ceil(chunk), |c| {
            (c * chunk..((c + 1) * chunk).min(n_nets))
                .map(|n| {
                    let name = &nets.names[n];
                    match tag[n] {
                        NetClassKind::Annotated => {
                            let m = &rows[ann_row[n] as usize].1;
                            format!(
                                "net\t{name}\tannotated\t{}\t{}\t{}\t{}\t{}",
                                m.density,
                                m.prob,
                                m.ig,
                                m.tg,
                                duration_ns(m.txz, unit_fs)
                            )
                        }
                        NetClassKind::Joined => format!("net\t{name}\tjoined"),
                        NetClassKind::Unusable => format!("net\t{name}\tunusable"),
                        NetClassKind::NoEntry => format!("net\t{name}\tno_entry"),
                        NetClassKind::SharedName => format!("net\t{name}\tshared_name"),
                        NetClassKind::Supply => format!("net\t{name}\tsupply"),
                    }
                })
                .collect::<Vec<_>>()
        });
        list.extend(net_lines.into_iter().flatten());
    }

    let row_list: Vec<Row> = sc_kernel::map_range(rows.len(), |k| {
        let (n, m) = &rows[k];
        Row {
            net: nets.names[*n as usize].clone(),
            density: m.density,
            prob: m.prob,
            ig: m.ig,
            tg: m.tg,
            txz: m.txz,
        }
    });
    let annotation = SaifAnnotation::new(
        &AnnotationSource {
            file,
            scope,
            design: saif.header.design.as_deref().unwrap_or(""),
            fingerprint: &fingerprint(d, &nets),
            duration,
            unit_fs,
            design_nets: n_nets as u64,
        },
        &row_list,
    );
    let report = Report {
        entries: entries as u64,
        classes,
        flags,
        nets: n_nets as u64,
        annotated: row_list.len() as u64,
        joined,
        unusable,
        no_entry,
        shared_name,
        supply,
        pins,
        annotated_pins,
        ig_total,
        tg_total,
        txz_total_ns: txz_total,
        duration_ns: dur_ns,
    };
    debug_assert!(report.adds_up(), "the counts of the SAIF match add up");
    Ok(Matched {
        annotation,
        report,
        list,
    })
}

/// The refusal of a read that gives activity to no net or whose annotated share of the nets is
/// below `min`, and the warning for a low share when there is no minimum.
///
/// # Errors
/// `PWR0056` when no net is annotated, `PWR0045` when the share is below `min`.
pub fn check_share(
    report: &Report,
    file: &str,
    scope: &str,
    min: Option<f64>,
) -> Result<Option<Diagnostic>, Diagnostic> {
    if report.annotated == 0 {
        let under = report.entries - report.class(Class::Outside).count;
        return Err(Diagnostic::new(
            SAIF_NONE_ANNOTATED,
            format!(
                "no entry of {file} gives activity to a net of the design at the scope \
                 `{scope}`; the {under} entries under the scope by class: {}",
                report.summary()
            ),
        ));
    }
    let text = format!(
        "{} of {} nets ({:.1} percent) are annotated",
        report.covered(),
        report.nets - report.supply.count,
        100.0 * report.net_share()
    );
    match min {
        Some(min) if report.net_share() < min => Err(Diagnostic::new(
            SAIF_SHARE_LOW,
            format!("{text}, below the minimum of {:.1} percent", 100.0 * min),
        )),
        None if report.net_share() < 0.5 => Ok(Some(Diagnostic::new(
            SAIF_LOW_SHARE,
            format!(
                "{text}, and no `min_annotated_share` was given; the other nets take \
                 propagation from them"
            ),
        ))),
        _ => Ok(None),
    }
}

/// The note for rows of the annotation that no net of the design has.
#[must_use]
pub fn stale_note(applied: &Applied) -> Option<Diagnostic> {
    (applied.stale.count > 0).then(|| {
        Diagnostic::new(
            SAIF_STALE,
            format!(
                "{} nets of the SAIF annotation are not nets of the design any more; the first: {}",
                applied.stale.count,
                applied.stale.first.join(", ")
            ),
        )
    })
}

/// The warning for a netlist that is not the one of the read.
#[must_use]
pub fn changed_note(applied: &Applied, ann: &SaifAnnotation) -> Option<Diagnostic> {
    applied.changed.as_ref().map(|c| {
        Diagnostic::new(
            SAIF_CHANGED,
            format!(
                "the netlist changed since io.read_saif read {} at the scope `{}`: it had {} \
                 nets and has {}, and {} names of the annotation are not nets any more; the \
                 annotation names nets, so it may give activity to a net that is driven \
                 differently now, and nets made since take propagation. Read the file again",
                ann.file(),
                ann.scope(),
                c.nets_then,
                c.nets_now,
                applied.stale.count
            ),
        )
    })
}

impl Report {
    /// The notes and warnings of the match, one for each class that has entries, in the order of
    /// the codes.
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        reason = "one table of the codes and their texts, read top to bottom"
    )]
    pub fn notes(&self) -> Vec<Diagnostic> {
        use crate::codes::{
            SAIF_ALL_UNKNOWN, SAIF_BAD_VALUE, SAIF_CELL_INTERNAL, SAIF_DUPLICATE,
            SAIF_DUPLICATE_SAME, SAIF_DURATION, SAIF_GLITCHES, SAIF_INPUT_PIN, SAIF_JOINED,
            SAIF_MATCHED, SAIF_NET_NOT_IN_FILE, SAIF_NO_NET, SAIF_NO_TC, SAIF_OUTSIDE,
            SAIF_PIN_NO_NET, SAIF_SHARED_NAME, SAIF_SUPPLY, SAIF_TC_NO_TIMES, SAIF_UNKNOWN_TIME,
            SAIF_UNUSED,
        };
        let mut out = Vec::new();
        let matched_classes = [
            Class::Name,
            Class::Divider,
            Class::Flat,
            Class::Escape,
            Class::BusBit,
            Class::Port,
            Class::DriverPin,
        ];
        let rules: Vec<String> = matched_classes
            .iter()
            .filter(|c| self.class(**c).count > 0)
            .map(|c| {
                format!(
                    "{} {}",
                    c.name().trim_start_matches("matched:"),
                    self.class(*c).shown()
                )
            })
            .collect();
        let matched: u64 = matched_classes.iter().map(|c| self.class(*c).count).sum();
        if !rules.is_empty() {
            out.push(Diagnostic::new(
                SAIF_MATCHED,
                format!(
                    "{} entries are matched to nets, by rule: {}",
                    matched,
                    rules.join("; ")
                ),
            ));
        }
        let mut line = |code, c: Class, what: &str| {
            let f = self.class(c);
            if f.count > 0 {
                out.push(Diagnostic::new(
                    code,
                    format!(
                        "{} entries {what}; the first: {}",
                        f.count,
                        f.first.join(", ")
                    ),
                ));
            }
        };
        line(
            SAIF_OUTSIDE,
            Class::Outside,
            "are not under the scope and are left out",
        );
        line(
            SAIF_NO_NET,
            Class::NoNet,
            "have no net of the netlist and are left out",
        );
        line(
            SAIF_CELL_INTERNAL,
            Class::CellInternal,
            "are inside a cell of the netlist, at any depth, give no net and are left out",
        );
        line(
            SAIF_INPUT_PIN,
            Class::InputPin,
            "name an input pin of a cell of the netlist and are left out",
        );
        line(
            SAIF_PIN_NO_NET,
            Class::PinNoNet,
            "name an output pin of a cell of the netlist that drives no net and are left out",
        );
        line(
            SAIF_DUPLICATE,
            Class::DuplicateDiff,
            "reach a net that an earlier usable entry owns (the first usable entry of the walk wins) with other values and are left out",
        );
        line(
            SAIF_DUPLICATE_SAME,
            Class::DuplicateSame,
            "reach a net that an earlier usable entry owns with the same values and are left out",
        );
        line(
            SAIF_TC_NO_TIMES,
            Class::TcNoTimes,
            "have TC without T0 or T1 and are not used",
        );
        line(SAIF_NO_TC, Class::NoTc, "have no TC and are not used");
        line(
            SAIF_DURATION,
            Class::Mismatch,
            "have times that do not add up to the duration and are not used",
        );
        line(
            SAIF_ALL_UNKNOWN,
            Class::AllUnknown,
            "have no time at a known value and are not used",
        );
        line(
            SAIF_BAD_VALUE,
            Class::BadValue,
            "have a negative or not finite value and are not used",
        );
        let nets = |code, f: &Fold, what: &str| {
            (f.count > 0).then(|| {
                Diagnostic::new(
                    code,
                    format!(
                        "{} of {} nets {what}; the first: {}",
                        f.count,
                        self.nets,
                        f.first.join(", ")
                    ),
                )
            })
        };
        out.extend(nets(
            SAIF_NET_NOT_IN_FILE,
            &self.no_entry,
            "have no entry in the file and take propagation from the annotated nets",
        ));
        out.extend(nets(
            SAIF_SHARED_NAME,
            &self.shared_name,
            "have the name of an earlier net, so no entry can be given to them",
        ));
        out.extend(nets(
            SAIF_JOINED,
            &self.joined,
            "have no usable entry of their own and take the activity of the annotated net a module boundary joins them to",
        ));
        out.extend(nets(
            SAIF_SUPPLY,
            &self.supply,
            "are supply nets (a supply pin of a cell, no signal pin): they need no entry and are left out of the share",
        ));
        let unknown = self.flag(Flag::UnknownTime);
        if unknown.count > 0 {
            out.push(Diagnostic::new(
                SAIF_UNKNOWN_TIME,
                format!(
                    "{} used entries have time at X or Z, which the probability leaves out \
                     ({:.6} ns in all); the first: {}",
                    unknown.count,
                    self.txz_total_ns,
                    unknown.first.join(", ")
                ),
            ));
        }
        if self.ig_total > 0.0 || self.tg_total > 0.0 {
            out.push(Diagnostic::new(
                SAIF_GLITCHES,
                format!(
                    "glitch edges of the annotated nets: IG {} and TG {} in total, kept per net \
                     and not added to the density",
                    self.ig_total, self.tg_total
                ),
            ));
        }
        let unused: Vec<String> = [
            (Flag::Tb, "TB"),
            (Flag::Ik, "IK"),
            (Flag::StateToggles, "state-dependent toggles"),
            (Flag::PathToggles, "path-dependent toggles"),
        ]
        .iter()
        .filter(|(f, _)| self.flag(*f).count > 0)
        .map(|(f, n)| format!("{n} {}", self.flag(*f).shown()))
        .collect();
        if !unused.is_empty() {
            out.push(Diagnostic::new(
                SAIF_UNUSED,
                format!(
                    "used entries have attributes that are not used: {}",
                    unused.join("; ")
                ),
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_saif::Attr;

    fn act(v: &[(Attr, f64)]) -> SaifActivity {
        let mut a = SaifActivity::default();
        for (k, x) in v {
            assert!(a.set(*k, *x));
        }
        a
    }

    #[test]
    fn values_by_hand() {
        // 1 us timescale, duration 250: 250 us = 250000 ns.
        let ns = duration_ns(250.0, 1_000_000_000);
        assert_eq!(ns, 250_000.0);
        let m = measure(
            &act(&[
                (Attr::T0, 100.0),
                (Attr::T1, 100.0),
                (Attr::Tx, 50.0),
                (Attr::Tc, 500.0),
                (Attr::Ig, 2.0),
            ]),
            250.0,
            ns,
        )
        .unwrap();
        assert_eq!(m.density, 0.002);
        assert_eq!(m.prob, 0.5);
        assert_eq!((m.ig, m.tg, m.txz), (2.0, 0.0, 50.0));
    }

    #[test]
    fn unusable_entries_have_their_own_class() {
        let t = |v: &[(Attr, f64)]| measure(&act(v), 100.0, 100.0).err();
        assert_eq!(
            t(&[(Attr::T0, 50.0), (Attr::T1, 50.0), (Attr::Tc, -1.0)]),
            Some(Class::BadValue)
        );
        assert_eq!(
            t(&[(Attr::T0, f64::NAN), (Attr::T1, 50.0), (Attr::Tc, 1.0)]),
            Some(Class::BadValue)
        );
        assert_eq!(t(&[(Attr::Tc, f64::INFINITY)]), Some(Class::BadValue));
        assert_eq!(t(&[(Attr::T0, 50.0), (Attr::T1, 50.0)]), Some(Class::NoTc));
        assert_eq!(
            t(&[(Attr::T1, 100.0), (Attr::Tc, 1.0)]),
            Some(Class::TcNoTimes)
        );
        assert_eq!(
            t(&[(Attr::T0, 50.0), (Attr::T1, 49.0), (Attr::Tc, 1.0)]),
            Some(Class::Mismatch)
        );
        assert_eq!(
            t(&[
                (Attr::T0, 0.0),
                (Attr::T1, 0.0),
                (Attr::Tz, 100.0),
                (Attr::Tc, 1.0)
            ]),
            Some(Class::AllUnknown)
        );
        assert!(t(&[(Attr::T0, 50.0), (Attr::T1, 50.0), (Attr::Tc, 0.0)]).is_none());
    }

    #[test]
    fn the_annotation_survives_a_copy_of_its_rows() {
        let rows = vec![Row {
            net: "a[1]".into(),
            density: 0.25,
            prob: 0.75,
            ig: 1.0,
            tg: 2.0,
            txz: 3.0,
        }];
        let a = SaifAnnotation::new(
            &AnnotationSource {
                file: "f.saif",
                scope: "tb/top",
                design: "top",
                fingerprint: "ab12",
                duration: 10.0,
                unit_fs: 1_000_000,
                design_nets: 7,
            },
            &rows,
        );
        assert_eq!(
            (a.file(), a.scope(), a.design(), a.fingerprint()),
            ("f.saif", "tb/top", "top", "ab12")
        );
        assert_eq!(a.duration_ns(), 10.0);
        assert_eq!(a.design_nets(), 7);
        assert_eq!(a.row(0), rows[0]);
    }

    #[test]
    fn sorted_keys_give_the_first_of_a_run_and_flag_the_repeats() {
        let names = ["b", "a", "b", "c", "a", "b"].map(String::from);
        let k = Keys::of(&names);
        assert_eq!(k.get("a"), Some(1));
        assert_eq!(k.get("b"), Some(0));
        assert_eq!(k.get("c"), Some(3));
        assert_eq!(k.get("d"), None);
        assert_eq!(
            k.repeats(names.len()),
            [false, false, true, false, true, true]
        );
    }
}
