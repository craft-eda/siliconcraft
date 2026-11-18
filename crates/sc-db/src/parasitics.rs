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

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_core::geom::Point;
use sc_core::id::{LayerId, NetId, PinId};
use serde::{Deserialize, Serialize};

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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Parasitics {
    /// The name of the RC corner: the `rc` of a corner of the design.
    pub rc_corner: String,
    /// The networks by net, in net order.
    pub nets: BTreeMap<NetId, Arc<RcNet>>,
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
/// the net and layers of the library set, the indices are in range, and the values are finite
/// and not negative.
///
/// # Errors
/// The first rule that fails, as text.
pub(crate) fn check_net(d: &Design, net: NetId, rc: &RcNet) -> Result<(), String> {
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
    for &(i, other, _, c) in &rc.couple {
        if i as usize >= n {
            return Err(format!("a coupling capacitor is on node {i} of {n}"));
        }
        if other == net || other.raw() >= d.nets.len() || !d.nets.is_alive(other) {
            return Err("a coupling capacitor names a net that is this net or not live".to_owned());
        }
        if !good(c) {
            return Err("a coupling capacitance is not a finite number of at least 0".to_owned());
        }
    }
    Ok(())
}

/// The canonical bytes of `para.record`: a format byte, then the postcard encoding of the
/// list of RC corners.
///
/// # Errors
/// The postcard error, which cannot happen for these types.
pub fn to_bytes(list: &[Arc<Parasitics>]) -> Result<Vec<u8>, postcard::Error> {
    let mut out = vec![FORMAT];
    out.extend(postcard::to_stdvec(list)?);
    Ok(out)
}

/// Decodes the bytes of `para.record` and checks them against `d`. The bytes must be the
/// canonical encoding of a list of RC corners in ascending name order, each an RC corner of
/// `d` with at least one valid network. No count read from the bytes sizes an allocation
/// beyond what serde caps.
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
    let (list, rest) = postcard::take_from_bytes::<Vec<Arc<Parasitics>>>(body)
        .map_err(|e| format!("does not decode: {e}"))?;
    if !rest.is_empty() {
        return Err("is not in canonical form".to_owned());
    }
    let again = to_bytes(&list).map_err(|e| format!("does not encode: {e}"))?;
    if again[1..] != *body {
        return Err("is not in canonical form".to_owned());
    }
    if list.is_empty() {
        return Err("has no RC corner".to_owned());
    }
    for (i, p) in list.iter().enumerate() {
        if i > 0 && list[i - 1].rc_corner >= p.rc_corner {
            return Err(format!(
                "has the RC corner {} out of order or twice",
                p.rc_corner
            ));
        }
        if !d.corners.iter().any(|c| c.rc == p.rc_corner) {
            return Err(format!(
                "names the RC corner {}, which no corner of the design has",
                p.rc_corner
            ));
        }
        if p.nets.is_empty() {
            return Err(format!("has no net for the RC corner {}", p.rc_corner));
        }
        for (&net, rc) in &p.nets {
            check_net(d, net, rc)
                .map_err(|e| format!("has a bad network for {net} in {}: {e}", p.rc_corner))?;
        }
    }
    Ok(list)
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
        let mut nets = BTreeMap::new();
        'nets: for (&n, rc) in &p.nets {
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
            nets.insert(n2, Arc::new(rc2));
        }
        if !nets.is_empty() {
            out.push(Arc::new(Parasitics {
                rc_corner: p.rc_corner.clone(),
                nets,
            }));
        }
    }
    out
}

impl Design {
    /// The network of `net` in the RC corner `rc_corner`, if one is stored.
    #[must_use]
    pub fn rc_net(&self, rc_corner: &str, net: NetId) -> Option<&Arc<RcNet>> {
        self.parasitics
            .iter()
            .find(|p| p.rc_corner == rc_corner)
            .and_then(|p| p.nets.get(&net))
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

    use sc_api::diag::Diagnostic;
    use sc_api::fact::FactSet;
    use sc_core::geom::{Orient, Point};
    use sc_core::id::{InstId, LayerId, LibCellId, ModuleId, NetId, PinId, PortId, SegId, ViaId};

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
            .add_inst("u0", top, MasterRef::LibCell(LibCellId::new(1)))
            .unwrap();
        let u1 = t
            .add_inst("u1", top, MasterRef::LibCell(LibCellId::new(1)))
            .unwrap();
        let n = [
            t.add_net("n0", top).unwrap(),
            t.add_net("n1", top).unwrap(),
            t.add_net("n2", top).unwrap(),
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
        let tt: Vec<NetId> = d.parasitics[1].nets.keys().copied().collect();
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
        let rect = sc_core::geom::Rect::new(pt(-1, -1), pt(1, 1));
        let def = match t.design().via_defs.len() {
            0 => t
                .add_via_def("v", l0, l0, l1, vec![(l0, rect)], None)
                .unwrap(),
            _ => sc_core::id::ViaDefId::new(0),
        };
        t.add_via(crate::Via {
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
                "delete module",
                Box::new(|t, f, _, _| t.delete_modules(&[f.top]).unwrap()),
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
        let before = db.snapshot().design;
        let mut t = db.begin();
        t.place(f.u0, pt(5, 5), Orient::N, crate::PlaceStatus::Placed)
            .unwrap();
        // A connect to the net it is on already is an edit of the net all the same.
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
            mutated(&db, |l| Arc::make_mut(&mut l[0]).nets.clear())
                .contains("has no net for the RC corner rc_slow")
        );
        let net0 = |l: &mut Vec<Arc<Parasitics>>, g: &dyn Fn(&mut RcNet)| {
            g(Arc::make_mut(
                Arc::make_mut(&mut l[1]).nets.get_mut(&f.n[0]).unwrap(),
            ));
        };
        let cases: [(&str, &dyn Fn(&mut RcNet)); 7] = [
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
            let rc = p.nets[&f.n[2]].clone();
            p.nets.insert(NetId::new(99), rc);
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
        coupled.couple.push((0, f.n[1], 0, 1.0));
        for (rc, part) in [
            (bad_pin, "pin"),
            (zero, "no node"),
            (coupled, "this net or not live"),
        ] {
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
        assert_eq!((c.as_str(), m.contains("listed twice")), ("DB0222", true));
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
            .add_inst("u2", f.top, MasterRef::LibCell(LibCellId::new(1)))
            .unwrap();
        let n3 = t.add_net("n3", f.top).unwrap();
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
        let keys: Vec<NetId> = got.parasitics[0].nets.keys().copied().collect();
        assert_eq!(keys, [new_net(f.n[2]), new_net(n3)]);
        assert_eq!(
            got.rc_net("tt", new_net(n3)).unwrap().nodes[0].pin,
            Some(new_pin)
        );
        assert_eq!(f.u1.index(), f.u1.index());
    }
}
