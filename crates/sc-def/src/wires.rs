//! The wiring of a net in a compact encoding. A large file has many million wiring statements;
//! as [`Wire`] values each takes well over a hundred bytes, as bytes a few dozen. The names of
//! the wiring are numbers into the [`WireNames`] of the file, the coordinates and the spans are
//! differences to the ones before, and each number takes as few bytes as it needs.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::num::NonZeroU8;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_core::mask::{Mask, ViaMask};

use crate::constructs;
use crate::model::{DefOrient, Name, PathItems, Pt, Wire, WireItem, WireStatus};
use crate::{Span, Spanned};

/// The names of the wiring of a file (layers, vias and rules), each once, by number.
#[derive(Clone, Debug, Default)]
pub struct WireNames {
    list: Vec<Name>,
    index: BTreeMap<Name, u32>,
    /// The name asked last: most wires are on the layer of the wire before.
    last: Option<(Name, u32)>,
}

impl WireNames {
    /// The number of `name`, given one the first time.
    fn number(&mut self, name: &Name) -> u32 {
        if let Some((n, i)) = &self.last
            && Arc::ptr_eq(n, name)
        {
            return *i;
        }
        let i = if let Some(&i) = self.index.get(name) {
            i
        } else {
            let i = u32::try_from(self.list.len()).unwrap_or(u32::MAX);
            self.list.push(name.clone());
            self.index.insert(name.clone(), i);
            i
        };
        self.last = Some((name.clone(), i));
        i
    }

    /// The names by number.
    #[must_use]
    pub fn into_list(self) -> Vec<Name> {
        self.list
    }

    /// The names by number.
    pub(crate) fn list(&self) -> &[Name] {
        &self.list
    }

    /// The first `k` names; `None` when there are fewer.
    pub(crate) fn prefix(&self, k: usize) -> Option<WireNames> {
        let mut m = WireNames::default();
        for n in self.list.get(..k)? {
            m.number(n);
        }
        Some(m)
    }

    /// Gives `name` a number unless it has one.
    pub(crate) fn add(&mut self, name: &Name) {
        self.number(name);
    }

    /// The names as one reader numbers them when it reads the first `k` names of these, then
    /// the names of `section`, then the rest of these. `None` when there are fewer than `k`.
    pub(crate) fn merged(&self, k: usize, section: &WireNames) -> Option<WireNames> {
        let (before, after) = (self.list.get(..k)?, self.list.get(k..)?);
        let mut m = WireNames::default();
        for n in before.iter().chain(&section.list).chain(after) {
            m.number(n);
        }
        Some(m)
    }
}

/// The wiring of one net, in file order. [`Wires::iter`] gives the wires with the names of
/// the file. The wiring of a large net may be in a file ([`SpillingWires`]).
#[derive(Clone, Debug, Default)]
pub struct Wires(Body);

/// The bytes of [`Wires`], and their marks.
#[derive(Clone, Debug)]
enum Body {
    /// The number of wires, then the wires.
    Mem(Box<[u8]>, Box<[Mark]>),
    /// The number of wires, and the wires in the file [`SpillingWires`] wrote.
    File(u64, Arc<craft_mmap::Mapped>, Box<[Mark]>),
}

impl Default for Body {
    fn default() -> Self {
        Body::Mem(Box::default(), Box::default())
    }
}

/// A wire the wires can be read from, without the wires before it: its number, where its bytes
/// start among those of the wires, and the start of the span before it, from which its spans
/// are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mark {
    wire: u64,
    at: u64,
    cursor: u64,
}

/// The bytes of wires from one mark to the next, about.
const MARK_BYTES: u64 = if cfg!(test) { 40 } else { 1 << 20 };

impl PartialEq for Wires {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for Wires {}

/// The bytes of wires that [`SpillingWires`] holds before it writes them out.
const SPILL_AT: usize = if cfg!(test) { 64 } else { 1 << 26 };

/// The bytes of a file of wires that [`WireIter`] passes before it lets their pages go.
const RELEASE_STEP: usize = if cfg!(test) { 64 } else { 1 << 26 };

/// Collects the wires of one net.
#[derive(Debug, Default)]
pub struct WiresBuilder {
    body: Vec<u8>,
    /// The bytes of the wires before `body`, written out ([`SpillingWires`]).
    written: u64,
    /// A wire every [`MARK_BYTES`] or so after the first.
    marks: Vec<Mark>,
    count: u64,
    /// The start of the last span.
    cursor: u64,
    /// Where the paths of status [`UNSET`] start, when they are noted.
    unset: Option<Vec<usize>>,
}

/// The status of the paths whose status a part of special wiring does not know: special
/// wiring has no `NOSHIELD`. [`SpillingWires::append`] gives them theirs.
pub(crate) const UNSET: WireStatus = WireStatus::NoShield;

const PATH: u8 = 0;
const RECT: u8 = 1;
const VIAS: u8 = 2;

const POINT: u8 = 0;
const WIDTH: u8 = 1;
const TAPER: u8 = 2;
const VIA: u8 = 3;
const ITEM_RECT: u8 = 4;
const VIRTUAL: u8 = 5;

/// The keywords of `SPECIALNETS SHAPE`, numbered from 1 in the tag of a wire.
const SHAPES: &[&str] = &[
    "RING",
    "PADRING",
    "BLOCKRING",
    "STRIPE",
    "FOLLOWPIN",
    "IOWIRE",
    "COREWIRE",
    "BLOCKWIRE",
    "BLOCKAGEWIRE",
    "FILLWIRE",
    "FILLWIREOPC",
    "DRCFILL",
];

const ORIENTS: [DefOrient; 8] = [
    DefOrient::N,
    DefOrient::S,
    DefOrient::E,
    DefOrient::W,
    DefOrient::Fn,
    DefOrient::Fs,
    DefOrient::Fe,
    DefOrient::Fw,
];

const STATUSES: [WireStatus; 4] = [
    WireStatus::Routed,
    WireStatus::Fixed,
    WireStatus::Cover,
    WireStatus::NoShield,
];

fn status_code(s: WireStatus) -> u8 {
    match s {
        WireStatus::Routed => 0,
        WireStatus::Fixed => 1,
        WireStatus::Cover => 2,
        WireStatus::NoShield => 3,
    }
}

fn orient_code(o: Option<DefOrient>) -> u8 {
    o.map_or(0, |o| match o {
        DefOrient::N => 1,
        DefOrient::S => 2,
        DefOrient::E => 3,
        DefOrient::W => 4,
        DefOrient::Fn => 5,
        DefOrient::Fs => 6,
        DefOrient::Fe => 7,
        DefOrient::Fw => 8,
    })
}

/// The number of a shape keyword; 0 for none. A keyword outside [`SHAPES`] is kept by its text
/// in the construct table (number 15).
fn shape_code(s: Option<&'static str>) -> u8 {
    s.map_or(0, |s| {
        SHAPES
            .iter()
            .position(|k| *k == s)
            .and_then(|i| u8::try_from(i + 1).ok())
            .unwrap_or(15)
    })
}

fn len64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn mask_code(m: Mask) -> u8 {
    m.map_or(0, NonZeroU8::get)
}

impl WiresBuilder {
    /// No wires.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// True before the first wire.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn byte(&mut self, b: u8) {
        self.body.push(b);
    }

    fn unsigned(&mut self, mut v: u64) {
        while v >= 0x80 {
            // The low seven bits, with the high bit set: more bytes follow.
            self.body.push(v.to_le_bytes()[0] | 0x80);
            v >>= 7;
        }
        self.body.push(v.to_le_bytes()[0]);
    }

    fn signed(&mut self, v: i64) {
        self.unsigned(((v << 1) ^ (v >> 63)).cast_unsigned());
    }

    fn span(&mut self, s: Span) {
        let d = s
            .start
            .cast_signed()
            .wrapping_sub(self.cursor.cast_signed());
        self.signed(d);
        self.unsigned(s.end.wrapping_sub(s.start));
        self.cursor = s.start;
    }

    fn name(&mut self, n: &Spanned<Name>, names: &mut WireNames) {
        let i = names.number(&n.value);
        self.unsigned(u64::from(i));
        self.span(n.span);
    }

    fn shape_text(&mut self, s: Option<&'static str>) {
        if shape_code(s) == 15 {
            let s = s.unwrap_or_default();
            self.unsigned(len64(s.len()));
            self.body.extend_from_slice(s.as_bytes());
        }
    }

    fn point(&mut self, p: Pt, last: &mut Pt) {
        self.signed(i64::from(p.x) - i64::from(last.x));
        self.signed(i64::from(p.y) - i64::from(last.y));
        *last = p;
    }

    /// Where the next wire starts among the bytes of the wires.
    fn end(&self) -> u64 {
        self.written + len64(self.body.len())
    }

    /// Adds `w` after the wires before.
    pub fn push(&mut self, w: &Wire, names: &mut WireNames) {
        let at = self.end();
        if self.count > 0 && at - self.marks.last().map_or(0, |m| m.at) >= MARK_BYTES {
            self.marks.push(Mark {
                wire: self.count,
                at,
                cursor: self.cursor,
            });
        }
        self.count += 1;
        if let Some(unset) = &mut self.unset
            && matches!(w, Wire::Path { status: UNSET, .. })
        {
            unset.push(self.body.len());
        }
        let mut last = Pt::default();
        match w {
            Wire::Path {
                status,
                layer,
                width,
                shape,
                items,
            } => {
                self.byte(PATH | status_code(*status) << 2 | shape_code(*shape) << 4);
                self.shape_text(*shape);
                self.name(layer, names);
                match width {
                    Some(v) => {
                        self.byte(1);
                        self.signed(i64::from(*v));
                    }
                    None => self.byte(0),
                }
                self.unsigned(len64(items.len()));
                for item in items {
                    self.item(item, names, &mut last);
                }
            }
            Wire::Rect {
                status,
                layer,
                corners,
                shape,
                mask,
            } => {
                self.byte(RECT | status_code(*status) << 2 | shape_code(*shape) << 4);
                self.shape_text(*shape);
                self.name(layer, names);
                self.point(corners.0, &mut last);
                self.point(corners.1, &mut last);
                self.byte(mask_code(*mask));
            }
            Wire::Vias {
                status,
                name,
                orient,
                at,
                shape,
                mask,
            } => {
                self.byte(VIAS | status_code(*status) << 2 | shape_code(*shape) << 4);
                self.shape_text(*shape);
                self.name(name, names);
                self.byte(orient_code(*orient));
                self.unsigned(u64::from(mask.bits()));
                self.unsigned(len64(at.len()));
                for p in at {
                    self.point(*p, &mut last);
                }
            }
        }
    }

    fn item(&mut self, item: &WireItem, names: &mut WireNames, last: &mut Pt) {
        match item {
            WireItem::Point {
                at,
                ext,
                mask,
                span,
            } => {
                self.byte(POINT | u8::from(ext.is_some()) << 3);
                self.point(*at, last);
                if let Some(e) = ext {
                    self.signed(i64::from(*e));
                }
                self.byte(mask_code(*mask));
                self.span(*span);
            }
            WireItem::Width(v) => {
                self.byte(WIDTH);
                self.signed(i64::from(*v));
            }
            WireItem::Taper(rule) => {
                self.byte(TAPER | u8::from(rule.is_some()) << 3);
                if let Some(r) = rule {
                    self.name(r, names);
                }
            }
            WireItem::Via {
                name,
                orient,
                array,
                mask,
            } => {
                self.byte(VIA | u8::from(array.is_some()) << 3);
                self.name(name, names);
                self.byte(orient_code(*orient));
                self.unsigned(u64::from(mask.bits()));
                if let Some(a) = array {
                    let (nx, ny, sx, sy) = **a;
                    self.unsigned(u64::from(nx));
                    self.unsigned(u64::from(ny));
                    self.signed(i64::from(sx));
                    self.signed(i64::from(sy));
                }
            }
            WireItem::Rect(a, b, mask, span) => {
                self.byte(ITEM_RECT);
                let mut zero = Pt::default();
                self.point(*a, &mut zero);
                let mut zero = Pt::default();
                self.point(*b, &mut zero);
                self.byte(mask_code(*mask));
                self.span(*span);
            }
            WireItem::Virtual(at, span) => {
                self.byte(VIRTUAL);
                self.point(*at, last);
                self.span(*span);
            }
        }
    }

    /// The wires added so far.
    #[must_use]
    pub fn finish(self) -> Wires {
        if self.count == 0 {
            return Wires::default();
        }
        let mut head = WiresBuilder::new();
        head.unsigned(self.count);
        let mut bytes = head.body;
        bytes.extend_from_slice(&self.body);
        Wires(Body::Mem(
            bytes.into_boxed_slice(),
            self.marks.into_boxed_slice(),
        ))
    }
}

/// Gives a path of status [`UNSET`] the status `status`.
pub(crate) fn set_status(w: &mut Wire, status: WireStatus) {
    if let Wire::Path { status: s, .. } = w
        && *s == UNSET
    {
        *s = status;
    }
}

/// Collects the wires of one net as [`WiresBuilder`] does, and writes them to a file in a
/// scratch folder once they are many: the wiring of one supply net can be most of a file.
#[derive(Debug)]
pub struct SpillingWires {
    b: WiresBuilder,
    scratch: Option<PathBuf>,
    out: Option<craft_mmap::Spill>,
}

impl SpillingWires {
    /// No wires. They go to a file in `scratch` once they are many; without a folder they stay
    /// in memory.
    #[must_use]
    pub fn new(scratch: Option<&Path>) -> Self {
        Self {
            b: WiresBuilder::new(),
            scratch: scratch.map(Path::to_path_buf),
            out: None,
        }
    }

    /// No wires, in memory, noting where the paths of status [`UNSET`] are.
    pub(crate) fn noting_unset() -> Self {
        let mut w = Self::new(None);
        w.b.unset = Some(Vec::new());
        w
    }

    /// True before the first wire.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.b.is_empty()
    }

    /// Adds `w` after the wires before.
    ///
    /// # Errors
    /// Fails when the wires cannot be written to the file.
    pub fn push(&mut self, w: &Wire, names: &mut WireNames) -> io::Result<()> {
        self.b.push(w, names);
        self.spill_full()
    }

    /// Adds the wires of `part`, which numbered their names in `old` and had no wires before
    /// them, after the wires before, its paths of status [`UNSET`] with `status`: the result
    /// is that of pushing each of them here.
    ///
    /// # Errors
    /// Fails when the wires cannot be written to the file, or `part` holds bytes that are not
    /// wires.
    pub(crate) fn append(
        &mut self,
        part: &WiresBuilder,
        old: &[Name],
        names: &mut WireNames,
        status: WireStatus,
    ) -> io::Result<()> {
        let broken = || io::Error::new(io::ErrorKind::InvalidData, "bytes that are not wires");
        let unset = part.unset.as_deref().unwrap_or_default();
        let mut d = Decoder::new(&part.body, old);
        // The names of `part` keep their numbers when those here come first in them: the
        // names new here are then numbered in the order `part` met them, as pushes would.
        if old.starts_with(names.list()) {
            for n in old {
                names.number(n);
            }
            // The span of the first wire is from the start of the text, not from the last
            // span here: it is encoded again. The spans after are from that one on both sides.
            if part.count > 0 {
                let mut w = d.wire().ok_or_else(broken)?;
                set_status(&mut w, status);
                self.push(&w, names)?;
                // The marks of `part` after its first wire keep their spans: they move with
                // the bytes.
                let (wire, start) = (self.b.count, self.b.end());
                let first = len64(d.at);
                self.b
                    .marks
                    .extend(part.marks.iter().filter(|m| m.wire > 0).map(|m| Mark {
                        wire: wire + m.wire - 1,
                        at: start + m.at - first,
                        cursor: m.cursor,
                    }));
                let at = self.b.body.len();
                let rest = part.body.get(d.at..).unwrap_or_default();
                self.b.body.extend_from_slice(rest);
                for &u in unset.iter().filter(|&&u| u >= d.at) {
                    if let Some(tag) = self.b.body.get_mut(at + u - d.at) {
                        *tag = *tag & !(3 << 2) | status_code(status) << 2;
                    }
                }
                self.b.count += part.count - 1;
                self.b.cursor = part.cursor;
            }
            return self.spill_full();
        }
        for _ in 0..part.count {
            let mut w = d.wire().ok_or_else(broken)?;
            set_status(&mut w, status);
            self.push(&w, names)?;
        }
        Ok(())
    }

    /// The bytes held so far, unless they were written out to a file.
    pub(crate) fn into_builder(self) -> Option<WiresBuilder> {
        self.out.is_none().then_some(self.b)
    }

    /// Writes the wires held out to the file once they are many.
    fn spill_full(&mut self) -> io::Result<()> {
        if self.b.body.len() < SPILL_AT {
            return Ok(());
        }
        let Some(dir) = &self.scratch else {
            return Ok(());
        };
        let out = match &mut self.out {
            Some(out) => out,
            None => self.out.insert(craft_mmap::Spill::new(dir)?),
        };
        out.write_all(&self.b.body)?;
        self.b.written += len64(self.b.body.len());
        self.b.body.clear();
        Ok(())
    }

    /// The wires added so far.
    ///
    /// # Errors
    /// Fails when the wires cannot be written to the file or mapped.
    pub fn finish(self) -> io::Result<Wires> {
        let Some(mut out) = self.out else {
            return Ok(self.b.finish());
        };
        out.write_all(&self.b.body)?;
        let map = out.map()?;
        Ok(Wires(Body::File(
            self.b.count,
            Arc::new(map),
            self.b.marks.into_boxed_slice(),
        )))
    }
}

impl Wires {
    /// The wires of `wires` with the names numbered in `names`.
    #[must_use]
    pub fn of(wires: &[Wire], names: &mut WireNames) -> Self {
        let mut b = WiresBuilder::new();
        for w in wires {
            b.push(w, names);
        }
        b.finish()
    }

    /// The same wires with the names numbered in `names`; `old` are the names they were
    /// numbered in. `None` for bytes that are not wires.
    pub(crate) fn renumbered(&self, old: &[Name], names: &mut WireNames) -> Option<Wires> {
        let mut b = WiresBuilder::new();
        let mut n = 0_usize;
        for w in self.iter(old) {
            b.push(&w, names);
            n += 1;
        }
        (n == self.len()).then(|| b.finish())
    }

    /// The number of wires and their bytes.
    fn parts(&self) -> (u64, &[u8]) {
        match &self.0 {
            Body::Mem(b, _) => {
                let mut d = Decoder::new(b, &[]);
                let n = d.unsigned().unwrap_or(0);
                (n, b.get(d.at..).unwrap_or_default())
            }
            Body::File(n, m, _) => (*n, m.bytes()),
        }
    }

    /// The number of wires.
    #[must_use]
    pub fn len(&self) -> usize {
        usize::try_from(self.parts().0).unwrap_or(0)
    }

    /// True without wires.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match &self.0 {
            Body::Mem(b, _) => b.is_empty(),
            Body::File(..) => false,
        }
    }

    /// The bytes the wires take.
    #[must_use]
    pub fn bytes(&self) -> usize {
        match &self.0 {
            Body::Mem(b, _) => b.len(),
            Body::File(_, m, _) => m.len(),
        }
    }

    /// True when the wires are in a file ([`SpillingWires`]).
    #[must_use]
    pub fn in_file(&self) -> bool {
        matches!(self.0, Body::File(..))
    }

    /// The wires in order, with the names of `names` ([`crate::Def::wire_names`]). The pages
    /// of wires in a file are let go once passed.
    #[must_use]
    pub fn iter<'w>(&'w self, names: &'w [Name]) -> WireIter<'w> {
        let (left, rest) = self.parts();
        WireIter {
            d: Decoder::new(rest, names),
            left,
            map: self.map(),
            released: 0,
            end: rest.len(),
        }
    }

    /// The wires in order as [`Wires::iter`] gives them, in pieces that each start at a mark of
    /// the wires and that can be read apart: each piece of a large net is about a megabyte.
    #[must_use]
    pub fn pieces<'w>(&'w self, names: &'w [Name]) -> Vec<WireIter<'w>> {
        let (count, rest) = self.parts();
        let marks = match &self.0 {
            Body::Mem(_, m) | Body::File(_, _, m) => &**m,
        };
        let start = Mark {
            wire: 0,
            at: 0,
            cursor: 0,
        };
        let starts: Vec<Mark> = std::iter::once(start)
            .chain(marks.iter().copied())
            .filter(|m| m.wire < count && usize::try_from(m.at).is_ok_and(|a| a <= rest.len()))
            .collect();
        let mut pieces = Vec::with_capacity(starts.len());
        for (i, m) in starts.iter().enumerate() {
            let next = starts.get(i + 1);
            let at = usize::try_from(m.at).unwrap_or(rest.len());
            let end = next.map_or(rest.len(), |n| usize::try_from(n.at).unwrap_or(rest.len()));
            let mut d = Decoder::new(rest, names);
            (d.at, d.cursor) = (at, m.cursor);
            pieces.push(WireIter {
                d,
                left: next.map_or(count, |n| n.wire) - m.wire,
                map: self.map(),
                released: at,
                end,
            });
        }
        pieces
    }

    /// The file of the wires, if they are in one.
    fn map(&self) -> Option<&craft_mmap::Mapped> {
        match &self.0 {
            Body::File(_, m, _) => Some(m),
            Body::Mem(..) => None,
        }
    }

    /// The wires, as [`Wires::iter`] gives them.
    #[must_use]
    pub fn to_vec(&self, names: &[Name]) -> Vec<Wire> {
        self.iter(names).collect()
    }
}

/// The wires of [`Wires::iter`].
#[derive(Debug)]
pub struct WireIter<'w> {
    d: Decoder<'w>,
    left: u64,
    /// The file of the wires, whose pages the iteration lets go as it passes them.
    map: Option<&'w craft_mmap::Mapped>,
    released: usize,
    /// The end of the bytes of the wires of the iteration.
    end: usize,
}

impl<'w> WireIter<'w> {
    /// The bytes of the wires left.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.end.saturating_sub(self.d.at)
    }

    /// The same wires with the names `names`, a list equal to the one before: a thread that
    /// reads wires with its own copy of the names does not share their counts with others.
    #[must_use]
    pub fn with_names<'n>(self, names: &'n [Name]) -> WireIter<'n>
    where
        'w: 'n,
    {
        let WireIter {
            d,
            left,
            map,
            released,
            end,
        } = self;
        WireIter {
            d: Decoder {
                names,
                bytes: d.bytes,
                at: d.at,
                cursor: d.cursor,
            },
            left,
            map,
            released,
            end,
        }
    }
}

impl Iterator for WireIter<'_> {
    type Item = Wire;

    fn next(&mut self) -> Option<Wire> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        let w = self.d.wire();
        if w.is_none() {
            self.left = 0;
        }
        if let Some(map) = self.map {
            let at = if self.left == 0 { self.end } else { self.d.at };
            if at - self.released >= RELEASE_STEP || (self.left == 0 && at > self.released) {
                // Only the pages go: the bytes can be read again.
                let _ = map.release(self.released..at);
                self.released = at;
            }
        }
        w
    }
}

/// Bytes that are not wires of [`WiresBuilder`].
#[derive(Debug)]
struct Broken;

#[derive(Debug)]
struct Decoder<'w> {
    bytes: &'w [u8],
    at: usize,
    names: &'w [Name],
    cursor: u64,
}

impl<'w> Decoder<'w> {
    fn new(bytes: &'w [u8], names: &'w [Name]) -> Self {
        Self {
            bytes,
            at: 0,
            names,
            cursor: 0,
        }
    }

    fn byte(&mut self) -> Option<u8> {
        let b = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    fn unsigned(&mut self) -> Option<u64> {
        let mut v = 0_u64;
        let mut shift = 0_u32;
        loop {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f).checked_shl(shift)?;
            if b < 0x80 {
                return Some(v);
            }
            shift += 7;
        }
    }

    fn signed(&mut self) -> Option<i64> {
        let u = self.unsigned()?;
        Some((u >> 1).cast_signed() ^ -((u & 1).cast_signed()))
    }

    fn int(&mut self) -> Option<i32> {
        i32::try_from(self.signed()?).ok()
    }

    fn span(&mut self) -> Option<Span> {
        let start = self
            .cursor
            .cast_signed()
            .wrapping_add(self.signed()?)
            .cast_unsigned();
        let len = self.unsigned()?;
        self.cursor = start;
        Some(Span {
            start,
            end: start.wrapping_add(len),
        })
    }

    fn name(&mut self) -> Option<Spanned<Name>> {
        let i = usize::try_from(self.unsigned()?).ok()?;
        let value = self.names.get(i)?.clone();
        let span = self.span()?;
        Some(Spanned { value, span })
    }

    fn shape(&mut self, code: u8) -> Result<Option<&'static str>, Broken> {
        Ok(match code {
            0 => None,
            15 => {
                let n = usize::try_from(self.unsigned().ok_or(Broken)?).map_err(|_| Broken)?;
                let text = self.bytes.get(self.at..self.at + n).ok_or(Broken)?;
                self.at += n;
                let text = std::str::from_utf8(text).map_err(|_| Broken)?;
                Some(
                    constructs::find("SPECIALNETS SHAPE", text)
                        .ok_or(Broken)?
                        .name,
                )
            }
            c => Some(*SHAPES.get(usize::from(c) - 1).ok_or(Broken)?),
        })
    }

    fn point(&mut self, last: &mut Pt) -> Option<Pt> {
        let x = i32::try_from(i64::from(last.x) + self.signed()?).ok()?;
        let y = i32::try_from(i64::from(last.y) + self.signed()?).ok()?;
        *last = Pt { x, y };
        Some(*last)
    }

    fn orient(&mut self) -> Result<Option<DefOrient>, Broken> {
        Ok(match self.byte().ok_or(Broken)? {
            0 => None,
            c => Some(*ORIENTS.get(usize::from(c) - 1).ok_or(Broken)?),
        })
    }

    fn mask(&mut self) -> Option<Mask> {
        Some(NonZeroU8::new(self.byte()?))
    }

    fn via_mask(&mut self) -> Option<ViaMask> {
        ViaMask::from_bits(u32::try_from(self.unsigned()?).ok()?)
    }

    fn wire(&mut self) -> Option<Wire> {
        let tag = self.byte()?;
        let status = *STATUSES.get(usize::from(tag >> 2 & 3))?;
        let shape = self.shape(tag >> 4).ok()?;
        let mut last = Pt::default();
        Some(match tag & 3 {
            PATH => {
                let layer = self.name()?;
                let width = match self.byte()? {
                    0 => None,
                    _ => Some(self.int()?),
                };
                let n = self.unsigned()?;
                let mut items = PathItems::new();
                for _ in 0..n {
                    items.push(self.item(&mut last)?);
                }
                items.shrink_to_fit();
                Wire::Path {
                    status,
                    layer,
                    width,
                    shape,
                    items,
                }
            }
            RECT => {
                let layer = self.name()?;
                let a = self.point(&mut last)?;
                let b = self.point(&mut last)?;
                Wire::Rect {
                    status,
                    layer,
                    corners: (a, b),
                    shape,
                    mask: self.mask()?,
                }
            }
            VIAS => {
                let name = self.name()?;
                let orient = self.orient().ok()?;
                let mask = self.via_mask()?;
                let n = self.unsigned()?;
                let mut at = Vec::with_capacity(usize::try_from(n).ok()?.min(1 << 16));
                for _ in 0..n {
                    at.push(self.point(&mut last)?);
                }
                Wire::Vias {
                    status,
                    name,
                    orient,
                    at,
                    shape,
                    mask,
                }
            }
            _ => return None,
        })
    }

    fn item(&mut self, last: &mut Pt) -> Option<WireItem> {
        let tag = self.byte()?;
        let flag = tag >> 3 & 1 == 1;
        Some(match tag & 7 {
            POINT => {
                let at = self.point(last)?;
                let ext = if flag { Some(self.int()?) } else { None };
                let mask = self.mask()?;
                WireItem::Point {
                    at,
                    ext,
                    mask,
                    span: self.span()?,
                }
            }
            WIDTH => WireItem::Width(self.int()?),
            TAPER => WireItem::Taper(if flag { Some(self.name()?) } else { None }),
            VIA => {
                let name = self.name()?;
                let orient = self.orient().ok()?;
                let mask = self.via_mask()?;
                let array = if flag {
                    let nx = u32::try_from(self.unsigned()?).ok()?;
                    let ny = u32::try_from(self.unsigned()?).ok()?;
                    let sx = self.int()?;
                    let sy = self.int()?;
                    Some(Box::new((nx, ny, sx, sy)))
                } else {
                    None
                };
                WireItem::Via {
                    name,
                    orient,
                    array,
                    mask,
                }
            }
            ITEM_RECT => {
                let a = self.point(&mut Pt::default())?;
                let b = self.point(&mut Pt::default())?;
                let mask = self.mask()?;
                WireItem::Rect(a, b, mask, self.span()?)
            }
            VIRTUAL => {
                let at = self.point(last)?;
                WireItem::Virtual(at, self.span()?)
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str, at: u64) -> Spanned<Name> {
        Spanned {
            value: Arc::from(s),
            span: Span {
                start: at,
                end: at + len64(s.len()),
            },
        }
    }

    fn sp(start: u64, end: u64) -> Span {
        Span { start, end }
    }

    fn sample() -> Vec<Wire> {
        let pt = |x, y| Pt { x, y };
        vec![
            Wire::Path {
                status: WireStatus::Fixed,
                layer: name("M1", 100),
                width: Some(40),
                shape: Some("FOLLOWPIN"),
                items: [
                    WireItem::Point {
                        at: pt(10, -20),
                        ext: None,
                        mask: None,
                        span: sp(110, 120),
                    },
                    WireItem::Point {
                        at: pt(5000, -20),
                        ext: Some(7),
                        mask: NonZeroU8::new(2),
                        span: sp(121, 130),
                    },
                ]
                .into_iter()
                .collect(),
            },
            Wire::Path {
                status: WireStatus::NoShield,
                layer: name("M2", 90),
                width: None,
                shape: None,
                items: [
                    WireItem::Point {
                        at: pt(i32::MIN, i32::MAX),
                        ext: None,
                        mask: None,
                        span: sp(95, 99),
                    },
                    WireItem::Width(-3),
                    WireItem::Taper(None),
                    WireItem::Taper(Some(name("rule", 200))),
                    WireItem::Via {
                        name: name("V12", 210),
                        orient: Some(DefOrient::Fw),
                        array: Some(Box::new((3, 4, -50, 60))),
                        mask: ViaMask::from_hex("1a3").unwrap_or_default(),
                    },
                    WireItem::Via {
                        name: name("V12", 220),
                        orient: None,
                        array: None,
                        mask: ViaMask::default(),
                    },
                    WireItem::Rect(pt(-1, -2), pt(3, 4), NonZeroU8::new(1), sp(230, 240)),
                    WireItem::Virtual(pt(i32::MAX, 0), sp(241, 250)),
                ]
                .into_iter()
                .collect(),
            },
            Wire::Rect {
                status: WireStatus::Cover,
                layer: name("M3", u64::MAX - 10),
                corners: (pt(1, 2), pt(-3, -4)),
                shape: Some("DRCFILL"),
                mask: None,
            },
            Wire::Vias {
                status: WireStatus::Routed,
                name: name("V23", 7),
                orient: Some(DefOrient::N),
                at: vec![pt(0, 0), pt(100, 0), pt(-100, 50)],
                shape: None,
                mask: ViaMask::from_hex("100").unwrap_or_default(),
            },
            Wire::Vias {
                status: WireStatus::Routed,
                name: name("V23", 8),
                orient: None,
                at: Vec::new(),
                shape: Some("STRIPE"),
                mask: ViaMask::default(),
            },
        ]
    }

    #[test]
    fn the_wires_come_back_as_they_were_given() {
        let wires = sample();
        let mut names = WireNames::default();
        let enc = Wires::of(&wires, &mut names);
        let names = names.into_list();
        assert_eq!(enc.len(), wires.len());
        assert_eq!(enc.to_vec(&names), wires);
        assert_eq!(names.len(), 6, "each name once: {names:?}");
    }

    #[test]
    fn no_wires_take_no_bytes() {
        let enc = WiresBuilder::new().finish();
        assert!(enc.is_empty());
        assert_eq!(enc.len(), 0);
        assert_eq!(enc.bytes(), 0);
        assert_eq!(enc.iter(&[]).count(), 0);
    }

    #[test]
    fn a_two_point_path_takes_a_few_dozen_bytes() {
        let wires = sample();
        let mut names = WireNames::default();
        let enc = Wires::of(&wires[..1], &mut names);
        assert!(enc.bytes() <= 32, "{} bytes", enc.bytes());
    }

    /// The wires of `sample` `n` times over, through a [`SpillingWires`] in `dir`.
    fn spilled(n: usize, dir: Option<&Path>) -> io::Result<(Wires, Vec<Name>, Vec<Wire>)> {
        let wires: Vec<Wire> = (0..n).flat_map(|_| sample()).collect();
        let mut names = WireNames::default();
        let mut s = SpillingWires::new(dir);
        assert!(s.is_empty());
        for w in &wires {
            s.push(w, &mut names)?;
        }
        Ok((s.finish()?, names.into_list(), wires))
    }

    #[test]
    fn spilled_wires_are_the_wires_kept_in_memory() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let (enc, names, wires) = spilled(40, Some(dir.path())).unwrap_or_else(|e| panic!("{e}"));
        assert!(enc.in_file());
        let mut b = WiresBuilder::new();
        let mut kept = WireNames::default();
        for w in &wires {
            b.push(w, &mut kept);
        }
        let kept = b.finish();
        assert!(!kept.in_file());
        assert_eq!(enc, kept);
        assert_eq!(enc.len(), wires.len());
        // The pages let go on the way are read again.
        assert_eq!(enc.to_vec(&names), wires);
        assert_eq!(enc.to_vec(&names), wires);
        assert_eq!(enc.bytes() + 2, kept.bytes());
    }

    #[test]
    fn few_wires_and_no_folder_stay_in_memory() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let mut few = SpillingWires::new(Some(dir.path()));
        let mut names = WireNames::default();
        few.push(&sample()[0], &mut names)
            .unwrap_or_else(|e| panic!("{e}"));
        let few = few.finish().unwrap_or_else(|e| panic!("{e}"));
        assert!(!few.in_file());
        assert_eq!(few.len(), 1);
        let (many, names, wires) = spilled(40, None).unwrap_or_else(|e| panic!("{e}"));
        assert!(!many.in_file());
        assert_eq!(many.to_vec(&names), wires);
    }

    /// The wires read a piece at a time, each piece from its mark, are those read in one go:
    /// for wires in memory, in a file, and appended from parts.
    #[test]
    fn the_pieces_of_the_wires_are_the_wires() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let check = |enc: &Wires, names: &[Name], wires: &[Wire]| {
            let pieces = enc.pieces(names);
            assert!(pieces.len() > 3, "{} pieces", pieces.len());
            let read: Vec<Wire> = pieces.into_iter().flatten().collect();
            assert_eq!(read, wires);
        };
        for dir in [None, Some(dir.path())] {
            let (enc, names, wires) = spilled(40, dir).unwrap_or_else(|e| panic!("{e}"));
            check(&enc, &names, &wires);
        }
        // Parts of the wires, each numbered on its own from the names before it.
        let wires: Vec<Wire> = (0..30).flat_map(|_| sample()).collect();
        let mut names = WireNames::default();
        let mut s = SpillingWires::new(Some(dir.path()));
        for part in wires.chunks(7) {
            let mut own = names.clone();
            let mut b = WiresBuilder::new();
            for w in part {
                b.push(w, &mut own);
            }
            s.append(&b, own.list(), &mut names, UNSET)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        let enc = s.finish().unwrap_or_else(|e| panic!("{e}"));
        assert!(enc.in_file());
        check(&enc, &names.into_list(), &wires);
    }

    #[test]
    fn a_folder_that_cannot_be_written_fails_the_wires() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let gone = dir.path().join("gone");
        assert!(spilled(40, Some(&gone)).is_err());
    }

    #[test]
    fn the_shapes_are_those_of_the_construct_table() {
        for s in SHAPES {
            let row = constructs::find("SPECIALNETS SHAPE", s);
            assert_eq!(row.map(|r| r.name), Some(*s));
        }
        assert_eq!(SHAPES.len(), 12);
    }
}
