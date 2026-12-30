//! Declared names of signals and registers, following the name grammar of the Word text form
//! ("Names of registers" in `formats/word-text.md`).
//!
//! ```text
//! regname  = item , { "," , item } ;
//! item     = { piece , "." } , piece ;
//! piece    = ident , { selector } ;
//! selector = "[" , int , "]" | "[" , int , ":" , int , "]" ;
//! ident    = identpart , { identpart } ;
//! identpart = plain | "\" , anychar ;
//! plain    = any character except "\" "," "." "[" "]" ;
//! ```
//!
//! A [`DeclName`] is one item; a [`RegName`] is the comma list. The identifier is kept as
//! written, backslashes included, because the label of a bit is the text of the item as written.
//! The page lets a reader refuse a range selector on a piece that is not the last one of an
//! item (those carry single indexes only); this reader does.

use std::fmt::{self, Write as _};

/// A selector of a piece: one index or a range from the most significant to the least
/// significant index of the declared dimension.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Selector {
    /// `[i]`.
    Index(i64),
    /// `[msb:lsb]`; `msb` may be below `lsb` for an ascending declaration.
    Range {
        /// The first index, for the most significant bit.
        msb: i64,
        /// The second index, for the least significant bit.
        lsb: i64,
    },
}

impl Selector {
    /// The number of indexes the selector names, `|msb - lsb| + 1` for a range; `None` when
    /// that does not fit 64 bits (the range from `i64::MIN` to `i64::MAX` holds 2^64 indexes).
    #[must_use]
    pub fn len(&self) -> Option<u64> {
        match *self {
            Selector::Index(_) => Some(1),
            Selector::Range { msb, lsb } => {
                u64::try_from(i128::from(msb).abs_diff(i128::from(lsb)) + 1).ok()
            }
        }
    }

    /// Never empty: a selector names at least one index.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The `k`-th index from the most significant one (`k < len()`).
    fn nth(&self, k: u64) -> i64 {
        match *self {
            Selector::Index(i) => i,
            Selector::Range { msb, lsb } => {
                let step = i128::from(k);
                let v = if msb >= lsb {
                    i128::from(msb) - step
                } else {
                    i128::from(msb) + step
                };
                // k < len, so v stays between msb and lsb and fits i64.
                i64::try_from(v).unwrap_or(i64::MAX)
            }
        }
    }
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Selector::Index(i) => write!(f, "[{i}]"),
            Selector::Range { msb, lsb } => write!(f, "[{msb}:{lsb}]"),
        }
    }
}

/// One level of a hierarchical name: an identifier as written and its selectors.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NamePiece {
    /// The identifier text as written, backslash quotes included.
    pub prefix: String,
    /// The selectors, in order.
    pub selectors: Vec<Selector>,
    /// The text of the piece when it is not the canonical rendering of `prefix` and
    /// `selectors` (a number written with leading zeros, `g[007]`). The label of a bit keeps the
    /// leading pieces as written.
    pub written: Option<String>,
}

impl fmt::Display for NamePiece {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(text) = &self.written {
            return f.write_str(text);
        }
        f.write_str(&self.prefix)?;
        self.selectors.iter().try_for_each(|s| write!(f, "{s}"))
    }
}

/// Why a name was refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NameError {
    /// The byte offset in the text where the problem was found.
    pub pos: usize,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "bad declared name at byte {}: {}",
            self.pos, self.message
        )
    }
}

impl std::error::Error for NameError {}

/// The declared name of the bits of one variable or part of it: one item of a register name.
///
/// The selectors of the last piece are the dimension selectors that give the bits.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DeclName {
    /// The pieces joined by `.`; never empty.
    pub pieces: Vec<NamePiece>,
    /// How [`RegName::flat_bit`] names the bits of the item.
    pub flat: Flat,
}

/// The vector-bit names of the bits of one item, for [`RegName::flat_bit`].
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Flat {
    /// Read from the shape of the item (packed ranges, struct members, one element of an
    /// array): the item is the whole declaration, or a whole element of an unpacked array.
    #[default]
    Shape,
    /// A run of consecutive bits of a larger variable (see [`RegName::part`]): bit `k` of the
    /// item counted from its most significant bit is `prefix[first + step * k]`, the name that
    /// bit has in the declaration of the whole variable.
    Run {
        /// The name of the vector, without an index.
        prefix: String,
        /// The index of the most significant bit of the item.
        first: i64,
        /// One step per bit towards the least significant one: 1 or -1.
        step: i64,
    },
    /// A run of a larger variable whose bits have no one vector name.
    Unnamed,
}

/// The comma list of items that names the bits of a register, latch or clock gate. The first
/// item holds the most significant bits.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RegName(pub Vec<DeclName>);

struct Parser<'a> {
    text: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn err<T>(&self, message: impl Into<String>) -> Result<T, NameError> {
        Err(NameError {
            pos: self.pos,
            message: message.into(),
        })
    }

    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn ident(&mut self) -> Result<String, NameError> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            match c {
                '\\' => {
                    self.bump();
                    // A backslash quotes the next character; a trailing one quotes nothing and
                    // belongs to the identifier.
                    self.bump();
                }
                ',' | '.' | '[' | ']' => break,
                _ => {
                    self.bump();
                }
            }
        }
        if self.pos == start {
            return self.err("empty identifier");
        }
        Ok(self.text[start..self.pos].to_owned())
    }

    fn int(&mut self) -> Result<i64, NameError> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.bump();
        }
        let digits = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        if self.pos == digits {
            self.pos = start;
            return self.err("expected a decimal number");
        }
        if let Ok(v) = self.text[start..self.pos].parse::<i64>() {
            Ok(v)
        } else {
            self.pos = start;
            self.err("number does not fit a signed 64-bit integer")
        }
    }

    fn selector(&mut self) -> Result<Selector, NameError> {
        self.bump(); // '['
        let first = self.int()?;
        let sel = match self.peek() {
            Some(']') => Selector::Index(first),
            Some(':') => {
                self.bump();
                let second = self.int()?;
                if self.peek() != Some(']') {
                    return self.err("expected `]`");
                }
                Selector::Range {
                    msb: first,
                    lsb: second,
                }
            }
            _ => return self.err("expected `]` or `:`"),
        };
        self.bump(); // ']'
        Ok(sel)
    }

    fn piece(&mut self) -> Result<NamePiece, NameError> {
        let start = self.pos;
        let prefix = self.ident()?;
        let mut selectors = Vec::new();
        while self.peek() == Some('[') {
            selectors.push(self.selector()?);
        }
        let mut piece = NamePiece {
            prefix,
            selectors,
            written: None,
        };
        let text = &self.text[start..self.pos];
        if piece.to_string() != text {
            piece.written = Some(text.to_owned());
        }
        Ok(piece)
    }

    fn item(&mut self) -> Result<DeclName, NameError> {
        let mut pieces = vec![self.piece()?];
        while self.peek() == Some('.') {
            self.bump();
            pieces.push(self.piece()?);
        }
        let last = pieces.len() - 1;
        for p in &pieces[..last] {
            if p.selectors
                .iter()
                .any(|s| matches!(s, Selector::Range { .. }))
            {
                return self.err(format!(
                    "piece `{p}` is not the last piece of its item and has a range selector"
                ));
            }
        }
        Ok(DeclName::from_pieces(pieces))
    }
}

fn width_of(selectors: &[Selector]) -> Option<u64> {
    selectors
        .iter()
        .try_fold(1u64, |acc, s| acc.checked_mul(s.len()?))
}

impl DeclName {
    /// Reads one item.
    ///
    /// # Errors
    ///
    /// Returns a [`NameError`] for an empty name, an empty identifier, a malformed or
    /// overflowing selector, a range selector on a piece that is not the last one, a comma that
    /// is not quoted, or text after the last selector.
    pub fn parse(text: &str) -> Result<DeclName, NameError> {
        let mut p = Parser { text, pos: 0 };
        if text.is_empty() {
            return p.err("empty name");
        }
        let item = p.item()?;
        match p.peek() {
            None => Ok(item),
            Some(',') => p.err("a comma list is a register name, not one item"),
            Some(c) => p.err(format!("unexpected `{c}`")),
        }
    }

    /// The number of bits the item holds, the product of the lengths of the selectors of the
    /// last piece. `None` when the product does not fit 64 bits.
    #[must_use]
    pub fn width(&self) -> Option<u64> {
        self.pieces.last().and_then(|p| width_of(&p.selectors))
    }

    /// The key that pairs a port of the golden model with one of the implementation: the pieces
    /// as written, with the trailing range selectors of the last piece dropped (an index selector, `a[0]`, stays). The implementation names a
    /// packed port by its plain name (`d`), the golden model by its declared range (`d[3:0]`);
    /// both have the key `d`, and the widths are compared apart. The key has no quotes: a member of
    /// an interface port or of an unpacked struct port is two pieces in the golden model (`s.d`)
    /// and one identifier with a quoted dot in a netlist. A module with two ports of one key is
    /// refused (`EQV0309`).
    #[must_use]
    pub fn key(&self) -> String {
        let quoted = self.quoted_key();
        let mut out = String::with_capacity(quoted.len());
        let mut chars = quoted.chars();
        while let Some(c) = chars.next() {
            out.push(if c == '\\' {
                chars.next().unwrap_or(c)
            } else {
                c
            });
        }
        out
    }

    /// [`DeclName::key`] with the quotes of the pieces.
    fn quoted_key(&self) -> String {
        let mut out = String::new();
        for (k, p) in self.pieces.iter().enumerate() {
            if k > 0 {
                out.push('.');
            }
            if k + 1 == self.pieces.len() {
                let mut keep = p.selectors.len();
                while keep > 0 && matches!(p.selectors[keep - 1], Selector::Range { .. }) {
                    keep -= 1;
                }
                out.push_str(&p.prefix);
                p.selectors[..keep]
                    .iter()
                    .for_each(|s| out.push_str(&s.to_string()));
            } else {
                out.push_str(&p.to_string());
            }
        }
        out
    }

    /// The absolute declared name of value bit `i` (bit 0 is the least significant), or `None`
    /// when `i` is not below [`DeclName::width`]. The last selector changes fastest and each
    /// range runs from its first to its second index; bit 0 is the last position of the item.
    #[must_use]
    pub fn try_bit(&self, i: u64) -> Option<String> {
        let width = self.width()?;
        if i >= width {
            return None;
        }
        let last = self.pieces.last()?;
        let indexes = last.indexes(width, width - 1 - i)?;
        let mut out = String::new();
        for p in &self.pieces[..self.pieces.len() - 1] {
            out.push_str(&p.to_string());
            out.push('.');
        }
        out.push_str(&last.prefix);
        for k in indexes {
            let _ = write!(out, "[{k}]");
        }
        Some(out)
    }

    /// The absolute declared name of value bit `i`; see [`DeclName::try_bit`].
    ///
    /// # Panics
    ///
    /// Panics when `i` is not below [`DeclName::width`]; a caller checks the width first.
    #[must_use]
    pub fn bit(&self, i: u64) -> String {
        self.try_bit(i)
            .unwrap_or_else(|| panic!("bit {i} is outside the {:?} bits of `{self}`", self.width()))
    }
}

impl NamePiece {
    /// The index of each selector for the bit at position `pos` from the most significant of the
    /// `width` bits that the selectors hold.
    fn indexes(&self, width: u64, pos: u64) -> Option<Vec<i64>> {
        let (mut rest, mut stride) = (pos, width);
        let mut out = Vec::with_capacity(self.selectors.len());
        for s in &self.selectors {
            stride /= s.len()?;
            out.push(s.nth(rest / stride));
            rest %= stride;
        }
        Some(out)
    }
}

impl DeclName {
    /// The item that names the one bit at position `pos` from the most significant bit.
    fn bit_item(&self, pos: u64) -> Option<DeclName> {
        let mut pieces = self.pieces.clone();
        let width = self.width()?;
        let last = pieces.last_mut()?;
        last.selectors = last
            .indexes(width, pos)?
            .into_iter()
            .map(Selector::Index)
            .collect();
        last.written = None;
        Some(DeclName::from_pieces(pieces))
    }

    /// An item of the given pieces, named by its shape ([`Flat::Shape`]).
    #[must_use]
    pub fn from_pieces(pieces: Vec<NamePiece>) -> DeclName {
        DeclName {
            pieces,
            flat: Flat::Shape,
        }
    }

    /// The last piece, its leading index selectors and the number of range selectors that end
    /// it; `None` when it has no range selector at the end, a selector before them is not an
    /// index, or `i` is not below the width.
    fn index_then_ranges(&self, i: u64) -> Option<(&NamePiece, &[Selector], usize)> {
        if i >= self.width()? {
            return None;
        }
        let last = self.pieces.last()?;
        let ranges = last
            .selectors
            .iter()
            .rev()
            .take_while(|s| matches!(s, Selector::Range { .. }))
            .count();
        let (outer, _) = last.selectors.split_at(last.selectors.len() - ranges);
        if ranges == 0 || !outer.iter().all(|s| matches!(s, Selector::Index(_))) {
            return None;
        }
        Some((last, outer, ranges))
    }

    /// The name of the item without its last piece, as a path prefix (`u.`).
    fn path_prefix(&self) -> String {
        let mut out = String::new();
        for p in &self.pieces[..self.pieces.len() - 1] {
            let _ = write!(out, "{p}.");
        }
        out
    }

    /// The name of value bit `i` in the packed vector of an item whose last piece ends in two or
    /// more range selectors (`mem_q[7:0][440:0]`): the leading index selectors stay and the
    /// ranges give way to the one flat index `i` (`mem_q[822]`), which is how synthesis names
    /// the flops of the vector. The rightmost range is the least significant, so the flat index
    /// is the value bit itself. `None` for any other item, or when `i` is not below the width.
    fn packed_flat_bit(&self, i: u64) -> Option<String> {
        let (last, outer, ranges) = self.index_then_ranges(i)?;
        if ranges < 2 {
            return None;
        }
        let mut out = self.path_prefix();
        out.push_str(&last.prefix);
        for s in outer {
            let _ = write!(out, "{s}");
        }
        let _ = write!(out, "[{i}]");
        Some(out)
    }

    /// The vector name of the bit at position `pos` from the most significant bit of an item
    /// that is a run of a larger variable; `None` for any other item.
    fn run_flat(&self, pos: u64) -> Option<String> {
        let Flat::Run {
            prefix,
            first,
            step,
        } = &self.flat
        else {
            return None;
        };
        let k = i64::try_from(pos).ok()?;
        Some(format!(
            "{prefix}[{}]",
            first.checked_add(step.checked_mul(k)?)?
        ))
    }

    /// The alias of value bit `i` for an item whose last piece ends in one or more index
    /// selectors and then one range selector (`out_q[1][63:0]`): the indexes give way and the
    /// range index stays (`out_q[63]`), the name of the flop when synthesis leaves one element
    /// of an unpacked array. It is an alias that only pairs when no other gold bit claims it.
    /// `None` for any other item, also for one range with no index, and when `i` is not below the
    /// width.
    fn element_alias(&self, i: u64) -> Option<String> {
        let (last, outer, ranges) = self.index_then_ranges(i)?;
        if ranges != 1 || outer.is_empty() {
            return None;
        }
        let range = last.selectors.last()?;
        let mut out = self.path_prefix();
        out.push_str(&last.prefix);
        let _ = write!(out, "[{}]", range.nth(range.len()? - 1 - i));
        Some(out)
    }
}

impl DeclName {
    /// The item that holds the bits of `self` and `next` as one range, when `next` is the bit
    /// after the last bit of `self` in the declared order: both end in an index selector and
    /// agree in everything else, and the last index of `next` is one below that of `self` (a
    /// descending step) or one above it (ascending). `self` may already be a range, which then
    /// is extended by the same step.
    fn extended_by(&self, next: &DeclName) -> Option<DeclName> {
        let (mine, other) = (self.pieces.last()?, next.pieces.last()?);
        if self.pieces.len() != next.pieces.len()
            || self.pieces[..self.pieces.len() - 1] != next.pieces[..next.pieces.len() - 1]
            || mine.prefix != other.prefix
            || mine.written.is_some()
            || other.written.is_some()
            || mine.selectors.len() != other.selectors.len()
        {
            return None;
        }
        let depth = mine.selectors.len();
        if depth == 0 || mine.selectors[..depth - 1] != other.selectors[..depth - 1] {
            return None;
        }
        let Selector::Index(next_idx) = other.selectors[depth - 1] else {
            return None;
        };
        let (first, last) = match mine.selectors[depth - 1] {
            Selector::Index(at) => (at, at),
            Selector::Range { msb, lsb } => (msb, lsb),
        };
        let (may_up, may_down) = match mine.selectors[depth - 1] {
            Selector::Index(_) => (true, true),
            Selector::Range { msb, lsb } => (msb <= lsb, msb >= lsb),
        };
        let up = may_up && last.checked_add(1) == Some(next_idx);
        let down = may_down && last.checked_sub(1) == Some(next_idx);
        if !up && !down {
            return None;
        }
        let mut out = self.clone();
        let piece = out.pieces.last_mut()?;
        piece.selectors[depth - 1] = Selector::Range {
            msb: first,
            lsb: next_idx,
        };
        Some(out)
    }

    /// Joins runs of single-bit items that are consecutive bits of one range into range items
    /// (`q[1][63]`, `q[1][62]`, ... become `q[1][63:0]`), keeping the order. The label of each
    /// bit is unchanged ([`DeclName::try_bit`]); the list names the same bits in fewer items. The
    /// items are named by their shape ([`Flat::Shape`]); a part of a variable needs
    /// [`RegName::part`], which gives each item the vector names of the whole variable.
    #[must_use]
    pub fn join_runs(items: Vec<DeclName>) -> Vec<DeclName> {
        let mut out: Vec<DeclName> = Vec::with_capacity(items.len());
        for item in items {
            if let Some(last) = out.last_mut()
                && let Some(joined) = last.extended_by(&item)
            {
                *last = joined;
            } else {
                out.push(item);
            }
        }
        out
    }
}

impl fmt::Display for DeclName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (k, p) in self.pieces.iter().enumerate() {
            if k > 0 {
                f.write_str(".")?;
            }
            write!(f, "{p}")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for DeclName {
    type Err = NameError;

    fn from_str(s: &str) -> Result<Self, NameError> {
        DeclName::parse(s)
    }
}

impl RegName {
    /// The name of bits `lo..hi` of the variable `self` names: one item per bit, the most
    /// significant first, each with the declared name of that bit, runs of consecutive bits of
    /// one range joined into range items (`q[1][63:0]`). Each item keeps the vector name its
    /// bits have in `self` ([`RegName::flat_bit`]), so the name of a run does not depend on how
    /// the run was cut: the run `q[2][3:0]` of `q[2:0][3:0]` names `q[11]` to `q[8]`, not
    /// `q[3]` to `q[0]`. An item whose bits have no consecutive vector names, or a run with a bit
    /// that has no declared name (`hi` above the width), gives an empty name. Time and space are
    /// linear in `hi - lo`.
    #[must_use]
    pub fn part(&self, lo: u64, hi: u64) -> RegName {
        let Some(bits): Option<Vec<DeclName>> = (lo..hi).rev().map(|i| self.bit_item(i)).collect()
        else {
            return RegName(Vec::new());
        };
        let mut items = DeclName::join_runs(bits);
        // The bits of each joined item, counted down from `hi`.
        let mut top = hi;
        for item in &mut items {
            let Some(w) = item.width() else {
                return RegName(Vec::new());
            };
            item.flat = self.run_names(top, w);
            top -= w;
        }
        RegName(items)
    }

    /// The item that names value bit `i` alone. It is made from the pieces: the text of the name
    /// (`s_q[31:0].cause[6]` for a member of a packed struct) has a range in front of its last
    /// piece, which the grammar of a written name does not have.
    fn bit_item(&self, i: u64) -> Option<DeclName> {
        let mut pos = self.width()?.checked_sub(1)?.checked_sub(i)?;
        for item in &self.0 {
            let w = item.width()?;
            if pos < w {
                return item.bit_item(pos);
            }
            pos -= w;
        }
        None
    }

    /// The vector names of the `w` bits from `top - 1` down, as one run of this name.
    fn run_names(&self, top: u64, w: u64) -> Flat {
        let split = |i: u64| -> Option<(String, i64)> {
            let name = self.flat_bit(i)?;
            let at = name.rfind('[')?;
            let idx = name[at + 1..].strip_suffix(']')?.parse().ok()?;
            Some((name[..at].to_owned(), idx))
        };
        let Some((prefix, first)) = split(top - 1) else {
            return Flat::Unnamed;
        };
        let step = if w < 2 {
            1
        } else {
            match split(top - 2) {
                Some((p, n))
                    if p == prefix && n.checked_sub(first).is_some_and(|d| d.abs() == 1) =>
                {
                    n - first
                }
                _ => return Flat::Unnamed,
            }
        };
        let consistent = (0..w).all(|k| {
            i64::try_from(k)
                .ok()
                .and_then(|k| {
                    let want = first.checked_add(step.checked_mul(k)?)?;
                    split(top - 1 - u64::try_from(k).ok()?)
                        .filter(|(p, n)| *p == prefix && *n == want)
                })
                .is_some()
        });
        if consistent {
            Flat::Run {
                prefix,
                first,
                step,
            }
        } else {
            Flat::Unnamed
        }
    }

    /// Reads a comma list of items.
    ///
    /// # Errors
    ///
    /// Returns a [`NameError`] for an empty name, an empty item and every error of
    /// [`DeclName::parse`].
    pub fn parse(text: &str) -> Result<RegName, NameError> {
        let mut p = Parser { text, pos: 0 };
        if text.is_empty() {
            return p.err("empty name");
        }
        let mut items = vec![p.item()?];
        loop {
            match p.peek() {
                None => return Ok(RegName(items)),
                Some(',') => {
                    p.bump();
                    items.push(p.item()?);
                }
                Some(c) => return p.err(format!("unexpected `{c}`")),
            }
        }
    }

    /// The number of bits the list holds, or `None` when it does not fit 64 bits.
    #[must_use]
    pub fn width(&self) -> Option<u64> {
        self.0
            .iter()
            .try_fold(0u64, |acc, d| acc.checked_add(d.width()?))
    }

    /// The declared name of value bit `i` across the list, or `None` when `i` is not below
    /// [`RegName::width`]. The first item holds the most significant bits, so bit `b` of a
    /// register of `W` bits has the label of position `W - 1 - b` in the list of all labels.
    #[must_use]
    pub fn try_bit(&self, i: u64) -> Option<String> {
        let width = self.width()?;
        if i >= width {
            return None;
        }
        let mut pos = width - 1 - i;
        for item in &self.0 {
            let w = item.width()?;
            if pos < w {
                return item.try_bit(w - 1 - pos);
            }
            pos -= w;
        }
        None
    }

    /// The name of value bit `i` in the packed vector of a register whose items are the members
    /// of a packed struct: `dcsr_q[6]` for the bit `dcsr_q[31:0].cause[6]`. A single item that ends
    /// in two or more packed ranges has the flat index of its trailing ranges (`mem_q[822]` for
    /// `mem_q[1][381]` of `mem_q[7:0][440:0]`), and a single item that ends in indexes and one
    /// range has the range index alone (`q[63]` for `q[1][63:0]`), after the struct form. `None` unless every
    /// item has the same pieces up to the first one with a range at its end, more after it, and that
    /// range has [`RegName::width`] indexes; bit `i` takes its index at position `i`
    /// from the least significant end of the range. The other selectors of the piece stay.
    #[must_use]
    pub fn flat_bit(&self, i: u64) -> Option<String> {
        let width = self.width()?;
        if i >= width {
            return None;
        }
        if self.0.iter().any(|d| d.flat != Flat::Shape) {
            // Runs of a larger variable: each item names its own bits.
            let mut pos = width - 1 - i;
            for item in &self.0 {
                let w = item.width()?;
                if pos < w {
                    return item.run_flat(pos);
                }
                pos -= w;
            }
            return None;
        }
        if let [item] = self.0.as_slice()
            && let Some(name) = item.packed_flat_bit(i)
        {
            return Some(name);
        }
        // The struct member form first: a single member may end in an index and a range too, and
        // keeps the name it had before the element alias.
        if let Some(name) = self.struct_flat_bit(i, width) {
            return Some(name);
        }
        match self.0.as_slice() {
            [item] => item.element_alias(i),
            _ => None,
        }
    }

    /// [`RegName::try_bit`] of every value bit, bit 0 first, or `None` for a list without a width. The
    /// cost is linear in the bits, where one call for each bit walks the items each time: a memory
    /// of the Word IR has an item for each row.
    #[must_use]
    pub fn bit_names(&self) -> Option<Vec<String>> {
        self.width()?;
        let mut out = Vec::new();
        for item in self.0.iter().rev() {
            for i in 0..item.width()? {
                out.push(item.try_bit(i)?);
            }
        }
        Some(out)
    }

    /// [`RegName::flat_bit`] of every value bit, bit 0 first (empty for a list without a width), in
    /// time linear in the bits and the items, except for the members of a packed struct: there
    /// each bit looks at every member.
    #[must_use]
    pub fn flat_names(&self) -> Vec<Option<String>> {
        let Some(width) = self.width() else {
            return Vec::new();
        };
        if self.0.iter().any(|d| d.flat != Flat::Shape) {
            // Position 0 of an item is its most significant bit.
            let bits = self.0.iter().rev();
            let bits = bits.flat_map(|d| (0..d.width().unwrap_or(0)).rev().map(move |p| (d, p)));
            return bits.map(|(d, p)| d.run_flat(p)).collect();
        }
        // Whether the items are the members of one struct does not depend on the bit.
        if self.0.len() > 1 && self.struct_flat_bit(0, width).is_none() {
            return (0..width).map(|_| None).collect();
        }
        (0..width).map(|i| self.flat_bit(i)).collect()
    }

    /// The struct member form of [`RegName::flat_bit`]. The variable is the first piece with a range that all items
    /// share: before it are the generate blocks that it is in.
    fn struct_flat_bit(&self, i: u64, width: u64) -> Option<String> {
        let first = self.0.first()?;
        let is_var = |p: &NamePiece| matches!(p.selectors.last(), Some(Selector::Range { .. }));
        let at = first.pieces.iter().position(is_var)?;
        let head = &first.pieces[..=at];
        let same = |d: &DeclName| {
            d.pieces.len() > head.len() && { d.pieces.iter().zip(head) }
                .all(|(p, h)| p.prefix == h.prefix && p.selectors == h.selectors)
        };
        if !self.0.iter().all(same) {
            return None;
        }
        let (range, outer) = head[at].selectors.split_last()?;
        if range.len()? != width {
            return None;
        }
        let mut out = String::new();
        for p in &head[..at] {
            out.push_str(&p.prefix);
            for s in &p.selectors {
                let _ = write!(out, "{s}");
            }
            out.push('.');
        }
        out.push_str(&head[at].prefix);
        for s in outer {
            let _ = write!(out, "{s}");
        }
        let _ = write!(out, "[{}]", range.nth(width - 1 - i));
        Some(out)
    }

    /// The declared name of value bit `i` across the list; see [`RegName::try_bit`].
    ///
    /// # Panics
    ///
    /// Panics when `i` is not below [`RegName::width`]; a caller checks the width first.
    #[must_use]
    pub fn bit(&self, i: u64) -> String {
        self.try_bit(i)
            .unwrap_or_else(|| panic!("bit {i} is outside the {:?} bits of `{self}`", self.width()))
    }
}

impl fmt::Display for RegName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (k, d) in self.0.iter().enumerate() {
            if k > 0 {
                f.write_str(",")?;
            }
            write!(f, "{d}")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for RegName {
    type Err = NameError;

    fn from_str(s: &str) -> Result<Self, NameError> {
        RegName::parse(s)
    }
}
