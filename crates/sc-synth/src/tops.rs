//! The top modules of the elaboration, stored in the design under the extension `tops`.
//!
//! `elaborate` records the Word IR modules it was asked for. A top may also be
//! instantiated by another top; the Bit IR cannot tell it from a module that only others use,
//! so the passes that treat instantiated modules differently from tops read this record.

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

use crate::legalize_booth::{BoothCfg, BoothDelays, BoothMode};

/// The extension definition of [`Tops`].
pub static TOPS: ExtensionDef = ExtensionDef {
    name: "tops",
    about: "The top modules of the elaboration, as Word IR module IDs. A top that is also \
            instantiated keeps its own logic: constants of its instances are not propagated \
            into it.",
    sections: &[
        SectionDoc {
            name: "tops.applied",
            kind: ElemKind::U32,
            doc: "The Word IR module of each boundary in effect that the stage `lower` applied; the later passes and `synth.check` read this set, not the markers; strictly ascending.",
        },
        SectionDoc {
            name: "tops.arrays",
            kind: ElemKind::U32,
            doc: "Which of the passes that give array registers a new form the stage `lower` ran: one row (no row in a design that holds none), 1 for `retype_array_reg` plus 2 for `flatten_array_reg`. `synth.check` reads it to run the same passes on the golden side.",
        },
        SectionDoc {
            name: "tops.booth",
            kind: ElemKind::U32,
            doc: "What the stage `lower` did with the pass `legalize_booth`: no row in a design that holds none, else eleven rows. Row 0 is 0 when the pass was not in the pipeline of the stage, else 1 plus 2 when `rows` was on plus 4 times the mode (0 `auto`, 1 `always`, 2 `never`) plus 16 when the estimate took the unit delays; rows 1 and 2 are the low and high words of the bits of the float `margin_pct`; rows 3 to 10 the low and high words of the delays of the estimate in fs (or units): the AND, the XOR, the select and the full adder. `synth.check` reads it to run the same rewrite on the golden side.",
        },
        SectionDoc {
            name: "tops.copied",
            kind: ElemKind::U32,
            doc: "Whether the stage `lower` made the copy of the instances into the top (every instance but those of the blocks): one row with the value 1, no row in a design that holds none. `synth.check` and the golden side read it to make the same copy.",
        },
        SectionDoc {
            name: "tops.csa",
            kind: ElemKind::U32,
            doc: "What the stage `lower` did with the pass `csa_merge`: one row (no row in a design that holds none), 0 when the pass was not in the pipeline of the stage; else 1 plus 2 when the pattern set `trees` was on plus 4 when `exact_extensions` was on. `synth.check` and the stage `dce` read it to run the same merge on the golden side.",
        },
        SectionDoc {
            name: "tops.module",
            kind: ElemKind::U32,
            doc: "The Word IR module of each top; strictly ascending.",
        },
        SectionDoc {
            name: "tops.pin_code",
            kind: ElemKind::U32,
            doc: "The kept port bits (boundary pins that the constraints name), each as `position * 2 + 1` for an output bit and `position * 2` for an input bit, the position counted among the input bits or among the output bits of the module (the port order of its instances); parallel to `tops.pin_module`, ascending by (module, code). The stage `lower` records them once; the port facts of `lower` and of the golden side of `synth.check` read this list and never derive it again from the constraints.",
        },
        SectionDoc {
            name: "tops.pin_files",
            kind: ElemKind::U32,
            doc: "How many constraint files were stored when the stage `lower` looked for the pins to keep: one row, no row when it did not look. The stage `map` copies it into the record of the hierarchy, where the timer tells a constraint stored after `lower` from one that `lower` could not keep a pin for.",
        },
        SectionDoc {
            name: "tops.pin_module",
            kind: ElemKind::U32,
            doc: "The Word IR module of each kept port bit, parallel to `tops.pin_code`.",
        },
    ],
    load,
};

/// The top modules of the elaboration (see the module documentation).
#[derive(Clone, Debug, Default)]
pub struct Tops {
    module: Column<u32>,
    applied: Column<u32>,
    copied: Column<u32>,
    arrays: Column<u32>,
    csa: Column<u32>,
    booth: Column<u32>,
    pin_module: Column<u32>,
    pin_code: Column<u32>,
    pin_files: Column<u32>,
}

/// Which of the passes on the array registers the stage `lower` ran (see [`Tops::arrays`]).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ArrayRecord {
    /// `retype_array_reg` was in the pipeline of the stage.
    pub retype: bool,
    /// `flatten_array_reg` was in the pipeline of the stage.
    pub flatten: bool,
}

impl ArrayRecord {
    fn code(self) -> u32 {
        u32::from(self.retype) + 2 * u32::from(self.flatten)
    }

    fn of_code(c: u32) -> Option<ArrayRecord> {
        (c <= 3).then_some(ArrayRecord {
            retype: c & 1 != 0,
            flatten: c & 2 != 0,
        })
    }
}

/// What the stage `lower` did with the pass `csa_merge` (see [`Tops::csa`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CsaRecord {
    /// The pass was in the pipeline of the stage `lower`.
    pub ran: bool,
    /// The pattern set `trees` was on.
    pub trees: bool,
    /// The pattern set `exact_extensions` was on.
    pub exact_extensions: bool,
}

impl CsaRecord {
    /// The pass was not in the pipeline.
    pub const NOT_RUN: CsaRecord = CsaRecord {
        ran: false,
        trees: false,
        exact_extensions: false,
    };

    fn code(self) -> u32 {
        if !self.ran {
            return 0;
        }
        1 + 2 * u32::from(self.trees) + 4 * u32::from(self.exact_extensions)
    }

    fn of_code(c: u32) -> Option<CsaRecord> {
        match c {
            0 => Some(CsaRecord::NOT_RUN),
            1..=7 => Some(CsaRecord {
                ran: true,
                trees: c & 2 != 0,
                exact_extensions: c & 4 != 0,
            }),
            _ => None,
        }
    }

    /// Whether the golden side merges the addend trees (the pass ran with `trees` on).
    #[must_use]
    pub fn merges(self) -> bool {
        self.ran && self.trees
    }
}

/// What the stage `lower` did with the pass `legalize_booth` (see [`Tops::booth`]): the
/// settings and the delays the choice read, so the golden side of `synth.check` makes the same
/// choices whatever the knobs and the library say at check time.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BoothRecord {
    /// The pass was in the pipeline of the stage `lower`.
    pub ran: bool,
    /// The knob `rows`.
    pub rows: bool,
    /// The knob `mode`.
    pub mode: BoothMode,
    /// The knob `margin_pct`.
    pub margin_pct: f64,
    /// The delays of the estimate.
    pub delays: BoothDelays,
}

/// The rows of the section `tops.booth`.
const BOOTH_ROWS: usize = 11;

impl BoothRecord {
    /// The pass was not in the pipeline.
    pub const NOT_RUN: BoothRecord = BoothRecord {
        ran: false,
        rows: false,
        mode: BoothMode::Never,
        margin_pct: 0.0,
        delays: BoothDelays {
            and2_fs: 0,
            xor2_fs: 0,
            select_fs: 0,
            counter_fs: 0,
            unit: true,
        },
    };

    /// The record of a run of the pass with the settings `cfg`.
    #[must_use]
    pub fn of_cfg(cfg: &BoothCfg) -> BoothRecord {
        BoothRecord {
            ran: true,
            rows: cfg.rows,
            mode: cfg.mode,
            margin_pct: cfg.margin_pct,
            delays: cfg.delays,
        }
    }

    /// The settings that make the same choices as the run, with no exclusion and no fault.
    #[must_use]
    pub fn cfg(&self) -> BoothCfg {
        BoothCfg {
            rows: self.ran && self.rows,
            mode: self.mode,
            margin_pct: self.margin_pct,
            delays: self.delays,
            ..BoothCfg::default()
        }
    }

    /// Whether the golden side runs the pass: it ran and could change something.
    #[must_use]
    pub fn rewrites(&self) -> bool {
        self.ran && self.cfg().active()
    }

    fn rows(&self) -> Vec<u32> {
        let split = |v: u64| [(v & 0xFFFF_FFFF) as u32, (v >> 32) as u32];
        if !self.ran {
            return vec![0; BOOTH_ROWS];
        }
        let mode = match self.mode {
            BoothMode::Auto => 0,
            BoothMode::Always => 1,
            BoothMode::Never => 2,
        };
        let mut out =
            vec![1 + 2 * u32::from(self.rows) + 4 * mode + 16 * u32::from(self.delays.unit)];
        out.extend(split(self.margin_pct.to_bits()));
        for d in [
            self.delays.and2_fs,
            self.delays.xor2_fs,
            self.delays.select_fs,
            self.delays.counter_fs,
        ] {
            out.extend(split(d));
        }
        out
    }

    fn of_rows(r: &[u32]) -> Option<BoothRecord> {
        if r.len() != BOOTH_ROWS {
            return None;
        }
        let join = |k: usize| u64::from(r[k]) | (u64::from(r[k + 1]) << 32);
        if r[0] == 0 {
            return r.iter().all(|v| *v == 0).then_some(BoothRecord::NOT_RUN);
        }
        let mode = match (r[0] >> 2) & 3 {
            0 => BoothMode::Auto,
            1 => BoothMode::Always,
            2 => BoothMode::Never,
            _ => return None,
        };
        if r[0] >= 32 || r[0] & 1 == 0 {
            return None;
        }
        let margin_pct = f64::from_bits(join(1));
        if !margin_pct.is_finite() {
            return None;
        }
        Some(BoothRecord {
            ran: true,
            rows: r[0] & 2 != 0,
            mode,
            margin_pct,
            delays: BoothDelays {
                and2_fs: join(3),
                xor2_fs: join(5),
                select_fs: join(7),
                counter_fs: join(9),
                unit: r[0] & 16 != 0,
            },
        })
    }
}

impl Tops {
    /// The tops with Word IR module IDs `modules`, in any order.
    #[must_use]
    pub fn new(modules: &[u32]) -> Tops {
        let mut sorted = modules.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut s = Tops::default();
        for m in sorted {
            s.module.push(m);
        }
        s
    }

    /// `self` with the boundaries in effect that the stage `lower` applied (Word IR module IDs). A
    /// new lowering starts with nothing copied, so the record of the copy is cleared.
    #[must_use]
    pub fn with_applied(&self, applied: &[u32]) -> Tops {
        let mut sorted = applied.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut s = self.clone();
        s.copied = Column::default();
        s.csa = Column::default();
        s.booth = Column::default();
        s.arrays = Column::default();
        s.applied = Column::default();
        s.pin_module = Column::default();
        s.pin_code = Column::default();
        s.pin_files = Column::default();
        for m in sorted {
            s.applied.push(m);
        }
        s
    }

    /// `self` with the record that the stage `lower` made the copy of the instances.
    #[must_use]
    pub fn with_copied(&self) -> Tops {
        let mut s = self.clone();
        s.copied = Column::default();
        s.copied.push(1);
        s
    }

    /// `self` with the record of what the stage `lower` did with the pass `csa_merge`.
    #[must_use]
    pub fn with_csa(&self, rec: CsaRecord) -> Tops {
        let mut s = self.clone();
        s.csa = Column::default();
        s.csa.push(rec.code());
        s
    }

    /// `self` with the record of what the stage `lower` did with the pass `legalize_booth`.
    #[must_use]
    pub fn with_booth(&self, rec: BoothRecord) -> Tops {
        let mut s = self.clone();
        s.booth = Column::default();
        for v in rec.rows() {
            s.booth.push(v);
        }
        s
    }

    /// `self` with the record of which passes on the array registers the stage `lower` ran.
    #[must_use]
    pub fn with_arrays(&self, rec: ArrayRecord) -> Tops {
        let mut s = self.clone();
        s.arrays = Column::default();
        s.arrays.push(rec.code());
        s
    }

    /// `self` with the kept port bits that the stage `lower` recorded: (Word IR module, code) rows,
    /// see the section `tops.pin_code`. Put in order and without repeats here.
    #[must_use]
    pub fn with_pins(&self, rows: &[(u32, u32)]) -> Tops {
        let mut sorted = rows.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut s = self.clone();
        s.pin_module = Column::default();
        s.pin_code = Column::default();
        for (m, c) in sorted {
            s.pin_module.push(m);
            s.pin_code.push(c);
        }
        s
    }

    /// `self` with the number of constraint files that were stored when the stage `lower` looked
    /// for the pins to keep, see the section `tops.pin_files`.
    #[must_use]
    pub fn with_pin_files(&self, files: u32) -> Tops {
        let mut s = self.clone();
        s.pin_files = Column::default();
        s.pin_files.push(files);
        s
    }

    /// The number of constraint files that `lower` saw, `None` when no look is recorded.
    #[must_use]
    pub fn pin_files(&self) -> Option<u32> {
        self.pin_files.iter().next().copied()
    }

    /// The kept port bits as (Word IR module, code) rows, ascending.
    #[must_use]
    pub fn pins(&self) -> Vec<(u32, u32)> {
        self.pin_module
            .iter()
            .copied()
            .zip(self.pin_code.iter().copied())
            .collect()
    }

    /// Which passes on the array registers the stage `lower` ran, `None` when no record is held
    /// (the stage did not run: no pass ran).
    #[must_use]
    pub fn arrays(&self) -> Option<ArrayRecord> {
        self.arrays
            .iter()
            .next()
            .and_then(|c| ArrayRecord::of_code(*c))
    }

    /// What the stage `lower` did with the pass `csa_merge`, `None` when no record is held.
    #[must_use]
    pub fn csa(&self) -> Option<CsaRecord> {
        self.csa.iter().next().and_then(|c| CsaRecord::of_code(*c))
    }

    /// What the stage `lower` did with the pass `legalize_booth`, `None` when no record is held.
    #[must_use]
    pub fn booth(&self) -> Option<BoothRecord> {
        let rows: Vec<u32> = self.booth.iter().copied().collect();
        (!rows.is_empty())
            .then(|| BoothRecord::of_rows(&rows))
            .flatten()
    }

    /// Whether the stage `lower` made the copy of the instances (see the section `tops.copied`).
    #[must_use]
    pub fn copied(&self) -> bool {
        !self.copied.is_empty()
    }

    /// The Word IR modules of the boundaries in effect that the stage `lower` applied, ascending.
    #[must_use]
    pub fn applied(&self) -> Vec<u32> {
        self.applied.iter().copied().collect()
    }

    /// The Word IR module IDs, ascending.
    #[must_use]
    pub fn modules(&self) -> Vec<u32> {
        self.module.iter().copied().collect()
    }
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = Tops {
        module: r.column("tops.module", Some::<u32>)?,
        applied: r.column("tops.applied", Some::<u32>)?,
        copied: r.column("tops.copied", Some::<u32>)?,
        arrays: r.column("tops.arrays", Some::<u32>)?,
        csa: r.column("tops.csa", Some::<u32>)?,
        booth: r.column("tops.booth", Some::<u32>)?,
        pin_module: r.column("tops.pin_module", Some::<u32>)?,
        pin_code: r.column("tops.pin_code", Some::<u32>)?,
        pin_files: r.column("tops.pin_files", Some::<u32>)?,
    };
    if s.pin_files.len() > 1 {
        return Err(r.malformed("tops.pin_files", "no row, or one row"));
    }
    if s.pin_module.len() != s.pin_code.len() {
        return Err(r.malformed("tops.pin_code", "not as long as tops.pin_module"));
    }
    if (1..s.pin_module.len()).any(|k| {
        (s.pin_module.get(k - 1), s.pin_code.get(k - 1)) >= (s.pin_module.get(k), s.pin_code.get(k))
    }) {
        return Err(r.malformed("tops.pin_code", "the bits do not ascend strictly"));
    }
    if s.csa.len() > 1 || s.csa.iter().any(|&v| CsaRecord::of_code(v).is_none()) {
        return Err(r.malformed("tops.csa", "no row, or one row from 0 to 7"));
    }
    let booth: Vec<u32> = s.booth.iter().copied().collect();
    if !booth.is_empty() && BoothRecord::of_rows(&booth).is_none() {
        return Err(r.malformed(
            "tops.booth",
            "no row, or eleven rows of a run of legalize_booth",
        ));
    }
    if s.arrays.len() > 1 || s.arrays.iter().any(|&v| ArrayRecord::of_code(v).is_none()) {
        return Err(r.malformed("tops.arrays", "no row, or one row from 0 to 3"));
    }
    if s.copied.len() > 1 || s.copied.iter().any(|&v| v != 1) {
        return Err(r.malformed("tops.copied", "no row, or one row with the value 1"));
    }
    if (1..s.module.len()).any(|k| s.module.get(k - 1) >= s.module.get(k)) {
        return Err(r.malformed("tops.module", "the modules do not ascend strictly"));
    }
    if (1..s.applied.len()).any(|k| s.applied.get(k - 1) >= s.applied.get(k)) {
        return Err(r.malformed("tops.applied", "the modules do not ascend strictly"));
    }
    Ok(Arc::new(s))
}

impl Extension for Tops {
    fn def(&self) -> &'static ExtensionDef {
        &TOPS
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![
            RawSection::pod("tops.applied", ElemKind::U32, &self.applied),
            RawSection::pod("tops.arrays", ElemKind::U32, &self.arrays),
            RawSection::pod("tops.booth", ElemKind::U32, &self.booth),
            RawSection::pod("tops.copied", ElemKind::U32, &self.copied),
            RawSection::pod("tops.csa", ElemKind::U32, &self.csa),
            RawSection::pod("tops.module", ElemKind::U32, &self.module),
            RawSection::pod("tops.pin_code", ElemKind::U32, &self.pin_code),
            RawSection::pod("tops.pin_files", ElemKind::U32, &self.pin_files),
            RawSection::pod("tops.pin_module", ElemKind::U32, &self.pin_module),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other.downcast_ref::<Tops>().is_some_and(|o| {
            self.module.len() == o.module.len()
                && self.module.iter().eq(o.module.iter())
                && self.applied.len() == o.applied.len()
                && self.applied.iter().eq(o.applied.iter())
                && self.copied.len() == o.copied.len()
                && self.copied.iter().eq(o.copied.iter())
                && self.arrays.len() == o.arrays.len()
                && self.arrays.iter().eq(o.arrays.iter())
                && self.csa.len() == o.csa.len()
                && self.csa.iter().eq(o.csa.iter())
                && self.booth.len() == o.booth.len()
                && self.booth.iter().eq(o.booth.iter())
                && self.pin_module.len() == o.pin_module.len()
                && self.pin_module.iter().eq(o.pin_module.iter())
                && self.pin_code.iter().eq(o.pin_code.iter())
                && self.pin_files.iter().eq(o.pin_files.iter())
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

/// True when the module `name` of the Word IR or the Bit IR is the definition `def` or a copy of
/// it by the copy links of the hierarchy record `hier` (the modules of the later parameter sets
/// of the frontend, and the copies of the stage `uniquify`). The name is never read for a
/// definition: a module without a link is its own definition.
#[must_use]
pub fn is_module_of(hier: Option<&craft_db::HierRecord>, name: &str, def: &str) -> bool {
    name == def || hier.is_some_and(|h| h.definition(name) == def)
}

/// The modules of `bit` that are blocks: every module elaborated from a definition of
/// `craft_db::blocks` (each copy of it, see [`is_module_of`]). Nothing is marked unless the user
/// asked for it. Sorted by module ID.
#[must_use]
pub fn blocks_in(bit: &craft_bit::BitIr, design: &craft_db::Design) -> Vec<craft_bit::BModuleId> {
    let Some(hier) = design.ext::<craft_db::HierRecord>(&craft_db::HIER) else {
        return Vec::new();
    };
    bit.modules()
        .into_iter()
        .filter(|&m| hier.is_block(bit.module_name(m)))
        .collect()
}

/// The modules of `bit` that are the boundaries in effect that the stage `lower` applied: the Word IR modules
/// of `tops.applied`, found by name in `word`. A later `design.block` is not in it until
/// The stage `lower` runs again. Without a record there are none.
#[must_use]
pub fn applied_in(
    bit: &craft_bit::BitIr,
    word: &craft_word::WordIr,
    tops: Option<&Tops>,
) -> Vec<craft_bit::BModuleId> {
    let Some(tops) = tops else {
        return Vec::new();
    };
    let mut wanted = tops.applied();
    wanted.sort_unstable();
    let names: std::collections::BTreeSet<&str> = word
        .modules()
        .into_iter()
        .filter(|m| wanted.binary_search(&m.raw()).is_ok())
        .map(|m| word.module_name(m))
        .collect();
    bit.modules()
        .into_iter()
        .filter(|&m| names.contains(bit.module_name(m)))
        .collect()
}

/// The kept port bits that `tops` records, as the Bit IR modules and positions that
/// [`crate::specialise::propagate_port_constants_keeping`] reads. A module that `bit` does not have
/// is left out.
#[must_use]
pub fn pins_in(
    bit: &craft_bit::BitIr,
    word: &craft_word::WordIr,
    tops: Option<&Tops>,
) -> crate::specialise::PinKeep {
    let Some(tops) = tops else {
        return crate::specialise::PinKeep::new();
    };
    let rows = tops.pins();
    if rows.is_empty() {
        return crate::specialise::PinKeep::new();
    }
    let names: std::collections::BTreeMap<u32, &str> = word
        .modules()
        .into_iter()
        .map(|m| (m.raw(), word.module_name(m)))
        .collect();
    let by_name: std::collections::BTreeMap<&str, craft_bit::BModuleId> = bit
        .modules()
        .into_iter()
        .map(|m| (bit.module_name(m), m))
        .collect();
    rows.into_iter()
        .filter_map(|(w, c)| {
            let m = *by_name.get(names.get(&w)?)?;
            Some((m, c & 1 == 1, (c >> 1) as usize))
        })
        .collect()
}

/// The modules of `bit` that the walk of unread nodes does not cross: the blocks that the stage
/// `lower` applied ([`applied_in`]), whose ports no fact crosses, and the modules with a port
/// bit that a constraint names ([`pins_in`]), so the pin keeps its meaning at every occurrence.
/// Ascending.
#[must_use]
pub fn sealed_in(
    bit: &craft_bit::BitIr,
    word: &craft_word::WordIr,
    tops: Option<&Tops>,
) -> Vec<craft_bit::BModuleId> {
    let set: std::collections::BTreeSet<craft_bit::BModuleId> = pins_in(bit, word, tops)
        .into_iter()
        .map(|(m, _, _)| m)
        .chain(applied_in(bit, word, tops))
        .collect();
    set.into_iter().collect()
}

/// The rows of [`Tops::with_pins`] for the kept port bits `keep`: the Word IR module of each
/// (found by name; a module the Word IR does not have is left out) and the code of the bit.
#[must_use]
pub fn pin_rows(
    bit: &craft_bit::BitIr,
    word: &craft_word::WordIr,
    keep: &crate::specialise::PinKeep,
) -> Vec<(u32, u32)> {
    let ids: std::collections::BTreeMap<&str, u32> = word
        .modules()
        .into_iter()
        .map(|m| (word.module_name(m), m.raw()))
        .collect();
    keep.iter()
        .filter_map(|&(m, out, pos)| {
            let w = *ids.get(bit.module_name(m))?;
            Some((w, u32::try_from(pos).ok()? * 2 + u32::from(out)))
        })
        .collect()
}

/// The Word IR module IDs of the Bit IR modules `kept`, found by name.
#[must_use]
pub fn word_ids_of(
    bit: &craft_bit::BitIr,
    word: &craft_word::WordIr,
    kept: &[craft_bit::BModuleId],
) -> Vec<u32> {
    let names: std::collections::BTreeSet<&str> =
        kept.iter().map(|&m| bit.module_name(m)).collect();
    word.modules()
        .into_iter()
        .filter(|&m| names.contains(word.module_name(m)))
        .map(craft_word::WModuleId::raw)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{TOPS, Tops, is_module_of};

    /// A module is of its definition by its copy link, never by its spelling.
    #[test]
    fn a_module_is_of_its_definition_and_of_no_other() {
        let hier = craft_db::HierRecord::default().with_origins(&[
            ("leaf_1".to_owned(), "leaf".to_owned()),
            ("leaf_1_1".to_owned(), "leaf_1".to_owned()),
            ("other_1".to_owned(), "other".to_owned()),
        ]);
        let h = Some(&hier);
        for (name, def, want) in [
            ("leaf", "leaf", true),
            ("leaf_1", "leaf", true),
            ("leaf_1_1", "leaf", true),
            ("leaf_2", "leaf", false),
            ("leaf__3", "leaf", false),
            ("other_1", "leaf", false),
            ("leafy", "leaf", false),
        ] {
            assert_eq!(is_module_of(h, name, def), want, "{name} of {def}");
        }
        assert!(!is_module_of(None, "leaf_1", "leaf"));
        assert!(is_module_of(None, "leaf", "leaf"));
    }

    /// A checkpoint of a `Tops` with the copy record `rows` written and read again.
    fn round_trip(rows: &[u32]) -> Result<Tops, craft_db::checkpoint::CheckpointError> {
        round_trip_with(|tops| {
            for &r in rows {
                tops.copied.push(r);
            }
        })
    }

    /// A checkpoint of the `Tops` that `fill` makes, written and read again.
    fn round_trip_with(
        fill: impl FnOnce(&mut Tops),
    ) -> Result<Tops, craft_db::checkpoint::CheckpointError> {
        let mut tops = Tops::default();
        fill(&mut tops);
        let mut db = craft_db::Db::new();
        let mut t = db.begin();
        t.set_extension(std::sync::Arc::new(tops)).unwrap();
        let _ = t.commit("tops");
        let dir = tempfile::tempdir().unwrap();
        let written = craft_db::checkpoint::write(
            &db,
            craft_db::checkpoint::CheckpointHash::root(b"tops"),
            "t",
            craft_api::fact::FactSet::new(),
            &dir.path().join("t.sccp"),
        )
        .unwrap();
        let mut reg = craft_db::ext::SectionRegistry::core();
        reg.register(&TOPS).unwrap();
        let (loaded, _) = craft_db::checkpoint::read_owned(&written.file, &reg)?;
        let tops = loaded
            .snapshot()
            .design
            .ext::<Tops>(&TOPS)
            .cloned()
            .expect("the record is in the design");
        Ok(tops)
    }

    /// The copy record is no row or one row with the value 1; a row of 0, 2 or two rows are
    /// `DB0106` naming the section.
    #[test]
    fn the_copy_record_loads_only_as_no_row_or_one() {
        for (rows, want) in [(&[][..], false), (&[1][..], true)] {
            assert_eq!(round_trip(rows).unwrap().copied(), want, "{rows:?}");
        }
        for rows in [&[0][..], &[2][..], &[1, 1][..]] {
            let Err(err) = round_trip(rows) else {
                panic!("{rows:?} loaded");
            };
            let craft_db::checkpoint::CheckpointError::Malformed { what } = &err else {
                panic!("{err:?}");
            };
            assert!(what.contains("tops.copied"), "{what}");
            assert_eq!(
                craft_api::diag::Diagnostic::from(err).code().as_str(),
                "DB0106",
                "{rows:?}"
            );
        }
    }

    /// The record of the passes on the array registers is no row or one row from 0 to 3, and
    /// each value is its own pair of flags.
    #[test]
    fn the_array_record_loads_only_as_no_row_or_one_code_from_0_to_3() {
        assert_eq!(round_trip_with(|_| {}).unwrap().arrays(), None);
        for code in 0..4u32 {
            let tops = round_trip_with(|t| {
                t.arrays.push(code);
            })
            .unwrap();
            let rec = tops.arrays().unwrap();
            assert_eq!(
                (u32::from(rec.retype), u32::from(rec.flatten)),
                (code & 1, code >> 1),
                "{code}"
            );
            assert_eq!(tops.with_arrays(rec).arrays(), Some(rec));
        }
        for rows in [&[4][..], &[0, 1][..]] {
            let Err(err) = round_trip_with(|t| {
                for &r in rows {
                    t.arrays.push(r);
                }
            }) else {
                panic!("{rows:?} loaded");
            };
            let craft_db::checkpoint::CheckpointError::Malformed { what } = &err else {
                panic!("{err:?}");
            };
            assert!(what.contains("tops.arrays"), "{what}");
        }
    }
}
