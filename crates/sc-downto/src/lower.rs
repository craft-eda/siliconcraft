//! From the word report of `downto` to Word IR.
//!
//! One unit of the design is one module. The units are in the order of the design, each after
//! those it instantiates. Every unit is looked at whole, so one run reports every construct that
//! has no form here, and then there is no Word IR.
//!
//! In a unit, each part of a signal that an item drives has a placeholder first, so the
//! expressions are built in the order of `downto`, each once and after its operands. The
//! placeholders are replaced in the end, in one pass. Nothing here recurses over an expression.

mod cases;
mod emit;
mod expr;
mod nets;
mod ops;
mod packages;
mod shape;
mod slice;
mod state;
mod survey;
mod unit;
mod update;

use downto::design::{Design, SourceSpan};
use downto::word::WordUnit;
use sc_api::diag::Diagnostic;
use sc_word::{WModuleId, WordIr};

use crate::{Failure, Note, NoteKind, Source, Unsupported, regions};
use emit::Place;

/// The part in hand has no form, and [`Log::unsupported`] or [`Build::fault`] says why.
#[derive(Clone, Copy, Debug)]
struct Stop;

type R<T> = Result<T, Stop>;

/// The Word IR with what was found on the way.
pub(crate) struct Lowered {
    pub(crate) ir: WordIr,
    pub(crate) top: WModuleId,
    pub(crate) notes: Vec<Note>,
}

/// What the units share while they are built.
struct Build<'a> {
    ir: WordIr,
    fault: Option<Diagnostic>,
    log: Log<'a>,
}

/// What is found in the sources.
struct Log<'a> {
    design: &'a Design,
    /// How many of the files are of the caller; they come first by id.
    sources: u32,
    unsupported: Vec<Unsupported>,
    notes: Vec<Note>,
}

impl<'a> Log<'a> {
    /// The place of `span` when it is in a source of the caller, not in a bundled package.
    fn place(&self, span: SourceSpan) -> Option<Place<'a>> {
        let file = self.design.files.get(span.file as usize)?;
        (file.id.0 < self.sources).then(|| Place {
            path: &file.path,
            // The caller has checked that the offsets fit.
            start: u32::try_from(span.start).unwrap_or(u32::MAX),
            end: u32::try_from(span.end).unwrap_or(u32::MAX),
        })
    }

    fn report(&mut self, at: Place<'_>, construct: impl Into<String>) {
        self.unsupported.push(Unsupported {
            construct: construct.into(),
            path: at.path.clone(),
            range: at.start as usize..at.end as usize,
        });
    }

    fn note(&mut self, kind: NoteKind, at: Place<'_>, message: impl Into<String>) {
        self.notes.push(Note {
            kind,
            message: message.into(),
            path: at.path.clone(),
            range: at.start as usize..at.end as usize,
        });
    }
}

/// The Word IR of `design`, which has no error, with the words of its units. The id of a source
/// is its position in `sources`.
pub(crate) fn lower(
    design: &Design,
    units: &[WordUnit],
    sources: &[Source<'_>],
) -> Result<Lowered, Failure> {
    let mut build = Build {
        ir: WordIr::new(),
        fault: None,
        log: Log {
            design,
            sources: u32::try_from(sources.len()).unwrap_or(u32::MAX),
            unsupported: sources.iter().flat_map(regions::unskipped).collect(),
            notes: Vec::new(),
        },
    };
    let mut modules = Vec::with_capacity(design.units.len());
    for (du, word) in design.units.iter().zip(units) {
        modules.push(unit::build(&mut build, du, word).ok());
    }
    let Log {
        mut unsupported,
        mut notes,
        ..
    } = build.log;
    if !unsupported.is_empty() {
        unsupported.sort_by(|a, b| {
            let key = |u: &'_ Unsupported| (u.path.clone(), u.range.start, u.range.end);
            (key(a), &a.construct).cmp(&(key(b), &b.construct))
        });
        unsupported.dedup();
        return Err(Failure::Unsupported(unsupported));
    }
    if let Some(fault) = build.fault {
        return Err(Failure::Word(fault));
    }
    let top = design.top.and_then(|top| *modules.get(top.index())?);
    let Some(top) = top else {
        return Err(Failure::Adapter(
            "a part of the design was given up without a report".to_owned(),
        ));
    };
    notes.sort_by(|a, b| {
        let key = |n: &'_ Note| (n.path.clone(), n.range.start, n.range.end, n.kind);
        (key(a), &a.message).cmp(&(key(b), &b.message))
    });
    notes.dedup();
    Ok(Lowered {
        ir: build.ir,
        top,
        notes,
    })
}
