//! The instance lists of `Dirty` (`moved`, `footprint`, `added`, `removed`): a view of the
//! instances kept up to date from the lists alone equals a fresh build after every commit,
//! undo and redo, and over a span of commits (`Db::changes_since`).

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "a test driver with one arm for each edit"
)]

use std::collections::BTreeMap;

use craft_core::geom::{Orient, Point};
use craft_core::id::{Epoch, InstId};
use proptest::prelude::*;

use crate::db::Db;
use crate::design::Design;
use crate::journal::Dirty;
use crate::tables::{MasterRef, PlaceStatus};

/// What a placement provider keeps of an instance.
type Row = (i32, i32, Orient, PlaceStatus, MasterRef);

/// A fresh build: every live instance.
fn fresh(d: &Design) -> BTreeMap<InstId, Row> {
    row_map((0..d.insts.len()).map(InstId::new), d)
}

fn row_map(ids: impl Iterator<Item = InstId>, d: &Design) -> BTreeMap<InstId, Row> {
    ids.filter(|i| d.insts.is_alive(*i))
        .map(|i| {
            let r = i.raw();
            let t = &d.insts;
            (
                i,
                (
                    *t.x.get(r),
                    *t.y.get(r),
                    *t.orient.get(r),
                    *t.status.get(r),
                    *t.master.get(r),
                ),
            )
        })
        .collect()
}

/// Brings `view` up to date from `dirty` alone. `drop_moved` is the mutation: it forgets the
/// first moved instance.
fn apply(view: &mut BTreeMap<InstId, Row>, dirty: &Dirty, now: &Design, drop_moved: bool) {
    for i in &dirty.removed {
        view.remove(i);
    }
    let mut moved = dirty.moved.clone();
    if drop_moved && !moved.is_empty() {
        moved.remove(0);
    }
    let touched = dirty.added.iter().chain(&moved).chain(&dirty.footprint);
    let ids: Vec<InstId> = touched.copied().collect();
    view.extend(row_map(ids.into_iter(), now));
}

fn check_lists(d: &Dirty) {
    for l in [&d.insts, &d.moved, &d.footprint, &d.added, &d.removed] {
        assert!(
            l.windows(2).all(|w| w[0] < w[1]),
            "sorted and unique: {l:?}"
        );
    }
    for l in [&d.moved, &d.footprint, &d.added, &d.removed] {
        assert!(
            l.iter().all(|i| d.insts.binary_search(i).is_ok()),
            "in insts"
        );
    }
    assert!(d.added.iter().all(|i| !d.removed.contains(i)));
    assert!(
        d.removed
            .iter()
            .all(|i| !d.moved.contains(i) && !d.footprint.contains(i))
    );
}

#[derive(Clone, Debug)]
enum Edit {
    Place(u8, i8, i8, bool),
    Size(u8, u8),
    Add(u8),
    Delete(u8),
}

#[derive(Clone, Debug)]
enum Step {
    Group(Vec<Edit>),
    Undo,
    Redo,
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        (any::<u8>(), any::<i8>(), any::<i8>(), any::<bool>())
            .prop_map(|(i, x, y, f)| Edit::Place(i, x, y, f)),
        (any::<u8>(), 0u8..3).prop_map(|(i, m)| Edit::Size(i, m)),
        (0u8..3).prop_map(Edit::Add),
        any::<u8>().prop_map(Edit::Delete),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        6 => proptest::collection::vec(edit(), 1..4).prop_map(Step::Group),
        1 => Just(Step::Undo),
        1 => Just(Step::Redo),
    ]
}

/// Runs the steps and returns the final view, the design and the view of the start.
fn run(
    steps: &[Step],
    drop_moved: bool,
) -> (BTreeMap<InstId, Row>, Design, Dirty, BTreeMap<InstId, Row>) {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let masters: Vec<_> = (0..3).map(|k| t.add_module(&format!("m{k}"))).collect();
    let mut live = Vec::new();
    for k in 0..4 {
        let i = t
            .add_inst(
                crate::ROOT_SCOPE,
                &format!("u{k}"),
                top,
                MasterRef::Module(masters[k % 3]),
            )
            .unwrap();
        live.push(i);
    }
    let _ = t.commit("start");
    let start: Epoch = db.snapshot().epoch;
    let mut view = fresh(&db.snapshot().design);
    let start_view = view.clone();
    let mut next = 4;
    // Groups that undo may take back and groups that redo may apply again; the setup is
    // neither.
    let (mut applied, mut undone) = (0u32, 0u32);
    for s in steps {
        let dirty = match s {
            Step::Group(edits) => {
                let mut t = db.begin();
                for e in edits {
                    let pick = |live: &Vec<InstId>, n: u8| {
                        (!live.is_empty()).then(|| live[usize::from(n) % live.len()])
                    };
                    match *e {
                        Edit::Place(n, x, y, fixed) => {
                            if let Some(i) = pick(&live, n) {
                                let st = if fixed {
                                    PlaceStatus::Fixed
                                } else {
                                    PlaceStatus::Placed
                                };
                                t.place(
                                    i,
                                    Point {
                                        x: i32::from(x),
                                        y: i32::from(y),
                                    },
                                    Orient::N,
                                    st,
                                )
                                .unwrap();
                            }
                        }
                        Edit::Size(n, m) => {
                            if let Some(i) = pick(&live, n) {
                                t.set_master(i, MasterRef::Module(masters[usize::from(m)]))
                                    .unwrap();
                            }
                        }
                        Edit::Add(m) => {
                            let i = t
                                .add_inst(
                                    crate::ROOT_SCOPE,
                                    &format!("u{next}"),
                                    top,
                                    MasterRef::Module(masters[usize::from(m)]),
                                )
                                .unwrap();
                            next += 1;
                            live.push(i);
                        }
                        Edit::Delete(n) => {
                            if let Some(i) = pick(&live, n) {
                                t.delete_inst(i).unwrap();
                                live.retain(|x| *x != i);
                            }
                        }
                    }
                }
                applied += 1;
                undone = 0;
                t.commit("g").dirty
            }
            Step::Undo if applied > 0 => {
                applied -= 1;
                undone += 1;
                db.undo().unwrap().dirty
            }
            Step::Redo if undone > 0 => {
                applied += 1;
                undone -= 1;
                db.redo().unwrap().dirty
            }
            Step::Undo | Step::Redo => continue,
        };
        check_lists(&dirty);
        let now = db.snapshot().design;
        // `live` follows the design: an undo or redo changes it.
        live = (0..now.insts.len())
            .map(InstId::new)
            .filter(|i| now.insts.is_alive(*i))
            .collect();
        apply(&mut view, &dirty, &now, drop_moved);
        if !drop_moved {
            assert_eq!(view, fresh(&now), "after {s:?}");
        }
    }
    // The span from the start: the merged lists give the same view.
    let now = db.snapshot().design;
    let span = db.changes_since(start).expect("the log reaches the start");
    check_lists(&span);
    (view, now, span, start_view)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, rng_seed: proptest::test_runner::RngSeed::Fixed(7), ..ProptestConfig::default() })]

    #[test]
    fn a_view_kept_from_the_lists_equals_a_fresh_build(steps in proptest::collection::vec(step(), 1..14)) {
        let (view, now, span, mut from_start) = run(&steps, false);
        prop_assert_eq!(&view, &fresh(&now));
        // The merged span updates the view of the start the same way.
        apply(&mut from_start, &span, &now, false);
        prop_assert_eq!(&from_start, &fresh(&now));
    }
}

#[test]
fn a_view_that_forgets_a_moved_instance_differs() {
    let steps = vec![Step::Group(vec![Edit::Place(0, 5, 6, false)])];
    let (view, now, _, _) = run(&steps, true);
    assert_ne!(view, fresh(&now), "dropping one id from `moved` must show");
}

#[test]
fn created_and_deleted_in_one_group_is_in_neither_list() {
    let steps = vec![Step::Group(vec![Edit::Add(0), Edit::Delete(4)])];
    // `Delete(4)` picks index 4 % 5 = 4 of the five live instances: the new one.
    let (_, _, span, _) = run(&steps, false);
    assert!(span.added.is_empty() && span.removed.is_empty(), "{span:?}");
    assert_eq!(span.insts.len(), 1);
}

#[test]
fn an_undo_of_an_add_removes_and_an_undo_of_a_delete_adds() {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let m = t.add_module("m");
    let a = t
        .add_inst(crate::ROOT_SCOPE, "a", top, MasterRef::Module(m))
        .unwrap();
    let _ = t.commit("start");
    let mut t = db.begin();
    let b = t
        .add_inst(crate::ROOT_SCOPE, "b", top, MasterRef::Module(m))
        .unwrap();
    t.delete_inst(a).unwrap();
    let c = t.commit("g");
    assert_eq!(
        (c.dirty.added.clone(), c.dirty.removed.clone()),
        (vec![b], vec![a])
    );
    let u = db.undo().unwrap();
    assert_eq!((u.dirty.added, u.dirty.removed), (vec![a], vec![b]));
    let r = db.redo().unwrap();
    assert_eq!((r.dirty.added, r.dirty.removed), (vec![b], vec![a]));
}
