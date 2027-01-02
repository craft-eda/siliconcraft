//! The transaction hook of the record: a commit that changes the recorded hierarchy
//! (the stage `uniquify` of `synthesize`, `design.flatten`) must leave every name of the record valid.
//!
//! The record names scopes and objects by path of instance names. `design.flatten` keeps the
//! instance tree in the `hier` record and `DesignViewOf` reads a flattened design through it, so
//! an instance path, a port or a net of a scope is the same name before and after. A leaf cell
//! is the cell `path/name`, a net that a boundary joined is still a net of its scope, and below
//! a kept instance the module hierarchy stays. The stage `uniquify` of `synthesize` renames modules, not
//! instances: the model attributes of a module are given to its copies.
//!
//! The hook builds the view of the design before and after the commit and, for every path of
//! the record (collected by [`crate::paths`], so a new field with a path is covered), compares
//! what is reached: the scopes of the path, and the object at its end. A path that the design
//! reached before and does not after is [`NAME_LOST`]: the record keeps the name and the commit
//! carries the error in its notes, so nothing is dropped silently. A name that the design did
//! not reach before (a name of a UPF object such as a domain, whose scope is reached) is checked
//! only by its scope.
//!
//! The stage `uniquify` of `synthesize` and `design.flatten` call [`check_change`] on the design of their
//! transaction before they commit, and refuse (`PWI0013`) when a name would be lost. The note
//! of the hook then covers the edits that the check cannot see: those made in the same
//! transaction after the check, or by a caller that commits without it.
//!
//! Cost: when the `hier` record did not change, one comparison of its tree pointer and of the
//! copy links, and nothing else. Otherwise two builds of the view, which are parallel, and one
//! walk per name of the record.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::hier_name::{self, Form, HierPath};
use craft_db::{Absorbed, CommitCx, Design, HIER, HierRecord};
use sc_upf::intent::{AttrTarget, DesignAttr, PortAttr};
use sc_upf::{DesignView, ObjectKind, ScopeId, walk_scopes};

use crate::codes::{ATTRS_COPIED, NAME_LOST, WOULD_LOSE_NAMES};
use crate::paths::collect;
use crate::record::PowerIntent;
use crate::view::DesignViewOf;

/// What a view reaches of `p`: the number of leading segments that scopes take, and a mask of
/// what the path names (bit 0 a scope, 1 an instance, 2 a port, 3 a net, 4 a pin of an instance
/// of the scope). The name of a scope may take several segments, so every way through the
/// scopes counts ([`walk_scopes`]).
fn walk(v: &DesignViewOf, p: &HierPath) -> (usize, u8) {
    let total = p.segments().count();
    if v.scope(p).is_some() {
        return (total, 1);
    }
    let has = |at: ScopeId, kind: ObjectKind, name: &str| {
        v.objects(at, kind)
            .binary_search_by(|n| n.as_ref().cmp(name))
            .is_ok()
    };
    let mut reached = 0;
    let mut mask = 0u8;
    walk_scopes(v, p.as_flat(), |at, rest| {
        let segs: Vec<&str> = hier_name::split(rest).collect();
        reached = reached.max(total - segs.len());
        match segs[..] {
            [leaf] => {
                for (bit, kind) in [
                    (2, ObjectKind::Instance),
                    (4, ObjectKind::Port),
                    (8, ObjectKind::Net),
                ] {
                    if has(at, kind, leaf) {
                        mask |= bit;
                    }
                }
            }
            // A pin of a leaf cell: an instance that is no child scope.
            [cell, _]
                if has(at, ObjectKind::Instance, cell)
                    && v.children(at)
                        .binary_search_by(|c| v.scope_name(*c).cmp(cell))
                        .is_err() =>
            {
                mask |= 16;
            }
            _ => {}
        }
        None::<()>
    });
    (reached, mask)
}

/// The first `n` segments of `p`.
fn leading(p: &HierPath, n: usize) -> HierPath {
    let text = hier_name::join(p.segments().take(n));
    HierPath::parse(Form::Flat, &text).unwrap_or_default()
}

/// The outermost scope of `v` on the way to the scope of the first `reached` segments of `p`
/// that takes more than `kept` of them.
fn outermost_lost(v: &DesignViewOf, p: &HierPath, reached: usize, kept: usize) -> HierPath {
    let mut at = leading(p, reached);
    while let Some((above, _)) = v.split_name(&at) {
        if above.segments().count() <= kept {
            break;
        }
        at = above;
    }
    at
}

/// What of the record `before` reached and `after` does not: one text per name, in the order
/// of the sorted names of the record.
///
/// Serial: one walk per name of the record, so its cost is the size of the intent, not of the
/// design.
fn lost(paths: &[HierPath], before: &DesignViewOf, after: &DesignViewOf) -> Vec<String> {
    let mut out = Vec::new();
    for p in paths {
        if p.is_root() {
            continue;
        }
        let (kb, ob) = walk(before, p);
        let (ka, oa) = walk(after, p);
        if ka < kb {
            out.push(format!(
                "the power intent names `{}`, and its scope `{}` is not in the design any more",
                hier_name::rooted(p.as_flat()),
                hier_name::rooted(outermost_lost(before, p, kb, ka).as_flat())
            ));
        } else if ob & !oa != 0 {
            out.push(format!(
                "the power intent names `{}`, which is not in the design any more",
                hier_name::rooted(p.as_flat())
            ));
        }
    }
    out
}

/// The order of `Intent::design_attrs`, as `sc_upf::resolve` makes it.
fn sort_design(list: &mut [DesignAttr]) {
    list.sort_by(|a, b| {
        (&a.target, &a.name, Reverse(a.rank), Reverse(a.source)).cmp(&(
            &b.target,
            &b.name,
            Reverse(b.rank),
            Reverse(b.source),
        ))
    });
}

/// The order of `Intent::port_attrs`, as `sc_upf::resolve` makes it.
fn sort_port(list: &mut [PortAttr]) {
    list.sort_by(|a, b| {
        (
            &a.target,
            &a.name,
            &a.ports,
            Reverse(a.rank),
            &a.dirs,
            &a.value,
        )
            .cmp(&(
                &b.target,
                &b.name,
                &b.ports,
                Reverse(b.rank),
                &b.dirs,
                &b.value,
            ))
    });
}

/// The model attributes of the origin of each copy, given to the copy. Gives the number of
/// attributes added.
fn copy_attributes(intent: &mut sc_upf::Intent, links: &[(String, String)]) -> usize {
    let mut added = 0;
    // A copy may be made from a copy of the same commit: repeat until nothing is added.
    for _ in 0..=links.len() {
        let mut more = 0;
        let have: BTreeSet<(AttrTarget, String, u8, sc_upf::intent::AttrSource)> = intent
            .design_attrs
            .iter()
            .map(|a| (a.target.clone(), a.name.clone(), a.rank, a.source))
            .collect();
        let mut new_design = Vec::new();
        for (copy, origin) in links {
            for a in &intent.design_attrs {
                if matches!(&a.target, AttrTarget::Model(m) if m == origin) {
                    let t = AttrTarget::Model(copy.clone());
                    if !have.contains(&(t.clone(), a.name.clone(), a.rank, a.source)) {
                        new_design.push(DesignAttr {
                            target: t,
                            ..a.clone()
                        });
                    }
                }
            }
        }
        more += new_design.len();
        intent.design_attrs.extend(new_design);
        let have: BTreeSet<(AttrTarget, String, sc_upf::intent::PortSel, u8, String)> = intent
            .port_attrs
            .iter()
            .map(|a| {
                (
                    a.target.clone(),
                    a.name.clone(),
                    a.ports.clone(),
                    a.rank,
                    a.value.clone(),
                )
            })
            .collect();
        let mut new_port = Vec::new();
        for (copy, origin) in links {
            for a in &intent.port_attrs {
                if matches!(&a.target, AttrTarget::Model(m) if m == origin) {
                    let t = AttrTarget::Model(copy.clone());
                    let key = (
                        t.clone(),
                        a.name.clone(),
                        a.ports.clone(),
                        a.rank,
                        a.value.clone(),
                    );
                    if !have.contains(&key) {
                        new_port.push(PortAttr {
                            target: t,
                            ..a.clone()
                        });
                    }
                }
            }
        }
        more += new_port.len();
        intent.port_attrs.extend(new_port);
        if more == 0 {
            break;
        }
        added += more;
    }
    // A power model for a module is for its copies as well.
    for m in &mut intent.power_models {
        for (copy, origin) in links {
            if m.item.for_models.contains(origin) && !m.item.for_models.contains(copy) {
                m.item.for_models.push(copy.clone());
                added += 1;
            }
        }
    }
    sort_design(&mut intent.design_attrs);
    sort_port(&mut intent.port_attrs);
    added
}

/// The copy links `(copy, origin)` that `after` has and `before` does not.
fn new_links(before: Option<&HierRecord>, after: &HierRecord) -> Vec<(String, String)> {
    let old: BTreeSet<(&str, &str)> = before
        .map(HierRecord::origins)
        .unwrap_or_default()
        .into_iter()
        .collect();
    after
        .origins()
        .into_iter()
        .filter(|l| !old.contains(l))
        .map(|(c, o)| (c.to_owned(), o.to_owned()))
        .collect()
}

/// The copy links of a change of the hierarchy from `before` to `after`, or `None` when the
/// hierarchy did not change (the tree of the `hier` record and its copy links are the same).
fn hierarchy_change(before: &Design, after: &Design) -> Option<Vec<(String, String)>> {
    let after_h = after.ext::<HierRecord>(&HIER)?;
    let before_h = before.ext::<HierRecord>(&HIER);
    let tree = after_h.rooted() && before_h.is_none_or(|b| !b.shares_tree_with(after_h));
    let links = new_links(before_h, after_h);
    (tree || !links.is_empty()).then_some(links)
}

/// The names of the record that `before` reaches and `after` does not, with the view of
/// `after`. `None` when the change cannot be compared (no hierarchy change, no libraries, or
/// no view of `before`); the errors of the view of `after` otherwise.
#[allow(clippy::type_complexity, reason = "one use")]
fn compare(
    rec: &PowerIntent,
    before: &Design,
    after: &Design,
) -> Option<Result<(Vec<String>, DesignViewOf), Vec<Diagnostic>>> {
    let (Some(lb), Some(la)) = (before.libs.as_deref(), after.libs.as_deref()) else {
        return None;
    };
    // A design the record was read on can be viewed; if the view before fails, there is
    // nothing to compare with.
    let before_view = DesignViewOf::new(before, lb).ok()?;
    let after_view = match DesignViewOf::new(after, la) {
        Ok(v) => v,
        Err(errs) => return Some(Err(errs)),
    };
    let mut paths = collect(&rec.intent);
    paths.sort();
    paths.dedup();
    Some(Ok((lost(&paths, &before_view, &after_view), after_view)))
}

/// The most names the refusal of [`check_change`] lists.
const LISTED: usize = 3;

/// Checks, before a step that changes the hierarchy (the stage `uniquify` of `synthesize`, `design.flatten`)
/// commits, that every name of the power intent record of `before` still resolves in `after`
/// (the design of the transaction, not committed yet).
///
/// The transaction hook cannot fail a commit; this check lets the command refuse before it.
/// A design without a record, or a change that leaves the hierarchy alone, passes at the cost
/// of one comparison of the records.
///
/// # Errors
/// `PWI0013` with the first names and the count of the names that would be lost, or the error
/// of the view of `after` (`PWI0005`, `PWI0006`, `PWI0008`, `PWI0009`).
pub fn check_change(before: &Design, after: &Design) -> Result<(), Diagnostic> {
    let Some(rec) = PowerIntent::of(before) else {
        return Ok(());
    };
    if hierarchy_change(before, after).is_none() {
        return Ok(());
    }
    match compare(rec, before, after) {
        None => Ok(()),
        Some(Err(mut errs)) => Err(errs.swap_remove(0)),
        Some(Ok((lost, _))) if lost.is_empty() => Ok(()),
        Some(Ok((lost, _))) => {
            let shown: Vec<&str> = lost.iter().take(LISTED).map(String::as_str).collect();
            let more = lost.len().saturating_sub(LISTED);
            let tail = if more > 0 {
                format!(" (and {more} more)")
            } else {
                String::new()
            };
            Err(Diagnostic::new(
                WOULD_LOSE_NAMES,
                format!(
                    "{} names of the power intent would not resolve after this step: {}{tail}",
                    lost.len(),
                    shown.join("; ")
                ),
            ))
        }
    }
}

pub(crate) fn absorb(rec: &PowerIntent, cx: &CommitCx<'_>) -> Absorbed {
    let Some(links) = hierarchy_change(cx.before, cx.after) else {
        return Absorbed::Keep;
    };
    let (mut notes, after) = match compare(rec, cx.before, cx.after) {
        None => return Absorbed::Keep,
        Some(Err(errs)) => return Absorbed::Replace(Arc::new(rec.clone()), errs),
        Some(Ok((lost, after))) => (
            lost.into_iter()
                .map(|m| Diagnostic::new(NAME_LOST, m))
                .collect::<Vec<_>>(),
            after,
        ),
    };
    let mut intent = rec.intent.clone();
    let mut changed = false;
    if !links.is_empty() {
        let added = copy_attributes(&mut intent, &links);
        if added > 0 {
            changed = true;
            notes.push(Diagnostic::new(
                ATTRS_COPIED,
                format!(
                    "{added} model attributes and power model targets were given to the {} copies that uniquify made",
                    links.len()
                ),
            ));
        }
    }
    for l in &mut intent.loads {
        if let Some(s) = after.scope(&l.instance) {
            let m = after.module_of(s);
            if l.module != m {
                m.clone_into(&mut l.module);
                changed = true;
            }
        }
    }
    if notes.is_empty() && !changed {
        return Absorbed::Keep;
    }
    Absorbed::Replace(Arc::new(PowerIntent { intent }), notes)
}
