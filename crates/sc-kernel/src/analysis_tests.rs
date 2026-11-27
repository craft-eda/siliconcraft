use super::*;

thread_local! {
    /// The file that `Count` reads, for a test.
    static INPUT: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// An analysis that follows the commits, with a name counter that a mark takes back.
#[derive(Debug)]
struct Count {
    at: Epoch,
    /// The knob it was built with.
    knob: u32,
    syncs: u32,
    /// A sync that returns without moving the epoch.
    lazy: bool,
    /// A sync that fails.
    fail: bool,
    names: u32,
    noted: Vec<(u64, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Knobs {
    knob: u32,
    lazy: bool,
    fail: bool,
}

fn knobs(knob: u32) -> Knobs {
    Knobs {
        knob,
        lazy: false,
        fail: false,
    }
}

impl Rollback for Count {
    fn on_mark(&mut self, id: u64) {
        self.noted.push((id, self.names));
    }
    fn on_back_to(&mut self, id: u64, db: &Db) {
        let at = self.noted.iter().position(|n| n.0 == id).unwrap();
        self.names = self.noted[at].1;
        self.noted.truncate(at);
        self.at = db.snapshot().epoch;
    }
    fn on_release(&mut self, id: u64) {
        self.noted.retain(|n| n.0 != id);
    }
}

impl Analysis for Count {
    const NAME: &'static str = "count";
    type Scope = ();
    type Knobs = Knobs;
    fn inputs((): &(), _: &Knobs) -> Vec<std::path::PathBuf> {
        INPUT.with(|i| i.borrow().iter().cloned().collect())
    }
    fn build(db: &Db, _: &mut Env, (): &(), k: &Knobs) -> Result<Count, Diagnostic> {
        Ok(Count {
            at: db.snapshot().epoch,
            knob: k.knob,
            syncs: 0,
            lazy: k.lazy,
            fail: k.fail,
            names: 0,
            noted: Vec::new(),
        })
    }
    fn epoch(&self) -> Epoch {
        self.at
    }
    fn sync(&mut self, db: &Db, _: &mut Env) -> Result<Refresh, Diagnostic> {
        if self.fail {
            return Err(Diagnostic::new(ANALYSIS_BUSY, "the sync failed"));
        }
        if db.changes_since(self.at).is_none() {
            return Ok(Refresh::Rebuild);
        }
        if !self.lazy {
            self.at = db.snapshot().epoch;
        }
        self.syncs += 1;
        Ok(Refresh::Synced)
    }
}

fn commit(db: &mut Db, name: &str) {
    let mut t = db.begin();
    t.add_module(name);
    let _ = t.commit("c");
}

fn one(an: &Analyses) -> Stats {
    an.stats()[0].1
}

fn ctx() -> (Db, Env, Analyses) {
    (Db::new(), Env::default(), Analyses::new())
}

#[test]
fn a_stale_value_syncs_once_and_a_current_one_is_reused() {
    let (mut db, mut env, mut an) = ctx();
    assert_eq!(
        an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap().syncs,
        0
    );
    commit(&mut db, "a");
    let v = an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!((v.syncs, v.epoch()), (1, db.snapshot().epoch));
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!(
        one(&an),
        Stats {
            builds: 1,
            syncs: 1,
            rebuilds: 0,
            reused: 1
        }
    );
}

#[test]
fn a_value_is_never_served_for_other_knobs_or_another_database() {
    let (db, mut env, mut an) = ctx();
    let other = Db::new();
    assert_eq!(
        an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap().knob,
        1
    );
    // The knob differs: the value is built again, and replaces the old one.
    assert_eq!(
        an.get::<Count>(&db, &mut env, (), knobs(2)).unwrap().knob,
        2
    );
    assert_eq!(an.held(), ["count"]);
    // The same epoch and knobs in another database: not the same value.
    assert_eq!(db.snapshot().epoch, other.snapshot().epoch);
    an.get::<Count>(&other, &mut env, (), knobs(2)).unwrap();
    let s = one(&an);
    assert_eq!((s.builds, s.rebuilds, s.reused), (3, 2, 0));
}

#[test]
fn a_log_that_does_not_reach_the_value_builds_it_again() {
    let (mut db, mut env, mut an) = ctx();
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    commit(&mut db, "a");
    db.start_step();
    // The step boundary starts the log again: the value's epoch is not in it.
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!(one(&an).rebuilds, 1);
}

#[test]
fn a_sync_that_stays_behind_is_never_served() {
    let (mut db, mut env, mut an) = ctx();
    let lazy = Knobs {
        lazy: true,
        ..knobs(1)
    };
    an.get::<Count>(&db, &mut env, (), lazy.clone()).unwrap();
    commit(&mut db, "a");
    let e = an.get::<Count>(&db, &mut env, (), lazy).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0010");
}

#[test]
fn a_value_whose_sync_failed_is_dropped_and_built_again() {
    let (mut db, mut env, mut an) = ctx();
    let bad = Knobs {
        fail: true,
        ..knobs(1)
    };
    an.get::<Count>(&db, &mut env, (), bad.clone()).unwrap();
    commit(&mut db, "a");
    assert!(an.get::<Count>(&db, &mut env, (), bad.clone()).is_err());
    // The half synced value is not served: the next request builds it.
    let v = an.get::<Count>(&db, &mut env, (), bad).unwrap();
    assert_eq!(v.epoch(), db.snapshot().epoch);
    assert_eq!(one(&an).rebuilds, 1);
}

#[test]
fn a_leased_value_comes_back_and_a_lease_that_is_lost_is_dropped() {
    let (mut db, mut env, mut an) = ctx();
    let mut l = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    l.names = 7;
    commit(&mut db, "a");
    an.give_back(&db, l);
    let v = an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!(
        v.names, 7,
        "the value that was given back is the one served"
    );
    // A lease that a failing command did not give back is dropped, not served later.
    let l = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    drop(l);
    an.fail();
    assert_eq!(an.held(), Vec::<&str>::new());
    let v = an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!(v.names, 0);
}

fn run_command<T>(
    env: &mut Env,
    f: impl FnOnce(&mut Env, &mut Analyses) -> Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    let mut an = take(env);
    let r = f(env, &mut an);
    put_back(env, an, r)
}

#[test]
fn a_failed_command_drops_its_lease_and_a_good_one_keeps_what_it_gave_back() {
    let (db, mut env, _) = ctx();
    let r: Result<(), Diagnostic> = run_command(&mut env, |env, an| {
        let _l = an.lease::<Count>(&db, env, (), knobs(1))?;
        Err(Diagnostic::new(ANALYSIS_BUSY, "the command failed"))
    });
    assert!(r.is_err());
    let held = run_command(&mut env, |_, an| Ok(an.held())).unwrap();
    assert_eq!(held, Vec::<&str>::new());
    run_command(&mut env, |env, an| {
        let l = an.lease::<Count>(&db, env, (), knobs(1))?;
        an.give_back(&db, l);
        Ok(())
    })
    .unwrap();
    let held = run_command(&mut env, |_, an| Ok(an.held())).unwrap();
    assert_eq!(held, ["count"]);
    let mut an = take(&mut env);
    an.end_step();
    put_back(&mut env, an, Ok(())).unwrap();
    let held = run_command(&mut env, |_, an| Ok(an.held())).unwrap();
    assert_eq!(held, Vec::<&str>::new());
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "leased or half synced")]
fn a_second_lease_of_one_key_stops_a_debug_build() {
    let (db, mut env, mut an) = ctx();
    let _first = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    let _ = an.lease::<Count>(&db, &mut env, (), knobs(1));
}

#[cfg(not(debug_assertions))]
#[test]
fn a_second_lease_of_one_key_is_pas0001() {
    let (db, mut env, mut an) = ctx();
    let _first = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    let e = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0009");
    assert!(an.get::<Count>(&db, &mut env, (), knobs(1)).is_err());
}

#[test]
fn a_lease_of_a_replaced_key_is_dropped_when_it_comes_back() {
    let (db, mut env, mut an) = ctx();
    let old = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    // Another key takes the type's place while the first is out.
    assert_eq!(
        an.get::<Count>(&db, &mut env, (), knobs(2)).unwrap().knob,
        2
    );
    an.give_back(&db, old);
    assert_eq!(
        an.get::<Count>(&db, &mut env, (), knobs(2)).unwrap().knob,
        2
    );
    assert_eq!(an.held(), ["count"]);
}

#[test]
fn a_rollback_restores_the_state_the_mark_noted_and_the_epoch() {
    let (mut db, mut env, mut an) = ctx();
    commit(&mut db, "a");
    let mut l = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    l.names = 3;
    let mark = an.mark(&mut db, &mut [&mut *l]);
    l.names = 9;
    commit(&mut db, "b");
    let n = an.back_to(&mut db, mark, &mut [&mut *l]).unwrap();
    assert_eq!((n, l.names, l.epoch()), (1, 3, db.snapshot().epoch));
    // A released mark keeps the state and the groups.
    let mark = an.mark(&mut db, &mut [&mut *l]);
    l.names = 5;
    commit(&mut db, "c");
    an.release(&mut db, mark, &mut [&mut *l]).unwrap();
    assert_eq!((l.names, l.noted.len()), (5, 0));
    assert_eq!(db.history().len(), 2);
    an.give_back(&db, l);
}

#[test]
fn a_mark_the_database_refuses_leaves_the_hooks_alone() {
    let (mut db, mut env, mut an) = ctx();
    let mut l = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    let mark = an.mark(&mut db, &mut [&mut *l]);
    l.names = 4;
    db.start_step();
    let e = an.back_to(&mut db, mark, &mut [&mut *l]).unwrap_err();
    assert_eq!(e.code().as_str(), "DB0044");
    assert_eq!(l.names, 4);
}

#[test]
fn a_value_built_from_a_file_that_changed_is_never_served() {
    let (db, mut env, mut an) = ctx();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("kit.rc");
    std::fs::write(&file, "r 1").unwrap();
    INPUT.with(|i| *i.borrow_mut() = Some(file.clone()));
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    // The same database, epoch and knobs, and the same file: the value is served again.
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!((one(&an).builds, one(&an).reused), (1, 1));
    // The files of a step cannot change while it runs: the digest is read once for the step.
    std::fs::write(&file, "r 2").unwrap();
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!((one(&an).builds, one(&an).reused), (1, 2));
    // The next step reads the file again: the content changed, so it is another key and the
    // value is built again.
    an.forget_inputs();
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!((one(&an).builds, one(&an).rebuilds), (2, 1));
    // A file that is gone is a key of its own, never the one of the file that was there.
    std::fs::remove_file(&file).unwrap();
    an.forget_inputs();
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    assert_eq!(one(&an).builds, 3);
    INPUT.with(|i| *i.borrow_mut() = None);
}

#[test]
fn a_slot_that_holds_a_value_of_another_type_is_an_error_not_a_fallback() {
    let (db, mut env, mut an) = ctx();
    an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap();
    // Break the store: the key of the slot of `Count` is of another type.
    an.slots[0].key = Box::new(7u8);
    let e = an.get::<Count>(&db, &mut env, (), knobs(1)).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0011");
    let e = an.lease::<Count>(&db, &mut env, (), knobs(1)).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0011");
}
