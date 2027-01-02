//! Names of a SAIF file (IEEE Std 1801-2018, I.2.8 and I.2.9).
//!
//! The file spells a name with escapes: `\` and the character after it stand for that
//! character, so `a\b\c` is `abc` and `mod\/net` is one identifier with a `/` in it. Two forms
//! of a full hierarchical name are given:
//!
//! - the file form: the instance paths and the entry name as the file spells them, joined with
//!   the divider of the header;
//! - the normalised form: every segment (a name between unescaped dividers) with its escapes
//!   removed, joined with `/`; a `/` or `\` that is part of a segment is written `\/` or `\\`.
//!   Two names of one file that differ only in their escapes (`a\[3\]` and `a[3]`) have the
//!   same normalised form.
//!
//! The bus bit of a name is a trailing `[digits]` of the last segment (I.2.9). It is reported
//! with the way the file wrote it, escaped (`a\[3\]`) or not (`a[3]`), so a matcher can say
//! which form it matched.

use crate::model::{Content, Instance, Saif};

/// A bus bit at the end of a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusBit {
    /// The name without the bit, escapes removed.
    pub base: String,
    /// The bit index.
    pub index: u32,
    /// True when the file wrote the brackets with a backslash (`a\[3\]`).
    pub escaped: bool,
}

/// Removes the escapes of `raw`: a `\` is dropped and the character after it is kept.
#[must_use]
pub fn decode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The characters of `raw` with the escapes removed, as [`decode`] gives them, without
/// building a string.
pub(crate) fn decode_chars(raw: &str) -> impl Iterator<Item = char> + '_ {
    let mut chars = raw.chars();
    std::iter::from_fn(move || {
        let c = chars.next()?;
        if c == '\\' { chars.next() } else { Some(c) }
    })
}

/// The segments of `raw`: the text between dividers that no backslash escapes. A segment is
/// returned as the file spells it.
pub fn segments(raw: &str, divider: char) -> impl Iterator<Item = &str> {
    let mut rest = Some(raw);
    std::iter::from_fn(move || {
        let s = rest?;
        let mut escaped = false;
        for (i, c) in s.char_indices() {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == divider {
                rest = Some(&s[i + c.len_utf8()..]);
                return Some(&s[..i]);
            }
        }
        rest = None;
        Some(s)
    })
}

/// Appends the normalised form of the path `raw` (`divider` is the divider of the file) to
/// `out`, with `/` before it when `out` is not empty.
pub fn push_normalised(out: &mut String, raw: &str, divider: char) {
    for seg in segments(raw, divider) {
        craft_core::hier_name::push_join(out);
        let mut chars = seg.chars();
        while let Some(c) = chars.next() {
            let c = if c == '\\' {
                match chars.next() {
                    Some(n) => n,
                    None => break,
                }
            } else {
                c
            };
            if craft_core::hier_name::is_sep(c) || c == '\\' {
                out.push('\\');
            }
            out.push(c);
        }
    }
}

/// The normalised form of the path `raw`.
#[must_use]
pub fn normalised(raw: &str, divider: char) -> String {
    let mut s = String::with_capacity(raw.len());
    push_normalised(&mut s, raw, divider);
    s
}

/// The bus bit at the end of the last segment of `raw`, if it has one. `a[3]`, `a[03]` and
/// `a\[3\]` have one; `a[x]`, `a[]`, `a[3]b`, `a\[3]`, `[3]` and an index outside `0..=i32::MAX`
/// do not. The bit is read by [`craft_core::names::split_padded_bus_bit`] on the name without
/// escapes (a SAIF index may be padded with zeros); this adds only that both brackets are
/// escaped or neither is.
#[must_use]
pub fn bus_bit(raw: &str, divider: char) -> Option<BusBit> {
    let last = segments(raw, divider).last()?;
    let plain = decode(last);
    let (base, index) = craft_core::names::split_padded_bus_bit(&plain, ('[', ']'))?;
    let index = u32::try_from(index).ok()?;
    let escaped = last.ends_with("\\]");
    // The suffix as the file wrote it: the brackets and the digits as the owner read them, and
    // a backslash before each bracket when escaped.
    let digits = plain
        .strip_prefix(base)?
        .strip_prefix('[')?
        .strip_suffix(']')?;
    let written = if escaped {
        format!("\\[{digits}\\]")
    } else {
        format!("[{digits}]")
    };
    let raw_base = last.strip_suffix(written.as_str())?;
    // The backslashes before the bracket pair up, so none of them escapes the bracket.
    let run = raw_base.bytes().rev().take_while(|&c| c == b'\\').count();
    (run % 2 == 0).then(|| BusBit {
        base: base.to_owned(),
        index,
        escaped,
    })
}

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// A `NET` entry.
    Net,
    /// A `PORT` entry.
    Port,
}

/// One net or port entry of a backward file, with its names. The strings are valid for the
/// call of the visitor only.
#[derive(Debug)]
pub struct Entry<'a> {
    /// Net or port.
    pub kind: EntryKind,
    /// The instance path as the file spells it, joined with the divider, from the top.
    pub scope: &'a str,
    /// The entry name as the file spells it.
    pub local: &'a str,
    /// The full name in the file form: `scope`, the divider and `local`.
    pub file_name: &'a str,
    /// The full name in the normalised form.
    pub normalised: &'a str,
    /// The depth of the instance (0 for a top instance).
    pub depth: usize,
    /// The instance that holds the entry.
    pub instance: &'a Instance,
    /// The index of the entry in the `nets` or `ports` of the instance.
    pub index: usize,
    /// The divider of the file.
    pub divider: char,
}

impl Entry<'_> {
    /// The bus bit of the entry name.
    #[must_use]
    pub fn bus_bit(&self) -> Option<BusBit> {
        bus_bit(self.local, self.divider)
    }
}

impl Saif {
    /// Calls `f` for every net and port entry of a backward file, in file order (the entries
    /// of an instance first, nets before ports, then its children). A file of another kind
    /// has none. No allocation per entry: the strings of the [`Entry`] borrow two buffers.
    ///
    /// The walk is iterative, so a deep tree cannot overflow the stack.
    #[allow(clippy::too_many_lines, reason = "one loop over an explicit stack")]
    pub fn walk_entries(&self, mut f: impl FnMut(&Entry<'_>)) {
        let Content::Backward(top) = &self.content else {
            return;
        };
        let divider = self.header.divider;
        let mut scope = String::new();
        let mut norm_scope = String::new();
        let mut file = String::new();
        let mut norm = String::new();
        // (instance, next child, scope length, normalised scope length)
        let mut stack: Vec<(&Instance, usize, usize, usize)> = Vec::new();
        let mut top_next = 0usize;
        loop {
            if stack.is_empty() {
                let Some(inst) = top.get(top_next) else {
                    return;
                };
                top_next += 1;
                scope.clear();
                norm_scope.clear();
                enter(inst, divider, &mut scope, &mut norm_scope);
                emit(
                    inst,
                    0,
                    divider,
                    &scope,
                    &norm_scope,
                    &mut file,
                    &mut norm,
                    &mut f,
                );
                stack.push((inst, 0, 0, 0));
                continue;
            }
            let depth = stack.len();
            let top_idx = depth - 1;
            let (inst, next, ..) = stack[top_idx];
            if let Some(child) = inst.children.get(next) {
                stack[top_idx].1 += 1;
                let (sl, nl) = (scope.len(), norm_scope.len());
                enter(child, divider, &mut scope, &mut norm_scope);
                emit(
                    child,
                    depth,
                    divider,
                    &scope,
                    &norm_scope,
                    &mut file,
                    &mut norm,
                    &mut f,
                );
                stack.push((child, 0, sl, nl));
            } else {
                let (_, _, sl, nl) = stack.pop().unwrap_or((inst, 0, 0, 0));
                if !stack.is_empty() {
                    scope.truncate(sl);
                    norm_scope.truncate(nl);
                }
            }
        }
    }
}

fn enter(inst: &Instance, divider: char, scope: &mut String, norm: &mut String) {
    if !scope.is_empty() {
        scope.push(divider);
    }
    scope.push_str(&inst.path);
    push_normalised(norm, &inst.path, divider);
}

#[allow(clippy::too_many_arguments)]
fn emit(
    inst: &Instance,
    depth: usize,
    divider: char,
    scope: &str,
    norm_scope: &str,
    file: &mut String,
    norm: &mut String,
    f: &mut impl FnMut(&Entry<'_>),
) {
    let nets = inst
        .nets
        .iter()
        .enumerate()
        .map(|(i, n)| (EntryKind::Net, i, &*n.name));
    let ports = inst
        .ports
        .iter()
        .enumerate()
        .map(|(i, p)| (EntryKind::Port, i, &*p.name));
    for (kind, index, local) in nets.chain(ports) {
        file.clear();
        file.push_str(scope);
        file.push(divider);
        file.push_str(local);
        norm.clear();
        norm.push_str(norm_scope);
        push_normalised(norm, local, divider);
        f(&Entry {
            kind,
            scope,
            local,
            file_name: file,
            normalised: norm,
            depth,
            instance: inst,
            index,
            divider,
        });
    }
}
