//! The bits of a trace below the scope of the design, for the pairing.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_wave::{ActivityOptions, VarKind, Wave};

use crate::codes::RPL0003;
use crate::mapping::TraceBit;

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
    /// The first bits under the scope whose name does not start with the scope (an escaped
    /// scope name): they are not paired.
    pub unnamed: Vec<String>,
    /// The number of such bits.
    pub unnamed_count: usize,
}

/// Reads the bits of the variables under `scope` (`/` between names, empty for the whole file)
/// and their toggles over the window `[begin, end]` (ticks of the file; the whole file by
/// default). Names are the file names below the scope, with `.` between the parts and the bit
/// index appended to a vector.
///
/// # Errors
/// `WAV0117` for a scope that is not in the file, the errors of the activity pass, and `RPL0003`
/// when the activity has no entry for a bit.
pub fn read_trace(
    wave: &Wave,
    scope: &str,
    begin: Option<u64>,
    end: Option<u64>,
) -> Result<Trace, Diagnostic> {
    let vars = wave.select_scope(scope)?;
    let prefix = if scope.is_empty() {
        String::new()
    } else {
        format!("{}.", scope.replace('/', "."))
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
    let act = wave.activity(
        &counted,
        &ActivityOptions {
            begin,
            end,
            ..ActivityOptions::default()
        },
    )?;
    let by_var: BTreeMap<usize, &[sc_wave::BitActivity]> =
        act.vars.iter().map(|s| (s.var, act.of(s))).collect();
    let mut missing: Option<String> = None;
    wave.walk_bits(&counted, |e| {
        let Some(a) = by_var
            .get(&e.var)
            .and_then(|b| b.get(e.position as usize))
        else {
            missing.get_or_insert_with(|| e.file.to_owned());
            return;
        };
        let Some(name) = e.file.strip_prefix(prefix.as_str()) else {
            t.unnamed_count += 1;
            if t.unnamed.len() < crate::mapping::FIRST {
                t.unnamed.push(e.file.to_owned());
            }
            return;
        };
        let var = &wave.vars()[e.var];
        t.bits.push(TraceBit {
            name: name.to_owned(),
            toggles: a.transitions,
            width: var.width(),
            zero_based: var.width() < 2
                || (var.bit_index(0) == Some(0) && var.bit_index(1) == Some(1)),
            var: e.var,
            position: e.position,
        });
    });
    if let Some(name) = missing {
        return Err(Diagnostic::new(
            RPL0003,
            format!("the activity of the trace has no entry for the bit `{name}`"),
        ));
    }
    Ok(t)
}
