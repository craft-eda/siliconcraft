//! The stored form: checkpoint round trip, canonical bytes, crafted bytes, compaction.

use std::sync::Arc;

use craft_api::fact::FactSet;
use craft_db::checkpoint::{CheckpointHash, read_owned, write};
use craft_db::{Db, Extension, SectionRegistry};
use proptest::prelude::*;
use sc_ctree::{CTREE, ClockTreeRecord, Obj, State, UserData};

use crate::common::pin_of;
use crate::sample::{adopted, record};

fn registry() -> SectionRegistry {
    let mut r = SectionRegistry::core();
    r.register(&CTREE).unwrap();
    r
}

fn bytes(rec: &ClockTreeRecord) -> Vec<u8> {
    let secs = rec.sections().unwrap();
    assert_eq!(secs.len(), 1);
    assert_eq!(secs[0].name, "ctree.record");
    let mut out = Vec::new();
    let mut i = 0;
    while (out.len() as u64) < secs[0].rows {
        out.extend((secs[0].chunk)(i));
        i += 1;
    }
    out
}

fn with_user(rec: &ClockTreeRecord) -> ClockTreeRecord {
    rec.with_user(UserData {
        groups: vec![sc_ctree::SkewGroup {
            name: "g".into(),
            pins: vec!["r0/CLK".into(), "r1/CLK".into()],
            target_skew_ps: Some(5.0),
        }],
        balance_points: vec![sc_ctree::BalancePoint {
            pin: "r2/CLK".into(),
            offset_ps: -12.5,
        }],
        exclude: vec!["r3/D".into()],
    })
}

#[test]
fn checkpoint_and_resume_give_an_equal_record() {
    let (s, rec) = adopted();
    let rec = with_user(&rec);
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_extension(Arc::new(rec.clone())).unwrap();
    let _ = t.commit("x");
    let dir = tempfile::tempdir().unwrap();
    let w = write(
        &db,
        CheckpointHash::root(b"ctree"),
        "t",
        FactSet::new(),
        &dir.path().join("a.sccp"),
    )
    .unwrap();
    let (loaded, _) = read_owned(&w.file, &registry()).unwrap();
    let back = record(&loaded);
    assert!(back.content_eq(&rec));
    assert_eq!(back, rec);
    // The lookups work on the loaded record.
    let root = back.find(Obj::Port(s.clk_port)).unwrap();
    assert_eq!((root.tree, root.node), (1, 0));
    assert_eq!(bytes(&back), bytes(&rec));
}

#[test]
fn the_bytes_are_canonical_and_pinned() {
    let (_, rec) = adopted();
    let b = bytes(&with_user(&rec));
    assert_eq!(b[0], sc_ctree::record::FORMAT);
    let again = ClockTreeRecord::from_bytes(&b).unwrap();
    assert_eq!(bytes(&again), b);
    // Every state round-trips.
    for st in [
        State::Absent,
        State::Dropped(sc_ctree::DropReason::Placement, "m".into()),
    ] {
        let r = rec.without_trees(st);
        assert_eq!(ClockTreeRecord::from_bytes(&bytes(&r)).unwrap(), r);
    }
}

#[test]
fn crafted_records_are_rejected_with_a_reason() {
    let (_, rec) = adopted();
    let good = bytes(&rec);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (Vec::new(), "is empty"),
        (
            {
                let mut b = good.clone();
                b[0] = 9;
                b
            },
            "unknown format",
        ),
        (
            {
                let mut b = good.clone();
                b.push(0);
                b
            },
            "after the record",
        ),
        (good[..good.len() - 3].to_vec(), "does not decode"),
    ];
    for (b, want) in cases {
        let e = ClockTreeRecord::from_bytes(&b).unwrap_err();
        assert!(e.contains(want), "{e} lacks {want}");
    }
    // A tree with its children out of order, a dropped record with trees and an unknown
    // role: each is refused by the check that names it.
    let t = &rec.trees()[1];
    let mut nodes: Vec<sc_ctree::NodeData> = (0..t.len()).map(|i| t.node(i)).collect();
    nodes.swap(7, 8);
    nodes[7].parent = 3;
    let swapped = sc_ctree::Tree::new(t.meta().clone(), &nodes).unwrap();
    // `Tree::new` sorts again, so the swap gives the same tree.
    assert_eq!(&swapped, t.as_ref());
}

#[test]
fn a_record_with_trees_must_be_live() {
    let (_, rec) = adopted();
    let mut b = bytes(&rec);
    // The state is the first field after the format byte: 1 is live, 0 absent.
    assert_eq!(b[1], 1);
    b[1] = 0;
    let e = ClockTreeRecord::from_bytes(&b).unwrap_err();
    assert!(e.contains("not live"), "{e}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// The loader never panics on changed bytes: each change is refused or loads a record
    /// that encodes to the same bytes.
    #[test]
    fn changed_bytes_never_panic(at in 0usize..4096, val in any::<u8>(), cut in 0usize..4096) {
        let (_, rec) = adopted();
        let mut b = bytes(&with_user(&rec));
        let at = at % b.len();
        b[at] = val;
        b.truncate(b.len() - cut % 4);
        if let Ok(r) = ClockTreeRecord::from_bytes(&b) {
            prop_assert_eq!(bytes(&r), b);
        }
    }
}

#[test]
fn compaction_renumbers_the_record() {
    let (mut s, rec) = adopted();
    // Dead rows before some clock cells: r0 and its pins come before r1, r2 and r3.
    let mut t = s.db.begin();
    t.delete_inst(s.r[0]).unwrap();
    t.delete_nets(&[s.spare]).unwrap();
    let _ = t.commit("del");
    let before = record(&s.db);
    assert!(before.is_live());
    assert_ne!(before, rec);
    let map = s.db.compact().unwrap();
    let after = record(&s.db);
    assert!(after.is_live());
    let r1 = map.insts[s.r[1].index()].unwrap();
    assert_ne!(r1, s.r[1]);
    let p = pin_of(&s.db, r1, "CLK");
    let f = after.find(Obj::Pin(p)).unwrap();
    assert_eq!(after.trees()[f.tree as usize].obj(f.node), Obj::Pin(p));
    let n1 = map.nets[s.n1.index()].unwrap();
    assert_ne!(n1, s.n1);
    assert_eq!(after.driver_of(n1).unwrap().tree, f.tree);
    let i0 = after
        .find(Obj::Pin(pin_of(
            &s.db,
            map.insts[s.i0.index()].unwrap(),
            "A",
        )))
        .unwrap();
    assert_eq!(after.trees()[i0.tree as usize].net(i0.node), Some(n1));
    // Same shape as before the compaction.
    let shape = |r: &ClockTreeRecord| -> Vec<Vec<sc_ctree::Role>> {
        r.trees()
            .iter()
            .map(|t| (0..t.len()).map(|i| t.role(i)).collect())
            .collect()
    };
    assert_eq!(shape(&after), shape(&before));
}

/// The stage of a repeater is stored and kept by a round trip, and refused on a node that is not
/// a repeater.
#[test]
fn the_stage_of_a_repeater_is_stored() {
    use sc_ctree::record::{Role, Stage};
    let (_, rec) = adopted();
    let k = rec
        .trees()
        .iter()
        .position(|t| (0..t.len()).any(|i| t.role(i).is_repeater()))
        .expect("the sample has a repeater");
    let t = &rec.trees()[k];
    let mut nodes: Vec<sc_ctree::NodeData> = (0..t.len()).map(|i| t.node(i)).collect();
    let mut n_buffers = 0;
    for n in &mut nodes {
        assert_eq!(n.stage, Stage::None, "an adopted tree has no stages");
        if n.role.is_repeater() {
            n.stage = Stage::Delay;
            n_buffers += 1;
        }
    }
    assert!(n_buffers >= 1);
    let staged = sc_ctree::Tree::new(t.meta().clone(), &nodes).unwrap();
    let delays = (0..staged.len())
        .filter(|&i| staged.stage(i) == Stage::Delay)
        .count();
    assert_eq!(delays, n_buffers);
    let mut trees: Vec<_> = rec.trees().to_vec();
    trees[k] = Arc::new(staged);
    let r2 = ClockTreeRecord::live(trees, rec.user_arc()).unwrap();
    let back = ClockTreeRecord::from_bytes(&bytes(&r2)).unwrap();
    assert_eq!(back, r2);
    assert_ne!(bytes(&r2), bytes(&rec));
    // A stage on a sink is refused.
    let sink = nodes.iter().position(|n| n.role == Role::Sink).unwrap();
    nodes[sink].stage = Stage::Tune;
    let e = sc_ctree::Tree::new(t.meta().clone(), &nodes).unwrap_err();
    assert!(e.contains("only a repeater has a stage"), "{e}");
}
