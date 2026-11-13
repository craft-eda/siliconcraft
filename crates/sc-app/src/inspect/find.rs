//! `design.find`: which objects, by kind and name. The engine of the selection. It reads the name
//! index of the view (`names.rs`), never the tables of the design.
//!
//! One function, [`walk`], walks a key range of the index. Its inputs are an `fst::Automaton`, the
//! work budget of the range and a [`Sink`] that takes the matches; nothing else reads the index
//! except the lookup of one whole name, which is one `get`. The automaton says what matches:
//! [`GlobDfa`] with no pattern (every name), or with the glob pattern as a DFA from
//! `regex-automata`, so the traversal is cut wherever no key can match any more. A literal
//! prefix therefore costs the keys under it (and only the key ranges that overlap it are walked).
//! A pattern that starts with `*` keeps every branch alive and walks the whole index; that is a
//! scan, bounded by the work budget (the keys and transitions visited), as the wildcard queries
//! of a term dictionary are. The budget is counted in one place, [`Counted`], which wraps
//! whatever automaton the mode gave.
//!
//! Parallel. The index has split keys (`Built::ranges`), so a kind is a list of key ranges of
//! about 16384 keys, and the ranges are walked in parallel, each with its own automaton state,
//! its own sink and a fixed share of the budget (the budget over the number of ranges of the
//! request). A range that is walked to its end visits the same keys at any thread count, so a
//! budget that is exceeded is exceeded at any thread count, and the answer does not depend on it:
//! - a page walks batches of 1, 2, 4, ... up to 64 ranges, takes the hits of a batch in key
//!   order and stops when the page is full (the first range alone for a selective prefix); at
//!   most 64 ranges times `limit + 1` hits are alive at once;
//! - a count sums the per-range counts;
//! - a fuzzy search keeps the best `limit` matches per range in a bounded heap and merges the heaps
//!   by (score, key), a total order, so the merge gives the same set in any order; memory is
//!   `limit` candidates per live task.
//!
//! The three ways to ask are `glob` (the default), `exact` (the text is one name, no wildcards)
//! and `fuzzy` (the text is typed to find: its characters in order, scored). They differ in the
//! automaton and the sink only: fuzzy runs a case-insensitive subsequence DFA (smart case) and
//! keeps the best matches scored by `nucleo-matcher`; when the budget cuts a range it answers what
//! it has and says so, where the other ways refuse. A name without a wildcard is one `get`.
//!
//! A cursor is the reference of the last item returned (`inst:u0`): the next page starts after it
//! in key order, so it stays valid while the design does not change. Objects that share a name
//! (a stored name that equals a path) are listed one after the other and never split by a page.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use fst::{Automaton, IntoStreamer, Streamer};
use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config as MatcherConfig, Matcher, Utf32Str};
use rayon::prelude::*;
use regex_automata::Input;
use regex_automata::dfa::Automaton as _;
use regex_automata::dfa::dense::{Config, DFA};
use regex_automata::util::syntax;
use sc_db::Design;
use sc_io::glob::{Pattern, push_regex_escaped};

use super::ctree;
use super::model::{KINDS, parse_ref, ref_text};
use super::names::{AMBIGUOUS, Built, kind_byte, kind_of_byte};
use super::{Error, ErrorKind, Kind, Limits, Page, invalid, page_limit, text};

/// The most memory the automaton of a name pattern may take, in bytes, while it is built and as a
/// result. A pattern above it is refused.
const DFA_LIMIT: usize = 16 << 20;

/// The most key ranges a batch of a page walks together.
const MAX_BATCH: usize = 64;

/// What `design.find` asks.
#[derive(Clone, Debug)]
pub struct FindQuery<'a> {
    /// How `name` is read.
    pub mode: Mode,
    /// The kinds to look in; none means all.
    pub kinds: &'a [Kind],
    /// The pattern of the full name (SDC `*` and `?`, `\` escapes); none matches every name.
    pub name: Option<&'a str>,
    /// The scope of a kind that lives in a record, not in the name index: `ctree:<tree>` for
    /// `ctree_node`. None for the kinds of the name index.
    pub under: Option<&'a str>,
    /// The reference of the last item of the previous page; none for the first page.
    pub after: Option<&'a str>,
    /// The most items in the page.
    pub limit: usize,
    /// Count the matches instead of listing them.
    pub count: bool,
    /// The most keys and transitions the request may visit.
    pub budget: u64,
}

/// How the name of a query is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// An SDC pattern: `*` and `?`, `\\` escapes.
    Glob,
    /// One name, no wildcard.
    Exact,
    /// Characters typed to find: in order, anywhere, scored.
    Fuzzy,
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
    /// With `fuzzy`: the score of the match.
    pub score: Option<u32>,
    /// With `fuzzy`: the indices (in characters, Unicode scalar values, not graphemes) of the characters of
    /// `name` that matched, ascending.
    pub positions: Vec<u32>,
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
    /// With `fuzzy`: the budget cut the walk, so a better match may be missing.
    pub cut: bool,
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
        Kind::Module | Kind::CtreeNode | Kind::Marker | Kind::HierNode => return None,
        Kind::Instance => d.insts.parent.get(id).raw(),
        Kind::Net => d.nets.parent.get(id).raw(),
        Kind::Pin => d.insts.parent.get(d.pins.inst.get(id).raw()).raw(),
        Kind::Port => d.ports.module.get(id).raw(),
    };
    Some(text(d, d.modules.name.get(m).raw(), limits))
}

/// A glob pattern as an automaton over the name part of a key; without a DFA every name matches.
struct GlobDfa<'a> {
    dfa: Option<&'a DFA<Vec<u32>>>,
}

impl Automaton for GlobDfa<'_> {
    type State = Option<regex_automata::util::primitives::StateID>;

    fn start(&self) -> Self::State {
        self.dfa.and_then(|dfa| {
            dfa.start_state_forward(&Input::new("").anchored(regex_automata::Anchored::Yes))
                .ok()
        })
    }

    fn is_match(&self, state: &Self::State) -> bool {
        match self.dfa {
            None => true,
            Some(dfa) => state.is_some_and(|s| dfa.is_match_state(dfa.next_eoi_state(s))),
        }
    }

    fn can_match(&self, state: &Self::State) -> bool {
        match self.dfa {
            None => true,
            Some(dfa) => state.is_some_and(|s| !dfa.is_dead_state(s) && !dfa.is_quit_state(s)),
        }
    }

    fn accept(&self, state: &Self::State, byte: u8) -> Self::State {
        match self.dfa {
            None => *state,
            Some(dfa) => state.map(|s| dfa.next_state(s, byte)),
        }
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
pub(super) trait Sink {
    /// One match: its kind, full key (the kind byte first) and row. `false` ends the walk.
    fn push(&mut self, kind: Kind, key: &[u8], row: u32) -> bool;
}

/// One match kept by a sink.
pub(super) type Hit = (Kind, u32, Vec<u8>);

/// The hits of a name-ordered answer: `want` of them, the other objects of the last key and the
/// first hit after them.
pub(super) struct PageSink {
    pub(super) hits: Vec<Hit>,
    pub(super) want: usize,
}

impl Sink for PageSink {
    fn push(&mut self, kind: Kind, key: &[u8], row: u32) -> bool {
        // The first key after the `want` hits is kept, to tell that there is more, and ends the
        // walk; the other objects of the key before it are all kept.
        let boundary = self.hits.len() >= self.want && self.hits.last().is_some_and(|h| h.2 != key);
        self.hits.push((kind, row, key.to_vec()));
        !boundary
    }
}

/// The number of matches.
pub(super) struct CountSink(pub(super) u64);

impl Sink for CountSink {
    fn push(&mut self, _: Kind, _: &[u8], _: u32) -> bool {
        self.0 += 1;
        true
    }
}

/// A scored candidate of the best-matches heap. The greatest is the worst: the lowest score, and
/// among equal scores the largest key, then the largest row.
struct Cand {
    score: u32,
    hit: Hit,
}

impl Ord for Cand {
    fn cmp(&self, o: &Self) -> Ordering {
        o.score
            .cmp(&self.score)
            .then_with(|| self.hit.2.cmp(&o.hit.2))
            .then_with(|| self.hit.1.cmp(&o.hit.1))
    }
}

impl PartialOrd for Cand {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl PartialEq for Cand {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}

impl Eq for Cand {}

/// Keeps the best `k` of `cands` in `heap`.
fn keep_best(heap: &mut BinaryHeap<Cand>, k: usize, cand: Cand) {
    if heap.len() < k {
        heap.push(cand);
    } else if heap.peek().is_some_and(|worst| cand < *worst) {
        heap.pop();
        heap.push(cand);
    }
}

/// The best `k` matches by score, kept in a bounded heap: memory is `k` candidates, whatever the
/// number of keys the walk offers.
struct TopK<'a> {
    k: usize,
    heap: BinaryHeap<Cand>,
    atom: &'a Atom,
    matcher: Matcher,
    buf: Vec<char>,
}

/// The text to score: the bytes of an ASCII name, else its characters (one per Unicode scalar
/// value, which is what the positions count and what the viewer highlights).
fn haystack<'a>(name: &'a str, buf: &'a mut Vec<char>) -> Utf32Str<'a> {
    if name.is_ascii() {
        Utf32Str::Ascii(name.as_bytes())
    } else {
        buf.clear();
        buf.extend(name.chars());
        Utf32Str::Unicode(buf)
    }
}

impl Sink for TopK<'_> {
    fn push(&mut self, kind: Kind, key: &[u8], row: u32) -> bool {
        let name = String::from_utf8_lossy(&key[1..]);
        let hay = haystack(&name, &mut self.buf);
        let Some(score) = self.atom.score(hay, &mut self.matcher) else {
            return true;
        };
        keep_best(
            &mut self.heap,
            self.k,
            Cand {
                score: u32::from(score),
                hit: (kind, row, key.to_vec()),
            },
        );
        true
    }
}

/// One key range of one kind: the unit of parallel work.
struct Job {
    kind: Kind,
    /// First key of the range.
    lo: Vec<u8>,
    /// First key after the range.
    hi: Vec<u8>,
    /// Start after this key instead of at `lo` (the cursor).
    from: Option<Vec<u8>>,
}

/// Walks the keys of `job` that `auto` matches, in key order, into `sink`. Every transition and
/// every key is counted against `budget`. Returns whether the budget cut the walk.
fn walk<A: Automaton>(index: &Built, job: &Job, auto: A, budget: u64, sink: &mut dyn Sink) -> bool {
    let visited = Cell::new(0u64);
    let over = Cell::new(false);
    let auto = Counted {
        inner: KindKeys {
            kind: kind_byte(job.kind),
            inner: auto,
        },
        visited: &visited,
        budget,
        over: &over,
    };
    let b = index.map().search(auto);
    let b = match &job.from {
        Some(f) => b.gt(f),
        None => b.ge(&job.lo),
    }
    .lt(&job.hi);
    let mut s = b.into_stream();
    while let Some((key, v)) = s.next() {
        visited.set(visited.get() + 1);
        if visited.get() > budget {
            over.set(true);
            break;
        }
        let one = [v];
        let vals: &[u64] = if v == AMBIGUOUS {
            index.dups_of(key)
        } else {
            &one
        };
        let mut more = true;
        for &val in vals {
            more &= sink.push(job.kind, key, u32::try_from(val & 0xFFFF_FFFF).unwrap_or(0));
        }
        if !more {
            break;
        }
    }
    over.get()
}

/// The DFA of a regular expression, anchored at both ends.
fn dfa_of(regex: &str) -> Result<DFA<Vec<u32>>, Error> {
    DFA::builder()
        .configure(
            Config::new()
                .start_kind(regex_automata::dfa::StartKind::Anchored)
                .dfa_size_limit(Some(DFA_LIMIT))
                .determinize_size_limit(Some(DFA_LIMIT)),
        )
        .syntax(syntax::Config::new().unicode(true).utf8(true))
        .build(regex)
        .map_err(|e| {
            if e.is_size_limit_exceeded() {
                invalid(&format!(
                    "the name pattern is too complex: its automaton needs more than {} MiB",
                    DFA_LIMIT >> 20
                ))
            } else {
                invalid(&format!("the name pattern is not valid: {e}"))
            }
        })
}

/// The regular expression of a fuzzy query: its characters in order with anything between. The
/// match ignores case unless the query has an upper-case letter (smart case, as in fzf). The
/// `Subsequence` automaton of `fst` is not used because it is case sensitive.
fn subsequence_regex(query: &str) -> String {
    let insensitive = !query.chars().any(char::is_uppercase);
    let mut out = String::from("(?s:.)*");
    for c in query.chars() {
        let lower: Vec<char> = c.to_lowercase().collect();
        let upper: Vec<char> = c.to_uppercase().collect();
        // The two cases of one character are a class, so the regex needs no case tables.
        if insensitive && lower.len() == 1 && upper.len() == 1 && lower != upper {
            out.push('[');
            out.push(lower[0]);
            out.push(upper[0]);
            out.push(']');
        } else {
            push_regex_escaped(&mut out, c);
        }
        out.push_str("(?s:.)*");
    }
    out
}

/// The text with its wildcards made plain.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if matches!(c, '*' | '?' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The smallest byte string above every string that starts with `prefix`; none when there is
/// no such string (the prefix is empty or all `0xFF`).
fn prefix_end(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut end = prefix.to_vec();
    while let Some(last) = end.pop() {
        if last < 0xFF {
            end.push(last + 1);
            return Some(end);
        }
    }
    None
}

/// The jobs of a request: the key ranges of the kinds asked for, cut to the literal prefix of
/// the pattern and to what follows the cursor.
fn jobs(
    index: &Built,
    kinds: &[Kind],
    prefix: &[u8],
    after: Option<&(usize, Vec<u8>)>,
) -> Vec<Job> {
    let mut out = Vec::new();
    for (ki, kind) in KINDS.into_iter().enumerate() {
        if !(kinds.is_empty() || kinds.contains(&kind)) {
            continue;
        }
        let cursor = match after {
            Some((ak, _)) if *ak > ki => continue,
            Some((ak, key)) if *ak == ki => Some(key),
            _ => None,
        };
        let kb = kind_byte(kind);
        let mut plo = vec![kb];
        plo.extend_from_slice(prefix);
        let phi = prefix_end(&plo).unwrap_or_else(|| vec![kb + 1]);
        for (lo, hi) in index.ranges(kind) {
            if hi <= plo || lo >= phi {
                continue;
            }
            let lo = lo.max(plo.clone());
            let hi = hi.min(phi.clone());
            let from = match cursor {
                Some(c) if *c >= hi => continue,
                Some(c) if *c >= lo => Some(c.clone()),
                _ => None,
            };
            out.push(Job { kind, lo, hi, from });
        }
    }
    out
}

/// The items of the hits, in the order given: one format for every way of asking.
fn items(d: &Design, hits: Vec<Hit>, limits: &Limits) -> Vec<Found> {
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
                score: None,
                positions: Vec::new(),
            }
        })
        .collect()
}

/// The page of `hits` (in key order, at least `limit + 1` of them when there is more) and its
/// cursor. The objects of one key are never split between pages.
fn page_of(d: &Design, mut hits: Vec<Hit>, limit: usize, limits: &Limits) -> FindOut {
    let mut n = limit.min(hits.len());
    while n > 0 && n < hits.len() && hits[n].2 == hits[n - 1].2 {
        n += 1;
    }
    let more = hits.len() > n;
    hits.truncate(n);
    let items = items(d, hits, limits);
    let next = if more {
        items.last().map(|f| f.reference.clone())
    } else {
        None
    };
    FindOut {
        page: Page { items, next: None },
        next,
        count: None,
        cut: false,
    }
}

fn budget_error(budget: u64) -> FindError {
    FindError::Budget(format!(
        "the request needs to visit more than {budget} keys and transitions"
    ))
}

/// The objects that match `q`.
///
/// # Errors
/// [`FindError::Invalid`] for a bad page size, an empty or too long text, a bad cursor, a cursor
/// or `count` with `fuzzy`, a pattern the automaton cannot take, or a whole name two objects
/// have; [`FindError::Budget`] when a `glob` or `exact` walk visits more than `q.budget`.
#[allow(
    clippy::too_many_lines,
    reason = "one function for the three ways to ask"
)]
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
    if q.kinds.contains(&Kind::CtreeNode) {
        return ctree_find(d, q, limit, limits);
    }
    if q.under.is_some() {
        return Err(
            invalid("`under` is the scope of `ctree_node`; the other kinds have none").into(),
        );
    }
    let text = match q.name {
        Some(n) if n.is_empty() || n.len() > limits.max_text => {
            return Err(invalid("the name is empty or too long").into());
        }
        other => other,
    };
    if q.mode == Mode::Fuzzy {
        if q.after.is_some() {
            return Err(invalid(
                "a fuzzy search has no cursor: it returns the best `limit` matches",
            )
            .into());
        }
        if q.count {
            return Err(invalid("a fuzzy search has no count: it returns the best matches").into());
        }
        if text.is_none() {
            return Err(invalid("a fuzzy search needs a name").into());
        }
    }
    let after: Option<(usize, Vec<u8>)> = match q.after {
        Some(a) => {
            let (k, n) = parse_ref(a)?;
            let mut key = vec![kind_byte(k)];
            key.extend_from_slice(n.as_bytes());
            Some((KINDS.iter().position(|x| *x == k).unwrap_or(0), key))
        }
        None => None,
    };
    // The mode gives the automaton and the sink; the walk is one function.
    let pattern = match (q.mode, text) {
        (Mode::Glob, Some(t)) => Some(Pattern::parse(t)),
        (Mode::Exact, Some(t)) => Some(Pattern::parse(&escaped(t))),
        _ => None,
    };
    if let Some(lit) = pattern.as_ref().and_then(Pattern::literal) {
        return lookup(d, index, q, limit, limits, &lit, after.as_ref());
    }
    let dfa = match (&pattern, q.mode, text) {
        (Some(p), _, _) => Some(dfa_of(&p.regex())?),
        (None, Mode::Fuzzy, Some(t)) => Some(dfa_of(&subsequence_regex(t))?),
        _ => None,
    };
    let prefix = pattern
        .as_ref()
        .map(Pattern::literal_prefix)
        .unwrap_or_default();
    let jobs = jobs(index, q.kinds, prefix.as_bytes(), after.as_ref());
    let share = q.budget.div_ceil(jobs.len().max(1) as u64).max(1);
    let auto = || GlobDfa { dfa: dfa.as_ref() };
    if q.mode == Mode::Fuzzy {
        return Ok(fuzzy(
            d,
            index,
            limit,
            limits,
            text.unwrap_or_default(),
            &jobs,
            share,
            dfa.as_ref(),
        ));
    }
    if q.count {
        let counts: Vec<(u64, bool)> = jobs
            .par_iter()
            .map(|j| {
                let mut s = CountSink(0);
                let over = walk(index, j, auto(), share, &mut s);
                (s.0, over)
            })
            .collect();
        if counts.iter().any(|c| c.1) {
            return Err(budget_error(q.budget));
        }
        return Ok(FindOut {
            page: Page {
                items: Vec::new(),
                next: None,
            },
            next: None,
            count: Some(counts.iter().map(|c| c.0).sum()),
            cut: false,
        });
    }
    // A page: batches of ranges, taken in key order, until the page is full.
    let want = limit + 1;
    let mut hits: Vec<Hit> = Vec::new();
    let (mut at, mut round) = (0usize, 0u32);
    while at < jobs.len() && hits.len() < want {
        let size = (1usize << round.min(6)).min(MAX_BATCH).min(jobs.len() - at);
        let outs: Vec<(Vec<Hit>, bool)> = jobs[at..at + size]
            .par_iter()
            .map(|j| {
                let mut s = PageSink {
                    hits: Vec::new(),
                    want,
                };
                let over = walk(index, j, auto(), share, &mut s);
                (s.hits, over)
            })
            .collect();
        for (h, over) in outs {
            if over {
                return Err(budget_error(q.budget));
            }
            hits.extend(h);
            if hits.len() >= want {
                break;
            }
        }
        at += size;
        round += 1;
    }
    Ok(page_of(d, hits, limit, limits))
}

#[allow(
    clippy::many_single_char_names,
    reason = "short names of a long function"
)]
/// The nodes of one clock tree, the second source of the walk: a slice of the record order, into
/// the same page logic as the name index. The cost is the page.
fn ctree_find(
    d: &Design,
    q: &FindQuery<'_>,
    limit: usize,
    limits: &Limits,
) -> Result<FindOut, FindError> {
    let bad = |m: &str| FindError::Invalid(invalid(m));
    if q.kinds.len() != 1 {
        return Err(bad(
            "`ctree_node` cannot be asked with other kinds: it has its own order, the record order",
        ));
    }
    if q.name.is_some() || q.mode != Mode::Glob {
        return Err(bad(
            "`ctree_node` has no name pattern: page a tree with `under` and `after`",
        ));
    }
    let Some(under) = q.under else {
        return Err(bad("`ctree_node` needs `under`: `ctree:<tree>`"));
    };
    let tree_of_ref = |r: &str, what: &str| -> Result<(u32, Option<u32>), FindError> {
        let (kind, name) = parse_ref(r)?;
        if kind != Kind::CtreeNode {
            return Err(bad(&format!(
                "`{what}` is a `ctree:` reference for `ctree_node`"
            )));
        }
        Ok(ctree::parse(name)?)
    };
    let (tree, node) = tree_of_ref(under, "under")?;
    if node.is_some() {
        return Err(bad("`under` is a tree, `ctree:<tree>`, not a node"));
    }
    let from = match q.after {
        None => 0,
        Some(a) => match tree_of_ref(a, "after")? {
            (t, Some(n)) if t == tree => n.saturating_add(1),
            _ => return Err(bad("`after` is a node of the tree of `under`")),
        },
    };
    let walk = ctree::Walk {
        tree,
        from,
        budget: q.budget,
    };
    if q.count {
        let mut sink = CountSink(0);
        if ctree::walk(d, &walk, &mut sink)? {
            return Err(budget_error(q.budget));
        }
        return Ok(FindOut {
            page: Page {
                items: Vec::new(),
                next: None,
            },
            next: None,
            count: Some(sink.0),
            cut: false,
        });
    }
    let mut sink = PageSink {
        hits: Vec::new(),
        want: limit + 1,
    };
    if ctree::walk(d, &walk, &mut sink)? {
        return Err(budget_error(q.budget));
    }
    let hits = sink.hits;
    Ok(page_of(d, hits, limit, limits))
}

/// A name without a wildcard: one `get` per kind.
fn lookup(
    d: &Design,
    index: &Built,
    q: &FindQuery<'_>,
    limit: usize,
    limits: &Limits,
    name: &str,
    after: Option<&(usize, Vec<u8>)>,
) -> Result<FindOut, FindError> {
    let mut hits: Vec<Hit> = Vec::new();
    for (ki, kind) in KINDS.into_iter().enumerate() {
        if !(q.kinds.is_empty() || q.kinds.contains(&kind)) {
            continue;
        }
        let mut key = vec![kind_byte(kind)];
        key.extend_from_slice(name.as_bytes());
        match after {
            Some((ak, _)) if *ak > ki => continue,
            Some((ak, c)) if *ak == ki && *c >= key => continue,
            _ => {}
        }
        match index.map().get(&key) {
            None => {}
            Some(AMBIGUOUS) => {
                return Err(Error {
                    kind: ErrorKind::Ambiguous,
                    message: format!(
                        "two objects have the name `{}`; give `kind` and `id`",
                        super::cut(name, limits.max_text)
                    ),
                }
                .into());
            }
            Some(v) => hits.push((kind, u32::try_from(v & 0xFFFF_FFFF).unwrap_or(0), key)),
        }
    }
    if q.count {
        return Ok(FindOut {
            page: Page {
                items: Vec::new(),
                next: None,
            },
            next: None,
            count: Some(hits.len() as u64),
            cut: false,
        });
    }
    Ok(page_of(d, hits, limit, limits))
}

/// The best `limit` matches of the fuzzy text: per range a bounded heap, merged by (score, key).
#[allow(clippy::too_many_arguments, reason = "the inputs of one request")]
#[allow(
    clippy::disallowed_methods,
    reason = "the merge keeps the best `limit` by a total order (score, key, row), so it is associative and commutative and the result does not depend on the thread count"
)]
fn fuzzy(
    d: &Design,
    index: &Built,
    limit: usize,
    limits: &Limits,
    text: &str,
    jobs: &[Job],
    share: u64,
    dfa: Option<&DFA<Vec<u32>>>,
) -> FindOut {
    let atom = Atom::new(
        text,
        CaseMatching::Smart,
        Normalization::Never,
        AtomKind::Fuzzy,
        true,
    );
    let (heap, cut) = jobs
        .par_iter()
        .map(|j| {
            let mut top = TopK {
                k: limit,
                heap: BinaryHeap::new(),
                atom: &atom,
                matcher: Matcher::new(MatcherConfig::DEFAULT.match_paths()),
                buf: Vec::new(),
            };
            let over = walk(index, j, GlobDfa { dfa }, share, &mut top);
            (top.heap, over)
        })
        .reduce(
            || (BinaryHeap::new(), false),
            |(mut a, ca), (b, cb)| {
                for c in b {
                    keep_best(&mut a, limit, c);
                }
                (a, ca || cb)
            },
        );
    // Best first: score descending, then key.
    let mut best: Vec<Cand> = heap.into_vec();
    best.sort();
    let mut matcher = Matcher::new(MatcherConfig::DEFAULT.match_paths());
    let mut buf = Vec::new();
    let mut found = Vec::with_capacity(best.len());
    for c in best {
        let full = String::from_utf8_lossy(&c.hit.2[1..]).into_owned();
        let mut f = items(d, vec![c.hit], limits).remove(0);
        let hay = haystack(&full, &mut buf);
        let mut pos = Vec::new();
        atom.indices(hay, &mut matcher, &mut pos);
        pos.sort_unstable();
        pos.dedup();
        // The name of the item may be cut; positions are those of the same text.
        let shown = u32::try_from(f.name.chars().count()).unwrap_or(u32::MAX);
        pos.retain(|p| *p < shown);
        f.score = Some(c.score);
        f.positions = pos;
        found.push(f);
    }
    FindOut {
        page: Page {
            items: found,
            next: None,
        },
        next: None,
        count: None,
        cut,
    }
}
