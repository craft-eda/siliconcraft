//! The items of `NETS`, read after the rest of the file a batch at a time.
//!
//! The nets of a large netlist are most of its model: their connections, names and records.
//! The reader goes past the items of `NETS` (a scan finds the line `END NETS`) and reads the
//! rest of the file; [`Streamed::next`] then reads the items a batch of text at a time, in
//! parts on threads of their own, and gives the nets of each batch to the caller, which can
//! use them and let them go before the next. The diagnostics, the tallies and the names of
//! the wiring are taken in as if one reader had read the file in order: [`Streamed::finish`]
//! gives the result that [`super::read`] gives.

use std::sync::atomic::AtomicBool;

use craft_api::diag::{Diagnostic, Severity};

use super::parallel::{self, NetPart, PartEnd};
use super::{Met, Reader, Tok};
use crate::model::{Components, Def, Net, NetConn};
use crate::{ReadResult, Span};

/// The text of `NETS` one batch reads, at least: the parts of a batch are read at once, and
/// their nets are what the caller holds at a time.
const BATCH: usize = 256 << 20;

/// The parts a batch is read in, each on a thread of its own. A fixed number, so how a file
/// is read does not depend on the host.
const PARTS: usize = 8;

/// The items of `NETS` the reader went past.
#[derive(Clone, Copy, Debug)]
pub(super) struct Later {
    /// The start of the first item.
    start: usize,
    /// The start of the line `END NETS`.
    end: usize,
    /// The number of entries `NETS` declares.
    declared: Option<u64>,
    /// The span of the section header.
    header: Span,
    /// Where the diagnostics of the items go among those of the reader.
    pub(super) diags_at: usize,
    /// The number of names of the wiring the reader had then.
    pub(super) names_at: usize,
}

impl Later {
    /// Whether the items are before `at` in the file.
    pub(super) fn before(&self, at: usize) -> bool {
        self.start < at
    }
}

impl Reader<'_> {
    /// Goes past the items of `NETS` from `first`, the first of them, when the reader leaves
    /// them for later: the start of the line `END NETS`, where the reader goes on. `None` when
    /// the reader reads them, or no such line follows.
    pub(super) fn defer(
        &mut self,
        first: Tok,
        declared: Option<u64>,
        header: Span,
    ) -> Option<usize> {
        if !self.defer_nets || self.later.is_some() || self.outer.is_some() {
            return None;
        }
        let unwanted = AtomicBool::new(false);
        // The scan gives back the text it has gone past, so the pages of the items do not stay
        // until a batch reads them; the batch loads them from the file again.
        let release = self
            .release
            .filter(|_| self.src.len() - first.start >= self.step);
        let end = parallel::line_with(self.src, first.start, b"END NETS", release, &unwanted)?;
        // The text before the items is read; the batches give back that of the items.
        if let Some(release) = self.release
            && first.start >= self.released + self.step
        {
            release(self.released..first.start);
        }
        self.released = end;
        self.later = Some(Later {
            start: first.start,
            end,
            declared,
            header,
            diags_at: self.diags.len(),
            names_at: self.wire_names.list().len(),
        });
        Some(end)
    }
}

/// The nets of one batch of `NETS`, in file order. The connections of each net are a range of
/// `conns` ([`Def::conns_of`] for a model that holds them).
#[derive(Debug, Default)]
pub struct NetBatch {
    /// The nets.
    pub nets: Vec<Net>,
    /// Their connections.
    pub conns: Vec<NetConn>,
}

impl NetBatch {
    /// The connections of `net`, a net of this batch.
    #[must_use]
    pub fn conns_of(&self, net: &Net) -> &[NetConn] {
        self.conns.get(net.conns.clone()).unwrap_or_default()
    }
}

/// A read whose items of `NETS` are read after the rest of the file, a batch at a time
/// ([`read_streamed`]).
pub struct Streamed<'a> {
    /// The reader of the rest of the file, its model taken.
    r: Reader<'a>,
    file: &'a str,
    halted: bool,
    /// The reader stopped at a syntax error in the items.
    nets_halted: bool,
    later: Option<Later>,
    /// Where the next batch starts.
    pos: usize,
    items: u64,
    /// The diagnostics of the items read so far.
    nets_diags: Vec<Diagnostic>,
    /// The diagnostics of the checks of the model.
    model_diags: Vec<Diagnostic>,
    /// The number of names of the wiring of the rest of the file.
    names_before: usize,
    /// The text of a batch.
    batch: usize,
    done: bool,
}

/// Reads `src` as DEF up to the items of `NETS`: the model without its nets, and the read
/// that gives them ([`Streamed::next`]) and the diagnostics ([`Streamed::finish`]). The model
/// is `None` when the read has failed already; its diagnostics come from `finish`.
/// `release` is as for [`super::read_released`]. The special wiring of a large net goes to a
/// file in `scratch` ([`crate::SpillingWires`]); without a folder it stays in memory.
#[must_use]
pub fn read_streamed<'a>(
    src: &'a [u8],
    file: &'a str,
    release: Option<&'a (dyn Fn(std::ops::Range<usize>) + Sync)>,
    scratch: Option<&'a std::path::Path>,
) -> (Option<Def>, Streamed<'a>) {
    let (r, halted, _) = parallel::start(
        src,
        file,
        super::RELEASE_STEP,
        release,
        parallel::MIN_LEN,
        scratch,
    );
    Streamed::new(r, halted, file)
}

/// The result of the reader `r`, which stopped at a syntax error if `halted`, with the items
/// it left for later read and taken in.
pub(super) fn collect<'a>(r: Reader<'a>, halted: bool, file: &'a str) -> (ReadResult<Def>, Met) {
    let (result, met, _) = collect_in(r, halted, file, BATCH);
    (result, met)
}

/// [`collect`] in batches of `batch` bytes of text, and the number of batches.
fn collect_in<'a>(
    r: Reader<'a>,
    halted: bool,
    file: &'a str,
    batch: usize,
) -> (ReadResult<Def>, Met, usize) {
    let (def, mut s) = Streamed::new(r, halted, file);
    s.batch = batch;
    let Some(mut def) = def else {
        let (result, met) = s.finish(None);
        return (result, met, 0);
    };
    let mut nets = Vec::new();
    let mut batches = 0;
    while let Some(b) = s.next(&def) {
        batches += 1;
        let offset = def.conns.len();
        def.conns.extend(b.conns);
        nets.extend(b.nets.into_iter().map(|mut n| {
            n.conns = n.conns.start + offset..n.conns.end + offset;
            n
        }));
    }
    if let Some(all) = def.nets.as_mut() {
        all.extend(nets);
    }
    def.conns.shrink_to_fit();
    let def = s.renumber(&mut def).then_some(def);
    let (result, met) = s.finish(def);
    (result, met, batches)
}

impl<'a> Streamed<'a> {
    fn new(mut r: Reader<'a>, halted: bool, file: &'a str) -> (Option<Def>, Self) {
        let mut model_diags = Vec::new();
        let def = if halted {
            None
        } else {
            r.finish(&mut model_diags)
        };
        let later = r.later;
        let names_before = r.wire_names.list().len();
        let mut s = Streamed {
            r,
            file,
            halted,
            nets_halted: false,
            later,
            pos: later.map_or(0, |l| l.start),
            items: 0,
            nets_diags: Vec::new(),
            model_diags,
            names_before: 0,
            batch: BATCH,
            done: later.is_none(),
        };
        s.names_before = names_before;
        (def, s)
    }

    /// Numbers the names of the wiring of `def` as one reader does, which meets the names of
    /// the items of `NETS` where they are in the file; false when the wiring does not fit.
    fn renumber(&mut self, def: &mut Def) -> bool {
        let Some(l) = self.later else {
            return true;
        };
        if l.names_at == self.names_before {
            return true;
        }
        let old = self.r.wire_names.list().to_vec();
        let Some(mut names) = self.r.wire_names.prefix(l.names_at) else {
            return false;
        };
        for n in def.nets.iter_mut().flatten() {
            match n.wiring.renumbered(&old, &mut names) {
                Some(r) => n.wiring = r,
                None => return false,
            }
        }
        for n in old.get(l.names_at..self.names_before).unwrap_or_default() {
            names.add(n);
        }
        for n in &mut def.special_wiring {
            match n.wiring.renumbered(&old, &mut names) {
                Some(r) => n.wiring = r,
                None => return false,
            }
        }
        self.r.wire_names = names;
        true
    }

    /// Reads the next batches `bytes` of text at a time, for the tests of a caller.
    #[doc(hidden)]
    pub fn set_batch(&mut self, bytes: usize) {
        self.batch = bytes.max(1);
    }

    /// Whether the read has failed already: the model has an error, or the reader stopped.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.halted
            || [&self.r.diags, &self.model_diags, &self.nets_diags]
                .iter()
                .any(|d| d.iter().any(|d| d.severity() == Severity::Error))
    }

    /// The names of the wiring by number, those of the batches read so far included.
    #[must_use]
    pub fn wire_names(&self) -> &[crate::model::Name] {
        self.r.wire_names.list()
    }

    /// Reads the next batch of `NETS` for `def`, the model [`read_streamed`] gave; `None` once
    /// all are read, or after an error that stops the read.
    #[expect(
        clippy::disallowed_methods,
        reason = "the parts are joined and taken in, in a fixed order"
    )]
    pub fn next(&mut self, def: &Def) -> Option<NetBatch> {
        let later = self.later?;
        if self.done {
            return None;
        }
        let src = self.r.src;
        let from = self.pos;
        let (to, bounds) = self.bounds(from, later.end);
        let components: &Components = &def.components;
        let parts: Vec<(NetPart<'_>, PartEnd)> = std::thread::scope(|s| {
            let handles: Vec<_> = bounds
                .windows(2)
                .map(|w| {
                    let r = self.r.part_reader(components);
                    let (a, b) = (w[0], w[1]);
                    s.spawn(move || parallel::read_span(r, a, b))
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        if parts.len() + 1 != bounds.len() {
            return self.stop();
        }
        let fits = fit(&parts, to < later.end);
        let parts = if fits {
            parts
        } else {
            // An item line that is not the start of an item: one reader reads the rest.
            let r = self.r.part_reader(components);
            vec![parallel::read_span(r, from, later.end)]
        };
        let mut batch = NetBatch::default();
        let mut reached = from;
        for (p, end) in parts {
            if !self.take(p, def, &mut batch) {
                return self.stop();
            }
            match end {
                PartEnd::Limit => {}
                PartEnd::Section(e) if e == later.end => reached = later.end,
                PartEnd::Section(e) => {
                    // A token that is neither an item nor the `END NETS` the scan found.
                    let found = super::short(token_at(src, e));
                    self.nets_diags.push(
                        Diagnostic::new(
                            crate::codes::DEF0001,
                            format!("expected `-` or `END NETS`, found `{found}`"),
                        )
                        .at(Span::from_range(
                            e,
                            e + token_at(src, e).len(),
                        )
                        .loc(self.file)),
                    );
                    let _ = self.stop();
                    return Some(batch);
                }
                PartEnd::Halt | PartEnd::Misfit => {
                    let _ = self.stop();
                    return Some(batch);
                }
            }
        }
        self.pos = if reached == later.end { later.end } else { to };
        if let Some(release) = self.r.release
            && self.pos >= from + self.r.step
        {
            release(from..self.pos);
        }
        if self.pos >= later.end {
            self.done = true;
            if let Some(n) = later.declared.filter(|n| *n != self.items) {
                self.nets_diags.push(
                    Diagnostic::new(
                        crate::codes::DEF0007,
                        format!("`NETS` declares {n} entries but has {}", self.items),
                    )
                    .at(later.header.loc(self.file)),
                );
            }
        }
        #[cfg(test)]
        parallel::PARTS_TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(batch)
    }

    /// Where the next batch from `from` ends, before `end`, and where its parts start and the
    /// last ends.
    fn bounds(&self, from: usize, end: usize) -> (usize, Vec<usize>) {
        let src = self.r.src;
        let to = if from.saturating_add(self.batch) >= end {
            end
        } else {
            parallel::item_line(src, from + self.batch)
                .filter(|&b| b < end)
                .unwrap_or(end)
        };
        let size = (to - from).div_ceil(PARTS).max(1);
        let mut bounds = vec![from];
        for k in 1..PARTS {
            let Some(b) = parallel::item_line(src, from.saturating_add(k * size)) else {
                break;
            };
            if b < to && bounds.last().is_some_and(|&l| b > l) {
                bounds.push(b);
            }
        }
        bounds.push(to);
        (to, bounds)
    }

    /// Ends the batches after an error that stops the read.
    fn stop(&mut self) -> Option<NetBatch> {
        self.nets_halted = true;
        self.done = true;
        None
    }

    /// Takes in what part `p` read into the read and `batch`; false when the names of its
    /// wiring do not fit.
    fn take(&mut self, mut p: NetPart<'_>, def: &Def, batch: &mut NetBatch) -> bool {
        let names = self
            .r
            .wire_names
            .merged(self.r.wire_names.list().len(), &p.reader.wire_names);
        let Some(names) = names else {
            return false;
        };
        if !parallel::renumber_parts(std::slice::from_mut(&mut p), &names) {
            return false;
        }
        self.r.wire_names = names;
        let r = p.reader;
        self.items += p.items;
        self.nets_diags.extend(r.diags);
        let _ = self.r.tally.absorb(r.tally);
        self.r.folds.absorb(r.folds);
        self.r.met.extend(r.met);
        self.r.names.extend(r.names);
        let offset = batch.conns.len();
        batch.conns.extend(r.conns);
        let special = &def.special_nets;
        batch.nets.extend(r.nets.into_iter().flatten().map(|mut n| {
            n.conns = n.conns.start + offset..n.conns.end + offset;
            let k = (n.name.value.name.as_str(), n.name.value.bit);
            n.special = special
                .binary_search_by(|s| (s.name.as_str(), s.bit).cmp(&k))
                .is_ok();
            n
        }));
        true
    }

    /// The result of the read: the model `def` with the diagnostics of the whole file, or all
    /// of them when the read failed. The batches not read yet are read for their diagnostics.
    pub fn finish(mut self, def: Option<Def>) -> (ReadResult<Def>, Met) {
        let empty = Def::new(
            crate::Spanned {
                value: String::new(),
                span: Span::from_range(0, 0),
            },
            "",
        );
        let model = def.as_ref().unwrap_or(&empty);
        while self.next(model).is_some() {}
        let mut diags = std::mem::take(&mut self.r.diags);
        if self.nets_halted {
            // One reader stops there: what it reads after is not read.
            if let Some(l) = self.later {
                diags.truncate(l.diags_at);
            }
            self.model_diags.clear();
        }
        if let Some(l) = self.later {
            let at = l.diags_at.min(diags.len());
            diags.splice(at..at, std::mem::take(&mut self.nets_diags));
        }
        diags.append(&mut self.model_diags);
        diags.extend(std::mem::take(&mut self.r.tally).finish(self.file));
        diags.extend(std::mem::take(&mut self.r.folds).finish(self.file));
        let met = std::mem::take(&mut self.r.met);
        let def = def
            .filter(|_| !self.halted && !self.nets_halted)
            .map(|mut d| {
                d.wire_names = std::mem::take(&mut self.r.wire_names).into_list();
                d
            });
        let result = match def {
            Some(def) if !diags.iter().any(|d| d.severity() == Severity::Error) => Ok((def, diags)),
            _ => Err(diags),
        };
        (result, met)
    }
}

/// Whether each of `parts` ends where the next starts, the last at its limit when `more`
/// follows it and at the end of the section otherwise. A part after one that stopped does not
/// count.
fn fit(parts: &[(NetPart<'_>, PartEnd)], more: bool) -> bool {
    for (i, (_, end)) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        match end {
            PartEnd::Halt => return true,
            PartEnd::Limit if !last || more => {}
            PartEnd::Section(_) if last => {}
            _ => return false,
        }
    }
    true
}

/// The text of the token at `at`: up to the next blank.
fn token_at(src: &[u8], at: usize) -> &[u8] {
    let rest = src.get(at..).unwrap_or_default();
    let n = rest
        .iter()
        .position(u8::is_ascii_whitespace)
        .unwrap_or(rest.len());
    rest.get(..n).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    /// A file with components, special nets with wiring, and `n` nets with connections and
    /// wiring on several layers; `special_first` puts SPECIALNETS before NETS, and `bad`
    /// is put in place of net 70.
    fn text(n: usize, special_first: bool, bad: &str) -> String {
        let mut s = String::from(
            "VERSION 5.8 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\n\
             DIEAREA ( 0 0 ) ( 100000 100000 ) ;\nCOMPONENTS 4 ;\n\
             - u0 BUF + PLACED ( 0 0 ) N ;\n- u1 BUF + PLACED ( 10 0 ) N ;\n\
             - u2 BUF + PLACED ( 20 0 ) N ;\n- u3 INV + PLACED ( 30 0 ) N ;\nEND COMPONENTS\n",
        );
        let special = "SPECIALNETS 2 ;\n- VDD ( * VDD ) + USE POWER\n  + ROUTED M7 200 ( 0 0 ) ( 1000 0 ) VIA78\n  NEW M3 200 ( 0 0 ) ( 0 50 ) ;\n\
                       - n3 + ROUTED M2 100 ( 0 0 ) ( 10 0 ) ;\nEND SPECIALNETS\n";
        if special_first {
            s.push_str(special);
        }
        let _ = writeln!(s, "NETS {n} ;");
        for i in 0..n {
            if i == 70 && !bad.is_empty() {
                s.push_str(bad);
                continue;
            }
            let layer = ["M1", "M2", "M3", "M4", "M5"][i % 5];
            let via = ["V12", "V23", "VIA34"][i % 3];
            let _ = write!(
                s,
                "- n{i} ( u{} Z ) ( u{} A ) ( u9 B )\n  + ROUTED {layer} ( {i} 0 ) ( {i} 50 ) {via}\n  NEW M{} ( 0 {i} ) ( 70 {i} ) ;\n",
                i % 4,
                (i + 1) % 4,
                i % 7 + 1
            );
            if i == 45 {
                s.push_str("- odd ( u1 Z ) + FOO 1 + ROUTED M2 ( 0 0 ) ( 0 9 ) ;\n");
            }
        }
        s.push_str("END NETS\n");
        if !special_first {
            s.push_str(special);
        }
        s.push_str("GROUPS 1 ;\n- g u1 ;\nEND GROUPS\nEND DESIGN\n");
        s
    }

    fn one(src: &str) -> (ReadResult<Def>, Met) {
        super::super::read_from(Reader::new(src.as_bytes(), "t.def"), "t.def")
    }

    fn batched(src: &str, batch: usize) -> (ReadResult<Def>, Met, usize) {
        let mut r = Reader::new(src.as_bytes(), "t.def");
        r.defer_nets = true;
        let halted = r.run().is_err();
        collect_in(r, halted, "t.def", batch)
    }

    #[test]
    fn the_nets_read_in_batches_are_what_one_reader_reads() {
        let bads = [
            "",
            // An entry with an error, which the read goes past.
            "- bad ( u0 Z ) + ROUTED M1 ( 0 0 ) ( 5 5 ) ;\n",
            // A syntax error, which stops the read.
            "- stop ( u0 Z ;\n",
        ];
        for special_first in [false, true] {
            for bad in bads {
                let src = text(120, special_first, bad);
                let want = one(&src);
                for batch in [1, 200, 3000, BATCH] {
                    let (result, met, batches) = batched(&src, batch);
                    assert_eq!((result, met), want, "{special_first} {bad:?} {batch}");
                    if batch < 3000 && bad.is_empty() {
                        assert!(batches > 3, "{batches}");
                    }
                }
            }
        }
        assert!(one(&text(120, false, "")).0.is_ok());
    }

    #[test]
    fn a_count_that_does_not_match_is_reported_once_the_items_are_read() {
        let src = text(30, true, "").replace("NETS 30 ;", "NETS 31 ;");
        let (result, met, _) = batched(&src, 100);
        assert_eq!((result.clone(), met), one(&src));
        let (_, diags) = result.unwrap_or_else(|d| panic!("{d:#?}"));
        assert!(
            diags
                .iter()
                .any(|d| d.message.contains("declares 31 entries but has 30"))
        );
    }

    /// `text` with a supply net of `n` more wires.
    fn with_supply(n: usize) -> String {
        let mut wires = String::new();
        for i in 0..n {
            let _ = write!(wires, "\n  NEW M3 200 ( {i} 0 ) ( {i} 50 )");
        }
        text(30, true, "").replace("( 0 0 ) ( 0 50 ) ;", &format!("( 0 0 ) ( 0 50 ){wires} ;"))
    }

    #[test]
    fn the_wiring_of_a_large_net_goes_to_the_scratch_folder() {
        let src = with_supply(50);
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let (kept, _) = read_streamed(src.as_bytes(), "t.def", None, None);
        let (spilled, s) = read_streamed(src.as_bytes(), "t.def", None, Some(dir.path()));
        let (kept, spilled) = kept.zip(spilled).unwrap_or_else(|| panic!("no model"));
        assert!(!s.failed());
        assert_eq!(spilled.special_wiring.len(), 2);
        assert!(spilled.special_wiring[0].wiring.in_file());
        assert!(!kept.special_wiring[0].wiring.in_file());
        assert_eq!(spilled, kept);
    }

    #[test]
    fn wiring_that_cannot_be_written_out_fails_the_read() {
        let src = with_supply(50);
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let gone = dir.path().join("gone");
        let (def, s) = read_streamed(src.as_bytes(), "t.def", None, Some(&gone));
        assert!(s.failed());
        let diags = s.finish(def).0.err().unwrap_or_default();
        assert!(
            diags
                .iter()
                .any(|d| d.message.contains("net `VDD` to the scratch folder")),
            "{diags:#?}"
        );
    }

    #[test]
    fn a_batch_holds_the_nets_of_its_text() {
        let src = text(120, true, "");
        let (def, mut s) = read_streamed(src.as_bytes(), "t.def", None, None);
        let def = def.unwrap_or_else(|| panic!("no model"));
        assert_eq!(def.nets.as_deref().map(<[Net]>::len), Some(0));
        s.batch = 500;
        let mut names = Vec::new();
        while let Some(b) = s.next(&def) {
            assert!(b.nets.len() < 20, "{}", b.nets.len());
            for n in &b.nets {
                names.push(n.name.value.name.clone());
                let conns = if n.name.value.name == "odd" { 1 } else { 3 };
                assert_eq!(b.conns_of(n).len(), conns);
            }
        }
        assert_eq!(names.len(), 121);
        assert!(names.iter().any(|n| n == "n3"));
        let (result, _) = s.finish(Some(def));
        assert!(result.is_ok(), "{result:#?}");
    }
}
