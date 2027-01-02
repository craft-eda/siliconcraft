//! The congestion providers on the typed store of analyses: a sync from the change log equals a
//! fresh estimate, a net count that changed means every net, a mark takes the value back with
//! the database, and a scope or a knob that differs builds the value again.

use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, KnobValues};
use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, NetId};
use craft_db::Db;
use craft_db::journal::Dirty;
use craft_db::tables::{MasterRef, PlaceStatus};
use craft_kernel::{Analyses, Analysis, Env, Job, Rollback};
use sc_grid::ResourceModel;
use sc_grid::congestion::{DirtySet, PlacedView};
use sc_grid::rudy::RudyEstimator;
use sc_grid::{Change, CongestionAnalysis, Host, Hosting, PlacementSource, change_of};
use sc_route::PatternEstimator;
use sc_route::grid::RouteGrid;

use crate::common::tile_cap;
use crate::router::router_parts;

/// The pins of each net: the instances of the net, in order. The nets may grow between commits.
#[derive(Clone)]
struct Src {
    nets: Arc<Mutex<Vec<Vec<InstId>>>>,
    /// The place of each instance. The database holds the instances unplaced, so a `place` of
    /// one is a change of the records of a move and nothing else (a placed instance with a module
    /// for a master is a bulk change of the placement to the database).
    at: Arc<Mutex<Vec<Point>>>,
}

struct View(Vec<Vec<Point>>);

impl PlacedView for View {
    fn net_count(&self) -> usize {
        self.0.len()
    }
    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        out.extend_from_slice(&self.0[net]);
    }
}

impl PlacementSource for Src {
    fn view<'a>(&'a self, db: &'a Db, _: &Job) -> Result<Box<dyn PlacedView + 'a>, Diagnostic> {
        let _ = db;
        let at = self.at.lock().unwrap();
        let nets = self.nets.lock().unwrap();
        Ok(Box::new(View(
            nets.iter()
                .map(|n| n.iter().map(|u| at[u.raw() as usize]).collect())
                .collect(),
        )))
    }
    fn net_index(&self, _net: NetId) -> Option<u32> {
        // The database holds no nets in these tests: a net of its records is unknown.
        None
    }
    fn inst_nets(&self, _: &Db, inst: InstId, out: &mut Vec<u32>) -> bool {
        for (k, n) in self.nets.lock().unwrap().iter().enumerate() {
            if n.contains(&inst) {
                out.push(u32::try_from(k).unwrap());
            }
        }
        true
    }
}

thread_local! {
    static NETS: std::cell::RefCell<Option<Src>> = const { std::cell::RefCell::new(None) };
}

fn model() -> ResourceModel {
    ResourceModel::new(tile_cap(12, 12, 3, &[]))
}

struct RudyHost;
/// A host that wants the value built again when an instance moved.
struct MovingHost;
struct PatternHost;

fn source() -> Box<dyn PlacementSource> {
    Box::new(NETS.with(|n| n.borrow().clone().unwrap()))
}

impl Host for RudyHost {
    type Estimator = RudyEstimator;
    type Scope = &'static str;
    type Extra = ();
    const NAME: &'static str = "test_rudy";
    fn open(
        _: &&'static str,
        _: &Db,
        _: &mut Env,
        _: &KnobValues,
    ) -> Result<Hosting<RudyEstimator, ()>, Diagnostic> {
        Ok(Hosting {
            estimator: RudyEstimator::new(),
            res: model(),
            source: source(),
            extra: (),
            notes: Vec::new(),
        })
    }
}

impl Host for MovingHost {
    type Estimator = RudyEstimator;
    type Scope = &'static str;
    type Extra = ();
    const NAME: &'static str = "test_moving";
    fn rebuild_on(d: &craft_db::journal::Dirty) -> bool {
        !d.moved.is_empty()
    }
    fn open(
        scope: &&'static str,
        db: &Db,
        env: &mut Env,
        k: &KnobValues,
    ) -> Result<Hosting<RudyEstimator, ()>, Diagnostic> {
        RudyHost::open(scope, db, env, k)
    }
}

impl Host for PatternHost {
    type Estimator = PatternEstimator;
    type Scope = &'static str;
    type Extra = ();
    const NAME: &'static str = "test_pattern";
    fn open(
        scope: &&'static str,
        _: &Db,
        _: &mut Env,
        _: &KnobValues,
    ) -> Result<Hosting<PatternEstimator, ()>, Diagnostic> {
        let res = model();
        let g = RouteGrid::from_model(&res).unwrap();
        let p = router_parts(&g, 512);
        Ok(Hosting {
            estimator: if *scope == "global" {
                PatternEstimator::global(p)
            } else {
                PatternEstimator::pattern(p)
            },
            res,
            source: source(),
            extra: (),
            notes: Vec::new(),
        })
    }
}

/// A database of `n` placed instances and nets of three instances each (net `k` has the
/// instances `k`, `k + 1` and `k + 3`, modulo `n`).
fn case(n: usize) -> (Db, Vec<InstId>, Src) {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let leaf = t.add_module("leaf");
    let insts: Vec<InstId> = (0..n)
        .map(|k| {
            t.add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u{k}"),
                top,
                MasterRef::Module(leaf),
            )
            .unwrap()
        })
        .collect();
    let _ = t.commit("setup");
    let nets = (0..n)
        .map(|k| vec![insts[k], insts[(k + 1) % n], insts[(k + 3) % n]])
        .collect();
    let at = (0..i32::try_from(n).unwrap())
        .map(|k| Point {
            x: 40 + (k * 337) % 1100,
            y: 60 + (k * 211) % 1100,
        })
        .collect();
    let src = Src {
        nets: Arc::new(Mutex::new(nets)),
        at: Arc::new(Mutex::new(at)),
    };
    NETS.with(|c| *c.borrow_mut() = Some(src.clone()));
    (db, insts, src)
}

fn mv(db: &mut Db, src: &Src, i: InstId, x: i32, y: i32) {
    src.at.lock().unwrap()[i.raw() as usize] = Point { x, y };
    let mut t = db.begin();
    t.place(i, Point { x, y }, Orient::N, PlaceStatus::Unplaced)
        .unwrap();
    let _ = t.commit("move");
}

fn digest<H: Host<Scope = &'static str>>(
    an: &mut Analyses,
    db: &Db,
    env: &mut Env,
    scope: &'static str,
) -> [u8; 32] {
    an.get::<CongestionAnalysis<H>>(db, env, scope, KnobValues::new())
        .unwrap()
        .state_digest()
}

/// A fresh store on the same database.
fn fresh<H: Host<Scope = &'static str>>(db: &Db, scope: &'static str) -> [u8; 32] {
    digest::<H>(&mut Analyses::new(), db, &mut Env::default(), scope)
}

fn sync_equals_fresh<H: Host<Scope = &'static str>>(scope: &'static str) {
    let (mut db, insts, src) = case(12);
    let (mut an, mut env) = (Analyses::new(), Env::default());
    let first = digest::<H>(&mut an, &db, &mut env, scope);
    mv(&mut db, &src, insts[2], 900, 1000);
    mv(&mut db, &src, insts[7], 100, 80);
    let synced = digest::<H>(&mut an, &db, &mut env, scope);
    assert_ne!(first, synced, "the moves change the estimate");
    assert_eq!(synced, fresh::<H>(&db, scope));
    let s = an.stats();
    let s = s.iter().find(|s| s.0 == H::NAME).unwrap().1;
    assert_eq!((s.builds, s.syncs, s.rebuilds), (1, 1, 0));
}

#[test]
fn a_sync_after_moves_equals_a_fresh_estimate_for_the_incremental_provider() {
    sync_equals_fresh::<PatternHost>("pattern");
    sync_equals_fresh::<PatternHost>("global");
}

#[test]
fn a_sync_after_moves_equals_a_fresh_estimate_for_the_rebuilding_provider() {
    sync_equals_fresh::<RudyHost>("rudy");
}

#[test]
fn moved_instances_map_onto_the_nets_that_have_a_pin_on_them() {
    let (mut db, insts, src) = case(12);
    let start = db.snapshot().epoch;
    mv(&mut db, &src, insts[5], 500, 500);
    let d = db.changes_since(start).unwrap();
    // Instance 5 is on the nets 5, 4 and 2.
    assert_eq!(change_of(&d, &db, &src), Change::Nets(vec![2, 4, 5]));
}

#[test]
fn an_added_net_or_an_unknown_net_means_every_net_and_a_new_floorplan_a_rebuild() {
    let (mut db, _, src) = case(12);
    let start = db.snapshot().epoch;
    let mut t = db.begin();
    let top = t.add_module("other");
    let _ = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
    let _ = t.commit("net");
    let d = db.changes_since(start).unwrap();
    assert_eq!(change_of(&d, &db, &src), Change::All);
    // A net the source does not know, with nothing else changed.
    let d = Dirty {
        nets: vec![NetId::new(0)],
        ..Dirty::default()
    };
    assert_eq!(change_of(&d, &db, &src), Change::All);
    let d = Dirty {
        all_placement: true,
        ..Dirty::default()
    };
    assert_eq!(change_of(&d, &db, &src), Change::All);
    let d = Dirty {
        floorplan: true,
        ..Dirty::default()
    };
    assert_eq!(change_of(&d, &db, &src), Change::Rebuild);
}

#[test]
fn a_view_with_another_net_count_is_estimated_with_every_net_dirty() {
    // The provider refuses `Nets` for another net count (RTE0049), so a sync that said `Nets`
    // here would fail; it takes every net and equals a fresh estimate.
    let (mut db, insts, src) = case(12);
    let (mut an, mut env) = (Analyses::new(), Env::default());
    digest::<PatternHost>(&mut an, &db, &mut env, "pattern");
    src.nets.lock().unwrap().push(vec![insts[0], insts[9]]);
    mv(&mut db, &src, insts[2], 900, 1000);
    let synced = digest::<PatternHost>(&mut an, &db, &mut env, "pattern");
    assert_eq!(synced, fresh::<PatternHost>(&db, "pattern"));
}

#[test]
fn a_mark_takes_the_provider_back_with_the_database() {
    let (mut db, insts, src) = case(12);
    let (mut an, mut env) = (Analyses::new(), Env::default());
    let mut l = an
        .lease::<CongestionAnalysis<PatternHost>>(&db, &mut env, "pattern", KnobValues::new())
        .unwrap();
    let before = l.state_digest();
    let mark = an.mark(&mut db, &mut [&mut *l as &mut dyn Rollback]);
    // The holder tries a placement of its own.
    let trial = View(
        (0..12)
            .map(|k| {
                vec![
                    Point {
                        x: 100 + 50 * k,
                        y: 100,
                    },
                    Point {
                        x: 1100 - 50 * k,
                        y: 1000,
                    },
                ]
            })
            .collect(),
    );
    l.update_with(&trial, DirtySet::All, &Job::new(None))
        .unwrap();
    assert_ne!(l.state_digest(), before);
    assert!(l.is_off());
    let was = src.at.lock().unwrap()[1];
    mv(&mut db, &src, insts[1], 700, 700);
    // The positions are the source's own: they go back as the database goes back.
    src.at.lock().unwrap()[1] = was;
    an.back_to(&mut db, mark, &mut [&mut *l as &mut dyn Rollback])
        .unwrap();
    an.give_back(&db, l);
    let back = digest::<PatternHost>(&mut an, &db, &mut env, "pattern");
    assert_eq!(back, before, "bit for bit the state at the mark");
    assert_eq!(back, fresh::<PatternHost>(&db, "pattern"));
}

#[test]
fn a_mark_with_no_update_of_the_holder_keeps_the_value_in_step() {
    let (mut db, insts, src) = case(12);
    let (mut an, mut env) = (Analyses::new(), Env::default());
    let mut l = an
        .lease::<CongestionAnalysis<RudyHost>>(&db, &mut env, "rudy", KnobValues::new())
        .unwrap();
    let before = l.state_digest();
    let mark = an.mark(&mut db, &mut [&mut *l as &mut dyn Rollback]);
    let was = src.at.lock().unwrap()[1];
    mv(&mut db, &src, insts[1], 700, 700);
    src.at.lock().unwrap()[1] = was;
    an.back_to(&mut db, mark, &mut [&mut *l as &mut dyn Rollback])
        .unwrap();
    assert!(!l.is_off());
    an.give_back(&db, l);
    assert_eq!(digest::<RudyHost>(&mut an, &db, &mut env, "rudy"), before);
}

#[test]
fn another_scope_or_another_knob_builds_the_value_again() {
    let (db, _, _) = case(12);
    let (mut an, mut env) = (Analyses::new(), Env::default());
    let get = |an: &mut Analyses, env: &mut Env, scope, k: &KnobValues| {
        *an.get::<CongestionAnalysis<PatternHost>>(&db, env, scope, k.clone())
            .unwrap()
            .scope()
    };
    let k = KnobValues::new();
    assert_eq!(get(&mut an, &mut env, "pattern", &k), "pattern");
    assert_eq!(get(&mut an, &mut env, "pattern", &k), "pattern");
    assert_eq!(get(&mut an, &mut env, "global", &k), "global");
    let mut k2 = KnobValues::new();
    k2.insert("route.estimate.coarsen".to_owned(), KnobValue::Int(2));
    assert_eq!(get(&mut an, &mut env, "global", &k2), "global");
    let s = an.stats()[0].1;
    assert_eq!((s.builds, s.reused, s.rebuilds), (3, 1, 2));
}

#[test]
fn the_name_of_the_analysis_is_the_name_of_its_host() {
    assert_eq!(
        <CongestionAnalysis<RudyHost> as Analysis>::NAME,
        "test_rudy"
    );
}

#[test]
fn a_host_that_asks_for_it_has_the_value_built_again_after_a_move() {
    let (mut db, insts, src) = case(12);
    let (mut an, mut env) = (Analyses::new(), Env::default());
    digest::<MovingHost>(&mut an, &db, &mut env, "rudy");
    mv(&mut db, &src, insts[3], 700, 90);
    let got = digest::<MovingHost>(&mut an, &db, &mut env, "rudy");
    let s = an
        .stats()
        .into_iter()
        .find(|s| s.0 == "test_moving")
        .unwrap()
        .1;
    assert_eq!((s.builds, s.syncs, s.rebuilds), (2, 0, 1));
    assert_eq!(got, fresh::<MovingHost>(&db, "rudy"));
    // The default host syncs the same change instead.
    let (mut db, insts, src) = case(12);
    let (mut an, mut env) = (Analyses::new(), Env::default());
    digest::<RudyHost>(&mut an, &db, &mut env, "rudy");
    mv(&mut db, &src, insts[3], 700, 90);
    digest::<RudyHost>(&mut an, &db, &mut env, "rudy");
    let s = an
        .stats()
        .into_iter()
        .find(|s| s.0 == "test_rudy")
        .unwrap()
        .1;
    assert_eq!((s.builds, s.syncs, s.rebuilds), (1, 1, 0));
}
