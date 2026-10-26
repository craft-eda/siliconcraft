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

use sc_api::diag::{Code, Diagnostic};
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{LibCellId, PinId};
use sc_core::units::{DbuPerMicron, MAX_SCALE, UnitError};
use sc_db::library::Site;
use sc_db::{DbError, LibSet, MasterRef, PlaceStatus, Txn};

use crate::bookshelf::masters::Masters;
use crate::bookshelf::model::{Bookshelf, BsOrient, Fixed, NodeKind};
use crate::codes::{
    BKS0101, BKS0102, BKS0103, BKS0104, BKS0105, BKS0106, BKS0107, BKS0108, BKS0109, BKS0113,
    BKS0114, BKS0116,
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
    hidden: BTreeMap<String, (Code, usize)>,
    advice: AdviceCache,
}

impl Errors {
    fn push(&mut self, d: Diagnostic) {
        let key = d.code.as_str().to_owned();
        let n = self.shown.entry(key.clone()).or_insert(0);
        if *n < CAP {
            *n += 1;
            self.list.push(d);
        } else {
            self.hidden.entry(key).or_insert((d.code, 0)).1 += 1;
        }
    }

    fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn finish(mut self) -> Vec<Diagnostic> {
        for (code, n) in self.hidden.into_values() {
            self.list.push(Diagnostic::error(
                code,
                format!("{n} more errors of this code are not shown"),
            ));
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
            BKS0116,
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

/// What to do about a length that is not whole DBU: the scale to use, or that none up to
/// [`MAX_SCALE`] works. Empty for an error that a scale cannot fix. Starts with `; `.
#[must_use]
pub fn scale_advice(dbu: DbuPerMicron, v: f64, e: &UnitError) -> String {
    let have = dbu.get();
    if !matches!(e, UnitError::NotExact { .. }) {
        return format!("; lib.synthetic.scale is {have}");
    }
    match dbu.exact_scale(v, MAX_SCALE) {
        Some(s) => format!("; lib.synthetic.scale is {have}, use {s} or a multiple of it"),
        None => {
            format!("; lib.synthetic.scale is {have} and no scale up to {MAX_SCALE} makes it exact")
        }
    }
}

/// How many values get the search for an exact scale. It is a search over up to
/// [`MAX_SCALE`] candidates, so it runs for the first values only, which are the ones shown.
pub const ADVICE_SEARCHES: usize = 20;

/// The scale advice of a call: a value is searched once, and at most [`ADVICE_SEARCHES`]
/// values are searched. A later value gets the short form that names the knob.
#[derive(Default)]
pub struct AdviceCache {
    by_value: BTreeMap<(u32, u64), String>,
    /// How many searches ran.
    pub searches: usize,
}

impl AdviceCache {
    /// The advice of [`scale_advice`], searched at most once per distinct value.
    pub fn advice(&mut self, dbu: DbuPerMicron, v: f64, e: &UnitError) -> String {
        if !matches!(e, UnitError::NotExact { .. }) {
            return scale_advice(dbu, v, e);
        }
        let key = (dbu.get(), v.to_bits());
        if let Some(s) = self.by_value.get(&key) {
            return s.clone();
        }
        if self.searches >= ADVICE_SEARCHES {
            return format!("; lib.synthetic.scale is {}", dbu.get());
        }
        self.searches += 1;
        let s = scale_advice(dbu, v, e);
        self.by_value.insert(key, s.clone());
        s
    }
}

fn conv(dbu: DbuPerMicron, v: f64, what: &str, errs: &mut Errors) -> Option<Dbu> {
    match dbu.to_dbu(v) {
        Ok(d) => Some(d),
        Err(e) => {
            let advice = errs.advice.advice(dbu, v, &e);
            errs.push(Diagnostic::error(BKS0109, format!("{what}: {e}{advice}")));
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

#[derive(Clone, Copy)]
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

/// What `validate` found and `apply` stores.
struct Plan<'a> {
    cells: Vec<LibCellId>,
    perm: Vec<Vec<u16>>,
    msize: Vec<Point>,
    node_ix: HashMap<&'a str, usize>,
    placed: Vec<Placement>,
    rows: Vec<Row>,
    die: Option<Rect>,
    total_pins: usize,
    summary: BookshelfSummary,
}

/// The library cells of the masters, their pin orders and sizes. A master the library does not
/// match is reported as `BKS0114`; a size that is not whole DBU as `BKS0109`.
#[allow(
    clippy::many_single_char_names,
    reason = "short names for the same few quantities"
)]
fn check_library(
    m: &Masters,
    libs: &LibSet,
    dbu: DbuPerMicron,
    errs: &mut Errors,
) -> (Vec<LibCellId>, Vec<Vec<u16>>, Vec<Point>) {
    let mut cells = Vec::with_capacity(m.masters.len());
    let mut perm = Vec::with_capacity(m.masters.len());
    let mut msize = Vec::with_capacity(m.masters.len());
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
        let Some(order) = pin_numbers(&names).filter(|p| p.len() == nm.pins.len()) else {
            errs.push(Diagnostic::error(
                BKS0114,
                format!(
                    "the pins of library cell `{name}` are not p0 to p{}",
                    nm.pins.len()
                ),
            ));
            continue;
        };
        let w = conv(dbu, nm.size.0, &format!("width of master {name}"), errs);
        let h = conv(dbu, nm.size.1, &format!("height of master {name}"), errs);
        if let (Some(w), Some(h)) = (w, h)
            && (w, h) != (lm.size.x, lm.size.y)
        {
            errs.push(Diagnostic::error(
                BKS0114,
                format!(
                    "library cell `{name}` is {} x {} DBU, the node size is {w} x {h}",
                    lm.size.x, lm.size.y
                ),
            ));
            continue;
        }
        cells.push(cell);
        perm.push(order);
        msize.push(lm.size);
    }
    (cells, perm, msize)
}

/// The rows in DBU and the die, the bounding box of the rows.
#[allow(
    clippy::many_single_char_names,
    reason = "short names for the same few quantities"
)]
fn check_rows(b: &Bookshelf, dbu: DbuPerMicron, errs: &mut Errors) -> (Vec<Row>, Option<Rect>) {
    let mut rows = Vec::with_capacity(b.rows.len());
    let mut die: Option<(i64, i64, i64, i64)> = None;
    for (i, r) in b.rows.iter().enumerate() {
        let w = |what: &str| format!("row {i} {what}");
        let x = conv(dbu, r.x, &w("origin x"), errs);
        let y = conv(dbu, r.y, &w("coordinate"), errs);
        let h = conv(dbu, r.height, &w("height"), errs);
        let step = conv(dbu, r.site_spacing, &w("site spacing"), errs);
        let (Some(x), Some(y), Some(h), Some(step)) = (x, y, h, step) else {
            continue;
        };
        let origin = Point { x, y };
        let (x, y, h) = (i64::from(x), i64::from(y), i64::from(h));
        let x1 = x + i64::from(r.sites) * i64::from(step);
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
    let die = die.and_then(|(x0, y0, x1, y1)| {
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
    (rows, die)
}

/// The positions in DBU, one per node in `.nodes` order.
#[allow(
    clippy::many_single_char_names,
    reason = "short names for the same few quantities"
)]
fn check_places(
    b: &Bookshelf,
    dbu: DbuPerMicron,
    node_ix: &HashMap<&str, usize>,
    errs: &mut Errors,
) -> Vec<Placement> {
    let mut placed: Vec<Option<Placement>> = vec![None; b.nodes.len()];
    for p in &b.places {
        let name = short(&p.node.value);
        let Some(&i) = node_ix.get(p.node.value.as_str()) else {
            errs.push(Diagnostic::error(
                BKS0101,
                format!("`.pl` places node `{name}`, which `.nodes` does not list"),
            ));
            continue;
        };
        let x = conv(dbu, p.at.0, &format!("`.pl` x of node `{name}`"), errs);
        let y = conv(dbu, p.at.1, &format!("`.pl` y of node `{name}`"), errs);
        if placed[i].is_some() {
            errs.push(Diagnostic::error(
                BKS0104,
                format!("`.pl` gives node `{name}` twice"),
            ));
            continue;
        }
        let fixed = !matches!(p.fixed, Fixed::No) || !matches!(b.nodes[i].kind, NodeKind::Movable);
        // A failed conversion is reported above; the slot is taken either way.
        placed[i] = Some(Placement {
            at: Point {
                x: x.unwrap_or_default(),
                y: y.unwrap_or_default(),
            },
            orient: orient(p.orient),
            status: if fixed {
                PlaceStatus::Fixed
            } else {
                PlaceStatus::Placed
            },
        });
    }
    for (n, p) in b.nodes.iter().zip(&placed) {
        if p.is_none() {
            errs.push(Diagnostic::error(
                BKS0102,
                format!("node `{}` has no `.pl` line", short(&n.name.value)),
            ));
        }
    }
    placed.into_iter().flatten().collect()
}

/// Rows of equal size, and the library site is that size.
fn check_site(b: &Bookshelf, site: &Site, dbu: DbuPerMicron, errs: &mut Errors) {
    match site_size(b) {
        Err(e) => errs.push(e),
        Ok(None) => {}
        Ok(Some((w, h))) => {
            let sw = conv(dbu, w, "site width", errs);
            let sh = conv(dbu, h, "site height", errs);
            if let (Some(sw), Some(sh)) = (sw, sh)
                && (sw, sh) != (site.size.x, site.size.y)
            {
                errs.push(Diagnostic::error(
                    BKS0114,
                    format!(
                        "the library site is {} x {} DBU, the rows have {sw} x {sh}",
                        site.size.x, site.size.y
                    ),
                ));
            }
        }
    }
}

fn check_net_names(b: &Bookshelf, errs: &mut Errors) {
    let mut seen: HashSet<&str> = HashSet::with_capacity(b.nets.len());
    for n in &b.nets {
        if !seen.insert(n.name.value.as_str()) {
            errs.push(Diagnostic::error(
                BKS0103,
                format!("net name `{}` is used twice", short(&n.name.value)),
            ));
        }
    }
}

/// Checks that every net pin has a node. Returns the pins without offset and all pins.
fn check_net_pins(
    b: &Bookshelf,
    m: &Masters,
    node_ix: &HashMap<&str, usize>,
    errs: &mut Errors,
) -> (u64, usize) {
    let (mut no_offset, mut total) = (0u64, 0usize);
    for (n, net) in b.nets.iter().enumerate() {
        for (t, p) in net.pins.iter().enumerate() {
            total += 1;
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
    (no_offset, total)
}

/// The warning and the note that do not depend on the apply step.
fn notes(b: &Bookshelf, no_offset: u64) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if !b.rows.is_empty() {
        out.push(Diagnostic::warning(
            BKS0107,
            "the reader ignores `Siteorient`: every row is stored with orientation N",
        ));
    }
    if no_offset > 0 {
        out.push(Diagnostic::note(
            BKS0108,
            format!("{no_offset} pins have no offset and sit at the node centre"),
        ));
    }
    out
}

/// Every check, before any change. Returns the plan and the notes.
#[allow(
    clippy::many_single_char_names,
    reason = "short names for the same few quantities"
)]
fn validate<'a>(
    b: &'a Bookshelf,
    m: &Masters,
    libs: &LibSet,
    txn: &Txn<'_>,
) -> Result<(Plan<'a>, Vec<Diagnostic>), Vec<Diagnostic>> {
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
    let rows_n = count(b.rows.len(), "rows").map_err(|d| vec![d])?;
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
    let Some(site) = libs.sites().first().filter(|s| s.name == "core") else {
        return Err(mismatch("the library has no site `core` first".to_owned()));
    };
    let Ok(dbu) = DbuPerMicron::new(libs.dbu_per_micron()) else {
        return Err(mismatch("the library has no database unit".to_owned()));
    };
    let mut node_ix: HashMap<&str, usize> = HashMap::with_capacity(b.nodes.len());
    for (i, n) in b.nodes.iter().enumerate() {
        if node_ix.insert(n.name.value.as_str(), i).is_some() {
            return Err(mismatch(format!(
                "node name `{}` is used twice; the masters were made from another design",
                short(&n.name.value)
            )));
        }
    }
    let mut errs = Errors::default();

    check_site(b, site, dbu, &mut errs);
    check_net_names(b, &mut errs);
    let (cells, perm, msize) = check_library(m, libs, dbu, &mut errs);
    let placed = check_places(b, dbu, &node_ix, &mut errs);

    let (no_offset, total_pins) = check_net_pins(b, m, &node_ix, &mut errs);
    let pins = count(total_pins, "net pins").map_err(|d| vec![d])?;
    let (rows, die) = check_rows(b, dbu, &mut errs);
    if !errs.is_empty() {
        return Err(errs.finish());
    }

    let notes = notes(b, no_offset);
    let terminals = b
        .nodes
        .iter()
        .filter(|n| !matches!(n.kind, NodeKind::Movable))
        .count();
    let summary = BookshelfSummary {
        nodes: n_nodes,
        terminals: count(terminals, "terminals").map_err(|d| vec![d])?,
        nets: n_nets,
        pins,
        rows: rows_n,
    };
    let plan = Plan {
        cells,
        perm,
        msize,
        node_ix,
        placed,
        rows,
        die,
        total_pins,
        summary,
    };
    Ok((plan, notes))
}

/// Writes the checked design. An error here is a database error; the library set may be loaded
/// already, so the caller drops the transaction.
#[allow(
    clippy::many_single_char_names,
    reason = "short names for the same few quantities"
)]
fn apply(
    b: &Bookshelf,
    m: &Masters,
    libs: LibSet,
    top: &str,
    txn: &mut Txn<'_>,
    plan: &Plan<'_>,
) -> Result<Option<Diagnostic>, Vec<Diagnostic>> {
    let set = libs.clone();
    txn.set_libs(libs).map_err(|e| db(&e))?;
    let module = txn.add_module(top);
    txn.set_top(Some(module)).map_err(|e| db(&e))?;

    let mut base: Vec<usize> = Vec::with_capacity(b.nodes.len());
    let mut next = 0usize;
    let mut pin_ids: Vec<PinId> = vec![PinId::new(0); plan.total_pins];
    let mut outside = 0u64;
    for (i, node) in b.nodes.iter().enumerate() {
        let k = m.of_node[i] as usize;
        let cell = plan.cells[k];
        let inst = txn
            .add_inst(&node.name.value, module, MasterRef::LibCell(cell))
            .map_err(|e| db(&e))?;
        let pl = plan.placed[i];
        txn.place(inst, pl.at, pl.orient, pl.status)
            .map_err(|e| db(&e))?;
        base.push(next);
        for (j, mp) in set.master(cell).pins.iter().enumerate() {
            let pid = txn.add_pin(inst, &mp.name).map_err(|e| db(&e))?;
            pin_ids[next + usize::from(plan.perm[k][j])] = pid;
        }
        next += plan.perm[k].len();
        if pl.status == PlaceStatus::Fixed
            && let Some(r) = plan.die
        {
            let size = plan.msize[k];
            let (w, h) = if is_sideways(pl.orient) {
                (size.y, size.x)
            } else {
                (size.x, size.y)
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
            let Some(&i) = plan.node_ix.get(p.node.value.as_str()) else {
                continue;
            };
            let pin = pin_ids[base[i] + usize::from(m.pin_of[n][t])];
            txn.connect(pin, Some(id)).map_err(|e| db(&e))?;
        }
    }
    for (i, r) in plan.rows.iter().enumerate() {
        txn.add_row(
            &i.to_string(),
            "core",
            r.origin,
            Orient::N,
            r.sites,
            Point { x: r.step, y: 0 },
        );
    }
    if plan.die.is_some() {
        txn.set_die(plan.die).map_err(|e| db(&e))?;
    }
    Ok((outside > 0).then(|| {
        Diagnostic::note(
            BKS0113,
            format!(
                "{outside} fixed nodes do not lie fully inside the die, the bounding box of the rows"
            ),
        )
    }))
}

/// Loads `b` into `txn`.
///
/// `libs` is the library set of the synthetic library built from `m`. The loader stores it with
/// `set_libs`. The set is in memory only, so a checkpoint resumes only if the caller writes the
/// library to the recorded path, as `io.read_bookshelf` does.
///
/// The die is the bounding box of the rows. Without rows there is no die. A fixed node is
/// outside when it does not lie fully inside the die; the note `BKS0113` counts them.
///
/// Every check runs before the first change. On an error from `validate` the transaction is
/// untouched. If the database reports an error while the design is written, which is not
/// expected after the checks, the library set may be loaded already: the caller must drop the
/// transaction.
///
/// # Errors
///
/// Returns the diagnostics when there is an error: `BKS0101` for a node in `.nets` or `.pl`
/// that `.nodes` does not list, `BKS0102` for a node without a `.pl` line, `BKS0103` for a net
/// name used twice, `BKS0104` for a node that `.pl` gives twice, `BKS0105` for rows that differ,
/// `BKS0106` when the design is not empty, `BKS0109` for a length that is not a whole number of
/// DBU or is out of range, `BKS0114` when `m` or `libs` do not belong to `b` (including a node
/// name used twice, which `masters` rejects). A database error is returned as its own
/// diagnostic.
pub fn load(
    b: &Bookshelf,
    m: &Masters,
    libs: LibSet,
    top: &str,
    txn: &mut Txn<'_>,
) -> Result<(BookshelfSummary, Vec<Diagnostic>), Vec<Diagnostic>> {
    let (plan, mut notes) = validate(b, m, &libs, txn)?;
    notes.extend(apply(b, m, libs, top, txn, &plan)?);
    Ok((plan.summary, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::disallowed_methods, reason = "a test measures the time")]
    fn advice_is_searched_for_at_most_the_shown_values() {
        let dbu = DbuPerMicron::new(1).unwrap();
        let mut errs = Errors::default();
        let start = std::time::Instant::now();
        for i in 0..100_000_u32 {
            // Every value is different and not a whole DBU: x.5 needs scale 2.
            assert_eq!(conv(dbu, f64::from(i) + 0.5, "v", &mut errs), None);
        }
        assert!(start.elapsed().as_secs_f64() < 1.0, "{:?}", start.elapsed());
        assert!(errs.advice.searches <= 20, "{}", errs.advice.searches);
        let list = errs.finish();
        assert_eq!(list.len(), 21);
        assert!(list[0].message.contains("lib.synthetic.scale is 1, use 2"));
        assert!(
            list[20].message.starts_with("99980 more errors"),
            "{}",
            list[20].message
        );
    }

    #[test]
    fn the_same_value_is_searched_once() {
        let dbu = DbuPerMicron::new(1).unwrap();
        let mut cache = AdviceCache::default();
        let e = UnitError::NotExact { microns: 0.5 };
        let a = cache.advice(dbu, 0.5, &e);
        assert_eq!(cache.advice(dbu, 0.5, &e), a);
        assert_eq!(cache.searches, 1);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_count_above_32_bits_is_bks0116() {
        assert_eq!(count(7, "nodes").unwrap(), 7);
        let n = usize::try_from(u64::from(u32::MAX) + 1).unwrap();
        let e = count(n, "net pins").unwrap_err();
        assert_eq!(e.code.as_str(), "BKS0116");
        assert!(e.message.contains("4294967296 net pins"), "{}", e.message);
    }
}
