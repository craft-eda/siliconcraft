//! The AIGER writer.
//!
//! The output is a function of the value: the same [`Aig`] gives the same bytes. The header
//! has 5 numbers when there is no bad state, constraint, justice or fairness item, and 9
//! numbers otherwise. A latch line has the reset field only when the reset is not zero.

use sc_api::diag::Diagnostic;

use super::model::{Aig, Format, Reset, SymKind, Symbol};
use crate::codes::{BIT0301, BIT0304, BIT0305};

/// The symbols in `(kind, pos)` order, after checking that each can be written.
fn checked_symbols(aig: &Aig) -> Result<Vec<&Symbol>, Diagnostic> {
    let count = |kind: SymKind| match kind {
        SymKind::Input => aig.inputs.len(),
        SymKind::Latch => aig.latches.len(),
        SymKind::Output => aig.outputs.len(),
        SymKind::Bad => aig.bad.len(),
        SymKind::Constraint => aig.constraints.len(),
        SymKind::Justice => aig.justice.len(),
        SymKind::Fairness => aig.fairness.len(),
    };
    let mut v: Vec<&Symbol> = aig.symbols.iter().collect();
    v.sort_by_key(|s| (s.kind, s.pos));
    for (k, s) in v.iter().enumerate() {
        let id = format!("{}{}", char::from(s.kind.letter()), s.pos);
        let why = if s.name.is_empty() || s.name.contains(['\n', '\r']) {
            "its name is empty or has a line feed or a carriage return"
        } else if s.pos as usize >= count(s.kind) {
            "its position is not below the count of its kind"
        } else if k > 0 && (v[k - 1].kind, v[k - 1].pos) == (s.kind, s.pos) {
            "another symbol has the same kind and position"
        } else {
            continue;
        };
        return Err(Diagnostic::error(
            BIT0304,
            format!("symbol {id} cannot be written: {why}"),
        ));
    }
    Ok(v)
}

/// Appends `x` in decimal.
fn push_num(out: &mut Vec<u8>, x: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    let mut x = x;
    loop {
        i -= 1;
        buf[i] = b'0' + u8::try_from(x % 10).unwrap_or(0);
        x /= 10;
        if x == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

/// Appends the numbers separated by one space and ends the line.
fn push_line(out: &mut Vec<u8>, xs: &[u32]) {
    for (k, &x) in xs.iter().enumerate() {
        if k > 0 {
            out.push(b' ');
        }
        push_num(out, x);
    }
    out.push(b'\n');
}

/// Appends the varint of `x`: 7 bits per byte, low bits first, the high bit set when more
/// bytes follow.
pub(crate) fn encode_varint(out: &mut Vec<u8>, x: u32) {
    let mut x = x;
    while x > 0x7f {
        out.push(u8::try_from(x & 0x7f).unwrap_or(0) | 0x80);
        x >>= 7;
    }
    out.push(u8::try_from(x).unwrap_or(0));
}

/// Writes an AIGER file.
///
/// The binary form needs [`Aig::is_binary_order`]; call [`Aig::reencode`] first otherwise.
/// Symbols are written in the order of `aig.symbols`, which is `(kind, pos)` for a value that
/// comes from the reader.
///
/// # Errors
/// `BIT0301` for the binary form of an AIG that is not in binary order, `BIT0304` for a
/// symbol name that is empty or has a line feed.
pub fn write(aig: &Aig, format: Format) -> Result<Vec<u8>, Diagnostic> {
    let binary = format == Format::Binary;
    if binary && !aig.is_binary_order() {
        return Err(Diagnostic::error(
            BIT0301,
            "the AIG is not in binary order: inputs, then latches, then ANDs with `lhs > rhs0 >= rhs1`; reencode it first",
        ));
    }
    let symbols = checked_symbols(aig)?;
    if aig
        .comment
        .as_ref()
        .is_some_and(|c| c.last().is_some_and(|&b| b != b'\n'))
    {
        return Err(Diagnostic::error(
            BIT0305,
            "the comment does not end with a line feed, and the reader requires one",
        ));
    }
    let n = |len: usize| u32::try_from(len).unwrap_or(u32::MAX);
    let mut out = Vec::new();
    out.extend_from_slice(if binary { b"aig" } else { b"aag" });
    let mut head = vec![
        aig.max_var,
        n(aig.inputs.len()),
        n(aig.latches.len()),
        n(aig.outputs.len()),
        n(aig.ands.len()),
    ];
    if !(aig.bad.is_empty()
        && aig.constraints.is_empty()
        && aig.justice.is_empty()
        && aig.fairness.is_empty())
    {
        head.extend([
            n(aig.bad.len()),
            n(aig.constraints.len()),
            n(aig.justice.len()),
            n(aig.fairness.len()),
        ]);
    }
    for x in head {
        out.push(b' ');
        push_num(&mut out, x);
    }
    out.push(b'\n');

    if !binary {
        for &lit in &aig.inputs {
            push_line(&mut out, &[lit]);
        }
    }
    for l in &aig.latches {
        let reset = match l.reset {
            Reset::Zero => None,
            Reset::One => Some(1),
            Reset::Uninit => Some(l.lit),
        };
        let mut fields = Vec::with_capacity(3);
        if !binary {
            fields.push(l.lit);
        }
        fields.push(l.next);
        fields.extend(reset);
        push_line(&mut out, &fields);
    }
    for list in [&aig.outputs, &aig.bad, &aig.constraints] {
        for &lit in list {
            push_line(&mut out, &[lit]);
        }
    }
    for j in &aig.justice {
        push_line(&mut out, &[n(j.len())]);
    }
    for &lit in aig.justice.iter().flatten().chain(&aig.fairness) {
        push_line(&mut out, &[lit]);
    }
    for g in &aig.ands {
        if binary {
            encode_varint(&mut out, g.lhs - g.rhs0);
            encode_varint(&mut out, g.rhs0 - g.rhs1);
        } else {
            push_line(&mut out, &[g.lhs, g.rhs0, g.rhs1]);
        }
    }
    for s in symbols {
        out.push(s.kind.letter());
        push_num(&mut out, s.pos);
        out.push(b' ');
        out.extend_from_slice(s.name.as_bytes());
        out.push(b'\n');
    }
    if let Some(c) = &aig.comment {
        out.extend_from_slice(b"c\n");
        out.extend_from_slice(c);
    }
    Ok(out)
}
