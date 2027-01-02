//! `elaborate` of a VHDL design with `craft-downto`, in this process: the sources read by `downto`,
//! and what it says of them as diagnostics.
//!
//! No command calls it: the VHDL of a design is read by the GHDL worker.

use std::collections::BTreeMap;

use craft_api::diag::{Code, Diagnostic, Location, text_index};
use craft_downto::{
    Failure, Finding, Library, Note, NoteKind, Options, Refused, Severity, Source, Unsupported,
    VhdlStd,
};
use craft_frontend::codes::{
    DOWNTO_ERROR, DOWNTO_FAULT, DOWNTO_SETTING, DOWNTO_SIZE, DOWNTO_TOP, DOWNTO_UNSUPPORTED,
    DOWNTO_WARNING, RTL0301, VHDL_ARCHITECTURE, VHDL_DIVISION, VHDL_DRIVERS_MERGED,
    VHDL_ENUM_BINARY, VHDL_METAVALUE, VHDL_REGIONS_SKIPPED, VHDL_RELAXED, VHDL_UNDRIVEN,
};
use craft_frontend::exchange::bundle::SlangOptions;
use craft_frontend::lower::{Lowered, Peaks};
use craft_frontend::rtl::Rtl;
use craft_frontend::vhdl::VhdlOptions;
use craft_kernel::Ctx;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::elaborate::{ElaborateParams, Elaborated, is_identifier, sources};
use super::reader::{finish, folded, span};

/// The `format` member of every request.
const FORMAT: &str = "sc-downto-request";
/// The `version` member of every request.
const VERSION: u32 = 1;

/// All that the reader takes from the sources and the settings of a run. Its bytes are the recorded
/// request of the design, so the same Word IR can be made from them again with the same cells and
/// black boxes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    format: String,
    version: u32,
    /// The VHDL sources in the order of analysis.
    sources: Vec<SourceText>,
    /// The tops as the run names them, `entity` or `library.entity`.
    top: Vec<String>,
    /// The values for generics of the top.
    generics: Vec<Generic>,
    options: ReadOptions,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct SourceText {
    library: String,
    path: String,
    text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Generic {
    name: String,
    value: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ReadOptions {
    std: VhdlStd,
    relaxed: bool,
    translate_off: bool,
}

impl Request {
    /// The request for the VHDL sources of `rtl`.
    #[must_use]
    pub fn new(
        rtl: &Rtl,
        top: &[String],
        generics: &[(String, String)],
        vhdl: VhdlOptions,
        translate_off: bool,
    ) -> Request {
        let sources = rtl.vhdl_sources().into_iter();
        let generics = generics.iter().cloned();
        Request {
            format: FORMAT.to_owned(),
            version: VERSION,
            sources: sources
                .map(|(library, path, text)| SourceText {
                    library: library.to_owned(),
                    path: path.to_owned(),
                    text: text.to_owned(),
                })
                .collect(),
            top: top.to_vec(),
            generics: generics
                .map(|(name, value)| Generic { name, value })
                .collect(),
            options: ReadOptions {
                std: vhdl.std,
                relaxed: vhdl.relaxed,
                translate_off,
            },
        }
    }

    /// The request of the recorded `bytes`.
    ///
    /// # Errors
    /// The reason in words that `bytes` are no request of this version.
    pub fn parse(bytes: &[u8]) -> Result<Request, String> {
        let request: Request = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if (request.format.as_str(), request.version) != (FORMAT, VERSION) {
            return Err(format!(
                "the format `{}` of version {} is not `{FORMAT}` of version {VERSION}",
                request.format, request.version
            ));
        }
        Ok(request)
    }

    /// The bytes to record: canonical JSON without white space.
    #[must_use]
    #[allow(
        clippy::missing_panics_doc,
        reason = "a struct of strings, numbers and booleans always has a JSON form"
    )]
    pub fn bytes(&self) -> Vec<u8> {
        #[allow(
            clippy::expect_used,
            reason = "a struct of strings, numbers and booleans always has a JSON form"
        )]
        serde_json::to_vec(self).expect("a request has a JSON form")
    }

    /// The Word IR of the request with the cells and black boxes of `library`.
    ///
    /// # Errors
    /// Every reason that there is no Word IR, in the order of the sources: `RTL0448`, `RTL0451` to
    /// `RTL0454`, `RTL0467`, or a code of a component or an entity that stands for a library cell.
    /// The warnings of `downto` are among them (`RTL0449`), and the notes of the relaxed rules
    /// (`RTL0450`) and of the skipped regions (`RTL0459`) are first.
    pub fn read(&self, library: Library<'_>) -> Result<Lowered, Vec<Diagnostic>> {
        let (of, entity) = self.top().map_err(|e| vec![e])?;
        let sources = self.sources.iter();
        let sources: Vec<Source<'_>> = sources
            .map(|s| Source {
                library: &s.library,
                path: &s.path,
                text: &s.text,
            })
            .collect();
        let generics = self.generics.iter();
        let generics: Vec<_> = generics
            .map(|g| (g.name.clone(), g.value.clone()))
            .collect();
        let options = Options {
            std: self.options.std,
            relaxed: self.options.relaxed,
            translate_off: self.options.translate_off,
            generics: &generics,
            library,
        };
        let places = Places::new(&sources);
        let mut diags = Vec::new();
        if self.options.relaxed {
            let message = "the relaxed rules are on: forms that IEEE Std 1076-2008 does not allow \
                           are accepted, some of them with a warning";
            diags.push(Diagnostic::new(VHDL_RELAXED, message));
        }
        let read = craft_downto::word(&sources, of, entity, options);
        let skipped = read
            .as_ref()
            .map_or_else(|r| r.skipped, |done| done.skipped);
        if skipped > 0 {
            let regions = if skipped == 1 { "region" } else { "regions" };
            let message = format!(
                "text between a start and an end comment is skipped: {skipped} {regions} skipped"
            );
            diags.push(Diagnostic::new(VHDL_REGIONS_SKIPPED, message));
        }
        match read {
            Ok(done) => {
                let findings = done.findings.into_iter().map(|f| places.finding(f));
                let others = done.unused.into_iter().chain(done.pads);
                let others = others.map(|d| places.placed(d));
                let all = findings
                    .chain(others)
                    .map(|(order, diag)| (order, diag, false));
                let notes = done.notes.into_iter().map(|n| places.note(n));
                diags.extend(in_order(all.chain(notes).collect()));
                Ok(Lowered {
                    ir: done.ir,
                    tops: vec![done.top],
                    parameter_sets: done.parameter_sets,
                    diags,
                    peaks: Peaks::default(),
                })
            }
            Err(refused) => {
                diags.extend(places.refused(refused));
                Err(diags)
            }
        }
    }

    /// The library of the top, if it names one, and the entity.
    fn top(&self) -> Result<(Option<&str>, &str), Diagnostic> {
        let setting = |message: String| Err(Diagnostic::new(DOWNTO_SETTING, message));
        if self.options.std != VhdlStd::Vhdl2008 {
            return setting(format!(
                "`downto` reads IEEE Std 1076-2008 only: set `frontend.vhdl_std` to `{}`, not to `{}`",
                VhdlStd::Vhdl2008.name(),
                self.options.std.name()
            ));
        }
        let [top] = self.top.as_slice() else {
            return setting(format!(
                "`downto` elaborates one top entity, and `top` names {}: {}",
                self.top.len(),
                self.top.join(", ")
            ));
        };
        // A dot in an extended identifier is a part of the name.
        match top.split_once('.') {
            Some((library, entity)) if !top.starts_with('\\') => Ok((Some(library), entity)),
            _ => Ok((None, top)),
        }
    }
}

/// `elaborate` with the parameters `p` on the VHDL sources of the design, read by `craft-downto`.
///
/// # Errors
/// As [`Request::read`], the errors of the command for its parameters, of the cancellation, and of
/// the passes after the reading. The design is then as it was.
pub fn elaborate(ctx: &mut Ctx, p: &ElaborateParams) -> Result<Elaborated, Diagnostic> {
    // An entry names an entity as `top` does: `entity` or `library.entity`.
    let is_entity = |name: &str| name.splitn(2, '.').all(is_identifier);
    let (generics, black_boxes) = p.checked(is_entity)?;
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let rtl = sources(design)?;
    if rtl.has_sv() {
        let message = "`downto` does not take a design with SystemVerilog or Verilog sources";
        return Err(Diagnostic::new(DOWNTO_SETTING, message));
    }
    let vhdl = VhdlOptions::from_knobs(&ctx.env.knobs)?;
    let translate_off = SlangOptions::from_knobs(&ctx.env.knobs)?.translate_off;
    let request = Request::new(rtl, &p.top, &generics, vhdl, translate_off);
    let job = ctx.env.job.clone();
    job.check()?;
    let library = Library {
        libs: design.libs.as_deref(),
        black_boxes: &black_boxes,
    };
    finish(ctx, request.read(library), &request.bytes(), &job)
}

/// A place in the order of the sources: the position of the file and the bytes. The files that
/// `downto` brings with it are after the sources.
type Order = (usize, usize, usize);

/// The diagnostics in the order of their places and [`folded`], where the flag stands for an object.
fn in_order(mut diags: Vec<(Order, Diagnostic, bool)>) -> Vec<Diagnostic> {
    diags.sort_by_key(|(order, ..)| *order);
    let diags = diags
        .into_iter()
        .map(|(_, diag, is_of_object)| (diag, is_of_object));
    folded(diags.collect())
}

/// The name of a file that `downto` brings with it, for the end of a message.
fn bundled(path: &str) -> String {
    format!("(in `{path}` of `downto`)")
}

/// The sources by position and by path.
struct Places<'a> {
    positions: BTreeMap<&'a str, usize>,
}

impl<'a> Places<'a> {
    fn new(sources: &'a [Source<'a>]) -> Self {
        let paths = sources.iter().map(|s| s.path);
        let positions = paths.enumerate().map(|(at, path)| (path, at)).collect();
        Places { positions }
    }

    /// The diagnostic `code` at the bytes `range` of `path`, which the message names when the file
    /// is not one of the sources.
    fn at(
        &self,
        code: Code,
        message: String,
        (path, range): (&str, std::ops::Range<usize>),
    ) -> (Order, Diagnostic) {
        let position = self.positions.get(path).copied();
        let order = (position.unwrap_or(usize::MAX), range.start, range.end);
        let diag = if position.is_some() {
            Diagnostic::new(code, message).at(span(path, range))
        } else {
            Diagnostic::new(code, format!("{message} {}", bundled(path)))
        };
        (order, diag)
    }

    fn finding(&self, finding: Finding) -> (Order, Diagnostic) {
        let d = finding.diagnostic;
        let code = match d.severity {
            Severity::Error => DOWNTO_ERROR,
            // `downto` has the severity of a note and gives it to nothing.
            Severity::Warning | Severity::Note => DOWNTO_WARNING,
        };
        let mut message = d.message;
        let mut more: Vec<Location> = Vec::new();
        for ((at, text), path) in d.related.into_iter().zip(&finding.related) {
            message = format!("{message}; {text}");
            if self.positions.contains_key(&**path) {
                more.push(span(&**path, at.range));
            } else {
                message = format!("{message} {}", bundled(path));
            }
        }
        let (order, diag) = self.at(code, message, (&finding.path, d.span.range));
        let diag = diag.with_payload(json!({"downto": d.code}));
        (order, more.into_iter().fold(diag, Diagnostic::at))
    }

    fn note(&self, note: Note) -> (Order, Diagnostic, bool) {
        let code = match note.kind {
            NoteKind::Architecture => VHDL_ARCHITECTURE,
            NoteKind::Encoding => VHDL_ENUM_BINARY,
            NoteKind::Ignored => RTL0301,
            NoteKind::Undriven => VHDL_UNDRIVEN,
            NoteKind::Merged => VHDL_DRIVERS_MERGED,
            NoteKind::Comparison | NoteKind::Metavalue => VHDL_METAVALUE,
            NoteKind::Division => VHDL_DIVISION,
        };
        let (order, diag) = self.at(code, note.message, (&note.path, note.range));
        (order, diag, note.is_of_object)
    }

    fn unsupported(&self, found: Unsupported) -> (Order, Diagnostic) {
        let message = format!("not supported: {}", found.construct);
        self.at(DOWNTO_UNSUPPORTED, message, (&found.path, found.range))
    }

    /// The reasons of `refused`, with at least one error, and the findings beside them.
    fn refused(&self, refused: Refused) -> Vec<Diagnostic> {
        let Refused {
            failure,
            cells,
            findings,
            skipped: _,
        } = refused;
        let mut all: Vec<_> = findings.into_iter().map(|f| self.finding(f)).collect();
        all.extend(cells.into_iter().map(|d| self.placed(d)));
        match failure {
            Failure::Request(why) => all.push(self.placed(Diagnostic::new(DOWNTO_TOP, why))),
            Failure::Size(why) => all.push(self.placed(Diagnostic::new(DOWNTO_SIZE, why))),
            Failure::Sources(findings) => {
                let is_error = |f: &Finding| f.diagnostic.severity == Severity::Error;
                if !findings.iter().any(is_error) {
                    let why = "`downto` gives no design and no error";
                    all.push(self.placed(Diagnostic::new(DOWNTO_FAULT, why)));
                }
                all.extend(findings.into_iter().map(|f| self.finding(f)));
            }
            Failure::Unsupported(uses) => {
                all.extend(uses.into_iter().map(|u| self.unsupported(u)));
            }
            Failure::Cells(diags) | Failure::Pads(diags) => {
                all.extend(diags.into_iter().map(|d| self.placed(d)));
            }
            Failure::Word(diag) => all.push(self.placed(diag)),
            Failure::Internal(why) => all.push(self.placed(Diagnostic::new(DOWNTO_FAULT, why))),
        }
        let all = all.into_iter().map(|(order, diag)| (order, diag, false));
        in_order(all.collect())
    }

    /// A diagnostic with the order of its first place. One without a place is before the others.
    fn placed(&self, diag: Diagnostic) -> (Order, Diagnostic) {
        let order = match diag.locations.first() {
            Some(Location::Span { file, start, end }) => {
                let position = self.positions.get(&**file).copied();
                let position = position.unwrap_or(usize::MAX);
                (position, text_index(*start), text_index(*end))
            }
            _ => (0, 0, 0),
        };
        (order, diag)
    }
}

#[cfg(test)]
mod tests {
    use craft_downto::Failure;

    use super::*;

    const SOURCES: [Source<'static>; 2] = [
        Source {
            library: "work",
            path: "z.vhd",
            text: "package p is end;",
        },
        Source {
            library: "work",
            path: "a.vhd",
            text: "package q is end;",
        },
    ];

    fn refused(path: &str, range: std::ops::Range<usize>) -> Unsupported {
        Unsupported {
            construct: "this".to_owned(),
            path: path.into(),
            range,
        }
    }

    /// The code, the message and the places of each diagnostic of `failure`.
    fn said(failure: Failure) -> Vec<(String, String, Vec<Location>)> {
        let diags = Places::new(&SOURCES).refused(failure.into());
        let parts = |d: Diagnostic| (d.code().as_str().to_owned(), d.message, d.locations);
        diags.into_iter().map(parts).collect()
    }

    #[test]
    fn a_fault_of_the_reader_is_an_error_with_its_text() {
        let why = "internal error in the VHDL frontend: gone".to_owned();
        assert_eq!(
            said(Failure::Internal(why.clone())),
            [("RTL0454".to_owned(), why, vec![])]
        );
    }

    #[test]
    fn sources_that_are_too_large_have_a_code_of_their_own() {
        let why = "too many source files".to_owned();
        assert_eq!(
            said(Failure::Size(why.clone())),
            [("RTL0467".to_owned(), why, vec![])]
        );
    }

    #[test]
    fn a_failure_without_an_error_has_one() {
        let message = "`downto` gives no design and no error".to_owned();
        assert_eq!(
            said(Failure::Sources(Vec::new())),
            [("RTL0454".to_owned(), message, vec![])]
        );
    }

    /// `downto` has a severity that it gives to nothing, which is no silence here.
    #[test]
    fn a_finding_that_is_no_error_is_a_warning() {
        let bad = [Source {
            text: "entity t is end; architecture a of t is begin x <= 1; end;",
            ..SOURCES[0]
        }];
        let Err(Failure::Sources(mut all)) =
            craft_downto::elaborate(&bad, "work", "t", Options::default())
        else {
            panic!("an unknown name is no error");
        };
        for (severity, code) in [
            (Severity::Error, "RTL0448"),
            (Severity::Warning, "RTL0449"),
            (Severity::Note, "RTL0449"),
        ] {
            all[0].diagnostic.severity = severity;
            let (_, diag) = Places::new(&SOURCES).finding(all[0].clone());
            assert_eq!(diag.code().as_str(), code);
        }
    }

    /// The order is that of the sources and not that of their paths, equal errors stay, and a place
    /// in a file of `downto` is a part of the message.
    #[test]
    fn refusals_are_in_the_order_of_the_sources() {
        let uses = vec![
            refused("ieee/p.vhdl", 0..1),
            refused("a.vhd", 3..4),
            refused("a.vhd", 1..4),
            refused("z.vhd", 8..9),
        ];
        let code = "RTL0451".to_owned();
        let text = "not supported: this".to_owned();
        let at = |path: &str, range| (code.clone(), text.clone(), vec![span(path, range)]);
        assert_eq!(
            said(Failure::Unsupported(uses)),
            [
                at("z.vhd", 8..9),
                at("a.vhd", 1..4),
                at("a.vhd", 3..4),
                (
                    code.clone(),
                    format!("{text} (in `ieee/p.vhdl` of `downto`)"),
                    vec![]
                ),
            ]
        );
    }
}
