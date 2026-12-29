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

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use super::{Folds, Met, Reader, Tally, Tok};
use crate::model::Def;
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
/// bytes or more. The result is that of one reader.
#[expect(
    clippy::disallowed_methods,
    reason = "the results are joined and taken in, in a fixed order"
)]
pub(super) fn read<'a>(
    src: &'a [u8],
    file: &'a str,
    step: usize,
    release: Option<Release<'a>>,
    min: usize,
) -> (ReadResult<Def>, Met, Split) {
    let one = || {
        let mut r = Reader::new(src, file);
        r.release = release;
        r.step = step;
        super::read_from(r, file)
    };
    if src.len() < min {
        let (result, met) = one();
        return (result, met, Split::One);
    }
    let unwanted = AtomicBool::new(false);
    let read = std::thread::scope(|s| {
        let unwanted = &unwanted;
        let (to_main, cuts) = mpsc::channel();
        let (to_part, starts) = mpsc::channel();
        s.spawn(move || {
            let at = line_with(src, 0, b"SPECIALNETS", release, unwanted);
            let _ = to_part.send(at);
            let end = b"END SPECIALNETS";
            let cut = at.and_then(|at| {
                let to = line_with(src, at, end, release, unwanted)? + end.len();
                Some(Cut { at, to })
            });
            let _ = to_main.send(cut);
        });
        let part = s.spawn(move || section(src, file, step, release, &starts, unwanted));
        let mut r = Reader::new(src, file);
        r.release = release;
        r.step = step;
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
        let (result, met) = super::finished(r, halted, file);
        return (result, met, split);
    }
    let (result, met) = one();
    (result, met, Split::Again)
}

/// The start of the first line from `from` that is `word` and a blank. The text is given
/// back as the scan goes.
fn line_with(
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
            release(at..end);
        }
        if let Some(p) = found {
            return Some(p + 1);
        }
        at = end;
    }
    None
}

/// The second reader: the header statements, then the section at the start that the scan
/// sends.
fn section<'a>(
    src: &'a [u8],
    file: &'a str,
    step: usize,
    release: Option<Release<'a>>,
    starts: &mpsc::Receiver<Option<usize>>,
    unwanted: &'a AtomicBool,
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
    r.stop = Some(unwanted);
    let k: Tok = r.next().ok()??;
    if k.start != at || !r.word_is(k, "SPECIALNETS") {
        return None;
    }
    r.top(k).ok()?;
    let end = r.sc.rest();
    Some(Part { reader: r, end })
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

impl<'a> Reader<'a> {
    /// Takes in the section that `part` read, as if this reader had read it where it went
    /// past. False when the two do not fit.
    fn absorb(&mut self, part: Part<'a>, taken: &Taken) -> bool {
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
        self.wire_names = names;
        self.special_wiring = special_wiring;
        self.special_supplies = p.special_supplies;
        self.folds.absorb(p.folds);
        let at = taken.diags.min(self.diags.len());
        self.diags.splice(at..at, p.diags);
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
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sc-io/testdata/def");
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
}
