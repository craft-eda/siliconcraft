//! Lowering of the slang exchange to the Word IR.
//!
//! [`lower()`] first classifies every construct record against the construct table and fails
//! with all errors before it builds anything. The expressions and constants of a module are
//! lowered by `expr`, which walks an expression with an explicit stack, so the depth of an
//! expression never reaches the call stack. A variable is read through the `Reads` trait,
//! which the module builder implements.

use std::collections::BTreeSet;

use sc_api::diag::{Diagnostic, Location, Severity};
use sc_word::{ValueId, WModuleId, WordIr};

use crate::codes::RTL0303;
use crate::constructs::lookup;
use crate::exchange::model::{Exchange, Expr, Module, Span};
use crate::fold::Fold;

#[cfg(test)]
mod eval;
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "called only by tests; no module lowering calls it yet"
    )
)]
pub(crate) mod expr;

/// The options of lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LowerOptions {
    /// The array storage above which lowering warns, in bits (`frontend.array_warn_bits`).
    pub array_warn_bits: u64,
    /// The most iterations one procedure unrolls (`frontend.unroll_limit`).
    pub unroll_limit: u64,
}

/// The result of lowering.
#[derive(Debug)]
pub struct Lowered {
    /// The Word IR.
    pub ir: WordIr,
    /// The Word modules of the top modules, in exchange order.
    pub tops: Vec<WModuleId>,
    /// Notes and warnings.
    pub diags: Vec<Diagnostic>,
}

/// What lowering of one module works on.
#[allow(
    dead_code,
    reason = "called only by tests; no module lowering calls it yet"
)]
pub(crate) struct Cx<'a> {
    /// The exchange.
    pub ex: &'a Exchange,
    /// The module that is lowered.
    pub md: &'a Module,
    /// The Word IR that receives the ops.
    pub ir: &'a mut WordIr,
    /// The Word module that receives the ops.
    pub m: WModuleId,
    /// The constructs that the run meets.
    pub fold: &'a mut Fold,
    /// The diagnostics of the run.
    pub diags: &'a mut Vec<Diagnostic>,
    /// The options.
    pub opts: &'a LowerOptions,
}

/// How the lowering of an expression reads a variable.
#[allow(
    dead_code,
    reason = "called only by tests; no module lowering calls it yet"
)]
pub(crate) trait Reads {
    /// The value of bits `lo` to `lo + width` of variable `var`.
    ///
    /// # Errors
    /// A diagnostic when the variable cannot be read there.
    fn read(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        lo: u32,
        width: u32,
        span: &Span,
    ) -> Result<ValueId, Diagnostic>;
}

/// The location of a span of the exchange.
pub(crate) fn location(ex: &Exchange, span: &Span) -> Location {
    Location::Span {
        file: file_path(ex, span).to_owned(),
        start: span.start,
        end: span.end,
    }
}

/// The logical path of the file of a span; empty when the file is not in the exchange.
pub(crate) fn file_path<'a>(ex: &'a Exchange, span: &Span) -> &'a str {
    usize::try_from(span.file)
        .ok()
        .and_then(|i| ex.files.get(i))
        .map_or("", |f| f.path.as_str())
}

/// The row of the construct table for a construct that is not supported or is ignored.
///
/// # Errors
/// `RTL0303` when the table has no row, or the row is supported: a supported construct has no
/// construct record, so the worker and the table disagree.
pub(crate) fn row(
    context: &str,
    name: &str,
    loc: &Location,
) -> Result<&'static sc_api::coverage::Construct, Diagnostic> {
    match lookup(context, name) {
        None => Err(Diagnostic::error(
            RTL0303,
            format!("`{name}` in `{context}` is not in the construct table"),
        )
        .at(loc.clone())),
        Some(c) if c.support == sc_api::coverage::Support::Supported => Err(Diagnostic::error(
            RTL0303,
            format!("`{name}` in `{context}` is a supported construct and has no construct record"),
        )
        .at(loc.clone())),
        Some(c) => Ok(c),
    }
}

/// The error for a use of a construct where its value is needed: `RTL0302` whatever the row
/// says, or `RTL0303` when the table does not agree with the use.
pub(crate) fn needed_error(context: &str, name: &str, loc: Location) -> Diagnostic {
    match row(context, name, &loc) {
        Err(d) => d,
        Ok(c) => {
            let mut fold = Fold::default();
            fold.use_forced(c, loc);
            fold.finish().pop().unwrap_or_else(|| {
                Diagnostic::error(RTL0303, format!("`{name}` in `{context}` was not recorded"))
            })
        }
    }
}

/// Classifies every construct record and returns the notes and errors of the table.
///
/// A record that an expression of kind `unsupported` points to is needed as a value, so an
/// ignored row is an error there.
fn classify(ex: &Exchange) -> Vec<Diagnostic> {
    let mut needed = BTreeSet::new();
    for m in &ex.modules {
        for e in &m.exprs {
            if let Expr::Unsupported { use_, .. } = e {
                needed.insert(*use_);
            }
        }
    }
    let mut fold = Fold::default();
    let mut out = Vec::new();
    for (i, u) in ex.constructs.iter().enumerate() {
        let loc = location(ex, &u.span);
        let c = match row(&u.context, &u.name, &loc) {
            Ok(c) => c,
            Err(d) => {
                out.push(d);
                continue;
            }
        };
        if u32::try_from(i).is_ok_and(|i| needed.contains(&i)) {
            fold.use_forced(c, loc);
        } else {
            fold.use_construct(c, loc);
        }
    }
    out.extend(fold.finish());
    out
}

/// Classifies the construct records of an exchange against the construct table.
///
/// The run fails with all errors when one is an error. Otherwise it returns the notes of the
/// classification and an empty Word IR with no modules: expressions are lowered by `expr`,
/// and module lowering does not exist yet.
///
/// # Errors
/// `RTL0302` for a construct that is not supported, and `RTL0303` for a record that the
/// construct table does not know or marks as supported.
pub fn lower(ex: &Exchange, _opts: &LowerOptions) -> Result<Lowered, Vec<Diagnostic>> {
    let diags = classify(ex);
    if diags.iter().any(|d| d.severity == Severity::Error) {
        return Err(diags);
    }
    Ok(Lowered {
        ir: WordIr::new(),
        tops: Vec::new(),
        diags,
    })
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Severity;

    use super::*;
    use crate::codes::{RTL0301, RTL0302};
    use crate::exchange::build::{ExBuilder, span};

    const OPTS: LowerOptions = LowerOptions {
        array_warn_bits: 4096,
        unroll_limit: 65536,
    };

    fn with_construct(context: &str, name: &str) -> Exchange {
        let mut b = ExBuilder::new();
        b.construct(context, name, span());
        b.module("t").done();
        b.finish(&[0])
    }

    #[test]
    fn ignored_construct_is_a_note() {
        let l = lower(&with_construct("procedure", "initial"), &OPTS).unwrap();
        assert_eq!(l.diags.len(), 1);
        assert_eq!(l.diags[0].code, RTL0301);
        assert_eq!(l.diags[0].severity, Severity::Note);
    }

    #[test]
    fn error_construct_fails_before_building() {
        let d = lower(&with_construct("expression", "==="), &OPTS).unwrap_err();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code, RTL0302);
        assert!(
            d[0].message
                .starts_with("`===` in `expression` is not supported"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn unknown_and_supported_records_are_rtl0303() {
        let d = lower(&with_construct("expression", "no such construct"), &OPTS).unwrap_err();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code, RTL0303);
        assert_eq!(
            d[0].message,
            "`no such construct` in `expression` is not in the construct table"
        );
        let d = lower(&with_construct("expression", "+"), &OPTS).unwrap_err();
        assert_eq!(d[0].code, RTL0303);
        assert_eq!(
            d[0].message,
            "`+` in `expression` is a supported construct and has no construct record"
        );
    }
}
