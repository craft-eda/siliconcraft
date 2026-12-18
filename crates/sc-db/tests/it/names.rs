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
