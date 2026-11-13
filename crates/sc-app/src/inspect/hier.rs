//! The nodes of the recorded hierarchy as objects: `hier_node`, asked for by `hier:<node>`.
//!
//! The tree is `sc_db::HierRecord` (the instance tree that `design.flatten` records), indexed once
//! per view by [`crate::hier::HierIndex`], so a page costs the page: `design.object` with
//! `include` `children` gives the children of a node in `sort` order (`area`, the default, or
//! `name`) with the fields of each, one page of `limit` rows (at most 1000) from the cursor
//! `after` (the rank of the first child, 0 for the first page), and `design.find` lists nodes in
//! tree order or, with a name pattern, the matches with the ancestors that lead to them. The
//! fields are in the field reference; the colour fields come from the state of the view
//! (`view.colour`).

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_kernel::Ctx;

use super::commands::{
    EntryOut, FieldOut, FindOutput, FindParams, IncludeParam, ItemOut, MatchParam, ObjectOut,
    ObjectParams, PageOut, SortParam,
};
use super::model::ref_text;
use super::{Kind, Limits};
use crate::codes::{INSPECT_INVALID, INSPECT_NOT_FOUND};
use crate::hier::colour::ColourState;
use crate::hier::index::{HierIndex, Sort};

fn invalid(m: impl Into<String>) -> Diagnostic {
    Diagnostic::new(INSPECT_INVALID, m.into())
}

/// The node of the text after `hier:`.
///
/// # Errors
/// `APP1415` when it is not a number.
pub(super) fn parse(name: &str) -> Result<u32, Diagnostic> {
    name.parse::<u32>()
        .map_err(|_| invalid("a hierarchy reference is `hier:<node>`"))
}

/// The node `name` of the hierarchy `h`.
///
/// # Errors
/// `APP1415` for a bad reference, `APP1416` for a node that is not there.
pub(crate) fn check(h: &HierIndex, name: &str) -> Result<u32, Diagnostic> {
    let n = parse(name)?;
    if n >= h.len() {
        return Err(Diagnostic::new(
            INSPECT_NOT_FOUND,
            format!("the hierarchy has {} nodes, no node {n}", h.len()),
        ));
    }
    Ok(n)
}

fn dbu_box(b: [i32; 4]) -> String {
    format!("{} {} {} {}", b[0], b[1], b[2], b[3])
}

/// The fields of node `n` that `want` takes, in the order of the field table. `matched` is the
/// field `matched` of a page of `design.find`.
fn fields(
    h: &HierIndex,
    state: &ColourState,
    n: u32,
    matched: Option<bool>,
    want: &dyn Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let s = h.sub(n);
    let mut put = |k: &'static str, v: &dyn Fn() -> Option<String>| {
        if want(k)
            && let Some(v) = v()
        {
            out.push((k, v));
        }
    };
    put("node", &|| Some(n.to_string()));
    put("name", &|| Some(h.name(n).to_owned()));
    put("module", &|| Some(h.module(n).to_owned()));
    put("path", &|| Some(h.path(n).to_owned()));
    put("depth", &|| Some(h.depth(n).to_string()));
    put("levels", &|| Some(h.levels().to_string()));
    put("parent", &|| h.parent(n).map(|p| p.to_string()));
    put("children", &|| Some(h.child_count(n).to_string()));
    put("cells", &|| Some(s.cells.to_string()));
    put("macros", &|| Some(s.macros.to_string()));
    put("area", &|| Some(s.area.to_string()));
    put("share", &|| Some(h.share(n).to_string()));
    put("area_seq", &|| Some(s.seq.to_string()));
    put("area_comb", &|| Some(s.comb().to_string()));
    put("area_buf", &|| Some(s.buf.to_string()));
    put("bbox", &|| s.placed().then(|| dbu_box(s.bbox)));
    put("utilisation", &|| h.utilisation(n).map(|u| u.to_string()));
    put("colour", &|| {
        state
            .source(h, n)
            .and_then(|a| state.colours.get(&a))
            .map(|c| c.slot.to_string())
    });
    put("colour_from", &|| state.source(h, n).map(|a| a.to_string()));
    put("matched", &|| matched.map(|m| m.to_string()));
    out
}

fn field_out(f: Vec<(&'static str, String)>) -> Vec<FieldOut> {
    f.into_iter()
        .map(|(k, v)| FieldOut {
            name: k.to_owned(),
            value: v,
        })
        .collect()
}

fn entry(h: &HierIndex, state: &ColourState, n: u32, matched: Option<bool>) -> EntryOut {
    EntryOut {
        kind: Kind::HierNode.name().to_owned(),
        id: n,
        reference: ref_text(Kind::HierNode, &n.to_string()),
        name: h.name(n).to_owned(),
        module: Some(h.module(n).to_owned()),
        has_children: h.child_count(n) > 0,
        fields: field_out(fields(h, state, n, matched, &|_| true)),
    }
}

/// `design.object` of a node: its fields, with `children` a page of the nodes below it, with
/// `path` the nodes from the top to it.
///
/// # Errors
/// `APP1415` for a part that does not apply, a bad page or cursor; `APP1416` for no hierarchy or no
/// such node.
pub(super) fn object(
    ctx: &Ctx,
    snap: &sc_db::Snapshot,
    p: &ObjectParams,
    node: u32,
    limits: &Limits,
) -> Result<ObjectOut, Diagnostic> {
    for part in &p.include {
        if !matches!(part, IncludeParam::Children | IncludeParam::Path) {
            return Err(Diagnostic::new(
                INSPECT_INVALID,
                format!(
                    "`{}` does not apply to a hier_node",
                    match part {
                        IncludeParam::Connections => "connections",
                        IncludeParam::Pins => "pins",
                        _ => "shapes",
                    }
                ),
            ));
        }
    }
    let view = crate::hier::of(ctx);
    let h = view.index(&snap.design)?;
    let state = view.store().current().clone();
    let me = entry(h, &state, node, None);
    let mut out = ObjectOut {
        kind: me.kind.clone(),
        id: node,
        reference: me.reference.clone(),
        name: me.name.clone(),
        has_children: me.has_children,
        rect: h.sub(node).placed().then(|| h.sub(node).bbox),
        fields: me.fields,
        connections: None,
        pins: None,
        children: None,
        shapes: None,
        path: None,
        owners: None,
    };
    if p.include.contains(&IncludeParam::Children) {
        let size = usize::try_from(p.limit.unwrap_or(super::commands::DEFAULT_PAGE))
            .unwrap_or(usize::MAX);
        let size = super::page_limit(size, limits)
            .map_err(|e| Diagnostic::new(INSPECT_INVALID, e.message))?;
        let sort = match p.sort.unwrap_or(SortParam::Area) {
            SortParam::Area => Sort::Area,
            SortParam::Name => Sort::Name,
        };
        let kids = h.children(node, sort);
        let start = usize::try_from(p.after).unwrap_or(usize::MAX);
        if start > kids.len() {
            return Err(invalid(
                "`after` is past the last child: pass the `next` of the previous page",
            ));
        }
        let end = kids.len().min(start.saturating_add(size));
        out.children = Some(PageOut {
            items: kids[start..end]
                .iter()
                .map(|&k| entry(h, &state, k, None))
                .collect(),
            next: (end < kids.len()).then_some(end as u64),
        });
    }
    if p.include.contains(&IncludeParam::Path) {
        out.path = Some(
            h.chain(node)
                .into_iter()
                .map(|n| entry(h, &state, n, None))
                .collect(),
        );
    }
    Ok(out)
}

/// The nodes from the top to the one a cell belongs to (`owner` `inst:<flat name>`), the last flagged
/// `matched`.
fn of_owner(
    h: &HierIndex,
    state: &ColourState,
    owner: &str,
    wanted: &[String],
) -> Result<FindOutput, Diagnostic> {
    let (kind, name) = super::model::parse_ref(owner)
        .map_err(|e| Diagnostic::new(INSPECT_INVALID, e.message))?;
    if kind != Kind::Instance {
        return Err(invalid("`owner` of a `hier_node` is an `inst:` reference"));
    }
    let chain = h.chain(h.node_of_name(name));
    let last = chain.len() - 1;
    let items = chain
        .into_iter()
        .enumerate()
        .map(|(i, n)| ItemOut {
            kind: Kind::HierNode.name().to_owned(),
            id: n,
            name: h.name(n).to_owned(),
            reference: ref_text(Kind::HierNode, &n.to_string()),
            module: Some(h.module(n).to_owned()),
            score: None,
            positions: Vec::new(),
            fields: field_out(fields(h, state, n, Some(i == last), &|k| {
                wanted.iter().any(|w| w == k)
            })),
            owners: None,
        })
        .collect();
    Ok(FindOutput {
        items,
        next: None,
        count: None,
        cut: false,
    })
}

/// `design.find` of kind `hier_node`: one kind, no `under`. Without a name the nodes in tree order,
/// with a glob the matches (the instance name or the module) in tree order, each with the
/// ancestors not yet in the page, flagged `matched` false; `limit` counts matches. `after` is the
/// reference of the last match of the previous page; `count` counts the matches.
///
/// # Errors
/// `APP1415` for other kinds, a mode other than `glob`, a bad cursor or page.
pub(super) fn find(
    ctx: &Ctx,
    snap: &sc_db::Snapshot,
    p: &FindParams,
    kinds: &[Kind],
    limits: &Limits,
) -> Result<FindOutput, Diagnostic> {
    if kinds.len() != 1 {
        return Err(invalid(
            "`hier_node` cannot be asked with other kinds: it has its own order, the tree order",
        ));
    }
    if p.under.is_some() || p.match_mode != MatchParam::Glob {
        return Err(invalid(
            "`hier_node` takes no `under` and only the `glob` pattern, case ignored",
        ));
    }
    let view = crate::hier::of(ctx);
    let h = view.index(&snap.design)?;
    let state = view.store().current().clone();
    if let Some(owner) = &p.owner {
        return of_owner(h, &state, owner, &p.fields);
    }
    let size = super::page_limit(
        usize::try_from(p.limit.unwrap_or(super::commands::DEFAULT_PAGE)).unwrap_or(usize::MAX),
        limits,
    )
    .map_err(|e| Diagnostic::new(INSPECT_INVALID, e.message))?;
    let pat = p.name.as_deref().map(str::to_lowercase);
    if pat.as_deref().is_some_and(str::is_empty) {
        return Err(invalid("the name is empty"));
    }
    let from = match p.after.as_deref() {
        None => 0,
        Some(a) => {
            let (kind, name) = super::model::parse_ref(a)
                .map_err(|e| Diagnostic::new(INSPECT_INVALID, e.message))?;
            if kind != Kind::HierNode {
                return Err(invalid("`after` is a `hier:` reference for `hier_node`"));
            }
            check(h, name)?.saturating_add(1)
        }
    };
    let matches: Box<dyn Iterator<Item = u32>> = match pat.as_deref() {
        Some(pat) => Box::new(h.matches(pat, from)),
        None => Box::new(from..h.len()),
    };
    if p.count {
        let n = match pat.as_deref() {
            Some(pat) => h.matches(pat, from).count(),
            None => (h.len() - from.min(h.len())) as usize,
        };
        return Ok(FindOutput {
            items: Vec::new(),
            next: None,
            count: Some(n as u64),
            cut: false,
        });
    }
    let wanted = &p.fields;
    let mut emitted: BTreeSet<u32> = BTreeSet::new();
    let mut rows: Vec<(u32, bool)> = Vec::new();
    let (mut taken, mut last, mut more) = (0usize, 0u32, false);
    for m in matches {
        if taken == size {
            more = true;
            break;
        }
        if pat.is_some() {
            for a in h.chain(m) {
                if a != m && emitted.insert(a) {
                    rows.push((a, false));
                }
            }
        }
        emitted.insert(m);
        rows.push((m, true));
        taken += 1;
        last = m;
    }
    let items = rows
        .into_iter()
        .map(|(n, matched)| ItemOut {
            kind: Kind::HierNode.name().to_owned(),
            id: n,
            name: h.name(n).to_owned(),
            reference: ref_text(Kind::HierNode, &n.to_string()),
            module: Some(h.module(n).to_owned()),
            score: None,
            positions: Vec::new(),
            fields: field_out(fields(
                h,
                &state,
                n,
                pat.is_some().then_some(matched),
                &|k| wanted.iter().any(|w| w == k),
            )),
            owners: None,
        })
        .collect();
    Ok(FindOutput {
        items,
        next: more.then(|| ref_text(Kind::HierNode, &last.to_string())),
        count: None,
        cut: false,
    })
}
