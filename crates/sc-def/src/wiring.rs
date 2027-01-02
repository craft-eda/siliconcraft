//! The routing of DEF: regular and special wiring, `VIAS` and `GCELLGRID` (LEF/DEF 6.0,
//! Regular Wiring Statement, Special Wiring Statement, Vias, gcell grid).

use std::borrow::Cow;

use craft_core::mask::{Mask, ViaMask};

use super::{Bad, Class, Cur, Flow, Halt, Reader, bad, dup, group_span, short, split, unescape};
use crate::codes::{DEF0013, DEF0015, DEF0016, DEF0019};
use crate::model::{
    DefTrackDir, DefVia, DefViaRule, GcellLine, Name, NameBit, NetUse, PathItems, Pt, SpecialNet,
    SpecialSupply, Wire, WireItem, WireStatus,
};
use crate::scan::{Kind, Tok};
use crate::{Span, Spanned};

/// The keyword of a status, if `w` is one.
pub(super) fn status_of(w: &[u8]) -> Option<WireStatus> {
    Some(match w {
        b"ROUTED" => WireStatus::Routed,
        b"FIXED" => WireStatus::Fixed,
        b"COVER" => WireStatus::Cover,
        b"NOSHIELD" => WireStatus::NoShield,
        _ => return None,
    })
}

/// Gives back the spare room of the last path, which is complete. A file can have many million
/// paths of one or two items.
fn fit(wires: &mut [Wire]) {
    if let Some(Wire::Path { items, .. }) = wires.last_mut() {
        items.shrink_to_fit();
    }
}

/// The orientation keywords that may follow a via name.
const ORIENTS: &[&str] = &["N", "S", "E", "W", "FN", "FS", "FE", "FW"];

/// The context of special wiring in the construct table.
const SPECIAL: &str = "SPECIALNETS wiring";

/// A piece of a `SPECIALNETS` entry.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Piece {
    /// The net name and the connections.
    Head,
    /// An option group, from its keyword.
    Group,
    /// A further path of a wiring group, from its `NEW`.
    Path,
}

/// The token that ends a piece.
#[derive(Clone, Copy)]
enum End {
    /// `;`.
    Semi,
    /// The `+` before the next option group.
    Plus(Tok),
    /// The `NEW` of the next path of the group.
    New(Tok),
    /// The head goes on after this `)`: the connections of a net can be most of a file.
    Part(Tok),
}

/// The tokens of the connections of a special net that are read at a time.
const HEAD_TOKS: usize = if cfg!(test) { 8 } else { 1 << 16 };

/// What the option groups of a special net have given so far.
struct Special {
    use_: Option<NetUse>,
    wires: Vec<Wire>,
    path_status: WireStatus,
    /// The status of the next `RECT` or `VIA` only.
    once: Option<WireStatus>,
    /// The `SHAPE` of the next item.
    shape: Option<&'static str>,
    /// The number of `+ MASK` for the next `RECT` or `VIA`.
    mask: Option<Tok>,
    /// True while the last wire is a path that a `+ SHAPE` group or a `NEW` may continue.
    open: bool,
}

impl Special {
    fn new(path_status: WireStatus, open: bool) -> Self {
        Self {
            use_: None,
            wires: Vec::new(),
            path_status,
            once: None,
            shape: None,
            mask: None,
            open,
        }
    }
}

/// The reading of the wiring of one special net, between its pieces.
pub(super) struct Wiring {
    st: Special,
    /// The wires that no later piece changes, encoded.
    wires: crate::SpillingWires,
    /// The first failure to write the wiring out.
    spill: Option<std::io::Error>,
    failed: bool,
    /// True after an error in a group: its further paths are not read.
    skip: bool,
    /// False when the net has no name: its pieces are only gone past.
    named: bool,
}

/// The pieces of the wiring of a special net that a reader of its own read, from a `NEW` at
/// the start of a line on ([`super::parallel::Ahead`]).
pub(super) struct WiringPart<'p> {
    pub(super) reader: Reader<'p>,
    w: Wiring,
    /// The token that ended the last piece read.
    end: End,
    /// Where the text goes on after that token.
    resume: usize,
}

/// The connections of the head of a special net that a reader of its own read, from a `(` at
/// the start of a line on ([`super::parallel::Ahead`]).
pub(super) struct HeadPart<'p> {
    pub(super) reader: Reader<'p>,
    /// The `( * pin )` connections.
    pins: Vec<Spanned<String>>,
    failed: bool,
    /// The token that ended the last piece read.
    end: End,
    /// Where the text goes on after that token.
    resume: usize,
}

/// A part that a reader of its own read ([`super::parallel::Ahead`]).
pub(super) enum PartRead<'p> {
    Wiring(Box<WiringPart<'p>>),
    Head(Box<HeadPart<'p>>),
}

/// Whether the text from `end` to `at` is blanks: a piece that ends at `end` goes on at `at`.
fn aligned(src: &[u8], end: usize, at: usize) -> bool {
    end <= at
        && at - end <= ALIGN_GAP
        && src
            .get(end..at)
            .is_some_and(|gap| gap.iter().all(u8::is_ascii_whitespace))
}

/// The most blanks between two connections that [`aligned`] looks at.
const ALIGN_GAP: usize = 4096;

/// Reads the connections of the head of a special net from the `(` at `start` up to the
/// connection after which `next` starts, or to the end of the head. `None` when there is no
/// `(` at `start` or the reader stops at a syntax error.
pub(super) fn read_head(mut r: Reader<'_>, start: usize, next: usize) -> Option<HeadPart<'_>> {
    r.sc.seek(start);
    let k = r.peek().ok()??;
    if k.start != start || !r.word_is(k, "(") {
        return None;
    }
    let mut toks = Vec::new();
    let mut pins = Vec::new();
    let mut failed = false;
    loop {
        toks.clear();
        let end = r.piece(k, &mut toks, Piece::Head, Some(next)).ok()?;
        let mut c = Cur::new(r.src, &toks, piece_span(&toks, k));
        while !failed && c.peek().is_some() {
            match r.special_conn(&mut c) {
                Ok(Some(p)) => pins.push(p),
                Ok(None) => {}
                Err(b) => {
                    r.report(b);
                    failed = true;
                }
            }
        }
        if let End::Part(t) = end
            && !aligned(r.src, t.end, next)
        {
            continue;
        }
        let resume = r.sc.rest()?;
        return Some(HeadPart {
            reader: r,
            pins,
            failed,
            end,
            resume,
        });
    }
}

/// Reads the pieces of special wiring from the `NEW` at `start` up to the first `NEW` at
/// `limit` or after, or to the `;` of the net, as if the pieces before left one path open and
/// nothing else. The paths of the status of that one have the status [`crate::wires::UNSET`]
/// until a status is given. `None` when there is no `NEW` at `start` or the reader stops at a
/// syntax error.
pub(super) fn read_wiring(mut r: Reader<'_>, start: usize, limit: usize) -> Option<WiringPart<'_>> {
    r.sc.seek(start);
    let t = r.next().ok()??;
    if t.start != start || !r.word_is(t, "NEW") {
        return None;
    }
    let mut w = Wiring {
        st: Special::new(crate::wires::UNSET, true),
        wires: crate::SpillingWires::noting_unset(),
        spill: None,
        failed: false,
        skip: false,
        named: true,
    };
    let end = r.wiring_pieces(t, End::New(t), &mut w, limit).ok()?;
    let resume = r.sc.rest()?;
    if w.spill.is_some() {
        return None;
    }
    Some(WiringPart {
        reader: r,
        w,
        end,
        resume,
    })
}

/// The text of the tokens of a piece.
fn piece_span(toks: &[Tok], k: Tok) -> Span {
    let (a, b) = (toks.first().unwrap_or(&k), toks.last().unwrap_or(&k));
    Span::from_range(a.start, b.end)
}

/// The mask of the shape that follows `MASK maskNum`: a positive number.
fn mask_of(c: &Cur<'_>, given: Option<Tok>) -> Result<Mask, Bad> {
    given
        .map(|t| {
            std::str::from_utf8(c.text(t))
                .ok()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| {
                    bad(
                        format!(
                            "expected a mask number from 1 to 255, found `{}`",
                            short(c.text(t))
                        ),
                        t.span(),
                    )
                })
        })
        .transpose()
}

/// The masks of the via that follows `MASK viaMaskNum`.
fn via_mask_of(c: &Cur<'_>, given: Option<Tok>) -> Result<ViaMask, Bad> {
    let Some(t) = given else {
        return Ok(ViaMask::NONE);
    };
    std::str::from_utf8(c.text(t))
        .ok()
        .and_then(ViaMask::from_hex)
        .ok_or_else(|| {
            bad(
                format!(
                    "expected the three hexadecimal mask digits of a via, found `{}`",
                    short(c.text(t))
                ),
                t.span(),
            )
        })
}

/// The error of a `MASK` without a shape after it.
fn stray_mask(t: Tok) -> Bad {
    bad(
        "`MASK` needs a wire, a rectangle or a via after it",
        t.span(),
    )
}

impl Reader<'_> {
    /// A layer, via or rule name of the wiring, with its text shared.
    fn wire_name(&mut self, c: &mut Cur<'_>, what: &str) -> Result<Spanned<Name>, Bad> {
        let t = c.word(what)?;
        let raw = c.text(t);
        let text = match std::str::from_utf8(raw) {
            Ok(s) if !raw.contains(&b'\\') => Cow::Borrowed(s),
            _ => Cow::Owned(unescape(raw)),
        };
        let value = self.intern(&text);
        Ok(Spanned {
            value,
            span: t.span(),
        })
    }

    /// The paths of one wiring statement, after its status (or after `+ SHAPE x` of special
    /// wiring when `cont` continues the last path of `wires`). Pushes the paths to `wires`.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per item of the routing points"
    )]
    pub(super) fn paths(
        &mut self,
        c: &mut Cur<'_>,
        ctx: &'static str,
        status: WireStatus,
        shape: Option<&'static str>,
        wires: &mut Vec<Wire>,
        cont: bool,
    ) -> Result<(), Bad> {
        let special = ctx == SPECIAL;
        // The paths this call makes or continues, for the check of one-point paths.
        let from = wires.len().saturating_sub(usize::from(cont));
        if !cont {
            let layer = self.wire_name(c, "a layer name")?;
            let width = if special {
                Some(c.int("the route width")?)
            } else {
                None
            };
            wires.push(Wire::Path {
                status,
                layer,
                width,
                shape,
                items: PathItems::new(),
            });
        }
        // The last point of the current path, for `*`.
        let mut last: Option<Pt> = match wires.last() {
            Some(Wire::Path { items, .. }) => items.iter().rev().find_map(|i| match i {
                WireItem::Point { at, .. } | WireItem::Virtual(at, _) => Some(*at),
                _ => None,
            }),
            _ => None,
        };
        // The number of a `MASK` for the next wire, `RECT` or via.
        let mut mask: Option<Tok> = None;
        while let Some(t) = c.peek() {
            let w = c.text(t);
            if let Some(m) = mask
                && matches!(w, b"NEW" | b"VIRTUAL" | b"MASK")
            {
                return Err(stray_mask(m));
            }
            let item = match w {
                b"(" => {
                    let (at, ext, span) = Self::wire_point(c, last, true)?;
                    // Only a point after a via may repeat the last point (an extension).
                    let after_via = matches!(
                        wires.last(),
                        Some(Wire::Path { items, .. }) if matches!(items.last(), Some(WireItem::Via { .. }))
                    );
                    if last == Some(at) && !after_via {
                        return Err(Bad {
                            code: DEF0016,
                            why: "a route path has zero length: the point repeats the one before"
                                .into(),
                            span,
                        });
                    }
                    if let Some(p) = last
                        && p.x != at.x
                        && p.y != at.y
                    {
                        return Err(Bad {
                            code: DEF0015,
                            why: "a route path is neither horizontal nor vertical".into(),
                            span,
                        });
                    }
                    if last.is_none()
                        && let Some(m) = mask
                    {
                        return Err(bad("`MASK` needs a point before it", m.span()));
                    }
                    last = Some(at);
                    let mask = mask_of(c, mask.take())?;
                    WireItem::Point {
                        at,
                        ext,
                        mask,
                        span,
                    }
                }
                b"NEW" => {
                    c.next();
                    self.classify(ctx, "NEW", t.span());
                    let layer = self.wire_name(c, "a layer name")?;
                    let width = if special {
                        Some(c.int("the route width")?)
                    } else {
                        None
                    };
                    fit(wires);
                    wires.push(Wire::Path {
                        status,
                        layer,
                        width,
                        shape: None,
                        items: PathItems::new(),
                    });
                    last = None;
                    continue;
                }
                b"WIDTH" | b"RECT" | b"VIRTUAL" | b"MASK" | b"STYLE" | b"TAPER" | b"TAPERRULE"
                | b"SHIELD" | b"PROPERTY" => {
                    c.next();
                    let kw = std::str::from_utf8(w).unwrap_or_default();
                    match self.classify(ctx, kw, t.span()) {
                        Class::Supported => match w {
                            b"MASK" => {
                                mask = Some(c.word("a mask number")?);
                                continue;
                            }
                            b"WIDTH" => WireItem::Width(c.int("the wire width")?),
                            b"TAPER" => WireItem::Taper(None),
                            b"TAPERRULE" => {
                                WireItem::Taper(Some(self.wire_name(c, "a rule name")?))
                            }
                            b"RECT" => {
                                let open = c.expect("(")?;
                                let x1 = c.int("a coordinate")?;
                                let y1 = c.int("a coordinate")?;
                                let x2 = c.int("a coordinate")?;
                                let y2 = c.int("a coordinate")?;
                                let close = c.expect(")")?;
                                if last.is_none() {
                                    return Err(bad("`RECT` needs a point before it", t.span()));
                                }
                                WireItem::Rect(
                                    Pt { x: x1, y: y1 },
                                    Pt { x: x2, y: y2 },
                                    mask_of(c, mask.take())?,
                                    Span::from_range(open.start, close.end),
                                )
                            }
                            _ => {
                                if last.is_none() {
                                    return Err(bad("`VIRTUAL` needs a point before it", t.span()));
                                }
                                let (at, _, span) = Self::wire_point(c, last, false)?;
                                if last == Some(at) {
                                    return Err(Bad {
                                        code: DEF0016,
                                        why: "a VIRTUAL point repeats the point before it".into(),
                                        span,
                                    });
                                }
                                last = Some(at);
                                WireItem::Virtual(at, span)
                            }
                        },
                        Class::Error => return Err(skip_rest(c)),
                        _ => {
                            if w == b"PROPERTY" {
                                c.word("a property name")?;
                                c.next();
                            }
                            continue;
                        }
                    }
                }
                _ => {
                    // A via at the last point.
                    let name = self.wire_name(c, "a via name")?;
                    if last.is_none() {
                        return Err(bad("a via needs a point before it", name.span));
                    }
                    let orient = match c.peek() {
                        Some(o) if ORIENTS.iter().any(|k| c.is(o, k)) => Some(c.orient()?),
                        _ => None,
                    };
                    let array = if c.at("DO") {
                        let d = c.next().map_or(name.span, Tok::span);
                        if !special {
                            return Err(bad("a via array is special wiring only", d));
                        }
                        self.classify(ctx, "DO", d);
                        let nx = c.uint("the via count in x")?;
                        let by = c.expect("BY")?;
                        self.classify(ctx, "BY", by.span());
                        let ny = c.uint("the via count in y")?;
                        let st = c.expect("STEP")?;
                        self.classify(ctx, "STEP", st.span());
                        let sx = c.int("the via step in x")?;
                        let sy = c.int("the via step in y")?;
                        if nx == 0 || ny == 0 {
                            return Err(bad("a via array needs at least one via", d));
                        }
                        Some(Box::new((nx, ny, sx, sy)))
                    } else {
                        None
                    };
                    WireItem::Via {
                        name,
                        orient,
                        array,
                        mask: via_mask_of(c, mask.take())?,
                    }
                }
            };
            if let Some(Wire::Path { items, .. }) = wires.last_mut() {
                items.push(item);
            }
        }
        if let Some(m) = mask {
            return Err(stray_mask(m));
        }
        fit(wires);
        // A path of one point and nothing else has zero length.
        for w in wires.get(from..).unwrap_or_default() {
            if let Wire::Path { items, .. } = w
                && let [WireItem::Point { span, .. }] = items.as_slice()
            {
                return Err(Bad {
                    code: DEF0016,
                    why: "a route path has one point and no wire, via or rectangle".into(),
                    span: *span,
                });
            }
        }
        Ok(())
    }

    /// `( x y [ext] )`, with `*` taken from `last`. `ext` is false for a `VIRTUAL` point.
    fn wire_point(
        c: &mut Cur<'_>,
        last: Option<Pt>,
        ext: bool,
    ) -> Result<(Pt, Option<i32>, Span), Bad> {
        let open = c.expect("(")?;
        let coord = |c: &mut Cur<'_>, prev: Option<i32>| -> Result<i32, Bad> {
            if c.at("*") {
                let t = c.next().map_or(open.span(), Tok::span);
                return prev.ok_or_else(|| bad("`*` needs a point before it", t));
            }
            c.int("a coordinate")
        };
        let x = coord(c, last.map(|p| p.x))?;
        let y = coord(c, last.map(|p| p.y))?;
        let e = if ext && !c.at(")") {
            let e = c.int("an extension")?;
            if e < 0 {
                return Err(bad("an extension must be 0 or more", open.span()));
            }
            Some(e)
        } else {
            None
        };
        let close = c.expect(")")?;
        Ok((Pt { x, y }, e, Span::from_range(open.start, close.end)))
    }

    /// The regular wiring of a `NETS` option group that starts with a status keyword.
    pub(super) fn regular_wiring(
        &mut self,
        toks: &[Tok],
        span: Span,
        wires: &mut Vec<Wire>,
    ) -> Result<(), Bad> {
        let mut c = Cur::new(self.src, toks, span);
        let k = c.word("a status")?;
        let status = status_of(c.text(k)).ok_or_else(|| bad("expected a status", k.span()))?;
        self.paths(&mut c, "NETS wiring", status, None, wires, false)
    }

    /// Reads the next piece of the special net `k` into `toks`: up to a `+` outside
    /// parentheses, to the `;`, or, in a group of paths, to the `NEW` of the next path. So the
    /// tokens in memory are those of one path, however long the wiring of the net is. A
    /// piece of a head also ends at the connection that `align` follows ([`aligned`]).
    fn piece(
        &mut self,
        k: Tok,
        toks: &mut Vec<Tok>,
        piece: Piece,
        align: Option<usize>,
    ) -> Result<End, Halt> {
        let mut depth = 0_usize;
        let mut paths = piece == Piece::Path;
        loop {
            let t = self.stmt_tok(k)?;
            match t.kind {
                Kind::Semi => return Ok(End::Semi),
                Kind::Str => {}
                Kind::Word => match self.sc.bytes(t) {
                    b"(" => depth += 1,
                    b")" => {
                        depth = depth.saturating_sub(1);
                        if depth == 0
                            && piece == Piece::Head
                            && (toks.len() >= HEAD_TOKS
                                || align.is_some_and(|a| aligned(self.src, t.end, a)))
                        {
                            toks.push(t);
                            return Ok(End::Part(t));
                        }
                    }
                    b"+" if depth == 0 => return Ok(End::Plus(t)),
                    b"NEW" if depth == 0 && paths => return Ok(End::New(t)),
                    w if piece == Piece::Group && toks.is_empty() => {
                        paths = status_of(w).is_some() || w == b"SHAPE";
                    }
                    _ => {}
                },
            }
            toks.push(t);
        }
    }

    /// An entry of `SPECIALNETS`: the name is recorded; the wiring is read.
    pub(super) fn special_net(&mut self, dash: Tok) -> Flow {
        let mut toks = Vec::new();
        let (name, supply_pins, failed, end) = self.special_head(dash, &mut toks)?;
        let mut w = Wiring {
            st: Special::new(WireStatus::Routed, false),
            wires: crate::SpillingWires::new(self.scratch),
            spill: None,
            failed,
            skip: false,
            named: name.is_some(),
        };
        self.wiring_pieces(dash, end, &mut w, usize::MAX)?;
        let Wiring {
            mut st,
            mut wires,
            mut spill,
            mut failed,
            ..
        } = w;
        self.push_wires(&mut wires, st.wires.drain(..), &mut spill);
        if let Some(m) = st.mask.filter(|_| !failed) {
            self.report(stray_mask(m));
            failed = true;
        }
        let Some(name) = name.filter(|_| !failed) else {
            return Ok(());
        };
        if !supply_pins.is_empty() {
            self.special_supplies.push(SpecialSupply {
                name: name.clone(),
                use_: st.use_,
                pins: supply_pins,
            });
        }
        if !wires.is_empty() {
            self.keep_wiring(name, wires, spill);
        }
        Ok(())
    }

    /// Reads the pieces of the special net `dash` from `end` on, up to its `;` or the first
    /// `NEW` at `limit` or after, and gives the token that ended the last piece read. The
    /// pieces another thread read ahead are taken in as they are ([`super::parallel::Ahead`]).
    fn wiring_pieces(
        &mut self,
        dash: Tok,
        mut end: End,
        w: &mut Wiring,
        limit: usize,
    ) -> Result<End, Halt> {
        let mut toks = Vec::new();
        loop {
            toks.clear();
            let piece = match end {
                // A head is read whole by `special_head`.
                End::Semi | End::Part(_) => return Ok(end),
                End::Plus(t) => {
                    // The pieces before are read: the wiring of one net can be most of a file.
                    self.give_back(t.start);
                    Piece::Group
                }
                End::New(t) if t.start >= limit => return Ok(end),
                End::New(t) => {
                    if let Some(e) = self.take_ahead(t, w) {
                        end = e;
                        continue;
                    }
                    self.give_back(t.start);
                    toks.push(t);
                    Piece::Path
                }
            };
            let start = end;
            end = self.piece(dash, &mut toks, piece, None)?;
            if !w.named || (w.skip && piece == Piece::Path) {
                continue;
            }
            let st = &mut w.st;
            let ok = match start {
                End::Plus(plus) if toks.is_empty() => {
                    self.report(bad("`+` needs a keyword", plus.span()));
                    false
                }
                End::New(new) if !st.open => {
                    self.report(bad("`NEW` needs a path before it", new.span()));
                    false
                }
                End::New(new) => {
                    let mut c = Cur::new(self.src, &toks, piece_span(&toks, new));
                    let r = self.paths(&mut c, SPECIAL, st.path_status, None, &mut st.wires, true);
                    self.taken(r)
                }
                _ => self.special_option(&toks, st),
            };
            w.failed |= !ok;
            w.skip = !ok;
            // Only an open path may still change.
            let st = &mut w.st;
            let done = st.wires.len() - usize::from(st.open && !st.wires.is_empty());
            self.push_wires(&mut w.wires, st.wires.drain(..done), &mut w.spill);
        }
    }

    /// Takes in the pieces from the `NEW` at `t` on that another thread read, when it read
    /// them from the state the wiring `w` has there. Gives the token that ended them.
    fn take_ahead(&mut self, t: Tok, w: &mut Wiring) -> Option<End> {
        self.ahead.as_ref()?;
        if self.ahead_start(t.start, false) != Some(t.start) {
            return None;
        }
        let PartRead::Wiring(p) = self.ahead_take()? else {
            return None;
        };
        let st = &w.st;
        // The `NEW` checks the path before it as well: one of one point fails there.
        let one_point = matches!(
            st.wires.as_slice(),
            [Wire::Path { items, .. }] if matches!(items.as_slice(), [WireItem::Point { .. }])
        );
        let fits = w.named
            && !w.skip
            && st.open
            && st.wires.len() == 1
            && !one_point
            && st.once.is_none()
            && st.shape.is_none()
            && st.mask.is_none()
            && (st.use_.is_none() || p.w.st.use_.is_none())
            && self.tally.fits(&[&p.reader.tally]);
        if !fits {
            return None;
        }
        let WiringPart {
            reader: r,
            w: pw,
            end,
            resume,
            ..
        } = *p;
        let st = &mut w.st;
        let status = st.path_status;
        self.push_wires(&mut w.wires, st.wires.drain(..), &mut w.spill);
        if let Some(b) = pw.wires.into_builder() {
            let names = r.wire_names.list();
            if let Err(e) = w.wires.append(&b, names, &mut self.wire_names, status) {
                w.spill.get_or_insert(e);
            }
        }
        let st = &mut w.st;
        st.wires = pw.st.wires;
        for wire in &mut st.wires {
            crate::wires::set_status(wire, status);
        }
        if pw.st.path_status != crate::wires::UNSET {
            st.path_status = pw.st.path_status;
        }
        st.once = pw.st.once;
        st.shape = pw.st.shape;
        st.mask = pw.st.mask;
        st.open = pw.st.open;
        if pw.st.use_.is_some() {
            st.use_ = pw.st.use_;
        }
        w.failed |= pw.failed;
        w.skip = pw.skip;
        self.absorb_part(r, resume);
        self.ahead_names();
        #[cfg(test)]
        super::parallel::WIRING_TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(end)
    }

    /// Takes in the connections from the start of the next part on that another thread read,
    /// when that part starts after the connection that ends at `at`. Gives the token that
    /// ended them.
    fn take_head(
        &mut self,
        at: usize,
        pins: &mut Vec<Spanned<String>>,
        failed: &mut bool,
    ) -> Option<End> {
        // After an error the connections are not read.
        if *failed || self.ahead.is_none() {
            return None;
        }
        let s = self.ahead_start(at, true)?;
        if !aligned(self.src, at, s) {
            return None;
        }
        let PartRead::Head(p) = self.ahead_take()? else {
            return None;
        };
        let p = *p;
        if !self.tally.fits(&[&p.reader.tally]) {
            return None;
        }
        pins.extend(p.pins);
        *failed = p.failed;
        self.absorb_part(p.reader, p.resume);
        #[cfg(test)]
        super::parallel::HEADS_TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(p.end)
    }

    /// Takes in what the reader of a part read besides the model, and goes on at `resume`.
    fn absorb_part(&mut self, r: Reader<'_>, resume: usize) {
        self.diags.extend(r.diags);
        let _ = self.tally.absorb(r.tally);
        self.folds.absorb(r.folds);
        self.met.extend(r.met);
        self.names.extend(r.names);
        self.sc.seek(resume);
        self.give_back(resume);
    }

    /// Adds `ws` to `wires`; the first failure to write them out goes to `spill`.
    fn push_wires(
        &mut self,
        wires: &mut crate::SpillingWires,
        ws: impl Iterator<Item = Wire>,
        spill: &mut Option<std::io::Error>,
    ) {
        for w in ws {
            if let Err(e) = wires.push(&w, &mut self.wire_names) {
                spill.get_or_insert(e);
            }
        }
    }

    /// Keeps the wiring of the special net `name`, unless it could not be written out.
    fn keep_wiring(
        &mut self,
        name: Spanned<crate::model::NameBit>,
        wires: crate::SpillingWires,
        spill: Option<std::io::Error>,
    ) {
        let wiring = match spill {
            Some(e) => Err(e),
            None => wires.finish(),
        };
        match wiring {
            Ok(wiring) => self.special_wiring.push(SpecialNet { name, wiring }),
            Err(e) => self.report(Bad {
                code: DEF0019,
                why: format!(
                    "cannot write the wiring of net `{}` to the scratch folder: {e}",
                    short(name.value.name.as_bytes())
                ),
                span: name.span,
            }),
        }
    }

    /// The name and the connections of the special net `dash`, a part at a time, and the end of
    /// the head. The `( * pin )` connections bind the supply pins of the cells; the others are
    /// noted. True after an error.
    #[expect(clippy::type_complexity, reason = "the parts of one head")]
    fn special_head(
        &mut self,
        dash: Tok,
        toks: &mut Vec<Tok>,
    ) -> Result<(Option<Spanned<NameBit>>, Vec<Spanned<String>>, bool, End), Halt> {
        let align = self.ahead_start(dash.end, true);
        let mut end = self.piece(dash, toks, Piece::Head, align)?;
        let mut c = Cur::new(self.src, toks, piece_span(toks, dash));
        let name = match c.word("a net name") {
            Ok(t) => self.name_bit_of(t.span(), c.text(t)),
            Err(b) => Err(b),
        };
        let name = self.entry(name);
        let mut supply_pins: Vec<Spanned<String>> = Vec::new();
        let mut failed = name.is_none();
        if let Some(n) = &name {
            self.special.insert((n.value.name.clone(), n.value.bit));
        }
        loop {
            while !failed && c.peek().is_some() {
                match self.special_conn(&mut c) {
                    Ok(Some(p)) => supply_pins.push(p),
                    Ok(None) => {}
                    Err(b) => {
                        self.report(b);
                        failed = true;
                    }
                }
            }
            let End::Part(last) = end else {
                break;
            };
            // The connections before are read.
            self.give_back(last.end);
            toks.clear();
            if let Some(e) = self.take_head(last.end, &mut supply_pins, &mut failed) {
                end = e;
                c = Cur::new(self.src, toks, piece_span(toks, dash));
                continue;
            }
            let align = if failed {
                None
            } else {
                self.ahead_start(last.end, true)
            };
            end = self.piece(dash, toks, Piece::Head, align)?;
            c = Cur::new(self.src, toks, piece_span(toks, dash));
        }
        Ok((name, supply_pins, failed, end))
    }

    /// One option group of a special net, from its keyword. False after an error.
    fn special_option(&mut self, toks: &[Tok], st: &mut Special) -> bool {
        let Some((&first, rest)) = toks.split_first() else {
            return true;
        };
        let kw = self.kw(first);
        let span = piece_span(toks, first);
        let wiring = matches!(
            kw.as_str(),
            "SHAPE" | "RECT" | "VIA" | "POLYGON" | "MASK" | "PROPERTY" | "STYLE"
        );
        let ctx = if wiring { SPECIAL } else { "SPECIALNETS" };
        match self.classify(ctx, &kw, span) {
            Class::Supported => {}
            Class::Error => return false,
            _ => return true,
        }
        let mut c = Cur::new(self.src, rest, span);
        if kw == "USE" {
            let r = Self::use_value(&mut c, "NETS USE");
            return match self.entry(r) {
                Some(u) if st.use_.is_none() => {
                    st.use_ = Some(u);
                    true
                }
                Some(_) => {
                    self.report(dup("a special net has one USE", span));
                    false
                }
                None => false,
            };
        }
        let r = self.special_group(&kw, &mut c, st);
        self.taken(r)
    }

    /// `( * pin )` gives the pin name; `( comp pin )` and `( PIN pin )` are noted and give
    /// `None`.
    fn special_conn(&mut self, c: &mut Cur<'_>) -> Result<Option<Spanned<String>>, Bad> {
        let open = c.expect("(")?;
        // A `)` ends the connection: what follows is not read for it, so the connections are
        // read the same however the head is read in pieces.
        let short_conn = |t: Tok| {
            bad(
                "a connection needs a component name and a pin name",
                Span::from_range(open.start, t.end),
            )
        };
        let first = c.word("a component name")?;
        if c.is(first, ")") {
            return Err(short_conn(first));
        }
        let second = c.word("a pin name")?;
        if c.is(second, ")") {
            return Err(short_conn(second));
        }
        let close = match c.next() {
            Some(t) if c.is(t, ")") => t,
            Some(t) => {
                Self::skip_to_close(c);
                return Err(bad(
                    format!("unexpected `{}` in a connection", short(c.text(t))),
                    t.span(),
                ));
            }
            None => return Err(bad("a connection is missing its `)`", open.span())),
        };
        let span = Span::from_range(open.start, close.end);
        if c.is(first, "*") {
            self.classify("SPECIALNETS", "(* pin)", span);
            return Ok(Some(Spanned {
                value: String::from_utf8_lossy(c.text(second)).into_owned(),
                span: second.span(),
            }));
        }
        self.classify("SPECIALNETS", "(compName pinName)", span);
        Ok(None)
    }

    /// One supported option group of special wiring.
    fn special_group(&mut self, kw: &str, c: &mut Cur<'_>, st: &mut Special) -> Result<(), Bad> {
        if let Some(m) = st.mask
            && !matches!(kw, "SHAPE" | "RECT" | "VIA")
            // A status without a path belongs to the next shape, as the mask does.
            && (kw == "MASK" || c.peek().is_some())
        {
            return Err(stray_mask(m));
        }
        match kw {
            "MASK" => {
                st.mask = Some(c.word("a mask number")?);
                c.finish()?;
                st.open = false;
            }
            "COVER" | "FIXED" | "ROUTED" => {
                let status = status_of(kw.as_bytes()).unwrap_or(WireStatus::Routed);
                if c.peek().is_none() {
                    // The status of the next `RECT`, `POLYGON` or `VIA` only.
                    st.once = Some(status);
                    st.open = false;
                    return Ok(());
                }
                st.path_status = status;
                let shape = st.shape.take();
                self.paths(c, SPECIAL, status, shape, &mut st.wires, false)?;
                st.open = true;
            }
            "SHAPE" => {
                let t = c.word("a shape")?;
                let s = String::from_utf8_lossy(c.text(t)).into_owned();
                if self.classify("SPECIALNETS SHAPE", &s, t.span()) != Class::Supported {
                    return Err(bad(format!("`{s}` is not a shape"), t.span()));
                }
                let shape = self
                    .classes
                    .row("SPECIALNETS SHAPE", &s)
                    .map(|row| row.name);
                let continues = st.open
                    && matches!(st.wires.last(), Some(Wire::Path { items, shape: None, .. }) if items.is_empty());
                if continues {
                    if let Some(Wire::Path { shape: ps, .. }) = st.wires.last_mut() {
                        *ps = shape;
                    }
                    self.paths(c, SPECIAL, st.path_status, None, &mut st.wires, true)?;
                } else {
                    c.finish()?;
                    st.shape = shape;
                    st.open = false;
                }
            }
            "RECT" => {
                let layer = self.wire_name(c, "a layer name")?;
                let a = c.point()?;
                let b = c.point()?;
                c.finish()?;
                let status = self.default_status(st.once.take(), "RECT", layer.span);
                st.wires.push(Wire::Rect {
                    status,
                    layer,
                    corners: (a, b),
                    shape: st.shape.take(),
                    mask: mask_of(c, st.mask.take())?,
                });
                st.open = false;
            }
            _ => {
                // `VIA viaName [orient] pt ...`.
                let name = self.wire_name(c, "a via name")?;
                let orient = match c.peek() {
                    Some(o) if ORIENTS.iter().any(|k| c.is(o, k)) => Some(c.orient()?),
                    _ => None,
                };
                let mut at = Vec::new();
                let mut last = None;
                while c.peek().is_some() {
                    let (p, _, _) = Self::wire_point(c, last, false)?;
                    last = Some(p);
                    at.push(p);
                }
                if at.is_empty() {
                    return Err(bad("`VIA` needs a point", name.span));
                }
                let status = self.default_status(st.once.take(), "VIA", name.span);
                st.wires.push(Wire::Vias {
                    status,
                    name,
                    orient,
                    at,
                    shape: st.shape.take(),
                    mask: via_mask_of(c, st.mask.take())?,
                });
                st.open = false;
            }
        }
        Ok(())
    }

    /// An entry of `VIAS`.
    pub(super) fn via_entry(&mut self, dash: Tok) -> Flow {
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
        let name = c.name("a via name").and_then(|n| c.finish().map(|()| n));
        let Some(name) = self.entry(name) else {
            return Ok(());
        };
        let mut via = DefVia {
            name,
            rects: Vec::new(),
            rule: None,
        };
        let mut failed = false;
        let mut groups = groups.into_iter().peekable();
        while let Some(mut g) = groups.next() {
            let kw = self.kw(toks[g.start]);
            // `RECT layerName + MASK maskNum pt pt` is one option.
            if kw == "RECT"
                && let Some(m) = groups.next_if(|m| self.kw(toks[m.start]) == "MASK")
            {
                self.classify("VIAS", "MASK", toks[m.start].span());
                g.end = m.end;
            }
            let gspan = group_span(&toks, &g);
            match self.classify("VIAS", &kw, gspan) {
                Class::Supported => {
                    let mut gc = Cur::new(src, &toks[g.range()], gspan);
                    let r = Self::via_option(&kw, &mut gc, &mut via);
                    failed |= self.entry(r).is_none();
                }
                Class::Error => failed = true,
                _ => {}
            }
        }
        if let Some(r) = &via.rule {
            let missing: Vec<&str> = [
                ("CUTSIZE", r.cut_size.is_none()),
                ("LAYERS", r.layers.is_none()),
                ("CUTSPACING", r.cut_spacing.is_none()),
                ("ENCLOSURE", r.enclosure.is_none()),
            ]
            .into_iter()
            .filter_map(|(k, m)| m.then_some(k))
            .collect();
            if !missing.is_empty() {
                self.report(bad(
                    format!("a via with `VIARULE` has no {}", missing.join(", ")),
                    span,
                ));
                failed = true;
            }
            if !via.rects.is_empty() {
                self.report(bad("a via with `VIARULE` has no `RECT`", span));
                failed = true;
            }
        } else if via.rects.is_empty() && !failed {
            self.report(bad("a via has no `RECT` and no `VIARULE`", span));
            failed = true;
        }
        if !failed {
            self.vias.push(via);
        }
        Ok(())
    }

    /// One supported option of a `VIAS` entry.
    fn via_option(kw: &str, c: &mut Cur<'_>, via: &mut DefVia) -> Result<(), Bad> {
        let pt = |c: &mut Cur<'_>| -> Result<Pt, Bad> {
            Ok(Pt {
                x: c.int("a value")?,
                y: c.int("a value")?,
            })
        };
        if kw == "RECT" {
            let layer = c.name("a layer name")?;
            let mask = if c.at("+") {
                c.next();
                c.expect("MASK")?;
                let t = c.word("a mask number")?;
                mask_of(c, Some(t))?
            } else {
                None
            };
            let a = c.point()?;
            let b = c.point()?;
            c.finish()?;
            via.rects.push((layer, mask, a, b));
            return Ok(());
        }
        if kw == "MASK" {
            return Err(bad(
                "`MASK` needs `+ RECT layerName` before it",
                c.end_span(),
            ));
        }
        if kw == "VIARULE" {
            let rule = c.name("a via rule name")?;
            c.finish()?;
            via.rule = Some(DefViaRule {
                rule: rule.value,
                cut_size: None,
                layers: None,
                cut_spacing: None,
                enclosure: None,
                rowcol: None,
                origin: None,
                offset: None,
                pattern: None,
            });
            return Ok(());
        }
        let span = c.end_span();
        let Some(r) = via.rule.as_mut() else {
            return Err(bad(format!("`{kw}` needs `+ VIARULE` before it"), span));
        };
        match kw {
            "CUTSIZE" => r.cut_size = Some(pt(c)?),
            "CUTSPACING" => r.cut_spacing = Some(pt(c)?),
            "ORIGIN" => r.origin = Some(pt(c)?),
            "ENCLOSURE" => r.enclosure = Some((pt(c)?, pt(c)?)),
            "OFFSET" => r.offset = Some((pt(c)?, pt(c)?)),
            "LAYERS" => {
                r.layers = Some([
                    c.name("a layer name")?,
                    c.name("a layer name")?,
                    c.name("a layer name")?,
                ]);
            }
            "ROWCOL" => {
                let rows = c.uint("the cut rows")?;
                let cols = c.uint("the cut columns")?;
                if rows == 0 || cols == 0 {
                    return Err(bad("`ROWCOL` needs at least one row and column", span));
                }
                r.rowcol = Some((rows, cols));
            }
            _ => {
                let t = c.word("a cut pattern")?;
                r.pattern = Some(unescape(c.text(t)));
            }
        }
        c.finish()
    }

    /// `GCELLGRID {X | Y} start DO n STEP space ;`.
    /// `- ruleName {+ LAYER layer WIDTH width ...} ... ;` of the `NONDEFAULTRULES` section. The
    /// wire widths are read; everything else of a rule is classified and skipped.
    pub(super) fn nondefault_rule(&mut self, dash: Tok) -> Flow {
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
        let name = c.name("a rule name").and_then(|n| c.finish().map(|()| n));
        let Some(name) = self.entry(name) else {
            return Ok(());
        };
        let mut layers = Vec::new();
        for g in &groups {
            let kw = self.kw(toks[g.start]);
            let gspan = group_span(&toks, g);
            if self.classify("NONDEFAULTRULES", &kw, gspan) != Class::Supported {
                continue;
            }
            let mut gc = Cur::new(src, &toks[g.range()], gspan);
            let r = (|| {
                let layer = gc.name("a layer name")?;
                let mut width = None;
                while let Some(t) = gc.next() {
                    let word = gc.text(t).to_ascii_uppercase();
                    let word = String::from_utf8_lossy(&word).into_owned();
                    match self.classify("NONDEFAULTRULES LAYER", &word, t.span()) {
                        Class::Supported => width = Some(gc.int("the wire width")?),
                        _ => {
                            gc.next();
                        }
                    }
                }
                match width {
                    Some(v) => Ok((layer, v)),
                    None => Err(bad("a layer of a non-default rule needs `WIDTH`", gspan)),
                }
            })();
            if let Some(l) = self.entry(r) {
                layers.push(l);
            }
        }
        self.nondefault_rules
            .push(crate::model::NonDefaultRule { name, layers });
        Ok(())
    }

    pub(super) fn gcellgrid(&mut self, k: Tok) -> Flow {
        let (toks, semi) = self.collect(k)?;
        let span = Span::from_range(k.start, semi.end);
        let r = self.parse_gcell(&toks, span);
        if let Some(line) = self.entry(r) {
            self.gcell_grid.push(Spanned { value: line, span });
        }
        Ok(())
    }

    fn parse_gcell(&mut self, toks: &[Tok], span: Span) -> Result<GcellLine, Bad> {
        let mut c = Cur::new(self.src, toks, span);
        let d = c.word("`X` or `Y`")?;
        let axis = match c.text(d) {
            b"X" => DefTrackDir::X,
            b"Y" => DefTrackDir::Y,
            other => {
                return Err(bad(
                    format!("expected `X` or `Y`, found `{}`", short(other)),
                    d.span(),
                ));
            }
        };
        self.meet("GCELLGRID", if axis == DefTrackDir::X { "X" } else { "Y" });
        let start = c.int("a coordinate")?;
        c.expect("DO")?;
        let count = c.uint("the line count")?;
        c.expect("STEP")?;
        let step = c.int("the line step")?;
        c.finish()?;
        self.meet("GCELLGRID", "DO");
        self.meet("GCELLGRID", "STEP");
        if count == 0 || step < 1 {
            return Err(bad(
                "a GCELLGRID needs at least one line and a step of at least 1",
                span,
            ));
        }
        Ok(GcellLine {
            axis,
            start,
            count,
            step,
        })
    }
}

/// Moves `c` to its end and gives the marker of an error that was already reported (an empty
/// message), which [`Reader::taken`] does not report again.
fn skip_rest(c: &mut Cur<'_>) -> Bad {
    while c.next().is_some() {}
    Bad {
        code: crate::codes::DEF0002,
        why: String::new(),
        span: c.end_span(),
    }
}

impl Reader<'_> {
    /// The status of a special `RECT` or `VIA`: the one given, else `ROUTED` with a note
    /// (LEF/DEF 6.0, Special Wiring Statement: "If the route status is not specified, it is
    /// considered as + ROUTED").
    fn default_status(&mut self, given: Option<WireStatus>, kw: &str, span: Span) -> WireStatus {
        given.unwrap_or_else(|| {
            self.folds
                .add(DEF0013, "SPECIALNETS wiring", kw, span, || {
                    format!(
                        "a special `{kw}` without a status is ROUTED (LEF/DEF 6.0, Special Wiring Statement)"
                    )
                });
            WireStatus::Routed
        })
    }

    /// Reports the error of `r` unless it was reported already; true when `r` is `Ok`.
    pub(super) fn taken(&mut self, r: Result<(), Bad>) -> bool {
        match r {
            Ok(()) => true,
            Err(b) if b.why.is_empty() => false,
            Err(b) => {
                self.report(b);
                false
            }
        }
    }
}
