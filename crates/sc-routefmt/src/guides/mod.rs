//! The route guide reader: the ISPD 2018 guide format (S. Mantik, G. Posser, W.-K. Chow, Y. Ding,
//! W.-H. Liu, "ISPD 2018 Initial Detailed Routing Contest and Benchmarks", ISPD 2018, doi
//! 10.1145/3177540.3177562, section 2.3.1).
//!
//! Per net one line with its name, a line `(`, one line `x1 y1 x2 y2 layer` per rectangle (in
//! DBU, lower-left corner first, the layer by name) and a line `)`. The reader knows nothing of a
//! design: the caller checks names and layers. It stores what the text holds, so nothing is
//! allocated by a count.

pub mod constructs;

pub use crate::codes::{GDE0001, GDE0002, GDE0003};
pub use constructs::CONSTRUCTS;

use craft_api::diag::Diagnostic;

use craft_format::{ReadResult, Span, check_len};

/// The inventory of the format: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/guides-inventory.tsv");

/// The versions of the references that inventory entries cite.
pub const VERSIONS: &[&str] = &["ISPD2018"];

/// One rectangle of a guide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuideRect<'a> {
    /// The lower-left corner in DBU.
    pub lo: (i32, i32),
    /// The upper-right corner in DBU, above and to the right of `lo`.
    pub hi: (i32, i32),
    /// The layer name.
    pub layer: &'a str,
    /// Where the line is.
    pub span: Span,
}

/// The guide of one net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuideNet<'a> {
    /// The net name, as the file has it.
    pub name: &'a str,
    /// Where the name is.
    pub span: Span,
    /// The rectangles in file order.
    pub rects: Vec<GuideRect<'a>>,
}

/// The state between two lines.
enum State<'a> {
    /// Outside a net.
    Outside,
    /// After a net name.
    Named(GuideNet<'a>),
    /// Inside the parentheses.
    Rects(GuideNet<'a>),
}

/// The corners and the layer of a rectangle line.
type RectLine<'a> = ((i32, i32), (i32, i32), &'a str);

/// A rectangle line: `None` when the line has another form, an error text for bad corners.
fn rect(line: &str) -> Option<Result<RectLine<'_>, &'static str>> {
    let mut w = line.split_ascii_whitespace();
    let f: [&str; 5] = [w.next()?, w.next()?, w.next()?, w.next()?, w.next()?];
    if w.next().is_some() {
        return None;
    }
    let mut n = [0_i32; 4];
    for (out, v) in n.iter_mut().zip(&f) {
        *out = match v.parse::<i32>() {
            Ok(x) => x,
            Err(_) if v.parse::<i128>().is_ok() => {
                return Some(Err("a coordinate does not fit 32 bits"));
            }
            Err(_) => return None,
        };
    }
    let (lo, hi) = ((n[0], n[1]), (n[2], n[3]));
    if lo.0 >= hi.0 || lo.1 >= hi.1 {
        return Some(Err(
            "the second corner is not above and to the right of the first",
        ));
    }
    Some(Ok((lo, hi, f[4])))
}

/// Reads a guide file. The nets come in file order.
///
/// # Errors
///
/// `IO0001` for a file beyond the range of a span, `GDE0001` for a line that fits no form of the
/// format or a file that ends inside a net, `GDE0002` for a rectangle with bad corners. The
/// caller raises `GDE0003`, when it compares the names.
pub fn read<'a>(src: &'a str, file: &str) -> ReadResult<Vec<GuideNet<'a>>> {
    check_len(src.as_bytes(), file).map_err(|d| vec![d])?;
    let mut nets = Vec::new();
    let mut state = State::Outside;
    let mut errors = Vec::new();
    let mut at = 0;
    for full in src.split_inclusive('\n') {
        let start = at;
        at += full.len();
        let line = full.trim();
        if line.is_empty() {
            continue;
        }
        let span = Span::from_range(start, start + full.trim_end().len());
        let syntax = |want: &str| {
            Diagnostic::new(GDE0001, format!("expected {want}, found `{line}`")).at(span.loc(file))
        };
        state = match state {
            State::Outside => {
                if line.split_ascii_whitespace().count() == 1 && line != "(" && line != ")" {
                    State::Named(GuideNet {
                        name: line,
                        span,
                        rects: Vec::new(),
                    })
                } else {
                    errors.push(syntax("a net name"));
                    State::Outside
                }
            }
            State::Named(net) => {
                if line == "(" {
                    State::Rects(net)
                } else {
                    errors.push(syntax("`(`"));
                    State::Outside
                }
            }
            State::Rects(mut net) => {
                if line == ")" {
                    nets.push(net);
                    State::Outside
                } else {
                    match rect(line) {
                        Some(Ok((lo, hi, layer))) => net.rects.push(GuideRect {
                            lo,
                            hi,
                            layer,
                            span,
                        }),
                        Some(Err(why)) => errors.push(
                            Diagnostic::new(GDE0002, format!("`{line}`: {why}")).at(span.loc(file)),
                        ),
                        None => errors.push(syntax("`x1 y1 x2 y2 layer` or `)`")),
                    }
                    State::Rects(net)
                }
            }
        };
    }
    if let State::Named(n) | State::Rects(n) = state {
        errors.push(
            Diagnostic::new(
                GDE0001,
                format!("the file ends inside the guide of net `{}`", n.name),
            )
            .at(n.span.loc(file)),
        );
    }
    if errors.is_empty() {
        Ok((nets, Vec::new()))
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::{GDE0001, GDE0002, GuideRect, Span, read};

    #[test]
    fn it_reads_nets_and_rectangles_by_hand() {
        let text = "a\n(\n0 10 20 30 met1\n)\n\nb[3]\n(\n)\n";
        let (nets, notes) = read(text, "g").unwrap();
        assert_eq!(notes.len(), 0);
        assert_eq!(nets.len(), 2);
        assert_eq!(nets[0].name, "a");
        assert_eq!(
            nets[0].rects,
            [GuideRect {
                lo: (0, 10),
                hi: (20, 30),
                layer: "met1",
                span: Span { start: 4, end: 19 },
            }]
        );
        assert_eq!(nets[1].name, "b[3]");
        assert_eq!(nets[1].rects.len(), 0);
    }

    fn errors(text: &str) -> Vec<(String, String)> {
        read(text, "g")
            .unwrap_err()
            .into_iter()
            .map(|d| (d.code().as_str().to_owned(), d.message))
            .collect()
    }

    #[test]
    fn a_line_of_another_form_is_gde0001() {
        assert_eq!(
            errors("a\nb\n"),
            [(
                GDE0001.as_str().to_owned(),
                "expected `(`, found `b`".into()
            )]
        );
        assert_eq!(
            errors("a b\n"),
            [(
                GDE0001.as_str().to_owned(),
                "expected a net name, found `a b`".into()
            )]
        );
        assert_eq!(
            errors("a\n(\n1 2 3 met1\n)\n"),
            [(
                GDE0001.as_str().to_owned(),
                "expected `x1 y1 x2 y2 layer` or `)`, found `1 2 3 met1`".into()
            )]
        );
        assert_eq!(
            errors("a\n(\n"),
            [(
                GDE0001.as_str().to_owned(),
                "the file ends inside the guide of net `a`".into()
            )]
        );
    }

    #[test]
    fn bad_corners_are_gde0002() {
        assert_eq!(
            errors("a\n(\n5 0 5 9 met1\n)\n"),
            [(
                GDE0002.as_str().to_owned(),
                "`5 0 5 9 met1`: the second corner is not above and to the right of the first"
                    .into()
            )]
        );
        assert_eq!(
            errors("a\n(\n0 0 99999999999 9 met1\n)\n"),
            [(
                GDE0002.as_str().to_owned(),
                "`0 0 99999999999 9 met1`: a coordinate does not fit 32 bits".into()
            )]
        );
    }
}
