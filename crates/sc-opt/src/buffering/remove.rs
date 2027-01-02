//! `remove_buffers`, and the removal of inserted buffer trees that the stage `buffer` and
//! `opt.repair_design` run before they build trees again.
//!
//! The marked instances come from one pass over the instance table in fixed blocks in
//! parallel; the trees are planned per root in parallel (`crate::remove`) and joined in root
//! order; the edit is one transaction, checked by `crate::remove::verify` before the commit.
//! Memory: the marked instances and the plans of the trees (the size of the edit), plus the
//! hierarchy index of the snapshot.

use std::collections::{BTreeMap, BTreeSet};

use crate::codes::{
    KEPT_BUFFERS, KEPT_CLOCK, KEPT_CONSTRAINED, KEPT_LOOP, KEPT_NOT_PLAIN, KEPT_TREES, NO_INSERTED,
};
use crate::remove::{self, Keep, RemovePlan, Scope};
use crate::{Hier, HierDelta};
use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, NetId};
use craft_db::Snapshot;
use craft_kernel::{Cx, try_map};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::remove_guard;

/// Which buffers `remove_buffers` takes out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScopeParam {
    /// The buffers a design-rule step inserted (marked `Repair`).
    #[default]
    Marked,
    /// Every plain buffer that is not a hold buffer and that the constraints, the clock network
    /// and the Liberty `dont_touch` leave to the removal.
    All,
}

/// What a removal took out and kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct RemovalOut {
    /// The candidates of the removal, before it: with `scope = marked` the live instances marked
    /// as inserted by a repair step, with `scope = all` every buffer cell candidate of the
    /// design.
    pub inserted: u64,
    /// The trees taken out.
    pub trees: u64,
    /// The buffers taken out.
    pub buffers: u64,
    /// The pins put back on the net of their tree's root.
    pub moved: u64,
    /// What was kept, by reason (`OPT0039`, `OPT0108`, `OPT0109`, `OPT0095`, `OPT0102`,
    /// `OPT0103`): trees with `scope = marked`, buffers with `scope = all`.
    pub kept: BTreeMap<String, u64>,
    /// With `scope = all`: the buffers taken out, by origin (`netlist`, `repair`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub buffers_by_origin: BTreeMap<String, u64>,
}

/// The marked live instances of `snap`, ascending.
pub fn inserted(snap: &Snapshot) -> Result<Vec<InstId>, Diagnostic> {
    remove::candidates_of(snap, Scope::Marked)
}

/// The removal plan of `set`, trees in parallel. Under `Scope::All` every tree must be taken
/// out: the buffers that stay were left out of the set by `group_with`.
pub fn plan(hier: &Hier<'_>, set: &[InstId], scope: Scope<'_>) -> Result<RemovePlan, Diagnostic> {
    plan_routed(hier, set, scope, &remove::routed_nets(hier.design))
}

/// [`plan`] with the routed nets of the design given (`remove::routed_nets`), for a caller that
/// plans many sets on one design: the list is one pass over the route tables.
pub fn plan_routed(
    hier: &Hier<'_>,
    set: &[InstId],
    scope: Scope<'_>,
    routed: &BTreeSet<NetId>,
) -> Result<RemovePlan, Diagnostic> {
    let g = remove::group_with(hier, set, routed, scope, craft_db::InstOrigin::Repair);
    let ks: Vec<usize> = (0..g.trees()).collect();
    let r = try_map(&ks, |_, &k| Ok(g.tree(k)))?;
    debug_assert!(
        matches!(scope, Scope::Marked) || r.iter().all(Result::is_ok),
        "a strip of scope all was kept as a whole tree"
    );
    Ok(g.finish(r))
}

fn keep_name(k: Keep) -> &'static str {
    match k {
        Keep::NotBuffer => "not_buffer",
        Keep::Port => "port",
        Keep::Routed => "routed",
        Keep::Constant => "constant",
        Keep::OtherDriver => "other_driver",
        Keep::Fixed => "fixed",
        Keep::Loop => "loop",
        Keep::DontTouch => "dont_touch",
        Keep::Clock => "clock",
        Keep::Constrained => "constrained",
    }
}

/// The epoch a commit started from, the epoch it made and what it changed in the hierarchy
/// index.
pub use crate::Commit;

/// Takes out the trees of the marked buffers of `snap` (the latest snapshot of `ctx.db`)
/// whose root or nets are in `only` (every tree when `None`), in one transaction checked by
/// `crate::remove::verify`. Emits one `OPT0039` per reason a tree was kept. Returns what it
/// did and, when it committed, the epoch of the commit with its [`HierDelta`] (the index of
/// `hier` is patched by it).
///
/// # Errors
/// A kernel error, a database error, `OPT0040` or `OPT0094`; nothing is committed then.
#[allow(
    clippy::too_many_arguments,
    reason = "the state of the command and its marks"
)]
pub fn remove_trees(
    ctx: &mut Cx<'_>,
    snap: &Snapshot,
    hier: &Hier<'_>,
    set: &[InstId],
    only: Option<&BTreeSet<NetId>>,
    goes: &dyn Fn(&crate::remove::Tree) -> bool,
    marks: &craft_db::dont_touch::DontTouch,
    blocked: &mut crate::Blocked,
) -> Result<(RemovalOut, Option<Commit>), Diagnostic> {
    remove_trees_in(
        ctx,
        snap,
        hier,
        set,
        only,
        goes,
        Scope::Marked,
        marks,
        blocked,
    )
}

/// [`remove_trees`] for the buffers `scope` allows.
///
/// # Errors
/// As [`remove_trees`].
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "the plan, the kept notes, the commit and its check in one order; the state of the command and its marks"
)]
pub fn remove_trees_in(
    ctx: &mut Cx<'_>,
    snap: &Snapshot,
    hier: &Hier<'_>,
    set: &[InstId],
    only: Option<&BTreeSet<NetId>>,
    goes: &dyn Fn(&crate::remove::Tree) -> bool,
    scope: Scope<'_>,
    marks: &craft_db::dont_touch::DontTouch,
    blocked: &mut crate::Blocked,
) -> Result<(RemovalOut, Option<Commit>), Diagnostic> {
    let mut out = RemovalOut {
        inserted: set.len() as u64,
        ..RemovalOut::default()
    };
    let mut p = plan(hier, set, scope)?;
    if !marks.is_empty() {
        let mut g = crate::Guard::new(hier.design, marks);
        p.keep_dont_touch(&mut g);
        blocked.merge(g.finish());
    }
    if let Some(only) = only {
        p.trees
            .retain(|t| t.nets.iter().any(|n| only.contains(n)) && goes(t));
        // A kept tree counts by its root and by the nets its buffers drive.
        let d = &snap.design;
        let drives = |b: InstId| {
            d.libs
                .as_deref()
                .and_then(|l| crate::edit::buffer_nets(d, l, b))
                .is_some_and(|(_, z)| only.contains(&z))
        };
        p.kept.retain(|k| {
            k.root.is_some_and(|r| only.contains(&r)) || k.insts.iter().any(|&b| drives(b))
        });
    }
    let mut kept: BTreeMap<Keep, (u64, InstId, Option<remove::Named>)> = BTreeMap::new();
    for k in &p.kept {
        let e = kept
            .entry(k.why)
            .or_insert((0, k.insts[0], k.named.clone()));
        // Under scope all the count is of buffers; under scope marked it is of trees.
        e.0 += if matches!(scope, Scope::All(_)) {
            k.insts.len() as u64
        } else {
            1
        };
    }
    let d = &snap.design;
    for (why, (n, first, named)) in &kept {
        out.kept.insert(keep_name(*why).to_owned(), *n);
        let name = d.inst_name(first);
        let diag = match why {
            Keep::Clock => Diagnostic::new(
                KEPT_CLOCK,
                format!("{n} buffers are kept: {}, such as `{name}`", why.text()),
            ),
            Keep::Constrained => {
                let by = named
                    .as_ref()
                    .map_or_else(String::new, |c| format!(" by `{}` ({})", c.command, c.at));
                Diagnostic::new(
                    KEPT_CONSTRAINED,
                    format!("{n} buffers are kept: {}, such as `{name}`{by}", why.text()),
                )
            }
            Keep::NotBuffer if matches!(scope, Scope::All(_)) => Diagnostic::new(
                KEPT_NOT_PLAIN,
                format!("{n} buffers are kept: {}, such as `{name}`", why.text()),
            ),
            Keep::Loop if matches!(scope, Scope::All(_)) => Diagnostic::new(
                KEPT_LOOP,
                format!("{n} buffers are kept: {}, such as `{name}`", why.text()),
            ),
            _ if matches!(scope, Scope::All(_)) => Diagnostic::new(
                KEPT_BUFFERS,
                format!("{n} buffers are kept: {}, such as `{name}`", why.text()),
            ),
            _ => Diagnostic::new(
                KEPT_TREES,
                format!(
                    "{n} trees of inserted buffers are kept: {}, such as the tree of `{name}`",
                    why.text()
                ),
            ),
        };
        ctx.env.emit(diag);
    }
    if p.trees.is_empty() {
        return Ok((out, None));
    }
    let mut txn = ctx.db.begin();
    if let Err(e) = remove::apply(&mut txn, &p) {
        drop(txn);
        return Err(e);
    }
    let r = match remove::verify(hier, &txn, scope) {
        Ok(r) => r,
        Err(e) => {
            drop(txn);
            return Err(e);
        }
    };
    let delta = HierDelta::of(&snap.design, txn.design(), txn.ops());
    let change = txn.commit("remove buffers");
    // A mark that went with a removed net is told, not lost.
    for note in change.notes {
        ctx.env.emit(note);
    }
    out.trees = p.trees.len() as u64;
    out.buffers = r.buffers as u64;
    if matches!(scope, Scope::All(_)) {
        for t in &p.trees {
            for &i in &t.insts {
                let o = match snap.design.insts.origin_of(i) {
                    craft_db::InstOrigin::Netlist => "netlist",
                    craft_db::InstOrigin::Repair => "repair",
                    craft_db::InstOrigin::Hold => "hold",
                };
                *out.buffers_by_origin.entry(o.to_owned()).or_insert(0) += 1;
            }
        }
    }
    out.moved = r.moved as u64;
    Ok((out, Some((snap.epoch, change.epoch, delta))))
}

/// Takes out the buffers `scope` names from the design of `ctx`: the body of the pass `remove_buffers`.
///
/// # Errors
/// A kernel error, a database error, `OPT0040` or `OPT0094` (nothing is committed then), `OPT0116`.
pub fn run_removal(ctx: &mut Cx<'_>, scope: ScopeParam) -> Result<RemovalOut, Diagnostic> {
    let snap = ctx.db.snapshot();
    let Some(libs) = snap.design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let phase = ctx.env.live.phase("remove");
    let hier = Hier::new(&snap.design, libs)?;
    if scope == ScopeParam::All {
        return run_all(ctx, &snap, &hier, libs);
    }
    let set = inserted(&snap)?;
    if set.is_empty() {
        ctx.env.emit(Diagnostic::new(
            NO_INSERTED,
            "the design has no buffer inserted by a design-rule step; nothing to take out",
        ));
        return Ok(RemovalOut::default());
    }
    let marks = sc_timing::ctx::dont_touch_marks_in(ctx)?;
    let mut blocked = crate::Blocked::default();
    let (out, _) = remove_trees(
        ctx,
        &snap,
        &hier,
        &set,
        None,
        &|_| true,
        &marks,
        &mut blocked,
    )?;
    for n in blocked.diagnostics("remove_buffers", &snap.design, &snap.design) {
        ctx.env.emit(n);
    }
    drop(phase);
    metrics(ctx, &out);
    Ok(out)
}

#[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
fn metrics(ctx: &mut Cx<'_>, out: &RemovalOut) {
    for (name, v) in [
        ("inserted", out.inserted),
        ("trees", out.trees),
        ("buffers", out.buffers),
        ("moved", out.moved),
    ] {
        ctx.env
            .events
            .metric(None, &format!("remove_buffers.{name}"), v as f64);
    }
}

/// `scope = all`: takes out every plain buffer the guard leaves to the removal. A tree with a
/// buffer or a net that `set_dont_touch` marks stays, as with the default scope.
fn run_all(
    ctx: &mut Cx<'_>,
    snap: &Snapshot,
    hier: &Hier<'_>,
    libs: &craft_db::LibSet,
) -> Result<RemovalOut, Diagnostic> {
    let set = remove::candidates_of(snap, Scope::All(&remove::Guard::default()))?;
    let guard = remove_guard::guard(ctx, snap, libs, &set)?;
    let marks = sc_timing::ctx::dont_touch_marks_in(ctx)?;
    let mut blocked = crate::Blocked::default();
    let phase = ctx.env.live.phase("remove");
    let (out, _) = remove_trees_in(
        ctx,
        snap,
        hier,
        &set,
        None,
        &|_| true,
        Scope::All(&guard),
        &marks,
        &mut blocked,
    )?;
    for n in blocked.diagnostics("remove_buffers", &snap.design, &snap.design) {
        ctx.env.emit(n);
    }
    drop(phase);
    metrics(ctx, &out);
    Ok(out)
}
