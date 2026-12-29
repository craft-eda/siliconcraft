//! The design of `astli`: the sources read, elaborated and checked.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use astli_parse::{Parsed, parse_expanded};
use astli_preproc::{Build, Session};
use astli_sema::{
    BodyId, Built, Design, Elaboration, FileId, Hir, SymbolRef, TopError, TopSetting,
};
use astli_syntax::SyntaxKind;
use astli_text::{Diagnostic, Origins, Reader, Severity, Span};
use rayon::prelude::*;
use sc_frontend::exchange::bundle::{CompilationUnit, SLANG_SETTINGS};
use sc_frontend::rtl::{FileKind, Rtl};

use crate::skip::skip;
use crate::{Failure, Finding, IGNORED, Library, Options, Place, SKIPPED, Top, UNCLOSED, cells};

/// The sources by path, for `` `include ``.
struct Sources<'a>(BTreeMap<PathBuf, &'a str>);

impl Reader for Sources<'_> {
    fn exists(&self, path: &Path) -> bool {
        self.0.contains_key(&astli_text::clean(path))
    }

    fn read(&self, path: &Path) -> io::Result<String> {
        match self.0.get(&astli_text::clean(path)) {
            Some(text) => Ok((*text).to_owned()),
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }
}

/// The design of the sources, with no top yet.
pub(crate) struct Read {
    pub(crate) elaboration: Elaboration,
    /// Per file of the design: what its spans resolve against.
    origins: Vec<Origins>,
    /// Per file: what the preprocessor and the parser found.
    parsed: Vec<Vec<Diagnostic>>,
    /// Per file: its attributes, none of which has an effect.
    attributes: Vec<Vec<(Span, String)>>,
    /// Per file: where its modules are, when some may stand for a cell and hold a model of it.
    extents: Vec<Vec<Span>>,
    /// How many files are sources; the one after them declares library cells.
    sources: usize,
    /// The regions that were skipped, in the order of the sources and then the headers.
    skipped: Vec<Finding>,
}

/// What the tops build.
pub(crate) struct Tops {
    pub(crate) built: Built,
    pub(crate) bodies: Vec<BodyId>,
}

/// Reads every source, each as a compilation unit of its own, in parallel.
pub(crate) fn read(rtl: &Rtl, options: Options, library: Library<'_>) -> Result<Read, Failure> {
    if rtl.has_vhdl() {
        return Err(Failure::Request("the sources hold VHDL".to_owned()));
    }
    let given = rtl.files();
    let (files, skipped) = without_regions(&given, options)?;
    let sources: Vec<(&str, &str)> = files
        .iter()
        .filter(|(kind, ..)| *kind == FileKind::Source)
        .map(|(_, path, text)| (*path, text.as_ref()))
        .collect();
    if rtl.unit() != CompilationUnit::PerFile && sources.len() > 1 {
        return Err(Failure::Request(
            "the sources are one compilation unit of several files".to_owned(),
        ));
    }
    let reader = Sources(
        files
            .iter()
            .map(|(_, path, text)| (PathBuf::from(path), text.as_ref()))
            .collect(),
    );
    let mut build = Build::new();
    for dir in rtl.include_dirs() {
        build = build.include_dir(dir);
    }
    // A define of the sources comes later, so it wins.
    if options.synthesis_define
        && let Some((name, value)) = SLANG_SETTINGS.synthesis_macro.split_once('=')
    {
        build = build.define(name, value);
    }
    for (name, value) in rtl.defines() {
        // A define without a value is 1, as the slang worker takes it.
        build = build.define(name, value.unwrap_or("1"));
    }
    let each: Vec<_> = sources
        .par_iter()
        .map(|(path, text)| {
            let mut session = Session::reading(&reader).building(build.clone());
            let file = session.add(*path, (*text).to_owned());
            let expanded = session.expand(file);
            let parsed = parse_expanded(&session, &expanded.tokens);
            let hir = Arc::new(astli_sema::lower(&parsed));
            let mut found = expanded.diagnostics;
            // What the grammar does not cover would be left out of the design.
            found.extend(parsed.unparsed().into_iter().map(|mut d| {
                d.severity = Severity::Error;
                d
            }));
            let attributes = attributes(&parsed);
            let extents = if library.black_boxes.is_empty() {
                Vec::new()
            } else {
                extents(&parsed)
            };
            found.extend(parsed.diagnostics);
            (hir, session.into_origins(), found, attributes, extents)
        })
        .collect();
    let mut hirs = Vec::with_capacity(each.len());
    let mut origins = Vec::with_capacity(each.len());
    let mut parsed = Vec::with_capacity(each.len());
    let mut ignored = Vec::with_capacity(each.len());
    let mut extents = Vec::with_capacity(each.len());
    for (hir, origin, found, attributes, of_modules) in each {
        extents.push(of_modules);
        hirs.push(hir);
        ignored.push(attributes);
        origins.push(origin);
        parsed.push(found);
    }
    let count = hirs.len();
    let files: Vec<&Hir> = hirs.iter().map(|hir| &**hir).collect();
    let declared = cells::declarations(&files, library);
    if !declared.is_empty() {
        let mut session = Session::new();
        let file = session.add("library cells", declared);
        let expanded = session.expand(file);
        let hir = astli_sema::lower(&parse_expanded(&session, &expanded.tokens));
        hirs.push(Arc::new(hir));
        origins.push(session.into_origins());
    }
    Ok(Read {
        elaboration: Elaboration::new(Arc::new(Design::new(hirs))),
        extents,
        sources: count,
        origins,
        parsed,
        attributes: ignored,
        skipped,
    })
}

/// A file as (kind, logical path, text).
type File<'a> = (FileKind, &'a str, Cow<'a, str>);

/// The files with the regions to skip taken out, and a finding for each region.
///
/// # Errors
///
/// [`Failure::Sources`] with each region that has no end: what it hides is not known.
fn without_regions<'a>(
    files: &[(FileKind, &'a str, &'a str)],
    options: Options,
) -> Result<(Vec<File<'a>>, Vec<Finding>), Failure> {
    if !options.translate_off {
        let same = files
            .iter()
            .map(|(kind, path, text)| (*kind, *path, (*text).into()));
        return Ok((same.collect(), Vec::new()));
    }
    let each: Vec<_> = files.par_iter().map(|(.., text)| skip(text)).collect();
    let mut left = Vec::with_capacity(files.len());
    let mut findings = Vec::new();
    let mut unclosed = Vec::new();
    for ((kind, path, _), skipped) in files.iter().zip(each) {
        let finding = |at: Range<usize>, severity, code, message: &str| {
            let byte = |at| u32::try_from(at).unwrap_or(u32::MAX);
            Finding {
                place: Place {
                    path: (*path).to_owned(),
                    start: byte(at.start),
                    end: byte(at.end),
                },
                severity,
                code,
                message: message.to_owned(),
            }
        };
        let regions = skipped.regions.into_iter();
        let message = "the text up to the comment that ends this region is not read";
        findings.extend(regions.map(|at| finding(at, crate::Severity::Note, SKIPPED, message)));
        let message = "no comment ends the region that this one starts";
        let open = skipped.unclosed.into_iter();
        unclosed.extend(open.map(|at| finding(at, crate::Severity::Error, UNCLOSED, message)));
        left.push((*kind, *path, skipped.text));
    }
    if unclosed.is_empty() {
        Ok((left, findings))
    } else {
        Err(Failure::Sources(unclosed))
    }
}

/// The text of each module of a file.
fn extents(parsed: &Parsed) -> Vec<Span> {
    let modules = parsed.root.children();
    modules
        .filter(|node| node.kind() == SyntaxKind::MODULE_DECL)
        .filter_map(|node| {
            let first = parsed.span(&node.first_token()?)?;
            let last = parsed.span(&node.last_token()?)?;
            first.cover(last)
        })
        .collect()
}

/// The attributes of a file (IEEE 1800-2023, 5.12), which the lowering of `astli` drops.
fn attributes(parsed: &Parsed) -> Vec<(Span, String)> {
    let specs = parsed.root.descendants();
    specs
        .filter(|node| node.kind() == SyntaxKind::ATTRIBUTE_SPEC)
        .filter_map(|node| {
            let tokens = node.descendants_with_tokens();
            let mut spans = tokens
                .filter_map(astli_syntax::SyntaxElement::into_token)
                .filter(|t| !t.kind().is_trivia())
                .filter_map(|t| parsed.span(&t));
            let first = spans.next()?;
            let all = spans.last().and_then(|last| first.cover(last));
            Some((
                all.unwrap_or(first),
                node.text().to_string().trim().to_owned(),
            ))
        })
        .collect()
}

impl Read {
    /// Elaborates the tops.
    pub(crate) fn build(&self, tops: &[Top<'_>]) -> Result<Tops, Failure> {
        let mut bodies = Vec::with_capacity(tops.len());
        for top in tops {
            let set: Vec<(&str, TopSetting)> = top
                .parameters
                .iter()
                .map(|(name, value)| (name.as_str(), TopSetting::Literal(value.clone())))
                .collect();
            let body = self
                .elaboration
                .top_with(top.name, &set)
                .map_err(|e| Failure::Request(refused(top.name, &e)))?;
            bodies.push(body);
        }
        let built = Built::new(&self.elaboration, &bodies);
        Ok(Tops { built, bodies })
    }

    /// Whether `file` is the one that declares the library cells, which no source is.
    pub(crate) fn is_generated(&self, file: FileId) -> bool {
        file.index() >= self.sources
    }

    /// The module of a file that `span` is in, with the file.
    fn module_at(&self, file: FileId, span: Span) -> Option<(FileId, Span)> {
        let mut extents = self.extents.get(file.index())?.iter();
        let is_in = |all: &&Span| {
            all.src_id == span.src_id && all.start <= span.start && span.end <= all.end
        };
        extents.find(is_in).map(|all| (file, *all))
    }

    /// Checks every file and what the tops build, but the hardware of the definitions `behind`,
    /// which is no part of the design. Gives the regions that were skipped, then the other
    /// findings in the order of the files, each file's by place.
    ///
    /// # Errors
    ///
    /// [`Failure::Sources`] with every finding when one of them is an error.
    pub(crate) fn check(&self, tops: &Tops, behind: &[SymbolRef]) -> Result<Vec<Finding>, Failure> {
        let design = self.elaboration.design();
        let files = design.files().map(|(file, _)| file);
        let files: Vec<FileId> = files.filter(|file| !self.is_generated(*file)).collect();
        let behind: Vec<_> = behind
            .iter()
            .filter_map(|at| self.module_at(at.file, design.symbol(*at).name.span))
            .collect();
        let mut found: Vec<Vec<Diagnostic>> = files
            .par_iter()
            .map(|file| astli_sema::check(&self.elaboration, *file, Some(&tops.built)))
            .collect();
        for (all, parsed) in found.iter_mut().zip(&self.parsed) {
            all.extend(parsed.iter().cloned());
        }
        let of_built = astli_sema::check_built(&self.elaboration, &tops.built);
        let of_hardware = astli_ir::check(&self.elaboration, &tops.built, &tops.bodies);
        for (file, diagnostic) in of_built.into_iter().chain(of_hardware) {
            let is_behind = self
                .module_at(file, diagnostic.at)
                .is_some_and(|module| behind.contains(&module));
            if let Some(all) = found.get_mut(file.index()).filter(|_| !is_behind) {
                all.push(diagnostic);
            }
        }
        let mut out = self.skipped.clone();
        for (file, all) in files.iter().zip(found) {
            let mut all: Vec<Finding> = all
                .into_iter()
                .map(|d| Finding {
                    place: self.place(*file, d.at),
                    severity: match d.severity {
                        Severity::Error => crate::Severity::Error,
                        _ => crate::Severity::Warning,
                    },
                    code: d.code.as_str(),
                    message: d.message,
                })
                .collect();
            let attributes = self.attributes.get(file.index()).into_iter().flatten();
            all.extend(attributes.map(|(at, text)| {
                // `keep` has a meaning in the Word IR, so its loss can change the result.
                let is_keep = text.split('=').next().is_some_and(|n| n.trim() == "keep");
                Finding {
                    place: self.place(*file, *at),
                    severity: if is_keep {
                        crate::Severity::Warning
                    } else {
                        crate::Severity::Note
                    },
                    code: IGNORED,
                    message: format!("the attribute `{text}` has no effect"),
                }
            }));
            all.sort_by(|a, b| {
                (&a.place, a.severity, a.code, &a.message)
                    .cmp(&(&b.place, b.severity, b.code, &b.message))
            });
            all.dedup();
            out.extend(all);
        }
        if out.iter().any(|f| f.severity == crate::Severity::Error) {
            return Err(Failure::Sources(out));
        }
        Ok(out)
    }

    /// Where `span` of `file` is written.
    pub(crate) fn place(&self, file: FileId, span: Span) -> Place {
        let (path, start, end) = self.at(file, span);
        Place {
            path: path.to_owned(),
            start,
            end,
        }
    }

    /// [`Read::place`] as the path and the bytes.
    pub(crate) fn at(&self, file: FileId, span: Span) -> (&str, u32, u32) {
        let Some(origins) = self.origins.get(file.index()) else {
            return ("", 0, 0);
        };
        let span = origins.reported_at(span);
        let path = origins.path(span.src_id).and_then(Path::to_str);
        (path.unwrap_or(""), span.start, span.end)
    }
}

/// Why there is no top `name` with its parameters.
fn refused(name: &str, why: &TopError) -> String {
    let (parameter, why) = match why {
        TopError::NoTop => return format!("no source declares the module `{name}`"),
        TopError::NoParameter(p) => (p, "is not declared".to_owned()),
        TopError::Local(p) | TopError::Listed(p) => (p, "is local".to_owned()),
        TopError::Type(p) => (p, "is a type".to_owned()),
        TopError::Unknown(p) => (p, "has a type that is not known".to_owned()),
        TopError::NoSpelling(p) | TopError::NoValues(p) => {
            (p, "has a type that no literal gives".to_owned())
        }
        TopError::NotAValue(p, value)
        | TopError::OutOfRange(p, value)
        | TopError::NoMember(p, value)
        | TopError::NoMemberValued(p, value) => (p, format!("does not take `{value}`")),
    };
    format!("the parameter `{parameter}` of `{name}` {why}")
}
