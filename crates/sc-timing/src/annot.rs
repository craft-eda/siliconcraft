//! Latency annotations: the clock arrival expected at a clock sink pin, stored in the design
//! under the extension `latency_annotations`, so a command can give a pin its latency without
//! writing a constraint (a constraint change builds the timer again).
//!
//! An entry is keyed by `(ClockSinkKey, clock, rf, el)`: the pin by instance path from the top
//! and pin name, the clock by name, the edge at the pin and the analysis kind. The key names
//! objects by text, so it survives `design.uniquify`, compaction and every edit that keeps the
//! names. The one kind, [`Kind::Absolute`], is the network latency at the pin in ps; the
//! persisted form has a kind column, so a second kind is a new value of it, not a new layout.
//! Each entry records its [`Writer`].
//!
//! The timer resolves the entries to vertices when it is built and when the table, the
//! topology or the numbering of the vertices changes (`Timer::sync_annotations`), and reads
//! them through `cons::latency` after the propagated value of a clock and before the latency
//! the constraints give the pin. Entries whose pin or clock is gone are left out and counted
//! in a note (`TIM0289`, `TIM0290`).
//!
//! Stored form: one pool of the distinct texts (instance paths, pin names, clock names),
//! sorted, and one row per entry with the pool indices of its three texts, the edge, the
//! kind, the writer and the bits of the value, rows sorted by `(instance, pin, clock, edge,
//! analysis kind)` with no key twice. A value is finite, with `-0.0` written as `0.0`.
//!
//! Memory: 28 bytes per entry and the texts once.

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

use crate::cons::{AnnotRow, Resolved};
use crate::graph::Graph;
use crate::source::TimingSource;
use crate::types::{ClockId, El, Rf};

/// The extension definition of [`LatencyAnnotations`].
pub static LATENCY_ANNOTATIONS: ExtensionDef = ExtensionDef {
    name: "latency_annotations",
    about: "The clock latency expected at clock sink pins before the clock tree exists, by pin \
            (instance path and pin name), clock, edge and early or late, with the writer of \
            each entry.",
    sections: &[
        SectionDoc {
            name: "latency_annotations.clock",
            kind: ElemKind::U32,
            doc: "The text of the clock of each row, as an index into the string pool.",
        },
        SectionDoc {
            name: "latency_annotations.el",
            kind: ElemKind::U8,
            doc: "Early (0) or late (1) of each row.",
        },
        SectionDoc {
            name: "latency_annotations.inst",
            kind: ElemKind::U32,
            doc: "The instance path from the top of the pin of each row, as an index into the \
                  string pool.",
        },
        SectionDoc {
            name: "latency_annotations.kind",
            kind: ElemKind::U8,
            doc: "The kind of each row: 0 is the absolute network latency at the pin.",
        },
        SectionDoc {
            name: "latency_annotations.pin",
            kind: ElemKind::U32,
            doc: "The pin name of each row, as an index into the string pool.",
        },
        SectionDoc {
            name: "latency_annotations.rf",
            kind: ElemKind::U8,
            doc: "The edge at the pin of each row: rise (0) or fall (1).",
        },
        SectionDoc {
            name: "latency_annotations.strings.bytes",
            kind: ElemKind::U8,
            doc: "The text of the string pool: the distinct instance paths, pin names and clock \
                  names, sorted and without repeats.",
        },
        SectionDoc {
            name: "latency_annotations.strings.offsets",
            kind: ElemKind::U64,
            doc: "The offsets of the entries of the string pool.",
        },
        SectionDoc {
            name: "latency_annotations.value",
            kind: ElemKind::U64,
            doc: "The bits of the value of each row in ps, a finite number.",
        },
        SectionDoc {
            name: "latency_annotations.writer",
            kind: ElemKind::U8,
            doc: "The writer of each row: estimate (0), schedule (1) or user (2).",
        },
    ],
    load,
};

/// What the value of an entry means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The network latency at the pin in ps, whatever the other latencies of the constraints.
    Absolute,
}

impl Kind {
    fn code(self) -> u8 {
        match self {
            Kind::Absolute => 0,
        }
    }

    fn of_code(c: u8) -> Option<Kind> {
        (c == 0).then_some(Kind::Absolute)
    }
}

/// The command that wrote an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Writer {
    /// An estimate of the latency of a tree that is not built yet.
    Estimate,
    /// A target of a schedule.
    Schedule,
    /// The user.
    User,
}

impl Writer {
    fn code(self) -> u8 {
        self as u8
    }

    fn of_code(c: u8) -> Option<Writer> {
        [Writer::Estimate, Writer::Schedule, Writer::User]
            .get(usize::from(c))
            .copied()
    }
}

/// A pin of a clock network that takes a latency: the instance path from the top and the pin
/// name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClockSinkKey {
    /// The instance path from the top, as the flat name of the instance.
    pub inst: Arc<str>,
    /// The pin name on the instance.
    pub pin: Arc<str>,
}

impl ClockSinkKey {
    /// The key of pin `pin` of the instance at `inst`.
    #[must_use]
    pub fn new(inst: &str, pin: &str) -> ClockSinkKey {
        ClockSinkKey {
            inst: Arc::from(inst),
            pin: Arc::from(pin),
        }
    }

    /// The flat name of the pin, as the timer names it.
    #[must_use]
    pub fn flat_name(&self) -> String {
        crate::source::join_pin(&self.inst, &self.pin)
    }
}

/// The key of an entry: instance path, pin, clock, edge and analysis kind (early or late).
type EntryId = (Arc<str>, Arc<str>, Arc<str>, u8, u8);

/// One entry of the table.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The pin.
    pub key: ClockSinkKey,
    /// The name of the clock.
    pub clock: Arc<str>,
    /// The edge at the pin.
    pub rf: Rf,
    /// Early or late.
    pub el: El,
    /// The kind.
    pub kind: Kind,
    /// The command that wrote it.
    pub writer: Writer,
    /// The latency in ps.
    pub value: f64,
}

impl Entry {
    /// An absolute entry.
    #[must_use]
    pub fn absolute(
        key: ClockSinkKey,
        clock: &str,
        rf: Rf,
        el: El,
        writer: Writer,
        value: f64,
    ) -> Entry {
        Entry {
            key,
            clock: Arc::from(clock),
            rf,
            el,
            kind: Kind::Absolute,
            writer,
            value,
        }
    }

    fn id(&self) -> EntryId {
        (
            self.key.inst.clone(),
            self.key.pin.clone(),
            self.clock.clone(),
            self.rf as u8,
            self.el as u8,
        )
    }
}

/// The latency annotations of a design.
///
/// Entries are replaced by key; every change makes a new value (`Txn::set_extension`).
#[derive(Clone, Debug, Default)]
pub struct LatencyAnnotations {
    pub(crate) pool: Column<Arc<str>>,
    pub(crate) inst: Column<u32>,
    pub(crate) pin: Column<u32>,
    pub(crate) clock: Column<u32>,
    pub(crate) rf: Column<u8>,
    pub(crate) el: Column<u8>,
    pub(crate) kind: Column<u8>,
    pub(crate) writer: Column<u8>,
    pub(crate) value: Column<u64>,
}

impl LatencyAnnotations {
    /// The table of `entries`; a key that repeats keeps its last entry.
    ///
    /// # Errors
    /// A message when a text is empty or a value is not finite.
    pub fn from_entries(entries: Vec<Entry>) -> Result<LatencyAnnotations, String> {
        let mut by_key: BTreeMap<EntryId, Entry> = BTreeMap::new();
        for e in entries {
            if e.key.inst.is_empty() || e.key.pin.is_empty() || e.clock.is_empty() {
                return Err("an entry names an empty instance path, pin or clock".to_owned());
            }
            if !e.value.is_finite() {
                return Err(format!(
                    "the latency of `{}` is not a finite number",
                    e.key.flat_name()
                ));
            }
            by_key.insert(e.id(), e);
        }
        let mut pool: Vec<Arc<str>> = by_key
            .values()
            .flat_map(|e| [e.key.inst.clone(), e.key.pin.clone(), e.clock.clone()])
            .collect();
        pool.sort();
        pool.dedup();
        let index = |s: &Arc<str>| -> u32 {
            // The pool holds every text of the entries, sorted.
            u32::try_from(pool.binary_search(s).unwrap_or(0)).unwrap_or(0)
        };
        let mut t = LatencyAnnotations::default();
        // Rows sorted by the indices of the texts equal rows sorted by the texts, as the pool
        // is sorted.
        let mut rows: Vec<(u32, u32, u32, u8, u8, &Entry)> = by_key
            .values()
            .map(|e| {
                (
                    index(&e.key.inst),
                    index(&e.key.pin),
                    index(&e.clock),
                    e.rf as u8,
                    e.el as u8,
                    e,
                )
            })
            .collect();
        rows.sort_by_key(|r| (r.0, r.1, r.2, r.3, r.4));
        for (i, p, c, rf, el, e) in rows {
            t.inst.push(i);
            t.pin.push(p);
            t.clock.push(c);
            t.rf.push(rf);
            t.el.push(el);
            t.kind.push(e.kind.code());
            t.writer.push(e.writer.code());
            // `-0.0` is written as `0.0`.
            t.value.push((e.value + 0.0).to_bits());
        }
        t.pool.extend(pool);
        Ok(t)
    }

    /// The number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inst.len() as usize
    }

    /// Whether the table has no entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inst.len() == 0
    }

    /// The entries, in key order.
    #[must_use]
    pub fn entries(&self) -> Vec<Entry> {
        (0..self.inst.len())
            .filter_map(|r| {
                Some(Entry {
                    key: ClockSinkKey {
                        inst: self.pool.get(*self.inst.get(r)).clone(),
                        pin: self.pool.get(*self.pin.get(r)).clone(),
                    },
                    clock: self.pool.get(*self.clock.get(r)).clone(),
                    rf: *Rf::ALL.get(usize::from(*self.rf.get(r)))?,
                    el: *El::ALL.get(usize::from(*self.el.get(r)))?,
                    kind: Kind::of_code(*self.kind.get(r))?,
                    writer: Writer::of_code(*self.writer.get(r))?,
                    value: f64::from_bits(*self.value.get(r)),
                })
            })
            .collect()
    }

    /// The table with `entries` set: an entry with the key of an old one replaces it.
    ///
    /// # Errors
    /// As [`LatencyAnnotations::from_entries`].
    pub fn with(&self, entries: Vec<Entry>) -> Result<LatencyAnnotations, String> {
        let mut all = self.entries();
        all.extend(entries);
        LatencyAnnotations::from_entries(all)
    }

    /// The table without the entries of `writer`.
    #[must_use]
    pub fn without_writer(&self, writer: Writer) -> LatencyAnnotations {
        let kept: Vec<Entry> = self
            .entries()
            .into_iter()
            .filter(|e| e.writer != writer)
            .collect();
        // The entries of a table are valid, so the table of a part of them is.
        LatencyAnnotations::from_entries(kept).unwrap_or_default()
    }

    /// The entry of the key, if the table has one.
    #[must_use]
    pub fn get(&self, key: &ClockSinkKey, clock: &str, rf: Rf, el: El) -> Option<Entry> {
        self.entries()
            .into_iter()
            .find(|e| e.key == *key && &*e.clock == clock && e.rf == rf && e.el == el)
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let t = LatencyAnnotations {
        pool: r.strings(
            "latency_annotations.strings.offsets",
            "latency_annotations.strings.bytes",
        )?,
        inst: r.column("latency_annotations.inst", Some::<u32>)?,
        pin: r.column("latency_annotations.pin", Some::<u32>)?,
        clock: r.column("latency_annotations.clock", Some::<u32>)?,
        rf: r.column("latency_annotations.rf", |v: u8| (v < 2).then_some(v))?,
        el: r.column("latency_annotations.el", |v: u8| (v < 2).then_some(v))?,
        kind: r.column("latency_annotations.kind", |v: u8| {
            Kind::of_code(v).map(Kind::code)
        })?,
        writer: r.column("latency_annotations.writer", |v: u8| {
            Writer::of_code(v).map(Writer::code)
        })?,
        value: r.column("latency_annotations.value", |v: u64| {
            let x = f64::from_bits(v);
            // `-0.0` has no stored form, so one value has one encoding.
            (x.is_finite() && v != (-0.0f64).to_bits()).then_some(v)
        })?,
    };
    let n = t.inst.len();
    for (name, len) in [
        ("latency_annotations.pin", t.pin.len()),
        ("latency_annotations.clock", t.clock.len()),
        ("latency_annotations.rf", t.rf.len()),
        ("latency_annotations.el", t.el.len()),
        ("latency_annotations.kind", t.kind.len()),
        ("latency_annotations.writer", t.writer.len()),
        ("latency_annotations.value", t.value.len()),
    ] {
        if len != n {
            return Err(r.malformed(name, "the columns do not have the same number of rows"));
        }
    }
    let pool = t.pool.len();
    if t.pool.iter().any(|s| s.is_empty())
        || t.pool
            .iter()
            .zip(t.pool.iter().skip(1))
            .any(|(a, b)| a >= b)
    {
        return Err(r.malformed(
            "latency_annotations.strings.offsets",
            "the string pool is not sorted, or has an empty or repeated text",
        ));
    }
    let mut used = vec![false; pool as usize];
    let mut last: Option<(u32, u32, u32, u8, u8)> = None;
    for row in 0..n {
        let key = (
            *t.inst.get(row),
            *t.pin.get(row),
            *t.clock.get(row),
            *t.rf.get(row),
            *t.el.get(row),
        );
        for ix in [key.0, key.1, key.2] {
            match used.get_mut(ix as usize) {
                Some(u) => *u = true,
                None => {
                    return Err(r.malformed(
                        "latency_annotations.inst",
                        "a row names a text beyond the string pool",
                    ));
                }
            }
        }
        if last.is_some_and(|l| l >= key) {
            return Err(r.malformed(
                "latency_annotations.inst",
                "the rows are not sorted by key, or a key is there twice",
            ));
        }
        last = Some(key);
    }
    if used.iter().any(|u| !u) {
        return Err(r.malformed(
            "latency_annotations.strings.offsets",
            "the string pool holds a text no row uses",
        ));
    }
    Ok(Arc::new(t))
}

impl Extension for LatencyAnnotations {
    fn def(&self) -> &'static ExtensionDef {
        &LATENCY_ANNOTATIONS
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let (offsets, bytes) = RawSection::strings(
            "latency_annotations.strings.offsets",
            "latency_annotations.strings.bytes",
            &self.pool,
        )?;
        Ok(vec![
            RawSection::pod("latency_annotations.clock", ElemKind::U32, &self.clock),
            RawSection::pod("latency_annotations.el", ElemKind::U8, &self.el),
            RawSection::pod("latency_annotations.inst", ElemKind::U32, &self.inst),
            RawSection::pod("latency_annotations.kind", ElemKind::U8, &self.kind),
            RawSection::pod("latency_annotations.pin", ElemKind::U32, &self.pin),
            RawSection::pod("latency_annotations.rf", ElemKind::U8, &self.rf),
            bytes,
            offsets,
            RawSection::pod("latency_annotations.value", ElemKind::U64, &self.value),
            RawSection::pod("latency_annotations.writer", ElemKind::U8, &self.writer),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<LatencyAnnotations>()
            .is_some_and(|o| self.entries() == o.entries())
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

/// The entries of a table resolved against a timer's graph and clocks.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Resolution {
    /// The entries whose pin and clock exist, sorted by key.
    pub rows: Vec<AnnotRow>,
    /// The entries whose pin is not in the design.
    pub pin_gone: Vec<String>,
    /// The entries whose clock is not defined.
    pub clock_gone: Vec<String>,
}

/// Resolves the entries of `table` to vertices and clocks.
///
/// Work and memory: one name lookup per entry, serial; the entries are the clock gates of the
/// design (one per pin), small against the work of a build or an edit.
pub(crate) fn resolve(
    table: &LatencyAnnotations,
    src: &dyn TimingSource,
    graph: &Graph,
    res: &Resolved,
) -> Resolution {
    let mut out = Resolution::default();
    let clock_of: BTreeMap<&str, ClockId> = res
        .clocks
        .iter()
        .enumerate()
        .map(|(i, c)| {
            (
                c.name.as_str(),
                ClockId(u32::try_from(i).unwrap_or(u32::MAX)),
            )
        })
        .collect();
    let mut by_pin: BTreeMap<Arc<str>, Option<crate::types::VertexId>> = BTreeMap::new();
    for e in table.entries() {
        let name = e.key.flat_name();
        let v = *by_pin
            .entry(Arc::from(name.as_str()))
            .or_insert_with(|| crate::timer::vertex_by_name(src, graph, &name));
        let Some(v) = v else {
            out.pin_gone.push(name);
            continue;
        };
        let Some(&clock) = clock_of.get(&*e.clock) else {
            out.clock_gone.push(format!("{} on {name}", e.clock));
            continue;
        };
        out.rows.push(AnnotRow {
            vertex: v,
            clock,
            rf: e.rf,
            el: e.el,
            value: e.value,
        });
    }
    out.rows
        .sort_by_key(|r| (r.vertex.0, r.clock.0, r.rf as u8, r.el as u8));
    out
}

impl Resolution {
    /// The notes of the entries that were left out: one for the pins, one for the clocks.
    pub(crate) fn notes(&self) -> Vec<Diagnostic> {
        let first = |v: &[String]| {
            let mut d: Vec<&String> = Vec::new();
            for x in v {
                if !d.contains(&x) {
                    d.push(x);
                }
                if d.len() == 3 {
                    break;
                }
            }
            d.into_iter().cloned().collect::<Vec<_>>().join(", ")
        };
        let mut out = Vec::new();
        if !self.pin_gone.is_empty() {
            out.push(Diagnostic::new(
                crate::codes::ANNOT_PIN_GONE,
                format!(
                    "{} latency annotations name a pin that is not in the design and are left \
                     out; first: {}",
                    self.pin_gone.len(),
                    first(&self.pin_gone)
                ),
            ));
        }
        if !self.clock_gone.is_empty() {
            out.push(Diagnostic::new(
                crate::codes::ANNOT_CLOCK_GONE,
                format!(
                    "{} latency annotations name a clock that is not defined and are left \
                     out; first: {}",
                    self.clock_gone.len(),
                    first(&self.clock_gone)
                ),
            ));
        }
        out
    }
}
