//! The bits of a trace below the scope of the design, for the pairing.
//!
//! Memory: a [`TraceBit`] and its name per bit under the scope (about 120 bytes, [`BIT_BYTES`]),
//! which follows the variable count of the trace, not the design. The toggles of a bit are read
//! only for the unpaired bits of registers that have flops ([`bit_toggles`]), a pass over the
//! variables of those bits alone.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_wave::{ActivityOptions, VarKind, Wave};

use crate::codes::RPL0003;
use crate::mapping::{Class, TraceBit};

/// The bytes of memory one bit under the scope takes in the replay: the record, its name, and
/// the keys of the pairing tables (an estimate, checked by the measure test).
pub const BIT_BYTES: u64 = 160;

/// The bits of a trace below the scope of the design, and what the trace has besides.
#[derive(Debug, Default)]
pub struct Trace {
    /// The bits below the scope of the design, in the order of the trace (the variables of the
    /// scope in file order, each from its least significant bit).
    pub bits: Vec<TraceBit>,
    /// The bits of variables outside the scope.
    pub outside: usize,
    /// The variables under the scope that are no bit vectors (counted by kind, never read).
    pub not_bits: BTreeMap<&'static str, usize>,
    /// The bits under the scope whose name does not start with the scope (an escaped scope
    /// name): they are not paired (`RPL0022`).
    pub unnamed: Class,
    /// The bits of the elements of an unpacked array, whose scope name was dropped (`RPL0023`).
    pub unpacked: Class,
}

/// The name of an element of an unpacked array as a flop names it: a trace holds the array `r`
/// as the scope `r` with one variable `r[0]` per element, so `a.r.r[0][5]` is bit 5 of element 0
/// of `a.r`, written `a.r[0][5]`. `None` when the name is no such name.
fn unpacked_name(name: &str) -> Option<String> {
    let (head, leaf) = name.rsplit_once('.')?;
    let (outer, scope) = head.rsplit_once('.').map_or(("", head), |(o, s)| (o, s));
    let rest = leaf.strip_prefix(scope)?;
    if !rest.starts_with('[') {
        return None;
    }
    Some(if outer.is_empty() {
        format!("{scope}{rest}")
    } else {
        format!("{outer}.{scope}{rest}")
    })
}

/// Reads the bits of the variables under `scope` (`/` between names, empty for the whole file).
/// Names are the file names below the scope, with `.` between the parts and the bit index
/// appended to a vector.
///
/// # Errors
/// `WAV0117` for a scope that is not in the file.
pub fn read_trace(wave: &Wave, scope: &str) -> Result<Trace, Diagnostic> {
    let vars = wave.select_scope(scope)?;
    let prefix = if scope.is_empty() {
        String::new()
    } else {
        format!(
            "{}.",
            craft_core::hier_name::respell(
                craft_core::hier_name::Form::Flat,
                craft_core::hier_name::Form::Sdc('.'),
                scope,
            )
        )
    };
    let mut t = Trace::default();
    let mut counted: Vec<usize> = Vec::new();
    for &v in &vars {
        match wave.vars()[v].kind() {
            VarKind::Bits => counted.push(v),
            VarKind::Real => *t.not_bits.entry("real").or_default() += 1,
            VarKind::Text => *t.not_bits.entry("string").or_default() += 1,
            VarKind::Event => *t.not_bits.entry("event").or_default() += 1,
        }
    }
    let inside: usize = counted
        .iter()
        .map(|&v| wave.vars()[v].width() as usize)
        .sum();
    let all: usize = wave
        .vars()
        .iter()
        .filter(|v| v.kind() == VarKind::Bits)
        .map(|v| v.width() as usize)
        .sum();
    t.outside = all.saturating_sub(inside);
    wave.walk_bits(&counted, |e| {
        let Some(name) = e.file.strip_prefix(prefix.as_str()) else {
            t.unnamed.add(e.file);
            return;
        };
        let name = match unpacked_name(name) {
            Some(n) => {
                t.unpacked.add(e.file);
                n
            }
            None => name.to_owned(),
        };
        let var = &wave.vars()[e.var];
        t.bits.push(TraceBit {
            name,
            width: var.width(),
            zero_based: var.width() < 2
                || (var.bit_index(0) == Some(0) && var.bit_index(1) == Some(1)),
            var: e.var,
            position: e.position,
        });
    });
    Ok(t)
}

/// The toggles of the bits `of` (indices into `bits`) over the window `[begin, end]` (ticks of
/// the file; the whole file by default), in the order of `of`. One activity pass over the
/// variables of these bits alone.
///
/// # Errors
/// The errors of the activity pass, and `RPL0003` when it has no entry for a bit.
pub fn bit_toggles(
    wave: &Wave,
    bits: &[TraceBit],
    of: &[usize],
    begin: Option<u64>,
    end: Option<u64>,
) -> Result<Vec<u64>, Diagnostic> {
    let mut vars: Vec<usize> = of.iter().map(|&i| bits[i].var).collect();
    vars.sort_unstable();
    vars.dedup();
    let act = wave.activity(
        &vars,
        &ActivityOptions {
            begin,
            end,
            ..ActivityOptions::default()
        },
    )?;
    let by_var: BTreeMap<usize, &[craft_wave::BitActivity]> =
        act.vars.iter().map(|s| (s.var, act.of(s))).collect();
    of.iter()
        .map(|&i| {
            let b = &bits[i];
            by_var
                .get(&b.var)
                .and_then(|a| a.get(b.position as usize))
                .map(|a| a.transitions)
                .ok_or_else(|| {
                    Diagnostic::new(
                        RPL0003,
                        format!(
                            "the activity of the trace has no entry for the bit `{}`",
                            b.name
                        ),
                    )
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::unpacked_name;

    #[test]
    fn an_element_of_an_unpacked_array_loses_its_scope_name() {
        assert_eq!(
            unpacked_name("u.id.imd_val_q.imd_val_q[0][5]").as_deref(),
            Some("u.id.imd_val_q[0][5]")
        );
        assert_eq!(unpacked_name("r.r[1]").as_deref(), Some("r[1]"));
        assert_eq!(unpacked_name("u.id.state_q[3]"), None);
        assert_eq!(unpacked_name("u.a.b[0]"), None);
        assert_eq!(unpacked_name("clk"), None);
        // A leaf that only starts with the name of its scope is no element of it.
        assert_eq!(unpacked_name("u.id.imd_val_q.imd_val_q_d"), None);
    }
}
