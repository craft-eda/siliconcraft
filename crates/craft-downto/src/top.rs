//! The top of a run: its library, and the errors of the sources that leave it without a design.

use std::collections::BTreeSet;

use downto::api::{Diagnostic, Lookup, Session, UnitKind};
use downto::{Kind, SourceId, Span};

use crate::{Failure, Finding, Source, folded, listed};

/// The error of `downto` for a top without an architecture. A configuration without its
/// architecture is an error of the report.
const ARCHITECTURE: &str = "DT0430";

/// The library of the top `entity`: the one that is given, or the only one of the sources that has
/// an entity or a configuration of this name.
pub(crate) fn library<'a>(
    session: &Session,
    sources: &[Source<'a>],
    given: Option<&'a str>,
    entity: &str,
) -> Result<&'a str, Failure> {
    if let Some(given) = given {
        return Ok(given);
    }
    let mut names = BTreeSet::new();
    let mut all: Vec<&str> = sources.iter().map(|s| s.library).collect();
    all.retain(|library| names.insert(folded(library)));
    all.sort_unstable();
    match all.as_slice() {
        [] => return Ok("work"),
        [only] => return Ok(only),
        _ => {}
    }
    let is_top = |kind| matches!(kind, UnitKind::Entity | UnitKind::Configuration);
    // A top that is declared twice is there, and the run says so.
    let is_declared = |library: &str| {
        session.units().units.iter().any(|info| {
            is_top(info.id.kind)
                && folded(info.id.library.as_str()) == folded(library)
                && folded(info.id.primary.as_str()) == folded(entity)
        })
    };
    let has = |library: &&str| match session.lookup(library, entity) {
        Lookup::Found(unit) => is_top(unit.kind),
        Lookup::Ambiguous(_) => is_declared(library),
        Lookup::Missing | Lookup::WrongKind(_) => false,
    };
    let found: Vec<&str> = all.iter().copied().filter(has).collect();
    match found.as_slice() {
        [only] => Ok(only),
        [] => Err(Failure::Request(format!(
            "no entity or configuration {entity} in the libraries {}",
            all.join(", ")
        ))),
        _ => Err(Failure::Request(format!(
            "the top {entity} is in several libraries: {}; name it as `library.entity`",
            found.join(", ")
        ))),
    }
}

/// Why `downto` does not start from the top: an error of the sources where they are at fault, with
/// what it says of them, and else the words `why` on the request.
pub(crate) fn failure(
    session: &Session,
    sources: &[Source<'_>],
    (library, entity): (&str, &str),
    why: String,
) -> Failure {
    let unit = match session.lookup(library, entity) {
        Lookup::Found(unit) => unit,
        // Each copy has an error of its own.
        Lookup::Ambiguous(_) => return Failure::Sources(said(session)),
        Lookup::Missing | Lookup::WrongKind(_) => return Failure::Request(why),
    };
    let message = why.strip_prefix(ARCHITECTURE);
    let Some(message) = message.and_then(|m| m.strip_prefix(": ")) else {
        return Failure::Request(why);
    };
    let units = session.units();
    let Some(entity) = units.units.iter().find(|u| u.id == unit) else {
        return Failure::Request(message.to_owned());
    };
    let mut findings = said(session);
    // An architecture that is declared twice counts as none, and each copy has an error.
    let secondaries = session.secondaries(&unit);
    let has_architecture = (secondaries.iter()).any(|s| s.kind == UnitKind::Architecture);
    if has_architecture {
        return Failure::Sources(findings);
    }
    let id = SourceId(entity.file.0);
    let text = usize::try_from(id.0).ok().and_then(|at| sources.get(at));
    let range = text
        .and_then(|source| name(source.text.get(entity.range.clone())?))
        .map_or(entity.range.clone(), |name| {
            entity.range.start + name.start..entity.range.start + name.end
        });
    findings.push(Finding {
        path: entity.path.clone(),
        diagnostic: Diagnostic::error(ARCHITECTURE, Span { source: id, range }, message),
        related: Vec::new(),
    });
    Failure::Sources(findings)
}

/// What `downto` says of the sources without a top.
fn said(session: &Session) -> Vec<Finding> {
    listed(session, session.eval(false).exprs.types.diagnostics)
}

/// The place of the name in the text of an entity declaration.
fn name(text: &str) -> Option<std::ops::Range<usize>> {
    let lexed = downto::lex(downto::Source {
        id: SourceId(0),
        text,
    });
    let after = lexed
        .tokens
        .into_iter()
        .skip_while(|t| t.kind != Kind::Entity);
    let mut names = after.filter(|t| matches!(t.kind, Kind::Identifier | Kind::ExtendedIdentifier));
    names.next().map(|t| t.span.range)
}
