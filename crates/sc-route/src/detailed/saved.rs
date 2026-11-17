//! The state the repair carries from one row to the next, as a file, so that a run can go on at a
//! later row (`route.detailed.save_rows`, `route.detailed.start_row`).
//!
//! The file holds the picks of the first pass and the carried state after one row: the routed
//! metal of every net in the order of its shapes, the terminals the repair moved pins to, the
//! check regions, the best state, the flow state and the clip growth. The engine, the violation
//! lists and the totals are built again from the metal. Only the latest row is kept by the
//! caller, so the file does not grow with the rows.
//!
//! Layout: the four bytes `SCRR`, one version byte, then the postcard form of `File`. Loading
//! never panics on file content: counts are read by the postcard reader, which caps what it
//! reserves, and every index is checked against the input before it is used.

use sc_api::diag::Diagnostic;
use serde::{Deserialize, Serialize};

use super::window::Pick;
use super::{DetailedInput, Terminal};
use crate::codes::SAVED_ROWS;
use sc_core::geom::{Point, Rect};

const MAGIC: &[u8; 4] = b"SCRR";
const VERSION: u8 = 1;

pub(super) type P = (i32, i32);
/// A terminal: the point, the layer and the via.
pub(super) type T = (P, u8, Option<u32>);
/// A wire: the layer and its two ends.
pub(super) type W = (u8, P, P);
/// A via: the via and its origin.
pub(super) type V = (u32, P);

/// One piece of metal.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) enum Saved {
    Wire(W),
    Via(V),
}

/// What the repair carries after a row.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Carried {
    /// The row that was done last.
    pub row: u32,
    /// The nets of the input and the fixed shapes of the engine, to refuse another design.
    pub nets: u32,
    pub fixed: u64,
    /// The violations after each iteration up to `row`.
    pub history: Vec<u64>,
    /// The regions of the checks.
    pub tiles: Vec<(P, P)>,
    /// The metal of the nets in the order of its shapes in the engine.
    pub metal: Vec<(u32, Saved)>,
    /// The terminals of the nets whose pins moved (empty for the others).
    pub terms: Vec<Vec<T>>,
    /// The fewest violations seen and the iteration that had them.
    pub best: (u64, u32),
    pub best_routes: Vec<(Vec<W>, Vec<V>)>,
    pub best_terms: Vec<Vec<T>>,
    /// The nets whose metal changed since the best state was copied.
    pub changed: Vec<u32>,
    /// The clips refused, by their box, with the signature of their last try.
    pub refused: Vec<((i32, i32, i32, i32), u64)>,
    pub flow: (u8, bool),
    pub growth: (u32, bool),
}

/// The file.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct File {
    /// The pins that ended at another point in the first pass: net, pin and point.
    pub picks: Vec<(u32, u32, T)>,
    pub carried: Carried,
}

pub(super) fn term_of(t: &Terminal) -> T {
    ((t.at.x, t.at.y), t.layer, t.via)
}

pub(super) fn terminal(t: &T) -> Terminal {
    Terminal {
        at: Point { x: t.0.0, y: t.0.1 },
        layer: t.1,
        via: t.2,
    }
}

pub(super) fn point(p: P) -> Point {
    Point { x: p.0, y: p.1 }
}

pub(super) fn rect_of(r: &Rect) -> (P, P) {
    ((r.lo.x, r.lo.y), (r.hi.x, r.hi.y))
}

pub(super) fn rect(r: &(P, P)) -> Rect {
    Rect {
        lo: point(r.0),
        hi: point(r.1),
    }
}

fn bad(why: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(SAVED_ROWS, format!("the saved rows cannot be used: {why}"))
}

/// The bytes of a file.
pub(super) fn encode(picks: &[Pick], carried: &Carried) -> Vec<u8> {
    let f = File {
        picks: picks
            .iter()
            .map(|p| (p.net, p.pin, term_of(&p.at)))
            .collect(),
        carried: carried.clone(),
    };
    let mut out = MAGIC.to_vec();
    out.push(VERSION);
    // A postcard write into a vector fails only on a length that does not fit; the file is then
    // unusable and the loader says so.
    if let Ok(body) = postcard::to_stdvec(&f) {
        out.extend_from_slice(&body);
    }
    out
}

/// The file of `bytes`, checked against `input` (the input before the picks).
///
/// # Errors
/// `RTE0043` for a file of another form, a damaged one or one of another design.
pub(super) fn decode(
    bytes: &[u8],
    input: &DetailedInput,
) -> Result<(Vec<Pick>, Carried), Diagnostic> {
    let Some(rest) = bytes.strip_prefix(MAGIC.as_slice()) else {
        return Err(bad("it is no file of saved rows"));
    };
    let Some((&version, body)) = rest.split_first() else {
        return Err(bad("it is cut off"));
    };
    if version != VERSION {
        return Err(bad(format!("it has the version {version}, not {VERSION}")));
    }
    let f: File = postcard::from_bytes(body).map_err(|e| bad(format!("it is damaged ({e})")))?;
    let c = &f.carried;
    let n = input.nets.len();
    if c.nets as usize != n {
        return Err(bad(format!(
            "it holds {} nets and the design has {n}",
            c.nets
        )));
    }
    if c.history.len() != c.row as usize + 1 {
        return Err(bad("its row history does not match its row"));
    }
    let vias = input.vias.len() as u64;
    let layers = input.layers.len();
    let term_ok = |t: &T| t.2.is_none_or(|v| u64::from(v) < vias);
    let list_ok = |l: &Vec<Vec<T>>| {
        l.len() == n
            && l.iter().enumerate().all(|(k, ts)| {
                (ts.is_empty() || ts.len() == input.nets[k].terminals.len())
                    && ts.iter().all(term_ok)
            })
    };
    let wire_ok = |w: &W| usize::from(w.0) < layers;
    let via_ok = |v: &V| u64::from(v.0) < vias;
    if !list_ok(&c.terms) || !list_ok(&c.best_terms) {
        return Err(bad("its terminals do not fit the design"));
    }
    if c.best_routes.len() != n
        || !c
            .best_routes
            .iter()
            .all(|r| r.0.iter().all(wire_ok) && r.1.iter().all(via_ok))
    {
        return Err(bad("its best routes do not fit the design"));
    }
    let metal_ok = c.metal.iter().all(|(net, p)| {
        (*net as usize) < n
            && match p {
                Saved::Wire(w) => wire_ok(w),
                Saved::Via(v) => via_ok(v),
            }
    });
    if !metal_ok || c.changed.iter().any(|&k| k as usize >= n) {
        return Err(bad("its metal does not fit the design"));
    }
    let mut picks = Vec::with_capacity(f.picks.len());
    for (net, pin, t) in &f.picks {
        let ok = (*net as usize) < n
            && (*pin as usize) < input.nets[*net as usize].terminals.len()
            && term_ok(t);
        if !ok {
            return Err(bad("its picks do not fit the design"));
        }
        picks.push(Pick {
            net: *net,
            pin: *pin,
            at: terminal(t),
        });
    }
    Ok((picks, f.carried))
}

/// What a caller of the repair gives and takes for saved rows.
#[derive(Default)]
pub struct RowIo<'a> {
    /// The bytes of a saved file: the repair goes on after its row, and the first pass does not
    /// run.
    pub resume: Option<&'a [u8]>,
    /// The first row to run; the file must hold the row before it. Read only with `resume`.
    pub start_row: u32,
    /// Called with the bytes of the file after each finished row of the repair.
    #[allow(clippy::type_complexity, reason = "one callback")]
    pub save: Option<&'a mut dyn FnMut(u32, &[u8]) -> Result<(), Diagnostic>>,
}
