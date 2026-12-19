//! The top modules of the elaboration, stored in the design under the extension `tops`.
//!
//! `elaborate` records the Word IR modules it was asked for. A top may also be
//! instantiated by another top; the Bit IR cannot tell it from a module that only others use,
//! so the passes that treat instantiated modules differently from tops read this record.

use std::sync::Arc;

use sc_core::id::DpRegionId;
use sc_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use sc_db::{Column, ExtReader, Extension, ExtensionDef};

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
            doc: "The Word IR module of each boundary in effect that the stage `lower` applied (every member of a merged group in `shared` mode); the later passes and `synth.check` read this set, not the markers; strictly ascending.",
        },
        SectionDoc {
            name: "tops.copied",
            kind: ElemKind::U32,
            doc: "What the stage `lower` copied: one row (no row in a design that holds none), 1 for `hier.mode = flat` (every instance into the top), 2 for `shared` (every instance but those of the boundaries) and 3 for `shared` after a flatten (only the blocks are modules of the netlist). `synth.check` and the golden side read it to make the same copy.",
        },
        SectionDoc {
            name: "tops.csa",
            kind: ElemKind::U32,
            doc: "What the stage `lower` did with the pass `csa_merge`: one row (no row in a design that holds none), 0 when the pass was not in the pipeline of the stage; else 1 plus 2 when the pattern set `trees` was on plus 4 when `exact_extensions` was on. `synth.check` and the stage `dce` read it to run the same merge on the golden side.",
        },
        SectionDoc {
            name: "tops.fact_code",
            kind: ElemKind::U32,
            doc: "The input facts that the stage `lower` applied to a module that the netlist keeps shared, one row for each, parallel to `tops.fact_module` and `tops.fact_with`: `position * 4 + kind`, the position counted among the input bits of the module, and kind 0 for the constant 0, 1 for the constant 1, 2 for the same literal as the input bit in `tops.fact_with`, 3 for its complement. The golden side of `synth.check` applies these facts and no other to the modules of `tops.group_member` and their survivors, then reads each premise again from the result, so a row selects a fact and never justifies it. Ascending by (module, code, with).",
        },
        SectionDoc {
            name: "tops.fact_module",
            kind: ElemKind::U32,
            doc: "The Word IR module of each input fact, a survivor of a merged group; parallel to `tops.fact_code`.",
        },
        SectionDoc {
            name: "tops.fact_with",
            kind: ElemKind::U32,
            doc: "The input bit that kinds 2 and 3 of `tops.fact_code` name (0 for a constant); parallel to `tops.fact_code`.",
        },
        SectionDoc {
            name: "tops.forced_copy",
            kind: ElemKind::U32,
            doc: "The Word IR module of each module that the stage `lower` copied into its parents because `hier.copy` named its definition, although the plan without the list keeps its content shared (a name whose group is copied anyway, a block and a name of no module leave no row); strictly ascending. The golden side of `synth.check` does not read it: it reads the boundaries in `tops.applied`.",
        },
        SectionDoc {
            name: "tops.group_member",
            kind: ElemKind::U32,
            doc: "The Word IR module that the merge of equal modules joined into another, one row for each; parallel to `tops.group_survivor`. The netlist has the survivor only, so the golden side applies to a member the input facts that the netlist applied to its survivor. Strictly ascending.",
        },
        SectionDoc {
            name: "tops.group_survivor",
            kind: ElemKind::U32,
            doc: "The Word IR module that each module of `tops.group_member` was merged into.",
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
    forced_copy: Column<u32>,
    copied: Column<u32>,
    csa: Column<u32>,
    pin_module: Column<u32>,
    pin_code: Column<u32>,
    pin_files: Column<u32>,
    group_member: Column<u32>,
    group_survivor: Column<u32>,
    fact_module: Column<u32>,
    fact_code: Column<u32>,
    fact_with: Column<u32>,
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

/// What the stage `lower` copied (see [`Tops::copied`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CopyMode {
    /// `hier.mode = flat`: every instance into the top.
    Flat,
    /// `hier.mode = shared`: every instance but those of the boundaries.
    Shared,
    /// `hier.mode = shared`, and a flatten (the stage `expand` or `design.flatten`) has since
    /// moved the instances that are no block into the top: the netlist has the modules of the
    /// blocks, as a flat copy with blocks has.
    Expanded,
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
        s.applied = Column::default();
        s.forced_copy = Column::default();
        s.pin_module = Column::default();
        s.pin_code = Column::default();
        s.pin_files = Column::default();
        s.group_member = Column::default();
        s.group_survivor = Column::default();
        s.fact_module = Column::default();
        s.fact_code = Column::default();
        s.fact_with = Column::default();
        for m in sorted {
            s.applied.push(m);
        }
        s
    }

    /// `self` with the modules that `hier.copy` forced to be copied (Word IR modules, see the
    /// section `tops.forced_copy`). Put in order and without repeats here.
    #[must_use]
    pub fn with_forced_copy(&self, modules: &[u32]) -> Tops {
        let mut sorted = modules.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut s = self.clone();
        s.forced_copy = Column::default();
        for m in sorted {
            s.forced_copy.push(m);
        }
        s
    }

    /// The Word IR modules that `hier.copy` forced to be copied, ascending.
    #[must_use]
    pub fn forced_copy(&self) -> Vec<u32> {
        self.forced_copy.iter().copied().collect()
    }

    /// `self` with the record that the stage `lower` copied in `mode`.
    #[must_use]
    pub fn with_copied(&self, mode: CopyMode) -> Tops {
        let mut s = self.clone();
        s.copied = Column::default();
        s.copied.push(match mode {
            CopyMode::Flat => 1,
            CopyMode::Shared => 2,
            CopyMode::Expanded => 3,
        });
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

    /// `self` with the groups of the merge of equal modules: (member, survivor) rows of Word IR
    /// modules, see the section `tops.group_member`. Put in order here.
    #[must_use]
    pub fn with_groups(&self, rows: &[(u32, u32)]) -> Tops {
        let mut sorted = rows.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut s = self.clone();
        s.group_member = Column::default();
        s.group_survivor = Column::default();
        for (m, v) in sorted {
            s.group_member.push(m);
            s.group_survivor.push(v);
        }
        s
    }

    /// `self` with the input facts that the stage `lower` applied to the survivors of the
    /// groups: Word IR module and fact, see the section `tops.fact_code`. Put in order here.
    #[must_use]
    pub fn with_facts(&self, rows: &[(u32, crate::specialise::PortFact)]) -> Tops {
        let mut coded: Vec<(u32, u32, u32)> = rows
            .iter()
            .filter_map(|&(m, f)| {
                let (code, with) = match f {
                    crate::specialise::PortFact::Tied { index, value } => (
                        u32::try_from(index)
                            .ok()?
                            .checked_mul(4)?
                            .checked_add(u32::from(value))?,
                        0,
                    ),
                    crate::specialise::PortFact::Equal { index, with, flip } => (
                        u32::try_from(index)
                            .ok()?
                            .checked_mul(4)?
                            .checked_add(2 + u32::from(flip))?,
                        u32::try_from(with).ok()?,
                    ),
                };
                Some((m, code, with))
            })
            .collect();
        coded.sort_unstable();
        coded.dedup();
        let mut s = self.clone();
        s.fact_module = Column::default();
        s.fact_code = Column::default();
        s.fact_with = Column::default();
        for (m, c, w) in coded {
            s.fact_module.push(m);
            s.fact_code.push(c);
            s.fact_with.push(w);
        }
        s
    }

    /// The merged modules as (member, survivor) rows of Word IR modules, ascending by member.
    #[must_use]
    pub fn groups(&self) -> Vec<(u32, u32)> {
        self.group_member
            .iter()
            .copied()
            .zip(self.group_survivor.iter().copied())
            .collect()
    }

    /// The input facts as (Word IR module, fact) rows.
    #[must_use]
    pub fn facts(&self) -> Vec<(u32, crate::specialise::PortFact)> {
        use crate::specialise::PortFact;
        (0..self.fact_module.len())
            .map(|k| {
                let (m, c, w) = (
                    *self.fact_module.get(k),
                    *self.fact_code.get(k),
                    *self.fact_with.get(k) as usize,
                );
                let index = (c >> 2) as usize;
                let f = match c & 3 {
                    0 | 1 => PortFact::Tied {
                        index,
                        value: c & 1 == 1,
                    },
                    k => PortFact::Equal {
                        index,
                        with: w,
                        flip: k == 3,
                    },
                };
                (m, f)
            })
            .collect()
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

    /// What the stage `lower` did with the pass `csa_merge`, `None` when no record is held.
    #[must_use]
    pub fn csa(&self) -> Option<CsaRecord> {
        self.csa.iter().next().and_then(|c| CsaRecord::of_code(*c))
    }

    /// What the stage `lower` copied, `None` when no record is held.
    #[must_use]
    pub fn copied(&self) -> Option<CopyMode> {
        match self.copied.iter().next() {
            Some(1) => Some(CopyMode::Flat),
            Some(2) => Some(CopyMode::Shared),
            Some(3) => Some(CopyMode::Expanded),
            _ => None,
        }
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
        forced_copy: r.column("tops.forced_copy", Some::<u32>)?,
        copied: r.column("tops.copied", Some::<u32>)?,
        csa: r.column("tops.csa", Some::<u32>)?,
        pin_module: r.column("tops.pin_module", Some::<u32>)?,
        pin_code: r.column("tops.pin_code", Some::<u32>)?,
        pin_files: r.column("tops.pin_files", Some::<u32>)?,
        group_member: r.column("tops.group_member", Some::<u32>)?,
        group_survivor: r.column("tops.group_survivor", Some::<u32>)?,
        fact_module: r.column("tops.fact_module", Some::<u32>)?,
        fact_code: r.column("tops.fact_code", Some::<u32>)?,
        fact_with: r.column("tops.fact_with", Some::<u32>)?,
    };
    if s.group_member.len() != s.group_survivor.len() {
        return Err(r.malformed("tops.group_survivor", "not as long as tops.group_member"));
    }
    if (1..s.group_member.len()).any(|k| s.group_member.get(k - 1) >= s.group_member.get(k)) {
        return Err(r.malformed("tops.group_member", "the modules do not ascend strictly"));
    }
    if s.fact_module.len() != s.fact_code.len() || s.fact_with.len() != s.fact_code.len() {
        return Err(r.malformed(
            "tops.fact_code",
            "not as long as tops.fact_module and tops.fact_with",
        ));
    }
    if (1..s.fact_module.len()).any(|k| {
        (
            s.fact_module.get(k - 1),
            s.fact_code.get(k - 1),
            s.fact_with.get(k - 1),
        ) >= (s.fact_module.get(k), s.fact_code.get(k), s.fact_with.get(k))
    }) {
        return Err(r.malformed("tops.fact_code", "the facts do not ascend strictly"));
    }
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
    if s.copied.len() > 1 || s.copied.iter().any(|&v| !(1..=3).contains(&v)) {
        return Err(r.malformed("tops.copied", "no row, or one row from 1 to 3"));
    }
    if (1..s.module.len()).any(|k| s.module.get(k - 1) >= s.module.get(k)) {
        return Err(r.malformed("tops.module", "the modules do not ascend strictly"));
    }
    if (1..s.forced_copy.len()).any(|k| s.forced_copy.get(k - 1) >= s.forced_copy.get(k)) {
        return Err(r.malformed("tops.forced_copy", "the modules do not ascend strictly"));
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
            RawSection::pod("tops.copied", ElemKind::U32, &self.copied),
            RawSection::pod("tops.csa", ElemKind::U32, &self.csa),
            RawSection::pod("tops.fact_code", ElemKind::U32, &self.fact_code),
            RawSection::pod("tops.fact_module", ElemKind::U32, &self.fact_module),
            RawSection::pod("tops.fact_with", ElemKind::U32, &self.fact_with),
            RawSection::pod("tops.forced_copy", ElemKind::U32, &self.forced_copy),
            RawSection::pod("tops.group_member", ElemKind::U32, &self.group_member),
            RawSection::pod("tops.group_survivor", ElemKind::U32, &self.group_survivor),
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
                && self.forced_copy.iter().eq(o.forced_copy.iter())
                && self.copied.len() == o.copied.len()
                && self.copied.iter().eq(o.copied.iter())
                && self.csa.len() == o.csa.len()
                && self.csa.iter().eq(o.csa.iter())
                && self.pin_module.len() == o.pin_module.len()
                && self.pin_module.iter().eq(o.pin_module.iter())
                && self.pin_code.iter().eq(o.pin_code.iter())
                && self.pin_files.iter().eq(o.pin_files.iter())
                && self.group_member.iter().eq(o.group_member.iter())
                && self.group_survivor.iter().eq(o.group_survivor.iter())
                && self.fact_module.iter().eq(o.fact_module.iter())
                && self.fact_code.iter().eq(o.fact_code.iter())
                && self.fact_with.iter().eq(o.fact_with.iter())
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
pub fn is_module_of(hier: Option<&sc_db::HierRecord>, name: &str, def: &str) -> bool {
    name == def || hier.is_some_and(|h| h.definition(name) == def)
}

/// The modules of `bit` that are blocks: every module elaborated from a definition of
/// `sc_db::blocks` (each copy of it, see [`is_module_of`]). Nothing is marked unless the user
/// asked for it. Sorted by module ID.
#[must_use]
pub fn blocks_in(bit: &sc_bit::BitIr, design: &sc_db::Design) -> Vec<sc_bit::BModuleId> {
    let Some(hier) = design.ext::<sc_db::HierRecord>(&sc_db::HIER) else {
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
    bit: &sc_bit::BitIr,
    word: &sc_word::WordIr,
    tops: Option<&Tops>,
) -> Vec<sc_bit::BModuleId> {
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
    bit: &sc_bit::BitIr,
    word: &sc_word::WordIr,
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
    let by_name: std::collections::BTreeMap<&str, sc_bit::BModuleId> = bit
        .modules()
        .into_iter()
        .map(|m| (bit.module_name(m), m))
        .collect();
    // A module that the merge joined into a survivor has the pins of the survivor: the golden
    // side never merges, and a bit that a constraint names at any occurrence is kept for the
    // whole group.
    let groups = tops.groups();
    let mut all: Vec<(u32, u32)> = rows.clone();
    for &(member, survivor) in &groups {
        all.extend(
            rows.iter()
                .filter(|(w, _)| *w == survivor)
                .map(|&(_, c)| (member, c)),
        );
    }
    all.into_iter()
        .filter_map(|(w, c)| {
            let m = *by_name.get(names.get(&w)?)?;
            Some((m, c & 1 == 1, (c >> 1) as usize))
        })
        .collect()
}

/// The input facts that the golden side applies to the modules that the merge of equal modules
/// joined (see `tops.fact_code`): every member and survivor of a group, found by name in `bit`,
/// takes the facts that the netlist applied to the survivor, and no other. Empty without groups.
#[must_use]
pub fn selected_in(
    bit: &sc_bit::BitIr,
    word: &sc_word::WordIr,
    tops: Option<&Tops>,
) -> crate::specialise::Selected {
    let mut out = crate::specialise::Selected::new();
    let Some(tops) = tops else {
        return out;
    };
    let groups = tops.groups();
    if groups.is_empty() {
        return out;
    }
    let names: std::collections::BTreeMap<u32, &str> = word
        .modules()
        .into_iter()
        .map(|m| (m.raw(), word.module_name(m)))
        .collect();
    let by_name: std::collections::BTreeMap<&str, sc_bit::BModuleId> = bit
        .modules()
        .into_iter()
        .map(|m| (bit.module_name(m), m))
        .collect();
    let mut facts: std::collections::BTreeMap<u32, Vec<crate::specialise::PortFact>> =
        std::collections::BTreeMap::new();
    for (m, f) in tops.facts() {
        facts.entry(m).or_default().push(f);
    }
    for (member, survivor) in groups {
        let mine = facts.get(&survivor).cloned().unwrap_or_default();
        for w in [member, survivor] {
            if let Some(&m) = names.get(&w).and_then(|n| by_name.get(n)) {
                out.insert(m, mine.clone());
            }
        }
    }
    out
}

/// The modules of `bit` that the walk of unread nodes does not cross: the modules with a port
/// bit that a constraint names ([`pins_in`]), so the pin keeps its meaning at every occurrence,
/// and the members and survivors of the groups of merged modules. The netlist holds the
/// survivor of a group and the golden side each member, so a walk across the group would be
/// made on two different trees and could free a different set of nodes. Ascending.
#[must_use]
pub fn sealed_in(
    bit: &sc_bit::BitIr,
    word: &sc_word::WordIr,
    tops: Option<&Tops>,
) -> Vec<sc_bit::BModuleId> {
    let mut set: std::collections::BTreeSet<sc_bit::BModuleId> = pins_in(bit, word, tops)
        .into_iter()
        .map(|(m, _, _)| m)
        .collect();
    if let Some(tops) = tops {
        let names: std::collections::BTreeMap<u32, &str> = word
            .modules()
            .into_iter()
            .map(|m| (m.raw(), word.module_name(m)))
            .collect();
        let by_name: std::collections::BTreeMap<&str, sc_bit::BModuleId> = bit
            .modules()
            .into_iter()
            .map(|m| (bit.module_name(m), m))
            .collect();
        for (member, survivor) in tops.groups() {
            set.extend(
                [member, survivor]
                    .iter()
                    .filter_map(|w| names.get(w).and_then(|n| by_name.get(n)).copied()),
            );
        }
    }
    set.into_iter().collect()
}

/// The rows of [`Tops::with_pins`] for the kept port bits `keep`: the Word IR module of each
/// (found by name; a module the Word IR does not have is left out) and the code of the bit.
#[must_use]
pub fn pin_rows(
    bit: &sc_bit::BitIr,
    word: &sc_word::WordIr,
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
    bit: &sc_bit::BitIr,
    word: &sc_word::WordIr,
    kept: &[sc_bit::BModuleId],
) -> Vec<u32> {
    let names: std::collections::BTreeSet<&str> =
        kept.iter().map(|&m| bit.module_name(m)).collect();
    word.modules()
        .into_iter()
        .filter(|&m| names.contains(word.module_name(m)))
        .map(sc_word::WModuleId::raw)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{CopyMode, TOPS, Tops, is_module_of};

    /// A module is of its definition by its copy link, never by its spelling.
    #[test]
    fn a_module_is_of_its_definition_and_of_no_other() {
        let hier = sc_db::HierRecord::default().with_origins(&[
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
    fn round_trip(rows: &[u32]) -> Result<Tops, sc_db::checkpoint::CheckpointError> {
        round_trip_with(|tops| {
            for &r in rows {
                tops.copied.push(r);
            }
        })
    }

    /// A checkpoint of the `Tops` that `fill` makes, written and read again.
    fn round_trip_with(
        fill: impl FnOnce(&mut Tops),
    ) -> Result<Tops, sc_db::checkpoint::CheckpointError> {
        let mut tops = Tops::default();
        fill(&mut tops);
        let mut db = sc_db::Db::new();
        let mut t = db.begin();
        t.set_extension(std::sync::Arc::new(tops)).unwrap();
        let _ = t.commit("tops");
        let dir = tempfile::tempdir().unwrap();
        let written = sc_db::checkpoint::write(
            &db,
            sc_db::checkpoint::CheckpointHash::root(b"tops"),
            "t",
            sc_api::fact::FactSet::new(),
            &dir.path().join("t.sccp"),
        )
        .unwrap();
        let mut reg = sc_db::ext::SectionRegistry::core();
        reg.register(&TOPS).unwrap();
        let (loaded, _) = sc_db::checkpoint::read_owned(&written.file, &reg)?;
        let tops = loaded
            .snapshot()
            .design
            .ext::<Tops>(&TOPS)
            .cloned()
            .expect("the record is in the design");
        Ok(tops)
    }

    /// The copy record is no row or one row from 1 to 3; the expanded copy round-trips, and a
    /// row of 0 or 4 is `DB0106` naming the section.
    #[test]
    fn the_copy_record_loads_from_one_to_three_only() {
        for (rows, want) in [
            (&[][..], None),
            (&[1][..], Some(CopyMode::Flat)),
            (&[2][..], Some(CopyMode::Shared)),
            (&[3][..], Some(CopyMode::Expanded)),
        ] {
            assert_eq!(round_trip(rows).unwrap().copied(), want, "{rows:?}");
        }
        for rows in [&[0][..], &[4][..], &[1, 1][..]] {
            let Err(err) = round_trip(rows) else {
                panic!("{rows:?} loaded");
            };
            let sc_db::checkpoint::CheckpointError::Malformed { what } = &err else {
                panic!("{err:?}");
            };
            assert!(what.contains("tops.copied"), "{what}");
            assert_eq!(
                sc_api::diag::Diagnostic::from(err).code().as_str(),
                "DB0106",
                "{rows:?}"
            );
        }
    }

    /// The forced copy rows load when they ascend strictly and are `DB0106` naming the section
    /// when they do not.
    #[test]
    fn the_forced_copy_rows_load_only_when_they_ascend_strictly() {
        let load = |rows: &[u32]| {
            round_trip_with(|t| {
                for &r in rows {
                    t.forced_copy.push(r);
                }
            })
        };
        assert_eq!(load(&[1, 4, 9]).unwrap().forced_copy(), [1, 4, 9]);
        for rows in [&[4, 1][..], &[2, 2][..]] {
            let Err(err) = load(rows) else {
                panic!("{rows:?} loaded");
            };
            let sc_db::checkpoint::CheckpointError::Malformed { what } = &err else {
                panic!("{err:?}");
            };
            assert!(what.contains("tops.forced_copy"), "{what}");
            assert_eq!(
                sc_api::diag::Diagnostic::from(err).code().as_str(),
                "DB0106"
            );
        }
        // The builder puts the rows in order and drops repeats.
        assert_eq!(
            Tops::default()
                .with_forced_copy(&[9, 1, 9, 4])
                .forced_copy(),
            [1, 4, 9]
        );
    }
}
