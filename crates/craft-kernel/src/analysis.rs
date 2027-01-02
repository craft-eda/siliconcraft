//! The analysis manager: derived views of the database (a timer, the gate lists of a rewrite)
//! with a key, an epoch, a sync from the change log and a rollback hook.
//!
//! One [`Analyses`] is a field of the environment of a step ([`Env::analyses`]): typed, never an
//! untyped slot. A command that needs the environment besides it takes it out ([`take`]) and puts
//! it back ([`put_back`]). It holds one value per analysis type, for the life of a step.
//!
//! - The key is the database (`Db::id`, so a fork or a recovered database never sees another's
//!   value), its generation, the scope of the value, every knob value it was built with,
//!   compared by value, and the digest of each input file it reads ([`Analysis::inputs`]: a
//!   Liberty, LEF, SDC or kit RC file that is no part of the database), read once for a step.
//!   A key that differs replaces the value before the new one is built.
//! - A value is stale when its epoch is not the epoch of the database, nothing else. A stale
//!   value syncs from the log ([`Analysis::sync`]) or is built again; nothing is preserved by
//!   default. A value its writer patches in the same edit is given its epoch when the lease
//!   comes back ([`Analysis::settle`]).
//! - [`Analyses::get`] syncs and lends a shared [`Synced`] value: workers get that and never a
//!   value behind the epoch. [`Analyses::lease`] moves the value out for one `&mut` holder;
//!   [`Analyses::give_back`] puts it back at a serial point. A value asked for while it is out
//!   is a bug: a debug build panics, a release build returns `KRN0009`.
//! - A value that was leased or syncing when a command failed is dropped
//!   ([`Analyses::fail`]), never reused half synced.
//! - A value may cross a step. The session moves the store from the environment of one step to
//!   the next, [`Analyses::begin_step`] drops what belongs to another database, and
//!   [`Analyses::end_of_step`] keeps the values that may cross ([`Analysis::CROSSES_STEPS`]) and
//!   that the next step names. The request that serves a kept value syncs it, charged to the
//!   meter ([`crate::Job::meter`]), so a value is the one a fresh build would give, bit for bit:
//!   that is the rule each analysis that crosses a step is tested against.
//! - A [`Mark`] ties a point of the journal to the hooks of the leased values ([`Rollback`]):
//!   [`Analyses::back_to`] takes the groups back and calls each hook, so the derived state goes
//!   back with the database.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use crate::codes::{ANALYSIS_BEHIND, ANALYSIS_BUSY, ANALYSIS_SYNC, ANALYSIS_TYPE, CANCELLED};
use crate::ctx::Env;
use craft_api::diag::Diagnostic;
use craft_core::id::Epoch;
use craft_db::Db;

/// The digest of the content of `p`, `None` when it cannot be read.
fn digest_of(p: &Path) -> Option<[u8; 32]> {
    use std::io::Read;
    let mut d = craft_core::digest::Digest::new("sc.kernel.analysis.input");
    let mut file = std::fs::File::open(p).ok()?;
    // Blocks of a fixed size (a short read is filled up), so the same content gives the same
    // digest whatever sizes the reads return.
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let mut n = 0;
        while n < buf.len() {
            let k = file.read(&mut buf[n..]).ok()?;
            if k == 0 {
                break;
            }
            n += k;
        }
        if n == 0 {
            break;
        }
        d.bytes(&buf[..n]);
        if n < buf.len() {
            break;
        }
    }
    Some(d.finish())
}

/// What a sync made of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// The value is at the epoch of the database now.
    Synced,
    /// The change log does not reach the value, or the change is one it cannot take: the
    /// manager builds it again.
    Rebuild,
}

/// The identity of a value: what it was built from.
#[derive(Debug, Clone, PartialEq)]
pub struct Key<S, K> {
    /// `Db::id` of the database.
    pub db: u64,
    /// The generation of the design (it moves with a compaction).
    pub generation: u32,
    /// The part of the design or the model the value covers.
    pub scope: S,
    /// Every knob value it was built with.
    pub knobs: K,
    /// The files it reads besides the database, with the digest of their content (`None` for a
    /// file that cannot be read): a file that changed is another key.
    pub inputs: Vec<(PathBuf, Option<[u8; 32]>)>,
}

/// The hooks of a value that goes back with the journal. The defaults do nothing, for a value
/// that has no history of its own.
pub trait Rollback {
    /// A mark with number `id` was opened: the value notes the state it has.
    fn on_mark(&mut self, _id: u64) {}

    /// The database took the groups since mark `id` back and is at `db` now: the value goes
    /// back to the state it noted.
    fn on_back_to(&mut self, _id: u64, _db: &Db) {}

    /// Mark `id` was released: the groups since it are kept, and the note can go.
    fn on_release(&mut self, _id: u64) {}
}

/// A derived view of the database.
pub trait Analysis: Rollback + Send + Sync + Sized + 'static {
    /// The name, for messages and the order of the report.
    const NAME: &'static str;
    /// Whether a value may stay across the end of a step. Only a value that is a pure function
    /// of the snapshot and its knobs may (a synced value equals a fresh build, bit for bit, and
    /// a test says so); a value that carries the history of a command may not.
    const CROSSES_STEPS: bool;
    /// The part of the design or the model the value covers.
    type Scope: Clone + PartialEq + Debug + Send + Sync + 'static;
    /// Every knob value the value is built with.
    type Knobs: Clone + PartialEq + Debug + Send + Sync + 'static;

    /// The files the value reads that are no part of the database (a library, a technology or
    /// constraint file, the RC of a kit). The manager digests them at every request and the
    /// digests are part of the key, so a value built from a file that changed is never served.
    /// The default is none.
    fn inputs(_scope: &Self::Scope, _knobs: &Self::Knobs) -> Vec<PathBuf> {
        Vec::new()
    }

    /// Builds the value on the current snapshot of `db`.
    ///
    /// # Errors
    /// What the analysis reports.
    fn build(
        db: &Db,
        env: &mut Env,
        scope: &Self::Scope,
        knobs: &Self::Knobs,
    ) -> Result<Self, Diagnostic>;

    /// The epoch the value is at.
    fn epoch(&self) -> Epoch;

    /// The bytes the value holds, counted from its arrays: the figure of the metric
    /// `analysis.<name>.bytes` of the values kept at the end of a step.
    fn bytes(&self) -> u64;

    /// Whether the value is the one a fresh build on `snap` would give, with no sync: by default
    /// when its epoch is the epoch of `snap`. A value that carries more than the design (the
    /// history of a loop) checks that too.
    fn current(&self, snap: &craft_db::Snapshot) -> bool {
        self.epoch() == snap.epoch
    }

    /// Brings the value from its epoch to the epoch of `db`, from the change log of `db`, or
    /// says it must be built again. The work of the sync goes to the meter of the job
    /// (`env.job.meter(Self::NAME)`), never to the budget of the step. A value its writer patches says [`Refresh::Rebuild`] when
    /// its epoch is not that of `db`: a commit it did not patch is one it cannot take.
    ///
    /// # Errors
    /// What the analysis reports; the value is then dropped.
    fn sync(&mut self, db: &Db, env: &mut Env) -> Result<Refresh, Diagnostic>;

    /// The holder of a lease gives it back and the database is at `epoch`. A value that its
    /// writer patches puts its own state in order here and keeps the epoch the writer declared;
    /// a value that is behind `epoch` is synced or built again at the next request. The default
    /// does nothing.
    fn settle(&mut self, _epoch: Epoch) {}

    /// The step ends and the value is kept for the next one: a value that may be served inside
    /// the step that built it but not after it marks itself. The default does nothing.
    fn cross_step(&mut self) {}

    /// The step ends and the value is at rest: a value that keeps a result of its own work
    /// (a resolution that edits kept) checks it once against a fresh computation, so a
    /// self-check costs one fresh computation for a step, not one for each edit. `db` is the
    /// database as the step left it; the value may sync itself to it first. The default does
    /// nothing.
    ///
    /// # Errors
    /// The difference, which fails the step; the value is dropped.
    fn end_step(&mut self, _db: &Db, _env: &mut Env) -> Result<(), Diagnostic> {
        Ok(())
    }
}

/// A shared value, synced to the epoch it was lent at. Workers of a parallel phase get this and
/// nothing else, so none can read a value behind the epoch.
#[derive(Debug)]
pub struct Synced<'a, A>(&'a A);

impl<A> Deref for Synced<'_, A> {
    type Target = A;
    fn deref(&self) -> &A {
        self.0
    }
}

/// A value moved out for one holder, to give back with [`Analyses::give_back`]. A lease that is
/// dropped instead leaves its slot out, and [`Analyses::fail`] or the end of the step drops it.
#[derive(Debug)]
#[must_use = "a lease is given back with `Analyses::give_back`"]
pub struct Lease<A: Analysis> {
    value: Box<A>,
    key: Key<A::Scope, A::Knobs>,
    /// The number of the lease: a value comes back only to the slot that gave it out.
    serial: u64,
}

impl<A: Analysis> Deref for Lease<A> {
    type Target = A;
    fn deref(&self) -> &A {
        &self.value
    }
}

impl<A: Analysis> DerefMut for Lease<A> {
    fn deref_mut(&mut self) -> &mut A {
        &mut self.value
    }
}

/// A point of the journal, for the values leased at it.
#[derive(Debug)]
#[must_use = "an open mark pins the journal until it is released or used"]
pub struct Mark {
    db: craft_db::Mark,
}

impl Mark {
    /// The number of the mark, the `id` of the hooks.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.db.id()
    }
}

/// What the manager did with one analysis type.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Values built, the first and the rebuilds.
    pub builds: u64,
    /// Values synced from the log.
    pub syncs: u64,
    /// Builds that replaced a value: a sync said so, the key changed or a half synced value was
    /// found.
    pub rebuilds: u64,
    /// Requests served by a value already at the epoch.
    pub reused: u64,
}

impl Stats {
    /// What came since `base`.
    #[must_use]
    pub fn since(self, base: Stats) -> Stats {
        Stats {
            builds: self.builds - base.builds,
            syncs: self.syncs - base.syncs,
            rebuilds: self.rebuilds - base.rebuilds,
            reused: self.reused - base.reused,
        }
    }
}

/// What the end of a step kept.
#[derive(Debug, Default)]
pub struct StepEnd {
    /// The bytes of each value kept, by name.
    pub kept: Vec<(&'static str, u64)>,
}

enum State {
    Idle(Box<dyn Any + Send + Sync>),
    /// The value is out in a lease.
    Leased,
    /// A sync started and did not finish.
    Syncing,
}

/// The digest of an input file, `None` when it cannot be read.
type Digester<'a> = dyn FnMut(&Path) -> Option<[u8; 32]> + 'a;

struct Slot {
    type_id: TypeId,
    name: &'static str,
    key: Box<dyn Any + Send + Sync>,
    state: State,
    /// Moves with every build and every lease of the slot.
    serial: u64,
    /// `Db::id` of the database the value was built for.
    db: u64,
    /// Whether the value may cross the end of a step ([`Analysis::CROSSES_STEPS`]).
    crosses: bool,
    /// The bytes the value holds ([`Analysis::bytes`]).
    size: fn(&(dyn Any + Send + Sync)) -> u64,
    /// Tells the value it crosses the end of a step ([`Analysis::cross_step`]).
    cross: fn(&mut (dyn Any + Send + Sync)),
    /// Lets the value check itself at the end of the step ([`Analysis::end_step`]).
    finish: fn(&mut (dyn Any + Send + Sync), &Db, &mut Env) -> Result<(), Diagnostic>,
    /// Syncs the value to the epoch of the database: whether it is still there.
    sync_now: fn(&mut Slot, &Db, &mut Env) -> Result<Option<bool>, Diagnostic>,
    /// Whether the key of the value still holds without the knobs of the step that has not
    /// started: the generation of the design, and the digest of each input file (read through
    /// the given function).
    key_holds: fn(&Slot, u32, &mut Digester<'_>) -> bool,
}

/// Whether the key of the value of type `A` in `slot` holds for `generation` and the files as
/// `digest` reads them. The knobs are the stored ones: the step that reads the value has not
/// started, so its knob values are not known here and the request that serves the value
/// compares them.
fn key_holds_slot<A: Analysis>(slot: &Slot, generation: u32, digest: &mut Digester<'_>) -> bool {
    let Some(k) = slot.key.downcast_ref::<Key<A::Scope, A::Knobs>>() else {
        return false;
    };
    k.generation == generation
        && A::inputs(&k.scope, &k.knobs)
            .into_iter()
            .map(|p| {
                let d = digest(&p);
                (p, d)
            })
            .eq(k.inputs.iter().cloned())
}

/// Syncs the value in `slot` (of type `A`) to the epoch of `db`: `Ok(None)` when it is dropped
/// because the sync says it must be built again, else whether the sync had work to do. The error
/// of a sync that failed (the value is dropped too).
fn sync_slot<A: Analysis>(
    slot: &mut Slot,
    db: &Db,
    env: &mut Env,
) -> Result<Option<bool>, Diagnostic> {
    let snap = db.snapshot();
    let State::Idle(v) = std::mem::replace(&mut slot.state, State::Syncing) else {
        return Ok(None);
    };
    let Ok(mut v) = v.downcast::<A>() else {
        return Ok(None);
    };
    let work = !v.current(&snap);
    if work {
        match v.sync(db, env)? {
            Refresh::Synced if v.epoch() == snap.epoch => {}
            _ => return Ok(None),
        }
    }
    slot.state = State::Idle(v);
    Ok(Some(work))
}

/// The bytes of a value of type `A`.
fn size_of_value<A: Analysis>(v: &(dyn Any + Send + Sync)) -> u64 {
    v.downcast_ref::<A>().map_or(0, A::bytes)
}

/// Lets a value of type `A` check itself at the end of the step.
fn finish_value<A: Analysis>(
    v: &mut (dyn Any + Send + Sync),
    db: &Db,
    env: &mut Env,
) -> Result<(), Diagnostic> {
    v.downcast_mut::<A>()
        .map_or(Ok(()), |a| a.end_step(db, env))
}

/// Tells a value of type `A` that it crosses the end of a step.
fn cross_value<A: Analysis>(v: &mut (dyn Any + Send + Sync)) {
    if let Some(a) = v.downcast_mut::<A>() {
        a.cross_step();
    }
}

/// The analyses of a session, one value per type.
#[derive(Default)]
pub struct Analyses {
    slots: Vec<Slot>,
    stats: BTreeMap<&'static str, Stats>,
    /// The counts at the last report, so a step reports its own.
    reported: BTreeMap<&'static str, Stats>,
    next_serial: u64,
    /// The digest of each input file, read once for a step: the input files of a step cannot
    /// change while it runs (the step key covers them), so no request reads a file again.
    digests: BTreeMap<PathBuf, Option<[u8; 32]>>,
}

impl Debug for Analyses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Analyses")
            .field(
                "slots",
                &self.slots.iter().map(|s| s.name).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl Analyses {
    /// An empty manager.
    #[must_use]
    pub fn new() -> Analyses {
        Analyses::default()
    }

    /// What the manager did with each analysis type, in name order.
    #[must_use]
    pub fn stats(&self) -> Vec<(&'static str, Stats)> {
        self.stats.iter().map(|(k, v)| (*k, *v)).collect()
    }

    /// What the manager did with each analysis type since the last report, in name order, and
    /// the start of the next: a step reports its own counts.
    pub fn report(&mut self) -> Vec<(&'static str, Stats)> {
        let out = self
            .stats
            .iter()
            .map(|(k, v)| {
                (
                    *k,
                    v.since(self.reported.get(k).copied().unwrap_or_default()),
                )
            })
            .collect();
        self.reported.clone_from(&self.stats);
        out
    }

    /// The names of the analyses that hold a value or a lease, in the order they were first made.
    #[must_use]
    pub fn held(&self) -> Vec<&'static str> {
        self.slots.iter().map(|s| s.name).collect()
    }

    fn mismatch<A: Analysis>() -> Diagnostic {
        Diagnostic::new(
            ANALYSIS_TYPE,
            format!(
                "the slot of analysis {} holds a value of another type",
                A::NAME
            ),
        )
    }

    fn busy<A: Analysis>() -> Diagnostic {
        debug_assert!(
            false,
            "analysis {} asked for while it is leased or half synced",
            A::NAME
        );
        Diagnostic::new(
            ANALYSIS_BUSY,
            format!(
                "analysis {} asked for while it is leased or half synced",
                A::NAME
            ),
        )
    }

    /// The slot of `A` brought to the epoch of `db`, built when there is none, the key differs
    /// or the sync says so. Returns its index.
    fn ready<A: Analysis>(
        &mut self,
        db: &Db,
        env: &mut Env,
        scope: A::Scope,
        knobs: A::Knobs,
    ) -> Result<usize, Diagnostic> {
        let snap = db.snapshot();
        let key = Key {
            db: db.id(),
            generation: snap.design.generation,
            inputs: A::inputs(&scope, &knobs)
                .into_iter()
                .map(|p| {
                    let d = *self
                        .digests
                        .entry(p.clone())
                        .or_insert_with(|| digest_of(&p));
                    (p, d)
                })
                .collect(),
            scope,
            knobs,
        };
        let id = TypeId::of::<A>();
        let mut rebuilt = false;
        if let Some(i) = self.slots.iter().position(|s| s.type_id == id) {
            // A key of another type in the slot of this type is a fault of the store, never a
            // reason to build again.
            let same = self.slots[i]
                .key
                .downcast_ref::<Key<A::Scope, A::Knobs>>()
                .map(|k| *k == key)
                .ok_or_else(Self::mismatch::<A>)?;
            match &self.slots[i].state {
                State::Leased if same => return Err(Self::busy::<A>()),
                // A value of another key goes before the new one is built, so two values of one
                // type are never alive; a lease of it that comes back finds the key changed and
                // is dropped. A half synced value is dropped, never reused.
                State::Leased | State::Syncing => {
                    self.slots.remove(i);
                    rebuilt = true;
                }
                State::Idle(_) if !same => {
                    self.slots.remove(i);
                    rebuilt = true;
                }
                State::Idle(_) => {
                    // The value is out of its slot while it syncs: an error leaves `Syncing`.
                    let State::Idle(v) =
                        std::mem::replace(&mut self.slots[i].state, State::Syncing)
                    else {
                        return Err(Self::busy::<A>());
                    };
                    let mut v = v.downcast::<A>().map_err(|_| Self::mismatch::<A>())?;
                    if v.current(&snap) {
                        self.stats.entry(A::NAME).or_default().reused += 1;
                        self.slots[i].state = State::Idle(v);
                        return Ok(i);
                    }
                    match v.sync(db, env)? {
                        Refresh::Synced => {
                            if v.epoch() != snap.epoch {
                                return Err(Diagnostic::new(
                                    ANALYSIS_BEHIND,
                                    format!(
                                        "analysis {} is at epoch {} after its sync, the database at {}",
                                        A::NAME,
                                        v.epoch().0,
                                        snap.epoch.0
                                    ),
                                ));
                            }
                            self.stats.entry(A::NAME).or_default().syncs += 1;
                            self.slots[i].state = State::Idle(v);
                            return Ok(i);
                        }
                        Refresh::Rebuild => {
                            self.slots.remove(i);
                            rebuilt = true;
                        }
                    }
                }
            }
        }
        let value = A::build(db, env, &key.scope, &key.knobs)?;
        let st = self.stats.entry(A::NAME).or_default();
        st.builds += 1;
        st.rebuilds += u64::from(rebuilt);
        self.slots.push(Slot {
            type_id: id,
            name: A::NAME,
            key: Box::new(key),
            state: State::Idle(Box::new(value)),
            serial: self.next_serial,
            db: db.id(),
            crosses: A::CROSSES_STEPS,
            size: size_of_value::<A>,
            cross: cross_value::<A>,
            finish: finish_value::<A>,
            sync_now: sync_slot::<A>,
            key_holds: key_holds_slot::<A>,
        });
        self.next_serial += 1;
        Ok(self.slots.len() - 1)
    }

    /// The value of `A` for `scope` and `knobs`, synced to the epoch of `db`.
    ///
    /// # Errors
    /// `KRN0009` when the value is leased, the errors of the build and the sync, `KRN0010` when
    /// a sync leaves the value behind.
    ///
    /// # Panics
    /// In a debug build, when the value is leased.
    pub fn get<A: Analysis>(
        &mut self,
        db: &Db,
        env: &mut Env,
        scope: A::Scope,
        knobs: A::Knobs,
    ) -> Result<Synced<'_, A>, Diagnostic> {
        let i = self.ready::<A>(db, env, scope, knobs)?;
        match &self.slots[i].state {
            State::Idle(v) => v
                .downcast_ref::<A>()
                .map(Synced)
                .ok_or_else(Self::mismatch::<A>),
            _ => Err(Self::busy::<A>()),
        }
    }

    /// Moves the value of `A` out for one holder, synced to the epoch of `db`. Give it back with
    /// [`Analyses::give_back`] at a serial point.
    ///
    /// # Errors
    /// As [`Analyses::get`]; a second lease of the key is `KRN0009`.
    ///
    /// # Panics
    /// In a debug build, when the value is leased.
    pub fn lease<A: Analysis>(
        &mut self,
        db: &Db,
        env: &mut Env,
        scope: A::Scope,
        knobs: A::Knobs,
    ) -> Result<Lease<A>, Diagnostic> {
        let i = self.ready::<A>(db, env, scope, knobs)?;
        let State::Idle(v) = std::mem::replace(&mut self.slots[i].state, State::Leased) else {
            return Err(Self::busy::<A>());
        };
        let serial = self.next_serial;
        self.next_serial += 1;
        self.slots[i].serial = serial;
        let value = v.downcast::<A>().map_err(|_| Self::mismatch::<A>())?;
        let key = self.slots[i]
            .key
            .downcast_ref::<Key<A::Scope, A::Knobs>>()
            .cloned()
            .ok_or_else(Self::mismatch::<A>)?;
        Ok(Lease { value, key, serial })
    }

    /// Puts a leased value back, at the epoch of `db` (its writer is done:
    /// [`Analysis::settle`]). A value whose slot is gone (the key changed, or the step failed)
    /// is dropped.
    pub fn give_back<A: Analysis>(&mut self, db: &Db, mut lease: Lease<A>) {
        let id = TypeId::of::<A>();
        let Some(slot) = self.slots.iter_mut().find(|s| s.type_id == id) else {
            return;
        };
        let same = slot
            .key
            .downcast_ref::<Key<A::Scope, A::Knobs>>()
            .is_some_and(|k| *k == lease.key);
        if same && slot.serial == lease.serial && matches!(slot.state, State::Leased) {
            lease.value.settle(db.snapshot().epoch);
            slot.state = State::Idle(lease.value);
        }
    }

    /// Ends a lease without keeping the value: the value is dropped and its slot is gone, for a
    /// value the caller will not need again in the step.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the lease ends with the call, and its value is dropped"
    )]
    pub fn discard<A: Analysis>(&mut self, lease: Lease<A>) {
        let id = TypeId::of::<A>();
        self.slots.retain(|s| {
            !(s.type_id == id && s.serial == lease.serial && matches!(s.state, State::Leased))
        });
    }

    /// Drops what a failed or cancelled command may have left half done: every value that is
    /// leased or syncing.
    pub fn fail(&mut self) {
        self.slots.retain(|s| matches!(s.state, State::Idle(_)));
    }

    /// The start of a step: a value of another database is dropped, and the files are digested
    /// again, since a file may have changed between two steps. A value that survives is served
    /// only when its key and its epoch match.
    pub fn begin_step(&mut self, db: &Db) {
        let id = db.id();
        self.slots
            .retain(|s| s.db == id && matches!(s.state, State::Idle(_)));
        self.forget_inputs();
    }

    /// Before the end of a step: every value at rest checks itself ([`Analysis::end_step`]),
    /// charged to the meter of `env.job`. A value whose check fails is dropped and its error
    /// is returned, in the order of the values.
    pub fn finish_step(&mut self, db: &Db, env: &mut Env) -> Vec<Diagnostic> {
        let id = db.id();
        let mut errors = Vec::new();
        self.slots.retain_mut(|s| {
            let State::Idle(v) = &mut s.state else {
                return true;
            };
            if s.db != id {
                return true;
            }
            match (s.finish)(&mut **v, db, env) {
                Ok(()) => true,
                Err(e) => {
                    errors.push(e);
                    false
                }
            }
        });
        errors
    }

    /// The end of a step, with the database as the step left it. A value that `keep` names and
    /// that may cross a step ([`Analysis::CROSSES_STEPS`]) stays for the next step, as it is: it
    /// is synced by the request that serves it, never here, so a step pays nothing for a value
    /// that no later step reads. Every other value is dropped, and so is one that is leased, half
    /// synced or of another database.
    pub fn end_of_step(&mut self, db: &Db, keep: &dyn Fn(&'static str) -> bool) -> StepEnd {
        let mut out = StepEnd::default();
        let id = db.id();
        self.slots.retain_mut(|s| {
            let State::Idle(v) = &mut s.state else {
                return false;
            };
            if !s.crosses || !keep(s.name) || s.db != id {
                return false;
            }
            (s.cross)(&mut **v);
            out.kept.push((s.name, (s.size)(&**v)));
            true
        });
        self.forget_inputs();
        out
    }

    /// Before the next step starts (the change log of the database does not reach across the
    /// start of a step): syncs the values that `wants` names, charged to the meter of `env.job`.
    /// A value whose key no longer holds (another generation of the design, a changed input
    /// file) is left as it is, since the request that would serve it drops it, and it is not
    /// synced. A value whose sync says it must be built again is dropped; one whose sync fails
    /// is dropped too, with a `KRN0012` note in the result (the request builds a new one). A
    /// cancel (`KRN0003`) stops the syncs: the value it hit is dropped, the others are left, and
    /// the step that follows sees the cancel itself. Values `wants` does not name are left
    /// alone, so a step pays nothing for a value that its command does not read.
    pub fn prepare(
        &mut self,
        db: &Db,
        env: &mut Env,
        wants: &dyn Fn(&'static str) -> bool,
    ) -> Vec<Diagnostic> {
        let id = db.id();
        let generation = db.snapshot().design.generation;
        let mut slots = std::mem::take(&mut self.slots);
        let stats = &mut self.stats;
        let digests = &mut self.digests;
        let mut notes = Vec::new();
        let mut cancelled = false;
        slots.retain_mut(|s| {
            if cancelled || !wants(s.name) || s.db != id {
                return true;
            }
            let holds = (s.key_holds)(s, generation, &mut |p: &Path| {
                *digests
                    .entry(p.to_path_buf())
                    .or_insert_with(|| digest_of(p))
            });
            if !holds {
                return true;
            }
            match (s.sync_now)(s, db, env) {
                Ok(Some(work)) => {
                    stats.entry(s.name).or_default().syncs += u64::from(work);
                    true
                }
                Ok(None) => false,
                Err(e) => {
                    if e.code().as_str() == CANCELLED.as_str() {
                        cancelled = true;
                    } else {
                        notes.push(Diagnostic::new(
                            ANALYSIS_SYNC,
                            format!(
                                "analysis {} was dropped before the step: its sync failed with {}",
                                s.name,
                                e.code().as_str()
                            ),
                        ));
                    }
                    false
                }
            }
        });
        self.slots = slots;
        notes
    }

    /// Whether any value is held (idle, leased or half synced).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The next request digests every input file again. The values stay: a value built from a
    /// file whose content changed has another key, so it is built again.
    pub(crate) fn forget_inputs(&mut self) {
        self.digests.clear();
    }

    /// Opens a mark on the journal of `db` and tells the hooks of the values the caller leased.
    pub fn mark(&mut self, db: &mut Db, held: &mut [&mut dyn Rollback]) -> Mark {
        let m = db.mark();
        for h in held.iter_mut() {
            h.on_mark(m.id());
        }
        Mark { db: m }
    }

    /// Takes back the groups since `mark` and calls the hooks of the leased values, so their
    /// state is the one at the mark. Returns the number of groups taken back.
    ///
    /// # Errors
    /// The error of the database (`DB0044`, `DB0045`); the hooks are not called then.
    pub fn back_to(
        &mut self,
        db: &mut Db,
        mark: Mark,
        held: &mut [&mut dyn Rollback],
    ) -> Result<usize, Diagnostic> {
        let id = mark.id();
        let n = db.back_to(mark.db).map_err(Diagnostic::from)?;
        for h in held.iter_mut() {
            h.on_back_to(id, db);
        }
        Ok(n)
    }

    /// Ends `mark`: the groups since it are kept.
    ///
    /// # Errors
    /// `DB0044` when the mark is not open.
    pub fn release(
        &mut self,
        db: &mut Db,
        mark: Mark,
        held: &mut [&mut dyn Rollback],
    ) -> Result<(), Diagnostic> {
        let id = mark.id();
        db.release_mark(mark.db).map_err(Diagnostic::from)?;
        for h in held.iter_mut() {
            h.on_release(id);
        }
        Ok(())
    }

    /// Ends `mark` and joins the groups since it into one group with the label `label`
    /// ([`Db::release_mark_joined`]): for a caller that will never take back a part of them,
    /// so the journal keeps one copy of the chunks they wrote and not one per group. The
    /// hooks see a release.
    ///
    /// # Errors
    /// `DB0044` when the mark is not open, `DB0045` when the journal was trimmed below it.
    pub fn release_joined(
        &mut self,
        db: &mut Db,
        mark: Mark,
        held: &mut [&mut dyn Rollback],
        label: &str,
    ) -> Result<usize, Diagnostic> {
        let id = mark.id();
        let n = db
            .release_mark_joined(mark.db, label)
            .map_err(Diagnostic::from)?;
        for h in held.iter_mut() {
            h.on_release(id);
        }
        Ok(n)
    }
}

/// The analyses of the session, taken out of `env` for a command that needs `env` besides them.
/// Give them back with [`put_back`].
pub fn take(env: &mut Env) -> Analyses {
    std::mem::take(&mut env.analyses)
}

/// Puts `an` back into `env` after a command with result `r`, and drops what the command left
/// leased or half synced when it failed. Returns `r`.
///
/// # Errors
/// Those of `r`.
pub fn put_back<T>(
    env: &mut Env,
    mut an: Analyses,
    r: Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    if r.is_err() {
        an.fail();
    }
    env.analyses = an;
    r
}

#[cfg(test)]
#[path = "analysis_tests.rs"]
mod tests;
