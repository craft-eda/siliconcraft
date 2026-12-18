//! The keep flag of an instance (`(* keep *)` in the RTL) is one of the don't-touch marks that
//! `sc_timing::ctx::dont_touch_marks` gives to the steps that edit the netlist.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_core::id::InstId;
use sc_db::{Db, MasterRef};
use sc_kernel::Ctx;
use sc_timing::ctx::dont_touch_marks;

#[test]
fn a_kept_instance_is_marked_and_a_plain_one_is_not() {
    let mut c = Ctx::new(Db::new());
    let mut t = c.db.begin();
    let top = t.add_module("top");
    let leaf = t.add_module("leaf");
    let kept = t
        .add_inst(sc_db::ROOT_SCOPE, "kept", top, MasterRef::Module(leaf))
        .unwrap();
    let plain = t
        .add_inst(sc_db::ROOT_SCOPE, "plain", top, MasterRef::Module(leaf))
        .unwrap();
    t.set_inst_keep(kept, true).unwrap();
    let _ = t.commit("built");
    let marks = dont_touch_marks(&mut c).unwrap();
    assert!(marks.inst(kept));
    assert!(!marks.inst(plain));
    assert_eq!(marks.insts().collect::<Vec<InstId>>(), [kept]);
    // Clearing the flag clears the mark.
    let mut t = c.db.begin();
    t.set_inst_keep(kept, false).unwrap();
    let _ = t.commit("cleared");
    assert!(dont_touch_marks(&mut c).unwrap().is_empty());
}
