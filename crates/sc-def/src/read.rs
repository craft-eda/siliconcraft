//! The typed DEF reader.
//!
//! The reader is a loop over statements. A section is `NAME n ;`, a list of `- item ... ;`
//! entries and `END NAME`. An entry is collected up to its `;` and split at its `+` markers
//! into option groups; each group is classified by the construct table. An entry of
//! `SPECIALNETS` is read in pieces instead, because the wiring of one supply net can be most of
//! a file. A declared count reserves no more than the rest of the file can hold.

use std::collections::BTreeSet;
use std::hash::BuildHasher;
use std::ops::Range;

use craft_api::diag::{Code, Diagnostic};

use crate::codes::{
    DEF0001, DEF0002, DEF0003, DEF0004, DEF0005, DEF0007, DEF0008, DEF0009, DEF0010, DEF0011,
    DEF0012, DEF0013, DEF0014,
};
use crate::constructs::{self, Version, introduced};
use crate::coverage::{Support, Tally};
pub(crate) use crate::folds::Folds;
use crate::model::{
    Blockage, CompName, Components, Def, DefBlockageKind, DefDir, DefOrient, DefRegionKind,
    DefScanChain, DefTrackDir, Group, NameBit, Net, NetConn, NetUse, Pin, PinPort, Placement, Pt,
    Region, Row, ScanChains, Tracks,
};
use crate::scan::{Kind, Scanner, Tok};
use crate::{ReadResult, Span, Spanned, num};

pub use stream::{NetBatch, Streamed, read_streamed};

#[path = "parallel.rs"]
mod parallel;
#[path = "scanchains.rs"]
mod scanchains;
#[path = "stream.rs"]
mod stream;
#[path = "wiring.rs"]
mod wiring;

/// The longest construct name kept in a folded warning.
const MAX_NAME: usize = 64;

/// Sections that end with `END name` and are skipped as a whole.
const SKIPPED_SECTIONS: &[&str] = &[
    "STYLES",
    "PINPROPERTIES",
    "SLOTS",
    "FILLS",
    "ASSERTIONS",
    "CONSTRAINTS",
    "IOTIMINGS",
    "FLOORPLANCONSTRAINTS",
    "TIMINGDISABLES",
    "PARTITIONS",
    "DEFAULTCAP",
    "PROPERTYDEFINITIONS",
];

/// Sections of the skipped list whose entries do not start with `-`.
const UNDASHED_SECTIONS: &[&str] = &["DEFAULTCAP", "PROPERTYDEFINITIONS"];

/// The reader stopped at a syntax error (already reported).
struct Halt;

type Flow = Result<(), Halt>;

/// A problem with one statement.
struct Bad {
    code: Code,
    why: String,
    span: Span,
}

fn bad(why: impl Into<String>, span: Span) -> Bad {
    Bad {
        code: DEF0005,
        why: why.into(),
        span,
    }
}

fn dup(why: impl Into<String>, span: Span) -> Bad {
    Bad {
        code: DEF0012,
        why: why.into(),
        span,
    }
}

fn unsupported(why: impl Into<String>, span: Span) -> Bad {
    Bad {
        code: DEF0002,
        why: why.into(),
        span,
    }
}

/// Two opposite corners of the rectangle that the polygon `pts` is, `None` when it is no
/// rectangle: four distinct points on the corners of their bounding box, each edge (the last
/// point joined to the first) parallel to an axis (LEF/DEF 5.8, `DIEAREA`).
fn rect_polygon(pts: &[Pt]) -> Option<(Pt, Pt)> {
    if pts.len() != 4 {
        return None;
    }
    let (x0, x1) = (
        pts.iter().map(|p| p.x).min()?,
        pts.iter().map(|p| p.x).max()?,
    );
    let (y0, y1) = (
        pts.iter().map(|p| p.y).min()?,
        pts.iter().map(|p| p.y).max()?,
    );
    let corner = |p: &Pt| (p.x == x0 || p.x == x1) && (p.y == y0 || p.y == y1);
    let distinct = (0..4).all(|i| (i + 1..4).all(|j| pts[i] != pts[j]));
    let axis = (0..4).all(|i| {
        let (p, q) = (pts[i], pts[(i + 1) % 4]);
        p.x == q.x || p.y == q.y
    });
    (pts.iter().all(corner) && distinct && axis)
        .then_some((Pt { x: x0, y: y0 }, Pt { x: x1, y: y1 }))
}

fn short(b: &[u8]) -> String {
    String::from_utf8_lossy(b).chars().take(MAX_NAME).collect()
}

/// Removes the backslash escapes of a name.
fn unescape(b: &[u8]) -> String {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 1;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits the bus bit off a name. `Err` when the bit does not fit `i32`.
fn name_bit(raw: &[u8], bits: (char, char)) -> Result<NameBit, ()> {
    let mut chars = Vec::with_capacity(raw.len());
    let mut esc = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let escaped = raw[i] == b'\\' && i + 1 < raw.len();
        if escaped {
            i += 1;
        }
        chars.push(raw[i]);
        esc.push(escaped);
        i += 1;
    }
    let plain = |end: usize| String::from_utf8_lossy(&chars[..end]).into_owned();
    let (open, close) = (bits.0 as u8, bits.1 as u8);
    let n = chars.len();
    if n >= 3 && chars[n - 1] == close && !esc[n - 1] {
        let mut j = n - 1;
        while j > 0 && chars[j - 1].is_ascii_digit() && !esc[j - 1] {
            j -= 1;
        }
        // An optional minus sign: a Verilog range such as `[0:-1]` has the bit -1.
        if j < n - 1 && j >= 1 && chars[j - 1] == b'-' && !esc[j - 1] {
            j -= 1;
        }
        if j < n - 1 && j >= 2 && chars[j - 1] == open && !esc[j - 1] {
            let digits = std::str::from_utf8(&chars[j..n - 1]).map_err(|_| ())?;
            let bit: i32 = digits.parse().map_err(|_| ())?;
            // `a[-0]` is a name of its own, not a second spelling of `a[0]`: no writer gives
            // the bit 0 a sign, and two nets would take one key. (The Verilog reader reads
            // `-0` as 0 in an index, but a DEF name is compared as written.)
            // A bit with a leading zero (`a[03]`) is not a bit either: a bit has one written
            // form, as `craft_core::names::split_bus_bit` reads it, so the text is a scalar name
            // (an escaped identifier `\a[03] `) and is looked up with the file's own text.
            if bit.to_string() == digits {
                return Ok(NameBit {
                    name: plain(j - 1),
                    bit: Some(bit),
                });
            }
        }
    }
    Ok(NameBit {
        name: plain(n),
        bit: None,
    })
}

/// A cursor over the tokens of one statement or option group.
struct Cur<'t> {
    src: &'t [u8],
    toks: &'t [Tok],
    i: usize,
    /// The span used when the tokens run out.
    whole: Span,
}

impl<'t> Cur<'t> {
    fn new(src: &'t [u8], toks: &'t [Tok], whole: Span) -> Self {
        Self {
            src,
            toks,
            i: 0,
            whole,
        }
    }

    fn peek(&self) -> Option<Tok> {
        self.toks.get(self.i).copied()
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.i).copied();
        self.i += usize::from(t.is_some());
        t
    }

    fn text(&self, t: Tok) -> &'t [u8] {
        match t.kind {
            Kind::Str => &self.src[t.start + 1..t.end - 1],
            _ => &self.src[t.start..t.end],
        }
    }

    fn is(&self, t: Tok, s: &str) -> bool {
        t.kind == Kind::Word && self.text(t) == s.as_bytes()
    }

    fn at(&self, s: &str) -> bool {
        self.peek().is_some_and(|t| self.is(t, s))
    }

    fn end_span(&self) -> Span {
        self.toks.last().map_or(self.whole, |t| t.span())
    }

    /// The span from `t` to the last token.
    fn span_from(&self, t: Tok) -> Span {
        Span {
            start: t.span().start,
            end: self.end_span().end,
        }
    }

    fn word(&mut self, what: &str) -> Result<Tok, Bad> {
        match self.next() {
            Some(t) if t.kind == Kind::Word => Ok(t),
            Some(t) => Err(bad(format!("expected {what}, found a string"), t.span())),
            None => Err(bad(format!("expected {what}"), self.end_span())),
        }
    }

    fn expect(&mut self, s: &str) -> Result<Tok, Bad> {
        match self.next() {
            Some(t) if self.is(t, s) => Ok(t),
            Some(t) => Err(bad(
                format!("expected `{s}`, found `{}`", short(self.text(t))),
                t.span(),
            )),
            None => Err(bad(format!("expected `{s}`"), self.end_span())),
        }
    }

    fn name(&mut self, what: &str) -> Result<Spanned<String>, Bad> {
        let t = self.word(what)?;
        Ok(Spanned {
            value: unescape(self.text(t)),
            span: t.span(),
        })
    }

    /// A name token as written, with its escapes.
    fn raw_name(&mut self, what: &str) -> Result<Spanned<String>, Bad> {
        let t = self.word(what)?;
        Ok(Spanned {
            value: String::from_utf8_lossy(self.text(t)).into_owned(),
            span: t.span(),
        })
    }

    fn int_of(&self, t: Tok, what: &str) -> Result<i32, Bad> {
        std::str::from_utf8(self.text(t))
            .ok()
            .filter(|_| t.kind == Kind::Word)
            .and_then(|s| s.parse::<i32>().ok())
            .ok_or_else(|| {
                bad(
                    format!(
                        "{what} must be an integer that fits 32 bits, found `{}`",
                        short(self.text(t))
                    ),
                    t.span(),
                )
            })
    }

    fn int(&mut self, what: &str) -> Result<i32, Bad> {
        let t = self
            .next()
            .ok_or_else(|| bad(format!("expected {what}"), self.end_span()))?;
        self.int_of(t, what)
    }

    fn uint(&mut self, what: &str) -> Result<u32, Bad> {
        let t = self
            .next()
            .ok_or_else(|| bad(format!("expected {what}"), self.end_span()))?;
        std::str::from_utf8(self.text(t))
            .ok()
            .filter(|_| t.kind == Kind::Word)
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| {
                bad(
                    format!(
                        "{what} must be a non-negative integer that fits 32 bits, found `{}`",
                        short(self.text(t))
                    ),
                    t.span(),
                )
            })
    }

    fn float(&mut self, what: &str) -> Result<f64, Bad> {
        let t = self
            .next()
            .ok_or_else(|| bad(format!("expected {what}"), self.end_span()))?;
        std::str::from_utf8(self.text(t))
            .ok()
            .filter(|_| t.kind == Kind::Word)
            .and_then(num::parse_f64)
            .ok_or_else(|| {
                bad(
                    format!("{what} must be a number, found `{}`", short(self.text(t))),
                    t.span(),
                )
            })
    }

    /// `( x y )`.
    fn point(&mut self) -> Result<Pt, Bad> {
        self.expect("(")?;
        let x = self.int("a coordinate")?;
        let y = self.int("a coordinate")?;
        self.expect(")")?;
        Ok(Pt { x, y })
    }

    fn orient(&mut self) -> Result<DefOrient, Bad> {
        let t = self.word("an orientation")?;
        Ok(match self.text(t) {
            b"N" => DefOrient::N,
            b"S" => DefOrient::S,
            b"E" => DefOrient::E,
            b"W" => DefOrient::W,
            b"FN" => DefOrient::Fn,
            b"FS" => DefOrient::Fs,
            b"FE" => DefOrient::Fe,
            b"FW" => DefOrient::Fw,
            other => {
                return Err(bad(
                    format!("`{}` is not an orientation", short(other)),
                    t.span(),
                ));
            }
        })
    }

    fn finish(&self) -> Result<(), Bad> {
        match self.peek() {
            None => Ok(()),
            Some(t) => Err(bad(
                format!("unexpected `{}`", short(self.text(t))),
                self.span_from(t),
            )),
        }
    }
}

/// One option group of an entry: the tokens `start..end` of the entry, the first being the
/// keyword.
struct Grp {
    start: usize,
    end: usize,
}

impl Grp {
    fn range(&self) -> Range<usize> {
        self.start + 1..self.end
    }
}

/// The rows of the construct tables that a reader looked up, by (context, keyword): a large
/// file looks the same few keywords up many million times.
#[derive(Default)]
struct Classes {
    table: hashbrown::HashTable<Known>,
    hasher: hashbrown::DefaultHashBuilder,
}

/// The versions that define a construct, from the first ([`introduced`]).
type Versions = Option<(Version, Option<Version>)>;

/// A construct looked up once.
struct Known {
    ctx: &'static str,
    kw: Box<str>,
    row: Option<&'static crate::coverage::Construct>,
    introduced: Versions,
    /// Whether the use of the row is recorded.
    met: bool,
}

impl Classes {
    /// The rows of `kw` in `ctx`, and whether its use was recorded before.
    fn get(
        &mut self,
        ctx: &'static str,
        kw: &str,
    ) -> (Option<&'static crate::coverage::Construct>, Versions, bool) {
        let k = self.known(ctx, kw);
        let met = k.met;
        k.met = true;
        (k.row, k.introduced, met)
    }

    /// The row of `kw` in `ctx`.
    fn row(&mut self, ctx: &'static str, kw: &str) -> Option<&'static crate::coverage::Construct> {
        self.known(ctx, kw).row
    }

    fn known(&mut self, ctx: &'static str, kw: &str) -> &mut Known {
        let h = self.hasher.hash_one((ctx, kw));
        let hasher = &self.hasher;
        self.table
            .entry(
                h,
                |k| k.ctx == ctx && &*k.kw == kw,
                |k| hasher.hash_one((k.ctx, &*k.kw)),
            )
            .or_insert_with(|| Known {
                ctx,
                kw: kw.into(),
                row: constructs::find(ctx, kw),
                introduced: introduced(ctx, kw),
                met: false,
            })
            .into_mut()
    }
}

/// How far behind the reader the text is given back to `release` ([`read_released`]).
const RELEASE_STEP: usize = 64 << 20;

struct Reader<'a> {
    sc: Scanner<'a>,
    src: &'a [u8],
    /// Takes back the text before a statement ([`read_released`]).
    release: Option<parallel::Release<'a>>,
    /// The text given back so far: `0..released`.
    released: usize,
    /// The least text given back at a time.
    step: usize,
    file: &'a str,
    diags: Vec<Diagnostic>,
    tally: Tally,
    folds: Folds,
    /// The declared version, when it is one of the checked versions.
    checked: Option<Spanned<Version>>,
    version_seen: bool,
    divider: Option<char>,
    busbits: Option<(char, char)>,
    design: Option<Spanned<String>>,
    dbu: Option<Spanned<u32>>,
    die: Option<Spanned<(Pt, Pt)>>,
    rows: Vec<Row>,
    tracks: Vec<Tracks>,
    components: Components,
    pins: Vec<Pin>,
    conns: Vec<NetConn>,
    nets: Option<Vec<Net>>,
    blockages: Vec<Blockage>,
    regions: Vec<Region>,
    groups: Vec<Group>,
    /// The chains of `SCANCHAINS`; `None` before the section.
    scan: Option<Vec<DefScanChain>>,
    scan_names: BTreeSet<String>,
    special: BTreeSet<(String, Option<i32>)>,
    special_wiring: Vec<crate::model::SpecialNet>,
    /// The numbers of the names of the encoded wiring.
    wire_names: crate::WireNames,
    /// The names of the wiring, each once.
    names: BTreeSet<crate::model::Name>,
    special_supplies: Vec<crate::model::SpecialSupply>,
    vias: Vec<crate::model::DefVia>,
    gcell_grid: Vec<Spanned<crate::model::GcellLine>>,
    nondefault_rules: Vec<crate::model::NonDefaultRule>,
    sections: BTreeSet<&'static str>,
    /// The Supported rows of the construct table that the text used, as (context, name).
    met: BTreeSet<(&'static str, &'static str)>,
    /// The constructs looked up so far ([`Reader::classify`]).
    classes: Classes,
    done: bool,
    /// The section another reader reads ([`parallel`]).
    jump: Option<parallel::Jump>,
    /// Set when the reading is not wanted any more.
    stop: Option<&'a std::sync::atomic::AtomicBool>,
    /// Whether the items of `NETS` are left for later ([`stream`]).
    defer_nets: bool,
    /// The items of `NETS` left for later, once the reader went past them.
    later: Option<stream::Later>,
    /// The components of the reader that a reader of a part of `NETS` reads for.
    outer: Option<&'a Components>,
    /// The folder for the special wiring of a large net ([`crate::SpillingWires`]).
    scratch: Option<&'a std::path::Path>,
    /// The threads that read the wiring of special nets ahead ([`parallel::Ahead`]).
    ahead: Option<parallel::Taker<'a>>,
    /// The text below which the items of `COMPONENTS` are read by this reader alone, not in
    /// parts on threads ([`parallel`]).
    parts_min: usize,
}

/// The parts of a pin while its option groups are read.
#[derive(Default)]
struct PinParts {
    net: Option<Spanned<NameBit>>,
    dir: Option<DefDir>,
    use_: Option<NetUse>,
    special: bool,
    ports: Vec<PortParts>,
}

/// The parts of one port of a pin while its option groups are read.
struct PortParts {
    shapes: Vec<(Spanned<String>, Pt, Pt)>,
    place: Option<Placement>,
    /// The placement status had no point (DEF 6.0): the shapes are absolute.
    pointless: bool,
    span: Span,
}

impl PortParts {
    fn new(span: Span) -> Self {
        Self {
            shapes: Vec::new(),
            place: None,
            pointless: false,
            span,
        }
    }
}

/// The parts of a blockage while its option groups are read.
struct BlockageParts {
    kind: DefBlockageKind,
    density: f64,
    shaped: bool,
    rects: Vec<(Pt, Pt)>,
}

/// What a classified construct is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Supported,
    Ignored,
    Error,
    Unknown,
}

impl<'a> Reader<'a> {
    fn new(src: &'a [u8], file: &'a str) -> Self {
        Self {
            sc: Scanner::new(src, file),
            src,
            release: None,
            released: 0,
            step: RELEASE_STEP,
            file,
            diags: Vec::new(),
            tally: Tally::new(),
            folds: Folds::default(),
            checked: None,
            version_seen: false,
            divider: None,
            busbits: None,
            design: None,
            dbu: None,
            die: None,
            rows: Vec::new(),
            tracks: Vec::new(),
            components: Components::default(),
            pins: Vec::new(),
            conns: Vec::new(),
            nets: None,
            blockages: Vec::new(),
            regions: Vec::new(),
            groups: Vec::new(),
            scan: None,
            scan_names: BTreeSet::new(),
            special: BTreeSet::new(),
            special_wiring: Vec::new(),
            wire_names: crate::WireNames::default(),
            names: BTreeSet::new(),
            special_supplies: Vec::new(),
            vias: Vec::new(),
            gcell_grid: Vec::new(),
            nondefault_rules: Vec::new(),
            sections: BTreeSet::new(),
            met: BTreeSet::new(),
            classes: Classes::default(),
            done: false,
            jump: None,
            stop: None,
            defer_nets: false,
            later: None,
            outer: None,
            scratch: None,
            ahead: None,
            parts_min: usize::MAX,
        }
    }

    fn report(&mut self, b: Bad) {
        self.diags
            .push(Diagnostic::new(b.code, b.why).at(b.span.loc(self.file)));
    }

    fn syntax(&mut self, why: impl Into<String>, span: Span) -> Halt {
        self.diags
            .push(Diagnostic::new(DEF0001, why).at(span.loc(self.file)));
        Halt
    }

    fn next(&mut self) -> Result<Option<Tok>, Halt> {
        self.sc.next_tok().map_err(|d| {
            self.diags.push(d);
            Halt
        })
    }

    fn peek(&mut self) -> Result<Option<Tok>, Halt> {
        self.sc.peek().map_err(|d| {
            self.diags.push(d);
            Halt
        })
    }

    fn word_is(&self, t: Tok, s: &str) -> bool {
        t.kind == Kind::Word && self.sc.bytes(t) == s.as_bytes()
    }

    fn run(&mut self) -> Flow {
        while !self.done {
            let Some(k) = self.next()? else {
                return Err(self.syntax("missing `END DESIGN`", Span::from_range(0, self.sc.len())));
            };
            if !self.jumped(k) {
                self.top(k)?;
            }
        }
        if let Some(t) = self.next()? {
            return Err(self.syntax("text after `END DESIGN`", t.span()));
        }
        Ok(())
    }

    // ----- classification -----

    fn version_check(&mut self, ctx: &str, kw: &str, span: Span) {
        self.version_within(ctx, kw, span, introduced(ctx, kw));
    }

    /// Checks the construct, which the versions `range` define, against the declared version.
    fn version_within(&mut self, ctx: &str, kw: &str, span: Span, range: Versions) {
        let Some(declared) = self.checked.as_ref().map(|v| v.value) else {
            return;
        };
        let Some((first, removed)) = range else {
            return;
        };
        if let Some((why, limit)) = crate::lefdef::outside(declared, first, removed) {
            self.folds.add(DEF0008, ctx, kw, span, || {
                format!(
                    "`{kw}` in `{ctx}` is {why} DEF {} but the file declares VERSION {}",
                    limit.as_str(),
                    declared.as_str()
                )
            });
        }
    }

    /// Looks the construct up, checks it against the declared version and records an ignored,
    /// rejected or unknown construct.
    fn classify(&mut self, ctx: &'static str, kw: &str, span: Span) -> Class {
        let (row, range, met) = self.classes.get(ctx, kw);
        self.version_within(ctx, kw, span, range);
        let Some(row) = row else {
            self.tally
                .unknown(DEF0004, ctx, &short(kw.as_bytes()), span);
            return Class::Unknown;
        };
        match row.support {
            Support::Supported => {
                if !met {
                    self.met.insert((row.context, row.name));
                }
                Class::Supported
            }
            Support::Ignored | Support::Warned => {
                self.tally.ignored(DEF0003, ctx, kw, span, row.note);
                Class::Ignored
            }
            Support::Error => {
                self.diags.push(
                    Diagnostic::new(DEF0002, format!("`{kw}` in `{ctx}`: {}", row.note))
                        .at(span.loc(self.file)),
                );
                Class::Error
            }
        }
    }

    /// Records that the text used the Supported row `name` of `ctx`.
    fn meet(&mut self, ctx: &'static str, name: &str) {
        if let Some(row) = constructs::find(ctx, name).filter(|r| r.support == Support::Supported) {
            self.met.insert((row.context, row.name));
        }
    }

    /// The keyword text of a token.
    fn kw(&self, t: Tok) -> String {
        short(self.sc.bytes(t))
    }

    fn default_note(&mut self, name: &'static str, span: Span, msg: String) {
        self.folds.add(DEF0013, "top", name, span, || msg);
    }

    // ----- statements -----

    /// Gives the text before `at`, which is read, back to `release` once there is a step of it.
    fn give_back(&mut self, at: usize) {
        if let Some(release) = self.release
            && at >= self.released + self.step
        {
            release(self.released..at);
            self.released = at;
        }
    }

    /// The tokens of a statement up to `;`.
    fn collect(&mut self, k: Tok) -> Result<(Vec<Tok>, Tok), Halt> {
        // The statements before this one are read: their text may go.
        self.give_back(k.start);
        let mut toks = Vec::new();
        loop {
            let t = self.stmt_tok(k)?;
            if t.kind == Kind::Semi {
                return Ok((toks, t));
            }
            toks.push(t);
        }
    }

    /// The next token of the statement `k`, its `;` included.
    fn stmt_tok(&mut self, k: Tok) -> Result<Tok, Halt> {
        match self.next()? {
            Some(t) if self.word_is(t, "-") => Err(self.syntax(
                format!("`{}` is missing its `;` before this token", self.kw(k)),
                t.span(),
            )),
            Some(t) => Ok(t),
            None => Err(self.unclosed(k)),
        }
    }

    fn unclosed(&mut self, k: Tok) -> Halt {
        self.syntax(
            "statement is not closed by `;`",
            Span::from_range(k.start, self.sc.len()),
        )
    }

    /// Skips the tokens of a statement up to `;`.
    fn skip_stmt(&mut self, k: Tok) -> Result<Tok, Halt> {
        loop {
            match self.next()? {
                Some(t) if t.kind == Kind::Semi => return Ok(t),
                Some(_) => {}
                None => return Err(self.unclosed(k)),
            }
        }
    }

    fn top(&mut self, k: Tok) -> Flow {
        let raw = self.sc.bytes(k);
        let word = std::str::from_utf8(raw)
            .ok()
            .filter(|_| k.kind == Kind::Word);
        let Some(kw) = word.map(str::to_owned) else {
            self.tally.unknown(DEF0004, "top", &short(raw), k.span());
            // A stray `;` or string is not a statement: the next one must still be read.
            if k.kind == Kind::Word {
                return self.skip_stmt(k).map(|_| ());
            }
            return Ok(());
        };
        if kw == "END" {
            return self.end_design(k);
        }
        let ctx = "top";
        match constructs::find(ctx, &kw).map(|r| r.support) {
            Some(Support::Supported) => {
                self.version_check(ctx, &kw, k.span());
                self.meet(ctx, &kw);
                match kw.as_str() {
                    "VERSION" => self.version_stmt(k),
                    "DIVIDERCHAR" => self.dividerchar(k),
                    "BUSBITCHARS" => self.busbitchars(k),
                    "DESIGN" => self.design_stmt(k),
                    "UNITS" => self.units(k),
                    "DIEAREA" => self.diearea(k),
                    "ROW" => self.row(k),
                    "TRACKS" => self.tracks_stmt(k),
                    "COMPONENTS" => self.section(k, "COMPONENTS", Self::component),
                    "PINS" => self.section(k, "PINS", Self::pin),
                    "NETS" => self.section(k, "NETS", Self::net),
                    "BLOCKAGES" => self.section(k, "BLOCKAGES", Self::blockage),
                    "REGIONS" => self.section(k, "REGIONS", Self::region),
                    "GROUPS" => self.section(k, "GROUPS", Self::group),
                    "VIAS" => self.section(k, "VIAS", Self::via_entry),
                    "SPECIALNETS" => self.section(k, "SPECIALNETS", Self::special_net),
                    "GCELLGRID" => self.gcellgrid(k),
                    "SCANCHAINS" => self.section(k, "SCANCHAINS", Self::scan_chain),
                    "NONDEFAULTRULES" => self.section(k, "NONDEFAULTRULES", Self::nondefault_rule),
                    _ => self.skip_stmt(k).map(|_| ()),
                }
            }
            Some(Support::Ignored | Support::Warned | Support::Error) => self.skipped(k, &kw),
            None => self.unknown_top(k),
        }
    }

    /// A top level construct that is ignored or rejected: skip its text.
    fn skipped(&mut self, k: Tok, kw: &str) -> Flow {
        let span = k.span();
        if kw == "&ALIAS" {
            self.classify("top", kw, span);
            return Err(Halt);
        }
        if SKIPPED_SECTIONS.contains(&kw) {
            self.version_check("top", kw, span);
            return self.skip_section(k, kw);
        }
        match kw {
            "BEGINEXT" => {
                self.classify("top", kw, span);
                if self.sc.skip_to_endext().is_none() {
                    return Err(self.syntax(
                        "`BEGINEXT` is missing its `ENDEXT`",
                        Span::from_range(k.start, self.sc.len()),
                    ));
                }
                Ok(())
            }
            "HISTORY" => {
                self.classify("top", kw, span);
                if self.sc.skip_to_semi().is_none() {
                    return Err(self.unclosed(k));
                }
                Ok(())
            }
            _ => {
                let semi = self.skip_stmt(k)?;
                self.classify("top", kw, Span::from_range(k.start, semi.end));
                Ok(())
            }
        }
    }

    /// An unknown keyword at the top level: a section `NAME n ;` is skipped up to its `END`.
    fn unknown_top(&mut self, k: Tok) -> Flow {
        let name = self.kw(k);
        let (toks, semi) = self.collect(k)?;
        self.classify("top", &name, Span::from_range(k.start, semi.end));
        let numeric = toks.len() == 1
            && toks[0].kind == Kind::Word
            && self.sc.bytes(toks[0]).iter().all(u8::is_ascii_digit);
        if numeric {
            self.skip_section_body(k, &name, &mut 0)?;
        }
        Ok(())
    }

    fn end_design(&mut self, k: Tok) -> Flow {
        match self.next()? {
            Some(t) if self.word_is(t, "DESIGN") => {
                self.done = true;
                Ok(())
            }
            Some(t) => Err(self.syntax(
                format!("`END {}` does not close an open section", self.kw(t)),
                Span::from_range(k.start, t.end),
            )),
            None => Err(self.syntax("`END` without a section name", k.span())),
        }
    }

    /// Skips tokens up to `END name`, counting the entries that start with `-`.
    fn skip_section_body(&mut self, k: Tok, name: &str, items: &mut u64) -> Flow {
        let mut at_start = true;
        let mut after_dash = false;
        loop {
            let Some(t) = self.next()? else {
                return Err(self.syntax(
                    format!("missing `END {name}`"),
                    Span::from_range(k.start, self.sc.len()),
                ));
            };
            if self.word_is(t, "END") && self.peek()?.is_some_and(|n| self.word_is(n, name)) {
                self.next()?;
                return Ok(());
            }
            if after_dash && name == "SPECIALNETS" && t.kind == Kind::Word {
                let bits = self.busbits.unwrap_or(crate::model::DEFAULT_BUSBITCHARS);
                if let Ok(n) = name_bit(self.sc.bytes(t), bits) {
                    self.special.insert((n.name, n.bit));
                }
            }
            after_dash = false;
            if at_start && self.word_is(t, "-") {
                *items += 1;
                after_dash = true;
            }
            at_start = t.kind == Kind::Semi;
        }
    }

    fn skip_section(&mut self, k: Tok, name: &str) -> Flow {
        let mut declared = None;
        let mut header = k.span();
        let count = self
            .peek()?
            .filter(|t| t.kind == Kind::Word && self.sc.bytes(*t).iter().all(u8::is_ascii_digit));
        if let Some(t) = count {
            self.next()?;
            declared = std::str::from_utf8(self.sc.bytes(t))
                .ok()
                .and_then(|s| s.parse::<u64>().ok());
            header = Span::from_range(k.start, t.end);
            if let Some(semi) = self.peek()?.filter(|s| s.kind == Kind::Semi) {
                self.next()?;
                header = Span::from_range(k.start, semi.end);
            }
        }
        let mut items = 0;
        self.skip_section_body(k, name, &mut items)?;
        let times = if UNDASHED_SECTIONS.contains(&name) {
            1
        } else {
            items
        };
        if let Some(row) = constructs::find("top", name) {
            for _ in 0..times {
                self.tally
                    .ignored(DEF0003, "top", row.name, k.span(), row.note);
            }
        }
        if !UNDASHED_SECTIONS.contains(&name) {
            self.count_check(name, declared, items, header);
        }
        Ok(())
    }

    fn count_check(&mut self, name: &str, declared: Option<u64>, items: u64, span: Span) {
        if let Some(n) = declared.filter(|n| *n != items) {
            self.diags.push(
                Diagnostic::new(
                    DEF0007,
                    format!("`{name}` declares {n} entries but has {items}"),
                )
                .at(span.loc(self.file)),
            );
        }
    }

    fn version_stmt(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let mut c = Cur::new(self.src, &toks, span);
        let r = (|| {
            let t = c.word("a version number")?;
            c.finish()?;
            Ok::<_, Bad>(t)
        })();
        match r {
            Ok(t) => {
                let text = String::from_utf8_lossy(c.text(t)).into_owned();
                if num::parse_f64(&text).is_none() {
                    self.report(bad(
                        format!(
                            "VERSION must be a number, found `{}`",
                            short(text.as_bytes())
                        ),
                        t.span(),
                    ));
                } else if self.version_seen {
                    self.report(dup("VERSION is given twice", span));
                } else {
                    self.version_seen = true;
                    match Version::parse(&text) {
                        Some(version) => self.set_version(version, span),
                        None => {
                            self.diags.push(
                                Diagnostic::new(
                                    DEF0011,
                                    format!(
                                        "VERSION {text} is not one of the checked versions (5.7, 5.8, 6.0); constructs are not checked against it"
                                    ),
                                )
                                .at(span.loc(self.file)),
                            );
                        }
                    }
                }
            }
            Err(b) => self.report(b),
        }
        Ok(())
    }

    fn set_version(&mut self, v: Version, span: Span) {
        self.checked = Some(Spanned { value: v, span });
    }

    fn dividerchar(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let mut c = Cur::new(self.src, &toks, span);
        let r = match c.next() {
            Some(t) if t.kind == Kind::Str => match unescape(c.text(t)).as_bytes() {
                [b] if b.is_ascii_graphic() => Ok(char::from(*b)),
                _ => Err(bad(
                    "DIVIDERCHAR must be one printable ASCII character",
                    t.span(),
                )),
            },
            _ => Err(bad("DIVIDERCHAR needs a quoted character", span)),
        }
        .and_then(|ch| c.finish().map(|()| ch));
        match r {
            Ok(ch) => self.divider = Some(ch),
            Err(b) => self.report(b),
        }
        Ok(())
    }

    fn busbitchars(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let mut cur = Cur::new(self.src, &toks, span);
        let r = match cur.next() {
            Some(t) if t.kind == Kind::Str => match unescape(cur.text(t)).as_bytes() {
                [open, close] if open.is_ascii_graphic() && close.is_ascii_graphic() => {
                    Ok((char::from(*open), char::from(*close)))
                }
                _ => Err(bad(
                    "BUSBITCHARS must be two printable ASCII characters",
                    t.span(),
                )),
            },
            _ => Err(bad("BUSBITCHARS needs a quoted pair of characters", span)),
        }
        .and_then(|p| cur.finish().map(|()| p));
        match r {
            Ok(p) => self.busbits = Some(p),
            Err(b) => self.report(b),
        }
        Ok(())
    }

    fn design_stmt(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let mut c = Cur::new(self.src, &toks, span);
        let r = c.name("a design name").and_then(|n| c.finish().map(|()| n));
        match r {
            Ok(n) if self.design.is_none() => {
                self.design = Some(Spanned {
                    value: n.value,
                    span,
                });
            }
            Ok(_) => self.report(dup("DESIGN is given twice", span)),
            Err(b) => self.report(b),
        }
        Ok(())
    }

    fn units(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let mut cur = Cur::new(self.src, &toks, span);
        let r = (|| {
            cur.expect("DISTANCE")?;
            cur.expect("MICRONS")?;
            let t = cur
                .next()
                .ok_or_else(|| bad("expected the database units", span))?;
            let text = cur.text(t);
            let value = std::str::from_utf8(text)
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|v| *v > 0)
                .ok_or_else(|| {
                    bad(
                        format!(
                            "database units per micron must be a positive integer, found `{}`",
                            short(text)
                        ),
                        t.span(),
                    )
                })?;
            cur.finish()?;
            Ok::<_, Bad>(value)
        })();
        match r {
            Ok(_) if self.dbu.is_some() => self.report(dup("UNITS is given twice", span)),
            Ok(value) => {
                self.meet("UNITS", "DISTANCE");
                self.meet("UNITS", "MICRONS");
                self.dbu = Some(Spanned { value, span });
            }
            Err(b) => self.report(b),
        }
        Ok(())
    }

    fn diearea(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let mut c = Cur::new(self.src, &toks, span);
        let r = (|| {
            let a = c.point()?;
            let b = c.point()?;
            if c.peek().is_none() {
                return Ok::<_, Bad>((a, b));
            }
            let mut pts = vec![a, b];
            while c.peek().is_some() && pts.len() <= 4 {
                pts.push(c.point()?);
            }
            // A polygon of four points that is a rectangle is that rectangle, with nothing lost.
            match rect_polygon(&pts) {
                Some(corners) if c.peek().is_none() => Ok(corners),
                _ => Err(unsupported(
                    "`DIEAREA` with more than two points that is not a rectangle (a polygon) is not supported",
                    span,
                )),
            }
        })();
        match r {
            Ok(_) if self.die.is_some() => self.report(dup("DIEAREA is given twice", span)),
            Ok(value) => self.die = Some(Spanned { value, span }),
            Err(b) => self.report(b),
        }
        Ok(())
    }

    fn row(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let (head, groups) = match split(self.src, &toks, &[]) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        let r = self.parse_row(&toks[..head], span);
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            self.classify("ROW", &kw, group_span(&toks, g));
        }
        match r {
            Ok(row) => self.rows.push(row),
            Err(b) => self.report(b),
        }
        Ok(())
    }

    fn parse_row(&mut self, toks: &[Tok], span: Span) -> Result<Row, Bad> {
        let mut c = Cur::new(self.src, toks, span);
        let name = c.name("a row name")?;
        let site = c.name("a site name")?;
        let x = c.int("a coordinate")?;
        let y = c.int("a coordinate")?;
        let orient = c.orient()?;
        let (mut do_x, mut do_y, mut step) = (1, 1, None);
        if c.at("DO") {
            c.next();
            do_x = c.uint("the site count")?;
            c.expect("BY")?;
            do_y = c.uint("the site count")?;
            self.meet("ROW", "DO");
            self.meet("ROW", "BY");
            if do_x == 0 || do_y == 0 {
                return Err(bad("the site counts of DO must be at least 1", span));
            }
            if c.at("STEP") {
                c.next();
                let sx = c.int("a step")?;
                let sy = c.int("a step")?;
                step = Some(Pt { x: sx, y: sy });
                self.meet("ROW", "STEP");
            }
        } else {
            self.folds.add(DEF0013, "ROW", "DO", span, || {
                "ROW without DO uses the published default of one site (LEF/DEF 5.8 p605)"
                    .to_owned()
            });
        }
        c.finish()?;
        Ok(Row {
            name,
            site,
            origin: Pt { x, y },
            orient,
            do_x,
            do_y,
            step,
        })
    }

    fn tracks_stmt(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        match self.parse_tracks(&toks, span) {
            Ok(t) => self.tracks.push(t),
            Err(b) => self.report(b),
        }
        Ok(())
    }

    fn parse_tracks(&mut self, toks: &[Tok], span: Span) -> Result<Tracks, Bad> {
        let mut c = Cur::new(self.src, toks, span);
        let d = c.word("`X` or `Y`")?;
        let dir = match c.text(d) {
            b"X" => {
                self.meet("TRACKS", "X");
                DefTrackDir::X
            }
            b"Y" => {
                self.meet("TRACKS", "Y");
                DefTrackDir::Y
            }
            other => {
                return Err(bad(
                    format!("expected `X` or `Y`, found `{}`", short(other)),
                    d.span(),
                ));
            }
        };
        let start = c.int("a coordinate")?;
        c.expect("DO")?;
        let count = c.uint("the track count")?;
        if count == 0 {
            return Err(bad(
                "the track count of DO must be at least 1 (LEF/DEF 5.8 p642)",
                span,
            ));
        }
        c.expect("STEP")?;
        let step = c.int("the track step")?;
        self.meet("TRACKS", "DO");
        self.meet("TRACKS", "STEP");
        let mut layers = Vec::new();
        let mut mask = None;
        let mut same_mask = false;
        while let Some(t) = c.next() {
            let kw = String::from_utf8_lossy(c.text(t)).into_owned();
            let at = c.span_from(t);
            match self.classify("TRACKS", &kw, at) {
                Class::Supported if kw == "MASK" => {
                    if mask.is_some() {
                        return Err(bad("`MASK` is given twice", t.span()));
                    }
                    let n = c.peek().map_or(span, Tok::span);
                    mask = Some(Spanned {
                        value: c.uint("a mask number")?,
                        span: n,
                    });
                    if let Some(s) = c.peek().filter(|&s| c.is(s, "SAMEMASK")) {
                        c.next();
                        let at = c.span_from(s);
                        self.classify("TRACKS", "SAMEMASK", at);
                        same_mask = true;
                    }
                }
                Class::Supported if kw == "SAMEMASK" => {
                    return Err(bad("`SAMEMASK` must follow `MASK maskNum`", t.span()));
                }
                Class::Supported => {
                    // `LAYER` takes the layer names up to the next option keyword.
                    while let Some(n) = c.peek() {
                        let w = String::from_utf8_lossy(c.text(n)).into_owned();
                        if constructs::find("TRACKS", &w).is_some() {
                            break;
                        }
                        layers.push(c.name("a layer name")?);
                    }
                }
                Class::Ignored | Class::Unknown | Class::Error => {
                    while let Some(n) = c.peek() {
                        let w = String::from_utf8_lossy(c.text(n)).into_owned();
                        if constructs::find("TRACKS", &w).is_some() {
                            break;
                        }
                        c.next();
                    }
                }
            }
        }
        Ok(Tracks {
            dir,
            start,
            count,
            step,
            mask,
            same_mask,
            layers,
        })
    }

    // ----- sections -----

    /// A section with a count, entries that start with `-`, and `END name`.
    fn section(&mut self, k: Tok, name: &'static str, item: fn(&mut Self, Tok) -> Flow) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let header = Span::from_range(k.start, semi.end);
        let declared = {
            let mut c = Cur::new(self.src, &toks, header);
            let r = c
                .next()
                .and_then(|t| std::str::from_utf8(c.text(t)).ok()?.parse::<u64>().ok());
            if r.is_none() || toks.len() != 1 {
                self.report(bad(
                    format!("`{name}` needs the number of entries before `;`"),
                    header,
                ));
            }
            r
        };
        if !self.sections.insert(name) {
            self.report(dup(format!("`{name}` is given twice"), header));
        }
        if name == "NETS" && self.nets.is_none() {
            self.nets = Some(Vec::new());
        }
        if name == "SCANCHAINS" {
            self.scan.get_or_insert_with(Vec::new);
        }
        if name == "COMPONENTS"
            && let Some(n) = declared
        {
            // As many as the count says, but no more than the rest of the file can hold: an
            // item takes at least `- a b ;` and a line end.
            let end = usize::try_from(header.end).unwrap_or(usize::MAX);
            let fit = self.sc.len().saturating_sub(end) / 8;
            self.components
                .reserve(usize::try_from(n).unwrap_or(usize::MAX).min(fit));
        }
        let mut items = 0_u64;
        let mut deferred = false;
        // Whether the items were read in parts ([`parallel`]).
        let mut parted = false;
        loop {
            let Some(t) = self.next()? else {
                return Err(self.syntax(
                    format!("missing `END {name}`"),
                    Span::from_range(k.start, self.sc.len()),
                ));
            };
            if self.word_is(t, "-") {
                if self
                    .stop
                    .is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed))
                {
                    return Err(Halt);
                }
                if items == 0
                    && !deferred
                    && name == "NETS"
                    && let Some(end) = self.defer(t, declared, header)
                {
                    deferred = true;
                    self.sc.seek(end);
                    continue;
                }
                if items == 0 && !parted && name == "COMPONENTS" && self.src.len() >= self.parts_min
                {
                    let (n, at) = self.components_in_parts(t.start);
                    parted = true;
                    items = n;
                    self.sc.seek(at);
                    continue;
                }
                items += 1;
                item(self, t)?;
            } else if self.word_is(t, "END") {
                match self.next()? {
                    Some(n) if self.word_is(n, name) => break,
                    Some(n) => {
                        return Err(self.syntax(
                            format!("`END {}` does not close `{name}`", self.kw(n)),
                            Span::from_range(t.start, n.end),
                        ));
                    }
                    None => return Err(self.syntax("`END` without a section name", t.span())),
                }
            } else {
                return Err(self.syntax(
                    format!("expected `-` or `END {name}`, found `{}`", self.kw(t)),
                    t.span(),
                ));
            }
        }
        if !deferred {
            self.count_check(name, declared, items, header);
        }
        Ok(())
    }

    /// Reports a bad entry.
    fn entry<T>(&mut self, r: Result<T, Bad>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(b) => {
                self.report(b);
                None
            }
        }
    }

    /// A placement status. Returns the placement and whether the text had a point. Only a
    /// pin may leave out the point and orientation (DEF 6.0); the shapes of such a pin are
    /// absolute and `pin` sets the location later.
    fn placement(kw: &str, c: &mut Cur<'_>, pin: bool) -> Result<(Placement, bool), Bad> {
        if kw == "UNPLACED" {
            c.finish()?;
            return Ok((Placement::Unplaced, true));
        }
        let (pt, orient, has_point) = if c.peek().is_none() && pin {
            (Pt::default(), DefOrient::N, false)
        } else {
            let pt = c.point()?;
            (pt, c.orient()?, true)
        };
        c.finish()?;
        let p = match kw {
            "PLACED" => Placement::Placed(pt, orient),
            "FIXED" => Placement::Fixed(pt, orient),
            _ => Placement::Cover(pt, orient),
        };
        Ok((p, has_point))
    }

    fn component(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let r = (|| {
            let mut c = Cur::new(src, &toks, span);
            let name = c.name("a component name")?;
            let master = c.name("a master name")?;
            let rest = &toks[c.i..];
            let (head, groups) = split(src, rest, &[])?;
            if head > 0 {
                return Err(bad(
                    format!("unexpected `{}`", short(c.text(rest[0]))),
                    rest[0].span(),
                ));
            }
            Ok((name, master, rest.to_vec(), groups))
        })();
        let Some((name, master, rest, groups)) = self.entry(r) else {
            return Ok(());
        };
        let mut place: Option<Placement> = None;
        let mut failed = false;
        for g in &groups {
            let kw = self.kw(rest[g.start]);
            let gspan = group_span(&rest, g);
            match self.classify("COMPONENTS", &kw, gspan) {
                Class::Supported => {
                    let mut c = Cur::new(src, &rest[g.range()], gspan);
                    let r = Self::placement(&kw, &mut c, false);
                    match self.entry(r) {
                        Some(_) if place.is_some() => {
                            self.report(dup("a component has one placement status", gspan));
                            failed = true;
                        }
                        Some((p, _)) => {
                            place = Some(p);
                        }
                        None => failed = true,
                    }
                }
                Class::Error => failed = true,
                _ => {}
            }
        }
        if !failed {
            let master = Spanned {
                value: self.intern(&master.value),
                span: master.span,
            };
            let name = Spanned {
                value: name.value.as_str(),
                span: name.span,
            };
            self.components
                .push(&name, &master, place.unwrap_or(Placement::Unplaced));
        }
        Ok(())
    }

    fn name_bit_of(&self, span: Span, raw: &[u8]) -> Result<Spanned<NameBit>, Bad> {
        let bits = self.busbits.unwrap_or(crate::model::DEFAULT_BUSBITCHARS);
        match name_bit(raw, bits) {
            Ok(value) => Ok(Spanned { value, span }),
            Err(()) => Err(bad("the bus bit does not fit 32 bits", span)),
        }
    }

    /// A name token as a name with a bus bit.
    fn bit_name(&self, c: &mut Cur<'_>, what: &str) -> Result<Spanned<NameBit>, Bad> {
        let t = c.word(what)?;
        self.name_bit_of(t.span(), c.text(t))
    }

    pub(super) fn use_value(c: &mut Cur<'_>, ctx: &str) -> Result<NetUse, Bad> {
        let t = c.word("a use")?;
        let text = String::from_utf8_lossy(c.text(t)).into_owned();
        if constructs::find(ctx, &text).is_none() {
            return Err(bad(
                format!("`{}` is not a use", short(text.as_bytes())),
                t.span(),
            ));
        }
        c.finish()?;
        Ok(match text.as_str() {
            "SIGNAL" => NetUse::Signal,
            "CLOCK" => NetUse::Clock,
            "GROUND" => NetUse::Ground,
            "POWER" => NetUse::Power,
            _ => NetUse::Other(text),
        })
    }

    fn pin(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let mut cur = Cur::new(src, &toks, span);
        let r = (|| {
            let n = cur.word("a pin name")?;
            let (head, groups) = split(src, &toks[1..], &[])?;
            if head > 0 {
                return Err(bad(
                    format!("unexpected `{}`", short(cur.text(toks[1]))),
                    toks[1].span(),
                ));
            }
            Ok((n, groups))
        })();
        let Some((n, groups)) = self.entry(r) else {
            return Ok(());
        };
        let rest = &toks[1..];
        let name = self.name_bit_of(n.span(), cur.text(n));
        let name = self.entry(name);
        let mut parts = PinParts::default();
        let mut failed = name.is_none();
        for g in &groups {
            let kw = self.kw(rest[g.start]);
            let gspan = group_span(rest, g);
            let ctx: &'static str = match kw.as_str() {
                // The first `PORT` is a clause of the pin, a later one follows the port before
                // it (LEF/DEF 6.0 p586).
                "PORT" if parts.ports.is_empty() => "PINS",
                "PORT" | "LAYER" | "POLYGON" | "VIA" | "PLACED" | "FIXED" | "COVER" => "PINS PORT",
                _ => "PINS",
            };
            if kw == "PORT" || (ctx == "PINS PORT" && parts.ports.is_empty()) {
                parts.ports.push(PortParts::new(gspan));
            }
            match self.classify(ctx, &kw, gspan) {
                Class::Error => failed = true,
                Class::Supported => {
                    let mut gc = Cur::new(src, &rest[g.range()], gspan);
                    if let Err(b) = self.pin_option(&kw, &mut gc, gspan, &mut parts) {
                        self.report(b);
                        failed = true;
                    }
                }
                _ => {}
            }
        }
        let Some(net) = parts.net else {
            if !failed {
                self.report(bad("a pin needs `+ NET`", span));
            }
            return Ok(());
        };
        let (false, Some(name)) = (failed, name) else {
            return Ok(());
        };
        let six = self
            .checked
            .as_ref()
            .is_some_and(|v| v.value >= Version::V6_0);
        let mut kept = Vec::with_capacity(parts.ports.len());
        for port in parts.ports {
            let mut shapes = port.shapes;
            let mut place = port.place.unwrap_or(Placement::Unplaced);
            // In DEF 6.0 every pin shape is absolute, also that of a port with no status.
            let six_unplaced = six
                && !port.pointless
                && !shapes.is_empty()
                && matches!(place, Placement::Unplaced);
            if six_unplaced {
                self.folds
                    .add(DEF0014, "PINS PORT", "LAYER", port.span, || {
                        "the shape of an unplaced DEF 6.0 pin is absolute, and the pin has no location, so only its size is kept"
                            .to_owned()
                    });
            }
            if (port.pointless || six_unplaced)
                && let Err(b) = Self::localize_port(&mut shapes, &mut place, port.span)
            {
                self.report(b);
                return Ok(());
            }
            kept.push(PinPort {
                shapes,
                place,
                span: port.span,
            });
        }
        self.pins.push(Pin {
            name,
            net,
            dir: parts.dir,
            use_: parts.use_,
            special: parts.special,
            ports: kept,
        });
        Ok(())
    }

    /// Gives a DEF 6.0 port (absolute shapes, status without a point) a location: the lower
    /// left corner of the bounding box of its shapes, with the shapes made relative to it.
    fn localize_port(
        shapes: &mut [(Spanned<String>, Pt, Pt)],
        place: &mut Placement,
        span: Span,
    ) -> Result<(), Bad> {
        let Some(origin) = shapes
            .iter()
            .flat_map(|(_, a, b)| [*a, *b])
            .reduce(|m, p| Pt {
                x: m.x.min(p.x),
                y: m.y.min(p.y),
            })
        else {
            return Err(bad(
                "a pin status without a point (DEF 6.0) needs a `LAYER` shape to place the pin",
                span,
            ));
        };
        let rel = |p: Pt| -> Result<Pt, Bad> {
            Ok(Pt {
                x: p.x
                    .checked_sub(origin.x)
                    .ok_or_else(|| bad("the pin shape is too large for 32 bits", span))?,
                y: p.y
                    .checked_sub(origin.y)
                    .ok_or_else(|| bad("the pin shape is too large for 32 bits", span))?,
            })
        };
        for (_, first, second) in shapes.iter_mut() {
            let (a, b) = (rel(*first)?, rel(*second)?);
            (*first, *second) = (a, b);
        }
        *place = match *place {
            Placement::Placed(_, o) => Placement::Placed(origin, o),
            Placement::Fixed(_, o) => Placement::Fixed(origin, o),
            Placement::Cover(_, o) => Placement::Cover(origin, o),
            Placement::Unplaced => Placement::Unplaced,
        };
        Ok(())
    }

    /// Warns when the form of a pin's status does not match the declared version: the form
    /// without a point is DEF 6.0, the form with a point is DEF 5.8 and older.
    fn pin_form(&mut self, kw: &str, has_point: bool, span: Span) {
        let Some(declared) = self.checked.as_ref().map(|v| v.value) else {
            return;
        };
        let six = declared >= Version::V6_0;
        if has_point == six {
            let (form, want) = if has_point {
                ("the DEF 5.8 form with a point", "5.8 and older")
            } else {
                ("the DEF 6.0 form without a point", "6.0")
            };
            self.folds
                .add(DEF0008, "PINS PORT", kw, span, || {
                    format!(
                        "`{kw}` in `PINS PORT` has {form}, which is for DEF {want}, but the file declares VERSION {}",
                        declared.as_str()
                    )
                });
        }
    }

    /// One supported option group of a pin.
    fn pin_option(
        &mut self,
        kw: &str,
        gc: &mut Cur<'_>,
        gspan: Span,
        parts: &mut PinParts,
    ) -> Result<(), Bad> {
        match kw {
            "NET" => {
                if parts.net.is_some() {
                    return Err(dup("a pin has one NET", gspan));
                }
                parts.net = Some(self.bit_name(gc, "a net name")?);
                gc.finish()?;
            }
            "SPECIAL" => {
                gc.finish()?;
                parts.special = true;
            }
            "DIRECTION" => {
                let t = gc.word("a direction")?;
                self.meet("PINS DIRECTION", &short(gc.text(t)));
                parts.dir = Some(match gc.text(t) {
                    b"INPUT" => DefDir::Input,
                    b"OUTPUT" => DefDir::Output,
                    b"INOUT" => DefDir::Inout,
                    b"FEEDTHRU" => DefDir::Feedthru,
                    other => {
                        return Err(bad(
                            format!("`{}` is not a direction", short(other)),
                            t.span(),
                        ));
                    }
                });
                gc.finish()?;
            }
            "USE" => parts.use_ = Some(Self::use_value(gc, "PINS USE")?),
            "PORT" => gc.finish()?,
            "LAYER" => {
                let shape = self.pin_layer(gc)?;
                // The caller opens a port before any shape or status.
                if let Some(port) = parts.ports.last_mut() {
                    port.shapes.push(shape);
                }
            }
            _ => {
                if parts.ports.last().is_some_and(|p| p.place.is_some()) {
                    return Err(dup("a pin port has one placement status", gspan));
                }
                let (p, has_point) = Self::placement(kw, gc, true)?;
                self.pin_form(kw, has_point, gspan);
                if let Some(port) = parts.ports.last_mut() {
                    port.place = Some(p);
                    port.pointless = !has_point;
                }
            }
        }
        Ok(())
    }

    /// `LAYER name [MASK n] [SPACING n | DESIGNRULEWIDTH n] [PROPERTY name value] pt pt`.
    fn pin_layer(&mut self, c: &mut Cur<'_>) -> Result<(Spanned<String>, Pt, Pt), Bad> {
        let layer = c.name("a layer name")?;
        while let Some(t) = c.peek() {
            if c.is(t, "(") {
                break;
            }
            c.next();
            let kw = String::from_utf8_lossy(c.text(t)).into_owned();
            let args = match kw.as_str() {
                "MASK" | "SPACING" | "DESIGNRULEWIDTH" => 1,
                _ => 0,
            };
            self.classify("PINS PORT", &kw, t.span());
            if kw == "PROPERTY" {
                // `PROPERTY propName propVal`: the value may be a quoted string.
                c.word("a property name")?;
                match c.next() {
                    Some(v) if !c.is(v, "(") && !c.is(v, ")") => {}
                    Some(v) => return Err(bad("expected a property value", v.span())),
                    None => return Err(bad("expected a property value", c.end_span())),
                }
                continue;
            }
            for _ in 0..args {
                c.word("a value")?;
            }
        }
        let a = c.point()?;
        let b = c.point()?;
        c.finish()?;
        Ok((layer, a, b))
    }

    fn net(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let (head, groups) = match split(src, &toks, &[]) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        let mut c = Cur::new(src, &toks[..head], span);
        let mut failed = false;
        let name = match c.word("a net name") {
            Ok(t) if c.is(t, "MUSTJOIN") => {
                self.classify("NETS", "MUSTJOIN", span);
                return Ok(());
            }
            Ok(t) => self.name_bit_of(t.span(), c.text(t)),
            Err(b) => Err(b),
        };
        let name = self.entry(name);
        failed |= name.is_none();
        let first_conn = self.conns.len();
        while c.peek().is_some() {
            let r = self.net_conn(&mut c);
            match self.entry(r) {
                Some(Some(conn)) => self.conns.push(conn),
                Some(None) | None => failed = true,
            }
        }
        let mut use_ = None;
        let mut wiring = Vec::new();
        let mut wires = crate::WiresBuilder::new();
        let mut ndr = None;
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            let gspan = group_span(&toks, g);
            let class = self.classify("NETS", &kw, gspan);
            match class {
                Class::Error => failed = true,
                Class::Supported if wiring::status_of(kw.as_bytes()).is_some() => {
                    let r = self.regular_wiring(&toks[g.start..g.end], gspan, &mut wiring);
                    failed |= !self.taken(r);
                    for w in wiring.drain(..) {
                        wires.push(&w, &mut self.wire_names);
                    }
                }
                Class::Supported if kw == "NONDEFAULTRULE" => {
                    let mut gc = Cur::new(src, &toks[g.range()], gspan);
                    let r = gc.name("a rule name").and_then(|n| gc.finish().map(|()| n));
                    match self.entry(r) {
                        Some(n) => ndr = Some(n),
                        None => failed = true,
                    }
                }
                Class::Supported => {
                    let mut gc = Cur::new(src, &toks[g.range()], gspan);
                    let r = Self::use_value(&mut gc, "NETS USE");
                    match self.entry(r) {
                        Some(u) if use_.is_none() => use_ = Some(u),
                        Some(_) => {
                            self.report(dup("a net has one USE", gspan));
                            failed = true;
                        }
                        None => failed = true,
                    }
                }
                _ => {}
            }
        }
        if let (false, Some(name), Some(nets)) = (failed, name, self.nets.as_mut()) {
            nets.push(Net {
                name,
                conns: first_conn..self.conns.len(),
                use_,
                special: false,
                wiring: wires.finish(),
                ndr,
            });
        } else {
            self.conns.truncate(first_conn);
        }
        Ok(())
    }

    /// Skips the rest of a connection after an error.
    pub(super) fn skip_to_close(c: &mut Cur<'_>) {
        while let Some(t) = c.next() {
            if c.is(t, ")") {
                break;
            }
        }
    }

    /// `( comp pin [+ SYNTHESIZED] )`, `( PIN pin )`. `Ok(None)` for a rejected connection.
    fn net_conn(&mut self, c: &mut Cur<'_>) -> Result<Option<NetConn>, Bad> {
        let open = c.expect("(")?;
        let first = c.word("a component name")?;
        let second = c.word("a pin name")?;
        let mut synthesized = None;
        let close = loop {
            match c.next() {
                Some(t) if c.is(t, ")") => break t,
                Some(t) if c.is(t, "+") && synthesized.is_none() => {
                    synthesized = Some(t);
                    if c.at(")") {
                        c.next();
                        return Err(bad("expected `SYNTHESIZED` after `+`", t.span()));
                    }
                    let w = c.word("`SYNTHESIZED`")?;
                    if !c.is(w, "SYNTHESIZED") {
                        Self::skip_to_close(c);
                        return Err(bad(
                            format!("expected `SYNTHESIZED`, found `{}`", short(c.text(w))),
                            w.span(),
                        ));
                    }
                }
                Some(t) => {
                    Self::skip_to_close(c);
                    return Err(bad(
                        format!("unexpected `{}` in a connection", short(c.text(t))),
                        t.span(),
                    ));
                }
                None => return Err(bad("a connection is missing its `)`", open.span())),
            }
        };
        let span = Span::from_range(open.start, close.end);
        if let Some(s) = synthesized {
            self.classify(
                "NETS",
                "SYNTHESIZED",
                Span::from_range(s.start, close.start),
            );
        }
        if c.is(first, "*") {
            self.classify("NETS", "(* pin)", span);
            return Ok(None);
        }
        if c.is(first, "PIN") {
            self.meet("NETS", "PIN");
            let v = self.name_bit_of(second.span(), c.text(second))?;
            return Ok(Some(NetConn::Pin(v)));
        }
        Ok(Some(NetConn::Comp {
            comp: Spanned {
                value: self.comp_of(&unescape(c.text(first))),
                span: first.span(),
            },
            pin: Spanned {
                value: self.intern(&unescape(c.text(second))),
                span: second.span(),
            },
        }))
    }

    /// The component named `name`: its number when `COMPONENTS` has declared it.
    fn comp_of(&self, name: &str) -> CompName {
        let components = self.outer.unwrap_or(&self.components);
        match components.find(name).and_then(|i| u32::try_from(i).ok()) {
            Some(i) => CompName::Declared(i),
            None => CompName::Other(std::sync::Arc::from(name)),
        }
    }

    /// The one shared text of a name of the wiring or of a pin of a connection.
    pub(crate) fn intern(&mut self, text: &str) -> crate::model::Name {
        if let Some(n) = self.names.get(text) {
            return std::sync::Arc::clone(n);
        }
        let n: crate::model::Name = std::sync::Arc::from(text);
        self.names.insert(std::sync::Arc::clone(&n));
        n
    }

    fn blockage(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let (head, groups) = match split(src, &toks, &["RECT", "POLYGON"]) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        let mut cur = Cur::new(src, &toks[..head], span);
        let (kind, layer) = match Self::blockage_head(&mut cur) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        self.meet(
            "BLOCKAGES",
            if kind == DefBlockageKind::Layer {
                "LAYER"
            } else {
                "PLACEMENT"
            },
        );
        let mut parts = BlockageParts {
            kind,
            density: 0.0,
            shaped: false,
            rects: Vec::new(),
        };
        let mut failed = false;
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            let gspan = group_span(&toks, g);
            let ctx = if kw == "PARTIAL" && parts.kind == DefBlockageKind::Layer {
                "BLOCKAGES LAYER"
            } else {
                "BLOCKAGES"
            };
            match self.classify(ctx, &kw, gspan) {
                Class::Error => failed = true,
                Class::Supported => {
                    let mut gc = Cur::new(src, &toks[g.range()], gspan);
                    if let Err(b) = self.blockage_option(&kw, &mut gc, gspan, &mut parts) {
                        self.report(b);
                        failed = true;
                    }
                }
                _ => {}
            }
        }
        if parts.rects.is_empty() && !failed {
            self.report(bad("a blockage needs at least one `RECT`", span));
            failed = true;
        }
        if !failed {
            self.blockages.push(Blockage {
                kind: parts.kind,
                layer,
                max_density: parts.density,
                rects: parts.rects,
                span,
            });
        }
        Ok(())
    }

    /// `LAYER name` or `PLACEMENT`.
    fn blockage_head(c: &mut Cur<'_>) -> Result<(DefBlockageKind, Option<Spanned<String>>), Bad> {
        let t = c.word("`LAYER` or `PLACEMENT`")?;
        let head = if c.is(t, "LAYER") {
            (DefBlockageKind::Layer, Some(c.name("a layer name")?))
        } else if c.is(t, "PLACEMENT") {
            (DefBlockageKind::Placement, None)
        } else {
            return Err(bad(
                format!(
                    "expected `LAYER` or `PLACEMENT`, found `{}`",
                    short(c.text(t))
                ),
                t.span(),
            ));
        };
        c.finish()?;
        Ok(head)
    }

    /// One supported option or shape group of a blockage.
    fn blockage_option(
        &mut self,
        kw: &str,
        gc: &mut Cur<'_>,
        gspan: Span,
        parts: &mut BlockageParts,
    ) -> Result<(), Bad> {
        if kw == "RECT" {
            let first = gc.point()?;
            let second = gc.point()?;
            gc.finish()?;
            parts.rects.push((first, second));
            return Ok(());
        }
        // `SOFT` and `PARTIAL`; the table has no other supported option.
        if parts.kind == DefBlockageKind::Layer {
            return Err(bad(
                "`SOFT` is only defined for a `PLACEMENT` blockage",
                gspan,
            ));
        }
        if parts.shaped {
            return Err(dup("a blockage has one of SOFT and PARTIAL", gspan));
        }
        parts.shaped = true;
        parts.kind = if kw == "SOFT" {
            DefBlockageKind::Soft
        } else {
            DefBlockageKind::Partial
        };
        if gc.peek().is_some() {
            parts.density = gc.float("a density")?;
            if !(0.0..=100.0).contains(&parts.density) {
                return Err(bad("a density must be between 0 and 100", gspan));
            }
        } else if kw == "PARTIAL" {
            return Err(bad("PARTIAL needs a density", gspan));
        } else if self
            .checked
            .as_ref()
            .is_some_and(|v| v.value >= Version::V6_0)
        {
            return Err(bad("SOFT needs a density in DEF 6.0", gspan));
        } else {
            // DEF 5.8 `SOFT` has no density: later phases may use all of the area.
            parts.density = 100.0;
        }
        // DEF 6.0: `PARTIAL density [NOFLOPS]`.
        if let Some(t) = gc.next() {
            let word = String::from_utf8_lossy(gc.text(t)).into_owned();
            self.classify("BLOCKAGES", &word, t.span());
            gc.finish()?;
        }
        Ok(())
    }

    fn region(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let (head, groups) = match split(src, &toks, &[]) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        let mut c = Cur::new(src, &toks[..head], span);
        let r = (|| {
            let name = c.name("a region name")?;
            let mut rects = Vec::new();
            while c.peek().is_some() {
                let a = c.point()?;
                let b = c.point()?;
                rects.push((a, b));
            }
            if rects.is_empty() {
                return Err(bad("a region needs at least one rectangle", span));
            }
            Ok((name, rects))
        })();
        let mut failed = false;
        let mut kind = None;
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            let gspan = group_span(&toks, g);
            match self.classify("REGIONS", &kw, gspan) {
                Class::Supported => {
                    let mut gc = Cur::new(src, &toks[g.range()], gspan);
                    let res = gc.word("`FENCE` or `GUIDE`").and_then(|t| {
                        self.meet("REGIONS TYPE", &short(gc.text(t)));
                        let k = match gc.text(t) {
                            b"FENCE" => DefRegionKind::Fence,
                            b"GUIDE" => DefRegionKind::Guide,
                            other => {
                                return Err(bad(
                                    format!("`{}` is not a region type", short(other)),
                                    t.span(),
                                ));
                            }
                        };
                        gc.finish()?;
                        Ok(k)
                    });
                    match self.entry(res) {
                        Some(k) => kind = Some(k),
                        None => failed = true,
                    }
                }
                Class::Error => failed = true,
                _ => {}
            }
        }
        let Some((name, rects)) = self.entry(r) else {
            return Ok(());
        };
        if kind.is_none() {
            self.folds.add(DEF0013, "REGIONS", "TYPE", span, || {
                "region without TYPE uses the published default (LEF/DEF 5.8 p604)".to_owned()
            });
        }
        if !failed {
            self.regions.push(Region {
                name,
                kind: kind.unwrap_or(DefRegionKind::Untyped),
                rects,
            });
        }
        Ok(())
    }

    fn group(&mut self, dash: Tok) -> Flow {
        let (toks, semi) = self.collect(dash)?;
        let span = Span::from_range(dash.start, semi.end);
        let src = self.src;
        let (head, groups) = match split(src, &toks, &[]) {
            Ok(x) => x,
            Err(b) => {
                self.report(b);
                return Ok(());
            }
        };
        let mut c = Cur::new(src, &toks[..head], span);
        let r = (|| {
            let name = c.name("a group name")?;
            let mut members = Vec::new();
            while c.peek().is_some() {
                members.push(c.raw_name("a component pattern")?);
            }
            Ok((name, members))
        })();
        let Some((name, mut members)) = self.entry(r) else {
            return Ok(());
        };
        if let Some(first) = members.first() {
            self.version_check("GROUPS", "compNamePattern", first.span);
            self.meet("GROUPS", "compNamePattern");
        }
        let mut region = None;
        let mut failed = false;
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            let gspan = group_span(&toks, g);
            match self.classify("GROUPS", &kw, gspan) {
                Class::Supported => {
                    let mut gc = Cur::new(src, &toks[g.range()], gspan);
                    if kw == "REGION" {
                        if gc.at("(") {
                            self.classify("GROUPS", "REGION rect", gspan);
                            failed = true;
                            continue;
                        }
                        let res = gc.name("a region name").and_then(|n| {
                            gc.finish()?;
                            Ok(n)
                        });
                        match self.entry(res) {
                            Some(n) => region = Some(n),
                            None => failed = true,
                        }
                    } else {
                        // DEF 6.0 `+ COMPONENTS comp ...`.
                        while gc.peek().is_some() {
                            match gc.raw_name("a component name") {
                                Ok(n) => members.push(n),
                                Err(b) => {
                                    self.report(b);
                                    failed = true;
                                    break;
                                }
                            }
                        }
                    }
                }
                Class::Error => failed = true,
                _ => {}
            }
        }
        if !failed {
            self.groups.push(Group {
                name,
                members,
                region,
            });
        }
        Ok(())
    }
}

/// The span of an option group, from its keyword to its last token.
fn group_span(toks: &[Tok], g: &Grp) -> Span {
    Span::from_range(toks[g.start].start, toks[g.end - 1].end)
}

/// Splits the tokens of an entry at its `+` markers, ignoring those inside parentheses. A word
/// in `also` at depth 0 starts a group without a `+`. Returns the number of tokens before the
/// first group and the groups.
fn split(src: &[u8], toks: &[Tok], also: &[&str]) -> Result<(usize, Vec<Grp>), Bad> {
    let word = |t: Tok| (t.kind == Kind::Word).then(|| &src[t.start..t.end]);
    let mut depth = 0_u32;
    let mut starts: Vec<usize> = Vec::new();
    let mut head = None;
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        match word(t) {
            Some(b"(") => depth += 1,
            Some(b")") => depth = depth.saturating_sub(1),
            Some(b"+") if depth == 0 => {
                head.get_or_insert(i);
                if toks.get(i + 1).is_none() || word(toks[i + 1]) == Some(b"+") {
                    return Err(bad("`+` needs a keyword", t.span()));
                }
                starts.push(i + 1);
                i += 1;
            }
            Some(w) if depth == 0 && also.iter().any(|a| a.as_bytes() == w) => {
                head.get_or_insert(i);
                starts.push(i);
            }
            _ => {}
        }
        i += 1;
    }
    let head = head.unwrap_or(toks.len());
    let groups = starts
        .iter()
        .enumerate()
        .map(|(n, &s)| {
            let next = starts.get(n + 1).copied().unwrap_or(toks.len());
            // The end excludes the `+` that starts the next group.
            let end = if next > s && word(toks[next - 1]) == Some(b"+") {
                next - 1
            } else {
                next
            };
            Grp { start: s, end }
        })
        .collect();
    Ok((head, groups))
}

/// Reads `src` as DEF. `file` names the input in diagnostics.
///
/// # Errors
///
/// All diagnostics, with at least one error, when the text breaks the syntax, uses a construct
/// that the reader cannot represent, or lacks `UNITS` or `DESIGN`.
pub fn read(src: &[u8], file: &str) -> ReadResult<Def> {
    read_with(src, file).0
}

/// The Supported rows of the construct table that a read used, as (context, name).
pub type Met = BTreeSet<(&'static str, &'static str)>;

/// Like [`read`], and tells `release` which text the reader has gone past (some megabytes at a
/// time; from more than one thread for a large file), for a caller that can drop it, such as
/// the pages of a memory map. The model owns all it keeps, so text after `release` is only
/// read again for the rare look back of a diagnostic, or when a large file is read again by one
/// reader.
///
/// # Errors
///
/// As [].
pub fn read_released(
    src: &[u8],
    file: &str,
    release: &(dyn Fn(std::ops::Range<usize>) + Sync),
) -> ReadResult<Def> {
    read_every(src, file, RELEASE_STEP, release)
}

/// [`read_released`] with text given back `step` bytes at a time at least.
fn read_every(
    src: &[u8],
    file: &str,
    step: usize,
    release: &(dyn Fn(std::ops::Range<usize>) + Sync),
) -> ReadResult<Def> {
    parallel::read(src, file, step, Some(release), parallel::MIN_LEN).0
}

/// Like [`read`], and also returns the Supported rows the text used.
pub fn read_with(src: &[u8], file: &str) -> (ReadResult<Def>, Met) {
    let (result, met, _) = parallel::read(src, file, RELEASE_STEP, None, parallel::MIN_LEN);
    (result, met)
}

/// Reads `src` with one reader that leaves nothing for later.
#[cfg(test)]
fn read_from<'a>(mut r: Reader<'a>, file: &'a str) -> (ReadResult<Def>, Met) {
    let halted = r.run().is_err();
    stream::collect(r, halted, file)
}

impl Reader<'_> {
    /// Records the orientations that rows, components and pins use.
    fn meet_orients(&mut self) {
        let name = |o: DefOrient| match o {
            DefOrient::N => "N",
            DefOrient::S => "S",
            DefOrient::E => "E",
            DefOrient::W => "W",
            DefOrient::Fn => "FN",
            DefOrient::Fs => "FS",
            DefOrient::Fe => "FE",
            DefOrient::Fw => "FW",
        };
        let place = |p: Placement| match p {
            Placement::Unplaced => None,
            Placement::Placed(_, o) | Placement::Fixed(_, o) | Placement::Cover(_, o) => Some(o),
        };
        let mut used: Vec<DefOrient> = self.rows.iter().map(|r| r.orient).collect();
        used.extend(self.components.iter().filter_map(|c| place(c.place)));
        used.extend(
            self.pins
                .iter()
                .flat_map(|p| &p.ports)
                .filter_map(|p| place(p.place)),
        );
        for o in used {
            self.meet("ORIENT", name(o));
        }
    }

    /// Checks what the file must have and builds the model.
    fn finish(&mut self, diags: &mut Vec<Diagnostic>) -> Option<Def> {
        let Some(design) = self.design.take() else {
            diags.push(
                Diagnostic::new(DEF0001, "the file has no `DESIGN` statement")
                    .at(Span::from_range(0, self.sc.len()).loc(self.file)),
            );
            return None;
        };
        let at = design.span.loc(self.file);
        if !self.version_seen {
            diags.push(
                Diagnostic::new(
                    DEF0009,
                    "no `VERSION` statement; constructs are not checked against a version",
                )
                .at(at.clone()),
            );
        }
        if self.dbu.is_none() {
            diags.push(
                Diagnostic::new(DEF0010, "no `UNITS DISTANCE MICRONS` statement").at(at.clone()),
            );
        }
        if self.divider.is_none() {
            self.default_note(
                "DIVIDERCHAR",
                design.span,
                "no DIVIDERCHAR statement; the published default `/` is used (LEF/DEF 5.8 p535)"
                    .to_owned(),
            );
        }
        if self.busbits.is_none() {
            self.default_note(
                "BUSBITCHARS",
                design.span,
                "no BUSBITCHARS statement; the published default `[]` is used (LEF/DEF 5.8 p535)"
                    .to_owned(),
            );
        }
        let mut def = Def::new(design, self.file);
        def.bytes = self.sc.len() as u64;
        self.meet_orients();
        def.version.clone_from(&self.checked);
        def.divider = self.divider.unwrap_or(crate::model::DEFAULT_DIVIDERCHAR);
        def.busbits = self.busbits.unwrap_or(crate::model::DEFAULT_BUSBITCHARS);
        def.dbu = self.dbu.take();
        def.die = self.die.take();
        def.rows = std::mem::take(&mut self.rows);
        def.tracks = std::mem::take(&mut self.tracks);
        self.components.shrink();
        def.components = std::mem::take(&mut self.components);
        def.pins = std::mem::take(&mut self.pins);
        def.nets = self.nets.take();
        self.conns.shrink_to_fit();
        def.conns = std::mem::take(&mut self.conns);
        for net in def.nets.iter_mut().flatten() {
            net.special = self
                .special
                .contains(&(net.name.value.name.clone(), net.name.value.bit));
        }
        def.special_nets = std::mem::take(&mut self.special)
            .into_iter()
            .map(|(name, bit)| NameBit { name, bit })
            .collect();
        def.special_wiring = std::mem::take(&mut self.special_wiring);
        def.wire_names = self.wire_names.list().to_vec();
        def.special_supplies = std::mem::take(&mut self.special_supplies);
        def.vias = std::mem::take(&mut self.vias);
        def.gcell_grid = std::mem::take(&mut self.gcell_grid);
        def.nondefault_rules = std::mem::take(&mut self.nondefault_rules);
        def.blockages = std::mem::take(&mut self.blockages);
        def.regions = std::mem::take(&mut self.regions);
        def.groups = std::mem::take(&mut self.groups);
        def.scan_chains = self.scan.take().map(|chains| ScanChains { chains });
        Some(def)
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Location, Severity};

    use super::*;
    use crate::codes::{
        DEF0001, DEF0002, DEF0003, DEF0004, DEF0005, DEF0007, DEF0008, DEF0011, DEF0012, DEF0013,
    };
    use crate::constructs::CONSTRUCTS;
    use craft_core::mask::Mask;

    use crate::model::{Wire, WireItem, WireStatus};

    const HEAD: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\n";

    fn def(body: &str) -> String {
        format!("{HEAD}{body}END DESIGN\n")
    }

    fn ok(src: &str) -> (Def, Vec<Diagnostic>) {
        read(src.as_bytes(), "t.def").unwrap_or_else(|d| panic!("{d:#?}"))
    }

    fn err(src: &str) -> Vec<Diagnostic> {
        match read(src.as_bytes(), "t.def") {
            Ok((_, d)) => panic!("expected errors, got {d:#?}"),
            Err(d) => d,
        }
    }

    fn with_code<'d>(d: &'d [Diagnostic], code: &Code) -> Vec<&'d Diagnostic> {
        d.iter().filter(|x| x.code() == *code).collect()
    }

    fn span_of(d: &Diagnostic) -> (usize, usize) {
        match &d.locations[0] {
            Location::Span { start, end, .. } => (
                craft_api::diag::text_index(*start),
                craft_api::diag::text_index(*end),
            ),
            Location::Object { .. } => panic!("not a span"),
        }
    }

    fn text<'s>(src: &'s str, d: &Diagnostic) -> &'s str {
        let (a, b) = span_of(d);
        &src[a..b]
    }

    /// The status of the first port of a pin, or `Unplaced` for a pin without ports.
    fn place(p: &Pin) -> Placement {
        p.ports.first().map_or(Placement::Unplaced, |q| q.place)
    }

    /// The first shape of the first port of a pin.
    fn shape(p: &Pin) -> Option<(Spanned<String>, Pt, Pt)> {
        p.ports.first().and_then(|q| q.shapes.first().cloned())
    }

    /// The shapes of every port of a pin as (layer, corners), and the status of each port.
    #[allow(
        clippy::type_complexity,
        reason = "a test view of the model, one tuple per port"
    )]
    fn ports_of(p: &Pin) -> Vec<(Vec<(&str, (i32, i32), (i32, i32))>, Placement)> {
        p.ports
            .iter()
            .map(|q| {
                let shapes = q
                    .shapes
                    .iter()
                    .map(|(l, a, b)| (l.value.as_str(), (a.x, a.y), (b.x, b.y)))
                    .collect();
                (shapes, q.place)
            })
            .collect()
    }

    fn folded(d: &[Diagnostic], code: &Code, construct: &str) -> u64 {
        let rows: Vec<_> = d
            .iter()
            .filter(|x| x.code() == *code && x.payload["construct"] == construct)
            .collect();
        assert_eq!(rows.len(), 1, "{construct}: {d:#?}");
        rows[0].payload["count"].as_u64().unwrap_or(0)
    }

    const FULL: &str = "
DIEAREA ( 0 0 ) ( 20000 10000 ) ;
ROW row0 unit 0 0 N DO 10 BY 1 STEP 460 0 ;
ROW row1 unit 0 2720 FS DO 1 BY 4 ;
TRACKS X 230 DO 40 STEP 460 LAYER met1 met2 ;
TRACKS Y 170 DO 30 STEP 340 LAYER met1 ;
COMPONENTS 4 ;
 - u1 BUF + PLACED ( 1000 2000 ) N ;
 - u2 BUF + FIXED ( 3000 2000 ) FS ;
 - u3 BUF + COVER ( 0 0 ) E ;
 - u4 BUF + UNPLACED ;
END COMPONENTS
PINS 2 ;
 - a + NET n1 + DIRECTION INPUT + USE SIGNAL + LAYER met2 ( 0 0 ) ( 100 100 ) + PLACED ( 500 0 ) N ;
 - vdd + NET vdd + SPECIAL + DIRECTION INOUT + USE POWER + FIXED ( 0 0 ) N ;
END PINS
NETS 2 ;
 - n1 ( PIN a ) ( u1 A ) + USE SIGNAL ;
 - n2 ( u1 Y ) ( u2 A ) ( u3 A ) + USE CLOCK ;
END NETS
BLOCKAGES 4 ;
 - LAYER met1 RECT ( 0 0 ) ( 10 10 ) ;
 - PLACEMENT + SOFT RECT ( 0 0 ) ( 10 10 ) RECT ( 20 20 ) ( 30 30 ) ;
 - PLACEMENT + PARTIAL 60 RECT ( 0 0 ) ( 5 5 ) ;
 - PLACEMENT RECT ( 1 1 ) ( 2 2 ) ;
END BLOCKAGES
REGIONS 2 ;
 - r1 ( 0 0 ) ( 100 100 ) + TYPE FENCE ;
 - r2 ( 0 0 ) ( 100 100 ) ( 200 200 ) ( 300 300 ) + TYPE GUIDE ;
END REGIONS
GROUPS 1 ;
 - g1 u1 u2* + REGION r1 ;
END GROUPS
";

    #[test]
    fn track_masks_are_read() {
        let (d, diags) = ok(&def(
            "TRACKS X 0 DO 3 STEP 5 LAYER M1 ;\nTRACKS X 0 DO 3 STEP 5 MASK 2 LAYER M1 ;\nTRACKS Y 0 DO 3 STEP 5 MASK 3 SAMEMASK LAYER M1 M2 ;\nTRACKS Y 0 DO 3 STEP 5 MASK 0 LAYER M1 ;\n",
        ));
        assert!(diags.is_empty(), "{diags:#?}");
        let got: Vec<(Option<u32>, bool, usize)> = d
            .tracks
            .iter()
            .map(|t| {
                (
                    t.mask.as_ref().map(|m| m.value),
                    t.same_mask,
                    t.layers.len(),
                )
            })
            .collect();
        // The mask count is the loader's to check, 0 included.
        assert_eq!(
            got,
            [
                (None, false, 1),
                (Some(2), false, 1),
                (Some(3), true, 2),
                (Some(0), false, 1)
            ]
        );
    }

    #[test]
    fn a_track_mask_out_of_its_place_is_an_error() {
        for (rest, why) in [
            ("SAMEMASK LAYER M1", "`SAMEMASK` must follow `MASK maskNum`"),
            (
                "MASK 1 LAYER M1 SAMEMASK",
                "`SAMEMASK` must follow `MASK maskNum`",
            ),
            ("MASK 1 MASK 2 LAYER M1", "`MASK` is given twice"),
        ] {
            let d = err(&def(&format!("TRACKS X 0 DO 3 STEP 5 {rest} ;\n")));
            let e = with_code(&d, &DEF0005);
            assert_eq!(e.len(), 1, "{rest}: {d:#?}");
            assert_eq!(e[0].message, why, "{rest}");
        }
        for rest in ["MASK -1 LAYER M1", "MASK LAYER M1"] {
            let d = err(&def(&format!("TRACKS X 0 DO 3 STEP 5 {rest} ;\n")));
            assert_eq!(with_code(&d, &DEF0005).len(), 1, "{rest}: {d:#?}");
        }
    }

    /// `MASK` and `SAMEMASK` of `TRACKS` are new in 5.8.
    #[test]
    fn track_masks_in_a_5_7_file_are_a_warning() {
        let src = def("TRACKS X 0 DO 3 STEP 5 MASK 1 SAMEMASK LAYER M1 ;\n")
            .replace("VERSION 5.8", "VERSION 5.7");
        let (d, diags) = ok(&src);
        assert!(d.tracks[0].same_mask);
        assert_eq!(folded(&diags, &DEF0008, "MASK"), 1);
        assert_eq!(folded(&diags, &DEF0008, "SAMEMASK"), 1);
    }

    #[test]
    fn reads_every_supported_section() {
        let (d, diags) = ok(&def(FULL));
        assert_eq!(d.version.map(|v| v.value), Some(Version::V5_8));
        assert_eq!((d.divider, d.busbits), ('/', ('[', ']')));
        assert_eq!(d.design.value, "top");
        assert_eq!(d.dbu.map(|v| v.value), Some(1000));
        assert_eq!(
            d.die.map(|v| v.value),
            Some((Pt { x: 0, y: 0 }, Pt { x: 20000, y: 10000 }))
        );
        assert_eq!(d.rows.len(), 2);
        assert_eq!(d.rows[0].name.value, "row0");
        assert_eq!(d.rows[0].site.value, "unit");
        assert_eq!((d.rows[0].do_x, d.rows[0].do_y), (10, 1));
        assert_eq!(d.rows[0].step, Some(Pt { x: 460, y: 0 }));
        assert_eq!(d.rows[1].orient, DefOrient::Fs);
        assert_eq!(
            (d.rows[1].do_x, d.rows[1].do_y, d.rows[1].step),
            (1, 4, None)
        );
        assert_eq!(d.tracks.len(), 2);
        assert_eq!(d.tracks[0].dir, DefTrackDir::X);
        assert_eq!(
            (d.tracks[0].start, d.tracks[0].count, d.tracks[0].step),
            (230, 40, 460)
        );
        let layers: Vec<_> = d.tracks[0]
            .layers
            .iter()
            .map(|l| l.value.as_str())
            .collect();
        assert_eq!(layers, ["met1", "met2"]);
        let pl: Vec<_> = d.components.iter().map(|c| c.place).collect();
        assert_eq!(
            pl,
            [
                Placement::Placed(Pt { x: 1000, y: 2000 }, DefOrient::N),
                Placement::Fixed(Pt { x: 3000, y: 2000 }, DefOrient::Fs),
                Placement::Cover(Pt { x: 0, y: 0 }, DefOrient::E),
                Placement::Unplaced,
            ]
        );
        assert_eq!(d.components.get(0).unwrap().master.value, "BUF");
        assert_eq!(d.pins.len(), 2);
        let pin_a = &d.pins[0];
        assert_eq!(pin_a.name.value.name, "a");
        assert_eq!(pin_a.net.value.name, "n1");
        assert_eq!(
            (pin_a.dir, pin_a.use_.clone(), pin_a.special),
            (Some(DefDir::Input), Some(NetUse::Signal), false)
        );
        let (layer, p0, p1) = shape(pin_a).unwrap();
        assert_eq!(
            (layer.value.as_str(), p0, p1),
            ("met2", Pt { x: 0, y: 0 }, Pt { x: 100, y: 100 })
        );
        assert_eq!(
            place(pin_a),
            Placement::Placed(Pt { x: 500, y: 0 }, DefOrient::N)
        );
        assert!(d.pins[1].special);
        assert_eq!(d.pins[1].use_, Some(NetUse::Power));
        assert_eq!(shape(&d.pins[1]), None);
        assert!(
            diags.iter().all(|x| x.severity() != Severity::Error),
            "{diags:#?}"
        );
    }

    #[test]
    fn the_text_given_back_is_read_already_and_the_model_is_the_same() {
        let text = def(FULL);
        let src = text.as_bytes();
        let given = std::sync::Mutex::new(Vec::new());
        let read = read_every(src, "t.def", 1, &|r| {
            given
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(r);
        })
        .unwrap();
        assert_eq!(read, ok(&text));
        let given = given
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(given.len() > 3, "{given:?}");
        // From the start without a gap. The scan past the items of `NETS` gives their text back
        // as it goes, and a batch again once it has read them, after the text that follows.
        let mut given = given;
        given.sort_by_key(|r| r.start);
        let mut at = 0;
        for r in &given {
            assert!(r.start <= at, "{r:?} after {at}");
            assert!(r.end > r.start && r.end < src.len());
            at = at.max(r.end);
        }
        // With the step of a large file, a small one gives nothing back.
        let none = std::sync::atomic::AtomicUsize::new(0);
        read_released(src, "t.def", &|_| {
            none.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        })
        .unwrap();
        assert_eq!(none.into_inner(), 0);
    }

    #[test]
    fn the_pins_of_connections_share_one_text_per_name() {
        let (d, _) = ok(&def(FULL));
        let pins: Vec<&crate::model::Name> = d
            .nets
            .iter()
            .flatten()
            .flat_map(|n| d.conns_of(n))
            .filter_map(|c| match c {
                NetConn::Comp { pin, .. } => Some(&pin.value),
                NetConn::Pin(_) => None,
            })
            .collect();
        assert!(pins.len() >= 2, "{pins:?}");
        for a in &pins {
            for b in &pins {
                assert_eq!(a == b, std::sync::Arc::ptr_eq(a, b), "{a} {b}");
            }
        }
    }

    #[test]
    fn reads_nets_blockages_regions_and_groups() {
        let (d, _) = ok(&def(FULL));
        let nets = d.nets.clone().unwrap();
        assert_eq!(nets.len(), 2);
        assert_eq!(nets[0].conns.len(), 2);
        assert!(matches!(&d.conns[nets[0].conns.start], NetConn::Pin(p) if p.value.name == "a"));
        assert!(
            matches!(&d.conns[nets[0].conns.start + 1], NetConn::Comp { comp, pin } if d.comp_name(&comp.value) == "u1" && &*pin.value == "A")
        );
        assert_eq!(nets[1].use_, Some(NetUse::Clock));
        let blocks: Vec<_> = d
            .blockages
            .iter()
            .map(|b| {
                (
                    b.kind,
                    b.layer.as_ref().map(|l| l.value.clone()),
                    b.max_density,
                    b.rects.len(),
                )
            })
            .collect();
        assert_eq!(
            blocks,
            [
                (DefBlockageKind::Layer, Some("met1".to_owned()), 0.0, 1),
                (DefBlockageKind::Soft, None, 100.0, 2),
                (DefBlockageKind::Partial, None, 60.0, 1),
                (DefBlockageKind::Placement, None, 0.0, 1),
            ]
        );
        assert_eq!(d.regions[0].kind, DefRegionKind::Fence);
        assert_eq!(d.regions[1].kind, DefRegionKind::Guide);
        assert_eq!(d.regions[1].rects.len(), 2);
        assert_eq!(d.groups[0].name.value, "g1");
        let members: Vec<_> = d.groups[0]
            .members
            .iter()
            .map(|m| m.value.as_str())
            .collect();
        assert_eq!(members, ["u1", "u2*"]);
        assert_eq!(
            d.groups[0].region.as_ref().map(|r| r.value.as_str()),
            Some("r1")
        );
    }

    #[test]
    fn no_nets_section_is_none() {
        let (d, _) = ok(&def(""));
        assert!(d.nets.is_none());
        let (d, _) = ok(&def("NETS 0 ;\nEND NETS\n"));
        assert_eq!(d.nets.map(|n| n.len()), Some(0));
    }

    /// A Verilog range such as `[0:-1]` has the bit -1, and a DEF net of it is `n[-1]`: the
    /// bit takes an optional minus sign.
    #[test]
    fn a_negative_bus_bit_is_a_bit() {
        let (d, _) = ok(&def(
            "NETS 4 ;\n - a[-1] ( PIN a[-1] ) ;\n - b[-] ;\n - c[--1] ;\n - d[-0] ;\nEND NETS\n",
        ));
        let n = d.nets.unwrap();
        assert_eq!(
            (n[0].name.value.name.as_str(), n[0].name.value.bit),
            ("a", Some(-1))
        );
        assert!(
            matches!(&d.conns[n[0].conns.start], NetConn::Pin(p) if p.value.name == "a" && p.value.bit == Some(-1))
        );
        // A sign without digits, or two signs, is part of the name; so is `-0`.
        assert_eq!(
            (n[1].name.value.name.as_str(), n[1].name.value.bit),
            ("b[-]", None)
        );
        assert_eq!(
            (n[2].name.value.name.as_str(), n[2].name.value.bit),
            ("c[--1]", None)
        );
        assert_eq!(
            (n[3].name.value.name.as_str(), n[3].name.value.bit),
            ("d[-0]", None)
        );
    }

    /// A bit has one written form: `e[03]` and `f[-01]` are scalar names, `g[0]` and `h[10]`
    /// are bits.
    #[test]
    fn a_bus_bit_with_a_leading_zero_is_a_name() {
        let (d, _) = ok(&def(
            "NETS 4 ;\n - e[03] ;\n - f[-01] ;\n - g[0] ;\n - h[10] ;\nEND NETS\n",
        ));
        let got: Vec<(String, Option<i32>)> = d
            .nets
            .unwrap()
            .iter()
            .map(|n| (n.name.value.name.clone(), n.name.value.bit))
            .collect();
        assert_eq!(
            got,
            [
                ("e[03]".to_owned(), None),
                ("f[-01]".to_owned(), None),
                ("g".to_owned(), Some(0)),
                ("h".to_owned(), Some(10)),
            ]
        );
    }

    #[test]
    fn bus_bits_and_escapes() {
        let src = def(
            "NETS 4 ;\n - a[0] ( PIN a[0] ) ;\n - a\\[0\\] ;\n - b[1] ;\n - c[2147483648] ;\nEND NETS\n",
        );
        let e = err(&src);
        // The last net has a bit that does not fit 32 bits.
        assert_eq!(with_code(&e, &DEF0005).len(), 1, "{e:#?}");
        let src = def("NETS 3 ;\n - a[0] ( PIN a[0] ) ;\n - a\\[0\\] ;\n - [3] ;\nEND NETS\n");
        let (d, _) = ok(&src);
        let n = d.nets.unwrap();
        assert_eq!(
            (n[0].name.value.name.as_str(), n[0].name.value.bit),
            ("a", Some(0))
        );
        assert!(
            matches!(&d.conns[n[0].conns.start], NetConn::Pin(p) if p.value.name == "a" && p.value.bit == Some(0))
        );
        assert_eq!(
            (n[1].name.value.name.as_str(), n[1].name.value.bit),
            ("a[0]", None)
        );
        assert_eq!(
            (n[2].name.value.name.as_str(), n[2].name.value.bit),
            ("[3]", None)
        );
        let src = "VERSION 5.8 ;\nBUSBITCHARS \"<>\" ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nNETS 2 ;\n - a<1> ;\n - a[1] ;\nEND NETS\nEND DESIGN\n";
        let (d, _) = ok(src);
        assert_eq!(d.busbits, ('<', '>'));
        let n = d.nets.unwrap();
        assert_eq!(
            (n[0].name.value.name.as_str(), n[0].name.value.bit),
            ("a", Some(1))
        );
        assert_eq!(
            (n[1].name.value.name.as_str(), n[1].name.value.bit),
            ("a[1]", None)
        );
        // Component names never have a bit; pin names do.
        let src = def(
            "COMPONENTS 1 ;\n - u[1] BUF ;\nEND COMPONENTS\nPINS 1 ;\n - p[2] + NET n ;\nEND PINS\n",
        );
        let (d, _) = ok(&src);
        assert_eq!(d.components.get(0).unwrap().name.value, "u[1]");
        assert_eq!(
            (d.pins[0].name.value.name.as_str(), d.pins[0].name.value.bit),
            ("p", Some(2))
        );
    }

    #[test]
    fn defaults_noted() {
        let src = "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nEND DESIGN\n";
        let (d, diags) = ok(src);
        assert_eq!((d.divider, d.busbits), ('/', ('[', ']')));
        assert_eq!(folded(&diags, &DEF0013, "DIVIDERCHAR"), 1);
        assert_eq!(folded(&diags, &DEF0013, "BUSBITCHARS"), 1);
        let n = diags
            .iter()
            .find(|x| x.payload["construct"] == "DIVIDERCHAR")
            .unwrap();
        assert!(
            n.message.contains("`/`") && n.message.contains("p535"),
            "{}",
            n.message
        );
        let n = diags
            .iter()
            .find(|x| x.payload["construct"] == "BUSBITCHARS")
            .unwrap();
        assert!(
            n.message.contains("`[]`") && n.message.contains("p535"),
            "{}",
            n.message
        );
        // A row without DO and a region without TYPE use published defaults too.
        let (d, diags) = ok(&def(
            "ROW r unit 0 0 N ;\nREGIONS 1 ;\n - r ( 0 0 ) ( 1 1 ) ;\nEND REGIONS\n",
        ));
        assert_eq!((d.rows[0].do_x, d.rows[0].do_y), (1, 1));
        assert_eq!(d.regions[0].kind, DefRegionKind::Untyped);
        assert_eq!(folded(&diags, &DEF0013, "DO"), 1);
        assert_eq!(folded(&diags, &DEF0013, "TYPE"), 1);
    }

    #[test]
    fn missing_version_warns() {
        let src = "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nEND DESIGN\n";
        let (d, diags) = ok(src);
        assert!(d.version.is_none());
        let w = with_code(&diags, &crate::codes::DEF0009);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].severity(), Severity::Warning);
        // No version checks without a version.
        let src =
            "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTMASKSHIFT M1 ;\nEND DESIGN\n";
        let (_, diags) = ok(src);
        assert_eq!(with_code(&diags, &DEF0008).len(), 0);
    }

    #[test]
    fn missing_units() {
        let src = "VERSION 5.8 ;\nDESIGN t ;\nEND DESIGN\n";
        let e = err(src);
        let d = with_code(&e, &crate::codes::DEF0010);
        assert_eq!(d.len(), 1);
        assert_eq!(text(src, d[0]), "DESIGN t ;");
    }

    #[test]
    fn version_checks() {
        let src = "VERSION 5.7 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTMASKSHIFT M1 ;\nCOMPONENTS 1 ;\n - u BUF + MASKSHIFT 1 ;\nEND COMPONENTS\nEND DESIGN\n";
        let (_, diags) = ok(src);
        let w = with_code(&diags, &DEF0008);
        assert_eq!(w.len(), 2, "{diags:#?}");
        assert!(
            w.iter()
                .all(|x| x.message.contains("5.8") && x.message.contains("5.7"))
        );
        assert!(w.iter().all(|x| x.severity() == Severity::Warning));
        // A 5.8 file is fine with them; a 6.0 file may not use what 6.0 removed.
        let ok58 = src.replace("5.7", "5.8");
        assert_eq!(with_code(&ok(&ok58).1, &DEF0008).len(), 0);
        let src = "VERSION 6.0 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nSLOTS 0 ;\nEND SLOTS\nCOMPONENTS 1 ;\n - u BUF + SOURCE DIST ;\nEND COMPONENTS\nEND DESIGN\n";
        let (_, diags) = ok(src);
        let w = with_code(&diags, &DEF0008);
        assert_eq!(w.len(), 2, "{diags:#?}");
        assert!(w.iter().all(|x| x.message.contains("removed in DEF 6.0")));
        // A 5.8 file that uses a 6.0 construct.
        let src = "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - u BUF + PHYSICAL ;\nEND COMPONENTS\nEND DESIGN\n";
        let (_, diags) = ok(src);
        let w = with_code(&diags, &DEF0008);
        assert_eq!(w.len(), 1);
        assert!(w[0].message.contains("6.0") && w[0].message.contains("5.8"));
        // A version outside the checked ones is reported once and not checked.
        let src = "VERSION 5.6 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nEND DESIGN\n";
        let (d, diags) = ok(src);
        assert!(d.version.is_none());
        assert_eq!(with_code(&diags, &DEF0011).len(), 1);
        assert_eq!(with_code(&diags, &DEF0008).len(), 0);
    }

    #[test]
    fn version_checks_of_later_changes() {
        let at = |v: &str, body: &str| {
            let src = format!(
                "VERSION {v} ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\n{body}END DESIGN\n"
            );
            ok(&src).1
        };
        // TRACKS WIDTH and NDR are 6.0.
        let tracks = "TRACKS Y 0 DO 2 STEP 10 WIDTH 5 NDR r ;\n";
        assert_eq!(with_code(&at("5.8", tracks), &DEF0008).len(), 2);
        assert_eq!(with_code(&at("6.0", tracks), &DEF0008).len(), 0);
        // A bare member pattern in GROUPS is removed in 6.0.
        let groups = "GROUPS 1 ;\n - g u1 u2* ;\nEND GROUPS\n";
        assert_eq!(with_code(&at("5.8", groups), &DEF0008).len(), 0);
        assert_eq!(with_code(&at("6.0", groups), &DEF0008).len(), 1);
        // PARTIAL on a layer blockage is 6.0 and is ignored with a note.
        let part = "BLOCKAGES 1 ;\n - LAYER m + PARTIAL 50 RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n";
        let d = at("6.0", part);
        assert_eq!(folded(&d, &DEF0003, "PARTIAL"), 1);
        assert_eq!(with_code(&at("5.8", part), &DEF0008).len(), 1);
        // ONLYPGNET is ignored like EXCEPTPGNET.
        let only = "BLOCKAGES 1 ;\n - LAYER m + ONLYPGNET RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n";
        assert_eq!(folded(&at("6.0", only), &DEF0003, "ONLYPGNET"), 1);
    }

    #[test]
    fn pin_forms_follow_the_version() {
        let pin = |v: &str, status: &str| {
            let src = format!(
                "VERSION {v} ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nPINS 1 ;\n - p + NET n + LAYER m ( 10 20 ) ( 40 90 ) {status} ;\nEND PINS\nEND DESIGN\n"
            );
            ok(&src)
        };
        let (_, d) = pin("5.8", "+ FIXED");
        assert_eq!(with_code(&d, &DEF0008).len(), 1);
        let (_, d) = pin("6.0", "+ FIXED ( 0 0 ) N");
        assert_eq!(with_code(&d, &DEF0008).len(), 1);
        let (_, d) = pin("6.0", "+ FIXED");
        assert_eq!(with_code(&d, &DEF0008).len(), 0);
        let (_, d) = pin("5.8", "+ FIXED ( 0 0 ) N");
        assert_eq!(with_code(&d, &DEF0008).len(), 0);
        // The point-less form gets the lower left corner as its location.
        let (parsed, _) = pin("6.0", "+ COVER");
        assert_eq!(
            place(&parsed.pins[0]),
            Placement::Cover(Pt { x: 10, y: 20 }, DefOrient::N)
        );
        let (_, p, q) = shape(&parsed.pins[0]).unwrap();
        assert_eq!((p, q), (Pt { x: 0, y: 0 }, Pt { x: 30, y: 70 }));
        // A component needs its point and orientation.
        let e = err(&def(
            "COMPONENTS 1 ;\n - u BUF + PLACED ;\nEND COMPONENTS\n",
        ));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
    }

    #[test]
    fn special_nets_match_by_name_and_bit() {
        let nets = "NETS 3 ;\n - d[0] ;\n - d ;\n - e ;\nEND NETS\n";
        let specials = "SPECIALNETS 2 ;\n - d[0] ( * VDD ) ;\n - f ;\nEND SPECIALNETS\n";
        for body in [format!("{specials}{nets}"), format!("{nets}{specials}")] {
            let n = ok(&def(&body)).0.nets.unwrap();
            let flags: Vec<_> = n.iter().map(|x| x.special).collect();
            assert_eq!(flags, [true, false, false], "{body}");
        }
        // A bare `d` in SPECIALNETS does not match `d[0]`.
        let body = "SPECIALNETS 1 ;\n - d ;\nEND SPECIALNETS\nNETS 1 ;\n - d[0] ;\nEND NETS\n";
        assert!(!ok(&def(body)).0.nets.unwrap()[0].special);
    }

    #[test]
    fn stray_tokens_do_not_swallow_the_next_statement() {
        for stray in [";", "\"text\""] {
            let (d, diags) = ok(&format!(
                "VERSION 5.8 ;\nDESIGN t ;\n{stray}\nUNITS DISTANCE MICRONS 1000 ;\nEND DESIGN\n"
            ));
            assert_eq!(d.dbu.map(|v| v.value), Some(1000), "{stray}");
            assert_eq!(with_code(&diags, &DEF0004).len(), 1);
        }
    }

    #[test]
    fn connections_reject_extra_words() {
        let e = err(&def("NETS 1 ;\n - n ( u A extra ) ;\nEND NETS\n"));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
        let e = err(&def("NETS 1 ;\n - n ( u A + OTHER ) ;\nEND NETS\n"));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
        let (d, _) = ok(&def("NETS 1 ;\n - n ( u A + SYNTHESIZED ) ;\nEND NETS\n"));
        assert_eq!(d.nets.unwrap()[0].conns.len(), 1);
    }

    #[test]
    fn track_count_zero_is_an_error() {
        let e = err(&def("TRACKS X 0 DO 0 STEP 10 ;\n"));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
    }

    #[test]
    fn ignored_sections_fold() {
        let body = "
SPECIALNETS 2 ;
 - VDD ( * VDD ) + USE POWER + ROUTED met1 100 ( 0 0 ) ( 100 0 ) ;
 - vss ( * VSS ) + USE GROUND ;
END SPECIALNETS
VIAS 1 ;
 - v1 + RECT met1 ( 0 0 ) ( 1 1 ) ;
END VIAS
PROPERTYDEFINITIONS
 COMPONENT p STRING ;
END PROPERTYDEFINITIONS
COMPONENTS 2 ;
 - u1 BUF + PROPERTY a 1 + PROPERTY b 2 ;
 - u2 BUF + PROPERTY a 3 ;
END COMPONENTS
NETS 2 ;
 - n1 ( u1 Y ) + ROUTED met1 ( 0 0 ) ( 10 0 ) NEW met2 ( 10 0 ) ( 10 10 ) ;
 - vdd ( u2 A ) + FIXED met1 ( 0 0 ) ( 1 0 ) + USE POWER ;
END NETS
";
        let (d, diags) = ok(&def(body));
        // The special nets, the vias and the wiring are read; their other options are noted.
        for read_now in ["SPECIALNETS", "VIAS", "ROUTED", "FIXED"] {
            assert!(
                !diags
                    .iter()
                    .any(|x| x.code() == DEF0003 && x.payload["construct"] == read_now),
                "{read_now}: {diags:#?}"
            );
        }
        // The use and the wildcard connections of special nets are read.
        assert!(!diags.iter().any(|x| x.code() == DEF0003
            && x.payload["construct"] == "USE"
            && x.payload["context"] == "SPECIALNETS"));
        let supplies: Vec<_> = d
            .special_supplies
            .iter()
            .map(|s| {
                (
                    s.name.value.name.as_str(),
                    s.use_.clone(),
                    s.pins[0].value.as_str(),
                )
            })
            .collect();
        assert_eq!(
            supplies,
            [
                ("VDD", Some(NetUse::Power), "VDD"),
                ("vss", Some(NetUse::Ground), "VSS")
            ]
        );
        assert_eq!(folded(&diags, &DEF0003, "PROPERTYDEFINITIONS"), 1);
        assert_eq!(folded(&diags, &DEF0003, "PROPERTY"), 3);
        assert_eq!(d.special_wiring.len(), 1);
        assert_eq!(d.vias.len(), 1);
        let n = d.nets.clone().unwrap();
        assert_eq!(n[0].wiring.len(), 2);
        assert_eq!(n[1].wiring.len(), 1);
        assert_eq!(n[0].conns.len(), 1);
        assert_eq!(n[1].use_, Some(NetUse::Power));
        // A net that SPECIALNETS also declares is marked.
        let body = "SPECIALNETS 1 ;\n - vdd ( * VDD ) ;\nEND SPECIALNETS\nNETS 2 ;\n - vdd ( u1 A ) ;\n - n ( u1 Y ) ;\nEND NETS\n";
        let n = ok(&def(body)).0.nets.unwrap();
        assert!(n[0].special && !n[1].special);
    }

    #[test]
    fn special_connections_of_a_component_pin_are_noted() {
        let body = "SPECIALNETS 1 ;\n - vdd ( * VPWR ) ( u1 VDD ) ( PIN vdd ) ( * VPB ) + USE POWER ;\nEND SPECIALNETS\n";
        let (d, diags) = ok(&def(body));
        assert_eq!(folded(&diags, &DEF0003, "(compName pinName)"), 2);
        assert!(diags.iter().all(|x| x.code() != DEF0004));
        let pins: Vec<_> = d.special_supplies[0]
            .pins
            .iter()
            .map(|p| p.value.as_str())
            .collect();
        assert_eq!(pins, ["VPWR", "VPB"]);
        // A connection that is not closed is an error.
        let e = err(&def(
            "SPECIALNETS 1 ;\n - vdd ( * VPWR extra ) ;\nEND SPECIALNETS\n",
        ));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
    }

    #[test]
    fn the_connections_of_a_special_net_are_read_a_part_at_a_time() {
        // Far more connections than the reader holds at a time.
        let many = "( u VDD ) ".repeat(50);
        let body = format!(
            "SPECIALNETS 1 ;\n - vdd ( * VPWR ) {many}( * VPB ) {many}( * VNB ) + USE POWER\n  + ROUTED met1 10 ( 0 0 ) ( 5 0 ) ;\nEND SPECIALNETS\n"
        );
        let (d, diags) = ok(&def(&body));
        assert_eq!(folded(&diags, &DEF0003, "(compName pinName)"), 100);
        let pins: Vec<_> = d.special_supplies[0]
            .pins
            .iter()
            .map(|p| p.value.as_str())
            .collect();
        assert_eq!(pins, ["VPWR", "VPB", "VNB"]);
        assert_eq!(d.special_supplies[0].use_, Some(NetUse::Power));
        assert_eq!(d.special_wiring[0].wiring.len(), 1);
        // A bad connection late in the list fails the net.
        let e = err(&def(&body.replace("( * VNB )", "( * VNB extra )")));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
    }

    #[test]
    fn count_mismatch_warns() {
        let src = def(
            "COMPONENTS 5 ;\n - u BUF ;\nEND COMPONENTS\nSPECIALNETS 3 ;\n - v ;\nEND SPECIALNETS\n",
        );
        let (_, diags) = ok(&src);
        let w = with_code(&diags, &DEF0007);
        assert_eq!(w.len(), 2, "{diags:#?}");
        assert!(w.iter().all(|x| x.severity() == Severity::Warning));
        assert!(w[0].message.contains('5') && w[0].message.contains('1'));
    }

    /// One snippet per Error row of the construct table: the snippet and the text of the span
    /// that the `DEF0002` diagnostic must have.
    fn error_snippet(context: &str, name: &str) -> Option<(&'static str, &'static str)> {
        Some(match (context, name) {
            ("top", "CANNOTOCCUPY") => (
                "CANNOTOCCUPY u 0 0 N DO 1 BY 1 STEP 1 1 ;",
                "CANNOTOCCUPY u 0 0 N DO 1 BY 1 STEP 1 1 ;",
            ),
            ("top", "&ALIAS") => ("&ALIAS &&a = x &ENDALIAS", "&ALIAS"),
            ("COMPONENTS", "REGION") => (
                "COMPONENTS 1 ;\n - u BUF + REGION r ;\nEND COMPONENTS\n",
                "REGION r",
            ),
            ("COMPONENTS", "SOFTFIXED") => (
                "COMPONENTS 1 ;\n - u BUF + SOFTFIXED ( 0 0 ) N ;\nEND COMPONENTS\n",
                "SOFTFIXED ( 0 0 ) N",
            ),
            ("PINS PORT", "POLYGON") => (
                "PINS 1 ;\n - p + NET n + POLYGON m ( 0 0 ) ( 0 1 ) ( 1 1 ) ;\nEND PINS\n",
                "POLYGON m ( 0 0 ) ( 0 1 ) ( 1 1 )",
            ),
            ("PINS PORT", "VIA") => (
                "PINS 1 ;\n - p + NET n + VIA v ( 0 0 ) ;\nEND PINS\n",
                "VIA v ( 0 0 )",
            ),
            ("NETS", "MUSTJOIN") => (
                "NETS 1 ;\n - MUSTJOIN ( u A ) ;\nEND NETS\n",
                "- MUSTJOIN ( u A ) ;",
            ),
            ("NETS", "(* pin)") => ("NETS 1 ;\n - n ( * A ) ;\nEND NETS\n", "( * A )"),
            ("BLOCKAGES", "POLYGON") => (
                "BLOCKAGES 1 ;\n - LAYER m POLYGON ( 0 0 ) ( 0 1 ) ( 1 1 ) ;\nEND BLOCKAGES\n",
                "POLYGON ( 0 0 ) ( 0 1 ) ( 1 1 )",
            ),
            ("BLOCKAGES", "ONLYBLOCKS") => (
                "BLOCKAGES 1 ;\n - PLACEMENT + ONLYBLOCKS RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n",
                "ONLYBLOCKS",
            ),
            ("BLOCKAGES", "NOFLOPS") => (
                "BLOCKAGES 1 ;\n - PLACEMENT + PARTIAL 50 NOFLOPS RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n",
                "NOFLOPS",
            ),
            ("GROUPS", "GROUPS") => ("GROUPS 1 ;\n - g + GROUPS h ;\nEND GROUPS\n", "GROUPS h"),
            ("GROUPS", "HINSTS") => ("GROUPS 1 ;\n - g + HINSTS h ;\nEND GROUPS\n", "HINSTS h"),
            ("GROUPS", "REGION rect") => (
                "GROUPS 1 ;\n - g u + REGION ( 0 0 ) ( 1 1 ) ;\nEND GROUPS\n",
                "REGION ( 0 0 ) ( 1 1 )",
            ),
            ("NETS wiring", "STYLE") => (
                "NETS 1 ;\n - n + ROUTED m STYLE 1 ( 0 0 ) ( 1 0 ) ;\nEND NETS\n",
                "STYLE",
            ),
            ("SPECIALNETS", "SHIELD") => (
                "SPECIALNETS 1 ;\n - v + SHIELD n m 10 ( 0 0 ) ( 1 0 ) ;\nEND SPECIALNETS\n",
                "SHIELD n m 10 ( 0 0 ) ( 1 0 )",
            ),
            ("SPECIALNETS wiring", "POLYGON") => (
                "SPECIALNETS 1 ;\n - v + POLYGON m ( 0 0 ) ( 0 1 ) ( 1 1 ) ;\nEND SPECIALNETS\n",
                "POLYGON m ( 0 0 ) ( 0 1 ) ( 1 1 )",
            ),
            ("SPECIALNETS wiring", "STYLE") => (
                "SPECIALNETS 1 ;\n - v + ROUTED m 10 + STYLE 1 ( 0 0 ) ( 1 0 ) ;\nEND SPECIALNETS\n",
                "STYLE 1 ( 0 0 ) ( 1 0 )",
            ),
            ("VIAS", "POLYGON") => (
                "VIAS 1 ;\n - v + POLYGON m ( 0 0 ) ( 0 1 ) ( 1 1 ) ;\nEND VIAS\n",
                "POLYGON m ( 0 0 ) ( 0 1 ) ( 1 1 )",
            ),
            _ => return None,
        })
    }

    /// The paths of a special net are read one at a time, and give what one list would: the
    /// status of the group, the shape of each path, and one error for a group.
    #[test]
    fn special_paths_are_read_in_pieces() {
        let net = |wiring: &str| {
            def(&format!(
                "SPECIALNETS 1 ;\n - v {wiring} ;\nEND SPECIALNETS\n"
            ))
        };
        let src = net(
            "+ FIXED m1 10 + SHAPE STRIPE ( 0 0 ) ( 9 * ) NEW m2 20 + SHAPE RING ( 0 0 ) ( * 9 ) w NEW m3 30 ( 1 1 ) w + ROUTED m1 40 ( 0 0 ) ( 5 0 ) NEW m1 50 ( 0 0 ) ( 6 0 ) + USE POWER",
        );
        let d = ok(&src).0;
        let got: Vec<_> = d.special_wiring[0]
            .wiring
            .iter(&d.wire_names)
            .map(|w| match w {
                Wire::Path {
                    status,
                    layer,
                    width,
                    shape,
                    items,
                } => (status, layer.value, width, shape, items.len()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            got,
            [
                (WireStatus::Fixed, "m1".into(), Some(10), Some("STRIPE"), 2),
                (WireStatus::Fixed, "m2".into(), Some(20), Some("RING"), 3),
                (WireStatus::Fixed, "m3".into(), Some(30), None, 2),
                (WireStatus::Routed, "m1".into(), Some(40), None, 2),
                (WireStatus::Routed, "m1".into(), Some(50), None, 2),
            ]
        );
        for (wiring, want) in [
            // One error for a group, however many paths follow.
            (
                "+ ROUTED m1 10 ( 0 0 ) ( 5 5 ) NEW m1 10 ( 0 0 ) ( 6 6 ) NEW m1 x",
                vec!["( 5 5 )"],
            ),
            // The next group is read again.
            (
                "+ ROUTED m1 10 ( 0 0 ) ( 5 5 ) NEW m1 x + ROUTED m1 y",
                vec!["( 5 5 )", "y"],
            ),
            // A `NEW` continues a path only.
            ("+ SHAPE STRIPE NEW m1 10 ( 0 0 ) ( 5 0 )", vec!["NEW"]),
            ("+ ROUTED NEW m1 10 ( 0 0 ) ( 5 0 )", vec!["NEW"]),
            ("+ + ROUTED m1 10 ( 0 0 ) ( 5 0 )", vec!["+"]),
            ("+", vec!["+"]),
        ] {
            let src = net(wiring);
            let e = err(&src);
            let at: Vec<&str> = e
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .map(|d| text(&src, d))
                .collect();
            assert_eq!(at, want, "{wiring}: {e:#?}");
        }
    }

    fn wires(body: &str) -> Vec<Wire> {
        let d = ok(&def(body)).0;
        let names = &d.wire_names;
        let nets = d.nets.iter().flatten().flat_map(|n| n.wiring.iter(names));
        nets.chain(d.special_wiring.iter().flat_map(|n| n.wiring.iter(names)))
            .collect()
    }

    /// The masks of the items of a path, as written: a wire or a rectangle has a number, a via
    /// its three digits.
    fn masks(w: &Wire) -> Vec<String> {
        let num = |m: &Mask| m.map_or("-".to_owned(), |m| m.to_string());
        match w {
            Wire::Rect { mask, .. } => vec![num(mask)],
            Wire::Vias { mask, .. } => vec![mask.to_string()],
            Wire::Path { items, .. } => items
                .iter()
                .filter_map(|i| match i {
                    WireItem::Point { mask, .. } | WireItem::Rect(_, _, mask, _) => Some(num(mask)),
                    WireItem::Via { mask, .. } => Some(mask.to_string()),
                    _ => None,
                })
                .collect(),
        }
    }

    /// `MASK` is of the next wire, rectangle or via only.
    #[test]
    fn masks_are_of_the_next_shape() {
        let regular = wires(
            "NETS 1 ;\n - n + ROUTED m1 ( 0 0 ) MASK 2 ( 9 0 ) ( 9 9 ) MASK 13 v FS MASK 1 RECT ( 0 0 1 1 ) WIDTH 5 MASK 3 ( 0 9 ) MASK 1 WIDTH 5 ( 0 0 ) NEW m1 ( 0 0 ) ( 5 0 ) ;\nEND NETS\n",
        );
        assert_eq!(regular.len(), 2);
        assert_eq!(masks(&regular[0]), ["-", "2", "-", "013", "1", "3", "1"]);
        assert_eq!(masks(&regular[1]), ["-", "-"]);
        let special = wires(
            "SPECIALNETS 1 ;\n - v + ROUTED m1 10 + SHAPE STRIPE ( 0 0 ) MASK 1 ( 9 0 ) MASK 120 v DO 2 BY 2 STEP 5 5 NEW m1 10 ( 0 0 ) ( 9 0 ) + FIXED + SHAPE RING + MASK 2 + RECT m1 ( 0 0 ) ( 5 5 ) + ROUTED + MASK a01 + VIA v ( 0 0 ) ( 5 5 ) + MASK 1 + ROUTED + RECT m1 ( 0 0 ) ( 5 5 ) + ROUTED + RECT m1 ( 0 0 ) ( 5 5 ) + ROUTED + VIA v ( 0 0 ) ;\nEND SPECIALNETS\n",
        );
        let got: Vec<_> = special.iter().map(masks).collect();
        let want: [&[&str]; 7] = [
            &["-", "1", "120"],
            &["-", "-"],
            &["2"],
            &["A01"],
            &["1"],
            &["-"],
            &["000"],
        ];
        assert_eq!(got, want);
        let d = ok(&def(
            "VIAS 1 ;\n - v + RECT m1 + MASK 2 ( 0 0 ) ( 1 1 ) + RECT c ( 0 0 ) ( 1 1 ) + RECT m2 + MASK 1 ( 0 0 ) ( 1 1 ) ;\nEND VIAS\n",
        ))
        .0;
        let got: Vec<_> = d.vias[0]
            .rects
            .iter()
            .map(|(l, m, _, b)| (l.value.as_str(), m.map_or(0, std::num::NonZeroU8::get), b.x))
            .collect();
        assert_eq!(got, [("m1", 2, 1), ("c", 0, 1), ("m2", 1, 1)]);
    }

    #[test]
    fn a_mask_without_a_number_or_a_shape_is_an_error() {
        let regular = |w: &str| def(&format!("NETS 1 ;\n - n + ROUTED m1 {w} ;\nEND NETS\n"));
        let special = |w: &str| def(&format!("SPECIALNETS 1 ;\n - v {w} ;\nEND SPECIALNETS\n"));
        let via = |w: &str| def(&format!("VIAS 1 ;\n - v {w} ;\nEND VIAS\n"));
        let number = "a mask number from 1 to 255";
        let digits = "three hexadecimal mask digits";
        let stray = "needs a wire, a rectangle or a via after it";
        for (src, at, why) in [
            (regular("( 0 0 ) MASK 0 ( 5 0 )"), "0", number),
            (regular("( 0 0 ) MASK 256 ( 5 0 )"), "256", number),
            (regular("( 0 0 ) MASK a RECT ( 0 0 1 1 )"), "a", number),
            (regular("( 0 0 ) MASK 1111 v"), "1111", digits),
            (regular("( 0 0 ) MASK 1g v"), "1g", digits),
            (regular("( 0 0 ) ( 5 0 ) MASK 7"), "7", stray),
            (regular("( 0 0 ) MASK 7 VIRTUAL ( 5 0 )"), "7", stray),
            (
                regular("( 0 0 ) ( 5 0 ) MASK 7 NEW m1 ( 0 0 ) v"),
                "7",
                stray,
            ),
            (regular("( 0 0 ) MASK 7 MASK 1 ( 5 0 )"), "7", stray),
            (
                regular("MASK 7 ( 0 0 ) ( 5 0 )"),
                "7",
                "needs a point before it",
            ),
            (special("+ MASK 7"), "7", stray),
            (
                special("+ MASK 7 + ROUTED m1 5 ( 0 0 ) ( 5 0 )"),
                "7",
                stray,
            ),
            (
                special("+ MASK 7 + MASK 1 + RECT m1 ( 0 0 ) ( 5 5 )"),
                "7",
                stray,
            ),
            (special("+ MASK 1000 + VIA v ( 0 0 )"), "1000", digits),
            (special("+ MASK 0 + RECT m1 ( 0 0 ) ( 5 5 )"), "0", number),
            (via("+ RECT m1 + MASK 0 ( 0 0 ) ( 1 1 )"), "0", number),
            (via("+ MASK 1 + RECT m1 ( 0 0 ) ( 1 1 )"), "1", "before it"),
        ] {
            let e = err(&src);
            let hits: Vec<_> = e
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .collect();
            assert_eq!(hits.len(), 1, "{src}: {e:#?}");
            assert_eq!(text(&src, hits[0]), at, "{src}");
            assert!(hits[0].message.contains(why), "{src}: {}", hits[0].message);
        }
    }

    #[test]
    fn errors_have_spans() {
        for c in CONSTRUCTS.iter().filter(|c| c.support == Support::Error) {
            let (body, want) = error_snippet(c.context, c.name)
                .unwrap_or_else(|| panic!("add a snippet for {}: {}", c.context, c.name));
            let src = def(body);
            let e = err(&src);
            let hits = with_code(&e, &DEF0002);
            assert_eq!(hits.len(), 1, "{}: {}: {e:#?}", c.context, c.name);
            assert_eq!(text(&src, hits[0]), want, "{}: {}", c.context, c.name);
            assert_eq!(hits[0].severity(), Severity::Error);
        }
    }

    #[test]
    fn pin_with_several_shapes_keeps_each_with_its_layer() {
        let src = def(
            "PINS 1 ;\n - p + NET n + LAYER m1 ( 0 0 ) ( 1 1 ) + LAYER m2 ( 2 3 ) ( 4 5 ) + FIXED ( 7 8 ) S ;\nEND PINS\n",
        );
        let (d, diags) = ok(&src);
        assert!(diags.is_empty(), "{diags:#?}");
        assert_eq!(
            ports_of(&d.pins[0]),
            [(
                vec![("m1", (0, 0), (1, 1)), ("m2", (2, 3), (4, 5))],
                Placement::Fixed(Pt { x: 7, y: 8 }, DefOrient::S)
            )]
        );
        // The implicit port starts at its first clause, each shape keeps the span of its layer.
        let port = &d.pins[0].ports[0];
        let at = |s: Span| &src[s.range()];
        assert_eq!(at(port.span), "LAYER m1 ( 0 0 ) ( 1 1 )");
        assert_eq!(at(port.shapes[1].0.span), "m2");
    }

    #[test]
    fn orfs_pins_read_with_every_shape() {
        let (d, diags) = ok(craft_testdata::ORFS_PINS_DEF);
        assert!(diags.is_empty(), "{diags:#?}");
        let names: Vec<_> = d.pins.iter().map(|p| p.name.value.name.as_str()).collect();
        assert_eq!(names, ["VDD", "VSS", "apb_req_i", "clk_i"]);
        let met5 = |lo: i32, hi: i32| ("met5", (-243_340, lo), (243_340, hi));
        let rails = vec![
            met5(-800, 800),
            met5(-28_000, -26_400),
            met5(-55_200, -53_600),
        ];
        assert_eq!(
            ports_of(&d.pins[0]),
            [(
                rails.clone(),
                Placement::Fixed(
                    Pt {
                        x: 248_400,
                        y: 467_840
                    },
                    DefOrient::N
                )
            )]
        );
        assert_eq!(
            ports_of(&d.pins[1]),
            [(
                rails,
                Placement::Fixed(
                    Pt {
                        x: 248_400,
                        y: 481_440
                    },
                    DefOrient::N
                )
            )]
        );
        assert_eq!(
            ports_of(&d.pins[3]),
            [(
                vec![("met2", (-70, -242), (70, 243))],
                Placement::Placed(
                    Pt {
                        x: 123_510,
                        y: 496_552
                    },
                    DefOrient::N
                )
            )]
        );
    }

    #[test]
    fn pin_with_several_ports() {
        let src = def(concat!(
            "PINS 1 ;\n - p + NET n + DIRECTION INOUT\n",
            "   + PORT + LAYER m1 ( 0 0 ) ( 1 1 ) + LAYER m2 ( 0 0 ) ( 2 2 ) + FIXED ( 10 10 ) N\n",
            "   + PORT + LAYER m3 ( -1 -1 ) ( 1 1 ) + PLACED ( 50 60 ) FS\n",
            "   + PORT ;\nEND PINS\n",
        ));
        let (d, diags) = ok(&src);
        assert!(diags.is_empty(), "{diags:#?}");
        assert_eq!(
            ports_of(&d.pins[0]),
            [
                (
                    vec![("m1", (0, 0), (1, 1)), ("m2", (0, 0), (2, 2))],
                    Placement::Fixed(Pt { x: 10, y: 10 }, DefOrient::N)
                ),
                (
                    vec![("m3", (-1, -1), (1, 1))],
                    Placement::Placed(Pt { x: 50, y: 60 }, DefOrient::Fs)
                ),
                // An empty port is kept: it has no shape and no status.
                (vec![], Placement::Unplaced),
            ]
        );
        // A pin without shapes and status has no port.
        let (d, _) = ok(&def("PINS 1 ;\n - p + NET n ;\nEND PINS\n"));
        assert_eq!(d.pins[0].ports, []);
    }

    #[test]
    fn pin_port_has_one_status() {
        let src = def(
            "PINS 1 ;\n - p + NET n + PORT + LAYER m ( 0 0 ) ( 1 1 ) + FIXED ( 0 0 ) N + PLACED ( 1 1 ) N ;\nEND PINS\n",
        );
        let e = err(&src);
        let hits = with_code(&e, &DEF0012);
        assert_eq!(hits.len(), 1, "{e:#?}");
        assert_eq!(text(&src, hits[0]), "PLACED ( 1 1 ) N");
        assert!(
            hits[0]
                .message
                .contains("a pin port has one placement status"),
            "{e:#?}"
        );
        // The status of a second port is not a second status.
        let two = src.replace("+ PLACED", "+ PORT + LAYER m ( 0 0 ) ( 1 1 ) + PLACED");
        let (d, _) = ok(&two);
        assert_eq!(d.pins[0].ports.len(), 2);
    }

    #[test]
    fn polygon_and_via_pin_shapes_state_the_reason() {
        for (shape, why) in [
            (
                "POLYGON m ( 0 0 ) ( 0 1 ) ( 1 1 )",
                "a polygon pin shape is not supported: an I/O pin holds rectangles",
            ),
            (
                "VIA v ( 0 0 )",
                "a via pin shape is not supported: an I/O pin holds rectangles on one layer",
            ),
        ] {
            // Also in the second port of a pin.
            let src = def(&format!(
                "PINS 1 ;\n - p + NET n + PORT + LAYER m ( 0 0 ) ( 1 1 ) + FIXED ( 0 0 ) N + PORT + {shape} + FIXED ( 5 5 ) N ;\nEND PINS\n"
            ));
            let e = err(&src);
            let hits = with_code(&e, &DEF0002);
            assert_eq!(hits.len(), 1, "{e:#?}");
            assert_eq!(text(&src, hits[0]), shape);
            assert!(hits[0].message.contains(why), "{e:#?}");
        }
    }

    #[test]
    fn six_port_with_several_shapes_sits_at_their_lower_left_corner() {
        let src = "VERSION 6.0 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nPINS 1 ;\n - p + NET n + PORT + LAYER m1 ( 100 300 ) ( 200 400 ) + LAYER m2 ( 150 250 ) ( 160 260 ) + FIXED + PORT + LAYER m1 ( 0 0 ) ( 5 5 ) + PLACED ;\nEND PINS\nEND DESIGN\n";
        let (d, _) = ok(src);
        assert_eq!(
            ports_of(&d.pins[0]),
            [
                (
                    vec![("m1", (0, 50), (100, 150)), ("m2", (50, 0), (60, 10))],
                    Placement::Fixed(Pt { x: 100, y: 250 }, DefOrient::N)
                ),
                (
                    vec![("m1", (0, 0), (5, 5))],
                    Placement::Placed(Pt { x: 0, y: 0 }, DefOrient::N)
                ),
            ]
        );
    }

    #[test]
    fn diearea_polygon() {
        // A polygon that is a rectangle is read as its two corners, in any point order.
        for pts in [
            "( 0 0 ) ( 0 10 ) ( 20 10 ) ( 20 0 )",
            "( 20 10 ) ( 0 10 ) ( 0 0 ) ( 20 0 )",
        ] {
            let (d, _) = ok(&def(&format!("DIEAREA {pts} ;\n")));
            let die = d.die.unwrap().value;
            assert_eq!(die, (Pt { x: 0, y: 0 }, Pt { x: 20, y: 10 }), "{pts}");
        }
        // Any other polygon is refused: an L shape, a crossing order, a repeated point.
        for pts in [
            "( 0 0 ) ( 0 10 ) ( 10 10 ) ( 10 5 ) ( 20 5 ) ( 20 0 )",
            "( 0 0 ) ( 20 10 ) ( 0 10 ) ( 20 0 )",
            "( 0 0 ) ( 0 10 ) ( 0 10 ) ( 20 0 )",
            "( 0 0 ) ( 0 10 ) ( 20 10 )",
        ] {
            let src = def(&format!("DIEAREA {pts} ;\n"));
            let e = err(&src);
            let hits = with_code(&e, &DEF0002);
            assert_eq!(hits.len(), 1, "{pts}");
            assert!(text(&src, hits[0]).starts_with("DIEAREA"));
            assert!(
                hits[0].message.contains("not a rectangle"),
                "{}",
                hits[0].message
            );
        }
    }

    #[test]
    fn row_shapes_are_read_as_written() {
        let (d, _) = ok(&def("ROW r unit 0 0 N DO 4 BY 3 STEP 10 20 ;\n"));
        assert_eq!((d.rows[0].do_x, d.rows[0].do_y), (4, 3));
        let e = err(&def("ROW r unit 0 0 N DO 0 BY 1 ;\n"));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
    }

    /// The `(context, construct)` of every diagnostic with `code`, from the payload.
    fn constructs_of(d: &[Diagnostic], code: &Code) -> Vec<(String, String)> {
        d.iter()
            .filter(|x| x.code() == *code)
            .map(|x| {
                (
                    x.payload["context"].as_str().unwrap_or_default().to_owned(),
                    x.payload["construct"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn hand_written_6_0_design_reads() {
        let src = craft_testdata::SKY130_60_DEF;
        let (d, diags) = ok(src);
        assert_eq!(d.version.map(|v| v.value), Some(Version::V6_0));
        assert!(
            diags.iter().all(|x| x.severity() == Severity::Note),
            "{diags:#?}"
        );
        assert_eq!(constructs_of(&diags, &DEF0008), vec![]);
        // Absolute pin shapes: the pin sits at the low corner of its shape.
        assert_eq!(
            place(&d.pins[0]),
            Placement::Fixed(Pt { x: 160, y: 0 }, DefOrient::N)
        );
        assert_eq!(
            place(&d.pins[1]),
            Placement::Placed(Pt { x: 1080, y: 0 }, DefOrient::N)
        );
        let (_, a, b) = shape(&d.pins[0]).unwrap();
        assert_eq!(((a.x, a.y), (b.x, b.y)), ((0, 0), (140, 140)));
        assert_eq!(d.components.len(), 3);
        assert_eq!(d.nets.as_ref().map(Vec::len), Some(3));
        assert_eq!(d.blockages.len(), 2);
        assert_eq!(d.blockages[1].max_density, 50.0);
        let g = &d.groups[0];
        assert_eq!(
            g.members
                .iter()
                .map(|m| m.value.as_str())
                .collect::<Vec<_>>(),
            ["i1"]
        );
        assert_eq!(g.region.as_ref().map(|r| r.value.as_str()), Some("r0"));
        // The 6.0 chain with a named ordered list: START and STOP on I/O pins, one component.
        let chains = d.scan_chains.as_ref().unwrap();
        assert_eq!(chains.chains.len(), 1);
        assert_eq!(
            chains.chains[0].start,
            ("PIN".to_owned(), Some("a".to_owned()))
        );
        assert_eq!(chains.chains[0].ordered[0][0].comp, "i0");
        let ignored = constructs_of(&diags, &DEF0003);
        for want in [
            ("top", "PROPERTYDEFINITIONS"),
            ("TRACKS", "PROPERTY"),
            ("TRACKS", "WIDTH"),
            ("VIAS", "PROPERTY"),
            ("COMPONENTS", "PHYSICAL"),
            ("COMPONENTS", "PINPROPERTY"),
            ("PINS", "PROPERTY"),
            ("PINS PORT", "PROPERTY"),
            ("BLOCKAGES", "ONLYPGNET"),
            ("BLOCKAGES", "NAME"),
            ("BLOCKAGES", "PROPERTY"),
            ("top", "FILLS"),
            ("SPECIALNETS wiring", "PROPERTY"),
            ("NETS wiring", "PROPERTY"),
            ("NETS wiring", "SHIELD"),
            ("SCANCHAINS", "PROPERTY"),
            ("SCANCHAINS", "NAME"),
            ("GROUPS", "POWERDOMAIN"),
        ] {
            assert!(
                ignored.contains(&(want.0.to_owned(), want.1.to_owned())),
                "{want:?} not noted: {ignored:?}"
            );
        }
        // Declared as 5.8, the 6.0 constructs of the sections the reader parses are warned.
        let older = src.replacen("VERSION 6.0", "VERSION 5.8", 1);
        let (_, diags) = read(older.as_bytes(), "t.def").unwrap_or_else(|d| panic!("{d:#?}"));
        let mut warned = constructs_of(&diags, &DEF0008);
        warned.sort();
        let mut want: Vec<_> = [
            ("TRACKS", "PROPERTY"),
            ("TRACKS", "WIDTH"),
            ("COMPONENTS", "PHYSICAL"),
            ("COMPONENTS", "PINPROPERTY"),
            ("PINS", "PROPERTY"),
            ("PINS PORT", "PROPERTY"),
            ("PINS PORT", "FIXED"),
            ("PINS PORT", "PLACED"),
            ("BLOCKAGES", "ONLYPGNET"),
            ("BLOCKAGES", "NAME"),
            ("BLOCKAGES", "PROPERTY"),
            ("NETS wiring", "PROPERTY"),
            ("NETS wiring", "WIDTH"),
            ("NETS wiring", "SHIELD"),
            ("SPECIALNETS wiring", "PROPERTY"),
            ("VIAS", "PROPERTY"),
            ("SCANCHAINS", "PROPERTY"),
            ("SCANCHAINS", "NAME"),
            ("GROUPS", "POWERDOMAIN"),
            ("GROUPS", "COMPONENTS"),
        ]
        .iter()
        .map(|(c, n)| ((*c).to_owned(), (*n).to_owned()))
        .collect();
        want.sort();
        assert_eq!(warned, want);
    }

    #[test]
    fn pin_shape_property_value_may_be_a_string() {
        let src = "VERSION 6.0 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nPINS 1 ;\n - p + NET n + LAYER m PROPERTY k \"a b ;\" ( 10 20 ) ( 30 40 ) + FIXED ;\nEND PINS\nEND DESIGN\n";
        let (d, diags) = ok(src);
        assert_eq!(
            place(&d.pins[0]),
            Placement::Fixed(Pt { x: 10, y: 20 }, DefOrient::N)
        );
        assert_eq!(folded(&diags, &DEF0003, "PROPERTY"), 1);
        // A property needs its value: a point or a `+` is none.
        for cut in [" \"a b ;\"", " \"a b ;\" ( 10 20 ) ( 30 40 )"] {
            let bad_src = src.replace(cut, "");
            let e = err(&bad_src);
            let hits = with_code(&e, &DEF0005);
            assert_eq!(hits.len(), 1, "{e:#?}");
            assert!(
                hits[0].message.contains("expected a property value"),
                "{e:#?}"
            );
        }
    }

    #[test]
    fn pins_in_the_6_0_form() {
        let src = "VERSION 6.0 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nPINS 2 ;\n - p + NET n + PORT + LAYER m ( 1000 1000 ) ( 1030 1135 ) + FIXED ;\n - q + NET n + LAYER m PROPERTY a b ( 0 0 ) ( 1 1 ) + COVER ;\nEND PINS\nEND DESIGN\n";
        let (d, _) = ok(src);
        assert_eq!(
            place(&d.pins[0]),
            Placement::Fixed(Pt { x: 1000, y: 1000 }, DefOrient::N)
        );
        assert_eq!(
            place(&d.pins[1]),
            Placement::Cover(Pt::default(), DefOrient::N)
        );
        let (_, p, q) = shape(&d.pins[0]).unwrap();
        assert_eq!((p, q), (Pt { x: 0, y: 0 }, Pt { x: 30, y: 135 }));
    }

    #[test]
    fn bare_plus_in_a_connection_keeps_the_next_connection() {
        let e = err(&def("NETS 1 ;\n - n ( u A + ) ( v B + ) ;\nEND NETS\n"));
        assert_eq!(with_code(&e, &DEF0005).len(), 2, "{e:#?}");
    }

    #[test]
    fn pin_status_without_point_needs_a_layer() {
        let src = "VERSION 6.0 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nPINS 1 ;\n - p + NET n + FIXED ;\nEND PINS\nEND DESIGN\n";
        let e = err(src);
        let d = with_code(&e, &DEF0005);
        assert_eq!(d.len(), 1, "{e:#?}");
        // The span is the port, here the implicit one that the status starts.
        assert_eq!(text(src, d[0]), "FIXED");
        assert!(d[0].message.contains("needs a `LAYER` shape"), "{e:#?}");
    }

    #[test]
    fn unplaced_6_0_pin_shape_is_absolute() {
        let src = "VERSION 6.0 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nPINS 1 ;\n - a + NET n + DIRECTION INPUT + LAYER M1 ( 100 200 ) ( 150 260 ) ;\nEND PINS\nEND DESIGN\n";
        let (d, diags) = ok(src);
        let (_, a, b) = shape(&d.pins[0]).unwrap();
        // The absolute points are not kept as points relative to a location.
        assert_eq!(((a.x, a.y), (b.x, b.y)), ((0, 0), (50, 60)));
        assert_eq!(place(&d.pins[0]), Placement::Unplaced);
        assert_eq!(
            diags
                .iter()
                .filter(|x| x.code().as_str() == "DEF0014")
                .count(),
            1
        );
        // DEF 5.8: the points are relative and stay as written.
        let (d, _) = ok(&src.replace("6.0", "5.8"));
        let (_, a, _) = shape(&d.pins[0]).unwrap();
        assert_eq!((a.x, a.y), (100, 200));
    }

    /// A blockage linked to a component (the halo blockage of a macro that the reference macro
    /// placer writes) is read at its rectangles; the link is lost with a note.
    #[test]
    fn a_blockage_of_a_component_is_read_at_its_rectangles() {
        let src = "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nBLOCKAGES 2 ;\n - PLACEMENT + SOFT + COMPONENT u\\[0\\] RECT ( 5 6 ) ( 70 80 ) ;\n - LAYER m + COMPONENT u RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\nEND DESIGN\n";
        let (d, diags) = ok(src);
        assert_eq!(d.blockages.len(), 2);
        assert_eq!(
            (d.blockages[0].kind, d.blockages[0].max_density),
            (DefBlockageKind::Soft, 100.0)
        );
        assert_eq!(
            d.blockages[0].rects,
            [(Pt { x: 5, y: 6 }, Pt { x: 70, y: 80 })]
        );
        assert_eq!(d.blockages[1].kind, DefBlockageKind::Layer);
        assert_eq!(folded(&diags, &DEF0003, "COMPONENT"), 2);
    }

    /// A component halo, hard or `SOFT`, is read past with one note per construct and keeps
    /// the component; the placement before it is read.
    #[test]
    fn a_component_halo_is_ignored_with_a_note() {
        let src = "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 2 ;\n - u BUF + FIXED ( 5 6 ) FN + HALO 1000 1000 1000 1000 ;\n - v BUF + PLACED ( 7 8 ) N + HALO SOFT 1 2 3 4 + ROUTEHALO 5 m1 m2 ;\nEND COMPONENTS\nEND DESIGN\n";
        let (d, diags) = ok(src);
        assert_eq!(d.components.len(), 2);
        assert_eq!(
            d.components.get(0).unwrap().place,
            Placement::Fixed(Pt { x: 5, y: 6 }, DefOrient::Fn)
        );
        assert_eq!(folded(&diags, &DEF0003, "HALO"), 2);
        let note = diags
            .iter()
            .find(|x| x.payload["construct"] == "HALO")
            .unwrap();
        assert!(note.message.contains("halo"), "{}", note.message);
    }

    #[test]
    fn blockage_6_0_densities() {
        let src = "VERSION 6.0 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nBLOCKAGES 2 ;\n - PLACEMENT + NAME b + SOFT 40 RECT ( 0 0 ) ( 1 1 ) ;\n - PLACEMENT + PARTIAL 25 RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\nEND DESIGN\n";
        let (d, _) = ok(src);
        assert_eq!(
            (d.blockages[0].kind, d.blockages[0].max_density),
            (DefBlockageKind::Soft, 40.0)
        );
        assert_eq!(
            (d.blockages[1].kind, d.blockages[1].max_density),
            (DefBlockageKind::Partial, 25.0)
        );
        // A bare `SOFT` is DEF 5.8 only.
        let bare = "BLOCKAGES 1 ;\n - PLACEMENT + SOFT RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\nEND DESIGN\n";
        let head = "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\n";
        let (d, _) = ok(&format!("VERSION 5.8 ;\n{head}{bare}"));
        assert_eq!(d.blockages[0].max_density, 100.0);
        let e = err(&format!("VERSION 6.0 ;\n{head}{bare}"));
        let hit = with_code(&e, &DEF0005);
        assert_eq!(hit.len(), 1, "{e:#?}");
        assert!(hit[0].message.contains("SOFT needs a density"));
        assert_eq!(hit[0].locations.len(), 1);
        let e = err(&def(
            "BLOCKAGES 1 ;\n - LAYER m + SOFT RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n",
        ));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
        let e = err(&def(
            "BLOCKAGES 1 ;\n - PLACEMENT + PARTIAL 150 RECT ( 0 0 ) ( 1 1 ) ;\nEND BLOCKAGES\n",
        ));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
        let e = err(&def("BLOCKAGES 1 ;\n - PLACEMENT ;\nEND BLOCKAGES\n"));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
    }

    #[test]
    fn unknown_constructs_warn_and_unknown_sections_are_skipped() {
        let (d, diags) = ok(&def(
            "FROBNICATE 7 ;\n - a ;\n - b ;\nEND FROBNICATE\nFOO x ;\nCOMPONENTS 1 ;\n - u BUF + WIGGLE 3 ;\nEND COMPONENTS\n",
        ));
        assert_eq!(d.components.len(), 1);
        assert_eq!(folded(&diags, &DEF0004, "FROBNICATE"), 1);
        assert_eq!(folded(&diags, &DEF0004, "FOO"), 1);
        assert_eq!(folded(&diags, &DEF0004, "WIGGLE"), 1);
        assert!(
            diags
                .iter()
                .filter(|x| x.code() == DEF0004)
                .all(|x| x.severity() == Severity::Warning)
        );
    }

    #[test]
    fn value_errors_have_spans() {
        for (body, want) in [
            ("DIEAREA ( 0 0 ) ( 1.5 1 ) ;\n", "1.5"),
            ("ROW r unit 0 0 Q ;\n", "Q"),
            (
                "COMPONENTS 1 ;\n - u BUF + PLACED ( 1 2 ) ;\nEND COMPONENTS\n",
                ")",
            ),
            ("NETS 1 ;\n - n + USE FOO ;\nEND NETS\n", "FOO"),
            ("TRACKS Z 0 DO 1 STEP 1 ;\n", "Z"),
        ] {
            let src = def(body);
            let e = err(&src);
            let hit = with_code(&e, &DEF0005);
            assert_eq!(hit.len(), 1, "{body}: {e:#?}");
            let t = text(&src, hit[0]);
            assert_eq!(t, want, "{body}");
        }
    }

    #[test]
    fn syntax_errors_halt_with_spans() {
        for (src, want) in [
            (
                "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - u BUF\n",
                "statement is not closed",
            ),
            (
                "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - u BUF\n - v BUF ;\nEND COMPONENTS\nEND DESIGN\n",
                "missing its `;`",
            ),
            (
                "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - u BUF ;\n",
                "missing `END COMPONENTS`",
            ),
            (
                "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - u BUF ;\nEND NETS\n",
                "does not close",
            ),
            (
                "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\n",
                "missing `END DESIGN`",
            ),
            ("UNITS DISTANCE MICRONS 1000 ;\nEND DESIGN\n", "no `DESIGN`"),
            (
                "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nEND DESIGN\nDESIGN u ;\n",
                "after `END DESIGN`",
            ),
            (
                "DESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n u BUF ;\nEND COMPONENTS\nEND DESIGN\n",
                "expected `-`",
            ),
        ] {
            let e = err(src);
            let hit = with_code(&e, &DEF0001);
            assert_eq!(hit.len(), 1, "{src}: {e:#?}");
            assert!(hit[0].message.contains(want), "{}: {want}", hit[0].message);
            let (a, b) = span_of(hit[0]);
            assert!(a <= b && b <= src.len());
        }
    }

    #[test]
    fn history_and_extensions_are_skipped_raw() {
        let body = "HISTORY a \"quote ; still history ;\nBEGINEXT \"tag\"\n text with \" a quote\nENDEXT\nCOMPONENTS 0 ;\nEND COMPONENTS\n";
        let (d, diags) = ok(&def(body));
        assert_eq!(d.components.len(), 0);
        assert_eq!(folded(&diags, &DEF0003, "HISTORY"), 1);
        assert_eq!(folded(&diags, &DEF0003, "BEGINEXT"), 1);
    }

    #[test]
    fn tracks_options_are_classified() {
        let (d, diags) = ok(&def(
            "TRACKS Y 560 DO 72 STEP 1120 MASK 1 SAMEMASK LAYER M1 M2 WIDTH 2400 ;\n",
        ));
        assert_eq!(d.tracks[0].layers.len(), 2);
        assert_eq!(d.tracks[0].mask.as_ref().map(|m| m.value), Some(1));
        assert!(d.tracks[0].same_mask);
        assert_eq!(folded(&diags, &DEF0003, "WIDTH"), 1);
    }

    #[test]
    fn duplicate_statements_and_sections_are_errors() {
        for body in [
            "UNITS DISTANCE MICRONS 2000 ;\n",
            "DIEAREA ( 0 0 ) ( 1 1 ) ;\nDIEAREA ( 0 0 ) ( 1 1 ) ;\n",
            "COMPONENTS 0 ;\nEND COMPONENTS\nCOMPONENTS 0 ;\nEND COMPONENTS\n",
            "VERSION 5.8 ;\n",
        ] {
            let e = err(&def(body));
            assert_eq!(with_code(&e, &DEF0012).len(), 1, "{body}: {e:#?}");
        }
    }

    #[test]
    fn invalid_statements_are_reported_and_reading_goes_on() {
        let src = def(
            "DIVIDERCHAR \"//\" ;\nBUSBITCHARS \"[\" ;\nDESIGN ;\nUNITS DISTANCE MICRONS 0 ;\nCOMPONENTS x ;\nEND COMPONENTS\nPINS 1 ;\n - p ;\nEND PINS\n",
        );
        let e = err(&src);
        assert_eq!(with_code(&e, &DEF0005).len(), 6, "{e:#?}");
    }

    #[test]
    fn spans_are_in_bounds_for_every_diagnostic() {
        let src = def("FOO ;\nCOMPONENTS 2 ;\n - u BUF + REGION 1 ;\nEND COMPONENTS\n");
        let e = err(&src);
        for d in &e {
            let (a, b) = span_of(d);
            assert!(a <= b && b <= src.len(), "{d:#?}");
        }
        assert_eq!(with_code(&e, &DEF0001).len(), 0);
    }
    #[test]
    fn hostile_def_inputs() {
        // A huge declared count is a warning and no allocation.
        let (d, diags) = ok(&def(
            "COMPONENTS 4000000000 ;\n - u BUF ;\nEND COMPONENTS\n",
        ));
        assert_eq!(d.components.len(), 1);
        assert!(d.components.capacity() < 16, "{}", d.components.capacity());
        assert_eq!(with_code(&diags, &DEF0007).len(), 1);
        // A count that does not fit 64 bits is not a count.
        let e = err(&def(
            "COMPONENTS 99999999999999999999999 ;\nEND COMPONENTS\n",
        ));
        assert_eq!(with_code(&e, &DEF0005).len(), 1);
        // A coordinate that does not fit 32 bits.
        let src = def("DIEAREA ( 0 0 ) ( 99999999999 5 ) ;\n");
        let e = err(&src);
        let hit = with_code(&e, &DEF0005);
        assert_eq!(hit.len(), 1);
        assert_eq!(text(&src, hit[0]), "99999999999");
        // An unterminated string is a syntax error at its start.
        let src = def("PROPERTYDEFINITIONS\n COMPONENT p STRING \"abc ;\n");
        let e = err(&src);
        let hit = with_code(&e, &DEF0001);
        assert_eq!(hit.len(), 1);
        assert!(text(&src, hit[0]).starts_with("\"abc ;"));
        assert_eq!(span_of(hit[0]).0, src.find("\"abc").unwrap_or(usize::MAX));
        // A hundred thousand properties fold into one note.
        let mut body = String::from("COMPONENTS 1 ;\n - u BUF");
        for _ in 0..100_000 {
            body.push_str(" + PROPERTY p 1");
        }
        body.push_str(" ;\nEND COMPONENTS\n");
        let (d, diags) = ok(&def(&body));
        assert_eq!(d.components.len(), 1);
        assert_eq!(folded(&diags, &DEF0003, "PROPERTY"), 100_000);
        // Many entries and deeply repeated tokens stay linear.
        let mut body = String::from("NETS 0 ;\n");
        body.extend((0..20_000).map(|i| format!(" - n{i} ( u A ) ( u B ) ;\n")));
        body.push_str("END NETS\n");
        let (d, diags) = ok(&def(&body));
        assert_eq!(d.nets.map(|n| n.len()), Some(20_000));
        assert_eq!(with_code(&diags, &DEF0007).len(), 1);
    }
}
