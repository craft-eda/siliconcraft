//! The ISPD 2008 global routing contest files: the input problem (a variation of the `Labyrinth`
//! format) and the route output (a variation of the `BoxRouter` format). Reference: the contest
//! page <https://www.ispd.cc/contests/08/ispd08rc.html> (section "Input/Output Format") and its
//! evaluation script `eval2008.pl`, which defines what a file may hold.
//!
//! The problem reader stores what the text holds, in file order, with layers counted from 1 as
//! the file has them. Nothing is allocated by a count read from the file: the net and pin lists
//! grow with the lines that are present. The route reader and writer use the same numbers, in
//! database units, so a route written and read back equals the route in memory.

pub mod constructs;

use std::io;
use std::ops::Range;

pub use crate::codes::{
    IGR0001, IGR0002, IGR0003, IGR0004, IGR0005, IGR0006, IGR0101, IGR0102, IGR0103, IGR0104,
};
pub use constructs::CONSTRUCTS;

use craft_api::diag::{Code, Diagnostic};

use craft_format::{ReadResult, Span, check_len};

/// The inventory of the format: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/ispd08-inventory.tsv");

/// The versions of the references that inventory entries cite.
pub const VERSIONS: &[&str] = &["ISPD2008"];

/// The route constructs [`write()`] emits. Round trip: [`read_route`] of the text gives the nets
/// that were written.
pub const WRITTEN: &[(&str, &str)] = &[
    ("route", "net_header"),
    ("route", "segment"),
    ("route", "net_end"),
];

/// The most tiles per axis: a position is a `u16` in the router.
pub const MAX_TILES: u32 = 65_535;

/// The most layers.
pub const MAX_LAYERS: u32 = 255;

/// A pin: a position in database units and a layer from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    /// X in database units.
    pub x: u32,
    /// Y in database units.
    pub y: u32,
    /// The layer, from 1.
    pub layer: u32,
}

/// A net: its pins are `Problem::pins[pins]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Net<'a> {
    /// The name, as the file has it.
    pub name: &'a str,
    /// The identifier of the file.
    pub id: u32,
    /// The minimum width of the net on every layer.
    pub minimum_width: u32,
    /// The range of its pins in [`Problem::pins`].
    pub pins: Range<u32>,
}

/// A tile and a layer: column and row from 0, layer from 1.
pub type TileLayer = (u32, u32, u32);

/// A capacity adjustment: the absolute capacity of the edge between two adjacent tiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adjustment {
    /// One tile (column, row, layer from 1).
    pub from: TileLayer,
    /// The other tile.
    pub to: TileLayer,
    /// The capacity of the edge, in the units of the layer capacities.
    pub capacity: u32,
}

/// A global routing problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem<'a> {
    /// Tiles along x.
    pub tiles_x: u32,
    /// Tiles along y.
    pub tiles_y: u32,
    /// Capacity of an edge between vertically adjacent tiles, per layer.
    pub vertical_capacity: Vec<u32>,
    /// Capacity of an edge between horizontally adjacent tiles, per layer.
    pub horizontal_capacity: Vec<u32>,
    /// Minimum wire width per layer.
    pub minimum_width: Vec<u32>,
    /// Minimum wire spacing per layer.
    pub minimum_spacing: Vec<u32>,
    /// Via spacing per layer.
    pub via_spacing: Vec<u32>,
    /// The lower-left corner of the region.
    pub lower_left: (u32, u32),
    /// Tile width and height.
    pub tile: (u32, u32),
    /// The nets in file order.
    pub nets: Vec<Net<'a>>,
    /// The pins of all nets, net after net.
    pub pins: Vec<Pin>,
    /// The capacity adjustments in file order.
    pub adjustments: Vec<Adjustment>,
}

impl Problem<'_> {
    /// The number of layers.
    #[must_use]
    pub fn layers(&self) -> usize {
        self.vertical_capacity.len()
    }

    /// The pins of net `k`.
    #[must_use]
    pub fn pins_of(&self, k: usize) -> &[Pin] {
        let r = &self.nets[k].pins;
        &self.pins[r.start as usize..r.end as usize]
    }

    /// Whether net `k` is wider than the minimum width of some layer. The evaluation script
    /// charges every edge of a net `max(net width, layer width) + layer spacing`, so a net that
    /// is wider needs more than the capacity model of a layer gives it.
    #[must_use]
    pub fn is_wide(&self, k: usize) -> bool {
        self.minimum_width
            .iter()
            .any(|&w| self.nets[k].minimum_width > w)
    }

    /// The tile (column, row) that holds a point: `floor((p - lower_left) / tile)`, as the
    /// evaluation script computes it.
    #[must_use]
    pub fn tile_of(&self, x: u32, y: u32) -> (u32, u32) {
        (
            x.saturating_sub(self.lower_left.0) / self.tile.0.max(1),
            y.saturating_sub(self.lower_left.1) / self.tile.1.max(1),
        )
    }

    /// The point of a tile centre in database units, the form the route output uses.
    #[must_use]
    pub fn centre(&self, col: u32, row: u32) -> (u32, u32) {
        (
            self.lower_left.0 + col * self.tile.0 + self.tile.0 / 2,
            self.lower_left.1 + row * self.tile.1 + self.tile.1 / 2,
        )
    }
}

/// One line: the text, its start and its span.
struct Line<'a> {
    text: &'a str,
    span: Span,
}

struct Lines<'a> {
    inner: std::str::SplitInclusive<'a, char>,
    at: usize,
}

impl<'a> Lines<'a> {
    fn new(src: &'a str) -> Self {
        Lines {
            inner: src.split_inclusive('\n'),
            at: 0,
        }
    }

    /// The next line that is not blank.
    fn next_content(&mut self) -> Option<Line<'a>> {
        loop {
            let full = self.inner.next()?;
            let start = self.at;
            self.at += full.len();
            let text = full.trim();
            if !text.is_empty() {
                return Some(Line {
                    text,
                    span: Span::from_range(start, start + full.trim_end().len()),
                });
            }
        }
    }
}

fn fail(file: &str, line: &Line<'_>, code: Code, msg: String) -> Vec<Diagnostic> {
    vec![Diagnostic::new(code, msg).at(line.span.loc(file))]
}

/// The numbers of a line after `skip` leading words, or `None` when one is not an unsigned
/// 32-bit number.
fn numbers(line: &str, skip: usize) -> Option<Vec<u32>> {
    line.split_ascii_whitespace()
        .skip(skip)
        .map(|w| w.parse::<u32>().ok())
        .collect()
}

/// A header line `<words> n n n ...`: the words must match, `None` otherwise.
fn header(line: &str, words: &[&str]) -> Option<Vec<u32>> {
    let mut it = line.split_ascii_whitespace();
    for w in words {
        if it.next()? != *w {
            return None;
        }
    }
    it.map(|w| w.parse::<u32>().ok()).collect()
}

/// Reads a problem file.
///
/// # Errors
///
/// `IO0001` for a file beyond the range of a span, `IGR0001` for a line that fits no form,
/// `IGR0002` for a value the format cannot hold (a count that does not match the layers, a zero
/// tile, a pin outside the region or its layers), `IGR0003` for a capacity adjustment that does
/// not join two adjacent tiles of one layer, `IGR0004` for a net name used twice.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass over the lines of the format, a line form at a time"
)]
pub fn read<'a>(src: &'a str, file: &str) -> ReadResult<Problem<'a>> {
    check_len(src.as_bytes(), file).map_err(|d| vec![d])?;
    let mut lines = Lines::new(src);
    let mut notes = Vec::new();
    let end = Span::from_range(src.len(), src.len());
    let eof = |what: &str| {
        vec![Diagnostic::new(IGR0001, format!("the file ends before {what}")).at(end.loc(file))]
    };

    let l = lines.next_content().ok_or_else(|| eof("`grid`"))?;
    let g = header(l.text, &["grid"]).filter(|g| g.len() == 3);
    let Some(g) = g else {
        return Err(fail(
            file,
            &l,
            IGR0001,
            format!("expected `grid x y layers`, found `{}`", l.text),
        ));
    };
    let (tiles_x, tiles_y, layers) = (g[0], g[1], g[2]);
    if tiles_x == 0 || tiles_y == 0 || tiles_x > MAX_TILES || tiles_y > MAX_TILES {
        return Err(fail(
            file,
            &l,
            IGR0002,
            format!(
                "the grid {tiles_x} x {tiles_y} is not between 1 and {MAX_TILES} tiles per axis"
            ),
        ));
    }
    if layers == 0 || layers > MAX_LAYERS {
        return Err(fail(
            file,
            &l,
            IGR0002,
            format!("{layers} layers is not between 1 and {MAX_LAYERS}"),
        ));
    }

    let mut per_layer: Vec<Vec<u32>> = Vec::new();
    for words in [
        &["vertical", "capacity"][..],
        &["horizontal", "capacity"],
        &["minimum", "width"],
        &["minimum", "spacing"],
        &["via", "spacing"],
    ] {
        let want = words.join(" ");
        let l = lines
            .next_content()
            .ok_or_else(|| eof(&format!("`{want}`")))?;
        let Some(v) = header(l.text, words) else {
            return Err(fail(
                file,
                &l,
                IGR0001,
                format!("expected `{want}` and numbers, found `{}`", l.text),
            ));
        };
        if v.len() != layers as usize {
            return Err(fail(
                file,
                &l,
                IGR0002,
                format!("`{want}` has {} values for {layers} layers", v.len()),
            ));
        }
        per_layer.push(v);
    }

    // The origin and the tile size: one line of four numbers, or two lines of two.
    let l = lines
        .next_content()
        .ok_or_else(|| eof("the origin and the tile size"))?;
    let mut o = numbers(l.text, 0).filter(|v| v.len() == 4 || v.len() == 2);
    if o.as_ref().is_some_and(|v| v.len() == 2) {
        let l2 = lines.next_content().ok_or_else(|| eof("the tile size"))?;
        match numbers(l2.text, 0).filter(|v| v.len() == 2) {
            Some(t) => o = o.map(|v| vec![v[0], v[1], t[0], t[1]]),
            None => {
                return Err(fail(
                    file,
                    &l2,
                    IGR0001,
                    format!("expected `tile_width tile_height`, found `{}`", l2.text),
                ));
            }
        }
    }
    let Some(o) = o else {
        return Err(fail(
            file,
            &l,
            IGR0001,
            format!(
                "expected `lower_left_x lower_left_y tile_width tile_height`, found `{}`",
                l.text
            ),
        ));
    };
    let (lower_left, tile) = ((o[0], o[1]), (o[2], o[3]));
    if tile.0 == 0 || tile.1 == 0 {
        return Err(fail(
            file,
            &l,
            IGR0002,
            "a tile has no width or height".into(),
        ));
    }
    let fits = |lo: u32, t: u32, n: u32| {
        u64::from(lo) + u64::from(t) * u64::from(n) <= u64::from(i32::MAX as u32)
    };
    if !fits(lower_left.0, tile.0, tiles_x) || !fits(lower_left.1, tile.1, tiles_y) {
        return Err(fail(
            file,
            &l,
            IGR0002,
            "the region reaches beyond 2^31 database units".into(),
        ));
    }

    let l = lines.next_content().ok_or_else(|| eof("`num net`"))?;
    let n = header(l.text, &["num", "net"]).filter(|v| v.len() == 1);
    let Some(n) = n else {
        return Err(fail(
            file,
            &l,
            IGR0001,
            format!("expected `num net count`, found `{}`", l.text),
        ));
    };
    let net_count = n[0];

    let mut p = Problem {
        tiles_x,
        tiles_y,
        vertical_capacity: Vec::new(),
        horizontal_capacity: Vec::new(),
        minimum_width: Vec::new(),
        minimum_spacing: Vec::new(),
        via_spacing: Vec::new(),
        lower_left,
        tile,
        nets: Vec::new(),
        pins: Vec::new(),
        adjustments: Vec::new(),
    };
    let mut it = per_layer.into_iter();
    p.vertical_capacity = it.next().unwrap_or_default();
    p.horizontal_capacity = it.next().unwrap_or_default();
    p.minimum_width = it.next().unwrap_or_default();
    p.minimum_spacing = it.next().unwrap_or_default();
    p.via_spacing = it.next().unwrap_or_default();

    let x_end = u64::from(lower_left.0) + u64::from(tile.0) * u64::from(tiles_x);
    let y_end = u64::from(lower_left.1) + u64::from(tile.1) * u64::from(tiles_y);
    let mut names = std::collections::HashSet::new();
    for _ in 0..net_count {
        let l = lines
            .next_content()
            .ok_or_else(|| eof("the nets that `num net` announces"))?;
        let w: Vec<&str> = l.text.split_ascii_whitespace().collect();
        let h = (w.len() == 4)
            .then(|| numbers(l.text, 1))
            .flatten()
            .filter(|v| v.len() == 3);
        let Some(h) = h else {
            return Err(fail(
                file,
                &l,
                IGR0001,
                format!("expected `name id pins minimum_width`, found `{}`", l.text),
            ));
        };
        if !names.insert(w[0]) {
            return Err(fail(
                file,
                &l,
                IGR0004,
                format!("the net `{}` appears twice", w[0]),
            ));
        }
        let too_many = || {
            fail(
                file,
                &l,
                IGR0002,
                format!("the pins up to net `{}` are more than 2^32 - 1", w[0]),
            )
        };
        let first = u32::try_from(p.pins.len()).map_err(|_| too_many())?;
        for _ in 0..h[1] {
            let pl = lines
                .next_content()
                .ok_or_else(|| eof(&format!("the pins of net `{}`", w[0])))?;
            let Some(v) = numbers(pl.text, 0).filter(|v| v.len() == 3) else {
                return Err(fail(
                    file,
                    &pl,
                    IGR0001,
                    format!("expected `x y layer`, found `{}`", pl.text),
                ));
            };
            let pin = Pin {
                x: v[0],
                y: v[1],
                layer: v[2],
            };
            if pin.layer == 0 || pin.layer > layers {
                return Err(fail(
                    file,
                    &pl,
                    IGR0002,
                    format!("pin layer {} is not between 1 and {layers}", pin.layer),
                ));
            }
            if pin.x < lower_left.0
                || pin.y < lower_left.1
                || u64::from(pin.x) >= x_end
                || u64::from(pin.y) >= y_end
            {
                return Err(fail(
                    file,
                    &pl,
                    IGR0002,
                    format!(
                        "the pin ({}, {}) of net `{}` is outside the routing region",
                        pin.x, pin.y, w[0]
                    ),
                ));
            }
            p.pins.push(pin);
        }
        let last = u32::try_from(p.pins.len()).map_err(|_| too_many())?;
        p.nets.push(Net {
            name: w[0],
            id: h[0],
            minimum_width: h[2],
            pins: first..last,
        });
    }

    // The adjustments: groups of a count line and that many lines, as many groups as the file
    // has (the evaluation script reads them in a loop; a later line sets the edge again). A file
    // may end after the nets.
    let mut groups = 0_usize;
    while let Some(l) = lines.next_content() {
        groups += 1;
        let c = numbers(l.text, 0).filter(|v| v.len() == 1);
        let Some(c) = c else {
            return Err(fail(
                file,
                &l,
                IGR0001,
                format!(
                    "expected the number of capacity adjustments, found `{}`",
                    l.text
                ),
            ));
        };
        for _ in 0..c[0] {
            let al = lines
                .next_content()
                .ok_or_else(|| eof("the capacity adjustments that the count announces"))?;
            let Some(v) = numbers(al.text, 0).filter(|v| v.len() == 7) else {
                return Err(fail(
                    file,
                    &al,
                    IGR0001,
                    format!(
                        "expected `column row layer column row layer capacity`, found `{}`",
                        al.text
                    ),
                ));
            };
            let (a, b) = ((v[0], v[1], v[2]), (v[3], v[4], v[5]));
            let steps = u64::from(a.0.abs_diff(b.0)) + u64::from(a.1.abs_diff(b.1));
            let adjacent = a.2 == b.2 && steps == 1;
            let inside = |t: TileLayer| t.0 < tiles_x && t.1 < tiles_y && t.2 >= 1 && t.2 <= layers;
            if !adjacent || !inside(a) || !inside(b) {
                return Err(fail(
                    file,
                    &al,
                    IGR0003,
                    format!(
                        "`{}` does not join two adjacent tiles of one layer inside the grid",
                        al.text
                    ),
                ));
            }
            p.adjustments.push(Adjustment {
                from: a,
                to: b,
                capacity: v[6],
            });
        }
    }
    if groups == 0 {
        notes.push(
            Diagnostic::new(
                IGR0005,
                "the file has no capacity adjustment count; it has no adjustments".to_owned(),
            )
            .at(end.loc(file)),
        );
    }
    let wide = (0..p.nets.len()).filter(|&k| p.is_wide(k)).count();
    if let Some(k) = (0..p.nets.len()).find(|&k| p.is_wide(k)) {
        notes.push(Diagnostic::new(
            IGR0006,
            format!(
                "{wide} nets are wider than the minimum width of a layer; the first is `{}` with width {}",
                p.nets[k].name, p.nets[k].minimum_width
            ),
        ));
    }
    Ok((p, notes))
}

/// A point of a route in database units, with the layer from 1.
pub type Point3 = (u32, u32, u32);

/// A straight piece of a route: along x, along y or between layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    /// One end.
    pub from: Point3,
    /// The other end.
    pub to: Point3,
}

impl Segment {
    fn is_straight(&self) -> bool {
        let (a, b) = (self.from, self.to);
        let differing = u32::from(a.0 != b.0) + u32::from(a.1 != b.1) + u32::from(a.2 != b.2);
        differing == 1
    }
}

/// The route of one net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteNet<'a> {
    /// The net name.
    pub name: &'a str,
    /// The identifier of the net.
    pub id: u32,
    /// The segments in order.
    pub segments: Vec<Segment>,
}

/// Writes route output: per net `name id segments`, one `(x,y,l)-(x,y,l)` line per segment
/// and `!`. Reading the text back gives the same nets.
///
/// # Errors
///
/// The error of `out`; a segment that is not a straight line gives `IGR0102`, a segment on
/// layer 0 gives `IGR0104`, both as an `io::ErrorKind::InvalidInput` error.
pub fn write<'a, W: io::Write>(
    out: &mut W,
    nets: impl IntoIterator<Item = &'a RouteNet<'a>>,
) -> io::Result<()> {
    for n in nets {
        writeln!(out, "{} {} {}", n.name, n.id, n.segments.len())?;
        for s in &n.segments {
            if s.from.2 == 0 || s.to.2 == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "IGR0104: a segment of net `{}` is on layer 0, layers count from 1: {:?}",
                        n.name, s
                    ),
                ));
            }
            if !s.is_straight() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "IGR0102: a segment of net `{}` is not a straight line: {:?}",
                        n.name, s
                    ),
                ));
            }
            writeln!(
                out,
                "({},{},{})-({},{},{})",
                s.from.0, s.from.1, s.from.2, s.to.0, s.to.1, s.to.2
            )?;
        }
        writeln!(out, "!")?;
    }
    Ok(())
}

/// Parses `(x,y,l)`.
fn point(s: &str) -> Option<Point3> {
    let s = s.strip_prefix('(')?.strip_suffix(')')?;
    let mut it = s.split(',');
    let p = (
        it.next()?.trim().parse().ok()?,
        it.next()?.trim().parse().ok()?,
        it.next()?.trim().parse().ok()?,
    );
    it.next().is_none().then_some(p)
}

/// Reads a route output file. The nets come in file order.
///
/// # Errors
///
/// `IO0001` for a file beyond the range of a span, `IGR0101` for a line that fits no form or a
/// net that is not closed, `IGR0102` for a segment that is not a straight line (a diagonal or
/// of length zero), `IGR0104` for a segment on layer 0. A segment count that does not match the
/// segments is the note `IGR0103`.
pub fn read_route<'a>(src: &'a str, file: &str) -> ReadResult<Vec<RouteNet<'a>>> {
    check_len(src.as_bytes(), file).map_err(|d| vec![d])?;
    let mut lines = Lines::new(src);
    let mut nets = Vec::new();
    let mut notes = Vec::new();
    let end = Span::from_range(src.len(), src.len());
    while let Some(h) = lines.next_content() {
        let w: Vec<&str> = h.text.split_ascii_whitespace().collect();
        let nums = (w.len() == 2 || w.len() == 3)
            .then(|| numbers(h.text, 1))
            .flatten();
        let Some(nums) = nums else {
            return Err(fail(
                file,
                &h,
                IGR0101,
                format!("expected `name id [segments]`, found `{}`", h.text),
            ));
        };
        let mut net = RouteNet {
            name: w[0],
            id: nums[0],
            segments: Vec::new(),
        };
        loop {
            let Some(l) = lines.next_content() else {
                return Err(vec![
                    Diagnostic::new(
                        IGR0101,
                        format!("the file ends inside the route of net `{}`", net.name),
                    )
                    .at(end.loc(file)),
                ]);
            };
            if l.text == "!" {
                break;
            }
            let seg = l.text.split_once('-').and_then(|(a, b)| {
                Some(Segment {
                    from: point(a.trim())?,
                    to: point(b.trim())?,
                })
            });
            let Some(seg) = seg else {
                return Err(fail(
                    file,
                    &l,
                    IGR0101,
                    format!(
                        "expected `(x,y,layer)-(x,y,layer)` or `!`, found `{}`",
                        l.text
                    ),
                ));
            };
            if seg.from.2 == 0 || seg.to.2 == 0 {
                return Err(fail(
                    file,
                    &l,
                    IGR0104,
                    format!("`{}` is on layer 0; layers count from 1", l.text),
                ));
            }
            if !seg.is_straight() {
                return Err(fail(
                    file,
                    &l,
                    IGR0102,
                    format!("`{}` is not a straight line", l.text),
                ));
            }
            net.segments.push(seg);
        }
        if let Some(n) = nums.get(1).filter(|&&n| n as usize != net.segments.len()) {
            notes.push(
                Diagnostic::new(
                    IGR0103,
                    format!(
                        "net `{}` announces {n} segments and has {}",
                        net.name,
                        net.segments.len()
                    ),
                )
                .at(h.span.loc(file)),
            );
        }
        nets.push(net);
    }
    Ok((nets, notes))
}

#[cfg(test)]
mod tests;
