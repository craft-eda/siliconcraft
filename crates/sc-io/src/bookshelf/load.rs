//! Loads a Bookshelf design into the database.
//!
//! The design gets one module (`top`, no ports) with one instance per node and one net per
//! `.nets` entry. The library set holds the synthetic library of the masters: master `m<k>`
//! with pins `p<i>` in Bookshelf order. The library sorts its pins by name, so a net pin finds
//! its library pin by the name `p<i>`, never by position.
//!
//! Positions and sizes take one Bookshelf unit as one micron, so a length must be a whole number
//! of DBU at the library scale. Every check runs before the first change, so a failed load
//! leaves the transaction as it was. Each error code reports at most 20 cases and then a
//! count of the rest.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{LibCellId, PinId};
use sc_core::units::DbuPerMicron;
use sc_db::{DbError, LibSet, MasterRef, PlaceStatus, Txn};

use crate::bookshelf::masters::Masters;
use crate::bookshelf::model::{Bookshelf, BsOrient, Fixed, NodeKind};
use crate::codes::{
    BKS0005, BKS0101, BKS0102, BKS0103, BKS0104, BKS0105, BKS0106, BKS0107, BKS0108, BKS0109,
    BKS0113, BKS0114,
};

/// Errors shown per code; the rest are counted.
const CAP: usize = 20;

/// What a load stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BookshelfSummary {
    /// Instances.
    pub nodes: u32,
    /// Instances that are terminals of either kind.
    pub terminals: u32,
    /// Nets.
    pub nets: u32,
    /// Net pins.
    pub pins: u32,
    /// Rows.
    pub rows: u32,
}

/// Errors with a cap per code.
#[derive(Default)]
struct Errors {
    list: Vec<Diagnostic>,
    shown: BTreeMap<String, usize>,
    hidden: BTreeMap<String, usize>,
}

impl Errors {
    fn push(&mut self, d: Diagnostic) {
        let code = d.code.as_str().to_owned();
        let n = self.shown.entry(code.clone()).or_insert(0);
        if *n < CAP {
            *n += 1;
            self.list.push(d);
        } else {
            *self.hidden.entry(code).or_insert(0) += 1;
        }
    }

    fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn finish(mut self) -> Vec<Diagnostic> {
        for d in self.list.clone() {
            if let Some(n) = self.hidden.remove(d.code.as_str()) {
                self.list.push(Diagnostic::error(
                    d.code,
                    format!("{n} more errors of this code are not shown"),
                ));
            }
        }
        self.list
    }
}

fn short(s: &str) -> String {
    s.chars().take(64).collect()
}

fn count(n: usize, what: &str) -> Result<u32, Diagnostic> {
    u32::try_from(n).map_err(|_| {
        Diagnostic::error(
            BKS0005,
            format!("the design has {n} {what}, more than 4294967295"),
        )
    })
}

/// The placement site of the rows: `(Sitewidth, Height)`, or `None` without rows.
///
/// # Errors
///
/// `BKS0105` when the rows differ in height or site width.
pub fn site_size(b: &Bookshelf) -> Result<Option<(f64, f64)>, Diagnostic> {
    let Some(first) = b.rows.first() else {
        return Ok(None);
    };
    let want = (first.site_width, first.height);
    for (i, r) in b.rows.iter().enumerate() {
        if (r.site_width, r.height) != want {
            return Err(Diagnostic::error(
                BKS0105,
                format!(
                    "row {i} has site width {} and height {}, row 0 has {} and {}",
                    r.site_width, r.height, want.0, want.1
                ),
            ));
        }
    }
    Ok(Some(want))
}

fn orient(o: BsOrient) -> Orient {
    match o {
        BsOrient::N => Orient::N,
        BsOrient::S => Orient::S,
        BsOrient::E => Orient::E,
        BsOrient::W => Orient::W,
        BsOrient::FN => Orient::FN,
        BsOrient::FS => Orient::FS,
        BsOrient::FE => Orient::FE,
        BsOrient::FW => Orient::FW,
    }
}

fn is_sideways(o: Orient) -> bool {
    matches!(o, Orient::E | Orient::W | Orient::FE | Orient::FW)
}

fn conv(dbu: DbuPerMicron, v: f64, what: &str, errs: &mut Errors) -> Option<Dbu> {
    match dbu.to_dbu(v) {
        Ok(d) => Some(d),
        Err(e) => {
            errs.push(Diagnostic::error(
                BKS0109,
                format!(
                    "{what}: {e}; the library has {} DBU per Bookshelf unit",
                    dbu.get()
                ),
            ));
            None
        }
    }
}

/// The pin numbers `i` of the library pins of a master in library order, by pin name `p<i>`.
/// `None` when the names are not exactly `p0` to `p<n-1>`.
fn pin_numbers(names: &[&str]) -> Option<Vec<u16>> {
    let mut seen = vec![false; names.len()];
    let mut out = Vec::with_capacity(names.len());
    for n in names {
        let i: usize = n.strip_prefix('p')?.parse().ok()?;
        let slot = seen.get_mut(i)?;
        if std::mem::replace(slot, true) {
            return None;
        }
        out.push(u16::try_from(i).ok()?);
    }
    Some(out)
}

struct Placement {
    at: Point,
    orient: Orient,
    status: PlaceStatus,
}

struct Row {
    origin: Point,
    sites: u32,
    step: Dbu,
}

fn db(e: &DbError) -> Vec<Diagnostic> {
    vec![Diagnostic::from(e.clone())]
}

/// Loads `b` into `txn`.
///
/// `libs` is the library set of the synthetic library built from `m`. The loader stores it with
/// `set_libs`. The set is in memory only; a checkpoint of it cannot be resumed (issue #143).
///
/// The die is the bounding box of the rows. Without rows there is no die.
///
/// # Errors
///
/// Returns the diagnostics when there is an error, before any change: `BKS0101` for a node in
/// `.nets` or `.pl` that `.nodes` does not list, `BKS0102` for a node without a `.pl` line,
/// `BKS0103` for a repeated node or net name, `BKS0104` for a node that `.pl` gives twice,
/// `BKS0105` for rows that differ, `BKS0106` when the design is not empty, `BKS0109` for a
/// length that is not a whole number of DBU, `BKS0114` when `m` or `libs` do not belong to `b`.
/// A database error is returned as its own diagnostic.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one pass per table; short names for the same few quantities"
)]
pub fn load(
    b: &Bookshelf,
    m: &Masters,
    libs: LibSet,
    top: &str,
    txn: &mut Txn<'_>,
) -> Result<(BookshelfSummary, Vec<Diagnostic>), Vec<Diagnostic>> {
    let d = txn.design();
    if d.libs.is_some()
        || d.top.is_some()
        || !d.modules.is_empty()
        || !d.insts.is_empty()
        || !d.nets.is_empty()
    {
        return Err(vec![Diagnostic::error(
            BKS0106,
            "the design already has a netlist or a library set",
        )]);
    }
    let mismatch = |what: String| vec![Diagnostic::error(BKS0114, what)];
    let n_nodes = count(b.nodes.len(), "nodes").map_err(|d| vec![d])?;
    let n_nets = count(b.nets.len(), "nets").map_err(|d| vec![d])?;
    let n_rows = count(b.rows.len(), "rows").map_err(|d| vec![d])?;
    if m.of_node.len() != b.nodes.len()
        || m.pin_of.len() != b.nets.len()
        || m.pin_of
            .iter()
            .zip(&b.nets)
            .any(|(r, n)| r.len() != n.pins.len())
    {
        return Err(mismatch(
            "the masters do not belong to this design".to_owned(),
        ));
    }
    match libs.sites().first() {
        Some(s) if s.name == "core" => {}
        _ => return Err(mismatch("the library has no site `core` first".to_owned())),
    }
    let Ok(dbu) = DbuPerMicron::new(libs.dbu_per_micron()) else {
        return Err(mismatch("the library has no database unit".to_owned()));
    };
    let mut errs = Errors::default();

    // Rows of equal size.
    if let Err(e) = site_size(b) {
        errs.push(e);
    }

    // Names.
    let mut node_ix: HashMap<&str, usize> = HashMap::with_capacity(b.nodes.len());
    for (i, n) in b.nodes.iter().enumerate() {
        if node_ix.insert(n.name.value.as_str(), i).is_some() {
            errs.push(Diagnostic::error(
                BKS0103,
                format!("node name `{}` is used twice", short(&n.name.value)),
            ));
        }
    }
    let mut net_names: HashSet<&str> = HashSet::with_capacity(b.nets.len());
    for n in &b.nets {
        if !net_names.insert(n.name.value.as_str()) {
            errs.push(Diagnostic::error(
                BKS0103,
                format!("net name `{}` is used twice", short(&n.name.value)),
            ));
        }
    }

    // Library cells and their pin orders.
    let mut cells: Vec<LibCellId> = Vec::with_capacity(m.masters.len());
    let mut perm: Vec<Vec<u16>> = Vec::with_capacity(m.masters.len());
    let mut msize: Vec<Point> = Vec::with_capacity(m.masters.len());
    for (k, nm) in m.masters.iter().enumerate() {
        let name = format!("m{k}");
        let Some(cell) = libs.cell(&name) else {
            errs.push(Diagnostic::error(
                BKS0114,
                format!("the library has no cell `{name}`"),
            ));
            continue;
        };
        let lm = libs.master(cell);
        let names: Vec<&str> = lm.pins.iter().map(|p| p.name.as_str()).collect();
        match pin_numbers(&names) {
            Some(p) if p.len() == nm.pins.len() => perm.push(p),
            _ => {
                errs.push(Diagnostic::error(
                    BKS0114,
                    format!(
                        "the pins of library cell `{name}` are not p0 to p{}",
                        nm.pins.len()
                    ),
                ));
                continue;
            }
        }
        cells.push(cell);
        msize.push(lm.size);
    }

    // Positions.
    let mut placed: Vec<Option<Placement>> = (0..b.nodes.len()).map(|_| None).collect();
    for p in &b.places {
        let Some(&i) = node_ix.get(p.node.value.as_str()) else {
            errs.push(Diagnostic::error(
                BKS0101,
                format!(
                    "`.pl` places node `{}`, which `.nodes` does not list",
                    short(&p.node.value)
                ),
            ));
            continue;
        };
        let name = short(&p.node.value);
        let x = conv(dbu, p.at.0, &format!("`.pl` x of node `{name}`"), &mut errs);
        let y = conv(dbu, p.at.1, &format!("`.pl` y of node `{name}`"), &mut errs);
        let slot = &mut placed[i];
        if slot.is_some() {
            errs.push(Diagnostic::error(
                BKS0104,
                format!("`.pl` gives node `{name}` twice"),
            ));
            continue;
        }
        let (Some(x), Some(y)) = (x, y) else {
            // The conversion error is reported; keep the slot taken.
            *slot = Some(Placement {
                at: Point::default(),
                orient: Orient::N,
                status: PlaceStatus::Placed,
            });
            continue;
        };
        let fixed = !matches!(p.fixed, Fixed::No) || !matches!(b.nodes[i].kind, NodeKind::Movable);
        *slot = Some(Placement {
            at: Point { x, y },
            orient: orient(p.orient),
            status: if fixed {
                PlaceStatus::Fixed
            } else {
                PlaceStatus::Placed
            },
        });
    }
    for (i, p) in placed.iter().enumerate() {
        if p.is_none() {
            errs.push(Diagnostic::error(
                BKS0102,
                format!("node `{}` has no `.pl` line", short(&b.nodes[i].name.value)),
            ));
        }
    }

    // Net pins.
    let mut no_offset: u64 = 0;
    let mut total_pins: usize = 0;
    for (n, net) in b.nets.iter().enumerate() {
        for (t, p) in net.pins.iter().enumerate() {
            total_pins += 1;
            no_offset += u64::from(p.offset.is_none());
            if m.pin_of[n][t] == Masters::UNKNOWN_NODE
                || !node_ix.contains_key(p.node.value.as_str())
            {
                errs.push(Diagnostic::error(
                    BKS0101,
                    format!(
                        "net `{}` has a pin on node `{}`, which `.nodes` does not list",
                        short(&net.name.value),
                        short(&p.node.value)
                    ),
                ));
            }
        }
    }
    let n_pins = count(total_pins, "net pins").map_err(|d| vec![d])?;

    // Rows and the die.
    let mut rows: Vec<Row> = Vec::with_capacity(b.rows.len());
    let mut die: Option<(i64, i64, i64, i64)> = None;
    for (i, r) in b.rows.iter().enumerate() {
        let w = |what: &str| format!("row {i} {what}");
        let x = conv(dbu, r.x, &w("origin x"), &mut errs);
        let y = conv(dbu, r.y, &w("coordinate"), &mut errs);
        let h = conv(dbu, r.height, &w("height"), &mut errs);
        let step = conv(dbu, r.site_spacing, &w("site spacing"), &mut errs);
        let (Some(x), Some(y), Some(h), Some(step)) = (x, y, h, step) else {
            continue;
        };
        let x1 = i64::from(x) + i64::from(r.sites) * i64::from(step);
        let origin = Point { x, y };
        let (x, y, h) = (i64::from(x), i64::from(y), i64::from(h));
        let bb = (x.min(x1), y, x.max(x1), y + h);
        die = Some(die.map_or(bb, |d| {
            (d.0.min(bb.0), d.1.min(bb.1), d.2.max(bb.2), d.3.max(bb.3))
        }));
        rows.push(Row {
            origin,
            sites: r.sites,
            step,
        });
    }
    let die_rect = die.and_then(|(x0, y0, x1, y1)| {
        let corners = (
            Dbu::try_from(x0),
            Dbu::try_from(y0),
            Dbu::try_from(x1),
            Dbu::try_from(y1),
        );
        if let (Ok(x0), Ok(y0), Ok(x1), Ok(y1)) = corners {
            Some(Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 }))
        } else {
            errs.push(Diagnostic::error(
                BKS0109,
                "the rows reach beyond the DBU range of the database",
            ));
            None
        }
    });
    if !errs.is_empty() {
        return Err(errs.finish());
    }

    // Everything checked: change the design.
    let mut notes = Vec::new();
    if !b.rows.is_empty() {
        notes.push(Diagnostic::warning(
            BKS0107,
            "the reader ignores `Siteorient`: every row is stored with orientation N",
        ));
    }
    if no_offset > 0 {
        notes.push(Diagnostic::note(
            BKS0108,
            format!("{no_offset} pins have no offset and sit at the node centre"),
        ));
    }
    txn.set_libs(libs).map_err(|e| db(&e))?;
    let Some(set): Option<Arc<LibSet>> = txn.design().libs.clone() else {
        return Err(mismatch("the library set did not load".to_owned()));
    };
    let module = txn.add_module(top);
    txn.set_top(Some(module)).map_err(|e| db(&e))?;

    let mut base: Vec<usize> = Vec::with_capacity(b.nodes.len());
    let mut next = 0usize;
    let mut pin_ids: Vec<PinId> = vec![PinId::new(0); total_pins];
    let mut terminals = 0u32;
    let mut outside = 0u64;
    for (i, node) in b.nodes.iter().enumerate() {
        let k = m.of_node[i] as usize;
        let cell = cells[k];
        let inst = txn
            .add_inst(&node.name.value, module, MasterRef::LibCell(cell))
            .map_err(|e| db(&e))?;
        let pl = placed[i]
            .as_ref()
            .ok_or_else(|| mismatch("a position vanished".to_owned()))?;
        txn.place(inst, pl.at, pl.orient, pl.status)
            .map_err(|e| db(&e))?;
        base.push(next);
        for (j, mp) in set.master(cell).pins.iter().enumerate() {
            let pid = txn.add_pin(inst, &mp.name).map_err(|e| db(&e))?;
            pin_ids[next + usize::from(perm[k][j])] = pid;
        }
        next += perm[k].len();
        terminals += u32::from(!matches!(node.kind, NodeKind::Movable));
        if pl.status == PlaceStatus::Fixed
            && let Some(r) = die_rect
        {
            let (w, h) = if is_sideways(pl.orient) {
                (msize[k].y, msize[k].x)
            } else {
                (msize[k].x, msize[k].y)
            };
            let inside = pl.at.x >= r.lo.x
                && pl.at.y >= r.lo.y
                && i64::from(pl.at.x) + i64::from(w) <= i64::from(r.hi.x)
                && i64::from(pl.at.y) + i64::from(h) <= i64::from(r.hi.y);
            outside += u64::from(!inside);
        }
    }
    for (n, net) in b.nets.iter().enumerate() {
        let id = txn.add_net(&net.name.value, module).map_err(|e| db(&e))?;
        for (t, p) in net.pins.iter().enumerate() {
            let Some(&i) = node_ix.get(p.node.value.as_str()) else {
                continue;
            };
            let slot = base[i] + usize::from(m.pin_of[n][t]);
            let pin = pin_ids[slot];
            txn.connect(pin, Some(id)).map_err(|e| db(&e))?;
        }
    }
    for (i, r) in rows.iter().enumerate() {
        txn.add_row(
            &i.to_string(),
            "core",
            r.origin,
            Orient::N,
            r.sites,
            Point { x: r.step, y: 0 },
        );
    }
    if die_rect.is_some() {
        txn.set_die(die_rect).map_err(|e| db(&e))?;
    }
    if outside > 0 {
        notes.push(Diagnostic::note(
            BKS0113,
            format!(
                "{outside} fixed nodes do not lie inside the die, the bounding box of the rows"
            ),
        ));
    }
    Ok((
        BookshelfSummary {
            nodes: n_nodes,
            terminals,
            nets: n_nets,
            pins: n_pins,
            rows: n_rows,
        },
        notes,
    ))
}
