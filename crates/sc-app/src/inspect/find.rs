//! `design.find`: which objects, by kind and name. The engine of the selection. It reads the name
//! index of the view (`names.rs`), never the tables of the design.
//!
//! One function, [`walk`], walks the index. Its inputs are an `fst::Automaton`, the work budget and
//! a [`Sink`] that takes the matches; nothing else reads the index. The automaton says what
//! matches: `AlwaysMatch` (no pattern), `Str` (a name without a wildcard: the walk follows one
//! path), or [`GlobDfa`] (a name with wildcards: the glob pattern as a DFA from `regex-automata`,
//! so the traversal is cut wherever no key can match any more). A literal prefix therefore costs
//! the keys under it. A pattern that starts with `*` keeps every branch alive and walks the whole
//! index; that is a scan, bounded by the work budget (the keys and transitions visited), as the
//! wildcard queries of a term dictionary are. The budget is counted in one place, [`Counted`],
//! which wraps whatever automaton the mode gave, and [`walk`] reports a cut.
//!
//! A cursor is the reference of the last item returned (`inst:u0`): the next page starts after it
//! in key order, so it stays valid while the design does not change. Memory: the page.

use std::cell::Cell;

use fst::automaton::{AlwaysMatch, Str};
use fst::{Automaton, IntoStreamer, Streamer};
use regex_automata::Input;
use regex_automata::dfa::Automaton as _;
use regex_automata::dfa::dense::{Config, DFA};
use regex_automata::util::syntax;
use sc_db::Design;
use sc_io::glob::Pattern;

use super::model::{KINDS, parse_ref, ref_text};
use super::names::{AMBIGUOUS, Built, kind_byte, kind_of_byte};
use super::{Error, Kind, Limits, Page, invalid, page_limit, text};

/// What `design.find` asks.
#[derive(Clone, Debug)]
pub struct FindQuery<'a> {
    /// The kinds to look in; none means all.
    pub kinds: &'a [Kind],
    /// The pattern of the full name (SDC `*` and `?`, `\` escapes); none matches every name.
    pub name: Option<&'a str>,
    /// The reference of the last item of the previous page; none for the first page.
    pub after: Option<&'a str>,
    /// The most items in the page.
    pub limit: usize,
    /// Count the matches instead of listing them.
    pub count: bool,
    /// The most keys and transitions the request may visit.
    pub budget: u64,
}

/// One object found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Its kind.
    pub kind: Kind,
    /// Its row.
    pub id: u32,
    /// Its full name.
    pub name: String,
    /// Its reference.
    pub reference: String,
    /// The module that holds an instance, a net or a port; for a pin the module of its instance.
    pub module: Option<String>,
}

/// The answer: a page and the cursor of the next, or with `count` the number of matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindOut {
    /// The page; empty with `count`.
    pub page: Page<Found>,
    /// The reference to pass as `after` for the next page; `None` after the last.
    pub next: Option<String>,
    /// The number of matches, with `count`.
    pub count: Option<u64>,
}

/// Why a request was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindError {
    /// A bad parameter, a bad cursor, or an ambiguous name.
    Invalid(Error),
    /// The scan needs more work than the budget.
    Budget(String),
}

impl From<Error> for FindError {
    fn from(e: Error) -> Self {
        FindError::Invalid(e)
    }
}

/// The module name of an object for the item, when it has one.
fn module_of(d: &Design, kind: Kind, id: u32, limits: &Limits) -> Option<String> {
    let m = match kind {
        Kind::Module => return None,
        Kind::Instance => d.insts.parent.get(id).raw(),
        Kind::Net => d.nets.parent.get(id).raw(),
        Kind::Pin => d.insts.parent.get(d.pins.inst.get(id).raw()).raw(),
        Kind::Port => d.ports.module.get(id).raw(),
    };
    Some(text(d, d.modules.name.get(m).raw(), limits))
}

/// A glob pattern as an automaton over the name part of a key.
struct GlobDfa<'a> {
    dfa: &'a DFA<Vec<u32>>,
}

impl Automaton for GlobDfa<'_> {
    type State = Option<regex_automata::util::primitives::StateID>;

    fn start(&self) -> Self::State {
        self.dfa
            .start_state_forward(&Input::new("").anchored(regex_automata::Anchored::Yes))
            .ok()
    }

    fn is_match(&self, state: &Self::State) -> bool {
        state.is_some_and(|s| self.dfa.is_match_state(self.dfa.next_eoi_state(s)))
    }

    fn can_match(&self, state: &Self::State) -> bool {
        state.is_some_and(|s| !self.dfa.is_dead_state(s) && !self.dfa.is_quit_state(s))
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        state.map(|s| self.dfa.next_state(s, byte))
    }
}

/// The automaton of one kind: the key starts with the kind byte, then the name part is the
/// inner automaton's.
struct KindKeys<A> {
    kind: u8,
    inner: A,
}

/// Where a key is in [`KindKeys`].
#[derive(Clone)]
enum KeyState<S> {
    Start,
    Dead,
    Name(S),
}

impl<A: Automaton> Automaton for KindKeys<A> {
    type State = KeyState<A::State>;

    fn start(&self) -> Self::State {
        KeyState::Start
    }

    fn is_match(&self, state: &Self::State) -> bool {
        matches!(state, KeyState::Name(s) if self.inner.is_match(s))
    }

    fn can_match(&self, state: &Self::State) -> bool {
        match state {
            KeyState::Start => true,
            KeyState::Dead => false,
            KeyState::Name(s) => self.inner.can_match(s),
        }
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        match state {
            KeyState::Start if byte == self.kind => KeyState::Name(self.inner.start()),
            KeyState::Name(s) => KeyState::Name(self.inner.accept(s, byte)),
            _ => KeyState::Dead,
        }
    }
}

/// Counts the transitions of the automaton it wraps. Past the budget no state can match, which
/// ends the traversal, and `over` says it happened.
struct Counted<'a, A> {
    inner: A,
    visited: &'a Cell<u64>,
    budget: u64,
    over: &'a Cell<bool>,
}

impl<A: Automaton> Automaton for Counted<'_, A> {
    type State = Option<A::State>;

    fn start(&self) -> Self::State {
        Some(self.inner.start())
    }

    fn is_match(&self, state: &Self::State) -> bool {
        state.as_ref().is_some_and(|s| self.inner.is_match(s))
    }

    fn can_match(&self, state: &Self::State) -> bool {
        state.as_ref().is_some_and(|s| self.inner.can_match(s))
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        let n = self.visited.get() + 1;
        self.visited.set(n);
        if n > self.budget {
            self.over.set(true);
            return None;
        }
        state.as_ref().map(|s| self.inner.accept(s, byte))
    }
}

/// What takes the matches of a walk, in key order.
pub trait Sink {
    /// One match: its kind, full key (the kind byte first) and row. `false` ends the walk.
    fn push(&mut self, kind: Kind, key: &[u8], row: u32) -> bool;
}

/// The page of a name-ordered answer, or its count.
struct PageSink {
    hits: Vec<(Kind, u32, Vec<u8>)>,
    total: u64,
    count: bool,
    want: usize,
}

impl Sink for PageSink {
    fn push(&mut self, kind: Kind, key: &[u8], row: u32) -> bool {
        self.total += 1;
        if !self.count {
            self.hits.push((kind, row, key.to_vec()));
        }
        self.count || self.hits.len() < self.want
    }
}

/// Walks the keys of `kind` that `auto` matches, in key order from after `from`, into `sink`.
/// Every transition is counted against `budget`.
///
/// # Errors
/// [`FindError::Budget`] when the walk needs more than `budget` transitions and keys.
fn walk<A: Automaton>(
    index: &Built,
    kind: Kind,
    from: Option<&[u8]>,
    auto: A,
    budget: u64,
    visited: &Cell<u64>,
    sink: &mut dyn Sink,
) -> Result<(), FindError> {
    let over = Cell::new(false);
    let kb = kind_byte(kind);
    let auto = Counted {
        inner: KindKeys {
            kind: kb,
            inner: auto,
        },
        visited,
        budget,
        over: &over,
    };
    let (lo, hi) = (vec![kb], vec![kb + 1]);
    let b = index.map().search(auto);
    let b = match from {
        Some(f) => b.gt(f).lt(&hi),
        None => b.ge(&lo).lt(&hi),
    };
    let mut s = b.into_stream();
    while let Some((key, v)) = s.next() {
        visited.set(visited.get() + 1);
        if visited.get() > budget {
            over.set(true);
            break;
        }
        if v == AMBIGUOUS {
            return Err(Error {
                kind: super::ErrorKind::Ambiguous,
                message: "two objects have this name; give `kind` and `id`".to_owned(),
            }
            .into());
        }
        if !sink.push(kind, key, u32::try_from(v & 0xFFFF_FFFF).unwrap_or(0)) {
            break;
        }
    }
    if over.get() {
        return Err(FindError::Budget(format!(
            "the request needs to visit more than {budget} keys and transitions"
        )));
    }
    Ok(())
}

/// The DFA of the name pattern, anchored at both ends.
fn dfa_of(pattern: &Pattern) -> Result<DFA<Vec<u32>>, Error> {
    DFA::builder()
        .configure(Config::new().start_kind(regex_automata::dfa::StartKind::Anchored))
        .syntax(syntax::Config::new().unicode(true).utf8(true))
        .build(&pattern.regex())
        .map_err(|_| invalid("the name pattern is too large"))
}

/// The items of the hits, in key order: one format for every way of asking.
fn items(d: &Design, hits: Vec<(Kind, u32, Vec<u8>)>, limits: &Limits) -> Vec<Found> {
    hits.into_iter()
        .map(|(kind, id, key)| {
            let name = String::from_utf8_lossy(&key[1..]).into_owned();
            debug_assert_eq!(kind_of_byte(key[0]), Some(kind));
            Found {
                kind,
                id,
                reference: ref_text(kind, &name),
                module: module_of(d, kind, id, limits),
                name: super::cut(&name, limits.max_text).to_owned(),
            }
        })
        .collect()
}

/// The objects that match `q`.
///
/// # Errors
/// [`FindError::Invalid`] for a bad page size, an empty or too long pattern, a bad cursor, or a
/// name two objects have; [`FindError::Budget`] when the walk visits more than `q.budget`.
#[allow(
    clippy::many_single_char_names,
    reason = "short names of a long function"
)]
pub fn find(
    d: &Design,
    index: &Built,
    q: &FindQuery<'_>,
    limits: &Limits,
) -> Result<FindOut, FindError> {
    let limit = page_limit(q.limit, limits)?;
    let pattern = match q.name {
        Some(n) if n.is_empty() || n.len() > limits.max_text => {
            return Err(invalid("the name pattern is empty or too long").into());
        }
        Some(n) => Some(Pattern::parse(n)),
        None => None,
    };
    let after: Option<(usize, Vec<u8>)> = match q.after {
        Some(a) => {
            let (k, n) = parse_ref(a)?;
            let mut key = vec![kind_byte(k)];
            key.extend_from_slice(n.as_bytes());
            Some((KINDS.iter().position(|x| *x == k).unwrap_or(0), key))
        }
        None => None,
    };
    let literal = pattern.as_ref().and_then(Pattern::literal);
    let dfa = match (&pattern, &literal) {
        (Some(p), None) => Some(dfa_of(p)?),
        _ => None,
    };
    let want = if q.count { usize::MAX } else { limit + 1 };
    let mut sink = PageSink {
        hits: Vec::new(),
        total: 0,
        count: q.count,
        want,
    };
    let visited = Cell::new(0u64);
    for (ki, kind) in KINDS.into_iter().enumerate() {
        if !(q.kinds.is_empty() || q.kinds.contains(&kind)) || sink.hits.len() >= want {
            continue;
        }
        let from = match &after {
            Some((ak, _)) if *ak > ki => continue,
            Some((ak, key)) if *ak == ki => Some(key.as_slice()),
            _ => None,
        };
        // The mode gives the automaton; the walk, the budget and the sink are the same.
        match (&literal, &dfa) {
            (Some(lit), _) => walk(
                index,
                kind,
                from,
                Str::new(lit),
                q.budget,
                &visited,
                &mut sink,
            )?,
            (None, Some(dfa)) => walk(
                index,
                kind,
                from,
                GlobDfa { dfa },
                q.budget,
                &visited,
                &mut sink,
            )?,
            (None, None) => walk(
                index,
                kind,
                from,
                AlwaysMatch,
                q.budget,
                &visited,
                &mut sink,
            )?,
        }
    }
    if q.count {
        return Ok(FindOut {
            page: Page {
                items: Vec::new(),
                next: None,
            },
            next: None,
            count: Some(sink.total),
        });
    }
    let more = sink.hits.len() > limit;
    sink.hits.truncate(limit);
    let items = items(d, sink.hits, limits);
    let next = if more {
        items.last().map(|f| f.reference.clone())
    } else {
        None
    };
    Ok(FindOut {
        page: Page { items, next: None },
        next,
        count: None,
    })
}
