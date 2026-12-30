//! The `SPECIALNETS` section of a large file is read on a thread of its own while the reader
//! goes on with the rest of the file.
//!
//! In a large design that section holds the wiring of the supplies, a large part of the
//! text. A scan finds the line that starts the section and the line that ends it; a second
//! reader reads the header statements and that one section; the first reader goes on after
//! the section when it comes to it. The results of the second reader go in where the first
//! went past, so the model and the diagnostics are those that one reader gives. When
//! anything does not fit (the section is not where the scan put it, a header statement
//! comes after the first section, a syntax error), one reader reads the file again.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};

use super::wiring::PartRead;
use super::{Folds, Met, Reader, Tally, Tok};
use crate::model::{Components, Def};
use crate::{ReadResult, Spanned, Version};

/// The threads that number the names of the wiring of the nets again.
const RENUMBER_THREADS: usize = 8;

/// Text below this length is read by one reader.
pub(super) const MIN_LEN: usize = 256 << 20;

/// How much text a scan looks at before it gives that text back.
const SCAN_STEP: usize = 64 << 20;

/// The words that start the sections that a header ends before.
const SECTIONS: [&str; 4] = ["COMPONENTS", "PINS", "NETS", "SPECIALNETS"];

/// Gives text back ([`super::read_released`]).
pub(super) type Release<'a> = &'a (dyn Fn(Range<usize>) + Sync);

/// What the reading of a section takes from the statements before it: the checked version,
/// whether one was given, the divider and bus bit characters, and the units.
type Header = (
    Option<Spanned<Version>>,
    bool,
    Option<char>,
    Option<(char, char)>,
    Option<Spanned<u32>>,
);

/// Where the scan put the section: the start of `SPECIALNETS` and the end of the
/// `END SPECIALNETS` after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cut {
    at: usize,
    to: usize,
}

/// What the first reader knows of the section.
pub(super) struct Jump {
    cuts: mpsc::Receiver<Option<Cut>>,
    /// The cut the scan sent, once asked for.
    cut: Option<Cut>,
    asked: bool,
    taken: Option<Taken>,
}

/// The state of the first reader where it went past the section.
struct Taken {
    cut: Cut,
    diags: usize,
    names: usize,
    header: Header,
}

/// The section as the second reader read it, and where the reader stopped.
struct Part<'a> {
    reader: Reader<'a>,
    end: Option<usize>,
}

/// How a file was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Split {
    /// By one reader.
    One,
    /// With the section on a thread of its own.
    Two,
    /// By two readers whose results did not fit, and again by one.
    Again,
}

/// Reads `src`, the `SPECIALNETS` section on a thread of its own when the text is `min`
/// bytes or more, leaving the items of `NETS` for later ([`super::stream`]). The result is
/// that of one reader.
pub(super) fn read<'a>(
    src: &'a [u8],
    file: &'a str,
    step: usize,
    release: Option<Release<'a>>,
    min: usize,
) -> (ReadResult<Def>, Met, Split) {
    let (r, halted, split) = start(src, file, step, release, min, None);
    let (result, met) = super::stream::collect(r, halted, file);
    (result, met, split)
}

/// The reader of `src` after it has read the file but the items of `NETS`, whether it stopped
/// at a syntax error, and how the file was read. The special wiring of a large net goes to a
/// file in `scratch`.
#[expect(
    clippy::disallowed_methods,
    reason = "the results are joined and taken in, in a fixed order"
)]
pub(super) fn start<'a>(
    src: &'a [u8],
    file: &'a str,
    step: usize,
    release: Option<Release<'a>>,
    min: usize,
    scratch: Option<&'a std::path::Path>,
) -> (Reader<'a>, bool, Split) {
    let one = || {
        let mut r = Reader::new(src, file);
        r.scratch = scratch;
        r.release = release;
        r.step = step;
        r.defer_nets = true;
        r.parts_min = min;
        let halted = r.run().is_err();
        (r, halted)
    };
    if src.len() < min {
        let (r, halted) = one();
        return (r, halted, Split::One);
    }
    let unwanted = AtomicBool::new(false);
    // The end of the section, once the scan has found it.
    let end = AtomicUsize::new(usize::MAX);
    let read = std::thread::scope(|s| {
        let unwanted = &unwanted;
        let found = &end;
        let (to_main, cuts) = mpsc::channel();
        let (to_part, starts) = mpsc::channel();
        s.spawn(move || {
            let at = line_with(src, 0, b"SPECIALNETS", release, unwanted);
            let _ = to_part.send(at);
            let end = b"END SPECIALNETS";
            let cut = at.and_then(|at| {
                let to = line_with(src, at, end, release, unwanted)? + end.len();
                found.store(to, Ordering::Relaxed);
                Some(Cut { at, to })
            });
            let _ = to_main.send(cut);
        });
        let part = s.spawn(move || {
            section(
                src,
                file,
                (step, scratch),
                release,
                &starts,
                (unwanted, found),
            )
        });
        let mut r = Reader::new(src, file);
        r.scratch = scratch;
        r.release = release;
        r.step = step;
        r.defer_nets = true;
        r.parts_min = min;
        r.jump = Some(Jump {
            cuts,
            cut: None,
            asked: false,
            taken: None,
        });
        let halted = r.run().is_err();
        let taken = r.jump.take().and_then(|j| j.taken);
        if halted || taken.is_none() {
            unwanted.store(true, Ordering::Relaxed);
        }
        let part = part.join().ok().flatten();
        match (taken, part) {
            // The first reader read it all.
            (None, _) => Some((r, halted, Split::One)),
            (Some(taken), Some(part)) if !halted => {
                r.absorb(part, &taken).then_some((r, false, Split::Two))
            }
            _ => None,
        }
    });
    if let Some((r, halted, split)) = read {
        return (r, halted, split);
    }
    let (r, halted) = one();
    (r, halted, Split::Again)
}

/// The start of the first line from `from` that is `word` and a blank. The text is given
/// back as the scan goes.
pub(super) fn line_with(
    src: &[u8],
    from: usize,
    word: &[u8],
    release: Option<Release<'_>>,
    unwanted: &AtomicBool,
) -> Option<usize> {
    let needle: Vec<u8> = [b"\n".as_slice(), word].concat();
    let finder = memchr::memmem::Finder::new(&needle);
    let mut at = from;
    while at < src.len() && !unwanted.load(Ordering::Relaxed) {
        let end = at.saturating_add(SCAN_STEP).min(src.len());
        let hay = src.get(at..end.saturating_add(needle.len()).min(src.len()))?;
        let found = finder.find_iter(hay).map(|p| at + p).find(|&p| {
            p < end
                && src
                    .get(p + needle.len())
                    .is_none_or(u8::is_ascii_whitespace)
        });
        if let Some(release) = release {
            // Up to the line found: the text after it is not read yet.
            release(at..found.map_or(end, |p| p + 1));
        }
        if let Some(p) = found {
            return Some(p + 1);
        }
        at = end;
    }
    None
}

/// The second reader: the header statements, then the section at the start that the scan
/// sends, with the wiring of its nets read ahead on threads of their own ([`Ahead`]).
#[expect(
    clippy::disallowed_methods,
    reason = "the parts are taken in, in the order of the text"
)]
fn section<'a>(
    src: &'a [u8],
    file: &'a str,
    (step, scratch): (usize, Option<&'a std::path::Path>),
    release: Option<Release<'a>>,
    starts: &mpsc::Receiver<Option<usize>>,
    (unwanted, end): (&'a AtomicBool, &'a AtomicUsize),
) -> Option<Part<'a>> {
    let mut r = Reader::new(src, file);
    let first = loop {
        let t = r.peek().ok()??;
        if SECTIONS.iter().any(|w| r.word_is(t, w)) {
            break t;
        }
        let k = r.next().ok()??;
        r.top(k).ok()?;
        if r.done {
            return None;
        }
    };
    let at = starts.recv().ok()??;
    if first.start > at || !r.wire_names.list().is_empty() {
        return None;
    }
    // Only the section is taken in: what the header gave is the first reader's.
    r.diags.clear();
    r.tally = Tally::new();
    r.folds = Folds::default();
    r.met.clear();
    r.sections.clear();
    r.special.clear();
    r.sc.seek(at);
    r.release = release;
    r.released = at;
    r.step = step;
    r.scratch = scratch;
    r.stop = Some(unwanted);
    let k: Tok = r.next().ok()??;
    if k.start != at || !r.word_is(k, "SPECIALNETS") {
        return None;
    }
    let ahead = Arc::new(Ahead::new(&r, at, end));
    let read = std::thread::scope(|s| {
        // The threads end when the reader is done, or fails.
        let _done = Done(&ahead);
        for _ in 0..AHEAD_THREADS {
            let ahead = Arc::clone(&ahead);
            s.spawn(move || ahead.work());
        }
        r.ahead = Some(Taker {
            pool: Arc::clone(&ahead),
            next: 0,
        });
        let read = r.top(k);
        r.ahead = None;
        read
    });
    read.ok()?;
    let end = r.sc.rest();
    Some(Part { reader: r, end })
}

/// The text of the wiring of special nets that a thread of [`Ahead`] reads at a time.
const AHEAD_TEXT: usize = if cfg!(test) { 40 } else { 16 << 20 };

/// The threads of [`Ahead`].
const AHEAD_THREADS: usize = if cfg!(test) { 3 } else { 16 };

/// How many parts after the one the reader comes to next [`Ahead`] reads at most.
const AHEAD_PARTS: usize = 4 * AHEAD_THREADS;

/// Threads that read the wiring of the special nets of the section in parts, ahead of the
/// reader of the section: the wiring of one supply net can be most of a file. A part goes
/// from the start of a line with `NEW` to the next part. The reader takes a part in when it
/// comes to its `NEW` in the state the part was read from; otherwise it reads that text
/// itself. So the result is that of one reader.
pub(super) struct Ahead<'a> {
    src: &'a [u8],
    file: &'a str,
    /// The start of the section.
    from: usize,
    /// The end of the section, once known: the parts after are not read.
    end: &'a AtomicUsize,
    header: Header,
    /// The names of the wiring as the reader has numbered them so far: a part that numbers
    /// them as those do is taken in as it is.
    names: Mutex<crate::WireNames>,
    parts: Mutex<Parts<'a>>,
    changed: Condvar,
}

/// The parts of [`Ahead`].
struct Parts<'a> {
    /// The next part a thread reads.
    next: usize,
    /// The part the reader comes to next: those before are not wanted.
    wanted: usize,
    /// The parts read and still wanted: the start of each, `None` without a line with `NEW`,
    /// and what was read, `None` when it cannot be taken in.
    read: BTreeMap<usize, (Option<usize>, Option<PartRead<'a>>)>,
    /// Set once no part is wanted any more.
    done: bool,
}

/// Where the reader of the section is in the parts of [`Ahead`].
pub(super) struct Taker<'a> {
    pool: Arc<Ahead<'a>>,
    /// The part the reader comes to next.
    next: usize,
}

/// Ends the threads of [`Ahead`] when dropped.
struct Done<'p, 'a>(&'p Ahead<'a>);

impl Drop for Done<'_, '_> {
    fn drop(&mut self) {
        lock(&self.0.parts).done = true;
        self.0.changed.notify_all();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<'a> Ahead<'a> {
    fn new(r: &Reader<'a>, from: usize, end: &'a AtomicUsize) -> Self {
        Self {
            src: r.src,
            file: r.file,
            from,
            end,
            header: r.header(),
            names: Mutex::new(r.wire_names.clone()),
            parts: Mutex::new(Parts {
                next: 0,
                wanted: 0,
                read: BTreeMap::new(),
                done: false,
            }),
            changed: Condvar::new(),
        }
    }

    /// Where the text of part `i` begins; `None` past the end of the text.
    fn base(&self, i: usize) -> Option<usize> {
        let at = self.from.checked_add(i.checked_mul(AHEAD_TEXT)?)?;
        (at < self.src.len()).then_some(at)
    }

    /// The start of part `i`: the first line in its text with `NEW`, else the first with `(`.
    fn line(&self, i: usize) -> Option<usize> {
        let base = self.base(i)?;
        line_starting(self.src, base, AHEAD_TEXT, b"NEW")
            .or_else(|| line_starting(self.src, base, AHEAD_TEXT, b"("))
    }

    /// Reads part `i` from its start: wiring from a `NEW` up to the first `NEW` in the text of
    /// the next part or after, connections from a `(` up to the start of the next part.
    fn read(&self, i: usize) -> (Option<usize>, Option<PartRead<'a>>) {
        let Some(base) = self.base(i) else {
            return (None, None);
        };
        if base >= self.end.load(Ordering::Relaxed) {
            return (None, None);
        }
        let Some(start) = self.line(i) else {
            return (None, None);
        };
        let part = if self.src.get(start) == Some(&b'N') {
            let limit = base.saturating_add(AHEAD_TEXT);
            super::wiring::read_wiring(self.reader(), start, limit)
                .map(|p| PartRead::Wiring(Box::new(p)))
        } else {
            self.line(i + 1)
                .and_then(|next| super::wiring::read_head(self.reader(), start, next))
                .map(|p| PartRead::Head(Box::new(p)))
        };
        (Some(start), part)
    }

    /// The start of part `i` once it is read; `None` without a line with `NEW`, or when no
    /// part is read any more.
    fn start(&self, i: usize) -> Option<usize> {
        let mut p = lock(&self.parts);
        loop {
            if let Some((start, _)) = p.read.get(&i) {
                return *start;
            }
            if p.done {
                return None;
            }
            p = self.changed.wait(p).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// A reader with the header of the section and the names numbered so far.
    fn reader(&self) -> Reader<'a> {
        let mut r = Reader::new(self.src, self.file);
        let (checked, version_seen, divider, busbits, dbu) = self.header.clone();
        r.checked = checked;
        r.version_seen = version_seen;
        r.divider = divider;
        r.busbits = busbits;
        r.dbu = dbu;
        r.wire_names = lock(&self.names).clone();
        r
    }

    /// Reads the parts in turn, as far ahead of the reader as it may, until none is wanted.
    fn work(&self) {
        // A thread that fails ends the others: the reader reads the rest itself.
        let _done = Done(self);
        loop {
            let i = {
                let mut p = lock(&self.parts);
                loop {
                    if p.done {
                        return;
                    }
                    p.next = p.next.max(p.wanted);
                    if p.next < p.wanted + AHEAD_PARTS {
                        break;
                    }
                    p = self.changed.wait(p).unwrap_or_else(PoisonError::into_inner);
                }
                p.next += 1;
                p.next - 1
            };
            let part = self.read(i);
            let mut p = lock(&self.parts);
            if i >= p.wanted {
                p.read.insert(i, part);
            }
            drop(p);
            self.changed.notify_all();
        }
    }

    /// Part `i` when `want`, once read; the parts up to it are not wanted after.
    fn take(&self, i: usize, want: bool) -> Option<PartRead<'a>> {
        let mut p = lock(&self.parts);
        let part = if want {
            loop {
                if let Some((_, part)) = p.read.remove(&i) {
                    break part;
                }
                if p.done {
                    break None;
                }
                p = self.changed.wait(p).unwrap_or_else(PoisonError::into_inner);
            }
        } else {
            p.read.remove(&i);
            None
        };
        p.wanted = i + 1;
        drop(p);
        self.changed.notify_all();
        part
    }
}

impl<'a> Reader<'a> {
    /// The start of the first part of [`Ahead`] that starts at `at` or after; the parts
    /// before are passed. Without `wait`, `None` for a part whose text begins after `at`.
    pub(super) fn ahead_start(&mut self, at: usize, wait: bool) -> Option<usize> {
        let tk = self.ahead.as_mut()?;
        loop {
            let i = tk.next;
            let base = tk.pool.base(i)?;
            // A part whose text begins after `at` starts after it too.
            if (base > at && !wait) || base >= tk.pool.end.load(Ordering::Relaxed) {
                return None;
            }
            // One whose text ends before is not waited for: its text was given back.
            if tk.pool.base(i + 1).is_none_or(|b| b > at)
                && let Some(s) = tk.pool.start(i).filter(|&s| s >= at)
            {
                return Some(s);
            }
            tk.next += 1;
            tk.pool.take(i, false);
        }
    }

    /// The part that [`Reader::ahead_start`] gave the start of, if it could be read.
    pub(super) fn ahead_take(&mut self) -> Option<PartRead<'a>> {
        let tk = self.ahead.as_mut()?;
        tk.next += 1;
        tk.pool.take(tk.next - 1, true)
    }

    /// Lets the parts of [`Ahead`] read after this number the names of the wiring as this
    /// reader has.
    pub(super) fn ahead_names(&self) {
        if let Some(tk) = &self.ahead {
            let mut n = lock(&tk.pool.names);
            if n.list().len() < self.wire_names.list().len() {
                n.clone_from(&self.wire_names);
            }
        }
    }
}

impl Reader<'_> {
    fn header(&self) -> Header {
        (
            self.checked.clone(),
            self.version_seen,
            self.divider,
            self.busbits,
            self.dbu.clone(),
        )
    }

    /// Goes past the section that `k` starts if the second reader reads it: when the scan
    /// found it there and the file has had no `SPECIALNETS` before.
    pub(super) fn jumped(&mut self, k: Tok) -> bool {
        if !self.word_is(k, "SPECIALNETS") || self.sections.contains("SPECIALNETS") {
            return false;
        }
        let Some(jump) = self.jump.as_mut() else {
            return false;
        };
        if jump.taken.is_some() {
            return false;
        }
        if !jump.asked {
            jump.asked = true;
            jump.cut = jump.cuts.recv().ok().flatten();
        }
        let Some(cut) = jump.cut.filter(|c| c.at == k.start) else {
            return false;
        };
        let taken = Taken {
            cut,
            diags: self.diags.len(),
            names: self.wire_names.list().len(),
            header: self.header(),
        };
        if let Some(jump) = self.jump.as_mut() {
            jump.taken = Some(taken);
        }
        if let Some(release) = self.release {
            release(self.released..cut.at);
        }
        self.released = self.released.max(cut.to);
        self.sc.seek(cut.to);
        true
    }
}

impl Reader<'_> {
    /// Takes in the section that `part` read, as if this reader had read it where it went
    /// past. False when the two do not fit.
    fn absorb(&mut self, part: Part<'_>, taken: &Taken) -> bool {
        let Part { reader: p, end } = part;
        if end != Some(taken.cut.to)
            || p.header() != taken.header
            || !self.special_wiring.is_empty()
            || !self.special_supplies.is_empty()
            || !self.tally.absorb(p.tally)
        {
            return false;
        }
        let Some(names) = self.wire_names.merged(taken.names, &p.wire_names) else {
            return false;
        };
        let mut special_wiring = p.special_wiring;
        let old = p.wire_names.list();
        if !names.list().starts_with(old) {
            let mut n = names.clone();
            for s in &mut special_wiring {
                let Some(w) = s.wiring.renumbered(old, &mut n) else {
                    return false;
                };
                s.wiring = w;
            }
        }
        if !self.renumber_nets(&names) {
            return false;
        }
        // The names of the items of `NETS` left for later, if after the section, come after
        // its own.
        let added = names.list().len() - self.wire_names.list().len();
        if let Some(l) = self.later.as_mut()
            && !l.before(taken.cut.at)
        {
            l.names_at += added;
        }
        self.wire_names = names;
        self.special_wiring = special_wiring;
        self.special_supplies = p.special_supplies;
        self.folds.absorb(p.folds);
        let at = taken.diags.min(self.diags.len());
        let n = p.diags.len();
        self.diags.splice(at..at, p.diags);
        // The items of `NETS` left for later, if after the section, have their diagnostics
        // after its own.
        if let Some(l) = self.later.as_mut()
            && !l.before(taken.cut.at)
            && l.diags_at >= at
        {
            l.diags_at += n;
        }
        self.met.extend(p.met);
        self.sections.extend(p.sections);
        self.special.extend(p.special);
        self.names.extend(p.names);
        true
    }

    /// Numbers the names of the wiring of the nets as `names` does, on a few threads.
    #[expect(
        clippy::disallowed_methods,
        reason = "each net is numbered on its own; the result does not depend on the threads"
    )]
    fn renumber_nets(&mut self, names: &crate::WireNames) -> bool {
        let old = self.wire_names.list();
        if names.list().starts_with(old) {
            return true;
        }
        let Some(nets) = self.nets.as_mut() else {
            return true;
        };
        let per = nets.len().div_ceil(RENUMBER_THREADS).max(1);
        let failed = AtomicBool::new(false);
        std::thread::scope(|s| {
            for chunk in nets.chunks_mut(per) {
                let failed = &failed;
                let mut names = names.clone();
                s.spawn(move || {
                    for net in chunk {
                        match net.wiring.renumbered(old, &mut names) {
                            Some(w) => net.wiring = w,
                            None => failed.store(true, Ordering::Relaxed),
                        }
                    }
                });
            }
        });
        !failed.into_inner()
    }
}

/// How many parts of `COMPONENTS` the reader took in, for the tests.
#[cfg(test)]
pub(super) static COMPONENT_PARTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// How many parts of [`Ahead`] with connections the reader took in, for the tests.
#[cfg(test)]
pub(super) static HEADS_TAKEN: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// How many parts of [`Ahead`] the reader took in, for the tests.
#[cfg(test)]
pub(super) static WIRING_TAKEN: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// How many batches of `NETS` were read in parts, for the tests.
#[cfg(test)]
pub(super) static PARTS_TAKEN: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// How far from its place a part looks for the first line of an item.
const PART_LOOK: usize = 64 << 20;

/// The items of `NETS` that one reader read, from a start to a limit.
pub(super) struct NetPart<'p> {
    pub(super) reader: Reader<'p>,
    pub(super) items: u64,
}

/// Where a part stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PartEnd {
    /// At its limit, which is the start of an item: the next part goes on there.
    Limit,
    /// At a token that is not `-`, the end of the section (or the end of the text).
    Section(usize),
    /// At an item that goes past the limit: the limit is not the start of an item.
    Misfit,
    /// At a syntax error, which stops the read.
    Halt,
}

/// The start of the first line from `from` that is an item (`-` and a blank, after blanks),
/// within [`PART_LOOK`] bytes.
pub(super) fn item_line(src: &[u8], from: usize) -> Option<usize> {
    line_starting(src, from, PART_LOOK, b"-")
}

/// The start of `word` on the first line from `from` that starts with it and a blank (after
/// blanks), within `look` bytes.
fn line_starting(src: &[u8], from: usize, look: usize, word: &[u8]) -> Option<usize> {
    let end = from.saturating_add(look).min(src.len());
    let window = src.get(from..end)?;
    memchr::memchr_iter(b'\n', window).find_map(|nl| {
        let mut i = from + nl + 1;
        while src.get(i).is_some_and(|b| *b == b' ' || *b == b'\t') {
            i += 1;
        }
        let at = src.get(i..i + word.len()) == Some(word);
        let blank = src.get(i + word.len()).is_some_and(u8::is_ascii_whitespace);
        (at && blank).then_some(i)
    })
}

/// Reads the items of `NETS` from `from` until the first token at `limit` or after, and where
/// the reader stopped.
pub(super) fn read_span(r: Reader<'_>, from: usize, limit: usize) -> (NetPart<'_>, PartEnd) {
    read_items(r, from, limit, Reader::net)
}

/// Reads the items of a section with `item` from `from` until the first token at `limit` or
/// after, and where the reader stopped.
fn read_items<'p>(
    mut r: Reader<'p>,
    from: usize,
    limit: usize,
    item: fn(&mut Reader<'p>, Tok) -> super::Flow,
) -> (NetPart<'p>, PartEnd) {
    r.sc.seek(from);
    r.released = from;
    let mut items = 0_u64;
    let end = loop {
        let t = match r.peek() {
            Ok(Some(t)) => t,
            Ok(None) => break PartEnd::Section(r.sc.len()),
            Err(_) => break PartEnd::Halt,
        };
        if t.start >= limit {
            break if t.start == limit {
                PartEnd::Limit
            } else {
                PartEnd::Misfit
            };
        }
        if !r.word_is(t, "-") {
            break PartEnd::Section(t.start);
        }
        match r.next() {
            Ok(Some(t)) => {
                items += 1;
                if item(&mut r, t).is_err() {
                    break PartEnd::Halt;
                }
            }
            _ => break PartEnd::Halt,
        }
    };
    (NetPart { reader: r, items }, end)
}

/// The text of the items of `COMPONENTS` read on threads at a time.
const COMPONENTS_BATCH: usize = if cfg!(test) { 200 } else { 256 << 20 };

/// The parts of a batch of the items of `COMPONENTS`, each read on a thread.
const COMPONENTS_PARTS: usize = if cfg!(test) { 3 } else { 16 };

impl<'a> Reader<'a> {
    /// Reads the items of `COMPONENTS` from the item at `from` on in parts, each on a thread,
    /// and takes them in in order. Gives the number of items read and where the reader goes
    /// on: at the first token after them that is not an item, or at the start of the first
    /// part that does not fit, which the reader reads itself.
    #[expect(
        clippy::disallowed_methods,
        reason = "the parts are joined and taken in, in a fixed order"
    )]
    pub(super) fn components_in_parts(&mut self, from: usize) -> (u64, usize) {
        let src = self.src;
        let end_line = memchr::memmem::Finder::new(b"\nEND COMPONENTS");
        let mut items = 0_u64;
        let mut pos = from;
        while pos < src.len() {
            let to = item_line(src, pos.saturating_add(COMPONENTS_BATCH)).unwrap_or(src.len());
            // The batch ends at the end of the section if that comes first.
            let end = src.get(pos..to).and_then(|t| end_line.find(t));
            let to = end.map_or(to, |p| pos + p + 1);
            let size = (to - pos).div_ceil(COMPONENTS_PARTS).max(1);
            let mut bounds = vec![pos];
            for k in 1..COMPONENTS_PARTS {
                if let Some(b) = item_line(src, pos.saturating_add(k * size))
                    && b < to
                    && bounds.last().is_some_and(|&l| b > l)
                {
                    bounds.push(b);
                }
            }
            bounds.push(to);
            let parts: Vec<(NetPart<'_>, PartEnd)> = std::thread::scope(|s| {
                let handles: Vec<_> = bounds
                    .windows(2)
                    .map(|w| {
                        let r = self.items_reader();
                        let (a, b) = (w[0], w[1]);
                        s.spawn(move || read_items(r, a, b, Reader::component))
                    })
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });
            if parts.len() + 1 != bounds.len() {
                return (items, pos);
            }
            for (k, (p, e)) in parts.into_iter().enumerate() {
                // A part that stops before its end, or within an item, is read again by the
                // reader itself.
                if matches!(e, PartEnd::Misfit | PartEnd::Halt)
                    || !self.tally.fits(&[&p.reader.tally])
                {
                    return (items, bounds[k]);
                }
                items += p.items;
                #[cfg(test)]
                COMPONENT_PARTS.fetch_add(1, Ordering::Relaxed);
                let r = p.reader;
                self.diags.extend(r.diags);
                let _ = self.tally.absorb(r.tally);
                self.folds.absorb(r.folds);
                self.met.extend(r.met);
                self.names.extend(r.names);
                self.components.append(&r.components);
                // At a token that is not an item: the reader goes on there.
                if let PartEnd::Section(at) = e {
                    return (items, at);
                }
            }
            pos = to;
            self.give_back(pos);
            if end.is_some() {
                break;
            }
        }
        (items, pos)
    }

    /// A reader of a part of the items of a section, with the header of this one.
    fn items_reader(&self) -> Reader<'a> {
        let mut r = Reader::new(self.src, self.file);
        r.checked.clone_from(&self.checked);
        r.version_seen = self.version_seen;
        r.divider = self.divider;
        r.busbits = self.busbits;
        r.dbu.clone_from(&self.dbu);
        r.components = Components::unindexed();
        r
    }

    /// A reader of a part of `NETS`, with the header of this one and `components`.
    pub(super) fn part_reader<'p>(&self, components: &'p Components) -> Reader<'p>
    where
        'a: 'p,
    {
        let mut r = Reader::new(self.src, self.file);
        r.checked.clone_from(&self.checked);
        r.version_seen = self.version_seen;
        r.divider = self.divider;
        r.busbits = self.busbits;
        r.dbu.clone_from(&self.dbu);
        r.wire_names = self.wire_names.clone();
        r.nets = Some(Vec::new());
        // The batch gives the text of its parts back once it has read them all.
        r.step = self.step;
        r.outer = Some(components);
        r
    }
}

/// Numbers the names of the wiring of each part as `names` does, each part on a thread.
#[expect(
    clippy::disallowed_methods,
    reason = "each net is numbered on its own; the result does not depend on the threads"
)]
pub(super) fn renumber_parts(parts: &mut [NetPart<'_>], names: &crate::WireNames) -> bool {
    let failed = AtomicBool::new(false);
    std::thread::scope(|s| {
        for p in parts.iter_mut() {
            let old = p.reader.wire_names.list();
            if names.list().starts_with(old) {
                continue;
            }
            let Some(nets) = p.reader.nets.as_mut() else {
                continue;
            };
            let failed = &failed;
            let mut names = names.clone();
            s.spawn(move || {
                for net in nets {
                    match net.wiring.renumbered(old, &mut names) {
                        Some(w) => net.wiring = w,
                        None => failed.store(true, Ordering::Relaxed),
                    }
                }
            });
        }
    });
    !failed.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file with a header, components, pins, special nets with wiring, an unknown and an
    /// ignored construct, and nets with wiring; `nets_first` puts NETS before SPECIALNETS.
    fn text(nets_first: bool, extra_header: &str) -> String {
        let mut s = String::from(
            "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN t ;\n\
             UNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 100000 100000 ) ;\n",
        );
        s.push_str("COMPONENTS 3 ;\n - u1 BUF + PLACED ( 0 0 ) N ;\n - u2 BUF + PLACED ( 10 0 ) N ;\n - u3 INV + PLACED ( 20 0 ) FS ;\nEND COMPONENTS\n");
        s.push_str(extra_header);
        s.push_str("PINS 1 ;\n - a + NET a + DIRECTION INPUT ;\nEND PINS\n");
        let specials = "SPECIALNETS 2 ;\n\
             - VDD ( * VDD ) + USE POWER\n  + ROUTED M1 200 + SHAPE STRIPE ( 0 0 ) ( 1000 0 )\n  NEW M2 300 ( 0 0 ) ( 0 500 ) V12\n  + FOO 3 ;\n\
             - VSS ( * VSS ) + USE GROUND\n  + ROUTED M3 200 ( 0 10 ) ( 900 10 )\n  NEW M1 100 + SHAPE FOLLOWPIN ( 5 5 ) ( 50 5 ) ;\n\
             END SPECIALNETS\n";
        let nets = "NETS 3 ;\n\
             - a ( PIN a ) ( u1 A ) + ROUTED M4 ( 0 0 ) ( 10 0 ) V34 NEW M1 ( 1 1 ) ( 1 9 ) ;\n\
             - n1 ( u1 Z ) ( u2 A ) ( u3 A ) + ROUTED M2 ( 0 0 ) ( 0 10 ) + BAR 1 ;\n\
             - n2 ( u2 Z ) ( u9 A ) + ROUTED M5 ( 3 3 ) ( 3 30 ) VIA45 ;\n\
             END NETS\n";
        if nets_first {
            s.push_str(nets);
            s.push_str(specials);
        } else {
            s.push_str(specials);
            s.push_str(nets);
        }
        s.push_str("END DESIGN\n");
        s
    }

    fn one(src: &str) -> (ReadResult<Def>, Met) {
        super::super::read_from(Reader::new(src.as_bytes(), "t.def"), "t.def")
    }

    fn two(src: &str) -> (ReadResult<Def>, Met, Split) {
        read(src.as_bytes(), "t.def", 1, Some(&|_| {}), 0)
    }

    #[test]
    fn two_readers_give_what_one_gives() {
        for nets_first in [false, true] {
            let src = text(nets_first, "");
            let (result, met) = one(&src);
            let (r2, m2, split) = two(&src);
            assert_eq!(split, Split::Two, "nets first: {nets_first}");
            assert!(result.is_ok(), "{result:#?}");
            assert_eq!(r2, result, "nets first: {nets_first}");
            assert_eq!(m2, met);
            let (def, diags) = result.unwrap_or_else(|d| panic!("{d:#?}"));
            assert_eq!(def.special_wiring.len(), 2);
            assert_ne!(diags, Vec::new());
        }
    }

    #[test]
    fn a_later_header_statement_or_an_error_reads_the_file_again() {
        // BUSBITCHARS again after the components: the section is read with other characters.
        let src = text(false, "BUSBITCHARS \"<>\" ;\n");
        let (result, met) = one(&src);
        let (r2, m2, split) = two(&src);
        assert_eq!(split, Split::Again);
        assert_eq!((r2, m2), (result, met));
        // An error in a statement of the section: its diagnostic is in its place.
        let src = text(false, "").replace("( 0 10 ) ( 900 10 )", "( 0 10 ( 900 10 )");
        let (result, met) = one(&src);
        let (r2, m2, split) = two(&src);
        assert_eq!(split, Split::Two);
        assert!(result.is_err());
        assert_eq!((r2, m2), (result, met));
        // A syntax error that stops the reader in the section.
        let src = text(false, "").replace("+ FOO 3 ;", "+ FOO \"3 ;");
        let (result, met) = one(&src);
        let (r2, m2, split) = two(&src);
        assert_eq!(split, Split::Again);
        assert!(result.is_err());
        assert_eq!((r2, m2), (result, met));
        // No section: one reader.
        let src = text(false, "").replace("SPECIALNETS", "SPECIALNETZ");
        let (r2, _, split) = two(&src);
        assert_eq!(split, Split::One);
        assert_eq!(r2, one(&src).0);
    }

    #[test]
    fn the_files_of_the_tests_read_the_same_with_two_readers() {
        let dir =
            std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default())
                .join("../sc-io/testdata/def");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        files.sort();
        assert!(files.len() > 3, "{files:?}");
        for f in files {
            let src =
                std::fs::read_to_string(&f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
            let (r2, m2, _) = two(&src);
            assert_eq!((r2, m2), one(&src), "{}", f.display());
        }
    }

    /// A file with many nets, wiring on several layers, an unknown construct and a bad net,
    /// and `after` after NETS.
    fn many_nets(after: &str) -> String {
        use std::fmt::Write as _;
        let mut s = String::from(
            "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\n\
             DIEAREA ( 0 0 ) ( 100000 100000 ) ;\nCOMPONENTS 4 ;\n\
             - u0 BUF + PLACED ( 0 0 ) N ;\n- u1 BUF + PLACED ( 10 0 ) N ;\n\
             - u2 BUF + PLACED ( 20 0 ) N ;\n- u3 INV + PLACED ( 30 0 ) N ;\nEND COMPONENTS\n\
             SPECIALNETS 1 ;\n- VDD ( * VDD ) + USE POWER\n  + ROUTED M1 200 ( 0 0 ) ( 1000 0 ) ;\n\
             END SPECIALNETS\nNETS 60 ;\n",
        );
        for i in 0..60 {
            let layer = ["M1", "M2", "M3", "M4", "M5"][i % 5];
            let via = ["V12", "V23", "VIA34"][i % 3];
            let _ = write!(
                s,
                "- n{i} ( u{} Z ) ( u{} A )\n  + ROUTED {layer} ( {i} 0 ) ( {i} 50 ) {via}\n  NEW M{} ( 0 {i} ) ( 70 {i} ) ;\n",
                i % 4,
                (i + 1) % 4,
                i % 7 + 1
            );
            if i == 31 {
                s.push_str("- bad ( u0 Z ) + ROUTED M1 ( 0 0 ) ( 5 5 ) ;\n");
            }
            if i == 45 {
                s.push_str("- odd ( u1 Z ) + FOO 1 + ROUTED M2 ( 0 0 ) ( 0 9 ) ;\n");
            }
        }
        s.push_str("END NETS\n");
        s.push_str(after);
        s.push_str("END DESIGN\n");
        s
    }

    #[test]
    fn the_nets_read_in_parts_are_what_one_reader_reads() {
        let scan = "SCANCHAINS 2 ;\n- c1 + START u0 Z + STOP u1 A ;\n- c2 + START u2 Z + STOP u3 A ;\nEND SCANCHAINS\n";
        for after in ["", scan] {
            let src = many_nets(after);
            let before = PARTS_TAKEN.load(Ordering::Relaxed);
            let (r2, m2, split) = two(&src);
            assert_eq!(split, Split::Two);
            assert!(PARTS_TAKEN.load(Ordering::Relaxed) > before);
            assert_eq!((r2, m2), one(&src), "{after}");
            // Without the bad net the read gives a model.
            let src = src.replace("- bad ( u0 Z ) + ROUTED M1 ( 0 0 ) ( 5 5 ) ;\n", "");
            let (r2, m2, _) = two(&src);
            assert!(r2.is_ok(), "{r2:#?}");
            assert_eq!((r2, m2), one(&src), "{after}");
        }
        // An item line that is not an item: a part does not fit, and one reader reads it.
        let src = many_nets("").replace(
            "( u1 A )\n  + ROUTED M2 ( 6 0 )",
            "( u1 A )\n- ROUTED M2 ( 6 0 )",
        );
        assert_eq!(two(&src).0, one(&src).0);
    }

    #[test]
    fn the_first_item_line_from_a_place() {
        let src = b"x\n  ( a b )\n  - n1 ( a b ) ;\n-x\n- n2 ;\n";
        assert_eq!(item_line(src, 0), Some(14));
        assert_eq!(item_line(src, 15), Some(32));
        assert_eq!(item_line(src, 33), None);
    }

    #[test]
    fn the_scan_finds_lines_that_start_with_the_word() {
        let stop = AtomicBool::new(false);
        let src = b"A SPECIALNETS x\nSPECIALNETSX\nSPECIALNETS 2 ;\n";
        assert_eq!(line_with(src, 0, b"SPECIALNETS", None, &stop), Some(29));
        assert_eq!(line_with(src, 30, b"SPECIALNETS", None, &stop), None);
        let at_end = b"x\nEND SPECIALNETS";
        assert_eq!(
            line_with(at_end, 0, b"END SPECIALNETS", None, &stop),
            Some(2)
        );
    }

    /// A file whose two special nets have many paths on several layers: `NEW` paths with and
    /// without a shape, `*` points, statuses and a rectangle between them, and names that
    /// first come late. `bad` goes in the middle of the first net.
    fn wired(bad: &str) -> String {
        use std::fmt::Write as _;
        let mut w = String::new();
        for k in 0..60 {
            let (layer, via) = (k % 5, k % 7);
            let _ = match k % 6 {
                0 => writeln!(
                    w,
                    "  NEW M{layer} 200 + SHAPE STRIPE ( {k} 0 ) ( {k} 900 ) V{via}"
                ),
                1 => writeln!(w, "  NEW M{layer} 100 ( 0 {k} ) ( 800 {k} )"),
                2 => writeln!(w, "  NEW M{layer} 100 ( 0 {k} ) ( * 70 ) X{k}"),
                3 => writeln!(w, "  + FIXED M{layer} 100 ( 1 {k} ) ( 1 999 )"),
                4 => writeln!(
                    w,
                    "  NEW M{layer} 300 + SHAPE FOLLOWPIN ( 2 {k} ) ( 600 {k} )"
                ),
                _ => writeln!(
                    w,
                    "  + RECT M1 ( 0 0 ) ( 4 4 )\n  + ROUTED M{layer} 100 ( 3 {k} ) ( 3 500 )"
                ),
            };
            if k == 30 {
                w.push_str(bad);
            }
        }
        format!(
            "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\n\
             DIEAREA ( 0 0 ) ( 100000 100000 ) ;\nCOMPONENTS 1 ;\n\
             - u0 BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nSPECIALNETS 2 ;\n\
             - VDD ( * VDD ) + USE POWER\n  + ROUTED M1 200 ( 0 0 ) ( 1000 0 )\n{w}  ;\n\
             - VSS ( * VSS ) + USE GROUND\n  + FIXED M2 200 ( 0 0 ) ( 0 1000 )\n{}  ;\n\
             END SPECIALNETS\nEND DESIGN\n",
            w.replace(bad, "")
        )
    }

    #[test]
    fn the_wiring_read_ahead_is_what_one_reader_reads() {
        let src = wired("");
        let before = WIRING_TAKEN.load(Ordering::Relaxed);
        let (r2, m2, split) = two(&src);
        assert_eq!(split, Split::Two);
        assert!(WIRING_TAKEN.load(Ordering::Relaxed) > before + 10);
        let (result, met) = one(&src);
        assert!(result.is_ok(), "{result:#?}");
        assert_eq!((r2, m2), (result, met));
        for bad in [
            // A path of one point before a part.
            "  NEW M1 100 ( 5 5 )\n",
            // A mask, a shape and a status that the next `NEW` leaves for a later shape.
            "  + MASK 2\n",
            "  + SHAPE RING\n",
            "  + COVER\n",
            // A second use, a construct this reader does not know, a bad point.
            "  + USE GROUND\n",
            "  + FOO 3\n",
            "  NEW M1 100 ( 5 5 ) ( 6 6 )\n",
            // A `NEW` after a rectangle, and one that stops the read.
            "  + RECT M2 ( 0 0 ) ( 1 1 )\n  NEW M1 100 ( 0 0 ) ( 0 9 )\n",
            "  NEW M1 - 100\n",
        ] {
            let src = wired(bad);
            let (r2, m2, _) = two(&src);
            let (result, met) = one(&src);
            assert!(result.is_err() || bad.contains("FOO"), "{bad}: {result:#?}");
            assert_eq!((r2, m2), (result, met), "{bad}");
        }
    }

    /// A file whose two special nets have many connections, some to supply pins, then
    /// wiring. `bad` goes among the connections of the first net.
    fn headed(bad: &str) -> String {
        use std::fmt::Write as _;
        let mut h = String::new();
        for k in 0..80 {
            let _ = if k % 9 == 0 {
                writeln!(h, "   ( * VDD{} )", k % 2)
            } else {
                writeln!(h, "   ( u{k} A )")
            };
            if k == 40 {
                h.push_str(bad);
            }
        }
        format!(
            "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\n\
             DIEAREA ( 0 0 ) ( 100000 100000 ) ;\nCOMPONENTS 1 ;\n\
             - u0 BUF + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nSPECIALNETS 2 ;\n\
             - VDD\n{h}  + USE POWER\n  + ROUTED M1 200 ( 0 0 ) ( 1000 0 )\n\
             \x20 NEW M2 100 ( 0 0 ) ( 0 50 ) ;\n- VSS\n{}  + USE GROUND ;\n\
             END SPECIALNETS\nEND DESIGN\n",
            h.replace(bad, "")
        )
    }

    #[test]
    fn the_connections_read_ahead_are_what_one_reader_reads() {
        let src = headed("");
        let before = HEADS_TAKEN.load(Ordering::Relaxed);
        let (r2, m2, split) = two(&src);
        assert_eq!(split, Split::Two);
        assert!(HEADS_TAKEN.load(Ordering::Relaxed) > before + 10);
        let (result, met) = one(&src);
        assert!(result.is_ok(), "{result:#?}");
        assert_eq!((r2, m2), (result, met));
        for bad in [
            "   ( u1 A B )\n",
            "   ( u1 )\n",
            "   ( PIN a ) ( * VSS ) ( u2 Z )\n",
            "   - u1\n",
            "  + FOO 1\n",
        ] {
            let src = headed(bad);
            let (r2, m2, _) = two(&src);
            let (result, met) = one(&src);
            if bad.contains("u1 )") {
                let diags = result.as_ref().err().map(|d| format!("{d:?}"));
                assert!(diags.is_some_and(|d| d.contains("needs a component name and a pin")));
            }
            assert_eq!((r2, m2), (result, met), "{bad}");
        }
    }

    /// A file with many components of a few hierarchies and masters, one name twice, and
    /// `bad` among them.
    fn placed(bad: &str) -> String {
        use std::fmt::Write as _;
        let mut c = String::new();
        for k in 0..90 {
            let _ = writeln!(
                c,
                "- top/m{}/u{k} {} + PLACED ( {k} 0 ) N ;",
                k % 4,
                ["BUF", "INV", "AND2"][k % 3]
            );
            if k == 45 {
                c.push_str(bad);
            }
        }
        c.push_str("- top/m1/u7 BUF + FIXED ( 1 1 ) S ;\n- loose INV + UNPLACED ;\n");
        format!(
            "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\n\
             DIEAREA ( 0 0 ) ( 100000 100000 ) ;\nCOMPONENTS 92 ;\n{c}END COMPONENTS\n\
             END DESIGN\n"
        )
    }

    #[test]
    fn the_components_read_in_parts_are_what_one_reader_reads() {
        let src = placed("");
        let before = COMPONENT_PARTS.load(Ordering::Relaxed);
        let (r2, m2, _) = two(&src);
        assert!(COMPONENT_PARTS.load(Ordering::Relaxed) > before + 5);
        let (result, met) = one(&src);
        let find = |r: &ReadResult<Def>| {
            r.as_ref().ok().map(|(d, _)| {
                ["top/m1/u7", "top/m3/u87", "loose", "top/m0/u44"].map(|n| d.components.find(n))
            })
        };
        assert!(find(&result).is_some_and(|f| f.iter().all(Option::is_some)));
        assert_eq!(find(&r2), find(&result));
        assert_eq!((r2, m2), (result, met));
        for bad in [
            "- top/m0/x BUF + PLACED ( 1 ) N ;\n",
            "- top/m0/y BUF + PLACED ( 1 1 ) N + PLACED ( 2 2 ) N ;\n",
            "- top/m0/z BUF + FOO 1 ;\n",
            "- top/m0/w BUF + PLACED ( 1 1 ) N\n",
            "top/m0/v BUF ;\n",
        ] {
            let src = placed(bad);
            let (r2, m2, _) = two(&src);
            let (result, met) = one(&src);
            assert_eq!(find(&r2), find(&result), "{bad}");
            assert_eq!((r2, m2), (result, met), "{bad}");
        }
    }
}
