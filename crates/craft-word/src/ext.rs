//! The checkpoint sections of the Word IR.
//!
//! A [`WordIr`] is an extension of the design, stored under the name `word`. Its frozen
//! copy is stored under `word.golden`. Both write the same sections under their own prefix.

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{ExtReader, Extension, ExtensionDef};

use crate::bits::Bits;
use crate::ids::{MAX_WIDTH, NONE};
use crate::ir::{Counted, Role, WordIr};
use crate::op::{OpKind, Pred};

/// The sections of one extension, for the prefix `$p`. Sorted by name.
macro_rules! sections {
    ($p:literal) => {
        &[
            SectionDoc {
                name: concat!($p, ".args.value"),
                kind: ElemKind::U32,
                doc: "Operand pool: the ValueId of each operand of each op.",
            },
            SectionDoc {
                name: concat!($p, ".attach.entries.members"),
                kind: ElemKind::U32x2,
                doc: "Per attach entry: [start, count] of its members in the member tables.",
            },
            SectionDoc {
                name: concat!($p, ".attach.entries.module"),
                kind: ElemKind::U32,
                doc: "Per attach entry: the WModuleId of its module.",
            },
            SectionDoc {
                name: concat!($p, ".attach.entries.name"),
                kind: ElemKind::U32,
                doc: "Per attach entry: the StrId of the name of the wire.",
            },
            SectionDoc {
                name: concat!($p, ".attach.members.a"),
                kind: ElemKind::U32x2,
                doc: "Per attach member: [kind, port or inst]: kind 0 is an inout port of the module (its index), 1 an inout pin of an instance, 2 an output pin of an instance, 3 an input pin of an instance that is a load (for kinds 1 to 3 the OpId of the instance).",
            },
            SectionDoc {
                name: concat!($p, ".attach.members.b"),
                kind: ElemKind::U32x2,
                doc: "Per attach member: [pin or result index, lowest bit].",
            },
            SectionDoc {
                name: concat!($p, ".attach.members.hi"),
                kind: ElemKind::U32,
                doc: "Per attach member: one past its highest bit.",
            },
            SectionDoc {
                name: concat!($p, ".consts.words"),
                kind: ElemKind::U32,
                doc: "Constant pool: little-endian 32-bit words of every constant.",
            },
            SectionDoc {
                name: concat!($p, ".inouts.module"),
                kind: ElemKind::U32,
                doc: "Per inout port: the WModuleId of its module.",
            },
            SectionDoc {
                name: concat!($p, ".inouts.name"),
                kind: ElemKind::U32,
                doc: "Per inout port: the StrId of its name.",
            },
            SectionDoc {
                name: concat!($p, ".inouts.width"),
                kind: ElemKind::U32,
                doc: "Per inout port: its width in bits.",
            },
            SectionDoc {
                name: concat!($p, ".modules.alive"),
                kind: ElemKind::U8,
                doc: "Per module: 1 when live, 0 when dead.",
            },
            SectionDoc {
                name: concat!($p, ".modules.library"),
                kind: ElemKind::U8,
                doc: "Per module: 1 for a library module (ports only), 0 otherwise.",
            },
            SectionDoc {
                name: concat!($p, ".modules.name"),
                kind: ElemKind::U32,
                doc: "Per module: the StrId of its name.",
            },
            SectionDoc {
                name: concat!($p, ".ops.alive"),
                kind: ElemKind::U8,
                doc: "Per op: 1 when live, 0 when killed.",
            },
            SectionDoc {
                name: concat!($p, ".ops.anchor"),
                kind: ElemKind::U32x2,
                doc: "Per op: its anchor [base, leaf code], or [u32::MAX, 0] for none; the code is 0 for a source op, 1 for the high index padding, 2 for an anchored undef op and 3 plus d for the padding op d.",
            },
            SectionDoc {
                name: concat!($p, ".ops.args"),
                kind: ElemKind::U32x2,
                doc: "Per op: [start, count] of its operands in the operand pool.",
            },
            SectionDoc {
                name: concat!($p, ".ops.attr"),
                kind: ElemKind::U32x2,
                doc: "Per op: two attribute words, whose meaning depends on the kind.",
            },
            SectionDoc {
                name: concat!($p, ".ops.dp_region"),
                kind: ElemKind::U32,
                doc: "Per op: the datapath region ID, or u32::MAX for none.",
            },
            SectionDoc {
                name: concat!($p, ".ops.kind"),
                kind: ElemKind::U8,
                doc: "Per op: the pinned code of its kind.",
            },
            SectionDoc {
                name: concat!($p, ".ops.module"),
                kind: ElemKind::U32,
                doc: "Per op: the WModuleId of its module.",
            },
            SectionDoc {
                name: concat!($p, ".ops.results"),
                kind: ElemKind::U32x2,
                doc: "Per op: [first ValueId, count] of its results.",
            },
            SectionDoc {
                name: concat!($p, ".ops.span"),
                kind: ElemKind::U32x2,
                doc: "Per op: [start, end] byte offsets of its source location.",
            },
            SectionDoc {
                name: concat!($p, ".ops.span_file"),
                kind: ElemKind::U32,
                doc: "Per op: the StrId of its source file, or u32::MAX for none.",
            },
            SectionDoc {
                name: concat!($p, ".strings.bytes"),
                kind: ElemKind::U8,
                doc: "Text of the string pool.",
            },
            SectionDoc {
                name: concat!($p, ".strings.offsets"),
                kind: ElemKind::U64,
                doc: "Running byte offsets of the strings in the string pool.",
            },
            SectionDoc {
                name: concat!($p, ".values.elem"),
                kind: ElemKind::U32,
                doc: "Per value: the element width in bits of an array value, 0 for an integer; the width is then a multiple of it.",
            },
            SectionDoc {
                name: concat!($p, ".values.op"),
                kind: ElemKind::U32,
                doc: "Per value: the OpId of the op that makes it.",
            },
            SectionDoc {
                name: concat!($p, ".values.width"),
                kind: ElemKind::U32,
                doc: "Per value: its width in bits.",
            },
        ]
    };
}

/// The working Word IR of a design.
pub static WORD: ExtensionDef = ExtensionDef {
    name: "word",
    about: "The Word IR: word-level modules, ops and values.",
    sections: sections!("word"),
    load: load_working,
};

/// The frozen copy of the Word IR, kept to check later results against.
pub static WORD_GOLDEN: ExtensionDef = ExtensionDef {
    name: "word.golden",
    about: "The frozen copy of the Word IR.",
    sections: sections!("word.golden"),
    load: load_golden,
};

// Indexes into the sections of a definition.
const ARGS_VALUE: usize = 0;
const ATTACH_ENTRIES_MEMBERS: usize = 1;
const ATTACH_ENTRIES_MODULE: usize = 2;
const ATTACH_ENTRIES_NAME: usize = 3;
const ATTACH_MEMBERS_A: usize = 4;
const ATTACH_MEMBERS_B: usize = 5;
const ATTACH_MEMBERS_HI: usize = 6;
const CONSTS_WORDS: usize = 7;
const INOUTS_MODULE: usize = 8;
const INOUTS_NAME: usize = 9;
const INOUTS_WIDTH: usize = 10;
const MODULES_ALIVE: usize = 11;
const MODULES_LIBRARY: usize = 12;
const MODULES_NAME: usize = 13;
const OPS_ALIVE: usize = 14;
const OPS_ANCHOR: usize = 15;
const OPS_ARGS: usize = 16;
const OPS_ATTR: usize = 17;
const OPS_DP_REGION: usize = 18;
const OPS_KIND: usize = 19;
const OPS_MODULE: usize = 20;
const OPS_RESULTS: usize = 21;
const OPS_SPAN: usize = 22;
const OPS_SPAN_FILE: usize = 23;
const STRINGS_BYTES: usize = 24;
const STRINGS_OFFSETS: usize = 25;
const VALUES_ELEM: usize = 26;
const VALUES_OP: usize = 27;
const VALUES_WIDTH: usize = 28;

fn load_working(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    load(r, &WORD, Role::Working)
}

fn load_golden(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    load(r, &WORD_GOLDEN, Role::Golden)
}

fn flag(v: u8) -> Option<bool> {
    match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Reads and checks codes, ranges and references. The semantic rules are the verifier's.
#[allow(clippy::too_many_lines, reason = "one check per column")]
fn load(
    r: &ExtReader<'_>,
    def: &'static ExtensionDef,
    role: Role,
) -> Result<Arc<dyn Extension>, CheckpointError> {
    let n = |i: usize| def.sections[i].name;
    let args_value = r.column(n(ARGS_VALUE), Some::<u32>)?;
    let consts_words = r.column(n(CONSTS_WORDS), Some::<u32>)?;
    let modules_alive = r.column(n(MODULES_ALIVE), flag)?;
    let modules_library = r.column(n(MODULES_LIBRARY), flag)?;
    let modules_name = r.column(n(MODULES_NAME), Some::<u32>)?;
    let ops_alive = Counted::from_column(r.column(n(OPS_ALIVE), flag)?);
    let ops_anchor = r.column(n(OPS_ANCHOR), |w: [u32; 2]| {
        crate::undef::Anchor::words_valid(w).then_some(w)
    })?;
    let ops_args = r.column(n(OPS_ARGS), Some::<[u32; 2]>)?;
    let ops_attr = r.column(n(OPS_ATTR), Some::<[u32; 2]>)?;
    let ops_dp_region = r.dp_region_tags(n(OPS_DP_REGION))?;
    let ops_kind = r.column(n(OPS_KIND), OpKind::from_code)?;
    let ops_module = Counted::from_column(r.column(n(OPS_MODULE), Some::<u32>)?);
    let ops_results = r.column(n(OPS_RESULTS), Some::<[u32; 2]>)?;
    let ops_span = r.column(n(OPS_SPAN), Some::<[u32; 2]>)?;
    let ops_span_file = r.column(n(OPS_SPAN_FILE), Some::<u32>)?;
    let strings = r.strings(n(STRINGS_OFFSETS), n(STRINGS_BYTES))?;
    let inout_module = r.column(n(INOUTS_MODULE), Some::<u32>)?;
    let inout_name = r.column(n(INOUTS_NAME), Some::<u32>)?;
    let inout_width = r.column(n(INOUTS_WIDTH), Some::<u32>)?;
    let entry_members = r.column(n(ATTACH_ENTRIES_MEMBERS), Some::<[u32; 2]>)?;
    let entry_module = r.column(n(ATTACH_ENTRIES_MODULE), Some::<u32>)?;
    let entry_name = r.column(n(ATTACH_ENTRIES_NAME), Some::<u32>)?;
    let member_a = r.column(n(ATTACH_MEMBERS_A), Some::<[u32; 2]>)?;
    let member_b = r.column(n(ATTACH_MEMBERS_B), Some::<[u32; 2]>)?;
    let member_hi = r.column(n(ATTACH_MEMBERS_HI), Some::<u32>)?;
    let values_elem = r.column(n(VALUES_ELEM), Some::<u32>)?;
    let values_op = r.column(n(VALUES_OP), Some::<u32>)?;
    let values_width = r.column(n(VALUES_WIDTH), Some::<u32>)?;

    let n_mod = r.same_len(&[
        (n(MODULES_ALIVE), modules_alive.len()),
        (n(MODULES_LIBRARY), modules_library.len()),
        (n(MODULES_NAME), modules_name.len()),
    ])?;
    let n_ops = r.same_len(&[
        (n(OPS_ALIVE), ops_alive.len()),
        (n(OPS_ANCHOR), ops_anchor.len()),
        (n(OPS_ARGS), ops_args.len()),
        (n(OPS_ATTR), ops_attr.len()),
        (n(OPS_DP_REGION), ops_dp_region.len()),
        (n(OPS_KIND), ops_kind.len()),
        (n(OPS_MODULE), ops_module.len()),
        (n(OPS_RESULTS), ops_results.len()),
        (n(OPS_SPAN), ops_span.len()),
        (n(OPS_SPAN_FILE), ops_span_file.len()),
    ])?;
    let n_val = r.same_len(&[
        (n(VALUES_ELEM), values_elem.len()),
        (n(VALUES_OP), values_op.len()),
        (n(VALUES_WIDTH), values_width.len()),
    ])?;
    let n_inouts = r.same_len(&[
        (n(INOUTS_MODULE), inout_module.len()),
        (n(INOUTS_NAME), inout_name.len()),
        (n(INOUTS_WIDTH), inout_width.len()),
    ])?;
    let n_entries = r.same_len(&[
        (n(ATTACH_ENTRIES_MEMBERS), entry_members.len()),
        (n(ATTACH_ENTRIES_MODULE), entry_module.len()),
        (n(ATTACH_ENTRIES_NAME), entry_name.len()),
    ])?;
    let n_members = r.same_len(&[
        (n(ATTACH_MEMBERS_A), member_a.len()),
        (n(ATTACH_MEMBERS_B), member_b.len()),
        (n(ATTACH_MEMBERS_HI), member_hi.len()),
    ])?;
    let n_pool = args_value.len();
    let n_consts = consts_words.len();
    let n_str = strings.len();

    for name in modules_name.iter() {
        if *name >= n_str {
            return Err(r.malformed(n(MODULES_NAME), "a name is not a string of the pool"));
        }
    }
    for ((op, w), e) in values_op
        .iter()
        .zip(values_width.iter())
        .zip(values_elem.iter())
    {
        if *op >= n_ops {
            return Err(r.malformed(n(VALUES_OP), "an op is out of range"));
        }
        if !(1..=MAX_WIDTH).contains(w) {
            return Err(r.malformed(n(VALUES_WIDTH), "a width is not between 1 and the maximum"));
        }
        if *e != 0 && w % e != 0 {
            return Err(r.malformed(
                n(VALUES_ELEM),
                "an element width does not divide the width of its array",
            ));
        }
    }
    for v in args_value.iter() {
        if *v >= n_val {
            return Err(r.malformed(n(ARGS_VALUE), "an operand is not a value"));
        }
    }
    for i in 0..n_ops {
        let [arg_start, arg_count] = *ops_args.get(i);
        if u64::from(arg_start) + u64::from(arg_count) > u64::from(n_pool) {
            return Err(r.malformed(n(OPS_ARGS), "an operand range is past the operand pool"));
        }
        let [first, count] = *ops_results.get(i);
        if u64::from(first) + u64::from(count) > u64::from(n_val) {
            return Err(r.malformed(n(OPS_RESULTS), "a result range is past the values"));
        }
        if *ops_module.get(i) >= n_mod {
            return Err(r.malformed(n(OPS_MODULE), "a module is out of range"));
        }
        // An op reads values of its own module only; the edits of one module rely on it.
        for j in arg_start..arg_start + arg_count {
            let owner = *values_op.get(*args_value.get(j));
            if *ops_module.get(owner) != *ops_module.get(i) {
                return Err(r.malformed(n(ARGS_VALUE), "an operand is a value of another module"));
            }
        }
        let file = *ops_span_file.get(i);
        if file != NONE && file >= n_str {
            return Err(r.malformed(n(OPS_SPAN_FILE), "a file is not a string of the pool"));
        }
        let [a0, a1] = *ops_attr.get(i);
        let kind = *ops_kind.get(i);
        let [_, n_results] = *ops_results.get(i);
        let [_, n_args] = *ops_args.get(i);
        // An output and a write port have no result; an output has a driver, except in a library module, where it has a
        // result (its width) and no driver.
        let library = *modules_library.get(*ops_module.get(i));
        let want_results = match kind {
            OpKind::Output if library => Some(1),
            OpKind::Output | OpKind::WritePort => Some(0),
            OpKind::Inst => None,
            _ => Some(1),
        };
        if want_results.is_some_and(|w| w != n_results) {
            return Err(r.malformed(n(OPS_RESULTS), "an op has the wrong number of results"));
        }
        if kind == OpKind::Output && !library && n_args != 1 {
            return Err(r.malformed(n(OPS_ARGS), "an output does not have one operand"));
        }
        match kind {
            OpKind::Input | OpKind::Output if a0 >= n_str => {
                return Err(r.malformed(n(OPS_ATTR), "a port name is not a string of the pool"));
            }
            OpKind::Inst if a0 >= n_mod || a1 >= n_str => {
                return Err(r.malformed(
                    n(OPS_ATTR),
                    "an instance names a module or string out of range",
                ));
            }
            OpKind::Memory if a1 >= n_str => {
                return Err(r.malformed(n(OPS_ATTR), "a memory name is not a string of the pool"));
            }
            OpKind::Reg | OpKind::Latch | OpKind::ClockGate => {
                // The name lists the bits of the op. A file of an older layout holds the
                // string 0 here, which does not name the bits, so it is refused.
                let [first, _] = *ops_results.get(i);
                let fits = a1 < n_str
                    && first < n_val
                    && crate::seqname::bit_count(strings.get(a1))
                        == Some(u64::from(*values_width.get(first)));
                if !fits {
                    return Err(r.malformed(
                        n(OPS_ATTR),
                        "the name of a register, latch or clock gate does not name the bits \
                         of the op",
                    ));
                }
            }
            OpKind::Macc if a1 % 2 != 0 || u64::from(a0) + u64::from(a1) > u64::from(n_consts) => {
                return Err(r.malformed(
                    n(OPS_ATTR),
                    "a macc term range is odd or past the constant pool",
                ));
            }
            OpKind::Icmp if Pred::from_code(a0).is_none() => {
                return Err(r.malformed(n(OPS_ATTR), "a comparison has an unknown predicate"));
            }
            OpKind::Const => {
                let [first, count] = *ops_results.get(i);
                if count != 1 {
                    return Err(r.malformed(n(OPS_RESULTS), "a constant does not have one result"));
                }
                let width = *values_width.get(first);
                let words = u64::from(width).div_ceil(32);
                if u64::from(a1) != words || u64::from(a0) + words > u64::from(n_consts) {
                    return Err(r.malformed(
                        n(OPS_ATTR),
                        "a constant range does not fit the pool or its width",
                    ));
                }
                let pool: Vec<u32> = (a0..a0 + a1).map(|j| *consts_words.get(j)).collect();
                if Bits::from_words(width, &pool).is_err() {
                    return Err(
                        r.malformed(n(OPS_ATTR), "a constant has a bit set above its width")
                    );
                }
            }
            _ => {}
        }
    }

    // The inout ports and the attach lists: references and ranges here, the rules in the
    // verifier.
    let mut by_module = vec![crate::attach::ModWires::default(); n_mod as usize];
    for i in 0..n_inouts {
        let m = *inout_module.get(i);
        if m >= n_mod {
            return Err(r.malformed(n(INOUTS_MODULE), "a module is out of range"));
        }
        if *inout_name.get(i) >= n_str {
            return Err(r.malformed(n(INOUTS_NAME), "a name is not a string of the pool"));
        }
        // The top bit is the vector mark of a one-bit port.
        let stored = *inout_width.get(i);
        let width = stored & !crate::ir::PORT_VECTOR;
        if !(1..=MAX_WIDTH).contains(&width) {
            return Err(r.malformed(n(INOUTS_WIDTH), "a width is not between 1 and the maximum"));
        }
        if stored != width && width != 1 {
            return Err(r.malformed(
                n(INOUTS_WIDTH),
                "the vector mark is on a port that is not one bit wide",
            ));
        }
        by_module[m as usize].inouts.push(i);
    }
    let mut claimed = vec![false; n_members as usize];
    for e in 0..n_entries {
        let m = *entry_module.get(e);
        if m >= n_mod {
            return Err(r.malformed(n(ATTACH_ENTRIES_MODULE), "a module is out of range"));
        }
        if *entry_name.get(e) >= n_str {
            return Err(r.malformed(n(ATTACH_ENTRIES_NAME), "a name is not a string of the pool"));
        }
        let [start, count] = *entry_members.get(e);
        if u64::from(start) + u64::from(count) > u64::from(n_members) {
            return Err(r.malformed(
                n(ATTACH_ENTRIES_MEMBERS),
                "a member range is past the member tables",
            ));
        }
        for j in start..start + count {
            if std::mem::replace(&mut claimed[j as usize], true) {
                return Err(r.malformed(
                    n(ATTACH_ENTRIES_MEMBERS),
                    "a member belongs to two attach entries",
                ));
            }
        }
        by_module[m as usize].entries.push(e);
    }
    for j in 0..n_members {
        let [kind, a] = *member_a.get(j);
        let bound = match kind {
            crate::attach::MEMBER_PORT => n_inouts,
            crate::attach::MEMBER_PIN
            | crate::attach::MEMBER_DRIVE
            | crate::attach::MEMBER_LOAD => n_ops,
            _ => return Err(r.malformed(n(ATTACH_MEMBERS_A), "a member has an unknown kind")),
        };
        if a >= bound {
            return Err(r.malformed(
                n(ATTACH_MEMBERS_A),
                "a member names a port or op out of range",
            ));
        }
        if member_b.get(j)[1] >= *member_hi.get(j) {
            return Err(r.malformed(n(ATTACH_MEMBERS_HI), "a member has an empty bit range"));
        }
    }
    let mut ports = vec![Vec::new(); n_mod as usize];
    for i in 0..n_ops {
        if matches!(*ops_kind.get(i), OpKind::Input | OpKind::Output) {
            ports[*ops_module.get(i) as usize].push(i);
        }
    }
    let mut mod_ops = vec![Vec::new(); n_mod as usize];
    for i in 0..n_ops {
        mod_ops[*ops_module.get(i) as usize].push(i);
    }
    let mut intern = BTreeMap::new();
    for (i, s) in strings.iter().enumerate() {
        intern
            .entry(Arc::clone(s))
            .or_insert(u32::try_from(i).unwrap_or(NONE));
    }
    Ok(Arc::new(WordIr {
        role,
        args_value,
        consts_words,
        modules_alive,
        modules_library,
        modules_name,
        ops_alive,
        ops_anchor,
        ops_args,
        ops_attr,
        ops_kind,
        ops_module,
        ops_dp_region,
        ops_results,
        ops_span,
        ops_span_file,
        strings,
        values_op,
        values_width,
        values_elem,
        intern: Arc::new(intern),
        ports: Arc::new(ports),
        mod_ops: Arc::new(mod_ops.into_iter().map(Arc::new).collect()),
        probes: crate::ir::Probes::default(),
        wires: crate::attach::Wires {
            inout_module,
            inout_name,
            inout_width,
            entry_module,
            entry_name,
            entry_members,
            member_a,
            member_b,
            member_hi,
            by_module: Arc::new(by_module),
        },
    }))
}

impl Extension for WordIr {
    fn def(&self) -> &'static ExtensionDef {
        match self.role {
            Role::Working => &WORD,
            Role::Golden => &WORD_GOLDEN,
        }
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        let s = self.def().sections;
        let n = |i: usize| s[i].name;
        let (offsets, bytes) =
            RawSection::strings(n(STRINGS_OFFSETS), n(STRINGS_BYTES), &self.strings)?;
        Ok(vec![
            RawSection::pod(n(ARGS_VALUE), ElemKind::U32, &self.args_value),
            RawSection::pod(
                n(ATTACH_ENTRIES_MEMBERS),
                ElemKind::U32x2,
                &self.wires.entry_members,
            ),
            RawSection::pod(
                n(ATTACH_ENTRIES_MODULE),
                ElemKind::U32,
                &self.wires.entry_module,
            ),
            RawSection::pod(
                n(ATTACH_ENTRIES_NAME),
                ElemKind::U32,
                &self.wires.entry_name,
            ),
            RawSection::pod(n(ATTACH_MEMBERS_A), ElemKind::U32x2, &self.wires.member_a),
            RawSection::pod(n(ATTACH_MEMBERS_B), ElemKind::U32x2, &self.wires.member_b),
            RawSection::pod(n(ATTACH_MEMBERS_HI), ElemKind::U32, &self.wires.member_hi),
            RawSection::pod(n(CONSTS_WORDS), ElemKind::U32, &self.consts_words),
            RawSection::pod(n(INOUTS_MODULE), ElemKind::U32, &self.wires.inout_module),
            RawSection::pod(n(INOUTS_NAME), ElemKind::U32, &self.wires.inout_name),
            RawSection::pod(n(INOUTS_WIDTH), ElemKind::U32, &self.wires.inout_width),
            RawSection::mapped(n(MODULES_ALIVE), ElemKind::U8, &self.modules_alive, |b| {
                u8::from(*b)
            }),
            RawSection::mapped(
                n(MODULES_LIBRARY),
                ElemKind::U8,
                &self.modules_library,
                |b| u8::from(*b),
            ),
            RawSection::pod(n(MODULES_NAME), ElemKind::U32, &self.modules_name),
            RawSection::mapped(n(OPS_ALIVE), ElemKind::U8, &self.ops_alive, |b| {
                u8::from(*b)
            }),
            RawSection::pod(n(OPS_ANCHOR), ElemKind::U32x2, &self.ops_anchor),
            RawSection::pod(n(OPS_ARGS), ElemKind::U32x2, &self.ops_args),
            RawSection::pod(n(OPS_ATTR), ElemKind::U32x2, &self.ops_attr),
            RawSection::dp_region_tags(n(OPS_DP_REGION), &self.ops_dp_region),
            RawSection::mapped(n(OPS_KIND), ElemKind::U8, &self.ops_kind, |k| k.code()),
            RawSection::pod(n(OPS_MODULE), ElemKind::U32, &self.ops_module),
            RawSection::pod(n(OPS_RESULTS), ElemKind::U32x2, &self.ops_results),
            RawSection::pod(n(OPS_SPAN), ElemKind::U32x2, &self.ops_span),
            RawSection::pod(n(OPS_SPAN_FILE), ElemKind::U32, &self.ops_span_file),
            bytes,
            offsets,
            RawSection::pod(n(VALUES_ELEM), ElemKind::U32, &self.values_elem),
            RawSection::pod(n(VALUES_OP), ElemKind::U32, &self.values_op),
            RawSection::pod(n(VALUES_WIDTH), ElemKind::U32, &self.values_width),
        ])
    }

    fn changed_units(&self, since: &dyn Extension) -> Option<Vec<u32>> {
        Some(WordIr::changed_units(self, since.downcast_ref::<WordIr>()?))
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<WordIr>()
            .is_some_and(|o| WordIr::content_eq(self, o))
    }

    fn retag(&self, from: DpRegionId, to: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        if self.role == Role::Golden
            || to == Some(from)
            || !self.ops_dp_region.iter().any(|t| *t == Some(from))
        {
            return None;
        }
        let mut out = self.clone();
        match to {
            None => out.clear_dp_region(from),
            Some(into) => out.merge_dp_region(into, from),
        };
        Some(Arc::new(out))
    }

    fn clear_dp_regions(&self, regions: &[DpRegionId]) -> (Option<Arc<dyn Extension>>, Vec<bool>) {
        let (out, hits) = self.clear_dp_regions_batch(regions);
        (out.map(|x| Arc::new(x) as Arc<dyn Extension>), hits)
    }

    /// Live ops only, as the verifier counts them. A golden value keeps its tags through a
    /// merge, so it has no say.
    fn dp_region_modules(&self, region: DpRegionId) -> Vec<u32> {
        if self.role == Role::Golden {
            return Vec::new();
        }
        let mut out: Vec<u32> = (0..self.ops_dp_region.len())
            .filter(|&i| *self.ops_alive.get(i) && *self.ops_dp_region.get(i) == Some(region))
            .map(|i| *self.ops_module.get(i))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn dp_region_tag_end(&self) -> u32 {
        self.ops_dp_region
            .iter()
            .flatten()
            .map(|r| r.raw() + 1)
            .max()
            .unwrap_or(0)
    }
}
