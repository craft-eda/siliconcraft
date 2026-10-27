//! The FLUTE lookup tables: parsing and access.
//!
//! The tables `POWV9.dat` and `POST9.dat` hold, for each degree 4 to 9 and each of the
//! `n!/4` groups of nets with the same relative pin positions, the potentially optimal
//! wirelength vectors (POWVs) and one potentially optimal Steiner tree (POST) per POWV
//! (FLUTE08 sections II to IV, preprint pp2-5). They come from `OpenROAD`
//! (`src/stt/src/flt/etc`, BSD-3-Clause), are stored in `crates/sc-timing/data/flute` and are
//! embedded with `include_bytes!`; see `THIRD_PARTY.md`.
//!
//! # File format
//!
//! Both files are a sequence of sections `d=<degree>\n`.
//!
//! - `POWV9.dat`: per group `k` in `0..d!/4`, one character `ns` (a digit, or `A` and up for
//!   10 and more; its value is the number of solutions). `ns = 0` is followed by a decimal
//!   `kk < k` and a newline: the group repeats group `kk`. Otherwise a newline follows, then
//!   `ns` lines. A line is the parent solution (one character, `0` is the HPWL vector), then
//!   the segments to add (characters with a value above 0), a terminator, and, if the
//!   terminator was not the newline, the segments to subtract and a newline. A segment `i`
//!   with `1 <= i <= d-3` is the vertical gap `ys[i+1]-ys[i]`, and `d <= i <= 2d-4` is the
//!   horizontal gap `xs[i-d+2]-xs[i-d+1]`. A solution's wirelength is its parent's, plus the
//!   added gaps, minus the subtracted gaps (FLUTE08 section V, preprint p6).
//! - `POST9.dat`: per solution of each group that is not a repeat, in the order of the POWV
//!   file: `d-2` characters (row and column of the Steiner point, `16 * row + col`), `d-1`
//!   bytes of two nibbles each (the neighbour of each of the `2d-2` nodes), a newline. A
//!   neighbour is a node index: `0..d` are the pins in ascending y order, the rest are the
//!   Steiner points.

#![allow(clippy::many_single_char_names)] // `d` is the degree, `k` the group

use std::sync::OnceLock;

use sc_api::diag::{Diagnostic, Location};

use crate::codes::LUT_DATA;

/// The first degree that the tables hold.
pub const MIN_DEGREE: usize = 4;
/// The last degree that the tables hold.
pub const MAX_DEGREE: usize = 9;

/// The file name used in diagnostics for the wirelength vectors.
const POWV_NAME: &str = "POWV9.dat";
/// The file name used in diagnostics for the Steiner trees.
const POST_NAME: &str = "POST9.dat";

static POWV: &[u8] = include_bytes!("../../../data/flute/POWV9.dat");
static POST: &[u8] = include_bytes!("../../../data/flute/POST9.dat");

/// `d!/4`, the number of stored groups of degree `d` (FLUTE08 Lemma 8, preprint p5).
#[must_use]
pub const fn groups(d: usize) -> usize {
    let mut f = 1;
    let mut i = 2;
    while i <= d {
        f *= i;
        i += 1;
    }
    f / 4
}

/// One solution: a POWV as a difference to its parent, and its POST.
#[derive(Clone, Copy, Debug)]
struct Sol {
    /// Offset of its segments in `Degree::segs`.
    seg: u32,
    adds: u8,
    subs: u8,
    /// The solution this one is a difference to; 0 is the HPWL vector.
    parent: u8,
}

/// The tables of one degree.
#[derive(Debug)]
struct Degree {
    /// Per group: the index of its first solution and their count.
    groups: Vec<(u32, u8)>,
    sols: Vec<Sol>,
    segs: Vec<u8>,
    /// `d - 2` bytes per solution.
    rowcol: Vec<u8>,
    /// `2d - 2` neighbours per solution.
    nbr: Vec<u8>,
}

/// One solution of a group, as the evaluation needs it.
#[derive(Clone, Copy, Debug)]
pub struct Solution<'a> {
    /// The parent solution, 0 for the HPWL vector.
    pub parent: usize,
    /// Segments added to the parent's length.
    pub adds: &'a [u8],
    /// Segments subtracted from the parent's length.
    pub subs: &'a [u8],
    /// Row and column (`16 * row + col`) of each Steiner point.
    pub rowcol: &'a [u8],
    /// The neighbour of each node.
    pub nbr: &'a [u8],
}

/// The parsed FLUTE tables.
#[derive(Debug)]
pub struct Lut {
    degrees: Vec<Degree>,
}

impl Lut {
    /// The tables embedded at build time, parsed once.
    ///
    /// # Errors
    ///
    /// `TIM0402` if the embedded data is malformed.
    pub fn load() -> Result<&'static Lut, Diagnostic> {
        static CELL: OnceLock<Result<Lut, Diagnostic>> = OnceLock::new();
        CELL.get_or_init(|| Lut::parse(POWV, POST))
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Parses the two files.
    ///
    /// # Errors
    ///
    /// `TIM0402` naming the file and line of the first fault. Nothing is allocated by a
    /// count read from the data except the per-group tables, whose size is fixed by degree.
    pub fn parse(powv: &[u8], post: &[u8]) -> Result<Lut, Diagnostic> {
        let mut a = Reader::new(POWV_NAME, powv);
        let mut b = Reader::new(POST_NAME, post);
        let mut degrees = Vec::with_capacity(MAX_DEGREE - MIN_DEGREE + 1);
        for d in MIN_DEGREE..=MAX_DEGREE {
            a.header(d)?;
            b.header(d)?;
            degrees.push(parse_degree(d, &mut a, &mut b)?);
        }
        if a.pos != powv.len() {
            return Err(a.fault("data after the last section"));
        }
        if b.pos != post.len() {
            return Err(b.fault("data after the last section"));
        }
        Ok(Lut { degrees })
    }

    /// The solutions of group `k` of degree `d` (`4 <= d <= 9`, `k < d!/4`).
    ///
    /// # Panics
    ///
    /// Panics if `d` or `k` is out of range.
    pub fn group(&self, d: usize, k: usize) -> impl Iterator<Item = Solution<'_>> {
        let deg = &self.degrees[d - MIN_DEGREE];
        let (first, count) = deg.groups[k];
        (first as usize..first as usize + usize::from(count)).map(move |i| {
            let s = deg.sols[i];
            let a = s.seg as usize;
            let m = a + usize::from(s.adds);
            let n = m + usize::from(s.subs);
            Solution {
                parent: usize::from(s.parent),
                adds: &deg.segs[a..m],
                subs: &deg.segs[m..n],
                rowcol: &deg.rowcol[i * (d - 2)..(i + 1) * (d - 2)],
                nbr: &deg.nbr[i * (2 * d - 2)..(i + 1) * (2 * d - 2)],
            }
        })
    }
}

/// A cursor over one file.
struct Reader<'a> {
    name: &'static str,
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(name: &'static str, data: &'a [u8]) -> Self {
        Self { name, data, pos: 0 }
    }

    /// The `TIM0402` diagnostic at the current offset.
    fn fault(&self, what: &str) -> Diagnostic {
        let at = self.pos.min(self.data.len());
        let line = self.data[..at].split(|&c| c == b'\n').count();
        let start = u32::try_from(at).unwrap_or(u32::MAX);
        Diagnostic::new(
            LUT_DATA,
            format!("{} line {line} (byte {at}): {what}", self.name),
        )
        .at(Location::Span {
            file: self.name.to_owned(),
            start,
            end: start.saturating_add(1),
        })
    }

    fn byte(&mut self) -> Result<u8, Diagnostic> {
        let Some(&c) = self.data.get(self.pos) else {
            return Err(self.fault("unexpected end of data"));
        };
        self.pos += 1;
        Ok(c)
    }

    fn newline(&mut self) -> Result<(), Diagnostic> {
        if self.byte()? == b'\n' {
            Ok(())
        } else {
            self.pos -= 1;
            Err(self.fault("expected a newline"))
        }
    }

    /// A decimal number of one to six digits.
    fn decimal(&mut self) -> Result<usize, Diagnostic> {
        let start = self.pos;
        let mut v = 0_usize;
        while let Some(&c) = self.data.get(self.pos) {
            if !c.is_ascii_digit() {
                break;
            }
            v = v * 10 + usize::from(c - b'0');
            self.pos += 1;
            if self.pos - start > 6 {
                return Err(self.fault("number too long"));
            }
        }
        if self.pos == start {
            return Err(self.fault("expected a number"));
        }
        Ok(v)
    }

    /// The section header `d=<degree>` and its newline.
    fn header(&mut self, d: usize) -> Result<(), Diagnostic> {
        if self.data.get(self.pos..self.pos + 2) != Some(b"d=") {
            return Err(self.fault(&format!("expected the section header d={d}")));
        }
        self.pos += 2;
        if self.decimal()? != d {
            return Err(self.fault(&format!("expected the section header d={d}")));
        }
        self.newline()
    }
}

/// The value of a table character: a digit, or `A` and up from 10; anything else is 0.
fn value(c: u8) -> u8 {
    if c.is_ascii_digit() {
        c - b'0'
    } else if c >= b'A' {
        c - b'A' + 10
    } else {
        0
    }
}

fn parse_degree(d: usize, a: &mut Reader, b: &mut Reader) -> Result<Degree, Diagnostic> {
    let ngroups = groups(d);
    let mut deg = Degree {
        groups: Vec::with_capacity(ngroups),
        sols: Vec::new(),
        segs: Vec::new(),
        rowcol: Vec::new(),
        nbr: Vec::new(),
    };
    let max_seg = u8::try_from(2 * d - 4).unwrap_or(u8::MAX);
    for k in 0..ngroups {
        let c = a.byte()?;
        let ns = value(c);
        if ns == 0 {
            if c != b'0' {
                a.pos -= 1;
                return Err(a.fault("expected a solution count"));
            }
            let kk = a.decimal()?;
            if kk >= k {
                return Err(a.fault("a repeated group must refer to an earlier group"));
            }
            a.newline()?;
            let g = deg.groups[kk];
            deg.groups.push(g);
            continue;
        }
        a.newline()?;
        let first = u32::try_from(deg.sols.len()).map_err(|_| a.fault("too many solutions"))?;
        deg.groups.push((first, ns));
        for i in 1..=ns {
            // The parent of solution `i` is a solution before it; the first has the HPWL.
            let parent = value(a.byte()?);
            if i == 1 && parent != 0 || i > 1 && parent >= i {
                a.pos -= 1;
                return Err(a.fault("the parent must be an earlier solution"));
            }
            let seg = u32::try_from(deg.segs.len()).map_err(|_| a.fault("too many segments"))?;
            let adds = read_segments(a, &mut deg.segs, d, max_seg, true)?;
            // `read_segments` returns whether the terminator was the newline.
            let subs = if adds.1 {
                0
            } else {
                read_segments(a, &mut deg.segs, d, max_seg, false)?.0
            };
            deg.sols.push(Sol {
                seg,
                adds: adds.0,
                subs,
                parent,
            });
            // The tree of this solution.
            for _ in 0..d - 2 {
                let rc = value(b.byte()?);
                if usize::from(rc / 16) >= d || usize::from(rc % 16) >= d {
                    b.pos -= 1;
                    return Err(b.fault("a Steiner point is outside the grid"));
                }
                deg.rowcol.push(rc);
            }
            for _ in 0..d - 1 {
                let c = b.byte()?;
                for n in [c / 16, c % 16] {
                    if usize::from(n) >= 2 * d - 2 {
                        b.pos -= 1;
                        return Err(b.fault("a neighbour is not a node of the tree"));
                    }
                    deg.nbr.push(n);
                }
            }
            b.newline()?;
        }
    }
    Ok(deg)
}

/// Reads segment characters up to a terminator. Returns the count and whether the terminator
/// was a newline. A list of subtractions must end in a newline.
fn read_segments(
    a: &mut Reader,
    segs: &mut Vec<u8>,
    d: usize,
    max_seg: u8,
    may_continue: bool,
) -> Result<(u8, bool), Diagnostic> {
    let mut n = 0_u8;
    loop {
        let c = a.byte()?;
        let v = value(c);
        if v == 0 {
            if !may_continue && c != b'\n' {
                a.pos -= 1;
                return Err(a.fault("expected a newline after the subtracted segments"));
            }
            return Ok((n, c == b'\n'));
        }
        let vertical = usize::from(v) < d - 2;
        let horizontal = usize::from(v) >= d && v <= max_seg;
        if !vertical && !horizontal {
            a.pos -= 1;
            return Err(a.fault("a segment is not a gap of the grid"));
        }
        n = n
            .checked_add(1)
            .ok_or_else(|| a.fault("too many segments"))?;
        segs.push(v);
    }
}

#[cfg(test)]
mod table_tests {
    use super::{POST, POWV};

    /// Length and blake3 hash of `POWV9.dat` and `POST9.dat` (sha256 in `data/flute/README.md`).
    #[test]
    fn embedded_tables_are_unchanged() {
        assert_eq!(POWV.len(), 2_879_334);
        assert_eq!(POST.len(), 6_562_490);
        assert_eq!(
            blake3::hash(POWV).to_hex().as_str(),
            "5e8943a435191cd6143a1ff100181ca956987499984b75a33f3369a39a034d64"
        );
        assert_eq!(
            blake3::hash(POST).to_hex().as_str(),
            "0727c092ef5d24799457b37c48f952cd3d381ea355b5b2d5bce8d09950f59bbe"
        );
    }
}
