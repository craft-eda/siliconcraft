//! The accessors of the names of instances and nets.

use sc_core::id::{InstId, NetId};
use sc_core::names::NameLookup;
use sc_db::{Db, MasterRef};

/// The flat name, the local name and the stored name id are the text of the row, for a typed ID
/// and for a raw row, and a name with a separator is read verbatim.
#[test]
fn instance_and_net_names_are_read_through_the_accessors() {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let leaf = t.add_module("leaf");
    let i0 = t
        .add_inst(sc_db::ROOT_SCOPE, "u1/g5", top, MasterRef::Module(leaf))
        .unwrap();
    let i1 = t
        .add_inst(sc_db::ROOT_SCOPE, "g6", top, MasterRef::Module(leaf))
        .unwrap();
    let n0 = t.add_net(sc_db::ROOT_SCOPE, "u1/n", top).unwrap();
    let n1 = t
        .add_net_bit(sc_db::ROOT_SCOPE, "bus", Some(3), top)
        .unwrap();
    let _ = t.commit("names");
    let d = db.snapshot().design;

    assert_eq!(&*d.inst_name(i0), "u1/g5");
    assert_eq!(&*d.inst_name(i1.raw()), "g6");
    assert_eq!(d.inst_local(i0), "u1/g5");
    assert_eq!(d.inst_local(i1), "g6");
    assert_eq!(&*d.net_name(n0), "u1/n");
    assert_eq!(&*d.net_name(n1.raw()), "bus");
    assert_eq!(d.net_local(n1), "bus");
    assert_ne!(d.inst_local_id(i0), d.inst_local_id(i1));
    assert_eq!(d.name(d.inst_local_id(i1)), "g6");
    assert_ne!(d.net_local_id(n0), d.net_local_id(n1));
    // A row that is not in the table is a panic, not another row's name.
    let missing = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        d.inst_name(InstId::new(99)).into_owned()
    }));
    assert!(missing.is_err());
    let missing = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        d.net_name(NetId::new(99)).into_owned()
    }));
    assert!(missing.is_err());
}

/// The nets made at once are those made one at a time: the same rows, names and bits, with names
/// met before and names repeated among them; and a net the design refuses stops the call there,
/// with the nets before it made.
#[test]
fn nets_made_at_once_are_those_made_one_at_a_time() {
    let names: Vec<String> = (0..5000).map(|i| format!("n{}", i % 1700)).collect();
    let nets: Vec<(&str, Option<i32>)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            (
                n.as_str(),
                (i % 3 != 0).then_some(i32::try_from(i).unwrap()),
            )
        })
        .chain([("top", None)])
        .collect();
    let one = {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let ids: Vec<NetId> = nets
            .iter()
            .map(|&(n, b)| t.add_net_bit(sc_db::ROOT_SCOPE, n, b, top).unwrap())
            .collect();
        let _ = t.commit("one");
        (db.snapshot().design, ids)
    };
    let all = {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let mut ids = Vec::new();
        t.add_net_bits(sc_db::ROOT_SCOPE, top, &nets, &mut ids)
            .unwrap();
        let _ = t.commit("all");
        (db.snapshot().design, ids)
    };
    assert_eq!(one.1, all.1);
    for &n in &one.1 {
        assert_eq!(one.0.net_name(n), all.0.net_name(n));
        assert_eq!(one.0.net_local_id(n), all.0.net_local_id(n));
        assert_eq!(one.0.nets.bit_of(n), all.0.nets.bit_of(n));
    }

    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let mut ids = Vec::new();
    let bad = [
        ("a", None),
        ("b", Some(1)),
        ("c", Some(i32::MIN)),
        ("d", None),
    ];
    let e = t
        .add_net_bits(sc_db::ROOT_SCOPE, top, &bad, &mut ids)
        .unwrap_err();
    assert_eq!(e.0, 2);
    assert!(matches!(e.1, sc_db::DbError::BitRange));
    assert_eq!(ids.len(), 2);
    let next = t.add_net(sc_db::ROOT_SCOPE, "d", top).unwrap();
    assert_eq!(next.raw(), ids[1].raw() + 1);
    let _ = t.commit("bad");
    assert_eq!(&*db.snapshot().design.net_name(ids[1]), "b");
}
