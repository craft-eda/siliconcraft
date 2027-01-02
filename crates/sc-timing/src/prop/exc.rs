//! The exception states of tags.
//!
//! A state is the sorted list of the tracked exceptions a path is in, each with the position of
//! the next `-through` list it must pass ([`Entry`]). States are interned in the [`ExcStates`]
//! of the tag table; `ExcState::NONE` is the empty state. A launch starts in the exceptions
//! whose `-from` it matches (`ExcIndex::start`) and a vertex in a `-through` list moves the
//! state on (`ExcIndex::step`). Tags with different states never merge.
//!
//! A vertex is computed in parallel with the others of its level, so it cannot intern a state
//! the table does not have: it keeps it in its result as a pending state (the high bit of
//! `ExcState` set, the rest an index into `VOut::states`). At the barrier of the level the new
//! states of all vertices are sorted by their entries and interned in that order, before the
//! tags (`intern_states`), so a state ID depends on the design and never on the thread
//! count.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;

use super::tags::{ExcState, Tag, TagTable};
use super::{Arr, Env, LevelOut, NAN_ARR, VOut, merge_into};
use crate::codes::{EXC_STATES_OVER, INVARIANT};
use crate::cons::Resolved;
use crate::cons::paths::Entry;
use crate::types::{El, Rf, TagId};

/// The bit of a pending state: one that only a vertex result holds.
const PENDING: u32 = 1 << 31;

/// The interned exception states. State 0 is the empty state, [`ExcState::NONE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExcStates {
    list: Vec<Box<[Entry]>>,
    index: BTreeMap<Box<[Entry]>, ExcState>,
}

impl Default for ExcStates {
    fn default() -> Self {
        let empty: Box<[Entry]> = Box::new([]);
        ExcStates {
            list: vec![empty.clone()],
            index: BTreeMap::from([(empty, ExcState::NONE)]),
        }
    }
}

impl ExcStates {
    /// The number of states, the empty one included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Always false: the empty state is always there.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The entries of state `s`, if it is interned.
    #[must_use]
    pub fn get(&self, s: ExcState) -> Option<&[Entry]> {
        self.list.get(s.0 as usize).map(|b| &**b)
    }

    /// The ID of the state with the entries `entries`, if it is interned.
    #[must_use]
    pub fn id_of(&self, entries: &[Entry]) -> Option<ExcState> {
        self.index.get(entries).copied()
    }

    fn intern(&mut self, entries: Vec<Entry>) {
        if self.index.contains_key(entries.as_slice()) {
            return;
        }
        let id = ExcState(u32::try_from(self.list.len()).unwrap_or(u32::MAX));
        let b: Box<[Entry]> = entries.into_boxed_slice();
        self.list.push(b.clone());
        self.index.insert(b, id);
    }
}

/// Whether `s` is a pending state of a vertex result.
fn is_pending(s: ExcState) -> bool {
    s.0 & PENDING != 0
}

/// The entries of state `s` of the result `out`: a pending state of `out` or one of `tags`.
fn entries<'a>(tags: &'a TagTable, states: &'a [Vec<Entry>], s: ExcState) -> &'a [Entry] {
    if is_pending(s) {
        states
            .get((s.0 & !PENDING) as usize)
            .map_or(&[], Vec::as_slice)
    } else {
        tags.states().get(s).unwrap_or(&[])
    }
}

/// The state with the entries `e` for the result `out`: its ID when `tags` has it, else a
/// pending state of `out` (one per distinct list of entries).
fn put(tags: &TagTable, out: &mut VOut, e: Vec<Entry>) -> ExcState {
    if let Some(s) = tags.states().id_of(&e) {
        return s;
    }
    let k = out.states.iter().position(|x| *x == e).unwrap_or_else(|| {
        out.states.push(e);
        out.states.len() - 1
    });
    ExcState(PENDING | u32::try_from(k).unwrap_or(0))
}

/// The state a launch of `clock` at the startpoint pins `pins` (vertex numbers) starts in.
pub(crate) fn launch(
    env: &Env<'_>,
    tags: &TagTable,
    out: &mut VOut,
    clock: crate::types::ClockId,
    pins: &[u32],
) -> ExcState {
    let e = env.res.exc_index.start(clock, pins);
    if e.is_empty() {
        ExcState::NONE
    } else {
        put(tags, out, e)
    }
}

/// Moves the states of the tags of the result `out` of vertex `v` past `v`; tags that become
/// equal merge (late the larger, early the smaller arrival). The moved states and the merged
/// tags are found by maps, so a vertex with many tags costs `n log n`.
pub(crate) fn settle(env: &Env<'_>, tags: &TagTable, out: &mut VOut, v: u32) {
    let x = &env.res.exc_index;
    if !x.is_through(v) {
        return;
    }
    let split = x.splits(v);
    let old = std::mem::take(&mut out.tags);
    // The state a tag moves to, by its state and the transition at the vertex (`None` when the
    // transitions do not matter at this vertex).
    let mut moved: BTreeMap<(ExcState, Option<Rf>), ExcState> = BTreeMap::new();
    let mut pending: BTreeMap<Vec<Entry>, ExcState> = out
        .states
        .iter()
        .enumerate()
        .map(|(k, e)| (e.clone(), ExcState(PENDING | u32::try_from(k).unwrap_or(0))))
        .collect();
    let mut state_of = |out: &mut VOut, exc: ExcState, rf: Option<Rf>| -> ExcState {
        if let Some(&s) = moved.get(&(exc, rf)) {
            return s;
        }
        let s = match x.step(
            &env.res.exceptions,
            entries(tags, &out.states, exc),
            v,
            rf.unwrap_or(Rf::Rise),
        ) {
            None => exc,
            Some(e) => match tags.states().id_of(&e) {
                Some(s) => s,
                None => *pending.entry(e.clone()).or_insert_with(|| {
                    out.states.push(e);
                    ExcState(PENDING | u32::try_from(out.states.len() - 1).unwrap_or(0))
                }),
            },
        };
        moved.insert((exc, rf), s);
        s
    };
    let mut new: Vec<(Tag, Arr)> = Vec::with_capacity(old.len());
    let mut at: BTreeMap<Tag, usize> = BTreeMap::new();
    for (t0, a0) in old {
        // The tags the tag becomes: one, or two when a path that rises at the vertex and one
        // that falls there are in different states afterwards.
        let mut parts: Vec<(Option<Rf>, Arr)> = Vec::with_capacity(2);
        if split && state_of(out, t0.exc, Some(Rf::Rise)) != state_of(out, t0.exc, Some(Rf::Fall)) {
            for rf in Rf::ALL {
                let mut only = NAN_ARR;
                for el in El::ALL {
                    only[el.idx()][rf.idx()] = a0[el.idx()][rf.idx()];
                }
                if only.iter().flatten().any(|x| !x.is_nan()) {
                    parts.push((Some(rf), only));
                }
            }
        } else {
            parts.push((None, a0));
        }
        for (rf, a) in parts {
            let mut t = t0;
            t.exc = state_of(out, t0.exc, rf);
            if let Some(&i) = at.get(&t) {
                let cur = &mut new[i].1;
                for el in El::ALL {
                    for rf in Rf::ALL {
                        merge_into(el, &mut cur[el.idx()][rf.idx()], a[el.idx()][rf.idx()]);
                    }
                }
            } else {
                at.insert(t, new.len());
                new.push((t, a));
            }
        }
    }
    out.tags = new;
}

/// Moves the tags of the result of one vertex (`tags`, with its pending `states`) to the
/// level buffer `level`: a pending state of a tag is renumbered past the states the level
/// holds already. The arrivals are not kept here.
///
/// # Errors
/// `TIM0001` when the pending states of a level do not fit 31 bits.
pub(crate) fn append(
    level: &mut LevelOut,
    tags: &[(Tag, Arr)],
    states: Vec<Vec<Entry>>,
) -> Result<(), Diagnostic> {
    let base = u32::try_from(level.states.len())
        .ok()
        .filter(|&b| u64::from(b) + states.len() as u64 <= u64::from(PENDING))
        .ok_or_else(|| Diagnostic::new(INVARIANT, "pending exception states do not fit 31 bits"))?;
    for (t, _) in tags {
        let mut t = *t;
        if is_pending(t.exc) {
            t.exc = ExcState(PENDING | ((t.exc.0 & !PENDING) + base));
        }
        level.tags.push(t);
    }
    level
        .counts
        .push(u32::try_from(tags.len()).unwrap_or(u32::MAX));
    level.states.extend(states);
    Ok(())
}

/// Interns the pending states of the level buffer `level`, sorted by their entries, and gives
/// its tags the IDs.
///
/// # Errors
/// `TIM0512` when the table would hold more than `limit` states (`timing.exc_states`).
pub(crate) fn intern_states(
    tags: &mut TagTable,
    level: &mut LevelOut,
    limit: usize,
) -> Result<(), Diagnostic> {
    let mut fresh: Vec<Vec<Entry>> = Vec::new();
    for t in &level.tags {
        if is_pending(t.exc) {
            fresh.push(entries(tags, &level.states, t.exc).to_vec());
        }
    }
    if fresh.is_empty() {
        return Ok(());
    }
    fresh.sort_unstable();
    fresh.dedup();
    let total = tags.states().len() + fresh.len();
    if total > limit {
        return Err(Diagnostic::new(
            EXC_STATES_OVER,
            format!(
                "the timing exceptions need at least {total} exception states, more than \
                 `timing.exc_states` ({limit}) allows"
            ),
        ));
    }
    for e in fresh {
        tags.states_mut().intern(e);
    }
    let states = std::mem::take(&mut level.states);
    for t in &mut level.tags {
        if is_pending(t.exc) {
            t.exc = tags
                .states()
                .id_of(entries(tags, &states, t.exc))
                .unwrap_or(ExcState::NONE);
        }
    }
    Ok(())
}

/// The tag of a path at a vertex from the tag it has one arc before.
#[derive(Clone, Copy)]
pub struct Stepper<'a> {
    /// The resolved constraints with the exceptions.
    pub res: &'a Resolved,
    /// The tags, with their states.
    pub tags: &'a TagTable,
}

impl Stepper<'_> {
    /// The tag that `tag` becomes at vertex `v`: the same unless `v` moves its state on;
    /// `None` when that tag does not exist.
    #[must_use]
    pub fn at(&self, tag: TagId, v: usize, rf: Rf) -> Option<TagId> {
        let index = &self.res.exc_index;
        let vertex = u32::try_from(v).ok()?;
        if !index.is_through(vertex) {
            return Some(tag);
        }
        let old = self.tags.get(tag)?;
        let state = self.tags.states().get(old.exc)?;
        match index.step(&self.res.exceptions, state, vertex, rf) {
            None => Some(tag),
            Some(next) => {
                let exc = self.tags.states().id_of(&next)?;
                self.tags.id_of(&Tag { exc, ..old })
            }
        }
    }
}
