//! Activity from a SAIF file: the match of its entries to the nets of the design, and the
//! annotation the design stores.
//!
//! [`annotate`] takes a backward file ([`Saif`]), the instance path `scope` of the file whose
//! subtree is the top of the netlist, and the design. Every entry of the file and every net of
//! the top module ends in exactly one [`Class`] (entries) or [`NetClass`] (nets); each class is
//! counted and keeps its first names (`FIRST`).
//!
//! # Names
//!
//! The name of a net is `name`, or `name[bit]` for a bit of a bus, with `/` between the
//! instances of a flattened name (`power.report` names nets the same way). The relative name of
//! an entry is its path below the scope, in the normalised form of `sc_saif::names` (escapes
//! removed, segments joined with `/`). The rules, in order, for the first that finds a net:
//!
//! 1. `name`: the file wrote the name the way the design does (no escapes, no other divider).
//! 2. `divider`: the same name, but the file separates instances with another divider (`.`).
//! 3. `escape`: the same name once the escapes of the file are removed (`a\[3\]` is `a[3]`).
//! 4. `bus_bit`: the name is `base[index]` and the design has a bus net `base` with the bit
//!    `index` (`a[03]` is `a[3]`).
//! 5. `port`: a `PORT` entry of the scope instance names a port of the top module; its net.
//!
//! A `PORT` entry of an instance below the scope, and a net of an instance below the scope that
//! is an instance of the netlist, are cell internals: no net of ours. The first entry of the
//! file for a net owns it; later entries for the same net are duplicates.
//!
//! # Values
//!
//! The density is `TC` over the duration in ns (`DURATION` times the `TIMESCALE`), the
//! probability `T1 / (T0 + T1)`. `TX` and `TZ` time is counted and left out of the probability;
//! `IG` and `TG` are kept per net and as totals and are not added to the density. An entry
//! without `TC`, with `TC` and no `T0` or `T1`, whose times do not add up to the duration, with
//! no time at a known value, or with a negative or not finite value, is not used.
//!
//! # Cost
//!
//! One serial pass over the tree of the file (the walk of the reader), which keeps a record of
//! the name of each entry under the scope; the classification of the records runs in parallel;
//! the owner of each net is found in a serial pass over integers in file order (the order is
//! the rule). Memory: the name of each entry under the scope, and a table by net of the top
//! module. The tables of the design are built with one hash insert per net, which is small
//! beside the read of the file.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::id::{DpRegionId, NetId, PortId};
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, Design, ExtReader, Extension, ExtensionDef};
use sc_saif::{Activity as SaifActivity, Content, Entry, EntryKind, Kind, Saif, names};

use crate::activity::{Activity, ActivitySource};
use crate::codes::{
    SAIF_NO_DURATION, SAIF_NOT_BACKWARD, SAIF_SCOPE_EMPTY, SAIF_SHARE_LOW, SAIF_STALE,
};

/// How many names a class keeps.
pub const FIRST: usize = 5;

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

/// The extension definition of [`SaifAnnotation`].
pub static SAIF: ExtensionDef = ExtensionDef {
    name: "saif",
    about: "The activity of the nets read by `io.read_saif`: the file, the scope, and for each \
            annotated net its density, probability and glitch counts.",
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
            "The text of the file name, the scope and the design name.",
        ),
        sd(
            "saif.meta.offsets",
            ElemKind::U64,
            "The end of each of the three texts: the file, the scope, the design name.",
        ),
        sd(
            "saif.meta_num",
            ElemKind::U64,
            "Two values: the duration in time units as the bits of an f64, and the time unit in femtoseconds.",
        ),
        sd(
            "saif.nets.bytes",
            ElemKind::U8,
            "The text of the net names, `name` or `name[bit]`.",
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
    /// The name of the net, `name` or `name[bit]`.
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

/// The activity of the nets read from a SAIF file, stored in the design under the extension
/// `saif`. It names nets, so a netlist edit does not touch it: a name that no net has any more
/// is counted when the annotation is applied (`PWR0049`).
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

impl SaifAnnotation {
    /// The annotation of `rows` read from `file` at `scope`.
    #[must_use]
    pub fn new(
        file: &str,
        scope: &str,
        design: &str,
        duration: f64,
        unit_fs: u64,
        rows: &[Row],
    ) -> Self {
        let mut s = Self::default();
        for t in [file, scope, design] {
            s.meta.push(Arc::from(t));
        }
        s.num.push(duration.to_bits());
        s.num.push(unit_fs);
        for r in rows {
            s.nets.push(Arc::from(r.net.as_str()));
            s.density.push(r.density.to_bits());
            s.prob.push(r.prob.to_bits());
            s.ig.push(r.ig.to_bits());
            s.tg.push(r.tg.to_bits());
            s.txz.push(r.txz.to_bits());
        }
        s
    }

    /// The SAIF file the activity was read from.
    #[must_use]
    pub fn file(&self) -> &str {
        self.meta.iter().next().map_or("", |s| &**s)
    }

    /// The instance path of the file that is the top of the netlist.
    #[must_use]
    pub fn scope(&self) -> &str {
        self.meta.iter().nth(1).map_or("", |s| &**s)
    }

    /// The design name of the file header, empty when it has none.
    #[must_use]
    pub fn design(&self) -> &str {
        self.meta.iter().nth(2).map_or("", |s| &**s)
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

    /// The annotation as activities of the nets of the top module of `d`, and the rows whose
    /// net `d` does not have (a netlist edit since the read).
    #[must_use]
    pub fn apply(&self, d: &Design) -> Applied {
        let mut by_name: HashMap<&str, u32> = HashMap::with_capacity(self.nets.len() as usize);
        for i in 0..self.nets.len() {
            by_name.entry(&**self.nets.get(i)).or_insert(i);
        }
        let hit: Vec<Option<u32>> = sc_kernel::map_range(d.nets.len() as usize, |k| {
            let i = u32::try_from(k).unwrap_or(u32::MAX);
            net_name(d, i).and_then(|n| by_name.get(n.as_str()).copied())
        });
        let mut found = vec![false; self.nets.len() as usize];
        let mut nets = BTreeMap::new();
        for (k, h) in hit.into_iter().enumerate() {
            let Some(row) = h else { continue };
            // A name twice in the design (two modules of one name cannot both be the top).
            if std::mem::replace(&mut found[row as usize], true) {
                continue;
            }
            nets.insert(
                NetId::new(u32::try_from(k).unwrap_or(u32::MAX)),
                Activity {
                    density: f64::from_bits(*self.density.get(row)),
                    prob: f64::from_bits(*self.prob.get(row)),
                    source: ActivitySource::Annotated,
                },
            );
        }
        let mut stale = Fold::default();
        for (i, f) in found.iter().enumerate() {
            if !f {
                let i = u32::try_from(i).unwrap_or(u32::MAX);
                stale.add(None, self.nets.get(i).to_string());
            }
        }
        stale.first.clone_from(&stale.detail);
        Applied { nets, stale }
    }
}

/// The annotation applied to a design.
#[derive(Debug)]
pub struct Applied {
    /// The activity of each annotated net.
    pub nets: BTreeMap<NetId, Activity>,
    /// The rows of the annotation whose net the design does not have.
    pub stale: Fold,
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
    if s.meta.len() != 3 {
        return Err(r.malformed("saif.meta.offsets", "not three texts"));
    }
    if s.num.len() != 2 {
        return Err(r.malformed("saif.meta_num", "not two values"));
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
    let name = d.names.get(d.nets.name.get(i).raw()).to_string();
    let bit = *d.nets.bit.get(i);
    Some(if bit == i32::MIN {
        name
    } else {
        format!("{name}[{bit}]")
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
    /// Matched: the name with the escapes of the file removed.
    Escape,
    /// Matched: `base[index]` found as bit `index` of the bus `base`.
    BusBit,
    /// Matched: a `PORT` entry of the scope instance, to the net of the port.
    Port,
    /// Not matched: the entry is not under the scope.
    Outside,
    /// Not matched: no net of the design has the name.
    NoNet,
    /// Not matched: a `PORT` entry of an instance below the scope, or a net of an instance of
    /// the netlist: a cell internal.
    CellInternal,
    /// Not used: an earlier entry owns the net.
    Duplicate,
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
    pub const ALL: [Class; 14] = [
        Class::Name,
        Class::Divider,
        Class::Escape,
        Class::BusBit,
        Class::Port,
        Class::Outside,
        Class::NoNet,
        Class::CellInternal,
        Class::Duplicate,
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
            Class::Escape => "matched:escape",
            Class::BusBit => "matched:bus_bit",
            Class::Port => "matched:port",
            Class::Outside => "outside_scope",
            Class::NoNet => "no_net",
            Class::CellInternal => "cell_internal",
            Class::Duplicate => "duplicate",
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
            Class::Name | Class::Divider | Class::Escape | Class::BusBit | Class::Port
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
    seq: Vec<Option<u32>>,
    detail: Vec<String>,
}

impl Fold {
    fn add(&mut self, seq: Option<u32>, detail: String) {
        self.count += 1;
        if self.seq.len() < FIRST {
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

/// The class of a net of the top module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetClass {
    /// An entry gave it activity.
    Annotated,
    /// No entry names it: it takes propagation from the annotated nets.
    NoEntry,
    /// Its entry is not used (an unusable class): it takes propagation.
    Unusable,
}

/// What [`annotate`] found.
#[derive(Debug)]
pub struct Report {
    /// The entries of the file, in and out of the scope.
    pub entries: u64,
    classes: Vec<Fold>,
    flags: Vec<Fold>,
    /// The nets of the top module.
    pub nets: u64,
    /// The nets with an entry that gives activity.
    pub annotated: u64,
    /// The nets with an entry that is not used.
    pub unusable: u64,
    /// The nets without an entry, with the first names.
    pub no_entry: Fold,
    /// The instance pins on the nets of the top module.
    pub pins: u64,
    /// The instance pins on annotated nets.
    pub annotated_pins: u64,
    /// The sum of `IG` over the annotated nets.
    pub ig_total: f64,
    /// The sum of `TG` over the annotated nets.
    pub tg_total: f64,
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

    /// The share of the nets that are annotated, 1 for a design without nets.
    #[must_use]
    pub fn net_share(&self) -> f64 {
        share(self.annotated, self.nets)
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
        entries == self.entries && self.annotated + self.unusable + self.no_entry.count == self.nets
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

/// An entry under the scope, with what the classification needs.
struct Rec {
    /// The path below the scope in the normalised form.
    rel: String,
    /// The length of the instance part of `rel` (0 for the scope instance).
    inst_len: u32,
    escape: bool,
    kind: EntryKind,
    act: SaifActivity,
    /// The position of the entry in the file.
    seq: u32,
    /// State-dependent (1) and path-dependent (2) toggle attributes of a port.
    toggles: u8,
}

/// The lookups of the nets of the top module.
struct Lookup<'a> {
    by_name: HashMap<&'a str, u32>,
    by_bit: HashMap<(&'a str, i32), u32>,
    /// The net of each port of the top module by its name.
    ports: HashMap<String, u32>,
    insts: HashSet<&'a str>,
}

enum Outcome {
    NoNet,
    CellInternal,
    Net(u32, Class, Result<Measured, Class>),
}

impl Rec {
    fn classify(&self, lk: &Lookup<'_>, divider: char, duration: f64, dur_ns: f64) -> Outcome {
        let inst = &self.rel[..self.inst_len as usize];
        let found = match self.kind {
            EntryKind::Port if self.inst_len == 0 => {
                return lk.ports.get(&self.rel).map_or(Outcome::NoNet, |&n| {
                    Outcome::Net(n, Class::Port, measure(&self.act, duration, dur_ns))
                });
            }
            EntryKind::Port => return Outcome::CellInternal,
            EntryKind::Net => lk.by_name.get(self.rel.as_str()).map(|&n| {
                let rule = if self.escape {
                    Class::Escape
                } else if self.inst_len > 0 && divider != '/' {
                    Class::Divider
                } else {
                    Class::Name
                };
                (n, rule)
            }),
        };
        let found = found.or_else(|| {
            let bb = names::bus_bit(&self.rel, '/')?;
            let index = i32::try_from(bb.index).ok()?;
            let key = if inst.is_empty() {
                bb.base
            } else {
                format!("{inst}/{}", bb.base)
            };
            lk.by_bit
                .get(&(key.as_str(), index))
                .map(|&n| (n, Class::BusBit))
        });
        match found {
            Some((n, rule)) => Outcome::Net(n, rule, measure(&self.act, duration, dur_ns)),
            None if !inst.is_empty() && lk.insts.contains(inst) => Outcome::CellInternal,
            None => Outcome::NoNet,
        }
    }
}

/// The nets of the top module, their names and the lookups over them.
struct TopNets {
    nets: Vec<NetId>,
    names: Vec<String>,
}

impl TopNets {
    fn of(d: &Design) -> Self {
        let n = d.nets.len() as usize;
        let all: Vec<Option<String>> =
            sc_kernel::map_range(n, |k| net_name(d, u32::try_from(k).unwrap_or(u32::MAX)));
        let mut s = TopNets {
            nets: Vec::new(),
            names: Vec::new(),
        };
        for (k, name) in all.into_iter().enumerate() {
            if let Some(name) = name {
                s.nets
                    .push(NetId::new(u32::try_from(k).unwrap_or(u32::MAX)));
                s.names.push(name);
            }
        }
        s
    }

    fn lookup<'a>(&'a self, d: &'a Design) -> Lookup<'a> {
        let mut by_name = HashMap::with_capacity(self.nets.len());
        let mut by_bit = HashMap::new();
        for (i, (&net, name)) in self.nets.iter().zip(&self.names).enumerate() {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            by_name.entry(name.as_str()).or_insert(i);
            if let Some(bit) = d.nets.bit_of(net) {
                let base: &str = d.names.get(d.nets.name.get(net.raw()).raw());
                by_bit.entry((base, bit)).or_insert(i);
            }
        }
        let mut ports = HashMap::new();
        if let Some(top) = d.top {
            for p in d.module_ports(top) {
                let Some(net) = d.ports.net_of(PortId::new(p)) else {
                    continue;
                };
                if let Ok(i) = self.nets.binary_search(&net) {
                    ports
                        .entry(d.port_names(p).0)
                        .or_insert(u32::try_from(i).unwrap_or(u32::MAX));
                }
            }
        }
        let mut insts = HashSet::new();
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i) && Some(*d.insts.parent.get(i)) == d.top {
                insts.insert(&**d.names.get(d.insts.name.get(i).raw()));
            }
        }
        Lookup {
            by_name,
            by_bit,
            ports,
            insts,
        }
    }
}

const NONE: u32 = u32::MAX;

/// Matches the entries of `saif` under `scope` to the nets of the top module of `d`.
///
/// `file` is the name of the file, kept in the annotation. `want_list` asks for the lines of
/// every entry and net in [`Matched::list`].
///
/// # Errors
/// `PWR0047` for a file that is not a backward file, `PWR0046` for a header without a positive
/// `DURATION`, `PWR0048` when no entry is under the scope.
#[allow(
    clippy::too_many_lines,
    reason = "the walk, the classification, the owners and the names, in the order they happen"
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
        _ => {
            return Err(Diagnostic::new(
                SAIF_NO_DURATION,
                format!(
                    "{file} has no positive DURATION in its header, so no toggle count can \
                     become a density"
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

    // The walk: the entries under the scope become records, the others are counted.
    let mut classes: Vec<Fold> = vec![Fold::default(); Class::ALL.len()];
    let mut recs: Vec<Rec> = Vec::new();
    let mut seq = 0_u32;
    let mut entries = 0_u64;
    let mut tops: Vec<String> = Vec::new();
    let mut local = String::new();
    saif.walk_entries(|e: &Entry<'_>| {
        let at = seq;
        seq = seq.saturating_add(1);
        entries += 1;
        local.clear();
        names::push_normalised(&mut local, e.local, divider);
        let inst_norm = e
            .normalised
            .len()
            .checked_sub(local.len() + 1)
            .map_or("", |n| &e.normalised[..n]);
        let under = scope_norm.is_empty()
            || inst_norm == scope_norm
            || (inst_norm.starts_with(scope_norm.as_str())
                && inst_norm.as_bytes().get(scope_norm.len()) == Some(&b'/'));
        if !under {
            classes[Class::Outside as usize].add(Some(at), String::new());
            if tops.len() < FIRST && !tops.iter().any(|t| t == inst_norm) {
                tops.push(inst_norm.to_owned());
            }
            return;
        }
        let rel_inst = if scope_norm.is_empty() {
            inst_norm
        } else {
            inst_norm.get(scope_norm.len() + 1..).unwrap_or("")
        };
        let mut rel = String::with_capacity(rel_inst.len() + local.len() + 1);
        rel.push_str(rel_inst);
        if !rel_inst.is_empty() {
            rel.push('/');
        }
        rel.push_str(&local);
        let escape = e.local.contains('\\')
            || names::segments(e.scope, divider)
                .skip(scope_segments)
                .any(|s| s.contains('\\'));
        let toggles = match e.kind {
            EntryKind::Port => {
                let p = &e.instance.ports[e.index];
                u8::from(!p.cond.is_empty()) | (u8::from(!p.paths.is_empty()) << 1)
            }
            EntryKind::Net => 0,
        };
        let act = match e.kind {
            EntryKind::Net => e.instance.nets[e.index].activity,
            EntryKind::Port => e.instance.ports[e.index].activity,
        };
        recs.push(Rec {
            inst_len: u32::try_from(rel_inst.len()).unwrap_or(u32::MAX),
            rel,
            escape,
            kind: e.kind,
            act,
            seq: at,
            toggles,
        });
    });
    if recs.is_empty() {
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

    // The nets and the classification, in parallel over the entries.
    let top = TopNets::of(d);
    let lk = top.lookup(d);
    let outcomes: Vec<Outcome> = sc_kernel::map_range(recs.len(), |i| {
        recs[i].classify(&lk, divider, duration, dur_ns)
    });

    // The owner of each net: the first entry of the file, which is the order of `recs`.
    let mut owner = vec![NONE; top.nets.len()];
    let mut final_class: Vec<Class> = Vec::with_capacity(recs.len());
    let mut flags: Vec<Fold> = vec![Fold::default(); Flag::ALL.len()];
    let mut ig_total = 0.0;
    let mut tg_total = 0.0;
    let mut rows: Vec<(u32, Measured)> = Vec::new();
    for (i, (r, o)) in recs.iter().zip(&outcomes).enumerate() {
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        let (class, detail) = match o {
            Outcome::NoNet => (Class::NoNet, String::new()),
            Outcome::CellInternal => (Class::CellInternal, String::new()),
            Outcome::Net(n, rule, m) => {
                let name = format!(" (net `{}`)", top.names[*n as usize]);
                if owner[*n as usize] == NONE {
                    owner[*n as usize] = i;
                    match m {
                        Ok(m) => {
                            rows.push((*n, *m));
                            (*rule, format!(" as `{}`", top.names[*n as usize]))
                        }
                        Err(why) => (*why, name),
                    }
                } else {
                    (Class::Duplicate, name)
                }
            }
        };
        classes[class as usize].add(Some(r.seq), detail);
        final_class.push(class);
        if class.is_matched() {
            if let Outcome::Net(_, _, Ok(m)) = o {
                if m.txz > 0.0 {
                    flags[Flag::UnknownTime as usize].add(Some(r.seq), String::new());
                }
                ig_total += m.ig;
                tg_total += m.tg;
            }
            let more = [
                (r.act.tb().is_some(), Flag::Tb),
                (r.act.ik().is_some(), Flag::Ik),
                (r.toggles & 1 != 0, Flag::StateToggles),
                (r.toggles & 2 != 0, Flag::PathToggles),
            ];
            for (on, f) in more {
                if on {
                    flags[f as usize].add(Some(r.seq), String::new());
                }
            }
        }
    }
    // The rows in design order of the nets.
    rows.sort_by_key(|(n, _)| *n);
    let annotated: Vec<bool> = {
        let mut a = vec![false; top.nets.len()];
        for (n, _) in &rows {
            a[*n as usize] = true;
        }
        a
    };
    let mut no_entry = Fold::default();
    let mut unusable = 0_u64;
    for (n, name) in top.names.iter().enumerate() {
        if owner[n] == NONE {
            no_entry.add(None, name.clone());
        } else if !annotated[n] {
            unusable += 1;
        }
    }
    let row_list: Vec<Row> = rows
        .iter()
        .map(|(n, m)| Row {
            net: top.names[*n as usize].clone(),
            density: m.density,
            prob: m.prob,
            ig: m.ig,
            tg: m.tg,
            txz: m.txz,
        })
        .collect();

    // The pins on the nets of the top module and on the annotated ones, in parallel by chunk.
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
            if let Ok(k) = top.nets.binary_search(&net) {
                all += 1;
                on += u64::from(annotated[k]);
            }
        }
        (all, on)
    });
    let (pins, annotated_pins) = counted
        .into_iter()
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));

    // The names of the entries, read again: the first of each class (and all, for the list).
    let mut need: Vec<u32> = classes
        .iter()
        .chain(&flags)
        .flat_map(|f| f.seq.iter().flatten().copied())
        .collect();
    need.sort_unstable();
    need.dedup();
    let mut file_names: HashMap<u32, String> = HashMap::new();
    let mut list: Vec<String> = Vec::new();
    if want_list {
        // The class and net of every entry by position: under the scope from the records, the
        // others are outside it.
        // `entries` counts the entries the reader parsed, so it fits memory and `usize`.
        let len = usize::try_from(entries).unwrap_or(0);
        let mut by_seq: Vec<(Class, u32)> = vec![(Class::Outside, NONE); len];
        for ((r, c), o) in recs.iter().zip(&final_class).zip(&outcomes) {
            let net = if let Outcome::Net(n, ..) = o {
                *n
            } else {
                NONE
            };
            by_seq[r.seq as usize] = (*c, net);
        }
        let mut at = 0_u32;
        saif.walk_entries(|e| {
            let (c, n) = by_seq[at as usize];
            let net = top.names.get(n as usize).map_or("", String::as_str);
            list.push(format!("entry\t{}\t{}\t{net}", e.file_name, c.name()));
            at += 1;
        });
    }
    if !need.is_empty() {
        let mut at = 0_u32;
        saif.walk_entries(|e| {
            if need.binary_search(&at).is_ok() {
                file_names.insert(at, e.file_name.to_owned());
            }
            at += 1;
        });
    }
    let resolve = |f: &mut Fold| {
        f.first = f
            .seq
            .iter()
            .zip(&f.detail)
            .map(|(s, detail)| match s {
                Some(s) => format!("{}{detail}", file_names.get(s).map_or("?", String::as_str)),
                None => detail.clone(),
            })
            .collect();
    };
    for f in classes.iter_mut().chain(flags.iter_mut()) {
        resolve(f);
    }
    resolve(&mut no_entry);
    if want_list {
        let mut next = rows.iter().peekable();
        for (n, name) in top.names.iter().enumerate() {
            let n = u32::try_from(n).unwrap_or(u32::MAX);
            let line = if let Some((_, m)) = next.next_if(|(k, _)| *k == n) {
                format!(
                    "net\t{name}\tannotated\t{}\t{}\t{}\t{}",
                    m.density, m.prob, m.ig, m.tg
                )
            } else if owner[n as usize] == NONE {
                format!("net\t{name}\tno_entry")
            } else {
                format!("net\t{name}\tunusable")
            };
            list.push(line);
        }
    }
    let annotation = SaifAnnotation::new(
        file,
        scope,
        saif.header.design.as_deref().unwrap_or(""),
        duration,
        unit_fs,
        &row_list,
    );
    let n_annotated = row_list.len() as u64;
    Ok(Matched {
        annotation,
        report: Report {
            entries,
            classes,
            flags,
            nets: top.nets.len() as u64,
            annotated: n_annotated,
            unusable,
            no_entry,
            pins,
            annotated_pins,
            ig_total,
            tg_total,
            duration_ns: dur_ns,
        },
        list,
    })
}

/// The refusal of a run whose annotated share of nets is below `min`.
///
/// # Errors
/// `PWR0045` when the share is below `min`.
pub fn check_share(report: &Report, min: f64) -> Result<(), Diagnostic> {
    if report.net_share() < min {
        return Err(Diagnostic::new(
            SAIF_SHARE_LOW,
            format!(
                "{} of {} nets ({:.1} percent) are annotated, below the minimum of {:.1} percent",
                report.annotated,
                report.nets,
                100.0 * report.net_share(),
                100.0 * min
            ),
        ));
    }
    Ok(())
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
            SAIF_ALL_UNKNOWN, SAIF_BAD_VALUE, SAIF_CELL_INTERNAL, SAIF_DUPLICATE, SAIF_DURATION,
            SAIF_GLITCHES, SAIF_MATCHED, SAIF_NET_NOT_IN_FILE, SAIF_NO_NET, SAIF_NO_TC,
            SAIF_OUTSIDE, SAIF_TC_NO_TIMES, SAIF_UNKNOWN_TIME, SAIF_UNUSED,
        };
        let mut out = Vec::new();
        let rules: Vec<String> = [
            Class::Name,
            Class::Divider,
            Class::Escape,
            Class::BusBit,
            Class::Port,
        ]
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
        let matched: u64 = Class::ALL
            .iter()
            .filter(|c| c.is_matched())
            .map(|c| self.class(*c).count)
            .sum();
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
            "are cell internals or instance pins and are left out",
        );
        line(
            SAIF_DUPLICATE,
            Class::Duplicate,
            "reach a net that an earlier entry owns (the first entry of the file wins) and are left out",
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
        if self.no_entry.count > 0 {
            out.push(Diagnostic::new(
                SAIF_NET_NOT_IN_FILE,
                format!(
                    "{} of {} nets have no entry in the file and take propagation from the \
                     annotated nets; the first: {}",
                    self.no_entry.count,
                    self.nets,
                    self.no_entry.first.join(", ")
                ),
            ));
        }
        let unknown = self.flag(Flag::UnknownTime);
        if unknown.count > 0 {
            out.push(Diagnostic::new(
                SAIF_UNKNOWN_TIME,
                format!(
                    "{} used entries have time at X or Z, which the probability leaves out; \
                     the first: {}",
                    unknown.count,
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
        let a = SaifAnnotation::new("f.saif", "tb/top", "top", 10.0, 1_000_000, &rows);
        assert_eq!(
            (a.file(), a.scope(), a.design()),
            ("f.saif", "tb/top", "top")
        );
        assert_eq!(a.duration_ns(), 10.0);
        assert_eq!(a.row(0), rows[0]);
    }
}
