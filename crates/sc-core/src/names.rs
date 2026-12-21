//! Name and hierarchical path interning.

use crate::id::{NameId, PathId};
use std::collections::HashMap;
use std::sync::Arc;

/// Resolves a [`NameId`] to its text.
pub trait NameLookup {
    /// The text of `id`.
    fn name(&self, id: NameId) -> &str;
}

/// The names a constraint file finds a port bit by: the bit name (`name` for a scalar,
/// `name[bit]` for a vector bit) and, for a vector bit whose base name has no brackets, the
/// base vector name.
#[must_use]
pub fn port_bit_names(name: &str, bit: Option<i32>) -> (String, Option<String>) {
    match bit {
        Some(b) => (
            format!("{name}[{b}]"),
            (!name.contains(['[', ']'])).then(|| name.to_owned()),
        ),
        None => (name.to_owned(), None),
    }
}

/// The bus bit `<base><open><bit><close>` at the end of `text`, as the base and the bit. The bit
/// is a decimal number in its one written form (an optional `-`, no leading zero, no `-0`), and
/// the base is not empty: `a[3]` is bit 3 of `a`, `a[1][3]` is bit 3 of `a[1]`; `a[x]`, `a[]`,
/// `[3]`, `a[3]b`, `a[03]` and `a[-0]` have no bus bit, so such a text keeps its one reading
/// as a scalar. `text` is a name without escapes.
#[must_use]
pub fn split_bus_bit(text: &str, (open, close): (char, char)) -> Option<(&str, i32)> {
    let head = text.strip_suffix(close)?;
    let at = head.rfind(open)?;
    let (base, digits) = (&head[..at], &head[at + open.len_utf8()..]);
    let magnitude = digits.strip_prefix('-').unwrap_or(digits);
    let canonical = if magnitude == "0" {
        digits == "0"
    } else {
        !magnitude.starts_with('0')
    };
    if base.is_empty()
        || magnitude.is_empty()
        || !magnitude.bytes().all(|b| b.is_ascii_digit())
        || !canonical
    {
        return None;
    }
    Some((base, digits.parse().ok()?))
}

/// The two readings of a name that one tool writes as a bus bit and another as a scalar whose
/// name holds the bus delimiters (an escaped Verilog identifier such as `\a[3] `).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusBitReadings<'a> {
    /// The bus bit: the name of the bus and the bit.
    pub bit: Option<(&'a str, i32)>,
    /// The scalar: the whole text.
    pub whole: std::borrow::Cow<'a, str>,
}

/// The readings of the name `name` with the bus bit `bit`, as the reader of a file split them,
/// with the bus delimiters `bus` of the file. A name with a bit is that bit, or the scalar whose
/// name is the name, the bit and the delimiters (`a`, 3 is also the scalar `a[3]`); a name
/// without a bit is the scalar of that name, or the bus bit at its end ([`split_bus_bit`]:
/// `a[3]` is also bit 3 of `a`). A lookup tries [`BusBitReadings::bit`] first, so a bus bit wins
/// over a scalar of the same text.
#[must_use]
pub fn bus_bit_readings(name: &str, bit: Option<i32>, bus: (char, char)) -> BusBitReadings<'_> {
    match bit {
        Some(b) => BusBitReadings {
            bit: Some((name, b)),
            whole: std::borrow::Cow::Owned(format!("{name}{}{b}{}", bus.0, bus.1)),
        },
        None => BusBitReadings {
            bit: split_bus_bit(name, bus),
            whole: std::borrow::Cow::Borrowed(name),
        },
    }
}

/// Interns names. Text is stored verbatim, including escapes and bus bits.
#[derive(Default, Debug)]
pub struct NameInterner {
    names: Vec<Arc<str>>,
    ids: HashMap<Arc<str>, NameId>,
}

impl NameInterner {
    /// An empty interner.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the ID of `s`, adding it when new.
    ///
    /// # Panics
    /// Panics when more than `u32::MAX` names are interned.
    pub fn intern(&mut self, s: &str) -> NameId {
        if let Some(&id) = self.ids.get(s) {
            return id;
        }
        let Ok(raw) = u32::try_from(self.names.len()) else {
            panic!("too many names");
        };
        let id = NameId::new(raw);
        let text: Arc<str> = Arc::from(s);
        self.names.push(Arc::clone(&text));
        self.ids.insert(text, id);
        id
    }

    /// The text of `id`.
    ///
    /// # Panics
    /// Panics when `id` was not produced by this interner.
    #[must_use]
    pub fn get(&self, id: NameId) -> &str {
        &self.names[id.index()]
    }

    /// The number of interned names.
    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// True when no name is interned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

impl NameLookup for NameInterner {
    fn name(&self, id: NameId) -> &str {
        self.get(id)
    }
}

/// Interns hierarchical paths as (parent, leaf) pairs.
#[derive(Default, Debug)]
pub struct PathInterner {
    nodes: Vec<(Option<PathId>, NameId)>,
    ids: HashMap<(Option<PathId>, NameId), PathId>,
}

impl PathInterner {
    /// An empty interner.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the ID of the path `parent` + `leaf`, adding it when new.
    ///
    /// # Panics
    /// Panics when more than `u32::MAX` paths are interned.
    pub fn intern(&mut self, parent: Option<PathId>, leaf: NameId) -> PathId {
        if let Some(&id) = self.ids.get(&(parent, leaf)) {
            return id;
        }
        let Ok(raw) = u32::try_from(self.nodes.len()) else {
            panic!("too many paths");
        };
        let id = PathId::new(raw);
        self.nodes.push((parent, leaf));
        self.ids.insert((parent, leaf), id);
        id
    }

    /// Joins the names along the path with `sep`, root first.
    ///
    /// # Panics
    /// Panics when `id` was not produced by this interner.
    #[must_use]
    pub fn render(&self, id: PathId, names: &impl NameLookup, sep: char) -> String {
        let mut leaves = Vec::new();
        let mut cur = Some(id);
        while let Some(p) = cur {
            let (parent, leaf) = self.nodes[p.index()];
            leaves.push(names.name(leaf));
            cur = parent;
        }
        let mut out = String::new();
        for (i, leaf) in leaves.iter().rev().enumerate() {
            if i > 0 {
                out.push(sep);
            }
            out.push_str(leaf);
        }
        out
    }
}

/// Whether `name` matches the pattern `pat`: `*` matches any run of characters, `?` one
/// character, every other character itself. At most the product of the lengths in steps, and
/// no allocation.
///
/// The scan keeps the last `*` only: on a mismatch the `*` takes one more character of the
/// name. Taking more at an earlier `*` never helps once a later `*` matched, because the later
/// `*` can take the same characters.
#[must_use]
pub fn glob(pat: &str, name: &str) -> bool {
    let (mut p, mut n) = (pat, name);
    // The pattern after the last `*` and the name from where that `*` stops.
    let mut star: Option<(&str, &str)> = None;
    loop {
        let mut pc = p.chars();
        match pc.next() {
            Some('*') => {
                p = pc.as_str();
                star = Some((p, n));
                continue;
            }
            Some(c) => {
                let mut nc = n.chars();
                if nc.next().is_some_and(|x| c == '?' || c == x) {
                    p = pc.as_str();
                    n = nc.as_str();
                    continue;
                }
            }
            None if n.is_empty() => return true,
            None => {}
        }
        // A mismatch: the last `*` takes one more character, or there is no match.
        let Some((sp, sn)) = star else { return false };
        let mut nc = sn.chars();
        if nc.next().is_none() {
            return false;
        }
        star = Some((sp, nc.as_str()));
        p = sp;
        n = nc.as_str();
    }
}

/// True for a plain file name: not empty, not `.` or `..`, and only `A-Z a-z 0-9 . _ -`. Such
/// a name stays in its directory and needs no quoting.
#[must_use]
pub fn plain_file_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    #[test]
    fn plain_file_names() {
        for ok in ["a", "node_x.bin", "A-1.json", "..x"] {
            assert!(plain_file_name(ok), "{ok}");
        }
        for bad in ["", ".", "..", "a/b", "a b", "\u{e9}", "x\\y"] {
            assert!(!plain_file_name(bad), "{bad}");
        }
    }

    use super::*;

    #[test]
    fn intern_is_idempotent() {
        let mut n = NameInterner::new();
        let a = n.intern("\\a[0] ");
        let b = n.intern("\\a[0] ");
        assert_eq!(a, b);
        assert_eq!(n.get(a), "\\a[0] ");
        assert_eq!(n.len(), 1);
        assert!(!n.is_empty());
    }

    #[test]
    fn a_bus_bit_is_split_from_the_end_of_a_name() {
        let b = ('[', ']');
        assert_eq!(split_bus_bit("a[3]", b), Some(("a", 3)));
        assert_eq!(split_bus_bit("a[1][3]", b), Some(("a[1]", 3)));
        assert_eq!(split_bus_bit("g[1].q[-2]", b), Some(("g[1].q", -2)));
        assert_eq!(split_bus_bit("a<7>", ('<', '>')), Some(("a", 7)));
        assert_eq!(split_bus_bit("a[0]", b), Some(("a", 0)));
        assert_eq!(split_bus_bit("a[10]", b), Some(("a", 10)));
        for none in [
            "a", "a[x]", "a[]", "[3]", "a[3]b", "a[-]", "a[3]]", "a<3>", "a[03]", "a[-0]", "a[00]",
        ] {
            assert_eq!(split_bus_bit(none, b), None, "{none}");
        }
        // A bit that does not fit 32 bits is no bit.
        assert_eq!(split_bus_bit("a[99999999999]", b), None);
    }

    #[test]
    fn a_name_reads_as_a_bus_bit_and_as_a_scalar() {
        let b = ('[', ']');
        let r = bus_bit_readings("x[1][req]", Some(10), b);
        assert_eq!(r.bit, Some(("x[1][req]", 10)));
        assert_eq!(r.whole, "x[1][req][10]");
        let r = bus_bit_readings("x[1][req][10]", None, b);
        assert_eq!(r.bit, Some(("x[1][req]", 10)));
        assert_eq!(r.whole, "x[1][req][10]");
        let r = bus_bit_readings("n1", None, b);
        assert_eq!((r.bit, r.whole.as_ref()), (None, "n1"));
        // The delimiters of the file make the scalar text.
        assert_eq!(bus_bit_readings("w", Some(2), ('<', '>')).whole, "w<2>");
    }

    #[test]
    fn path_render() {
        let mut n = NameInterner::new();
        let mut p = PathInterner::new();
        let top = p.intern(None, n.intern("top"));
        let u1 = p.intern(Some(top), n.intern("u1"));
        let esc = p.intern(Some(u1), n.intern("\\esc "));
        assert_eq!(p.render(esc, &n, '/'), "top/u1/\\esc ");
    }

    #[test]
    fn path_render_root_only() {
        let mut n = NameInterner::new();
        let mut p = PathInterner::new();
        let top = p.intern(None, n.intern("top"));
        assert_eq!(p.render(top, &n, '/'), "top");
    }

    #[test]
    fn path_intern_is_idempotent() {
        let mut n = NameInterner::new();
        let mut p = PathInterner::new();
        let top = n.intern("top");
        assert_eq!(p.intern(None, top), p.intern(None, top));
    }
}
