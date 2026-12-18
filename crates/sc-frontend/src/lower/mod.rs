//! Lowering of the slang exchange to the Word IR.
//!
//! [`lower()`] first classifies every construct record against the construct table and fails
//! with all errors before it builds anything. It then makes one Word module per module of the
//! exchange, callees first (`module`): the input ports, the continuous assignments, the
//! instances and the output ports. Instances of a module that the RTL does not define call a
//! library module of the cell with that name in the loaded library set. A module is named by
//! `name`, and the pass over its units is the driver plan of `driver`: bits that two units
//! drive are `RTL0202`, bits that nothing drives read as the default of IEEE 1800-2023 Table
//! 6-7. The left side of an assignment is split into targets by `lvalue`. The expressions and
//! constants are lowered by `expr`, which walks an expression with an explicit stack, so the
//! depth of an expression never reaches the call stack; a variable is read through the `Reads`
//! trait, which the drivers implement. A procedure is one driver of the bits it writes
//! (`proc`): `stmt` runs its statements on a `state` by symbolic execution and `proc` makes the
//! logic, latches and registers of the final values. An unpacked array or struct is one flat
//! value of its leaves, and `array` reads and sizes the elements with a computed index;
//! `tristate` makes the driver of a conditional with a z arm.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::{Diagnostic, Location, Severity};
use sc_db::LibSet;
use sc_word::{Anchor, OpKind, ValueId, WModuleId, WordIr};

use crate::codes::RTL0303;
use crate::constructs::lookup;
use crate::exchange::model::{Exchange, Expr, Module, Span};
use crate::fold::Fold;
pub use crate::fold::Peaks;
pub(crate) use name::Layouts;
pub use split::MAX_SPLIT_BITS;

mod array;
mod driver;
#[cfg(test)]
mod eval;
pub(crate) mod expr;

mod lvalue;
mod module;
mod name;
mod proc;
#[cfg(test)]
mod select_tests;
mod seqname;
mod split;
mod state;
mod stmt;
#[cfg(test)]
mod stream_tests;
mod temp;
mod tristate;

/// The options of lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LowerOptions {
    /// The array storage above which lowering warns, in bits (`frontend.array_warn_bits`).
    pub array_warn_bits: u64,
    /// The most loop iterations, and the most subroutine calls, that one procedure unrolls
    /// (`frontend.unroll_limit`).
    pub unroll_limit: u64,
    /// Whether a table read gets the array mark (`frontend.array_marks`).
    pub array_marks: bool,
    /// The fewest rows a table read must have for the mark (`frontend.array_min_rows`).
    pub array_min_rows: u64,
}

/// A module definition of the RTL that stands for a library cell: each module of definition
/// `module` whose parameters are exactly `parameters`, apart from those named in `ignore`, is
/// not lowered, and its instances are instances of the library cell `cell`
/// (`module::black_box_module` has the port rule).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlackBox {
    /// The name of the module definition.
    pub module: String,
    /// Parameter names and values, as the text that slang gives for the value. A module
    /// matches when it has each of them with that value and no other parameter outside
    /// `ignore`.
    pub parameters: Vec<(String, String)>,
    /// The parameters that do not change what the cell is (a simulation setting), which a
    /// module may have with any value.
    pub ignore: Vec<String>,
    /// The library cell.
    pub cell: String,
}

/// The result of lowering.
#[derive(Debug)]
pub struct Lowered {
    /// The Word IR.
    pub ir: WordIr,
    /// The Word modules of the top modules, in exchange order.
    pub tops: Vec<WModuleId>,
    /// The parameter-set links `(module, definition)` of the modules made for a later
    /// parameter set of a definition, sorted by module. The caller stores them in the hierarchy
    /// record.
    pub parameter_sets: Vec<(String, String)>,
    /// Notes and warnings.
    pub diags: Vec<Diagnostic>,
    /// The largest sizes that the run met.
    pub peaks: Peaks,
}

/// A variable whose value is a known constant while an expression is lowered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KnownVal {
    /// The width in bits, at most 128.
    pub width: u32,
    /// The bits.
    pub bits: u128,
}

/// What lowering of one module works on.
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
    /// The storage of the types of the exchange.
    pub layouts: &'a Layouts,
    /// The variables that are known constants for the expression that is being lowered, with
    /// their values: loop variables and other variables that statements have set to a constant.
    /// Empty outside a procedure. A select with an index made of them is a constant window.
    pub known: BTreeMap<u32, KnownVal>,
    /// Selects of a variable (a field of a struct argument) that are known constants for the
    /// expression that is being evaluated, by expression index.
    pub known_expr: BTreeMap<u32, expr::support::KConst>,
    /// The answers of `split::root_bit` for the ops built so far (ops do not change once built,
    /// and a placeholder is its own signal), one cache per module.
    pub roots: BTreeMap<(u32, u32), (u32, u32)>,
    /// The variables whose register or latch got the keep flag (`proc::mark_keep`), for the
    /// note on a `keep` that no register holds.
    pub kept: std::collections::BTreeSet<u32>,
    /// The reads built so far whose value is `undef` for an index that may be out of range
    /// (a four-state element or select, IEEE 1800-2023 Table 7-1): the `undef` is in the op
    /// (`array_get`, `shiftx`), so `expr` counts them to note an unknown value that reaches a
    /// two-state conversion (`RTL0225`).
    pub x_reads: u32,
    /// The `bitcast`s to an array type that the lowering made of a flat value (a read of an
    /// element, a write of an element). Once the registers are known, those whose operand is
    /// the flat form of an array of that type are the array itself (`array::cancel_casts`).
    pub array_casts: Vec<ValueId>,
}

/// How the lowering of an expression reads a variable.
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

    /// Whether a read since the last call returned bits that may be x: bits of a four-state
    /// variable that nothing drives. The expression lowering asks after each read, to note
    /// an unknown value that reaches a two-state conversion (`RTL0225`). A reader that
    /// cannot return such bits keeps the default, `false`.
    fn unknown(&mut self) -> bool {
        false
    }

    /// The value of a call or an assignment that was executed before the expression is
    /// lowered, by the node index of the expression. A reader that does not execute them
    /// keeps the default, `None`, and the expression lowering reports the form (`RTL0223`).
    fn effect(&mut self, _node: u32) -> Option<ValueId> {
        None
    }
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
    ex: &Exchange,
    context: &str,
    name: &str,
    loc: &Location,
) -> Result<&'static sc_api::coverage::Construct, Diagnostic> {
    let is_vhdl_loc = matches!(
        loc,
        Location::Span { file, .. }
            if std::path::Path::new(file)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("vhd") || e.eq_ignore_ascii_case("vhdl"))
    );
    let found = if is_vhdl_loc || ex.slang.starts_with("ghdl-") {
        crate::vhdl_constructs::lookup_vhdl(context, name)
    } else {
        lookup(context, name)
    };
    match found {
        None => Err(Diagnostic::new(
            RTL0303,
            format!("`{name}` in `{context}` is not in the construct table"),
        )
        .at(loc.clone())),
        Some(c) if c.support == sc_api::coverage::Support::Supported => Err(Diagnostic::new(
            RTL0303,
            format!("`{name}` in `{context}` is a supported construct and has no construct record"),
        )
        .at(loc.clone())),
        Some(c) => Ok(c),
    }
}

/// The error for a use of a construct where its value is needed: `RTL0302` whatever the row
/// says, or `RTL0303` when the table does not agree with the use.
pub(crate) fn needed_error(ex: &Exchange, context: &str, name: &str, loc: Location) -> Diagnostic {
    match row(ex, context, name, &loc) {
        Err(d) => d,
        Ok(c) => {
            let mut fold = Fold::default();
            fold.use_forced(c, loc);
            fold.finish().pop().unwrap_or_else(|| {
                Diagnostic::new(RTL0303, format!("`{name}` in `{context}` was not recorded"))
            })
        }
    }
}

/// Which modules are black boxes (by `entry_matches`, the one rule) and which are reached from
/// a top without passing through a black box body: a black box itself is reached, its
/// children only when something else reaches them. With no top named, every module that is
/// not a black box is a root.
pub(crate) fn reach(ex: &Exchange, black_boxes: &[BlackBox]) -> (Vec<bool>, Vec<bool>) {
    let bb: Vec<bool> = ex
        .modules
        .iter()
        .map(|m| black_boxes.iter().any(|b| module::entry_matches(m, b)))
        .collect();
    let mut live = vec![false; ex.modules.len()];
    let mut todo: Vec<usize> = ex
        .top
        .iter()
        .filter_map(|t| usize::try_from(*t).ok())
        .collect();
    if todo.is_empty() {
        todo = (0..ex.modules.len()).filter(|i| !bb[*i]).collect();
    }
    while let Some(i) = todo.pop() {
        if i >= live.len() || live[i] {
            continue;
        }
        live[i] = true;
        if !bb[i] {
            todo.extend(
                ex.modules[i]
                    .insts
                    .iter()
                    .filter_map(|n| n.module.and_then(|m| usize::try_from(m).ok())),
            );
        }
    }
    (bb, live)
}

/// Classifies every construct record and returns the notes and errors of the table.
///
/// A record that an expression of kind `unsupported` points to is needed as a value, so an
/// ignored row is an error there.
fn classify(ex: &Exchange, black_boxes: &[BlackBox]) -> Vec<Diagnostic> {
    // The body of a black box is never lowered, and neither is a module that only a black box
    // instantiates: it is not part of the design, so its constructs do not matter. A module is
    // a black box by the rule of the lowering (`entry_matches`); the modules of the design are
    // those that a top reaches through modules that are not black boxes. A record belongs to a
    // module when its span is inside the span of the definition; a definition that has a set
    // in the design keeps its records.
    let (bb, live) = reach(ex, black_boxes);
    // Without black boxes every module is lowered, as before.
    let in_design = |i: usize| black_boxes.is_empty() || (live[i] && !bb[i]);
    let lowered_spans: Vec<Span> = (0..ex.modules.len())
        .filter(|i| in_design(*i))
        .map(|i| ex.modules[i].span)
        .collect();
    let outside_spans: Vec<Span> = (0..ex.modules.len())
        .filter(|i| !in_design(*i))
        .map(|i| ex.modules[i].span)
        .collect();
    let inside = |s: &Span, o: &Span| s.file == o.file && o.start <= s.start && s.end <= o.end;
    let in_black_body = |s: &Span| {
        outside_spans.iter().any(|b| inside(s, b)) && !lowered_spans.iter().any(|l| inside(s, l))
    };
    let mut needed = BTreeSet::new();
    for (_, m) in ex.modules.iter().enumerate().filter(|(i, _)| in_design(*i)) {
        for e in &m.exprs {
            if let Expr::Unsupported { use_, .. } = e {
                needed.insert(*use_);
            }
        }
    }
    let mut fold = Fold::default();
    let mut out = Vec::new();
    for (i, u) in ex.constructs.iter().enumerate() {
        if in_black_body(&u.span) {
            continue;
        }
        let loc = location(ex, &u.span);
        let c = match row(ex, &u.context, &u.name, &loc) {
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

/// Lowers an exchange to the Word IR.
///
/// The construct records are classified first, and the run fails with all errors when one is
/// an error. Then every module is lowered, callees first. An instance of a module that the
/// exchange names as a library cell calls a library module, with the ports of the cell in
/// `libs`. The result holds the notes and warnings of the run.
///
/// # Errors
/// `RTL0302` for a construct that is not supported, `RTL0303` for a record that the construct
/// table does not know or marks as supported, and the lowering codes (`RTL0202`, `RTL0217`,
/// `RTL0226` to `RTL0229` and the codes of expressions) for the module that fails first.
pub fn lower(
    ex: &Exchange,
    opts: &LowerOptions,
    libs: Option<&LibSet>,
) -> Result<Lowered, Vec<Diagnostic>> {
    lower_checked(ex, opts, libs, &|| Ok(()))
}

/// [`lower`] that calls `check` before each module, for cancellation. When `check` fails, the
/// run stops and its diagnostic is the only one returned.
///
/// # Errors
/// The diagnostic of `check`, else as [`lower`].
pub fn lower_checked(
    ex: &Exchange,
    opts: &LowerOptions,
    libs: Option<&LibSet>,
    check: &dyn Fn() -> Result<(), Diagnostic>,
) -> Result<Lowered, Vec<Diagnostic>> {
    lower_black_boxes(ex, opts, libs, &[], check)
}

/// [`lower_checked`] with black boxes: the modules that an entry of `black_boxes` matches are
/// instances of its library cell.
///
/// # Errors
/// As [`lower_checked`], and `RTL0266`, `RTL0267`, `RTL0269` and `RTL0270` for the black
/// boxes.
pub fn lower_black_boxes(
    ex: &Exchange,
    opts: &LowerOptions,
    libs: Option<&LibSet>,
    black_boxes: &[BlackBox],
    check: &dyn Fn() -> Result<(), Diagnostic>,
) -> Result<Lowered, Vec<Diagnostic>> {
    lower_counted(
        ex,
        opts,
        libs,
        black_boxes,
        check,
        sc_word::Probes::default(),
    )
}

/// [`lower_black_boxes`] with the work counters `probes` set on the Word IR it builds, so a test
/// reads the rows, lookups, fold pops and signal steps of the lowering. The counters are off in
/// every other entry.
///
/// # Errors
/// As [`lower_black_boxes`].
pub fn lower_counted(
    ex: &Exchange,
    opts: &LowerOptions,
    libs: Option<&LibSet>,
    black_boxes: &[BlackBox],
    check: &dyn Fn() -> Result<(), Diagnostic>,
    probes: sc_word::Probes,
) -> Result<Lowered, Vec<Diagnostic>> {
    check().map_err(|d| vec![d])?;
    let mut diags = classify(ex, black_boxes);
    if diags.iter().any(|d| d.severity() == Severity::Error) {
        return Err(diags);
    }
    let mut fold = Fold::with_probes(probes);
    let stopped = std::cell::RefCell::new(None);
    let module_check = || {
        // After a failed check the run only unwinds: the check is not asked again.
        if let Some(d) = stopped.borrow().clone() {
            return Err(d);
        }
        check().inspect_err(|d| {
            stopped.replace(Some(d.clone()));
        })
    };
    let lowered = module::lower_modules(
        ex,
        opts,
        libs,
        black_boxes,
        &mut fold,
        &mut diags,
        &module_check,
    );
    if let Some(d) = stopped.take() {
        return Err(vec![d]);
    }
    check().map_err(|d| vec![d])?;
    match lowered {
        Ok((ir, tops, links)) => {
            let peaks = fold.peaks();
            diags.extend(fold.finish());
            sort_diags(&mut diags);
            // An error that a module reports with its notes (`RTL0258`) fails the run too.
            if diags.iter().any(|d| d.severity() == Severity::Error) {
                return Err(diags);
            }
            // Only the modules that lowered have a link.
            let made: std::collections::BTreeSet<&str> = ir
                .modules()
                .into_iter()
                .map(|m| ir.module_name(m))
                .collect();
            let parameter_sets = links
                .into_iter()
                .filter(|(c, _)| made.contains(c.as_str()))
                .collect();
            Ok(Lowered {
                ir,
                tops,
                parameter_sets,
                diags,
                peaks,
            })
        }
        Err(mut all) => {
            all.extend(fold.finish());
            sort_diags(&mut all);
            Err(all)
        }
    }
}

/// Gives every op that makes a free value an anchor: an `undef`, an `array_get` (an index past the
/// end) and a `shiftx` (bits past the end). The anchor is the number of the op among these ops of
/// its module, in creation order, so the number is unique in the module and does not depend on a thread count. The
/// command `elaborate` calls it on the result of the lowering before the passes and the frozen
/// copy of the Word IR, so the working and the frozen value hold equal anchors. The lowering
/// itself leaves the IR unanchored. The scan is one read of the kind of each op, small against the
/// lowering that made them.
pub fn anchor_undefs(ir: &mut WordIr) {
    for m in ir.modules() {
        let mut next = 0u32;
        for op in ir.ops_of(m) {
            if matches!(
                ir.op_kind(op),
                OpKind::Undef | OpKind::ArrayGet | OpKind::Shiftx
            ) && ir.set_op_anchor(op, Some(Anchor::source(next))).is_ok()
            {
                next += 1;
            }
        }
    }
}

/// Sorts diagnostics by place, then code, then message, and drops a repeat: the same problem
/// found by both passes of a module is reported once, and the order does not depend on the
/// order of the passes.
fn sort_diags(diags: &mut Vec<Diagnostic>) {
    let place = |d: &Diagnostic| match d.locations.first() {
        Some(Location::Span { file, start, end }) => (0u8, file.clone(), *start, *end),
        _ => (1, String::new(), 0, 0),
    };
    diags.sort_by(|a, b| {
        place(a)
            .cmp(&place(b))
            .then_with(|| a.code().as_str().cmp(b.code().as_str()))
            .then_with(|| a.message.cmp(&b.message))
    });
    diags.dedup();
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
        array_marks: true,
        array_min_rows: 16,
    };

    fn with_construct(context: &str, name: &str) -> Exchange {
        let mut b = ExBuilder::new();
        b.construct(context, name, span());
        b.module("t").done();
        b.finish(&[0])
    }

    #[test]
    fn a_failed_check_stops_the_run_with_its_diagnostic_only() {
        // Three modules; the job is cancelled at each check in turn.
        let mut b = ExBuilder::new();
        let t = b.bits(1, false, false);
        for name in ["a", "b", "c"] {
            let mut m = b.module(name);
            let (inp, out) = (m.input("x", t), m.output("y", t));
            let (ly, rx) = (m.refv(out), m.refv(inp));
            m.assign(ly, rx);
            m.done();
        }
        let ex = b.finish(&[0, 1, 2]);
        // Checks: one before the run, before each module, assignment and resolve, and one
        // after the modules: 1 + 3 * 3 + 1.
        let total = std::cell::Cell::new(0u32);
        lower_checked(&ex, &OPTS, None, &|| {
            total.set(total.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(total.get(), 11);
        for at in 1..=total.get() {
            let job = sc_kernel::Job::default();
            let calls = std::cell::Cell::new(0u32);
            let check = || {
                calls.set(calls.get() + 1);
                if calls.get() == at {
                    job.cancel();
                }
                job.check()
            };
            let d = lower_checked(&ex, &OPTS, None, &check)
                .err()
                .unwrap_or_else(|| panic!("check {at} did not stop the run"));
            assert_eq!(calls.get(), at, "the run went on after the failed check");
            assert_eq!(d.len(), 1, "{d:#?}");
            assert_eq!(d[0].code().as_str(), "KRN0003");
        }
        // Without a cancel the run lowers all three.
        let l = lower_checked(&ex, &OPTS, None, &|| Ok(())).unwrap();
        assert_eq!(l.tops.len(), 3);
    }

    #[test]
    fn ignored_construct_is_a_note() {
        let l = lower(&with_construct("procedure", "initial"), &OPTS, None).unwrap();
        assert_eq!(l.diags.len(), 1);
        assert_eq!(l.diags[0].code(), RTL0301);
        assert_eq!(l.diags[0].severity(), Severity::Note);
    }

    #[test]
    fn error_construct_fails_before_building() {
        let d = lower(&with_construct("expression", "==="), &OPTS, None).unwrap_err();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code(), RTL0302);
        assert!(
            d[0].message
                .starts_with("`===` in `expression` is not supported"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn unknown_and_supported_records_are_rtl0303() {
        let d = lower(
            &with_construct("expression", "no such construct"),
            &OPTS,
            None,
        )
        .unwrap_err();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code(), RTL0303);
        assert_eq!(
            d[0].message,
            "`no such construct` in `expression` is not in the construct table"
        );
        let d = lower(&with_construct("expression", "+"), &OPTS, None).unwrap_err();
        assert_eq!(d[0].code(), RTL0303);
        assert_eq!(
            d[0].message,
            "`+` in `expression` is a supported construct and has no construct record"
        );
    }
}
