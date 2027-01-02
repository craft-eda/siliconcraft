//! Parasitics: the RC network of a net, per RC corner.
//!
//! The database stores what an extraction or a SPEF file gives: for each RC corner, the nets
//! that have a network. Units are kOhm and fF. A net without a network keeps the estimate of
//! the timer. An edit that changes the pins, the segments or the vias of a net drops the
//! network of that net in the same transaction ([`crate::Txn`]), so a stored network always
//! matches the net it is stored for.
//!
//! Corners only grow ([`crate::Txn::add_corner`] appends and `set_libs` runs before any
//! network exists), so an RC corner that holds networks stays an RC corner of the design.
//! The checkpoint reader checks it all the same.

use std::sync::Arc;

use craft_core::geom::Point;
use craft_core::id::{LayerId, NetId, PinId};
use serde::{Deserialize, Serialize};

use crate::column::Column;
use crate::design::Design;
use crate::error::DbError;

/// The format byte of `para.record`.
const FORMAT: u8 = 1;

/// One node of an RC network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RcNode {
    /// The instance pin the node stands for, or `None` for a node inside the wire or at a
    /// port.
    pub pin: Option<PinId>,
    /// Where the node is.
    pub at: Point,
    /// The routing layer of the node, if it has one.
    pub layer: Option<LayerId>,
}

/// The RC network of one net in one RC corner.
///
/// Node indices are positions in `nodes`. Resistances are in kOhm, capacitances in fF.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RcNet {
    /// The nodes.
    pub nodes: Vec<RcNode>,
    /// The resistors: the two node indices and the resistance.
    pub res: Vec<(u32, u32, f64)>,
    /// The capacitance to ground of each node, one value per node.
    pub gnd: Vec<f64>,
    /// The coupling capacitors: the node of this net, the other net, its node and the
    /// capacitance. Empty while coupling is folded into `gnd`.
    pub couple: Vec<(u32, NetId, u32, f64)>,
}

/// The networks of one RC corner. A stored value has at least one net.
///
/// The networks are kept by net ID in a chunked copy-on-write [`Column`], like the rows of
/// the other per-net tables: cloning is one `Arc` clone, and an edit of one net copies one
/// chunk (65 536 rows), not the stored networks.
#[derive(Clone, Debug, Default)]
pub struct Parasitics {
    /// The name of the RC corner: the `rc` of a corner of the design.
    pub rc_corner: String,
    rows: Column<Option<Arc<RcNet>>>,
    count: u32,
}

impl PartialEq for Parasitics {
    fn eq(&self, other: &Self) -> bool {
        self.rc_corner == other.rc_corner
            && self.count == other.count
            && self
                .iter()
                .zip(other.iter())
                .all(|(a, b)| a.0 == b.0 && a.1 == b.1)
    }
}

impl Parasitics {
    /// An RC corner with the networks `nets`, which must be in ascending net order without
    /// repeats. The column has a row for every net up to the last given.
    #[must_use]
    pub fn from_nets(rc_corner: &str, nets: impl IntoIterator<Item = (NetId, Arc<RcNet>)>) -> Self {
        let mut p = Parasitics {
            rc_corner: rc_corner.to_owned(),
            ..Parasitics::default()
        };
        for (n, rc) in nets {
            p.insert(n, rc);
        }
        p
    }

    /// The number of nets with a network.
    #[must_use]
    pub fn len(&self) -> usize {
        self.count as usize
    }

    /// True when no net has a network.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The network of `net`.
    #[must_use]
    pub fn get(&self, net: NetId) -> Option<&Arc<RcNet>> {
        if net.raw() < self.rows.len() {
            self.rows.get(net.raw()).as_ref()
        } else {
            None
        }
    }

    /// The nets with a network and their networks, in net order. Walks the rows, so its cost
    /// is that of the highest net ID.
    pub fn iter(&self) -> impl Iterator<Item = (NetId, &Arc<RcNet>)> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| Some((NetId::new(u32::try_from(i).ok()?), r.as_ref()?)))
    }

    /// The number of chunks of the rows.
    #[cfg(test)]
    pub(crate) fn chunks(&self) -> usize {
        self.rows.chunk_count()
    }

    /// The number of chunks of the rows that are not shared with `other`.
    #[cfg(test)]
    pub(crate) fn unshared_chunks(&self, other: &Self) -> usize {
        (0..self.rows.chunk_count())
            .filter(|&i| !self.rows.shares_chunk_with(&other.rows, i))
            .count()
    }

    /// Stores the network of `net`, replacing one. Rows up to `net` are added when missing
    /// (the cost of the gap). One chunk is copied when the column is shared.
    pub(crate) fn insert(&mut self, net: NetId, rc: Arc<RcNet>) {
        while self.rows.len() <= net.raw() {
            self.rows.push(None);
        }
        if self.rows.get(net.raw()).is_none() {
            self.count += 1;
        }
        self.rows.set(net.raw(), Some(rc));
    }

    /// Removes the network of `net`; true when there was one. Copies one chunk when shared.
    pub(crate) fn remove(&mut self, net: NetId) -> bool {
        if self.get(net).is_none() {
            return false;
        }
        self.rows.set(net.raw(), None);
        self.count -= 1;
        true
    }
}

/// A value that is finite, not negative and not negative zero.
fn good(v: f64) -> bool {
    v.is_finite() && v >= 0.0 && !v.is_sign_negative()
}

/// Turns negative zero into zero, so equal networks have equal bytes.
pub(crate) fn normalise(rc: &mut RcNet) {
    let fix = |v: &mut f64| {
        if *v == 0.0 {
            *v = 0.0;
        }
    };
    rc.res.iter_mut().for_each(|r| fix(&mut r.2));
    rc.gnd.iter_mut().for_each(fix);
    rc.couple.iter_mut().for_each(|c| fix(&mut c.3));
}

/// Checks the network `rc` of `net` against `d`: the net is live, the nodes have live pins of
/// the net and layers of the library set, the indices are in range, the values are finite
/// and not negative, and there are no coupling capacitors (coupling is folded into the
/// ground capacitances).
///
/// # Errors
/// The first rule that fails, as text. `Txn::set_parasitics` applies the same rules (after it
/// turns negative zero into zero), so a caller that passes this check is not refused for the
/// network by that call.
pub fn check_net(d: &Design, net: NetId, rc: &RcNet) -> Result<(), String> {
    if net.raw() >= d.nets.len() || !d.nets.is_alive(net) {
        return Err("the net is not live".to_owned());
    }
    let n = rc.nodes.len();
    if n == 0 {
        return Err("the network has no node".to_owned());
    }
    let layers = d.libs.as_ref().map(|l| l.layers().len());
    for (i, node) in rc.nodes.iter().enumerate() {
        if let Some(p) = node.pin
            && (p.raw() >= d.pins.len()
                || !d.pins.is_alive(p)
                || *d.pins.net.get(p.raw()) != Some(net))
        {
            return Err(format!(
                "node {i} is on pin {p}, which is not a live pin of the net"
            ));
        }
        if let (Some(l), Some(count)) = (node.layer, layers)
            && l.index() >= count
        {
            return Err(format!(
                "node {i} is on layer {l}, which the library set lacks"
            ));
        }
    }
    for &(a, b, r) in &rc.res {
        if a as usize >= n || b as usize >= n {
            return Err(format!("a resistor joins nodes {a} and {b} of {n}"));
        }
        if a == b {
            return Err(format!("a resistor joins node {a} to itself"));
        }
        if !good(r) {
            return Err("a resistance is not a finite number of at least 0".to_owned());
        }
    }
    if rc.gnd.len() != n {
        return Err(format!(
            "{} ground capacitances for {n} nodes",
            rc.gnd.len()
        ));
    }
    if !rc.gnd.iter().all(|&c| good(c)) {
        return Err("a ground capacitance is not a finite number of at least 0".to_owned());
    }
    if !rc.couple.is_empty() {
        return Err("the network has coupling capacitors, which are not stored".to_owned());
    }
    Ok(())
}

/// The wire form of one RC corner: its name and its networks by net, ascending.
#[derive(Serialize, Deserialize)]
struct Wire {
    rc_corner: String,
    nets: Vec<(NetId, Arc<RcNet>)>,
}

/// The canonical bytes of `para.record`: a format byte, then the postcard encoding of the
/// list of RC corners.
///
/// # Errors
/// The postcard error, which cannot happen for these types.
pub fn to_bytes(list: &[Arc<Parasitics>]) -> Result<Vec<u8>, postcard::Error> {
    let wire: Vec<Wire> = list
        .iter()
        .map(|p| Wire {
            rc_corner: p.rc_corner.clone(),
            nets: p.iter().map(|(n, r)| (n, Arc::clone(r))).collect(),
        })
        .collect();
    let mut out = vec![FORMAT];
    out.extend(postcard::to_stdvec(&wire)?);
    Ok(out)
}

/// The bytes of [`to_bytes`], made a range at a time, so the encoding of all networks is
/// never in memory at once.
///
/// The postcard encoding of the list is the concatenation of independent pieces: the format
/// byte with the length of the list, then for each RC corner its name with the number of its
/// networks, then each network with its net. One pass in parallel measures the encoding of each
/// piece; a range is made by encoding again the pieces that overlap it. A network of more than
/// `BLOCK` entries is cut into pieces of that many, so the work for a range does not grow with
/// the largest network.
pub struct Encoder<'a> {
    pieces: Vec<Piece<'a>>,
    /// The offset of each piece in the bytes, and the length of the bytes last.
    starts: Vec<u64>,
}

/// The most entries of a network that are one piece of an [`Encoder`].
const BLOCK: usize = 1024;

/// A piece of the bytes of [`Encoder`].
enum Piece<'a> {
    /// Bytes encoded once: the head of the list or of an RC corner.
    Head(Vec<u8>),
    /// One network with its net.
    Net(NetId, &'a RcNet),
    /// Entries of a list of a large network, without the length of the list.
    Nodes(&'a [RcNode]),
    /// The same of its resistors.
    Res(&'a [(u32, u32, f64)]),
    /// The same of its capacitances to ground.
    Gnd(&'a [f64]),
    /// The same of its coupling capacitors.
    Couple(&'a [(u32, NetId, u32, f64)]),
}

/// The encoding of entries one after the other.
fn entries<T: Serialize>(list: &[T]) -> Result<Vec<u8>, postcard::Error> {
    list.iter()
        .try_fold(Vec::new(), |out, x| postcard::to_extend(x, out))
}

/// Adds the pieces of the network `rc` of `net`.
fn net_pieces<'a>(
    net: NetId,
    rc: &'a RcNet,
    out: &mut Vec<Piece<'a>>,
) -> Result<(), postcard::Error> {
    let RcNet {
        nodes,
        res,
        gnd,
        couple,
    } = rc;
    if nodes.len() + res.len() + gnd.len() + couple.len() <= BLOCK {
        out.push(Piece::Net(net, rc));
        return Ok(());
    }
    out.push(Piece::Head(postcard::to_stdvec(&(net, nodes.len()))?));
    out.extend(nodes.chunks(BLOCK).map(Piece::Nodes));
    out.push(Piece::Head(postcard::to_stdvec(&res.len())?));
    out.extend(res.chunks(BLOCK).map(Piece::Res));
    out.push(Piece::Head(postcard::to_stdvec(&gnd.len())?));
    out.extend(gnd.chunks(BLOCK).map(Piece::Gnd));
    out.push(Piece::Head(postcard::to_stdvec(&couple.len())?));
    out.extend(couple.chunks(BLOCK).map(Piece::Couple));
    Ok(())
}

impl Piece<'_> {
    fn bytes(&self) -> Result<std::borrow::Cow<'_, [u8]>, postcard::Error> {
        Ok(match self {
            Piece::Head(b) => std::borrow::Cow::Borrowed(b.as_slice()),
            Piece::Net(n, rc) => std::borrow::Cow::Owned(postcard::to_stdvec(&(*n, *rc))?),
            Piece::Nodes(l) => std::borrow::Cow::Owned(entries(l)?),
            Piece::Res(l) => std::borrow::Cow::Owned(entries(l)?),
            Piece::Gnd(l) => std::borrow::Cow::Owned(entries(l)?),
            Piece::Couple(l) => std::borrow::Cow::Owned(entries(l)?),
        })
    }
}

impl<'a> Encoder<'a> {
    /// The encoder of the bytes of `list`.
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn new(list: &'a [Arc<Parasitics>]) -> Result<Self, postcard::Error> {
        use rayon::prelude::*;
        let mut pieces = Vec::new();
        let mut head = vec![FORMAT];
        head.extend(postcard::to_stdvec(&list.len())?);
        pieces.push(Piece::Head(head));
        for p in list {
            let nets: Vec<(NetId, &RcNet)> = p.iter().map(|(n, r)| (n, &**r)).collect();
            pieces.push(Piece::Head(postcard::to_stdvec(&(
                &p.rc_corner,
                nets.len(),
            ))?));
            for (n, r) in nets {
                net_pieces(n, r, &mut pieces)?;
            }
        }
        let lens = pieces
            .par_iter()
            .map(|p| p.bytes().map(|b| b.len() as u64))
            .collect::<Result<Vec<_>, _>>()?;
        let mut starts = Vec::with_capacity(lens.len() + 1);
        let mut at = 0;
        for l in lens {
            starts.push(at);
            at += l;
        }
        starts.push(at);
        Ok(Encoder { pieces, starts })
    }

    /// The number of bytes.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.starts.last().copied().unwrap_or(0)
    }

    /// True when there are no bytes (never: the format byte is always there).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes in `range`, clipped to [`Encoder::len`].
    ///
    /// # Errors
    /// The postcard error, which cannot happen for these types.
    pub fn bytes(&self, range: std::ops::Range<u64>) -> Result<Vec<u8>, postcard::Error> {
        let hi = range.end.min(self.len());
        let lo = range.start.min(hi);
        let mut out = Vec::with_capacity(usize::try_from(hi - lo).unwrap_or(0));
        let mut i = self.starts.partition_point(|&s| s <= lo).saturating_sub(1);
        while i < self.pieces.len() && self.starts[i] < hi {
            let b = self.pieces[i].bytes()?;
            let s = self.starts[i];
            let from = usize::try_from(lo.saturating_sub(s))
                .unwrap_or(usize::MAX)
                .min(b.len());
            let to = usize::try_from(hi - s).unwrap_or(usize::MAX).min(b.len());
            out.extend_from_slice(&b[from..to]);
            i += 1;
        }
        Ok(out)
    }
}

/// Decodes the bytes of `para.record` and checks them against `d`. The bytes must be the
/// canonical encoding of a list of RC corners in ascending name order, each an RC corner of
/// `d` with at least one valid network, nets ascending. No count read from the bytes sizes an
/// allocation beyond what serde caps, and a net ID is checked against the nets of `d`
/// before a row is made for it.
///
/// # Errors
/// What is wrong with the bytes.
pub fn from_bytes(bytes: &[u8], d: &Design) -> Result<Vec<Arc<Parasitics>>, String> {
    let Some((&format, body)) = bytes.split_first() else {
        return Err("does not decode: it is empty".to_owned());
    };
    if format != FORMAT {
        return Err(format!("has an unknown parasitics format {format}"));
    }
    let (wire, rest) = postcard::take_from_bytes::<Vec<Wire>>(body)
        .map_err(|e| format!("does not decode: {e}"))?;
    if !rest.is_empty() {
        return Err("is not in canonical form".to_owned());
    }
    let again = postcard::to_stdvec(&wire).map_err(|e| format!("does not encode: {e}"))?;
    if again != *body {
        return Err("is not in canonical form".to_owned());
    }
    if wire.is_empty() {
        return Err("has no RC corner".to_owned());
    }
    let mut out = Vec::with_capacity(wire.len());
    for (i, w) in wire.iter().enumerate() {
        if i > 0 && wire[i - 1].rc_corner >= w.rc_corner {
            return Err(format!(
                "has the RC corner {} out of order or twice",
                w.rc_corner
            ));
        }
        if !d.corners.iter().any(|c| c.rc == w.rc_corner) {
            return Err(format!(
                "names the RC corner {}, which no corner of the design has",
                w.rc_corner
            ));
        }
        if w.nets.is_empty() {
            return Err(format!("has no net for the RC corner {}", w.rc_corner));
        }
        for (j, (net, rc)) in w.nets.iter().enumerate() {
            if j > 0 && w.nets[j - 1].0 >= *net {
                return Err(format!(
                    "has the nets of {} out of order or twice",
                    w.rc_corner
                ));
            }
            check_net(d, *net, rc)
                .map_err(|e| format!("has a bad network for {net} in {}: {e}", w.rc_corner))?;
        }
        out.push(Arc::new(Parasitics::from_nets(
            &w.rc_corner,
            w.nets.iter().map(|(n, r)| (*n, Arc::clone(r))),
        )));
    }
    Ok(out)
}

/// Gives the networks new net and pin IDs after compaction. A network whose net or pin has no
/// new ID is dropped.
pub(crate) fn remap(
    list: &[Arc<Parasitics>],
    nm: &[Option<u32>],
    pm: &[Option<u32>],
) -> Vec<Arc<Parasitics>> {
    let net = |n: NetId| nm.get(n.index()).copied().flatten().map(NetId::new);
    let pin = |p: PinId| pm.get(p.index()).copied().flatten().map(PinId::new);
    let mut out = Vec::new();
    for p in list {
        let mut nets = Vec::new();
        'nets: for (n, rc) in p.iter() {
            let Some(n2) = net(n) else { continue };
            let mut rc2 = (**rc).clone();
            for node in &mut rc2.nodes {
                if let Some(old) = node.pin {
                    match pin(old) {
                        Some(new) => node.pin = Some(new),
                        None => continue 'nets,
                    }
                }
            }
            for c in &mut rc2.couple {
                match net(c.1) {
                    Some(o) => c.1 = o,
                    None => continue 'nets,
                }
            }
            nets.push((n2, Arc::new(rc2)));
        }
        if !nets.is_empty() {
            out.push(Arc::new(Parasitics::from_nets(&p.rc_corner, nets)));
        }
    }
    out
}

impl Design {
    /// The network of `net` in the RC corner `rc_corner`, if one is stored.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn rc_net(&self, rc_corner: &str, net: NetId) -> Option<&Arc<RcNet>> {
        self.parasitics
            .iter()
            .find(|p| p.rc_corner == rc_corner)
            .and_then(|p| p.get(net))
    }
}

/// The error for an RC corner no corner of the design has.
pub(crate) fn unknown_rc(d: &Design, rc_corner: &str) -> Option<DbError> {
    if d.corners.iter().any(|c| c.rc == rc_corner) {
        return None;
    }
    let mut known: Vec<String> = d.corners.iter().map(|c| c.rc.clone()).collect();
    known.sort();
    known.dedup();
    Some(DbError::UnknownRcCorner {
        rc_corner: rc_corner.to_owned(),
        known,
    })
}

#[cfg(test)]
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::type_complexity,
    reason = "tests list their cases one after the other"
)]
mod tests {
    use std::path::Path;

    use craft_api::diag::Diagnostic;
    use craft_api::fact::FactSet;
    use craft_core::geom::{Orient, Point};
    use craft_core::id::{
        InstId, LayerId, LibCellId, ModuleId, NetId, PinId, PortId, SegId, ViaId,
    };

    use super::*;
    use crate::checkpoint::{CheckpointHash, Reader, read_owned, write};
    use crate::db::Db;
    use crate::ext::SectionRegistry;
    use crate::journal::Op;
    use crate::libset::LibSet;
    use crate::libset::testlib::{tiny, write_lib};
    use crate::tables::{MasterRef, PortDir};

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    /// The ids of the fixture: nets `n0` (pins `a`, `b`, port `p`), `n1` (pin `c`) and `n2`
    /// (no pin), instances `u0` (pins `a`, `c`) and `u1` (pin `b`).
    struct Fx {
        top: ModuleId,
        u0: InstId,
        u1: InstId,
        n: [NetId; 3],
        a: PinId,
        b: PinId,
        c: PinId,
        port: PortId,
    }

    /// Corners `tt` (RC corner `tt`) and `ss` (RC corner `rc_slow`).
    fn fixture(dir: &Path) -> (Db, Fx) {
        std::fs::create_dir_all(dir).unwrap();
        let lib = |name: &str| {
            let p = write_lib(
                dir,
                &format!("{name}.sclib"),
                &tiny("l", &["AND", "BUF"], &["met1", "met2"]),
            );
            LibSet::load(name, &[p]).unwrap()
        };
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(lib("tt")).unwrap();
        t.add_corner("ss", "rc_slow", lib("ss")).unwrap();
        let top = t.add_module("top");
        let u0 = t
            .add_inst(
                crate::ROOT_SCOPE,
                "u0",
                top,
                MasterRef::LibCell(LibCellId::new(1)),
            )
            .unwrap();
        let u1 = t
            .add_inst(
                crate::ROOT_SCOPE,
                "u1",
                top,
                MasterRef::LibCell(LibCellId::new(1)),
            )
            .unwrap();
        let n = [
            t.add_net(crate::ROOT_SCOPE, "n0", top).unwrap(),
            t.add_net(crate::ROOT_SCOPE, "n1", top).unwrap(),
            t.add_net(crate::ROOT_SCOPE, "n2", top).unwrap(),
        ];
        let a = t.add_pin(u0, "a").unwrap();
        let c = t.add_pin(u0, "c").unwrap();
        let b = t.add_pin(u1, "b").unwrap();
        t.connect(a, Some(n[0])).unwrap();
        t.connect(b, Some(n[0])).unwrap();
        t.connect(c, Some(n[1])).unwrap();
        let port = t.add_port(top, "p", None, PortDir::Input).unwrap();
        t.connect_port(port, Some(n[0])).unwrap();
        let _ = t.commit("netlist");
        (
            db,
            Fx {
                top,
                u0,
                u1,
                n,
                a,
                b,
                c,
                port,
            },
        )
    }

    fn node(pin: Option<PinId>, x: i32) -> RcNode {
        RcNode {
            pin,
            at: pt(x, 0),
            layer: Some(LayerId::new(1)),
        }
    }

    /// A two node network between `from` and `to`.
    fn net_rc(from: Option<PinId>, to: Option<PinId>) -> RcNet {
        RcNet {
            nodes: vec![node(from, 0), node(to, 10)],
            res: vec![(0, 1, 0.25)],
            gnd: vec![0.5, 1.5],
            couple: Vec::new(),
        }
    }

    /// Networks for all three nets in `tt` and for `n0` in `rc_slow`.
    fn store(db: &mut Db, f: &Fx) {
        let mut t = db.begin();
        t.set_parasitics(
            "tt",
            vec![
                (f.n[1], net_rc(Some(f.c), None)),
                (f.n[0], net_rc(Some(f.a), Some(f.b))),
                (f.n[2], net_rc(None, None)),
            ],
        )
        .unwrap();
        t.set_parasitics("rc_slow", vec![(f.n[0], net_rc(Some(f.a), Some(f.b)))])
            .unwrap();
        let _ = t.commit("parasitics");
    }

    fn code(e: DbError) -> (String, String) {
        let d = Diagnostic::from(e);
        (d.code().as_str().to_owned(), d.message)
    }

    fn hash() -> CheckpointHash {
        CheckpointHash::root(b"para")
    }

    fn section_names(file: &crate::checkpoint::OwnedCheckpoint) -> Vec<String> {
        Reader::open_owned(file)
            .unwrap()
            .manifest()
            .sections
            .iter()
            .map(|s| s.name.clone())
            .collect()
    }

    #[test]
    fn set_stores_by_rc_corner_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut db, f) = fixture(tmp.path());
        store(&mut db, &f);
        let d = db.snapshot().design;
        let names: Vec<&str> = d.parasitics.iter().map(|p| &*p.rc_corner).collect();
        assert_eq!(names, ["rc_slow", "tt"]);
        let tt: Vec<NetId> = d.parasitics[1].iter().map(|(n, _)| n).collect();
        assert_eq!(tt, f.n);
        assert_eq!(d.rc_net("tt", f.n[0]).unwrap().gnd, [0.5, 1.5]);
        assert!(d.rc_net("rc_slow", f.n[1]).is_none());
        let group = db.history().last().unwrap();
        assert!(group.ops.iter().any(
            |o| matches!(o, Op::SetParasitics { rc_corner, nets } if &**rc_corner == "rc_slow" && **nets == [f.n[0]])
        ));
        assert_eq!(group.dirty().nets, f.n);
    }

    #[test]
    fn checkpoint_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut db, f) = fixture(tmp.path());
        store(&mut db, &f);
        let out = tmp.path().join("a.sccp");
        let written = write(&db, hash(), "t", FactSet::new(), &out).unwrap();
        assert!(section_names(&written.file).contains(&"para.record".to_owned()));
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (want, got) = (db.snapshot().design, loaded.snapshot().design);
        assert!(want.content_eq(&got));
        assert_eq!(got.parasitics, want.parasitics);
        let again = write(
            &loaded,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("b.sccp"),
        )
        .unwrap();
        assert_eq!(
            std::fs::read(written.file.path()).unwrap(),
            std::fs::read(again.file.path()).unwrap()
        );
    }

    #[test]
    fn no_parasitics_checkpoint_hash_equals_main() {
        let tmp = tempfile::tempdir().unwrap();
        let (db, _) = fixture(tmp.path());
        let plain = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let names = section_names(&plain.file);
        assert!(names.iter().all(|n| !n.starts_with("para.")));
        // The same design with a network written and then undone writes the same file; with
        // the network it writes one more section.
        let (mut other, f) = fixture(tmp.path());
        store(&mut other, &f);
        let with = write(
            &other,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("w.sccp"),
        )
        .unwrap();
        let mut more = section_names(&with.file);
        assert_eq!(
            more.remove(more.iter().position(|n| n == "para.record").unwrap()),
            "para.record"
        );
        assert_eq!(more, names);
        other.undo().unwrap();
        assert_eq!(other.snapshot().design.parasitics, Vec::new());
        let undone = write(
            &other,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("u.sccp"),
        )
        .unwrap();
        assert_eq!(section_names(&undone.file), names);
        assert_eq!(undone.manifest_hash, plain.manifest_hash);
    }

    /// The fixture with a wire and a via on `n0`, then [`store`].
    fn routed(dir: &Path) -> (Db, Fx, SegId, ViaId) {
        let (mut db, f) = fixture(dir);
        let mut t = db.begin();
        let seg = t
            .add_seg(crate::Seg::wire(
                f.n[0],
                LayerId::new(1),
                pt(0, 0),
                pt(0, 8),
                2,
            ))
            .unwrap();
        let via = add_via(&mut t, f.n[0]);
        let _ = t.commit("routed");
        store(&mut db, &f);
        (db, f, seg, via)
    }

    fn add_via(t: &mut crate::Txn<'_>, net: NetId) -> ViaId {
        let (l0, l1) = (LayerId::new(0), LayerId::new(1));
        let rect = craft_core::geom::Rect::new(pt(-1, -1), pt(1, 1));
        let def = match t.design().via_defs.len() {
            0 => t
                .add_via_def(
                    "v",
                    l0,
                    l0,
                    l1,
                    vec![crate::library::Shape::unmasked(l0, rect)],
                    None,
                )
                .unwrap(),
            _ => craft_core::id::ViaDefId::new(0),
        };
        t.add_via(crate::Via {
            mask: craft_core::mask::ViaMask::NONE,
            net,
            via: crate::ViaRef::Design(def),
            at: pt(0, 8),
            orient: Orient::N,
            kind: crate::RouteKind::Regular,
            status: crate::RouteStatus::Routed,
            shape: crate::RouteShape::None,
        })
        .unwrap()
    }

    type Edit = Box<dyn Fn(&mut crate::Txn<'_>, &Fx, SegId, ViaId)>;

    #[test]
    fn edit_drops_the_net_and_undo_restores() {
        let cases: Vec<(&str, Edit, Vec<usize>)> = vec![
            (
                "disconnect",
                Box::new(|t, f, _, _| t.connect(f.b, None).unwrap()),
                vec![0],
            ),
            (
                "reconnect to another net",
                Box::new(|t, f, _, _| t.connect(f.c, Some(f.n[0])).unwrap()),
                vec![0, 1],
            ),
            (
                "delete inst",
                Box::new(|t, f, _, _| t.delete_inst(f.u1).unwrap()),
                vec![0],
            ),
            (
                "new master",
                Box::new(|t, f, _, _| {
                    t.set_master(f.u1, MasterRef::LibCell(LibCellId::new(0)))
                        .unwrap();
                }),
                vec![0],
            ),
            (
                "port to another net",
                Box::new(|t, f, _, _| t.connect_port(f.port, Some(f.n[1])).unwrap()),
                vec![0, 1],
            ),
            (
                "delete port",
                Box::new(|t, f, _, _| t.delete_port(f.port).unwrap()),
                vec![0],
            ),
            (
                "add seg",
                Box::new(|t, f, _, _| {
                    t.add_seg(crate::Seg::wire(
                        f.n[1],
                        LayerId::new(1),
                        pt(0, 0),
                        pt(8, 0),
                        2,
                    ))
                    .unwrap();
                }),
                vec![1],
            ),
            (
                "delete seg",
                Box::new(|t, _, s, _| t.delete_seg(s).unwrap()),
                vec![0],
            ),
            (
                "add via",
                Box::new(|t, f, _, _| {
                    add_via(t, f.n[1]);
                }),
                vec![1],
            ),
            (
                "delete via",
                Box::new(|t, _, _, v| t.delete_via(v).unwrap()),
                vec![0],
            ),
            (
                "delete net",
                Box::new(|t, f, _, _| t.delete_nets(&[f.n[2]]).unwrap()),
                vec![2],
            ),
            (
                "place",
                Box::new(|t, f, _, _| {
                    t.place(f.u1, pt(7, 7), Orient::N, crate::PlaceStatus::Placed)
                        .unwrap();
                }),
                vec![0],
            ),
            (
                "replace place columns",
                Box::new(|t, f, _, _| {
                    let i = &t.design().insts;
                    let mut y = i.y.clone();
                    y.set(f.u0.raw(), 99);
                    let (x, o) = (i.x.clone(), i.orient.clone());
                    let mut s = i.status.clone();
                    s.set(f.u0.raw(), crate::PlaceStatus::Placed);
                    t.replace_place_columns(x, y, o, s).unwrap();
                }),
                vec![0, 1],
            ),
            (
                "delete module",
                Box::new(|t, f, s, v| {
                    t.delete_seg(s).unwrap();
                    t.delete_via(v).unwrap();
                    t.delete_modules(&[f.top]).unwrap();
                }),
                vec![0, 1, 2],
            ),
        ];
        for (name, edit, dropped) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let (mut db, f, seg, via) = routed(tmp.path());
            let before = db.snapshot().design;
            let mut t = db.begin();
            edit(&mut t, &f, seg, via);
            let _ = t.commit(name);
            let after = db.snapshot().design;
            let group = db.history().last().unwrap();
            for (i, net) in f.n.iter().enumerate() {
                let had = before.rc_net("tt", *net);
                if dropped.contains(&i) {
                    assert!(
                        after.rc_net("tt", *net).is_none(),
                        "{name}: n{i} kept in tt"
                    );
                    assert!(
                        after.rc_net("rc_slow", *net).is_none(),
                        "{name}: n{i} kept in rc_slow"
                    );
                    assert!(
                        group
                            .ops
                            .iter()
                            .any(|o| matches!(o, Op::DropParasitics { net: n } if n == net)),
                        "{name}: no drop op for n{i}"
                    );
                } else {
                    // Untouched nets keep the very same network.
                    assert!(
                        std::sync::Arc::ptr_eq(had.unwrap(), after.rc_net("tt", *net).unwrap()),
                        "{name}: n{i} changed"
                    );
                    assert!(
                        !group
                            .ops
                            .iter()
                            .any(|o| matches!(o, Op::DropParasitics { net: n } if n == net)),
                        "{name}: drop op for n{i}"
                    );
                }
            }
            if !dropped.contains(&0) {
                assert!(after.rc_net("rc_slow", f.n[0]).is_some(), "{name}");
            }
            db.undo().unwrap();
            let back = db.snapshot().design;
            assert!(back.content_eq(&before), "{name}: undo");
            assert_eq!(back.parasitics, before.parasitics, "{name}: undo");
        }
    }

    #[test]
    fn an_edit_that_leaves_the_net_alone_keeps_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut db, f, _, _) = routed(tmp.path());
        let mut t = db.begin();
        let lone = t
            .add_inst(
                crate::ROOT_SCOPE,
                "lone",
                f.top,
                MasterRef::LibCell(LibCellId::new(1)),
            )
            .unwrap();
        let _ = t.commit("lone");
        let before = db.snapshot().design;
        let mut t = db.begin();
        t.place(lone, pt(5, 5), Orient::N, crate::PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("place");
        let group = db.history().last().unwrap();
        assert!(
            !group
                .ops
                .iter()
                .any(|o| matches!(o, Op::DropParasitics { .. }))
        );
        assert_eq!(db.snapshot().design.parasitics, before.parasitics);
    }

    #[test]
    fn moving_an_io_pin_drops_the_net_of_its_port() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut db, f) = fixture(tmp.path());
        let mut t = db.begin();
        t.set_top(Some(f.top)).unwrap();
        let io = t.add_io_pin(f.port).unwrap();
        let _ = t.commit("io");
        store(&mut db, &f);
        let before = db.snapshot().design;
        let mut t = db.begin();
        t.place_io_pin(io, pt(3, 3), Orient::N, crate::PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("move");
        let after = db.snapshot().design;
        assert!(after.rc_net("tt", f.n[0]).is_none());
        assert!(after.rc_net("tt", f.n[1]).is_some());
        db.undo().unwrap();
        assert_eq!(db.snapshot().design.parasitics, before.parasitics);
    }

    #[test]
    fn adding_and_deleting_an_io_pin_drop_the_net_of_its_port() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut db, f) = fixture(tmp.path());
        let mut t = db.begin();
        t.set_top(Some(f.top)).unwrap();
        let _ = t.commit("top");
        store(&mut db, &f);
        let before = db.snapshot().design;
        let mut t = db.begin();
        let _ = t.add_io_pin(f.port).unwrap();
        let _ = t.commit("add");
        let after = db.snapshot().design;
        assert!(after.rc_net("tt", f.n[0]).is_none());
        assert!(after.rc_net("tt", f.n[1]).is_some());
        db.undo().unwrap();
        assert_eq!(db.snapshot().design.parasitics, before.parasitics);
        // Delete: store again on top of the pin, then delete the pin.
        let mut t = db.begin();
        let io = t.add_io_pin(f.port).unwrap();
        let _ = t.commit("add again");
        store(&mut db, &f);
        let before = db.snapshot().design;
        let mut t = db.begin();
        t.delete_io_pin(io).unwrap();
        let _ = t.commit("delete");
        assert!(db.snapshot().design.rc_net("tt", f.n[0]).is_none());
        assert!(db.snapshot().design.rc_net("tt", f.n[1]).is_some());
        db.undo().unwrap();
        assert_eq!(db.snapshot().design.parasitics, before.parasitics);
    }

    /// A drop copies one chunk of the stored networks, whatever their number.
    #[test]
    fn a_drop_copies_one_chunk_whatever_the_stored_count() {
        let mut got = Vec::new();
        for count in [70_000_u32, 300_000] {
            let tmp = tempfile::tempdir().unwrap();
            let (mut db, f) = fixture(tmp.path());
            let mut t = db.begin();
            let nets: Vec<NetId> = (0..count)
                .map(|i| {
                    t.add_net(crate::ROOT_SCOPE, &format!("m{i}"), f.top)
                        .unwrap()
                })
                .collect();
            let _ = t.commit("nets");
            let mut t = db.begin();
            t.set_parasitics(
                "tt",
                nets.iter().map(|&n| (n, net_rc(None, None))).collect(),
            )
            .unwrap();
            let _ = t.commit("store");
            let before = db.snapshot().design;
            let mut t = db.begin();
            t.delete_nets(&[nets[count as usize / 2]]).unwrap();
            let _ = t.commit("delete");
            let after = db.snapshot().design;
            assert_eq!(after.parasitics[0].len(), count as usize - 1);
            let (b, a) = (&before.parasitics[0], &after.parasitics[0]);
            got.push((b.chunks(), b.unshared_chunks(a)));
        }
        assert!(got[1].0 > got[0].0, "{got:?}");
        assert_eq!(got.iter().map(|g| g.1).collect::<Vec<_>>(), [1, 1]);
    }

    /// RC corners `a` and `b` of 300 and 7 networks of 0 to 40 nodes.
    fn corners() -> Vec<Arc<Parasitics>> {
        let net = |k: u32| {
            let n = k % 41;
            Arc::new(RcNet {
                nodes: (0..n)
                    .map(|i| RcNode {
                        pin: (i % 3 == 0).then(|| PinId::new(i + k)),
                        at: pt(i32::try_from(i * k).unwrap(), -1),
                        layer: (i % 2 == 0).then(|| LayerId::new(i % 5)),
                    })
                    .collect(),
                res: (1..n).map(|i| (i - 1, i, f64::from(i) * 0.25)).collect(),
                gnd: (0..n).map(|i| f64::from(i + k) * 1e-3).collect(),
                couple: Vec::new(),
            })
        };
        vec![
            Arc::new(Parasitics::from_nets(
                "a",
                (0..300).map(|k| (NetId::new(k * 3 + 1), net(k))),
            )),
            Arc::new(Parasitics::from_nets(
                "b",
                (0..7).map(|k| (NetId::new(k), net(k * 11))),
            )),
        ]
    }

    #[test]
    fn the_encoder_makes_the_bytes_of_to_bytes_a_range_at_a_time() {
        let list = corners();
        let whole = to_bytes(&list).unwrap();
        let enc = Encoder::new(&list).unwrap();
        assert_eq!(enc.len(), whole.len() as u64);
        assert_eq!(enc.bytes(0..u64::MAX).unwrap(), whole);
        for per in [1, 7, 64, 1000, 65_536] {
            let mut joined = Vec::new();
            let mut lo = 0;
            while lo < enc.len() {
                let b = enc.bytes(lo..lo + per).unwrap();
                assert_eq!(b, whole[usize::try_from(lo).unwrap()..][..b.len()]);
                joined.extend(b);
                lo += per;
            }
            assert_eq!(joined, whole, "ranges of {per} bytes");
        }
        assert_eq!(
            enc.bytes(enc.len()..enc.len() + 9).unwrap(),
            Vec::<u8>::new()
        );
        assert_eq!(
            Encoder::new(&[]).unwrap().bytes(0..9).unwrap(),
            to_bytes(&[]).unwrap()
        );
    }

    fn encoded(db: &Db) -> (Vec<u8>, Design) {
        let d = db.snapshot().design;
        (to_bytes(&d.parasitics).unwrap(), d)
    }

    /// The error of decoding the networks of `db` after `f` changed the list.
    fn mutated(db: &Db, f: impl FnOnce(&mut Vec<Arc<Parasitics>>)) -> String {
        let (_, d) = encoded(db);
        let mut list = d.parasitics.clone();
        f(&mut list);
        from_bytes(&to_bytes(&list).unwrap(), &d).unwrap_err()
    }

    #[test]
    fn canonical_encoding_rejects_non_canonical_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut db, f) = fixture(tmp.path());
        store(&mut db, &f);
        let (bytes, d) = encoded(&db);
        assert_eq!(from_bytes(&bytes, &d).unwrap(), d.parasitics);
        let err = |b: &[u8]| from_bytes(b, &d).unwrap_err();
        assert!(err(&[]).contains("empty"));
        let mut other_format = bytes.clone();
        other_format[0] = 2;
        assert!(err(&other_format).contains("unknown parasitics format 2"));
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(err(&trailing).contains("canonical"));
        // The count 2 as the two bytes 0x82 0x00: the same value, not the shortest form.
        let mut long = bytes.clone();
        long.splice(1..2, [0x82, 0x00]);
        assert!(err(&long).contains("canonical"), "{}", err(&long));
        assert!(err(&bytes[..bytes.len() - 1]).contains("does not decode"));
        // A count of four billion corners does not allocate; the bytes just end.
        assert!(err(&[1, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F]).contains("does not decode"));
        assert!(
            from_bytes(&to_bytes(&[]).unwrap(), &d)
                .unwrap_err()
                .contains("no RC corner")
        );
        assert!(mutated(&db, |l| l.reverse()).contains("out of order or twice"));
        assert!(mutated(&db, |l| l[1] = l[0].clone()).contains("out of order or twice"));
        assert!(
            mutated(&db, |l| Arc::make_mut(&mut l[1]).rc_corner =
                "xx".to_owned())
            .contains("RC corner xx, which no corner of the design has")
        );
        // A corner name is not an RC corner when its `rc` differs.
        assert!(
            mutated(&db, |l| Arc::make_mut(&mut l[0]).rc_corner =
                "ss".to_owned())
            .contains("RC corner ss")
        );
        assert!(
            mutated(&db, |l| *Arc::make_mut(&mut l[0]) =
                Parasitics::from_nets("rc_slow", []))
            .contains("has no net for the RC corner rc_slow")
        );
        let net0 = |l: &mut Vec<Arc<Parasitics>>, g: &dyn Fn(&mut RcNet)| {
            let p = Arc::make_mut(&mut l[1]);
            let mut rc = (**p.get(f.n[0]).unwrap()).clone();
            g(&mut rc);
            p.insert(f.n[0], Arc::new(rc));
        };
        let cases: [(&str, &dyn Fn(&mut RcNet)); 8] = [
            ("coupling capacitors, which are not stored", &|r| {
                r.couple.push((0, f.n[1], 0, 1.0));
            }),
            ("not a live pin of the net", &|r| r.nodes[0].pin = Some(f.c)),
            ("joins nodes 0 and 7 of 2", &|r| r.res[0].1 = 7),
            ("joins node 0 to itself", &|r| r.res[0].1 = 0),
            ("finite", &|r| r.gnd[0] = f64::NAN),
            ("finite", &|r| r.res[0].2 = -0.0),
            ("1 ground capacitances for 2 nodes", &|r| {
                let _ = r.gnd.pop();
            }),
            ("the library set lacks", &|r| {
                r.nodes[1].layer = Some(LayerId::new(9));
            }),
        ];
        for (want, g) in cases {
            let e = mutated(&db, |l| net0(l, g));
            assert!(e.contains(want), "{want}: {e}");
        }
        // A net that is not live.
        let e = mutated(&db, |l| {
            let p = Arc::make_mut(&mut l[1]);
            let rc = p.get(f.n[2]).unwrap().clone();
            p.insert(NetId::new(99), rc);
        });
        assert!(e.contains("not live"), "{e}");
    }

    #[test]
    fn set_refuses_what_it_cannot_store_and_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut db, f) = fixture(tmp.path());
        let epoch = db.snapshot().epoch;
        let ok = || net_rc(Some(f.a), Some(f.b));
        let mut t = db.begin();
        // The corner name `ss` is not an RC corner: its RC corner is `rc_slow`.
        let (c, m) = code(t.set_parasitics("ss", vec![(f.n[0], ok())]).unwrap_err());
        assert_eq!(c, "DB0221");
        assert!(
            m.contains("ss") && m.contains("rc_slow") && m.contains("tt"),
            "{m}"
        );
        let one = || net_rc(Some(f.c), None);
        let mut bad_pin = one();
        bad_pin.nodes[0].pin = Some(f.a);
        let mut zero = one();
        zero.nodes.clear();
        zero.gnd.clear();
        zero.res.clear();
        let mut coupled = one();
        coupled.couple.push((0, f.n[0], 0, 1.0));
        for (rc, part) in [(bad_pin, "pin"), (zero, "no node")] {
            let (c, m) = code(
                t.set_parasitics("tt", vec![(f.n[0], ok()), (f.n[1], rc)])
                    .unwrap_err(),
            );
            assert_eq!(c, "DB0222", "{part}");
            assert!(m.contains(part) && m.contains(&f.n[1].to_string()), "{m}");
        }
        let (c, m) = code(
            t.set_parasitics("tt", vec![(f.n[0], ok()), (f.n[0], ok())])
                .unwrap_err(),
        );
        assert_eq!((c.as_str(), m.contains("listed twice")), ("DB0224", true));
        assert!(m.contains(&f.n[0].to_string()), "{m}");
        let (c, m) = code(
            t.set_parasitics("tt", vec![(f.n[0], ok()), (f.n[1], coupled)])
                .unwrap_err(),
        );
        assert_eq!((c.as_str(), m.contains("coupling")), ("DB0223", true));
        assert!(m.contains(&f.n[1].to_string()), "{m}");
        assert_eq!(t.design().parasitics, Vec::new());
        t.set_parasitics("tt", Vec::new()).unwrap();
        t.delete_nets(&[f.n[2]]).unwrap();
        assert!(matches!(
            t.set_parasitics("tt", vec![(f.n[2], net_rc(None, None))]),
            Err(DbError::Dead(_))
        ));
        let _ = t.commit("nothing");
        assert_eq!(db.snapshot().design.parasitics, Vec::new());
        assert!(db.snapshot().epoch > epoch);
        // Negative zero is stored as zero.
        let mut t = db.begin();
        let mut neg = ok();
        neg.res[0].2 = -0.0;
        t.set_parasitics("tt", vec![(f.n[0], neg)]).unwrap();
        let _ = t.commit("neg");
        let got = db.snapshot().design;
        assert!(
            got.rc_net("tt", f.n[0]).unwrap().res[0]
                .2
                .is_sign_positive()
        );
    }

    #[test]
    fn compaction_gives_networks_the_new_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut db, f) = fixture(tmp.path());
        let mut t = db.begin();
        let u2 = t
            .add_inst(
                crate::ROOT_SCOPE,
                "u2",
                f.top,
                MasterRef::LibCell(LibCellId::new(1)),
            )
            .unwrap();
        let n3 = t.add_net(crate::ROOT_SCOPE, "n3", f.top).unwrap();
        let d = t.add_pin(u2, "d").unwrap();
        t.connect(d, Some(n3)).unwrap();
        let _ = t.commit("more");
        let mut t = db.begin();
        t.set_parasitics(
            "tt",
            vec![(f.n[2], net_rc(None, None)), (n3, net_rc(Some(d), None))],
        )
        .unwrap();
        let _ = t.commit("store");
        // Pins `a` and `c` and net `n1` go; the networks of `n2` and `n3` stay.
        let mut t = db.begin();
        t.delete_inst(f.u0).unwrap();
        t.delete_nets(&[f.n[1]]).unwrap();
        let _ = t.commit("delete");
        let remap = db.compact().unwrap();
        let new_net = |n: NetId| remap.nets[n.index()].unwrap();
        let new_pin = remap.pins[d.index()].unwrap();
        assert_ne!(new_net(n3), n3);
        let got = db.snapshot().design;
        assert_eq!(got.parasitics.len(), 1);
        let keys: Vec<NetId> = got.parasitics[0].iter().map(|(n, _)| n).collect();
        assert_eq!(keys, [new_net(f.n[2]), new_net(n3)]);
        assert_eq!(
            got.rc_net("tt", new_net(n3)).unwrap().nodes[0].pin,
            Some(new_pin)
        );
        assert_eq!(f.u1.index(), f.u1.index());
    }

    /// Breaks when a large network is one piece again: each range of the checkpoint then encodes
    /// all of it, and the time is the square of its size. Breaks also when its pieces are not the
    /// bytes of the whole.
    #[test]
    fn a_large_network_is_encoded_in_small_pieces() {
        let n = 40 * u32::try_from(BLOCK).unwrap() + 7;
        let large = RcNet {
            nodes: (0..n)
                .map(|i| node(None, i32::try_from(i).unwrap() * 1000))
                .collect(),
            res: (1..n).map(|i| (i - 1, i, 1.0 / f64::from(i))).collect(),
            gnd: (0..n).map(|i| 0.25 * f64::from(i)).collect(),
            couple: vec![(3, NetId::new(1), 4, 0.5); BLOCK + 1],
        };
        let of = |i, rc| (NetId::new(i), Arc::new(rc));
        let nets = [
            of(0, net_rc(None, None)),
            of(1, large),
            of(300, net_rc(None, None)),
        ];
        let list = [
            Arc::new(Parasitics::from_nets("a", nets.clone())),
            Arc::new(Parasitics::from_nets("b", nets)),
        ];
        let whole = to_bytes(&list).unwrap();
        let enc = Encoder::new(&list).unwrap();
        assert_eq!(enc.len(), whole.len() as u64);
        let mut got = Vec::new();
        for lo in (0..enc.len()).step_by(10_007) {
            got.extend(enc.bytes(lo..lo + 10_007).unwrap());
        }
        assert!(got == whole, "the ranges are not the bytes of the whole");
        // 32 bytes for an entry: two indices, a net and a number, or a pin, a place and a layer.
        let longest = enc.starts.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        assert!(longest <= 32 * BLOCK as u64, "a piece of {longest} bytes");
        assert!(
            whole.len() > 50 * 32 * BLOCK,
            "the network is too small to tell"
        );
    }
}
