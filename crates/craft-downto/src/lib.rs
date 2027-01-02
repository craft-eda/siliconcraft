//! The VHDL frontend on the `downto` library, linked in-process.
//!
//! [`elaborate`] analyses VHDL-2008 sources (IEEE Std 1076-2008), elaborates one top entity
//! with the `design` stage of `downto` and returns the name and the ports of the top unit.
//! [`word`] gives the Word IR of the whole design, from the `word` stage of `downto`. Both run on a
//! thread of their own, and a panic there is a [`Failure::Internal`].

mod guard;
mod lower;
mod regions;
mod top;
mod vhdl;

use craft_api::diag::Diagnostic as WordFault;
pub use craft_frontend::cells::{BlackBox, Library};
pub use craft_frontend::vhdl::VhdlStd;
use craft_word::{WModuleId, WordIr};
use downto::SourceId;
use downto::api::{ArchDefault, ElabRequest, FIRST_BUNDLED_FILE, Session};
pub use downto::api::{Diagnostic, Severity};
pub use downto::design::Mode;
use downto::word::WordLimits;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

/// A VHDL source file.
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    /// The library the file is analysed into, such as `work`.
    pub library: &'a str,
    /// The logical path, which names the file in diagnostics.
    pub path: &'a str,
    /// The text.
    pub text: &'a str,
}

/// How the sources are read.
#[derive(Clone, Copy, Debug)]
pub struct Options<'a> {
    /// The VHDL language standard. `downto` reads only [`VhdlStd::Vhdl2008`], the default; another
    /// one is a [`Failure::Request`].
    pub std: VhdlStd,
    /// Accept the forms outside the text of the standard that `downto` lists as its deviations,
    /// some with a warning. On by default; off is the strict mode of `downto`, where each is an
    /// error.
    pub relaxed: bool,
    /// Skip the text between a `--` comment such as `synthesis translate_off` and its
    /// `translate_on`. Every place in the sources stays as it is. Off by default. When it is on, a
    /// directive without its other half is a [`Failure::Unsupported`].
    pub translate_off: bool,
    /// The values of generic constants of the top entity, by name: of a scalar type a literal as
    /// the attribute `value` reads it (IEEE 1076-2008 16.2.2), of a string or bit vector its
    /// characters without quotes. A name or value that does not fit is a [`Failure::Request`].
    pub generics: &'a [(String, String)],
    /// The cells that components without a design entity and entities of the sources can stand
    /// for. Only [`word`] reads it.
    pub library: Library<'a>,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            std: VhdlStd::Vhdl2008,
            relaxed: true,
            translate_off: false,
            generics: &[],
            library: Library::default(),
        }
    }
}

/// A diagnostic of `downto` with the path of its file. A source id in it is the position of
/// the file in the sources of the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The path of the file that the diagnostic is in.
    pub path: Arc<str>,
    /// The diagnostic.
    pub diagnostic: Diagnostic,
    /// The path of the file of each further place in the diagnostic, in their order: one of the
    /// caller's or one that `downto` brings with it.
    pub related: Vec<Arc<str>>,
}

/// A port of the top unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Port {
    /// The name, in lower case unless it is an extended identifier.
    pub name: String,
    /// The mode (IEEE 1076-2008 6.5.2).
    pub mode: Mode,
}

/// The top unit of an elaborated design. Names are in lower case unless they are extended
/// identifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Top {
    /// The library of the entity.
    pub library: String,
    /// The entity.
    pub entity: String,
    /// The architecture that was elaborated.
    pub architecture: String,
    /// The ports in the order of the port clause.
    pub ports: Vec<Port>,
    /// The warnings and notes of the elaboration.
    pub findings: Vec<Finding>,
}

/// The Word IR of an elaborated design.
#[derive(Debug)]
pub struct Elaborated {
    /// One module for each unit of the design, a unit after those it instantiates.
    pub ir: WordIr,
    /// The module of the top entity.
    pub top: WModuleId,
    /// `(module, entity)` for each module that is not the first of its entity, sorted: the entity
    /// with other values of its generics, other subtypes of its ports or another architecture.
    pub parameter_sets: Vec<(String, String)>,
    /// The warnings and notes of `downto`.
    pub findings: Vec<Finding>,
    /// What the lowering found, in the order of the sources.
    pub notes: Vec<Note>,
    /// A warning for each entry of the black boxes that names nothing of the design.
    pub unused: Vec<WordFault>,
    /// A note for each port of mode `in` or `out` that is on a pad wire and so is an `inout` port
    /// of its module.
    pub pads: Vec<WordFault>,
    /// The regions that [`Options::translate_off`] skipped.
    pub skipped: usize,
}

/// A remark on how a construct is lowered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// What it is about.
    pub kind: NoteKind,
    /// The message names the signal, variable, type or entity at the place, so an equal note at
    /// another place is about another one.
    pub is_of_object: bool,
    /// The remark in words.
    pub message: String,
    /// The path of the file, one of the caller's.
    pub path: Arc<str>,
    /// The bytes of the construct in the text of the file.
    pub range: Range<usize>,
}

/// What a [`Note`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoteKind {
    /// An entity has several architectures, and the last one is used because nothing names one
    /// (IEEE 1076-2008 7.3.3).
    Architecture,
    /// The encoding of an enumeration type.
    Encoding,
    /// A construct that is not hardware and is left out: a delay, an assertion, an attribute, the
    /// initial value of a signal that is driven or of a register, the wait before the first run of
    /// a process, or the delta cycles of a clock that the design drives.
    Ignored,
    /// A signal or variable has bits that nothing drives and that have no initial value.
    Undriven,
    /// Several drivers of a signal have one value.
    Merged,
    /// A static metavalue decides a comparison (IEEE 1076-2008 16.8.2.4.4), or the source asks
    /// whether a bus that can be off is `'Z'`, which the hardware takes as driven.
    Comparison,
    /// A static metavalue becomes a number: the result of a function of a package, or the
    /// asynchronous value of a register.
    Metavalue,
    /// A division by a constant 0, whose result is undefined.
    Division,
}

/// Why there is no result.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// The request does not fit the sources, for example a top entity that is not there.
    Request(String),
    /// There are more sources, or longer ones, than the frontend can count.
    Size(String),
    /// The sources have errors: every diagnostic, warnings and notes included.
    Sources(Vec<Finding>),
    /// The sources use constructs that have no form in the result: every use, so that nothing is
    /// left out in silence. [`elaborate`] gives it only for a port of mode `linkage` of
    /// the top unit and for a directive of [`Options::translate_off`] without its other half.
    Unsupported(Vec<Unsupported>),
    /// Components or entities that stand for a library cell have none or do not fit it: the errors
    /// of [`craft_frontend::cells`].
    Cells(Vec<WordFault>),
    /// Logic or a part of a port is on a pad wire, or two pads are on one: the errors of
    /// [`craft_frontend::pads`], in the order of the sources.
    Pads(Vec<WordFault>),
    /// The Word IR refuses an op, for example one that is too wide.
    Word(WordFault),
    /// A fault of `downto` or of this crate, which says nothing about the sources: the text of a
    /// panic, a part of the design without a result and without a reason, or no thread to run on.
    Internal(String),
}

/// Why [`word`] gives no Word IR, with what `downto` found before the lowering stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    /// The reason.
    pub failure: Failure,
    /// Beside [`Failure::Unsupported`] the errors of [`Failure::Cells`]: what the components and
    /// entities that stand for a library cell do not fit does not depend on the refused uses.
    pub cells: Vec<WordFault>,
    /// The warnings and notes of `downto` beside the reason, such as the limit that left a value
    /// unknown. One that a use in [`Failure::Unsupported`] already says is not in them. Empty for
    /// [`Failure::Sources`], which has every diagnostic.
    pub findings: Vec<Finding>,
    /// A warning for each entry of the black boxes whose name no unit and no component of the
    /// design has. An entry that the reason can hide is not in them.
    pub unused: Vec<WordFault>,
    /// The regions that [`Options::translate_off`] skipped.
    pub skipped: usize,
}

impl From<Failure> for Refused {
    fn from(failure: Failure) -> Self {
        Self {
            failure,
            cells: Vec::new(),
            findings: Vec::new(),
            unused: Vec::new(),
            skipped: 0,
        }
    }
}

/// The use of a construct that is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// The construct in words, with the reason where `downto` gives one.
    pub construct: String,
    /// The path of the file, one of the caller's or of a bundled package.
    pub path: Arc<str>,
    /// The bytes of the construct in the text of the file.
    pub range: Range<usize>,
}

/// The refusal of a port that has no direction (IEEE 1076-2008 6.5.2).
const LINKAGE: &str = "port of mode linkage";

/// How the codes of the warnings begin that say what the word stage of `downto` refuses.
const REFUSAL: &str = "DT07";

/// Elaborates the entity or configuration `entity` of `library` from `sources`. Without a library
/// it is the one of the sources that has it.
///
/// # Errors
///
/// [`Failure::Request`] when the top is not in the sources, when several libraries have it and none
/// is given, or when `downto` does not read the standard of the options, [`Failure::Size`] when the
/// sources are too large, [`Failure::Sources`] when `downto` reports an error or gives no top unit,
/// or when the top has no architecture, [`Failure::Unsupported`] when the top unit has a port of
/// mode `linkage` or a directive has no other half, and [`Failure::Internal`] when the frontend
/// panics.
pub fn elaborate<'a>(
    sources: &[Source<'_>],
    library: impl Into<Option<&'a str>>,
    entity: &str,
    options: Options<'_>,
) -> Result<Top, Failure> {
    let library = library.into();
    let (top, _) = read(sources, options, |sources| {
        let session = session(sources, options.relaxed)?;
        let library = top::library(&session, sources, library, entity)?;
        let report = session
            .design(&request(library, entity, options)?)
            .map_err(|why| top::failure(&session, sources, (library, entity), why))?;
        let (design, findings) = (report.design, without_error(&session, report.diagnostics)?);
        let Some(top) = design.top else {
            return Err(Failure::Sources(findings));
        };
        let du = &design.units[top.index()];
        let unit = &du.unit;
        let linkage: Vec<Unsupported> = unit
            .ports
            .iter()
            .filter(|port| port.mode == Mode::Linkage)
            .map(|port| {
                let at = du.span(unit.objects[port.object.index()].span);
                Unsupported {
                    construct: LINKAGE.to_owned(),
                    path: design.files[at.file as usize].path.clone(),
                    range: at.start..at.end,
                }
            })
            .collect();
        if !linkage.is_empty() {
            return Err(Failure::Unsupported(linkage));
        }
        Ok(Top {
            library: unit.library.to_string(),
            entity: unit.entity.to_string(),
            architecture: unit.architecture.to_string(),
            ports: unit
                .ports
                .iter()
                .map(|port| Port {
                    name: unit.objects[port.object.index()].name.to_string(),
                    mode: port.mode,
                })
                .collect(),
            findings,
        })
    });
    top
}

/// The Word IR of the design under the entity `entity` of `library`, from the word stage of
/// `downto`.
///
/// # Errors
///
/// As for [`elaborate`]; [`Failure::Unsupported`] when `downto` refuses a part of the design or
/// the design uses a construct that is not lowered, [`Failure::Cells`] when a component or an entity
/// that stands for a library cell does not fit it, [`Failure::Pads`] when logic is on a pad wire,
/// and [`Failure::Word`] when the Word IR refuses an op. The warnings of `downto` come with it.
pub fn word<'a>(
    sources: &[Source<'_>],
    library: impl Into<Option<&'a str>>,
    entity: &str,
    options: Options<'_>,
) -> Result<Elaborated, Refused> {
    let library = library.into();
    let (read, skipped) = read(sources, options, |sources| {
        for source in sources {
            check_length(source.path, source.text.len())?;
        }
        let session = session(sources, options.relaxed)?;
        let library = top::library(&session, sources, library, entity)?;
        let report = session
            .word(&request(library, entity, options)?, WordLimits::default())
            .map_err(|why| top::failure(&session, sources, (library, entity), why))?;
        let mut diagnostics = report.diagnostics;
        if (diagnostics.iter()).any(|(_, d)| d.severity == Severity::Error) {
            // With an error the word stage refuses every process for that reason.
            diagnostics.retain(|(_, d)| !d.code.starts_with(REFUSAL));
        }
        let findings = without_error(&session, diagnostics)?;
        if report.design.top.is_none() {
            return Err(Failure::Sources(findings));
        }
        let index = session.units();
        let lowered = lower::lower(
            &report.design,
            report.units,
            &index.units,
            sources,
            options.library,
        );
        Ok((lowered, findings))
    });
    let (lowered, findings) = read.map_err(|failure| Refused {
        skipped,
        ..failure.into()
    })?;
    match lowered {
        Ok(lowered) => Ok(Elaborated {
            ir: lowered.ir,
            top: lowered.top,
            parameter_sets: lowered.parameter_sets,
            findings,
            notes: lowered.notes,
            unused: lowered.unused,
            pads: lowered.pads,
            skipped,
        }),
        Err(left) => Err(Refused {
            findings: beside(findings, &left.failure),
            failure: left.failure,
            cells: left.cells,
            unused: left.unused,
            skipped,
        }),
    }
}

/// The findings without the warnings on what `downto` refuses that `failure` has as uses.
fn beside(mut findings: Vec<Finding>, failure: &Failure) -> Vec<Finding> {
    let Failure::Unsupported(uses) = failure else {
        return findings;
    };
    let places: BTreeSet<_> = uses
        .iter()
        .map(|u| (&*u.path, u.range.start, u.range.end))
        .collect();
    findings.retain(|f| {
        let range = &f.diagnostic.span.range;
        !f.diagnostic.code.starts_with(REFUSAL)
            || !places.contains(&(&*f.path, range.start, range.end))
    });
    findings
}

/// Runs `work` in [`guard::run`] on the sources as `options` says to read them. The number is that
/// of the regions that are skipped.
fn read<T: Send>(
    sources: &[Source<'_>],
    options: Options<'_>,
    work: impl FnOnce(&[Source<'_>]) -> Result<T, Failure> + Send,
) -> (Result<T, Failure>, usize) {
    let year = match options.std {
        VhdlStd::Vhdl2008 => None,
        VhdlStd::Vhdl1993 => Some(1993),
        VhdlStd::Vhdl2019 => Some(2019),
    };
    if let Some(year) = year {
        let why = format!(
            "the VHDL frontend does not read IEEE Std 1076-{year}, only IEEE Std 1076-2008 \
             (`vhdl-2008`)"
        );
        return (Err(Failure::Request(why)), 0);
    }
    if !options.translate_off {
        return (guard::run(|| work(sources)), 0);
    }
    let without_regions = guard::run(|| {
        let mut texts = Vec::with_capacity(sources.len());
        let (mut unbalanced, mut skipped) = (Vec::new(), 0);
        for source in sources {
            match regions::skip(source) {
                Ok((text, regions)) => {
                    texts.push(text);
                    skipped += regions;
                }
                Err(errors) => unbalanced.extend(errors),
            }
        }
        if !unbalanced.is_empty() {
            return Err(Failure::Unsupported(unbalanced));
        }
        Ok((texts, skipped))
    });
    let (texts, skipped) = match without_regions {
        Ok(done) => done,
        Err(failure) => return (Err(failure), 0),
    };
    let read = sources.iter().zip(&texts);
    let read: Vec<Source<'_>> = read
        .map(|(source, text)| Source { text, ..*source })
        .collect();
    (guard::run(|| work(&read)), skipped)
}

/// Refuses a source whose places do not fit in the 32 bits that a place of the Word IR has.
fn check_length(path: &str, bytes: usize) -> Result<(), Failure> {
    match u32::try_from(bytes) {
        Ok(_) => Ok(()),
        Err(_) => Err(Failure::Size(format!(
            "{path}: a source of {bytes} bytes, more than 32 bits can count"
        ))),
    }
}

/// A name of VHDL by which equal ones are equal: only an extended identifier has a case (IEEE
/// 1076-2008 15.4).
fn folded(name: &str) -> String {
    if name.starts_with('\\') {
        name.to_owned()
    } else {
        name.to_lowercase()
    }
}

/// What to elaborate: the entity with the generics of the options.
fn request(library: &str, entity: &str, options: Options<'_>) -> Result<ElabRequest, Failure> {
    // `downto` takes the first of two values for one generic, and the other one would be lost.
    let mut names = BTreeSet::new();
    for (name, _) in options.generics {
        if !names.insert(folded(name)) {
            return Err(Failure::Request(format!("generic {name} has two values")));
        }
    }
    Ok(ElabRequest {
        generics: options.generics.to_vec(),
        // The most recently analysed one (IEEE 1076-2008 7.3.3): the sources are in their order.
        arch_default: ArchDefault::LastInFileOrder,
        ..ElabRequest::new(library, entity)
    })
}

/// A session of `downto` with the sources. The file id of a source is its position.
fn session(sources: &[Source<'_>], relaxed: bool) -> Result<Session, Failure> {
    let mut session = Session::default();
    session.set_strict(!relaxed);
    session.set_max_nesting(guard::MAX_NESTING);
    for (i, source) in sources.iter().enumerate() {
        let id = u32::try_from(i)
            .ok()
            .filter(|&id| id < FIRST_BUNDLED_FILE.0)
            .ok_or_else(|| Failure::Size("too many source files".to_owned()))?;
        session.set_file(SourceId(id), source.path, source.library, source.text);
    }
    Ok(session)
}

fn listed(session: &Session, diagnostics: Vec<(Arc<str>, Diagnostic)>) -> Vec<Finding> {
    let all = diagnostics.into_iter().map(|(path, diagnostic)| {
        let related = diagnostic.related.iter();
        let related = related.map(|(at, _)| session.path(at.source).unwrap_or_default());
        Finding {
            path,
            related: related.collect(),
            diagnostic,
        }
    });
    all.collect()
}

/// The diagnostics of a report, which has no error among them.
fn without_error(
    session: &Session,
    diagnostics: Vec<(Arc<str>, Diagnostic)>,
) -> Result<Vec<Finding>, Failure> {
    let findings = listed(session, diagnostics);
    let failed = findings
        .iter()
        .any(|f| f.diagnostic.severity == Severity::Error);
    if failed {
        return Err(Failure::Sources(findings));
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::{Failure, check_length};

    #[test]
    fn a_source_whose_places_need_more_than_32_bits_is_refused() {
        assert_eq!(check_length("top.vhd", 0xffff_ffff), Ok(()));
        assert_eq!(
            check_length("top.vhd", 0x1_0000_0000),
            Err(Failure::Size(
                "top.vhd: a source of 4294967296 bytes, more than 32 bits can count".to_owned()
            ))
        );
    }
}
