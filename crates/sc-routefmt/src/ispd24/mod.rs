//! The ISPD 2024 global routing contest files: the routing resource file (`.cap`), the net
//! information file (`.net`) and the global routing solution. Reference: the contest paper
//! (R. Liang, A. Agnesina, W.-H. Liu and H. Ren, "GPU/ML-Enhanced Large Scale Global Routing
//! Contest", ISPD 2024, doi 10.1145/3626184.3639693), section 2 (the solution) and appendices A
//! and B (the two input files), and the evaluator of the contest, which defines what a file may
//! hold.
//!
//! The readers store what the text holds, in file order, with layers counted from 0 as the
//! files have them. Nothing is allocated by a count read from the file: every list grows with
//! the values that are present. The solution reader and writer use the same numbers, so a
//! solution written and read back equals the solution in memory.

pub mod constructs;

use std::io;
use std::ops::Range;

pub use crate::codes::{IGR0201, IGR0202, IGR0301, IGR0302, IGR0303, IGR0401, IGR0402};
pub use constructs::CONSTRUCTS;

use craft_api::diag::{Code, Diagnostic};

use craft_format::{ReadResult, Span, check_len};

/// The inventory of the format: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/ispd24-inventory.tsv");

/// The versions of the references that inventory entries cite.
pub const VERSIONS: &[&str] = &["ISPD2024"];

/// The solution constructs [`write_route`] emits. Round trip: [`read_route`] of the text gives
/// the nets that were written.
pub const WRITTEN: &[(&str, &str)] = &[
    ("route", "net_name"),
    ("route", "net_open"),
    ("route", "segment"),
    ("route", "net_close"),
];

/// The most cells per axis: a position is a `u16`.
pub const MAX_CELLS: u32 = 65_535;

/// The most layers: a layer is a `u8`.
pub const MAX_LAYERS: u32 = 255;

/// A layer of the routing resource file.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer<'a> {
    /// The name, as the file has it.
    pub name: &'a str,
    /// The preferred direction: `false` horizontal (0 in the file), `true` vertical (1).
    pub vertical: bool,
    /// The minimum length of a wire on the layer.
    pub min_length: f64,
}

/// The routing resources of a design: the cell grid, the weights of the score and the
/// capacity of every cell edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Resources<'a> {
    /// Cells along x.
    pub size_x: u32,
    /// Cells along y.
    pub size_y: u32,
    /// The cost of a unit of wire length.
    pub unit_length_wire_cost: f64,
    /// The cost of a via.
    pub unit_via_cost: f64,
    /// The overflow weight of each layer.
    pub overflow_weight: Vec<f64>,
    /// The length of each horizontal cell edge: `size_x - 1` values.
    pub horizontal_edge_length: Vec<u32>,
    /// The length of each vertical cell edge: `size_y - 1` values.
    pub vertical_edge_length: Vec<u32>,
    /// The layers, from layer 0.
    pub layers: Vec<Layer<'a>>,
    /// The capacities as the file has them: layer after layer, row after row (a row is one
    /// `y`), `x` within a row.
    pub capacity: Vec<f64>,
}

impl Resources<'_> {
    /// The capacity of the cell `(x, y)` of `layer`.
    #[must_use]
    pub fn capacity_at(&self, layer: usize, x: u32, y: u32) -> f64 {
        let (sx, sy) = (self.size_x as usize, self.size_y as usize);
        self.capacity[(layer * sy + y as usize) * sx + x as usize]
    }
}

/// An access point of a pin: a cell and a layer from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessPoint {
    /// The cell along x.
    pub x: u16,
    /// The cell along y.
    pub y: u16,
    /// The layer, from 0.
    pub layer: u8,
}

/// A net: its pins are the pins `pins` of [`Nets`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Net<'a> {
    /// The name, as the file has it.
    pub name: &'a str,
    /// The range of its pins.
    pub pins: Range<u32>,
}

/// The nets of a design.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nets<'a> {
    /// The nets in file order.
    pub nets: Vec<Net<'a>>,
    /// The first access point of each pin, and the number of access points at the end.
    pub pin_start: Vec<u32>,
    /// The access points of all pins, pin after pin.
    pub access: Vec<AccessPoint>,
}

impl Nets<'_> {
    /// The number of pins.
    #[must_use]
    pub fn pins(&self) -> usize {
        self.pin_start.len() - 1
    }

    /// The access points of pin `p`; any one of them connects the pin.
    #[must_use]
    pub fn access_of(&self, p: usize) -> &[AccessPoint] {
        &self.access[self.pin_start[p] as usize..self.pin_start[p + 1] as usize]
    }
}

/// One line: the text and its span.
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

/// The first 40 bytes of a line, for a message: a capacity row has thousands of values.
fn head(text: &str) -> String {
    match text.char_indices().nth(40) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_owned(),
    }
}

/// The words of a line as unsigned 32-bit numbers, or `None` when one is not.
fn integers(line: &str) -> Option<Vec<u32>> {
    line.split_ascii_whitespace()
        .map(|w| w.parse::<u32>().ok())
        .collect()
}

/// A number that is finite and not negative, written with digits (no `inf`, no `nan`).
fn amount(word: &str) -> Option<f64> {
    let digits = word
        .bytes()
        .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-'));
    word.parse::<f64>()
        .ok()
        .filter(|v| digits && v.is_finite() && *v >= 0.0)
}

/// The diagnostic of a file that ends before `what`.
fn ended(file: &str, end: Span, what: &str) -> Vec<Diagnostic> {
    vec![Diagnostic::new(IGR0201, format!("the file ends before {what}")).at(end.loc(file))]
}

/// The first line: the number of layers and the size of the grid.
fn read_dims(lines: &mut Lines<'_>, file: &str, end: Span) -> Result<[u32; 3], Vec<Diagnostic>> {
    let l = lines
        .next_content()
        .ok_or_else(|| ended(file, end, "the dimensions"))?;
    let Some(dims) = integers(l.text).filter(|d| d.len() == 3) else {
        return Err(fail(
            file,
            &l,
            IGR0201,
            format!("expected `layers x_size y_size`, found `{}`", head(l.text)),
        ));
    };
    let (layers, size_x, size_y) = (dims[0], dims[1], dims[2]);
    if layers == 0 || layers > MAX_LAYERS {
        return Err(fail(
            file,
            &l,
            IGR0202,
            format!("{layers} layers is not between 1 and {MAX_LAYERS}"),
        ));
    }
    if size_x == 0 || size_y == 0 || size_x > MAX_CELLS || size_y > MAX_CELLS {
        return Err(fail(
            file,
            &l,
            IGR0202,
            format!("the grid {size_x} x {size_y} is not between 1 and {MAX_CELLS} cells per axis"),
        ));
    }
    Ok([layers, size_x, size_y])
}

/// The second line: the wire cost, the via cost and an overflow weight per layer.
fn read_weights(
    lines: &mut Lines<'_>,
    file: &str,
    end: Span,
    layers: u32,
) -> Result<Vec<f64>, Vec<Diagnostic>> {
    let l = lines
        .next_content()
        .ok_or_else(|| ended(file, end, "the weights"))?;
    let weights: Option<Vec<f64>> = l.text.split_ascii_whitespace().map(amount).collect();
    let Some(weights) = weights.filter(|w| w.len() >= 2) else {
        return Err(fail(
            file,
            &l,
            IGR0201,
            format!(
                "expected the wire cost, the via cost and the overflow weights, found `{}`",
                head(l.text)
            ),
        ));
    };
    if weights.len() != 2 + layers as usize {
        return Err(fail(
            file,
            &l,
            IGR0202,
            format!(
                "the weights line has {} overflow weights for {layers} layers",
                weights.len() - 2
            ),
        ));
    }
    Ok(weights)
}

/// The lengths of the horizontal and of the vertical edges, a line each.
fn read_edge_lengths(
    lines: &mut Lines<'_>,
    file: &str,
    end: Span,
    size_x: u32,
    size_y: u32,
) -> Result<[Vec<u32>; 2], Vec<Diagnostic>> {
    let mut lengths: Vec<Vec<u32>> = Vec::new();
    for (what, cells) in [("horizontal", size_x), ("vertical", size_y)] {
        // A grid of one cell along the axis has no edge and no line of lengths.
        if cells == 1 {
            lengths.push(Vec::new());
            continue;
        }
        let l = lines
            .next_content()
            .ok_or_else(|| ended(file, end, &format!("the lengths of the {what} edges")))?;
        let Some(v) = integers(l.text) else {
            return Err(fail(
                file,
                &l,
                IGR0201,
                format!(
                    "expected the lengths of the {what} edges, found `{}`",
                    head(l.text)
                ),
            ));
        };
        if v.len() != cells as usize - 1 {
            return Err(fail(
                file,
                &l,
                IGR0202,
                format!(
                    "{} lengths of {what} edges for {cells} cells; {} are due",
                    v.len(),
                    cells - 1
                ),
            ));
        }
        if v.iter().map(|&e| u64::from(e)).sum::<u64>() > u64::from(i32::MAX as u32) {
            return Err(fail(
                file,
                &l,
                IGR0202,
                format!("the {what} edges reach beyond 2^31 units"),
            ));
        }
        lengths.push(v);
    }
    let vertical_edge_length = lengths.pop().unwrap_or_default();
    let horizontal_edge_length = lengths.pop().unwrap_or_default();
    Ok([horizontal_edge_length, vertical_edge_length])
}

/// Layer `z`: its line and its rows, which are appended to `capacity`.
fn read_layer<'a>(
    lines: &mut Lines<'a>,
    file: &str,
    end: Span,
    z: u32,
    [size_x, size_y]: [u32; 2],
    capacity: &mut Vec<f64>,
) -> Result<Layer<'a>, Vec<Diagnostic>> {
    let l = lines
        .next_content()
        .ok_or_else(|| ended(file, end, &format!("layer {z}")))?;
    let words: Vec<&str> = l.text.split_ascii_whitespace().collect();
    let header = (words.len() == 3)
        .then(|| Some((words[1].parse::<u32>().ok()?, amount(words[2])?)))
        .flatten();
    let Some((direction, min_length)) = header else {
        return Err(fail(
            file,
            &l,
            IGR0201,
            format!(
                "expected `name direction minimum_length` of layer {z}, found `{}`",
                head(l.text)
            ),
        ));
    };
    if direction > 1 {
        return Err(fail(
            file,
            &l,
            IGR0202,
            format!(
                "the direction {direction} of layer `{}` is neither 0 (horizontal) nor 1 (vertical)",
                words[0]
            ),
        ));
    }
    let layer = Layer {
        name: words[0],
        vertical: direction == 1,
        min_length,
    };
    for y in 0..size_y {
        let l = lines
            .next_content()
            .ok_or_else(|| ended(file, end, &format!("row {y} of layer `{}`", words[0])))?;
        let before = capacity.len();
        for word in l.text.split_ascii_whitespace() {
            let Some(c) = amount(word) else {
                return Err(fail(
                    file,
                    &l,
                    IGR0201,
                    format!(
                        "`{}` in row {y} of layer `{}` is not a capacity",
                        head(word),
                        words[0]
                    ),
                ));
            };
            capacity.push(c);
        }
        let found = capacity.len() - before;
        if found != size_x as usize {
            return Err(fail(
                file,
                &l,
                IGR0202,
                format!(
                    "row {y} of layer `{}` has {found} capacities for {size_x} cells",
                    words[0]
                ),
            ));
        }
    }
    Ok(layer)
}

/// Reads a routing resource file (`.cap`).
///
/// # Errors
///
/// `IO0001` for a file beyond the range of a span, `IGR0201` for a line that fits no form or
/// a file that ends early, `IGR0202` for a value the format cannot hold (a grid or a layer
/// count out of range, a line with another number of values than the grid has, a direction
/// that is neither 0 nor 1, a design longer than 2^31 units).
pub fn read_resources<'a>(src: &'a str, file: &str) -> ReadResult<Resources<'a>> {
    check_len(src.as_bytes(), file).map_err(|d| vec![d])?;
    let mut lines = Lines::new(src);
    let end = Span::from_range(src.len(), src.len());
    let [layers, size_x, size_y] = read_dims(&mut lines, file, end)?;
    let weights = read_weights(&mut lines, file, end, layers)?;
    let [horizontal_edge_length, vertical_edge_length] =
        read_edge_lengths(&mut lines, file, end, size_x, size_y)?;
    let mut res = Resources {
        size_x,
        size_y,
        unit_length_wire_cost: weights[0],
        unit_via_cost: weights[1],
        overflow_weight: weights[2..].to_vec(),
        horizontal_edge_length,
        vertical_edge_length,
        layers: Vec::new(),
        capacity: Vec::new(),
    };
    for z in 0..layers {
        let layer = read_layer(
            &mut lines,
            file,
            end,
            z,
            [size_x, size_y],
            &mut res.capacity,
        )?;
        res.layers.push(layer);
    }
    if let Some(l) = lines.next_content() {
        return Err(fail(
            file,
            &l,
            IGR0201,
            format!("`{}` follows the last layer", head(l.text)),
        ));
    }
    Ok((res, Vec::new()))
}

/// Parses `[(layer, x, y), (layer, x, y), ...]`: the triples, or `None` when the line has
/// another form or a number beyond 32 bits.
fn access_points(text: &str) -> Option<Vec<[u32; 3]>> {
    let inner = text.strip_prefix('[')?.strip_suffix(']')?;
    let mut out = Vec::new();
    let mut rest = inner.trim();
    loop {
        let (point, tail) = rest.strip_prefix('(')?.split_once(')')?;
        let mut it = point.split(',').map(|w| w.trim().parse::<u32>().ok());
        let p = [it.next()??, it.next()??, it.next()??];
        if it.next().is_some() {
            return None;
        }
        out.push(p);
        let tail = tail.trim_start();
        if tail.is_empty() {
            return Some(out);
        }
        rest = tail.strip_prefix(',')?.trim_start();
    }
}

/// Reads a net information file (`.net`) of a design with `layers` layers and a grid of
/// `size_x` by `size_y` cells.
///
/// # Errors
///
/// `IO0001` for a file beyond the range of a span, `IGR0301` for a line that fits no form or
/// a net that is not closed, `IGR0302` for an access point outside the grid or its layers or
/// for counts beyond 32 bits, `IGR0303` for a net name used twice.
pub fn read_nets<'a>(
    src: &'a str,
    file: &str,
    layers: u32,
    size_x: u32,
    size_y: u32,
) -> ReadResult<Nets<'a>> {
    check_len(src.as_bytes(), file).map_err(|d| vec![d])?;
    let mut lines = Lines::new(src);
    let end = Span::from_range(src.len(), src.len());
    let mut n = Nets {
        nets: Vec::new(),
        pin_start: vec![0],
        access: Vec::new(),
    };
    // The span of each net name, for the diagnostic of a name that appears twice.
    let mut heads: Vec<Span> = Vec::new();
    while let Some(h) = lines.next_content() {
        if h.text.contains(['(', ')']) {
            return Err(fail(
                file,
                &h,
                IGR0301,
                format!("expected a net name, found `{}`", head(h.text)),
            ));
        }
        heads.push(h.span);
        let unclosed = || {
            vec![
                Diagnostic::new(
                    IGR0301,
                    format!("the file ends inside the net `{}`", h.text),
                )
                .at(end.loc(file)),
            ]
        };
        let open = lines.next_content().ok_or_else(unclosed)?;
        if open.text != "(" {
            return Err(fail(
                file,
                &open,
                IGR0301,
                format!(
                    "expected `(` after the net name `{}`, found `{}`",
                    h.text,
                    head(open.text)
                ),
            ));
        }
        let first = n.pin_start.len() - 1;
        loop {
            let l = lines.next_content().ok_or_else(unclosed)?;
            if l.text == ")" {
                break;
            }
            let Some(points) = access_points(l.text).filter(|p| !p.is_empty()) else {
                return Err(fail(
                    file,
                    &l,
                    IGR0301,
                    format!(
                        "expected `[(layer, x, y), ...]` or `)`, found `{}`",
                        head(l.text)
                    ),
                ));
            };
            for [layer, x, y] in points {
                let (Ok(px), Ok(py), Ok(pl)) =
                    (u16::try_from(x), u16::try_from(y), u8::try_from(layer))
                else {
                    return Err(outside(file, &l, h.text, [layer, x, y]));
                };
                if layer >= layers || x >= size_x || y >= size_y {
                    return Err(outside(file, &l, h.text, [layer, x, y]));
                }
                n.access.push(AccessPoint {
                    x: px,
                    y: py,
                    layer: pl,
                });
            }
            let Ok(next) = u32::try_from(n.access.len()) else {
                return Err(too_many(file, &l, h.text));
            };
            n.pin_start.push(next);
        }
        let (Ok(a), Ok(b)) = (u32::try_from(first), u32::try_from(n.pin_start.len() - 1)) else {
            return Err(too_many(file, &h, h.text));
        };
        n.nets.push(Net {
            name: h.text,
            pins: a..b,
        });
    }
    if let Some(twice) = repeated_name(&n.nets) {
        return Err(vec![
            Diagnostic::new(
                IGR0303,
                format!("the net `{}` appears twice", n.nets[twice].name),
            )
            .at(heads[twice].loc(file)),
        ]);
    }
    Ok((n, Vec::new()))
}

/// The first net, in the order of the file, whose name an earlier net has.
fn repeated_name(nets: &[Net<'_>]) -> Option<usize> {
    let mut order: Vec<usize> = (0..nets.len()).collect();
    order.sort_unstable_by_key(|&i| (nets[i].name, i));
    order
        .windows(2)
        .filter(|w| nets[w[0]].name == nets[w[1]].name)
        .map(|w| w[1])
        .min()
}

fn outside(file: &str, line: &Line<'_>, net: &str, p: [u32; 3]) -> Vec<Diagnostic> {
    fail(
        file,
        line,
        IGR0302,
        format!(
            "the access point (layer {}, x {}, y {}) of net `{net}` is outside the grid or its layers",
            p[0], p[1], p[2]
        ),
    )
}

fn too_many(file: &str, line: &Line<'_>, net: &str) -> Vec<Diagnostic> {
    fail(
        file,
        line,
        IGR0302,
        format!("the pins or access points up to net `{net}` are more than 2^32 - 1"),
    )
}

/// A cell of a solution: `x`, `y` and the layer from 0.
pub type Cell3 = (u32, u32, u32);

/// A straight piece of a solution, from its lower end to its higher end: a wire along x or
/// along y on one layer, or vias between layers at one cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    /// The lower end.
    pub from: Cell3,
    /// The higher end.
    pub to: Cell3,
}

impl Segment {
    /// Whether exactly one coordinate differs and `to` is the higher end.
    fn is_ordered_line(&self) -> bool {
        let (a, b) = (self.from, self.to);
        let differing = u32::from(a.0 != b.0) + u32::from(a.1 != b.1) + u32::from(a.2 != b.2);
        differing == 1 && a.0 <= b.0 && a.1 <= b.1 && a.2 <= b.2
    }
}

/// The solution of one net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteNet<'a> {
    /// The net name.
    pub name: &'a str,
    /// The segments in order.
    pub segments: Vec<Segment>,
}

/// Writes a solution: per net its name, `(`, one `x y layer x y layer` line per segment and
/// `)`. Reading the text back gives the same nets.
///
/// # Errors
///
/// The error of `out`; a segment that is not a straight line from its lower to its higher
/// end gives `IGR0402`, as an `io::ErrorKind::InvalidInput` error.
pub fn write_route<'a, W: io::Write>(
    out: &mut W,
    nets: impl IntoIterator<Item = &'a RouteNet<'a>>,
) -> io::Result<()> {
    for n in nets {
        writeln!(out, "{}\n(", n.name)?;
        for s in &n.segments {
            if !s.is_ordered_line() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "IGR0402: a segment of net `{}` is not a straight line from its lower to its higher end: {:?}",
                        n.name, s
                    ),
                ));
            }
            writeln!(
                out,
                "{} {} {} {} {} {}",
                s.from.0, s.from.1, s.from.2, s.to.0, s.to.1, s.to.2
            )?;
        }
        writeln!(out, ")")?;
    }
    Ok(())
}

/// Reads a solution file. The nets come in file order.
///
/// # Errors
///
/// `IO0001` for a file beyond the range of a span, `IGR0401` for a line that fits no form or
/// a net that is not closed, `IGR0402` for a segment that is not a straight line from its
/// lower to its higher end (a diagonal, a rectangle, a point or a reversed line).
pub fn read_route<'a>(src: &'a str, file: &str) -> ReadResult<Vec<RouteNet<'a>>> {
    check_len(src.as_bytes(), file).map_err(|d| vec![d])?;
    let mut lines = Lines::new(src);
    let mut nets = Vec::new();
    let end = Span::from_range(src.len(), src.len());
    while let Some(h) = lines.next_content() {
        if h.text == "(" || h.text == ")" {
            return Err(fail(
                file,
                &h,
                IGR0401,
                format!("expected a net name, found `{}`", h.text),
            ));
        }
        let mut net = RouteNet {
            name: h.text,
            segments: Vec::new(),
        };
        let unclosed = || {
            vec![
                Diagnostic::new(
                    IGR0401,
                    format!("the file ends inside the solution of net `{}`", h.text),
                )
                .at(end.loc(file)),
            ]
        };
        let open = lines.next_content().ok_or_else(unclosed)?;
        if open.text != "(" {
            return Err(fail(
                file,
                &open,
                IGR0401,
                format!(
                    "expected `(` after the net name `{}`, found `{}`",
                    h.text,
                    head(open.text)
                ),
            ));
        }
        loop {
            let l = lines.next_content().ok_or_else(unclosed)?;
            if l.text == ")" {
                break;
            }
            let Some(v) = integers(l.text).filter(|v| v.len() == 6) else {
                return Err(fail(
                    file,
                    &l,
                    IGR0401,
                    format!(
                        "expected `x y layer x y layer` or `)`, found `{}`",
                        head(l.text)
                    ),
                ));
            };
            let seg = Segment {
                from: (v[0], v[1], v[2]),
                to: (v[3], v[4], v[5]),
            };
            if !seg.is_ordered_line() {
                return Err(fail(
                    file,
                    &l,
                    IGR0402,
                    format!(
                        "`{}` is not a straight line from its lower to its higher end",
                        l.text
                    ),
                ));
            }
            net.segments.push(seg);
        }
        nets.push(net);
    }
    Ok((nets, Vec::new()))
}

#[cfg(test)]
mod tests;
