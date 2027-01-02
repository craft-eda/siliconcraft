//! From the typed design of `downto` to the exchange of `sc-frontend`.
//!
//! The adapter follows the conventions of the GHDL worker (crate page `sc-ghdl`), so that both
//! frontends give the same Word IR. One unit of the design is one module, with the same index.
//! A construct that the design leaves out or that the adapter does not map is an entry of
//! [`Adapter::unsupported`], and then there is no exchange.

mod expr;
mod ops;
mod packages;
mod scan;
mod shape;
mod stmt;
mod structure;

use downto::SyntaxNode;
use downto::api::Severity;
use downto::design::{BaseType, Design, DesignUnit, ObjectId, Part, ProcessOrigin, SpanId, TypeId};
use sc_frontend::exchange::model::{
    ConstructUse, DiagSeverity, Exchange, Expr, FORMAT, Module, SlangDiag, Span, SrcFile, VERSION,
};
use std::collections::{BTreeMap, BTreeSet};

use crate::vhdl::integer_width;
use crate::{Failure, Finding, Source, Unsupported};
use shape::Shape;

/// The unit in hand has a part that is not mapped, and [`Adapter::unsupported`] says which.
#[derive(Debug)]
struct Stop;

type R<T> = Result<T, Stop>;

/// A packed type: width, signed, four-state and the declared range.
type BitsKey = (u32, bool, bool, Option<[i32; 2]>);

/// The state of one run.
struct Adapter<'a> {
    design: &'a Design,
    sources: &'a [Source<'a>],
    ex: Exchange,
    unsupported: Vec<Unsupported>,
    /// What `unsupported` has.
    reported: BTreeSet<(String, usize, usize, String)>,
    /// Whether a part was given up, so that a missing entry of `unsupported` is noticed.
    stopped: bool,
    bit_types: BTreeMap<BitsKey, u32>,
    composites: Vec<u32>,
    shapes: BTreeMap<(usize, TypeId), Shape>,
    /// The enumeration types that have their encoding note.
    noted: BTreeSet<String>,
    /// The entities and architectures of each source that was scanned, in order.
    trees: BTreeMap<usize, Vec<SyntaxNode>>,
    /// The unit in hand.
    unit: usize,
    module: Module,
    /// The variable of each signal and port of the unit.
    vars: BTreeMap<ObjectId, u32>,
    /// The place of each block of a `for` generate statement among the blocks of the statement.
    ordinals: Vec<usize>,
    /// The number of nets made for output ports in the module.
    temps: u32,
    /// The nesting of the expression in hand.
    depth: u32,
    /// The number of expressions made for the module, also those that were dropped again.
    made: usize,
    max_exprs: usize,
    /// Whether an operand of the call in hand has a metavalue.
    meta_operand: bool,
    /// The names of the design entities of the design.
    entities: BTreeSet<&'a str>,
}

/// The lengths of the tables of the module, to drop what was made after it.
struct Mark {
    exprs: usize,
    vars: usize,
    assigns: usize,
}

/// The exchange of `design`, which has no error.
pub(crate) fn adapt(
    design: &Design,
    sources: &[Source<'_>],
    findings: &[Finding],
) -> Result<Exchange, Failure> {
    adapt_within(design, sources, findings, expr::MAX_EXPRS)
}

/// [`adapt`] with at most `max_exprs` expressions made for each module.
fn adapt_within(
    design: &Design,
    sources: &[Source<'_>],
    findings: &[Finding],
    max_exprs: usize,
) -> Result<Exchange, Failure> {
    let Some(top) = design.top else {
        return Err(Failure::Sources(findings.to_vec()));
    };
    for source in sources {
        offset(source.text.len()).map_err(|e| Failure::Request(format!("{}: {e}", source.path)))?;
    }
    let mut a = Adapter::new(design, sources, findings);
    a.max_exprs = max_exprs;
    for unit in 0..design.units.len() {
        a.unit(unit);
    }
    a.scan_directives();
    a.ex.top = vec![top.0];
    if !a.unsupported.is_empty() {
        return Err(Failure::Unsupported(a.unsupported));
    }
    if a.stopped {
        return Err(Failure::Adapter(
            "a part of the design was given up without a report".to_owned(),
        ));
    }
    sc_frontend::exchange::check(&a.ex).map_err(|d| Failure::Adapter(d.message.clone()))?;
    Ok(a.ex)
}

/// A byte offset in 32 bits.
pub(crate) fn offset(n: usize) -> Result<u32, String> {
    u32::try_from(n).map_err(|_| format!("byte offset {n} does not fit in 32 bits"))
}

/// A table index of the exchange. A table has fewer than 2^32 entries, because each entry
/// takes more than one byte.
fn index(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn empty_module(span: Span) -> Module {
    Module {
        def: String::new(),
        params: Vec::new(),
        span,
        ports: Vec::new(),
        vars: Vec::new(),
        exprs: Vec::new(),
        stmts: Vec::new(),
        assigns: Vec::new(),
        procs: Vec::new(),
        insts: Vec::new(),
        subs: Vec::new(),
    }
}

impl<'a> Adapter<'a> {
    fn new(design: &'a Design, sources: &'a [Source<'a>], findings: &[Finding]) -> Self {
        let zero = Span {
            file: 0,
            start: 0,
            end: 0,
        };
        Self {
            design,
            sources,
            ex: Exchange {
                format: FORMAT.to_owned(),
                version: VERSION,
                slang: format!("{} {}", downto::design::FORMAT, downto::design::VERSION),
                files: sources
                    .iter()
                    .map(|s| SrcFile {
                        path: s.path.to_owned(),
                    })
                    .collect(),
                diags: findings.iter().map(|f| diag(f, sources.len())).collect(),
                constructs: Vec::new(),
                types: Vec::new(),
                modules: Vec::new(),
                top: Vec::new(),
            },
            unsupported: Vec::new(),
            reported: BTreeSet::new(),
            stopped: false,
            bit_types: BTreeMap::new(),
            composites: Vec::new(),
            shapes: BTreeMap::new(),
            noted: BTreeSet::new(),
            trees: BTreeMap::new(),
            unit: 0,
            module: empty_module(zero),
            vars: BTreeMap::new(),
            ordinals: Vec::new(),
            temps: 0,
            depth: 0,
            made: 0,
            max_exprs: expr::MAX_EXPRS,
            meta_operand: false,
            entities: design
                .units
                .iter()
                .map(|u| u.unit.entity.as_str())
                .collect(),
        }
    }

    fn du(&self) -> &'a DesignUnit {
        let design = self.design;
        &design.units[self.unit]
    }

    /// Maps unit `unit` to the next module. What is not mapped is left out and reported.
    fn unit(&mut self, unit: usize) {
        self.unit = unit;
        self.vars.clear();
        self.temps = 0;
        self.made = 0;
        let du = self.du();
        let span = self.span(du.unit.entity_span);
        self.module = empty_module(span);
        self.module.def = du.unit.entity.to_string();
        for process in &du.unit.processes {
            if process.origin == ProcessOrigin::Assertion {
                let span = self.span(process.span);
                self.ignore("concurrent", "concurrent assertion", span);
            }
        }
        for (unknown, why) in du.unit.unknowns.iter().zip(&du.explanations) {
            let text = if why.message.contains(&unknown.what) {
                why.message.clone()
            } else {
                format!("{}: {}", unknown.what, why.message)
            };
            self.report(unknown.span, text);
        }
        for part in &du.unit.pending {
            // `scan_attributes` finds the attributes.
            if *part != Part::Attributes {
                let text = format!("{}: not in downto", part.word());
                self.report(du.unit.entity_span, text);
            }
        }
        self.scan_attributes();
        self.ordinals = crate::vhdl::ordinals(&du.unit.regions);
        self.params();
        self.objects();
        self.blocks();
        for process in &du.unit.processes {
            let done = self.process(process);
            self.close(&done);
        }
        for instance in &du.unit.instances {
            let done = self.instance(instance);
            self.close(&done);
        }
        let module = std::mem::replace(&mut self.module, empty_module(span));
        self.ex.modules.push(module);
    }

    /// Ends one statement or declaration; the rest of the unit is still looked at, so that one
    /// run reports everything.
    fn close(&mut self, done: &R<()>) {
        self.stopped |= done.is_err();
        self.depth = 0;
        self.meta_operand = false;
    }

    /// The place of `id` in the caller's sources. A place in a bundled package, which has no
    /// file in the exchange, is the entity of the unit instead.
    fn span(&self, id: SpanId) -> Span {
        let du = self.du();
        [id, du.unit.entity_span]
            .into_iter()
            .find_map(|id| {
                let s = du.span(id);
                let file = self.design.files[s.file as usize].id.0;
                ((file as usize) < self.sources.len()).then_some((file, s))
            })
            .and_then(|(file, s)| {
                Some(Span {
                    file,
                    start: offset(s.start).ok()?,
                    end: offset(s.end).ok()?,
                })
            })
            .unwrap_or(Span {
                file: 0,
                start: 0,
                end: 0,
            })
    }

    /// Records that `construct` at `span` is not mapped.
    fn report(&mut self, span: SpanId, construct: impl Into<String>) {
        let s = self.du().span(span);
        let file = &self.design.files[s.file as usize];
        self.report_at(&file.path.clone(), s.start..s.end, construct.into());
    }

    fn report_at(
        &mut self,
        path: &std::sync::Arc<str>,
        range: std::ops::Range<usize>,
        construct: String,
    ) {
        let key = (path.to_string(), range.start, range.end, construct.clone());
        if self.reported.insert(key) {
            self.unsupported.push(Unsupported {
                construct,
                path: path.clone(),
                range,
            });
        }
    }

    /// [`Adapter::report`], and gives up the statement in hand.
    fn refuse<T>(&mut self, span: SpanId, construct: impl Into<String>) -> R<T> {
        self.report(span, construct);
        Err(Stop)
    }

    /// Records a construct that has no effect on the logic and is left out.
    fn ignore(&mut self, context: &str, name: &str, span: Span) {
        self.ex.constructs.push(ConstructUse {
            context: context.to_owned(),
            name: name.to_owned(),
            span,
        });
    }

    fn mark(&self) -> Mark {
        Mark {
            exprs: self.module.exprs.len(),
            vars: self.module.vars.len(),
            assigns: self.module.assigns.len(),
        }
    }

    /// Drops what was made after `mark` and that nothing uses.
    fn back(&mut self, mark: &Mark) {
        self.module.exprs.truncate(mark.exprs);
        self.module.vars.truncate(mark.vars);
        self.module.assigns.truncate(mark.assigns);
    }

    fn push(&mut self, e: Expr) -> u32 {
        self.made += 1;
        self.module.exprs.push(e);
        index(self.module.exprs.len() - 1)
    }

    /// The note of the encoding of a user's enumeration type, once for each type.
    fn note_encoding(&mut self, du: &DesignUnit, base: BaseType, name: &str, literals: usize) {
        let BaseType::Declared(declaration) = base else {
            return;
        };
        if name.starts_with("std.standard.") || !self.noted.insert(name.to_owned()) {
            return;
        }
        let bits = integer_width(0, i64::try_from(literals).unwrap_or(i64::MAX) - 1).0;
        let short = name.rsplit('.').next().unwrap_or(name);
        let span = self.span(du.unit.declarations[declaration.index()].span);
        self.ex.diags.push(SlangDiag {
            severity: DiagSeverity::Note,
            name: "EnumBinaryEncoding".to_owned(),
            msg: format!(
                "enumeration type `{short}` uses binary encoding ({bits} bits, {literals} literals)"
            ),
            span: Some(span),
        });
    }
}

/// A diagnostic of `downto` in the exchange, with its `DT` code as the name.
fn diag(finding: &Finding, sources: usize) -> SlangDiag {
    let d = &finding.diagnostic;
    let file = d.span.source.0;
    let span = ((file as usize) < sources)
        .then(|| {
            Some(Span {
                file,
                start: offset(d.span.range.start).ok()?,
                end: offset(d.span.range.end).ok()?,
            })
        })
        .flatten();
    SlangDiag {
        severity: match d.severity {
            Severity::Error => DiagSeverity::Error,
            Severity::Warning => DiagSeverity::Warning,
            Severity::Note => DiagSeverity::Note,
        },
        name: d.code.to_string(),
        msg: d.message.clone(),
        span,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    #[test]
    fn a_module_with_too_many_expressions_is_refused_where_it_passes_the_limit() {
        let source = Source {
            library: "work",
            path: "top.vhd",
            text: "entity top is port (a : in bit; q : out bit); end;
                   architecture rtl of top is type mem is array (1 to 9) of integer;
                   signal m : mem := (others => 7); begin q <= a and a and a; end;",
        };
        let sources = [source];
        let (design, findings) =
            crate::design(&sources, "work", "top", crate::Options::default()).unwrap();
        let run = |limit| adapt_within(&design, &sources, &findings, limit);
        assert!(run(20).is_ok());
        let Err(Failure::Unsupported(all)) = run(5) else {
            panic!("a module of more than 5 expressions is mapped");
        };
        assert_eq!(all[0].construct, "module with more than 5 expressions");
        assert_eq!(&source.text[all[0].range.clone()], "m");
    }

    #[test]
    fn an_offset_above_32_bits_is_an_error() {
        assert_eq!(offset(0xffff_ffff), Ok(u32::MAX));
        assert_eq!(
            offset(0x1_0000_0000),
            Err("byte offset 4294967296 does not fit in 32 bits".to_owned())
        );
    }
}
