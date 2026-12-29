//! The `SystemVerilog` frontend on the `astli` library, linked in-process.
//!
//! [`elaborate`] preprocesses, parses, checks and elaborates the sources of an [`Rtl`]
//! (IEEE Std 1800-2023), lowers what the tops build to the word-level form of `astli` and gives
//! it as Word IR. One op of `astli` becomes one fixed form of ops, or its value where constant
//! operands decide it ([`sc_word::fold::decide`]). Two forms of `astli` stand for ops that only
//! the Word IR has: a part at a product is an element of an array, and a concatenation with
//! copies of the top bit or with zeros is an extension. Nothing else is recovered here.

mod cells;
mod design;
mod lower;
mod skip;

use astli_ir::Modules;
use sc_api::diag::Diagnostic;
use sc_db::LibSet;
use sc_frontend::cells::BlackBox;
use sc_frontend::rtl::Rtl;
use sc_word::{WModuleId, WordIr};

use lower::survey::Survey;

/// A top module and the values of its parameters.
#[derive(Clone, Copy, Debug)]
pub struct Top<'a> {
    /// The module.
    pub name: &'a str,
    /// Each parameter that is set, by name, with the text of a literal.
    pub parameters: &'a [(String, String)],
}

/// What is read of the sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Skip the text between a comment such as `synthesis translate_off` and the one that ends
    /// it, in the formats [`TRANSLATE_OFF_FORMATS`](sc_frontend::exchange::bundle::TRANSLATE_OFF_FORMATS).
    /// It is the knob `frontend.translate_off` of the slang path, and each region is a finding.
    pub translate_off: bool,
    /// Define `SYNTHESIS` as the request of the slang worker does
    /// ([`SLANG_SETTINGS`](sc_frontend::exchange::bundle::SLANG_SETTINGS)), unless the sources
    /// come with a define of that name. It is the knob `frontend.synthesis_define`.
    pub synthesis_define: bool,
}

/// The cells that modules of the sources can stand for.
///
/// An instance of a module that no source declares is the cell of that name, and so is an
/// instance of an `extern` module (IEEE 1800-2023, 23.5). A module that an entry of the black
/// boxes names, whether it is `extern`, empty or a model, is the cell of the entry.
#[derive(Clone, Copy, Debug, Default)]
pub struct Library<'a> {
    /// The loaded library set.
    pub libs: Option<&'a LibSet>,
    /// The `black_boxes` of `elaborate`.
    pub black_boxes: &'a [BlackBox],
}

/// How much a [`Finding`] matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// The sources have no result.
    Error,
    /// The result may not be what the sources mean.
    Warning,
    /// What the result leaves out.
    Note,
}

/// A place in a source: a file by its logical path and bytes of its text.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    /// The logical path.
    pub path: String,
    /// The first byte. Text that a macro gives is reported at the outermost use of a macro.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

/// What `astli` or the lowering says of the sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// Where it is.
    pub place: Place,
    /// How much it matters.
    pub severity: Severity,
    /// The code of `astli`, or one of [`UNDRIVEN`], [`DEFAULT`], [`IGNORED`], [`SKIPPED`] and
    /// [`UNCLOSED`].
    pub code: &'static str,
    /// The message.
    pub message: String,
}

/// The code of a finding: bits that are read and that nothing drives.
pub const UNDRIVEN: &str = "undriven";
/// The code of a finding: an input port that nothing is connected to reads the default value of
/// its type.
pub const DEFAULT: &str = "default-value";
/// The code of a finding: a part of the sources that has no effect on the logic.
pub const IGNORED: &str = "ignored";
/// The code of a finding: a region of a source that is not read ([`Options::translate_off`]).
pub const SKIPPED: &str = "translate-off";
/// The code of a finding: a comment starts a region to skip and none ends it.
pub const UNCLOSED: &str = "unclosed-translate-off";

/// A construct that has no form in the Word IR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// The construct in words, with the name of what it is about.
    pub construct: String,
    /// Where it is.
    pub place: Place,
}

/// Why there is no Word IR.
#[derive(Clone, Debug)]
pub enum Failure {
    /// The request does not fit the sources, for example a top that is not there.
    Request(String),
    /// The sources have errors: every finding of `astli`, warnings included. A region to skip
    /// that has no end stops before `astli` reads anything, so it comes alone.
    Sources(Vec<Finding>),
    /// The design uses constructs that have no form here: every one, so that nothing is left out
    /// in silence.
    Unsupported(Vec<Unsupported>),
    /// Modules that stand for a library cell have none or do not fit it, and modules with nothing
    /// in them stand for none: the errors of [`sc_frontend::cells`], and those of an `extern`
    /// module.
    Cells(Vec<Diagnostic>),
    /// Logic or a part of a port is on a pad wire, or two pads are on one: the errors of
    /// [`sc_frontend::pads`]. The modules above one with an error are not looked at.
    Pads(Vec<Diagnostic>),
    /// The Word IR refuses an op: a word over its size limit, or a fault of this crate.
    Word(Diagnostic),
}

/// The Word IR of a design.
#[derive(Debug)]
pub struct Elaborated {
    /// The Word IR. It passes no verifier yet: the caller runs [`sc_word::verify()`], which finds
    /// a combinational cycle too.
    pub ir: WordIr,
    /// The Word modules of the tops, in the order of the request.
    pub tops: Vec<WModuleId>,
    /// `(module, definition)` for each module that is not the first of its definition, sorted.
    pub parameter_sets: Vec<(String, String)>,
    /// The warnings and notes, in the order of the files.
    pub findings: Vec<Finding>,
    /// A warning for each entry of the black boxes that names no module of the design.
    pub unused: Vec<Diagnostic>,
    /// The note of each port that is on a pad wire and declared with another direction than
    /// `inout`.
    pub pads: Vec<Diagnostic>,
}

/// Elaborates `rtl`, read as `options` say, from `tops` and gives the Word IR of what they build,
/// with the cells of `library`.
///
/// The sources are one compilation unit or one each, as `Rtl::unit` says. The result does not
/// depend on the number of threads.
///
/// # Errors
///
/// [`Failure::Request`] when the sources hold VHDL, or when a top or a parameter is not there;
/// [`Failure::Sources`] when `astli` reports an error or a region to skip has no end;
/// [`Failure::Cells`] when a module that stands for a library cell does not fit it, or one with
/// outputs has nothing in it; [`Failure::Unsupported`] when a construct has no form in the Word
/// IR; [`Failure::Pads`] when logic is on a pad wire; [`Failure::Word`] when the Word IR refuses an op.
pub fn elaborate(
    rtl: &Rtl,
    options: Options,
    tops: &[Top<'_>],
    library: Library<'_>,
) -> Result<Elaborated, Failure> {
    let read = design::read(rtl, options, library)?;
    let built = read.build(tops)?;
    let modules = Modules::new(&read.elaboration, &built.built);
    let roots = lower::roots(&modules, &built)?;
    let surveys = modules.each(|mut md| {
        modules.settle_resets(&mut md);
        Survey::of(&read, &modules, &md)
    });
    let bound = cells::bind(&read, &built, &modules, &surveys, &roots, library)?;
    let mut findings = read.check(&built, &bound.behind)?;
    if !bound.errors.is_empty() {
        return Err(Failure::Cells(bound.errors));
    }
    let lowered = lower::lower(
        &read,
        &modules,
        &surveys,
        &roots,
        &bound.cells,
        library.libs,
    )?;
    findings.extend(lowered.findings);
    Ok(Elaborated {
        ir: lowered.ir,
        tops: lowered.tops,
        parameter_sets: lowered.parameter_sets,
        findings,
        unused: bound.warnings,
        pads: lowered.pads,
    })
}
