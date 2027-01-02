//! The nodes of the recorded hierarchy as objects: `hier_node`, asked for by `hier:<node>`.
//!
//! The tree is `craft_db::HierRecord` (the instance tree that `design.flatten` records), indexed once
//! per view by [`crate::hier::HierIndex`], so a page costs the page: `design.object` with
//! `include` `children` gives the children of a node in `sort` order (`area`, the default, or
//! `name`) with the fields of each, one page of `limit` rows (at most 1000) from the cursor
//! `after` (the rank of the first child, 0 for the first page), and `design.find` lists nodes in
//! tree order or, with a name pattern, the matches with the ancestors that lead to them. The
//! fields are in the field reference; the colour fields come from the state of the view
//! (`view.colour`).

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;

use super::commands::{
    EntryOut, FieldOut, FindOutput, FindParams, IncludeParam, ItemOut, ObjectOut, ObjectParams,
    PageOut, SortParam,
};
use super::model::ref_text;
use super::{Kind, Limits, Mode};
use crate::hier::colour::ColourState;
use crate::hier::index::{HierIndex, Sort};
use craft_cmd_base::codes::{INSPECT_INVALID, INSPECT_NOT_FOUND};

/// The most rows of a page of `hier_node`.
pub(super) const MAX_PAGE: usize = 50;
const DEFAULT_ROWS: u32 = 50;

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
/// `APP1415` for a bad reference, `APP1416` for a node that is not there, `APP1423` for no recorded
/// hierarchy and `APP1424` for a record that is not a tree.
pub fn check(h: &HierIndex, name: &str) -> Result<u32, Diagnostic> {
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
    more: Option<u32>,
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
    put("more", &|| more.map(|m| m.to_string()));
    put("centre", &|| {
        s.centre().map(|c| format!("{} {}", c[0], c[1]))
    });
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
        fields: field_out(fields(h, state, n, matched, None, &|_| true)),
    }
}

/// `design.object` of a node: its fields, with `children` a page of the nodes below it, with
/// `path` the nodes from the top to it.
///
/// # Errors
/// `APP1415` for a part that does not apply, a bad page or cursor; `APP1416` for no such node, `APP1423` for
/// no recorded hierarchy and `APP1424` for a record that is not a tree.
pub(super) fn object(
    ctx: &Ctx,
    snap: &craft_db::Snapshot,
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
        let size = usize::try_from(p.limit.unwrap_or(DEFAULT_ROWS)).unwrap_or(usize::MAX);
        let size = super::page_limit(size, limits)
            .map_err(|e| Diagnostic::new(INSPECT_INVALID, e.message))?;
        if size > MAX_PAGE {
            return Err(invalid(format!(
                "a page of a hier_node has at most {MAX_PAGE} rows, `limit` is {size}"
            )));
        }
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
    let node = if let Some(row) = owner.strip_prefix("row:") {
        let row: u32 = row
            .parse()
            .map_err(|_| invalid("`row:` takes the number of an instance row"))?;
        h.node_of_row(row).ok_or_else(|| {
            Diagnostic::new(
                INSPECT_NOT_FOUND,
                format!("instance row {row} is no cell of a library master"),
            )
        })?
    } else {
        let (kind, name) = super::model::parse_ref(owner)
            .map_err(|e| Diagnostic::new(INSPECT_INVALID, e.message))?;
        if kind != Kind::Instance {
            return Err(invalid(
                "`owner` of a `hier_node` is an `inst:` reference or `row:<n>`",
            ));
        }
        h.node_of_name(name)
    };
    let chain = h.chain(node);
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
            module_positions: Vec::new(),
            fields: field_out(fields(h, state, n, Some(i == last), None, &|k| {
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
/// ancestors missing from the page, flagged `matched` false; `limit` counts matches. `after` is the
/// reference of the last match of the previous page; `count` counts the matches.
///
/// # Errors
/// `APP1415` for other kinds, a mode other than `glob`, a bad cursor or page.
#[allow(
    clippy::too_many_lines,
    reason = "the listing and the filter of the nodes of one query, in order"
)]
pub(super) fn find(
    ctx: &Ctx,
    snap: &craft_db::Snapshot,
    p: &FindParams,
    kinds: &[Kind],
    limits: &Limits,
) -> Result<FindOutput, Diagnostic> {
    if kinds.len() != 1 {
        return Err(invalid(
            "`hier_node` cannot be asked with other kinds: it has its own order, the tree order",
        ));
    }
    let view = crate::hier::of(ctx);
    let h = view.index(&snap.design)?;
    let state = view.store().current().clone();
    if let Some(owner) = &p.owner {
        return of_owner(h, &state, owner, &p.fields);
    }
    let size = super::page_limit(
        usize::try_from(p.limit.unwrap_or(DEFAULT_ROWS)).unwrap_or(usize::MAX),
        limits,
    )
    .map_err(|e| Diagnostic::new(INSPECT_INVALID, e.message))?;
    if size > MAX_PAGE {
        return Err(invalid(format!(
            "a page of hier_node has at most {MAX_PAGE} rows, `limit` is {size}"
        )));
    }
    let mode: Mode = p.match_mode.into();
    let pat = p.name.clone();
    if pat.as_deref().is_some_and(str::is_empty) {
        return Err(invalid("the name is empty"));
    }
    let node_of_ref = |r: &str, what: &str| -> Result<u32, Diagnostic> {
        let (kind, name) =
            super::model::parse_ref(r).map_err(|e| Diagnostic::new(INSPECT_INVALID, e.message))?;
        if kind != Kind::HierNode {
            return Err(invalid(format!(
                "`{what}` is a `hier:` reference for `hier_node`"
            )));
        }
        check(h, name)
    };
    let after = p
        .after
        .as_deref()
        .map(|a| node_of_ref(a, "after"))
        .transpose()?;
    let under = p
        .under
        .as_deref()
        .map(|u| node_of_ref(u, "under"))
        .transpose()?;
    if under.is_some() && pat.is_none() {
        return Err(invalid("`under` of a `hier_node` goes with a name pattern"));
    }
    let wanted = &p.fields;
    // With `fuzzy` a match carries its score and the characters of its instance and module name
    // that matched (the one matcher of names, for the page only).
    // One matcher for the request (its scratch space is made once), used by one row at a time.
    let fuzzy = std::cell::RefCell::new(
        (mode == Mode::Fuzzy)
            .then(|| pat.as_deref().and_then(craft_core::fuzzy::Fuzzy::new))
            .flatten(),
    );
    let hits = |n: u32, matched: Option<bool>| -> (Option<u32>, Vec<u32>, Vec<u32>) {
        let mut held = fuzzy.borrow_mut();
        match (held.as_mut(), matched) {
            (Some(matcher), Some(true)) => {
                let in_name = matcher.positions(h.name(n));
                let in_module = matcher.positions(h.module(n));
                let score = in_name
                    .as_ref()
                    .map(|x| x.0)
                    .max(in_module.as_ref().map(|x| x.0));
                (
                    score,
                    in_name.map(|x| x.1).unwrap_or_default(),
                    in_module.map(|x| x.1).unwrap_or_default(),
                )
            }
            _ => (None, Vec::new(), Vec::new()),
        }
    };
    let make = |n: u32, matched: Option<bool>, more: Option<u32>| {
        let (score, positions, module_positions) = hits(n, matched);
        ItemOut {
            kind: Kind::HierNode.name().to_owned(),
            id: n,
            name: h.name(n).to_owned(),
            reference: ref_text(Kind::HierNode, &n.to_string()),
            module: Some(h.module(n).to_owned()),
            score,
            positions,
            module_positions,
            fields: field_out(fields(h, &state, n, matched, more, &|k| {
                wanted.iter().any(|w| w == k)
            })),
            owners: None,
        }
    };
    let Some(pat) = pat else {
        // Without a pattern: the nodes in tree order.
        let from = after.map_or(0, |a| a + 1);
        if p.count {
            return Ok(FindOutput {
                items: Vec::new(),
                next: None,
                count: Some(u64::from(h.len().saturating_sub(from))),
                cut: false,
            });
        }
        let end = h
            .len()
            .min(from.saturating_add(u32::try_from(size).unwrap_or(u32::MAX)));
        return Ok(FindOutput {
            items: (from..end).map(|n| make(n, None, None)).collect(),
            next: (end < h.len()).then(|| ref_text(Kind::HierNode, &(end - 1).to_string())),
            count: None,
            cut: false,
        });
    };
    // The rank of a node: (best score first, node); outside `fuzzy` every score is the same, so
    // this is tree order. A node that is no fuzzy match has none.
    let rank = |n: u32| -> Option<(u32, u32)> {
        match fuzzy.borrow_mut().as_mut() {
            Some(f) => h.fuzzy_score(f, n).map(|s| (u32::MAX - s, n)),
            None => Some((0, n)),
        }
    };
    // The match a cursor names is the one before the page, found by a binary search of `seq` (in
    // rank order) by its rank; for a glob or an exact name (whose order is the tree order) the
    // first match after that node.
    let from = |seq: &[u32], a: u32| -> Result<usize, Diagnostic> {
        let not = || invalid(format!("`after` hier:{a} is not a match of this pattern"));
        let ka = rank(a).ok_or_else(not)?;
        let i = seq.partition_point(|&x| rank(x).is_some_and(|k| k <= ka));
        if mode == Mode::Fuzzy && (i == 0 || seq[i - 1] != a) {
            return Err(not());
        }
        Ok(i)
    };
    if let Some(parent) = under {
        // The next matches of one parent, no ancestors: found among its children per request.
        let seq = h.matched_under(mode, &pat, parent);
        let seq = seq.as_slice();
        let start = after.map_or(Ok(0), |a| from(seq, a))?;
        if p.count {
            return Ok(FindOutput {
                items: Vec::new(),
                next: None,
                count: Some((seq.len() - start) as u64),
                cut: false,
            });
        }
        let end = seq.len().min(start + size);
        let rest = seq.len() - end;
        let items = seq[start..end]
            .iter()
            .enumerate()
            .map(|(i, &n)| {
                let last = start + i + 1 == end;
                make(
                    n,
                    Some(true),
                    (last && rest > 0).then(|| u32::try_from(rest).unwrap_or(u32::MAX)),
                )
            })
            .collect();
        return Ok(FindOutput {
            items,
            next: (rest > 0).then(|| ref_text(Kind::HierNode, &seq[end - 1].to_string())),
            count: None,
            cut: false,
        });
    }
    let m = h.matched(mode, &pat);
    if p.count {
        return Ok(FindOutput {
            items: Vec::new(),
            next: None,
            count: Some(m.list.len() as u64),
            cut: false,
        });
    }
    // The first matches of every parent in tree order, each with the ancestors missing from the page;
    // the last of a parent that has more says how many.
    let seq = &m.eligible;
    let start = after.map_or(Ok(0), |a| from(seq, a))?;
    let end = seq.len().min(start + size);
    let mut emitted: BTreeSet<u32> = BTreeSet::new();
    let mut items = Vec::new();
    for &n in &seq[start..end] {
        for a in h.chain(n) {
            if a != n && emitted.insert(a) {
                items.push(make(a, Some(false), None));
            }
        }
        emitted.insert(n);
        items.push(make(n, Some(true), m.more_of(n)));
    }
    Ok(FindOutput {
        items,
        next: (end < seq.len()).then(|| ref_text(Kind::HierNode, &seq[end - 1].to_string())),
        count: None,
        cut: false,
    })
}
