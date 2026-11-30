//! Activity from a SAIF file or a waveform: the match of its entries to the nets of the design,
//! and the annotation the design stores.
//!
//! [`annotate_saif`] takes a backward file ([`sc_saif::Saif`]) and [`annotate_wave`] a VCD or
//! FST file ([`sc_wave::Wave`]), each with the path `scope` of the file whose subtree is the top
//! of the netlist, and the design. Both turn their input into instances and entries and run the
//! one matcher (`run`): the rules, the classes, the report, the share check, the fingerprint and
//! the stored [`Annotation`] are the same code. Every entry of the file and every net of the
//! design ends in exactly one [`Class`] (entries) or [`NetClassKind`] (nets); each class is
//! counted and keeps its first names (`FIRST`). A code whose explanation names its source has
//! one for each source ([`codes`]). The entries of a SAIF file are its `NET` and `PORT`
//! entries; those of a waveform are the bits of its signals (`wave.rs`).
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
//! - [`Annotation::apply`], run by `power.report`: the copy of the row names, 4 to 7 ms; the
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

use sc_api::diag::{Code, Diagnostic};
use sc_core::id::{DpRegionId, InstId, NetId, PinId};
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::library::PinDirection;
use sc_db::{Column, Design, ExtReader, Extension, ExtensionDef, MasterRef};
use sc_saif::{EntryKind, Instance, names};

use crate::activity::{Activity, ActivitySource};
use crate::codes::SAIF_SHARED_MODULE;
use crate::counted::CellCounts;

mod saif;
mod wave;

pub use saif::annotate_saif;
pub use wave::{WaveMatched, Window, annotate_wave};

/// Where the activity of a design comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    /// A backward SAIF file (`io.read_saif`).
    Saif,
    /// A VCD or FST file of a simulation (`io.read_waveform`).
    Waveform,
    /// The replay of an RTL trace on the netlist (`power.replay`).
    Replay,
}

impl SourceKind {
    /// The name as the annotation stores it and the commands print it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            SourceKind::Saif => "saif",
            SourceKind::Waveform => "waveform",
            SourceKind::Replay => "replay",
        }
    }

    /// The name of the source in a message.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Saif => "SAIF",
            SourceKind::Waveform => "waveform",
            SourceKind::Replay => "replay",
        }
    }

    /// The command that reads this source.
    #[must_use]
    pub fn command(self) -> &'static str {
        match self {
            SourceKind::Saif => "io.read_saif",
            SourceKind::Waveform => "io.read_waveform",
            SourceKind::Replay => "power.replay",
        }
    }

    /// What one record of the source is, singular.
    #[must_use]
    pub fn entry(self) -> &'static str {
        match self {
            SourceKind::Saif => "entry",
            SourceKind::Waveform => "signal bit",
            SourceKind::Replay => "net",
        }
    }

    /// What one record of the source is, plural.
    #[must_use]
    pub fn entries(self) -> &'static str {
        match self {
            SourceKind::Saif => "entries",
            SourceKind::Waveform => "signal bits",
            SourceKind::Replay => "nets",
        }
    }
}

/// How many names a class keeps.
pub const FIRST: usize = 5;

/// The entries of one task: a task is a run of the entries of one instance.
const CHUNK: usize = 2048;

const NONE: u32 = u32::MAX;

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

/// The extension definition of [`Annotation`].
pub static ACTIVITY: ExtensionDef = ExtensionDef {
    name: "activity",
    about: "The activity of the nets read by `io.read_saif` or `io.read_waveform`: the kind of \
            source, the file, the scope, the fingerprint of the netlist at the read, and for \
            each annotated net its density, probability, glitch counts and excursions.",
    sections: &[
        sd(
            "activity.cells.ends",
            ElemKind::U64,
            "The end, in `activity.cells.words`, of the words of each instance row of a replay.",
        ),
        sd(
            "activity.cells.names.bytes",
            ElemKind::U8,
            "The text of the instance names that the counts of a replay belong to.",
        ),
        sd(
            "activity.cells.names.offsets",
            ElemKind::U64,
            "The end of the name of each instance row of the counts of a replay.",
        ),
        sd(
            "activity.cells.num",
            ElemKind::U64,
            "One value when the annotation holds counts of cells: the cycles of the replay (none for a SAIF file or a waveform).",
        ),
        sd(
            "activity.cells.words",
            ElemKind::U64,
            "For each instance row: the key of its library cell and the layout of its parts, the mask of the counted parts, and the counts of those parts in part order (cycles of each leakage state, units of events of each internal power group, split over the decisive pins), as integers. A checkpoint written before the counts had this layout, or with an activity annotation and no `activity.cells` sections, does not load.",
        ),
        sd(
            "activity.density",
            ElemKind::U64,
            "The transition density of each net row in toggles per ns, as the bits of an f64.",
        ),
        sd(
            "activity.exc",
            ElemKind::U64,
            "The excursions through X or Z of each net row (0 when the source has none), as the bits of an f64.",
        ),
        sd(
            "activity.ig",
            ElemKind::U64,
            "The inertial glitch count `IG` of each net row (0 when the entry has none), as the bits of an f64.",
        ),
        sd(
            "activity.meta.bytes",
            ElemKind::U8,
            "The text of the file name, the scope, the design name, the fingerprint of the netlist and the kind of source (`saif` or `waveform`).",
        ),
        sd(
            "activity.meta.offsets",
            ElemKind::U64,
            "The end of each of the five texts: the file, the scope, the design name, the fingerprint, the kind of source.",
        ),
        sd(
            "activity.meta_num",
            ElemKind::U64,
            "Three values: the duration in time units as the bits of an f64, the time unit in femtoseconds, and the number of nets of the design at the read.",
        ),
        sd(
            "activity.nets.bytes",
            ElemKind::U8,
            "The text of the net names, the hierarchical `name` or `name[bit]`.",
        ),
        sd(
            "activity.nets.offsets",
            ElemKind::U64,
            "The end of the name of each net row.",
        ),
        sd(
            "activity.prob",
            ElemKind::U64,
            "The probability of 1 of each net row, as the bits of an f64.",
        ),
        sd(
            "activity.tg",
            ElemKind::U64,
            "The transport glitch count `TG` of each net row (0 when the entry has none), as the bits of an f64.",
        ),
        sd(
            "activity.txz",
            ElemKind::U64,
            "The time at X or Z of each net row (0 when none), as the bits of an f64. A waveform row also holds the time with no value (before the first value, or with the dump off).",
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
    /// `TX` plus `TZ` (and the time before the first value or with the dump off, for a waveform), in time units of the file.
    pub txz: f64,
    /// The excursions through X or Z that return to the value they left, 0 for a SAIF file.
    pub exc: f64,
}

/// What a netlist edit left of the annotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// The nets of the design when the file was read.
    pub nets_then: u64,
    /// The nets of the design now.
    pub nets_now: u64,
}

/// The activity of the nets read from a SAIF file or a waveform, stored in the design under the
/// extension `activity`; a design holds one. It names nets and keeps a fingerprint of the netlist at the read: a netlist edit
/// does not touch it, [`Annotation::apply`] says that the netlist changed (`PWR0061`) and
/// counts the names that no net has any more (`PWR0049`).
#[derive(Clone, Debug, Default)]
pub struct Annotation {
    meta: Column<Arc<str>>,
    num: Column<u64>,
    nets: Column<Arc<str>>,
    density: Column<u64>,
    prob: Column<u64>,
    ig: Column<u64>,
    tg: Column<u64>,
    txz: Column<u64>,
    exc: Column<u64>,
    cell_names: Column<Arc<str>>,
    cell_ends: Column<u64>,
    cell_words: Column<u64>,
    cell_num: Column<u64>,
}

/// The counts of the cells that a replay made, by instance name: see
/// [`crate::counted::CellCounts`] for the layout of the words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellRows {
    /// The cycles of the replay.
    pub cycles: u64,
    /// The name of each instance with counts, in design order.
    pub names: Vec<String>,
    /// The end of the words of each instance.
    pub ends: Vec<u64>,
    /// The words.
    pub words: Vec<u64>,
}

/// What a [`Annotation`] is made from.
pub struct AnnotationSource<'a> {
    /// The kind of source.
    pub kind: SourceKind,
    /// The file the activity was read from.
    pub file: &'a str,
    /// The scope of the file that is the top of the netlist.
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

impl Annotation {
    /// The annotation of `rows` read from a file.
    #[must_use]
    pub fn new(src: &AnnotationSource<'_>, rows: &[Row]) -> Self {
        let mut s = Self::default();
        for t in [
            src.file,
            src.scope,
            src.design,
            src.fingerprint,
            src.kind.name(),
        ] {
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
            s.exc.push(r.exc.to_bits());
        }
        s
    }

    /// The annotation with the counts of the cells of a replay.
    #[must_use]
    pub fn with_cells(mut self, cells: &CellRows) -> Self {
        self.cell_names = Column::default();
        self.cell_ends = Column::default();
        self.cell_words = Column::default();
        self.cell_num = Column::default();
        for n in &cells.names {
            self.cell_names.push(Arc::from(n.as_str()));
        }
        for &e in &cells.ends {
            self.cell_ends.push(e);
        }
        for &w in &cells.words {
            self.cell_words.push(w);
        }
        self.cell_num.push(cells.cycles);
        self
    }

    /// The number of instances with counts.
    #[must_use]
    pub fn cell_count(&self) -> u32 {
        self.cell_names.len()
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

    /// The kind of source the activity was read from.
    #[must_use]
    pub fn kind(&self) -> SourceKind {
        if self.text(4) == SourceKind::Waveform.name() {
            SourceKind::Waveform
        } else if self.text(4) == SourceKind::Replay.name() {
            SourceKind::Replay
        } else {
            // `load` refuses every other text, so this is the text `saif`.
            SourceKind::Saif
        }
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
    /// When `i` is not below [`Annotation::len`].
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
            exc: f(&self.exc),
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
                    source: if self.kind() == SourceKind::Replay {
                        ActivitySource::Simulated
                    } else {
                        ActivitySource::Annotated
                    },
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
        let (cells, cells_stale, cells_dropped) = self.apply_cells(d);
        Applied {
            nets: out,
            stale,
            changed,
            cells,
            cells_stale,
            cells_dropped,
        }
    }

    /// The counts of the cells as [`CellCounts`] by instance row of `d`, and the names that no
    /// instance of the top module has.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the ends are offsets into the words in memory, clamped to them"
    )]
    fn apply_cells(&self, d: &Design) -> (CellCounts, Fold, Option<u64>) {
        let n = self.cell_names.len() as usize;
        let mut stale = Fold::default();
        if n == 0 {
            return (CellCounts::default(), stale, None);
        }
        let top = d.top;
        let mut by_name: Vec<(Arc<str>, u32)> = sc_kernel::compact(d.insts.len() as usize, |i| {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            *d.insts.alive.get(i) && Some(*d.insts.parent.get(i)) == top
        })
        .into_iter()
        .map(|i| (Arc::clone(d.names.get(d.insts.name.get(i).raw())), i))
        .collect();
        sc_kernel::sort_by_key(&mut by_name, |x| x.0.clone());
        let hit: Vec<Option<u32>> = sc_kernel::map_range(n, |i| {
            let name = self.cell_names.get(u32::try_from(i).unwrap_or(u32::MAX));
            let at = by_name.partition_point(|x| x.0 < *name);
            by_name.get(at).filter(|x| x.0 == *name).map(|x| x.1)
        });
        for (i, h) in hit.iter().enumerate() {
            if h.is_none() {
                let i = u32::try_from(i).unwrap_or(u32::MAX);
                stale.add(None, self.cell_names.get(i).to_string());
            }
        }
        stale.first.clone_from(&stale.detail);
        let mut rows: Vec<(u32, u32)> = hit
            .iter()
            .enumerate()
            .filter_map(|(i, h)| h.map(|r| (r, u32::try_from(i).unwrap_or(u32::MAX))))
            .collect();
        sc_kernel::sort_by_key(&mut rows, |x| x.0);
        let words: Vec<u64> = self.cell_words.iter().copied().collect();
        let end_of = |i: u32| -> usize { *self.cell_ends.get(i) as usize };
        let range = |i: u32| -> std::ops::Range<usize> {
            let lo = if i == 0 { 0 } else { end_of(i - 1) };
            lo.min(words.len())..end_of(i).min(words.len())
        };
        let Some(csr) = sc_kernel::csr_by_rows(
            rows.len(),
            0u64,
            |k| u32::try_from(range(rows[k].1).len()).unwrap_or(0),
            |k, row| row.copy_from_slice(&words[range(rows[k].1)]),
        ) else {
            return (CellCounts::default(), stale, Some(words.len() as u64));
        };
        let cycles = self.cell_num.iter().next().copied().unwrap_or(0);
        let counts = CellCounts::new(
            cycles,
            self.duration_ns(),
            rows.iter().map(|r| r.0).collect(),
            csr.offsets[1..].iter().map(|&o| u64::from(o)).collect(),
            csr.items,
        );
        (counts, stale, None)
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
    /// The counts of the cells of a replay by instance row (empty for another source).
    pub cells: CellCounts,
    /// The instance names of the counts that the design does not have.
    pub cells_stale: Fold,
    /// The words of the counts, when they did not fit 32 bit offsets and none was used.
    pub cells_dropped: Option<u64>,
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = Annotation {
        meta: r.strings("activity.meta.offsets", "activity.meta.bytes")?,
        num: r.column("activity.meta_num", Some::<u64>)?,
        nets: r.strings("activity.nets.offsets", "activity.nets.bytes")?,
        density: r.column("activity.density", |v: u64| {
            let f = f64::from_bits(v);
            (f.is_finite() && f >= 0.0).then_some(v)
        })?,
        prob: r.column("activity.prob", |v: u64| {
            let f = f64::from_bits(v);
            (0.0..=1.0).contains(&f).then_some(v)
        })?,
        ig: r.column("activity.ig", Some::<u64>)?,
        tg: r.column("activity.tg", Some::<u64>)?,
        txz: r.column("activity.txz", Some::<u64>)?,
        exc: r.column("activity.exc", Some::<u64>)?,
        cell_names: r.strings("activity.cells.names.offsets", "activity.cells.names.bytes")?,
        cell_ends: r.column("activity.cells.ends", Some::<u64>)?,
        cell_words: r.column("activity.cells.words", Some::<u64>)?,
        cell_num: r.column("activity.cells.num", Some::<u64>)?,
    };
    if s.meta.len() != 5 {
        return Err(r.malformed("activity.meta.offsets", "not five texts"));
    }
    if ![
        SourceKind::Saif.name(),
        SourceKind::Waveform.name(),
        SourceKind::Replay.name(),
    ]
    .contains(&s.text(4))
    {
        return Err(r.malformed(
            "activity.meta.offsets",
            "the source kind is none of `saif`, `waveform` and `replay`",
        ));
    }
    if s.num.len() != 3 {
        return Err(r.malformed("activity.meta_num", "not three values"));
    }
    r.same_len(&[
        ("activity.nets.offsets", s.nets.len()),
        ("activity.density", s.density.len()),
        ("activity.prob", s.prob.len()),
        ("activity.ig", s.ig.len()),
        ("activity.tg", s.tg.len()),
        ("activity.txz", s.txz.len()),
        ("activity.exc", s.exc.len()),
    ])?;
    r.same_len(&[
        ("activity.cells.names.offsets", s.cell_names.len()),
        ("activity.cells.ends", s.cell_ends.len()),
    ])?;
    if s.cell_num.len() > 1 || (s.cell_num.is_empty() && !s.cell_names.is_empty()) {
        return Err(r.malformed(
            "activity.cells.num",
            "not one value (the cycles) for the counts of the cells",
        ));
    }
    // Every end is inside the words and no end is below the one before.
    let words = u64::from(s.cell_words.len());
    let mut last = 0;
    for &e in s.cell_ends.iter() {
        if e < last || e > words {
            return Err(r.malformed(
                "activity.cells.ends",
                "an end is below the one before or past the words",
            ));
        }
        if e - last < 2 {
            return Err(r.malformed(
                "activity.cells.ends",
                "an instance has fewer than the two words of its key and mask",
            ));
        }
        last = e;
    }
    Ok(Arc::new(s))
}

impl Extension for Annotation {
    fn def(&self) -> &'static ExtensionDef {
        &ACTIVITY
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (meta_offsets, meta_bytes) =
            RawSection::strings("activity.meta.offsets", "activity.meta.bytes", &self.meta)?;
        let (nets_offsets, nets_bytes) =
            RawSection::strings("activity.nets.offsets", "activity.nets.bytes", &self.nets)?;
        let (cells_offsets, cells_bytes) = RawSection::strings(
            "activity.cells.names.offsets",
            "activity.cells.names.bytes",
            &self.cell_names,
        )?;
        Ok(vec![
            RawSection::pod("activity.cells.ends", ElemKind::U64, &self.cell_ends),
            cells_bytes,
            cells_offsets,
            RawSection::pod("activity.cells.num", ElemKind::U64, &self.cell_num),
            RawSection::pod("activity.cells.words", ElemKind::U64, &self.cell_words),
            RawSection::pod("activity.density", ElemKind::U64, &self.density),
            RawSection::pod("activity.exc", ElemKind::U64, &self.exc),
            RawSection::pod("activity.ig", ElemKind::U64, &self.ig),
            meta_bytes,
            meta_offsets,
            RawSection::pod("activity.meta_num", ElemKind::U64, &self.num),
            nets_bytes,
            nets_offsets,
            RawSection::pod("activity.prob", ElemKind::U64, &self.prob),
            RawSection::pod("activity.tg", ElemKind::U64, &self.tg),
            RawSection::pod("activity.txz", ElemKind::U64, &self.txz),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<Annotation>().is_some_and(|o| {
            self.meta.iter().eq(o.meta.iter())
                && self.num.iter().eq(o.num.iter())
                && self.nets.iter().eq(o.nets.iter())
                && self.density.iter().eq(o.density.iter())
                && self.prob.iter().eq(o.prob.iter())
                && self.ig.iter().eq(o.ig.iter())
                && self.tg.iter().eq(o.tg.iter())
                && self.txz.iter().eq(o.txz.iter())
                && self.exc.iter().eq(o.exc.iter())
                && self.cell_names.iter().eq(o.cell_names.iter())
                && self.cell_ends.iter().eq(o.cell_ends.iter())
                && self.cell_words.iter().eq(o.cell_words.iter())
                && self.cell_num.iter().eq(o.cell_num.iter())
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
        Self::of_source(d, SourceKind::Saif)
    }

    /// [`DesignNets::of`] for the match of a source of `kind`: the error has the code of that
    /// source.
    ///
    /// # Errors
    /// `PWR0058` (`PWR0091` for a waveform, `PWR0104` for a replay) when a module has more than one
    /// instance.
    pub fn of_source(d: &Design, kind: SourceKind) -> Result<Self, Diagnostic> {
        let prefix = sc_db::hier::module_prefixes(d).map_err(|s| {
            Diagnostic::new(
                match kind {
                    SourceKind::Saif => SAIF_SHARED_MODULE,
                    SourceKind::Waveform => crate::codes::WAVE_SHARED_MODULE,
                    SourceKind::Replay => crate::codes::REPLAY_SHARED_MODULE,
                },
                format!(
                    "the module `{}` is instantiated more than once ({} instances beyond the \
                     first; the first of them is `{}`), so its nets have no one hierarchical \
                     name. Run the `uniquify` stage of `synthesize` first",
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
    /// Not counted: a signal of a kind the activity does not count (real, string, event).
    Uncounted,
    /// Not used: the trace gives the bit no value in the window.
    Unobserved,
}

impl Class {
    /// Every class in report order.
    pub const ALL: [Class; 21] = [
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
        Class::Uncounted,
        Class::Unobserved,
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
            Class::Uncounted => "uncounted_kind",
            Class::Unobserved => "unobserved",
        }
    }

    /// True when an entry of a source of this kind can end in the class. A class that a source
    /// cannot reach has no code and no output field for it; an entry in one is a fault of the
    /// program (`PWR0099`), never a silent skip.
    ///
    /// A SAIF file has no signal of an uncounted kind and no time with no value. A waveform has
    /// no ports and no divider (its names are read in the normalised form), and the reader gives
    /// every bit one value at every tick of the window, so a bit has no `TC` to lose, no value
    /// that is not finite and no times that do not add up.
    #[must_use]
    pub fn reachable(self, kind: SourceKind) -> bool {
        match kind {
            SourceKind::Saif => !matches!(self, Class::Uncounted | Class::Unobserved),
            SourceKind::Waveform | SourceKind::Replay => !matches!(
                self,
                Class::Divider
                    | Class::Port
                    | Class::TcNoTimes
                    | Class::NoTc
                    | Class::Mismatch
                    | Class::BadValue
            ),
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
    /// A waveform signal with excursions through X or Z that return to the value they left:
    /// counted per net, not toggles.
    Excursions,
    /// A waveform signal that shares its trace identifier with other names: each name keeps
    /// its own net.
    Alias,
    /// A bit of a vector signal of a waveform, matched to a bit of a bus of the netlist.
    MultiBit,
}

impl Flag {
    /// Every flag in report order.
    pub const ALL: [Flag; 8] = [
        Flag::UnknownTime,
        Flag::Tb,
        Flag::Ik,
        Flag::StateToggles,
        Flag::PathToggles,
        Flag::Excursions,
        Flag::Alias,
        Flag::MultiBit,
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

/// What the match found.
#[derive(Debug)]
pub struct Report {
    /// The kind of source.
    pub kind: SourceKind,
    /// The entries of the file, in and out of the scope (for a waveform, the bits of its
    /// signals; a signal that is not a bit vector is one entry).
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
    /// The sum of the excursions over the annotated nets (a waveform only).
    pub exc_total: f64,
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

/// The result of [`annotate_saif`] and [`annotate_wave`].
#[derive(Debug)]
pub struct Matched {
    /// The activity to store.
    pub annotation: Annotation,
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
    exc: f64,
}

/// The values of an entry, or the class that says why it has none.
fn measure(a: &Values, duration: f64, dur_ns: f64) -> Result<Measured, Class> {
    let all = [a.t0, a.t1, a.tx, a.tz, a.tc, a.ig, a.tg];
    if all.iter().flatten().any(|v| !v.is_finite() || *v < 0.0) {
        return Err(Class::BadValue);
    }
    let Some(tc) = a.tc else {
        return Err(Class::NoTc);
    };
    let (Some(t0), Some(t1)) = (a.t0, a.t1) else {
        return Err(Class::TcNoTimes);
    };
    let txz = a.tx.unwrap_or(0.0) + a.tz.unwrap_or(0.0) + a.unset;
    let sum = t0 + t1 + txz;
    if (sum - duration).abs() > 1e-6 * duration.max(1.0) {
        return Err(Class::Mismatch);
    }
    let known = t0 + t1;
    if known <= 0.0 {
        return Err(if a.unset >= duration {
            Class::Unobserved
        } else {
            Class::AllUnknown
        });
    }
    Ok(Measured {
        density: tc / dur_ns,
        prob: t1 / known,
        ig: a.ig.unwrap_or(0.0),
        tg: a.tg.unwrap_or(0.0),
        txz,
        exc: a.exc,
    })
}

/// What the entries of an instance are read from.
enum Body<'a> {
    /// The nets and ports of an instance of a SAIF file.
    Saif(&'a Instance),
    /// The bits of the signals of one scope of a waveform.
    Wave(wave::Run<'a>),
}

/// An instance of the file, with what its entries need.
struct Inst<'a> {
    body: Body<'a>,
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

/// The name of an entry inside its instance.
enum Local<'a> {
    /// As a SAIF file spells it.
    Saif(&'a str),
    /// A waveform name, already in the normalised form, and whether the file spells it as an
    /// escaped identifier.
    Wave { norm: String, escaped: bool },
}

impl Local<'_> {
    /// The text the key of the entry is made from: the normalised form with `/` between names,
    /// borrowed when the file spelled it so already.
    fn key_text(&self, divider: char) -> Cow<'_, str> {
        match self {
            Local::Saif(l) if divider == '/' && !l.contains('\\') => Cow::Borrowed(l),
            Local::Saif(l) => Cow::Owned(names::normalised(l, divider)),
            Local::Wave { norm, .. } => Cow::Borrowed(norm),
        }
    }

    /// The normalised form, always.
    fn normalised(&self, divider: char) -> Cow<'_, str> {
        match self {
            Local::Saif(l) => Cow::Owned(names::normalised(l, divider)),
            Local::Wave { norm, .. } => Cow::Borrowed(norm),
        }
    }

    /// True when the file wrote an escape (a backslash) in the name.
    fn escaped(&self) -> bool {
        match self {
            Local::Saif(l) => l.contains('\\'),
            Local::Wave { norm, escaped } => *escaped || norm.contains('\\'),
        }
    }

    /// True when the name has more than one segment with the divider of the file.
    fn split(&self, divider: char) -> bool {
        match self {
            Local::Saif(l) => names::segments(l, divider).nth(1).is_some(),
            Local::Wave { .. } => false,
        }
    }
}

/// The values of an entry, whatever the source: a SAIF entry has them as it gives them, a
/// waveform bit has all of them.
#[derive(Clone, Copy, Debug, Default)]
struct Values {
    t0: Option<f64>,
    t1: Option<f64>,
    tx: Option<f64>,
    tz: Option<f64>,
    tc: Option<f64>,
    ig: Option<f64>,
    tg: Option<f64>,
    /// Time with no value: before the first value, or with the dump off (a waveform only).
    unset: f64,
    /// Excursions through X or Z that return to the value they left (a waveform only).
    exc: f64,
}

/// One entry of the source: a net or port of a SAIF instance, a bit of a signal of a waveform.
struct Entry<'a> {
    kind: EntryKind,
    local: Local<'a>,
    values: Values,
    /// `TB` (1), `IK` (2), state toggles (4), path toggles (8), alias (16), multi-bit (32).
    flags: u8,
}

const FLAG_ALIAS: u8 = 16;
const FLAG_MULTI_BIT: u8 = 32;

impl Inst<'_> {
    fn len(&self) -> usize {
        match &self.body {
            Body::Saif(t) => t.nets.len() + t.ports.len(),
            Body::Wave(r) => r.len(),
        }
    }

    fn entry(&self, i: usize) -> Entry<'_> {
        match &self.body {
            Body::Saif(t) => {
                let nn = t.nets.len();
                let (kind, local, act, toggles) = if i < nn {
                    let n = &t.nets[i];
                    (EntryKind::Net, &*n.name, n.activity, 0)
                } else {
                    let p = &t.ports[i - nn];
                    let t = u8::from(!p.cond.is_empty()) | (u8::from(!p.paths.is_empty()) << 1);
                    (EntryKind::Port, &*p.name, p.activity, t)
                };
                Entry {
                    kind,
                    local: Local::Saif(local),
                    values: saif::values(&act),
                    flags: u8::from(act.tb().is_some())
                        | (u8::from(act.ik().is_some()) << 1)
                        | (toggles << 2),
                }
            }
            Body::Wave(r) => r.entry(i),
        }
    }

    /// The name of entry `i` as the file spells it, with its instance path.
    fn file_name(&self, i: usize, divider: char) -> String {
        match &self.body {
            Body::Saif(t) => {
                let nn = t.nets.len();
                let local = if i < nn {
                    &*t.nets[i].name
                } else {
                    &*t.ports[i - nn].name
                };
                format!("{}{divider}{local}", self.scope)
            }
            Body::Wave(r) => r.file_name(&self.scope, i),
        }
    }
}

/// The name of entry `seq` of the file as the file spells it.
fn file_name(insts: &[Inst<'_>], seq: usize, divider: char) -> String {
    let k = insts.partition_point(|i| i.seq0 <= seq).saturating_sub(1);
    let i = &insts[k];
    i.file_name(seq - i.seq0, divider)
}

/// What a source gives the match besides the entries of its instances: the entries that need no
/// values to be classed (a signal outside the scope, a signal of a kind the activity does not
/// count), as a class with its count and first names.
struct Pre {
    class: Class,
    count: u64,
    first: Vec<String>,
    /// One line for each of them, when the list is asked for.
    lines: Vec<String>,
}

/// What the match is made from: the instances of the source with their entries, and the
/// constants of the file.
struct Input<'a> {
    kind: SourceKind,
    insts: Vec<Inst<'a>>,
    pre: Vec<Pre>,
    divider: char,
    /// The duration in time units of the file, and the time unit in femtoseconds.
    duration: f64,
    unit_fs: u64,
    file: &'a str,
    scope: &'a str,
    design: &'a str,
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
    /// `TB` (1), `IK` (2), state toggles (4), path toggles (8), alias (16), multi-bit (32).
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
    fn key(inst: &Inst<'_>, local: &Local<'_>, divider: char) -> String {
        let text = local.key_text(divider);
        let ld: Cow<'_, str> = if text.contains('\\') {
            Cow::Owned(names::decode(&text))
        } else {
            text
        };
        if inst.rel_path.is_empty() {
            ld.into_owned()
        } else {
            format!("{}/{ld}", inst.rel_path)
        }
    }

    /// `base[index]` of a name that ends in a bus bit, in the form of the design: the instance
    /// path, the other segments of the name, the decoded base and the index without zeros.
    fn bus_key(inst: &Inst<'_>, local: &Local<'_>, divider: char) -> Option<String> {
        let ln = local.normalised(divider);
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
    fn name_label(&self, inst: &Inst<'_>, local: &Local<'_>, net: u32) -> Class {
        let escape = inst.esc || local.escaped();
        let split = self.divider != '/' && (!inst.rel_path.is_empty() || local.split(self.divider));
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
    fn pin(&self, inst: &Inst<'_>, local: &Local<'_>) -> Found {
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
        let ld = names::decode(&local.normalised(self.divider));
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

    fn find(&self, kind: EntryKind, inst: &Inst<'_>, local: &Local<'_>) -> Found {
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
                let e = inst.entry(i);
                match self.find(e.kind, inst, &e.local) {
                    Found::No(class) => plain(class),
                    Found::Net(net, rule) => match measure(&e.values, self.duration, self.dur_ns) {
                        Ok(m) => Out {
                            class: rule,
                            net,
                            m: Some(m),
                            flags: e.flags,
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

/// Matches the entries of a source to the nets of the design `d`: the one matcher of both
/// sources.
///
/// # Errors
/// `PWR0058` for a design with a module of two instances.
#[allow(
    clippy::too_many_lines,
    reason = "the tables, the tasks, the owners, the folds and the names, in the order they happen"
)]
fn run(src: Input<'_>, d: &Design, want_list: bool) -> Result<Matched, Diagnostic> {
    let Input {
        kind,
        insts,
        pre,
        divider,
        duration,
        unit_fs,
        file,
        scope,
        design,
    } = src;
    let dur_ns = duration_ns(duration, unit_fs);
    let entries: usize = insts.iter().map(Inst::len).sum();
    let pre_entries: u64 = pre.iter().map(|p| p.count).sum();

    // The nets and the lookups over them, built in parallel.
    let nets = DesignNets::of_source(d, kind)?;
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
    let (mut ig_total, mut tg_total, mut exc_total, mut txz_total) = (0.0, 0.0, 0.0, 0.0);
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
            exc_total += m.exc;
            txz_total += duration_ns(m.txz, unit_fs);
            let on = [
                (m.txz > 0.0, Flag::UnknownTime),
                (o.flags & 1 != 0, Flag::Tb),
                (o.flags & 2 != 0, Flag::Ik),
                (o.flags & 4 != 0, Flag::StateToggles),
                (o.flags & 8 != 0, Flag::PathToggles),
                (m.exc > 0.0, Flag::Excursions),
                (o.flags & FLAG_ALIAS != 0, Flag::Alias),
                (o.flags & FLAG_MULTI_BIT != 0, Flag::MultiBit),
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
    // The entries a source classed before the match (a waveform: outside the scope, of a kind
    // the activity does not count): their count and first names.
    for p in &pre {
        let f = &mut classes[p.class as usize];
        f.count += p.count;
        f.first.extend(
            p.first
                .iter()
                .take(FIRST.saturating_sub(f.first.len()))
                .cloned(),
        );
    }
    // A class the source cannot reach holds no entry: it has no code, so an entry in it would
    // be left out of the notes. The step fails instead.
    for c in Class::ALL {
        let f = &classes[c as usize];
        if f.count > 0 && !c.reachable(kind) {
            return Err(Diagnostic::new(
                crate::codes::CLASS_UNREACHABLE,
                format!(
                    "{} {} of {} are in the class `{}`, which a {} source cannot reach; the first: {}",
                    f.count,
                    kind.entries(),
                    file,
                    c.name(),
                    kind.label(),
                    f.first.join(", ")
                ),
            ));
        }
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
        for p in &pre {
            list.extend(p.lines.iter().cloned());
        }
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
                            // The excursions are a waveform field: a SAIF list has none.
                            let exc = if kind == SourceKind::Waveform {
                                format!("\t{}", m.exc)
                            } else {
                                String::new()
                            };
                            format!(
                                "net\t{name}\tannotated\t{}\t{}\t{}\t{}\t{}{exc}",
                                m.density,
                                m.prob,
                                m.ig,
                                m.tg,
                                duration_ns(m.txz, unit_fs),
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
            exc: m.exc,
        }
    });
    let annotation = Annotation::new(
        &AnnotationSource {
            kind,
            file,
            scope,
            design,
            fingerprint: &fingerprint(d, &nets),
            duration,
            unit_fs,
            design_nets: n_nets as u64,
        },
        &row_list,
    );
    let report = Report {
        kind,
        entries: entries as u64 + pre_entries,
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
        exc_total,
        txz_total_ns: txz_total,
        duration_ns: dur_ns,
    };
    debug_assert!(report.adds_up(), "the counts of the match add up");
    Ok(Matched {
        annotation,
        report,
        list,
    })
}

/// The codes of the report of one source. The explanation of a code names its source, so each
/// source has codes of its own; a code that only one source can raise is `None` for the other.
pub struct Codes {
    pub(crate) matched: Option<Code>,
    pub(crate) outside: Option<Code>,
    pub(crate) no_net: Option<Code>,
    pub(crate) cell_internal: Option<Code>,
    pub(crate) input_pin: Option<Code>,
    pub(crate) pin_no_net: Option<Code>,
    pub(crate) duplicate: Option<Code>,
    pub(crate) duplicate_same: Option<Code>,
    pub(crate) all_unknown: Option<Code>,
    pub(crate) net_no_entry: Option<Code>,
    pub(crate) shared_name: Option<Code>,
    pub(crate) joined: Option<Code>,
    pub(crate) supply: Option<Code>,
    pub(crate) unknown_time: Option<Code>,
    pub(crate) none_annotated: Option<Code>,
    pub(crate) share_low: Option<Code>,
    pub(crate) low_share: Option<Code>,
    pub(crate) stale: Code,
    pub(crate) changed: Code,
    /// `power.report` uses the annotation.
    pub in_use: Code,
    /// An annotated clock net runs at another rate than its clock.
    pub clock_mismatch: Code,
    // Only a SAIF file has these.
    tc_no_times: Option<Code>,
    no_tc: Option<Code>,
    duration: Option<Code>,
    bad_value: Option<Code>,
    glitches: Option<Code>,
    unused: Option<Code>,
    // Only a waveform has these.
    unobserved: Option<Code>,
    uncounted: Option<Code>,
    excursions: Option<Code>,
    alias: Option<Code>,
    multi_bit: Option<Code>,
}

static SAIF_CODES: Codes = Codes {
    matched: Some(crate::codes::SAIF_MATCHED),
    outside: Some(crate::codes::SAIF_OUTSIDE),
    no_net: Some(crate::codes::SAIF_NO_NET),
    cell_internal: Some(crate::codes::SAIF_CELL_INTERNAL),
    input_pin: Some(crate::codes::SAIF_INPUT_PIN),
    pin_no_net: Some(crate::codes::SAIF_PIN_NO_NET),
    duplicate: Some(crate::codes::SAIF_DUPLICATE),
    duplicate_same: Some(crate::codes::SAIF_DUPLICATE_SAME),
    all_unknown: Some(crate::codes::SAIF_ALL_UNKNOWN),
    net_no_entry: Some(crate::codes::SAIF_NET_NOT_IN_FILE),
    shared_name: Some(crate::codes::SAIF_SHARED_NAME),
    joined: Some(crate::codes::SAIF_JOINED),
    supply: Some(crate::codes::SAIF_SUPPLY),
    unknown_time: Some(crate::codes::SAIF_UNKNOWN_TIME),
    none_annotated: Some(crate::codes::SAIF_NONE_ANNOTATED),
    share_low: Some(crate::codes::SAIF_SHARE_LOW),
    low_share: Some(crate::codes::SAIF_LOW_SHARE),
    stale: crate::codes::SAIF_STALE,
    changed: crate::codes::SAIF_CHANGED,
    in_use: crate::codes::SAIF_IN_USE,
    clock_mismatch: crate::codes::SAIF_CLOCK_MISMATCH,
    tc_no_times: Some(crate::codes::SAIF_TC_NO_TIMES),
    no_tc: Some(crate::codes::SAIF_NO_TC),
    duration: Some(crate::codes::SAIF_DURATION),
    bad_value: Some(crate::codes::SAIF_BAD_VALUE),
    glitches: Some(crate::codes::SAIF_GLITCHES),
    unused: Some(crate::codes::SAIF_UNUSED),
    unobserved: None,
    uncounted: None,
    excursions: None,
    alias: None,
    multi_bit: None,
};

static WAVE_CODES: Codes = Codes {
    matched: Some(crate::codes::WAVE_MATCHED),
    outside: Some(crate::codes::WAVE_OUTSIDE),
    no_net: Some(crate::codes::WAVE_NO_NET),
    cell_internal: Some(crate::codes::WAVE_CELL_INTERNAL),
    input_pin: Some(crate::codes::WAVE_INPUT_PIN),
    pin_no_net: Some(crate::codes::WAVE_PIN_NO_NET),
    duplicate: Some(crate::codes::WAVE_DUPLICATE),
    duplicate_same: Some(crate::codes::WAVE_DUPLICATE_SAME),
    all_unknown: Some(crate::codes::WAVE_ALL_UNKNOWN),
    net_no_entry: Some(crate::codes::WAVE_NET_NO_SIGNAL),
    shared_name: Some(crate::codes::WAVE_SHARED_NAME),
    joined: Some(crate::codes::WAVE_JOINED),
    supply: Some(crate::codes::WAVE_SUPPLY),
    unknown_time: Some(crate::codes::WAVE_UNKNOWN_TIME),
    none_annotated: Some(crate::codes::WAVE_NONE_ANNOTATED),
    share_low: Some(crate::codes::WAVE_SHARE_LOW),
    low_share: Some(crate::codes::WAVE_LOW_SHARE),
    stale: crate::codes::WAVE_STALE,
    changed: crate::codes::WAVE_CHANGED,
    in_use: crate::codes::WAVE_IN_USE,
    clock_mismatch: crate::codes::WAVE_CLOCK_MISMATCH,
    tc_no_times: None,
    no_tc: None,
    duration: None,
    bad_value: None,
    glitches: None,
    unused: None,
    unobserved: Some(crate::codes::WAVE_UNOBSERVED),
    uncounted: Some(crate::codes::WAVE_UNCOUNTED),
    excursions: Some(crate::codes::WAVE_EXCURSIONS),
    alias: Some(crate::codes::WAVE_ALIAS),
    multi_bit: Some(crate::codes::WAVE_MULTI_BIT),
};

/// The codes of a replay. A replay builds its annotation from the replayed nets and makes no
/// match of entries, so every code of the match is `None`; the codes it raises are its own.
static REPLAY_CODES: Codes = Codes {
    matched: None,
    outside: None,
    no_net: None,
    cell_internal: None,
    input_pin: None,
    pin_no_net: None,
    duplicate: None,
    duplicate_same: None,
    all_unknown: None,
    net_no_entry: None,
    shared_name: None,
    joined: None,
    supply: None,
    unknown_time: None,
    none_annotated: None,
    share_low: None,
    low_share: None,
    stale: crate::codes::REPLAY_STALE,
    changed: crate::codes::REPLAY_CHANGED,
    in_use: crate::codes::REPLAY_IN_USE,
    clock_mismatch: crate::codes::REPLAY_CLOCK_MISMATCH,
    tc_no_times: None,
    no_tc: None,
    duration: None,
    bad_value: None,
    glitches: None,
    unused: None,
    unobserved: None,
    uncounted: None,
    excursions: None,
    alias: None,
    multi_bit: None,
};

impl Codes {
    /// A code of the match, for a source that has it. A source without it never gets a report of
    /// a match (a replay makes none), so the stand-in is the error for a class a source cannot
    /// reach, never a panic.
    fn of(code: Option<&Code>) -> Code {
        code.cloned().unwrap_or(crate::codes::CLASS_UNREACHABLE)
    }
}

/// The codes of the reports of `kind`.
#[must_use]
pub fn codes(kind: SourceKind) -> &'static Codes {
    match kind {
        SourceKind::Saif => &SAIF_CODES,
        SourceKind::Waveform => &WAVE_CODES,
        SourceKind::Replay => &REPLAY_CODES,
    }
}

/// The refusal of a read that gives activity to no net or whose annotated share of the nets is
/// below `min`, and the warning for a low share when there is no minimum.
///
/// # Errors
/// `PWR0056` (`PWR0085` for a waveform) when no net is annotated, `PWR0045` (`PWR0086`) when
/// the share is below `min`.
pub fn check_share(
    report: &Report,
    file: &str,
    scope: &str,
    min: Option<f64>,
) -> Result<Option<Diagnostic>, Diagnostic> {
    let c = codes(report.kind);
    let noun = report.kind.entries();
    if report.annotated == 0 {
        let under = report.entries - report.class(Class::Outside).count;
        return Err(Diagnostic::new(
            Codes::of(c.none_annotated.as_ref()),
            format!(
                "no {} of {file} gives activity to a net of the design at the scope \
                 `{scope}`; the {under} {noun} under the scope by class: {}",
                report.kind.entry(),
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
            Codes::of(c.share_low.as_ref()),
            format!("{text}, below the minimum of {:.1} percent", 100.0 * min),
        )),
        None if report.net_share() < 0.5 => Ok(Some(Diagnostic::new(
            Codes::of(c.low_share.as_ref()),
            format!(
                "{text}, and no `min_annotated_share` was given; the other nets take \
                 propagation from them"
            ),
        ))),
        _ => Ok(None),
    }
}

/// The note for the counts of cells whose instance the design does not have (`PWR0106`).
#[must_use]
pub fn cells_stale_note(applied: &Applied) -> Option<Diagnostic> {
    (applied.cells_stale.count > 0).then(|| {
        Diagnostic::new(
            crate::codes::COUNTS_STALE_INSTS,
            format!(
                "{} instances of the replay annotation are not instances of the design any more, \
                 so their counts are not used; the first: {}",
                applied.cells_stale.count,
                applied.cells_stale.first.join(", ")
            ),
        )
    })
}

/// The warning for counts of a replay that are too many to read, so that none is used.
#[must_use]
pub fn cells_dropped_note(applied: &Applied) -> Option<Diagnostic> {
    applied.cells_dropped.map(|n| {
        Diagnostic::new(
            crate::codes::COUNTS_TOO_LARGE,
            format!(
                "the counts of the cells of the replay are {n} words, more than the 32 bit \
                 offsets that read them take, so none of them is used and every part takes the \
                 probability model"
            ),
        )
    })
}

/// The note for rows of the annotation that no net of the design has.
#[must_use]
pub fn stale_note(applied: &Applied, kind: SourceKind) -> Option<Diagnostic> {
    (applied.stale.count > 0).then(|| {
        Diagnostic::new(
            codes(kind).stale.clone(),
            format!(
                "{} nets of the {} annotation are not nets of the design any more; the first: {}",
                applied.stale.count,
                kind.label(),
                applied.stale.first.join(", ")
            ),
        )
    })
}

/// The warning for a netlist that is not the one of the read.
#[must_use]
pub fn changed_note(applied: &Applied, ann: &Annotation) -> Option<Diagnostic> {
    applied.changed.as_ref().map(|c| {
        Diagnostic::new(
            codes(ann.kind()).changed.clone(),
            format!(
                "the netlist changed since {} read {} at the scope `{}`: it had {} \
                 nets and has {}, and {} names of the annotation are not nets any more; the \
                 annotation names nets, so it may give activity to a net that is driven \
                 differently now, and nets made since take propagation. {}",
                ann.kind().command(),
                ann.file(),
                ann.scope(),
                c.nets_then,
                c.nets_now,
                applied.stale.count,
                if ann.kind() == SourceKind::Replay {
                    "Replay the trace again"
                } else {
                    "Read the file again"
                }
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
        let c = codes(self.kind);
        let noun = self.kind.entries();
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
                Codes::of(c.matched.as_ref()),
                format!(
                    "{} {noun} are matched to nets, by rule: {}",
                    matched,
                    rules.join("; ")
                ),
            ));
        }
        // A class only the other source can reach has no code here and no entries: a count
        // without a code would be a silent skip, so it is a test failure.
        let mut line = |code: Option<&Code>, class: Class, what: &str| {
            let f = self.class(class);
            if f.count > 0 {
                let Some(code) = code else {
                    out.push(Diagnostic::new(
                        crate::codes::CLASS_UNREACHABLE,
                        format!(
                            "{} {noun} are in the class `{}`, which has no code for a {} source",
                            f.count,
                            class.name(),
                            self.kind.label()
                        ),
                    ));
                    return;
                };
                out.push(Diagnostic::new(
                    code.clone(),
                    format!(
                        "{} {noun} {what}; the first: {}",
                        f.count,
                        f.first.join(", ")
                    ),
                ));
            }
        };
        line(
            c.outside.as_ref(),
            Class::Outside,
            "are not under the scope and are left out",
        );
        line(
            c.uncounted.as_ref(),
            Class::Uncounted,
            "are signals of a kind the activity does not count (real, string, event) and are left out",
        );
        line(
            c.no_net.as_ref(),
            Class::NoNet,
            "have no net of the netlist and are left out",
        );
        line(
            c.cell_internal.as_ref(),
            Class::CellInternal,
            "are inside a cell of the netlist, at any depth, give no net and are left out",
        );
        line(
            c.input_pin.as_ref(),
            Class::InputPin,
            "name an input pin of a cell of the netlist and are left out",
        );
        line(
            c.pin_no_net.as_ref(),
            Class::PinNoNet,
            "name an output pin of a cell of the netlist that drives no net and are left out",
        );
        line(
            c.duplicate.as_ref(),
            Class::DuplicateDiff,
            "reach a net that an earlier usable entry owns (the first usable entry of the walk wins) with other values and are left out",
        );
        line(
            c.duplicate_same.as_ref(),
            Class::DuplicateSame,
            "reach a net that an earlier usable entry owns with the same values and are left out",
        );
        line(
            c.tc_no_times.as_ref(),
            Class::TcNoTimes,
            "have TC without T0 or T1 and are not used",
        );
        line(c.no_tc.as_ref(), Class::NoTc, "have no TC and are not used");
        line(
            c.duration.as_ref(),
            Class::Mismatch,
            "have times that do not add up to the duration and are not used",
        );
        line(
            c.all_unknown.as_ref(),
            Class::AllUnknown,
            "have no time at a known value and are not used",
        );
        line(
            c.unobserved.as_ref(),
            Class::Unobserved,
            "have no value in the window (the trace has none, or the dump is off) and are not used",
        );
        line(
            c.bad_value.as_ref(),
            Class::BadValue,
            "have a negative or not finite value and are not used",
        );
        let nets = |code: Option<&Code>, f: &Fold, what: &str| {
            (f.count > 0).then(|| {
                Diagnostic::new(
                    code.cloned().unwrap_or(crate::codes::CLASS_UNREACHABLE),
                    format!(
                        "{} of {} nets {what}; the first: {}",
                        f.count,
                        self.nets,
                        f.first.join(", ")
                    ),
                )
            })
        };
        let no_entry = match self.kind {
            SourceKind::Saif => {
                "have no entry in the file and take propagation from the annotated nets"
            }
            SourceKind::Waveform | SourceKind::Replay => {
                "have no signal in the trace and take propagation from the annotated nets"
            }
        };
        out.extend(nets(c.net_no_entry.as_ref(), &self.no_entry, no_entry));
        out.extend(nets(
            c.shared_name.as_ref(),
            &self.shared_name,
            "have the name of an earlier net, so no entry can be given to them",
        ));
        out.extend(nets(
            c.joined.as_ref(),
            &self.joined,
            "have no usable entry of their own and take the activity of the annotated net a module boundary joins them to",
        ));
        out.extend(nets(
            c.supply.as_ref(),
            &self.supply,
            "are supply nets (a supply pin of a cell, no signal pin): they need no entry and are left out of the share",
        ));
        let unknown = self.flag(Flag::UnknownTime);
        if unknown.count > 0 {
            out.push(Diagnostic::new(
                Codes::of(c.unknown_time.as_ref()),
                format!(
                    "{} used {noun} have time at X or Z{}, which the probability leaves out \
                     ({:.6} ns in all); the first: {}",
                    unknown.count,
                    if self.kind == SourceKind::Waveform {
                        " or with no value (before the first value, or with the dump off)"
                    } else {
                        ""
                    },
                    self.txz_total_ns,
                    unknown.first.join(", ")
                ),
            ));
        }
        if let Some(code) = &c.glitches
            && (self.ig_total > 0.0 || self.tg_total > 0.0)
        {
            out.push(Diagnostic::new(
                code.clone(),
                format!(
                    "glitch edges of the annotated nets: IG {} and TG {} in total, kept per net \
                     and not added to the density",
                    self.ig_total, self.tg_total
                ),
            ));
        }
        let exc = self.flag(Flag::Excursions);
        if let (Some(code), true) = (&c.excursions, exc.count > 0) {
            out.push(Diagnostic::new(
                code.clone(),
                format!(
                    "{} used signal bits have excursions through X or Z that return to the value \
                     they left ({} in all); they are kept per net, are no toggles and are not \
                     glitches; the first: {}",
                    exc.count,
                    self.exc_total,
                    exc.first.join(", ")
                ),
            ));
        }
        let alias = self.flag(Flag::Alias);
        if let (Some(code), true) = (&c.alias, alias.count > 0) {
            out.push(Diagnostic::new(
                code.clone(),
                format!(
                    "{} used signal bits are names of a signal that has other names (one trace \
                     identifier); each name keeps its own net; the first: {}",
                    alias.count,
                    alias.first.join(", ")
                ),
            ));
        }
        let multi = self.flag(Flag::MultiBit);
        if let (Some(code), true) = (&c.multi_bit, multi.count > 0) {
            out.push(Diagnostic::new(
                code.clone(),
                format!(
                    "{} used signal bits are bits of a vector signal, each matched to its own \
                     net; the first: {}",
                    multi.count,
                    multi.first.join(", ")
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
        if let (Some(code), false) = (&c.unused, unused.is_empty()) {
            out.push(Diagnostic::new(
                code.clone(),
                format!(
                    "used entries have attributes that are not used: {}",
                    unused.join("; ")
                ),
            ));
        }
        out
    }
}

/// The note for an activity annotation that a read replaces: a design holds one, whatever its
/// source (`io.read_saif`, `io.read_waveform` and `power.replay`).
#[must_use]
pub fn replaced_note(d: &sc_db::Design, kind: SourceKind, file: &str) -> Option<Diagnostic> {
    let old = d.ext::<Annotation>(&ACTIVITY)?;
    Some(Diagnostic::new(
        crate::codes::ANNOTATION_REPLACED,
        format!(
            "the activity of {} (a {} read at the scope `{}`) is replaced by the activity of {} \
             (a {} read); a design holds one activity annotation",
            old.file(),
            old.kind().label(),
            old.scope(),
            file,
            kind.label()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_saif::Attr;

    fn act(v: &[(Attr, f64)]) -> Values {
        let mut a = sc_saif::Activity::default();
        for (k, x) in v {
            assert!(a.set(*k, *x));
        }
        saif::values(&a)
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
            exc: 4.0,
        }];
        let a = Annotation::new(
            &AnnotationSource {
                kind: SourceKind::Waveform,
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
        assert_eq!(a.kind(), SourceKind::Waveform);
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

    /// Every code of a source, by an exhaustive destructuring: a new field is a compile error
    /// here, so it cannot escape the check below.
    fn all(c: &Codes) -> Vec<&Code> {
        let Codes {
            matched,
            outside,
            no_net,
            cell_internal,
            input_pin,
            pin_no_net,
            duplicate,
            duplicate_same,
            all_unknown,
            net_no_entry,
            shared_name,
            joined,
            supply,
            unknown_time,
            none_annotated,
            share_low,
            low_share,
            stale,
            changed,
            in_use,
            clock_mismatch,
            tc_no_times,
            no_tc,
            duration,
            bad_value,
            glitches,
            unused,
            unobserved,
            uncounted,
            excursions,
            alias,
            multi_bit,
        } = c;
        let mut v = vec![stale, changed, in_use, clock_mismatch];
        v.extend(
            [
                matched,
                outside,
                no_net,
                cell_internal,
                input_pin,
                pin_no_net,
                duplicate,
                duplicate_same,
                all_unknown,
                net_no_entry,
                shared_name,
                joined,
                supply,
                unknown_time,
                none_annotated,
                share_low,
                low_share,
                tc_no_times,
                no_tc,
                duration,
                bad_value,
                glitches,
                unused,
                unobserved,
                uncounted,
                excursions,
                alias,
                multi_bit,
            ]
            .into_iter()
            .flatten(),
        );
        v
    }

    #[test]
    fn no_code_is_shared_by_the_sources_and_every_one_is_its_own() {
        let saif = all(codes(SourceKind::Saif));
        let wave = all(codes(SourceKind::Waveform));
        let replay = all(codes(SourceKind::Replay));
        for (a, b, names) in [
            (&saif, &wave, "SAIF and waveform"),
            (&saif, &replay, "SAIF and replay"),
            (&wave, &replay, "waveform and replay"),
        ] {
            for w in b {
                assert!(
                    a.iter().all(|s| s.as_str() != w.as_str()),
                    "{} is the code of {names}",
                    w.as_str()
                );
            }
        }
        // The codes of a replay are its own: four, none of them one of the match.
        assert_eq!(
            replay.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            ["PWR0101", "PWR0102", "PWR0100", "PWR0103"]
        );
        // Within a source every table entry is a code of its own (one meaning per code).
        for set in [&saif, &wave, &replay] {
            let mut seen = std::collections::BTreeSet::new();
            for c in set {
                assert!(seen.insert(c.as_str()), "{} twice in a table", c.as_str());
            }
        }
        // The waveform table holds the codes of the waveform, in their range.
        for w in &wave {
            let n: u32 = w.as_str()[3..].parse().unwrap();
            assert!((66..=97).contains(&n), "{}", w.as_str());
        }
        // Each source also has its own code for a module of two instances.
        assert_ne!(
            crate::codes::SAIF_SHARED_MODULE.as_str(),
            crate::codes::WAVE_SHARED_MODULE.as_str()
        );
    }

    #[test]
    fn a_class_is_reachable_exactly_when_its_source_has_a_code_for_it() {
        // A replay makes no match: it has no code of a class at all.
        let replay = codes(SourceKind::Replay);
        for code in [
            &replay.tc_no_times,
            &replay.no_tc,
            &replay.duration,
            &replay.bad_value,
            &replay.uncounted,
            &replay.unobserved,
            &replay.matched,
            &replay.none_annotated,
            &replay.share_low,
        ] {
            assert!(code.is_none());
        }
        for kind in [SourceKind::Saif, SourceKind::Waveform] {
            let c = codes(kind);
            for (class, code) in [
                (Class::TcNoTimes, &c.tc_no_times),
                (Class::NoTc, &c.no_tc),
                (Class::Mismatch, &c.duration),
                (Class::BadValue, &c.bad_value),
                (Class::Uncounted, &c.uncounted),
                (Class::Unobserved, &c.unobserved),
            ] {
                assert_eq!(
                    class.reachable(kind),
                    code.is_some(),
                    "{} for {}",
                    class.name(),
                    kind.label()
                );
            }
        }
        let unreachable = |kind| -> Vec<&'static str> {
            Class::ALL
                .iter()
                .filter(|c| !c.reachable(kind))
                .map(|c| c.name())
                .collect()
        };
        assert_eq!(
            unreachable(SourceKind::Saif),
            ["uncounted_kind", "unobserved"]
        );
        assert_eq!(
            unreachable(SourceKind::Waveform),
            [
                "matched:divider",
                "matched:port",
                "tc_without_times",
                "no_tc",
                "duration_mismatch",
                "bad_value"
            ]
        );
    }

    /// The `sky130_fd_sc_hd` library set (needs `SC_SKY130_HD`, like the integration tests).
    fn sky130() -> sc_db::LibSet {
        let file = |p: &std::path::Path| sc_libbuild::SourceFile {
            bytes: std::fs::read(p).unwrap(),
            path: p.display().to_string(),
        };
        let dir = sc_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = sc_libbuild::LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = sc_libbuild::build(&inputs, "test").unwrap();
        sc_db::LibSet::from_libraries(
            "tt",
            vec![sc_db::LoadedLib {
                path: "sky130".to_owned(),
                digest: [0; 32],
                library: Arc::new(built.library),
            }],
        )
        .unwrap()
    }

    /// A design of one module with a wire, to run the match on.
    fn tiny_design() -> sc_db::Design {
        let (netlist, _) = sc_verilog::read::read(
            b"module top (input a, output y);\n  wire n1;\nendmodule\n",
            "t.v",
        )
        .unwrap();
        let mut db = sc_db::Db::new();
        let mut t = db.begin();
        t.set_libs(sky130()).unwrap();
        sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
        let _ = t.commit("load");
        db.snapshot().design.clone()
    }

    fn pre(class: Class, count: u64, first: &str) -> Pre {
        Pre {
            class,
            count,
            first: vec![first.to_owned()],
            lines: Vec::new(),
        }
    }

    fn input(kind: SourceKind, pre: Vec<Pre>) -> Input<'static> {
        Input {
            kind,
            insts: Vec::new(),
            pre,
            divider: '/',
            duration: 10.0,
            unit_fs: 1_000_000,
            file: "f.vcd",
            scope: "top",
            design: "",
        }
    }

    #[test]
    fn entries_in_a_class_the_source_cannot_reach_fail_the_match() {
        let d = tiny_design();
        // A class a trace never gives (the reader gives every bit one value at every tick):
        // the match fails with its own code and names the class, never drops the count.
        let e = run(
            input(
                SourceKind::Waveform,
                vec![pre(Class::Mismatch, 3, "top.bad")],
            ),
            &d,
            false,
        )
        .err()
        .unwrap();
        assert_eq!(e.code().as_str(), "PWR0099");
        assert_eq!(
            e.message,
            "3 signal bits of f.vcd are in the class `duration_mismatch`, which a waveform \
             source cannot reach; the first: top.bad"
        );
        // The same for a SAIF file with a class only a trace has.
        let e = run(
            input(SourceKind::Saif, vec![pre(Class::Uncounted, 1, "x")]),
            &d,
            false,
        )
        .err()
        .unwrap();
        assert_eq!(e.code().as_str(), "PWR0099");
        assert!(
            e.message
                .starts_with("1 entries of f.vcd are in the class `uncounted_kind`, which a SAIF source cannot reach"),
            "{}",
            e.message
        );
        // A class the source can reach is no fault.
        let ok = run(
            input(
                SourceKind::Waveform,
                vec![
                    pre(Class::Outside, 2, "tb.x"),
                    pre(Class::Uncounted, 1, "tb.r"),
                ],
            ),
            &d,
            false,
        )
        .unwrap();
        assert_eq!(ok.report.entries, 3);
        assert!(ok.report.adds_up());
    }

    #[test]
    fn a_checkpoint_with_an_unknown_source_kind_is_refused() {
        let dir = std::env::temp_dir().join(format!("sc-power-kind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut reg = sc_db::SectionRegistry::core();
        reg.register(&ACTIVITY).unwrap();
        let src = |kind| AnnotationSource {
            kind,
            file: "f.vcd",
            scope: "top",
            design: "",
            fingerprint: "ab",
            duration: 10.0,
            unit_fs: 1_000_000,
            design_nets: 1,
        };
        let go = |a: Annotation, name: &str| {
            let mut db = sc_db::Db::new();
            let mut t = db.begin();
            t.set_extension(Arc::new(a)).unwrap();
            let _ = t.commit("x");
            let cp = dir.join(name);
            sc_db::checkpoint::write(
                &db,
                sc_db::checkpoint::CheckpointHash::root(b"t"),
                "test",
                sc_api::fact::FactSet::new(),
                &cp,
            )
            .unwrap();
            sc_db::checkpoint::read(&cp, &dir, &reg).map(|(db, _)| {
                db.snapshot()
                    .design
                    .ext::<Annotation>(&ACTIVITY)
                    .map(Annotation::kind)
            })
        };
        // Both kinds come back as they went in.
        assert_eq!(
            go(Annotation::new(&src(SourceKind::Saif), &[]), "a.sccp").unwrap(),
            Some(SourceKind::Saif)
        );
        assert_eq!(
            go(Annotation::new(&src(SourceKind::Waveform), &[]), "b.sccp").unwrap(),
            Some(SourceKind::Waveform)
        );
        assert_eq!(
            go(Annotation::new(&src(SourceKind::Replay), &[]), "d.sccp").unwrap(),
            Some(SourceKind::Replay)
        );
        // A text that is neither: refused, not read as a SAIF annotation.
        let mut bad = Annotation::new(&src(SourceKind::Saif), &[]);
        bad.meta = Column::default();
        for t in ["f.vcd", "top", "", "ab", "vcd"] {
            bad.meta.push(Arc::from(t));
        }
        let e = go(bad, "c.sccp").unwrap_err();
        let text = e.to_string();
        assert!(
            text.contains("the source kind is none of `saif`, `waveform` and `replay`"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn counts_of_cells_that_a_checkpoint_cannot_have_are_refused_not_read() {
        let dir = std::env::temp_dir().join(format!("sc-power-cells-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut reg = sc_db::SectionRegistry::core();
        reg.register(&ACTIVITY).unwrap();
        let src = AnnotationSource {
            kind: SourceKind::Replay,
            file: "f.vcd",
            scope: "top",
            design: "",
            fingerprint: "ab",
            duration: 10.0,
            unit_fs: 1_000_000,
            design_nets: 1,
        };
        let go = |a: Annotation, name: &str| {
            let mut db = sc_db::Db::new();
            let mut t = db.begin();
            t.set_extension(Arc::new(a)).unwrap();
            let _ = t.commit("x");
            let cp = dir.join(name);
            sc_db::checkpoint::write(
                &db,
                sc_db::checkpoint::CheckpointHash::root(b"t"),
                "test",
                sc_api::fact::FactSet::new(),
                &cp,
            )
            .unwrap();
            sc_db::checkpoint::read(&cp, &dir, &reg).map(|_| ())
        };
        let rows = |words: Vec<u64>| CellRows {
            cycles: 4,
            names: vec!["u".to_owned()],
            ends: vec![words.len() as u64],
            words,
        };
        // The key, the mask and a count: read.
        go(
            Annotation::new(&src, &[]).with_cells(&rows(vec![1, 1, 7])),
            "ok.sccp",
        )
        .unwrap();
        // An instance with fewer than the two words of its key and mask.
        let e = go(
            Annotation::new(&src, &[]).with_cells(&rows(vec![1])),
            "short.sccp",
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("an instance has fewer than the two words of its key and mask"),
            "{e}"
        );
        // Names with no cycles.
        let mut a = Annotation::new(&src, &[]).with_cells(&rows(vec![1, 1, 7]));
        a.cell_num = Column::default();
        let e = go(a, "nonum.sccp").unwrap_err().to_string();
        assert!(
            e.contains("not one value (the cycles) for the counts of the cells"),
            "{e}"
        );
        // A word that would have overflowed the old walk is just a count the library refuses.
        go(
            Annotation::new(&src, &[]).with_cells(&rows(vec![1, u64::MAX, u64::MAX])),
            "big.sccp",
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn counts_too_many_to_read_are_a_warning_with_the_number_of_words() {
        let applied = Applied {
            nets: BTreeMap::new(),
            stale: Fold::default(),
            changed: None,
            cells: CellCounts::default(),
            cells_stale: Fold::default(),
            cells_dropped: Some(5_000_000_000),
        };
        let n = cells_dropped_note(&applied).unwrap();
        assert_eq!(n.code().as_str(), "PWR0108");
        assert_eq!(
            n.message,
            "the counts of the cells of the replay are 5000000000 words, more than the 32 bit \
             offsets that read them take, so none of them is used and every part takes the \
             probability model"
        );
        let none = Applied {
            cells_dropped: None,
            ..applied
        };
        assert!(cells_dropped_note(&none).is_none());
    }
}
