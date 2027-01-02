//! Several tri-state drivers of one net: which drivers write the same bits, the one value that
//! they give, the enable that a module exports for an output, and the words of the diagnostics.
//!
//! A reader of RTL gives the nets of a module and their drivers by number, and the enable and
//! the data of each driver as values of the Word IR. Like [`crate::pads`], this module reads
//! neither the exchange nor anything else of slang: the lowering of the exchange
//! (`lower::driver`, `lower::tristate`) uses it, and so does `craft-downto`, which builds Word IR
//! itself.
//!
//! - [`groups`] takes the writes of the tri-state drivers and gives the drivers that share bits.
//! - [`merge`] takes the enable and the data of each of them and gives the value of the net.
//! - [`export_enables`] adds the output port `<port>#en` ([`EN_SUFFIX`]) to a module, so that an
//!   instance of it can be one of the drivers.
//! - [`merged`] is the note and [`conflict`] the error for a net with several drivers.
//!
//! **The value.** Each bit is resolved by itself. A driver that is off leaves the bit to the
//! others, one driver on gives its data, two drivers on with the same data give that data, and two
//! on with different data give x (IEEE 1800-2023 6.6.1, Table 6-2; the resolution function of
//! `std_logic`, IEEE 1076-2008 6.3 and 16.7, gives the same for the values '0', '1' and 'Z'). The
//! result is one `word.tristate` whose enable is the `or` of the enables and whose data is a
//! priority `mux` chain in driver order: the data of the first enabled driver, and a don't care
//! when none is enabled. The x of two enabled drivers with different data is a free value in the
//! two-state Word IR: the bits of one `undef`, taken where an enabled driver differs from the
//! chain, and `refine_undef` gives it a value and a record. The other bits keep their value, also
//! when a bit beside them is free. The chain is not a `onehot_mux`: that op makes two or more
//! enables a don't care, which would also free the case of enabled drivers that agree, and their
//! common value is the value of the net.
//!
//! **The data.** The data of a driver may not be z itself: a z there is no data. The reader
//! checks that before it merges.
//!
//! **Instances.** An instance output can be one of the drivers. The enable of the driver is
//! inside the callee, so a callee that some module instantiates exports it as one more `output`
//! port, `<port>#en`, after its declared ports: the enable of the `tristate` that drives the
//! output, or the enable that an instance below gives for it. An `inst` op then has the enable as
//! one more result. The declared ports and the operands of an `inst` op do not change, so
//! instance operand `i` is still input port `i`. An output that has no single enable (a `concat`
//! of tri-state parts) exports none.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Code, Diagnostic, Location};
use craft_word::{OpKind, OpSpec, Pred, StrId, ValueId, WModuleId, WordIr};

use crate::codes::{RTL0247, RTL0252};

/// The end of the name of the output port that exports the enable of the tri-state output of
/// the same name. A module with a port of that name exports none for the port.
pub const EN_SUFFIX: &str = "#en";

/// One tri-state driver: it drives `data` where `en`, one bit, is 1, and nothing elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Driver {
    /// The enable.
    pub en: ValueId,
    /// The data, of the width of the bits that it drives.
    pub data: ValueId,
}

/// The tri-state drivers that write the same bits `lo..hi` of a net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The net.
    pub net: u32,
    /// The lowest bit.
    pub lo: u32,
    /// The end of the bits.
    pub hi: u32,
    /// The drivers, ascending, each once.
    pub drivers: Vec<u32>,
    /// The last driver that writes the bits more than once: an ordinary conflict, no merge.
    pub twice: Option<u32>,
}

/// The groups of `writes`, each a net, the bits `lo..hi` and the number of a tri-state driver,
/// by net and bits. A driver that is alone on its bits and writes them once is in no group.
/// Drivers of overlapping but different bits are in no common group: a reader cuts its writes at
/// the ends of the others first, or refuses them.
#[must_use]
pub fn groups(writes: impl Iterator<Item = (u32, u32, u32, u32)>) -> Vec<Group> {
    let mut by_range: BTreeMap<(u32, u32, u32), Vec<u32>> = BTreeMap::new();
    for (net, lo, hi, driver) in writes {
        by_range.entry((net, lo, hi)).or_default().push(driver);
    }
    let mut out = Vec::new();
    for ((net, lo, hi), mut drivers) in by_range {
        drivers.sort_unstable();
        let twice = drivers.windows(2).rfind(|w| w[0] == w[1]);
        let twice = twice.map(|w| w[0]);
        drivers.dedup();
        if drivers.len() > 1 || twice.is_some() {
            out.push(Group {
                net,
                lo,
                hi,
                drivers,
                twice,
            });
        }
    }
    out
}

/// The value of several tri-state drivers of the same `width` bits: `tristate(or(en_i), data)`.
/// `chain` is `mux(en_0, d_0, mux(en_1, d_1, ... d_n))`. For one bit, `data` is
/// `mux(clash, undef, chain)`, where `clash` is true when an enabled driver carries data that
/// differs from the chain. For several bits `clash` is a word with such a bit for each of them,
/// and `data` is `chain xor (clash and undef)`. `drivers` are in driver order. `emit` adds an op to
/// the module under construction and gives its value, or the value that the op folds to; the
/// reader gives the ops their place.
///
/// # Errors
/// `RTL0252` for fewer than two drivers, and the errors of the ops.
pub fn merge(
    drivers: &[Driver],
    width: u32,
    emit: &mut dyn FnMut(OpSpec<'_>) -> Result<ValueId, Diagnostic>,
) -> Result<ValueId, Diagnostic> {
    let Some((last, init)) = drivers.split_last().filter(|(_, init)| !init.is_empty()) else {
        return Err(Diagnostic::new(
            RTL0252,
            "a merge of tri-state drivers has fewer than two",
        ));
    };
    let mut chain = last.data;
    for d in init.iter().rev() {
        chain = emit(OpSpec::Mux {
            sel: d.en,
            t: d.data,
            f: chain,
        })?;
    }
    // The first driver never differs from the chain where it is enabled.
    let mut clashes = Vec::with_capacity(init.len());
    for d in drivers.iter().copied().skip(1) {
        clashes.push(differs(d, chain, width, emit)?);
    }
    let clash = if let [one] = clashes.as_slice() {
        *one
    } else {
        emit(OpSpec::Nary {
            kind: OpKind::Or,
            args: &clashes,
        })?
    };
    let free = emit(OpSpec::Undef { width })?;
    let data = if width == 1 {
        emit(OpSpec::Mux {
            sel: clash,
            t: free,
            f: chain,
        })?
    } else {
        let taken = emit(OpSpec::Nary {
            kind: OpKind::And,
            args: &[clash, free],
        })?;
        emit(OpSpec::Nary {
            kind: OpKind::Xor,
            args: &[chain, taken],
        })?
    };
    let ens: Vec<ValueId> = drivers.iter().map(|d| d.en).collect();
    let en = emit(OpSpec::Nary {
        kind: OpKind::Or,
        args: &ens,
    })?;
    emit(OpSpec::Tristate { en, data })
}

/// The bits, `width` of them, on which driver `d` is enabled and differs from `chain`.
fn differs(
    d: Driver,
    chain: ValueId,
    width: u32,
    emit: &mut dyn FnMut(OpSpec<'_>) -> Result<ValueId, Diagnostic>,
) -> Result<ValueId, Diagnostic> {
    let (en, differs) = if width == 1 {
        let differs = emit(OpSpec::Icmp {
            pred: Pred::Ne,
            a: d.data,
            b: chain,
        })?;
        (d.en, differs)
    } else {
        let differs = emit(OpSpec::Nary {
            kind: OpKind::Xor,
            args: &[d.data, chain],
        })?;
        let en = emit(OpSpec::Replicate {
            a: d.en,
            count: width,
        })?;
        (en, differs)
    };
    emit(OpSpec::Nary {
        kind: OpKind::And,
        args: &[en, differs],
    })
}

/// The enable of the tri-state value `v` of a module: the enable of its `tristate` op, or the
/// result of an `inst` op that is the enable port of the callee output that `v` is. `exports`
/// holds, per module (by raw id), the position of the enable port of each output of the module.
fn enable_of(
    ir: &WordIr,
    v: ValueId,
    exports: &BTreeMap<u32, Vec<Option<u32>>>,
) -> Option<ValueId> {
    let op = ir.value_op(v);
    match ir.op_kind(op) {
        OpKind::Tristate => ir.op_args(op).first().copied(),
        OpKind::Inst => {
            let start = ir.op_results(op).start;
            let k = v.raw().checked_sub(start)? as usize;
            let en = (*exports.get(&ir.op_attr(op)[0])?.get(k)?)?;
            Some(ValueId::new(start + en))
        }
        _ => None,
    }
}

/// The outputs that export an enable (name and output position) and the tri-state outputs that
/// were skipped because the name of the enable port is taken.
type Exported = (Vec<(String, u32)>, BTreeSet<String>);

/// Adds to module `m` an output `<name>#en` for each tri-state output `name` of `tri` whose
/// value has an enable: it is a `tristate` op, or the output of an instance whose module exports
/// one. `below` holds, per module (by raw id), the position of the enable port of each output of
/// the module. The new ports come after the existing outputs, and a name that a port of the
/// module already has, an `inout` port too, is skipped. Returns the name and the output position
/// of each new port, and the outputs that were skipped for the name.
///
/// # Errors
/// The errors of the ops.
pub fn export_enables(
    ir: &mut WordIr,
    m: WModuleId,
    tri: &BTreeSet<String>,
    below: &BTreeMap<u32, Vec<Option<u32>>>,
) -> Result<Exported, Diagnostic> {
    let ports: Vec<_> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| matches!(ir.op_kind(*o), OpKind::Output | OpKind::Input))
        .collect();
    // WRD0105: port names are unique across inputs, outputs and `inout` ports.
    let names: BTreeSet<String> = ports
        .iter()
        .map(|o| ir.str(StrId::new(ir.op_attr(*o)[0])))
        .chain(ir.inout_ports(m).iter().map(|p| p.name))
        .map(str::to_owned)
        .collect();
    let mut at = u32::try_from(
        ports
            .iter()
            .filter(|o| ir.op_kind(**o) == OpKind::Output)
            .count(),
    )
    .unwrap_or(u32::MAX);
    let mut found: Vec<(String, ValueId)> = Vec::new();
    let mut taken = BTreeSet::new();
    for o in ports.iter().filter(|o| ir.op_kind(**o) == OpKind::Output) {
        let name = ir.str(StrId::new(ir.op_attr(*o)[0])).to_owned();
        if !tri.contains(&name) {
            continue;
        }
        if names.contains(&format!("{name}{EN_SUFFIX}")) {
            taken.insert(name);
            continue;
        }
        let en = ir
            .op_args(*o)
            .first()
            .and_then(|v| enable_of(ir, *v, below));
        if let Some(en) = en {
            found.push((name, en));
        }
    }
    let mut out = Vec::new();
    for (name, en) in found {
        let port = format!("{name}{EN_SUFFIX}");
        ir.add_op(
            m,
            OpSpec::Output {
                name: &port,
                value: en,
            },
            None,
            None,
        )?;
        out.push((name, at));
        at += 1;
    }
    Ok((out, taken))
}

/// One of the drivers of a net in a diagnostic.
#[derive(Clone, Debug)]
pub struct Site<'a> {
    /// The words for it, such as "the continuous assignment".
    pub what: &'a str,
    /// Where it is.
    pub at: Location,
}

impl Site<'_> {
    /// The words with the place: `<what> at <file>:<start>..<end>`.
    #[must_use]
    pub fn words(&self) -> String {
        match &self.at {
            Location::Span { file, start, end } => {
                format!("{} at {file}:{start}..{end}", self.what)
            }
            Location::Object { .. } => self.what.to_owned(),
        }
    }
}

/// The note (`RTL0247`) that the drivers `sites` of the bits `lo..hi` of `net` are merged.
#[must_use]
pub fn merged(net: &str, (lo, hi): (u32, u32), sites: &[Site<'_>]) -> Diagnostic {
    let words: Vec<String> = sites.iter().map(Site::words).collect();
    let message = format!(
        "bits [{}:{lo}] of `{net}` have {} tri-state drivers; the enabled drivers give their data, and a bit is a free value when no driver is enabled or two enabled drivers differ in it: {}",
        hi - 1,
        sites.len(),
        words.join(", ")
    );
    sites
        .iter()
        .fold(Diagnostic::new(RTL0247, message), |d, s| d.at(s.at.clone()))
        .with_payload(serde_json::json!({
            "variable": net,
            "low": lo,
            "high": hi,
            "drivers": sites.len(),
        }))
}

/// The error for two tri-state drivers of the bits `lo..hi` of `net` that do not merge. `code`
/// says why: `RTL0245` for drivers of different bits, `RTL0246` for an instance output without
/// an enable, `RTL0248` for a net that takes one driver.
#[must_use]
pub fn conflict(code: Code, net: &str, (lo, hi): (u32, u32), [a, b]: [Site<'_>; 2]) -> Diagnostic {
    let message = format!(
        "bits [{}:{lo}] of `{net}` have more than one tri-state driver: {} and {}",
        hi - 1,
        a.words(),
        b.words()
    );
    Diagnostic::new(code, message)
        .at(a.at)
        .at(b.at)
        .with_payload(serde_json::json!({ "variable": net, "low": lo, "high": hi }))
}

#[cfg(test)]
mod tests;
