//! The SAIF source of the match: the instance tree of a backward file as the instances and
//! entries of the matcher (see the parent module for the rules).

use sc_api::diag::Diagnostic;
use sc_db::Design;
use sc_saif::{Activity as SaifActivity, Content, Instance, Kind, Saif, names};

use super::{Body, FIRST, Input, Inst, Matched, SourceKind, Values, run, timescale_fs};
use crate::codes::{SAIF_NO_DURATION, SAIF_NOT_BACKWARD, SAIF_SCOPE_EMPTY};

/// The values of a SAIF entry as the matcher takes them.
pub(super) fn values(a: &SaifActivity) -> Values {
    Values {
        t0: a.t0(),
        t1: a.t1(),
        tx: a.tx(),
        tz: a.tz(),
        tc: a.tc(),
        ig: a.ig(),
        tg: a.tg(),
        unset: 0.0,
        exc: 0.0,
    }
}

/// Appends the instance to `out`, with `scope` and `norm` its path in the file and normalised
/// forms.
fn push_inst<'a>(
    out: &mut Vec<Inst<'a>>,
    inst: &'a Instance,
    scope: &str,
    norm: &str,
    seq: &mut usize,
    at: (&str, usize, char),
) {
    let (scope_norm, scope_segments, divider) = at;
    let under = scope_norm.is_empty()
        || norm == scope_norm
        || (norm.starts_with(scope_norm) && norm.as_bytes().get(scope_norm.len()) == Some(&b'/'));
    let rel = if scope_norm.is_empty() {
        norm
    } else {
        norm.get(scope_norm.len() + 1..).unwrap_or("")
    };
    let (rel_path, esc) = if under {
        (
            names::decode(rel),
            names::segments(scope, divider)
                .skip(scope_segments)
                .any(|s| s.contains('\\')),
        )
    } else {
        (String::new(), false)
    };
    let seq0 = *seq;
    *seq += inst.nets.len() + inst.ports.len();
    out.push(Inst {
        body: Body::Saif(inst),
        scope: scope.to_owned(),
        under,
        rel_path,
        esc,
        seq0,
    });
}

/// The instances of the file in the order of the walk of the reader, with the position of
/// their first entry. The walk is iterative, so a deep tree cannot overflow the stack.
fn instances<'a>(
    saif: &'a Saif,
    divider: char,
    scope_norm: &str,
    scope_segments: usize,
) -> Vec<Inst<'a>> {
    let Content::Backward(top) = &saif.content else {
        return Vec::new();
    };
    let at = (scope_norm, scope_segments, divider);
    let mut out: Vec<Inst<'a>> = Vec::new();
    let mut seq = 0_usize;
    let mut scope = String::new();
    let mut norm = String::new();
    // (instance, next child, scope length, normalised scope length) of the path above it.
    let mut stack: Vec<(&Instance, usize, usize, usize)> = Vec::new();
    let enter = |inst: &Instance, scope: &mut String, norm: &mut String| {
        if !scope.is_empty() {
            scope.push(divider);
        }
        scope.push_str(&inst.path);
        names::push_normalised(norm, &inst.path, divider);
    };
    let mut top_next = 0;
    loop {
        let Some(&(inst, next, ..)) = stack.last() else {
            let Some(inst) = top.get(top_next) else {
                return out;
            };
            top_next += 1;
            scope.clear();
            norm.clear();
            enter(inst, &mut scope, &mut norm);
            push_inst(&mut out, inst, &scope, &norm, &mut seq, at);
            stack.push((inst, 0, 0, 0));
            continue;
        };
        if let Some(child) = inst.children.get(next) {
            if let Some(f) = stack.last_mut() {
                f.1 += 1;
            }
            let (sl, nl) = (scope.len(), norm.len());
            enter(child, &mut scope, &mut norm);
            push_inst(&mut out, child, &scope, &norm, &mut seq, at);
            stack.push((child, 0, sl, nl));
        } else {
            let (_, _, sl, nl) = stack.pop().unwrap_or((inst, 0, 0, 0));
            if !stack.is_empty() {
                scope.truncate(sl);
                norm.truncate(nl);
            }
        }
    }
}

/// What the match of one entry found.

/// Matches the entries of `saif` under `scope` to the nets of the design `d`.
///
/// `file` is the name of the file, kept in the annotation. `want_list` asks for the lines of
/// every entry and net in [`Matched::list`].
///
/// # Errors
/// `PWR0047` for a file that is not a backward file, `PWR0046` for a header without a positive
/// `DURATION`, `PWR0048` when no entry is under the scope, `PWR0058` for a design with a module
/// of two instances.
pub fn annotate_saif(
    saif: &Saif,
    scope: &str,
    file: &str,
    d: &Design,
    want_list: bool,
) -> Result<Matched, Diagnostic> {
    if saif.kind != Kind::Backward || !matches!(saif.content, Content::Backward(_)) {
        return Err(Diagnostic::new(
            SAIF_NOT_BACKWARD,
            format!(
                "{file} is not a backward SAIF file, so it holds no activity (the header's \
                 direction is `{}`)",
                saif.header.direction
            ),
        ));
    }
    let duration = match saif.header.duration {
        Some(v) if v.is_finite() && v > 0.0 => v,
        other => {
            return Err(Diagnostic::new(
                SAIF_NO_DURATION,
                format!(
                    "{file} has a DURATION of {}, which is not above 0, so no toggle count can \
                     become a density",
                    other.map_or_else(|| "none".to_owned(), |v| v.to_string())
                ),
            ));
        }
    };
    let divider = saif.header.divider;
    let unit_fs = timescale_fs(&saif.header);
    let scope_norm = names::normalised(scope, divider);
    let scope_segments = if scope.is_empty() {
        0
    } else {
        names::segments(scope, divider).count()
    };

    // The instances of the file: one serial walk, one step per instance.
    let insts = instances(saif, divider, &scope_norm, scope_segments);
    if !insts.iter().any(|i| i.under && i.len() > 0) {
        let mut tops: Vec<&str> = Vec::new();
        for i in insts.iter().filter(|i| i.len() > 0) {
            if tops.len() < FIRST && !tops.contains(&i.scope.as_str()) {
                tops.push(&i.scope);
            }
        }
        let seen = if tops.is_empty() {
            "the file has no net or port entry".to_owned()
        } else {
            format!("the instances of the file include: {}", tops.join(", "))
        };
        return Err(Diagnostic::new(
            SAIF_SCOPE_EMPTY,
            format!(
                "no entry of {file} is under the scope `{scope}`; {seen}. Give the instance \
                 path of the file that is the top of the netlist, in the divider of the file"
            ),
        ));
    }
    let input = Input {
        kind: SourceKind::Saif,
        insts,
        pre: Vec::new(),
        divider,
        duration,
        unit_fs,
        file,
        scope,
        design: saif.header.design.as_deref().unwrap_or(""),
    };
    run(input, d, want_list)
}
