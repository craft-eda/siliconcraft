//! `opt.remove_buffers`, and the removal of inserted buffer trees that `opt.buffer` and
//! `opt.repair_design` run before they build trees again.
//!
//! The marked instances come from one pass over the instance table in fixed blocks in
//! parallel; the trees are planned per root in parallel (`sc_opt::remove`) and joined in root
//! order; the edit is one transaction, checked by `sc_opt::remove::verify` before the commit.
//! Memory: the marked instances and the plans of the trees (the size of the edit), plus the
//! hierarchy index of the snapshot.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::id::{InstId, NetId};
use sc_db::Snapshot;
use sc_kernel::{Ctx, try_map};
use sc_opt::codes::{
    KEPT_BUFFERS, KEPT_CLOCK, KEPT_CONSTRAINED, KEPT_LOOP, KEPT_NOT_PLAIN, KEPT_TREES, NO_INSERTED,
};
use sc_opt::remove::{self, Keep, RemovePlan, Scope};
use sc_opt::{Hier, HierDelta};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::remove_guard;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(RemoveCmd));
}

/// Which buffers `opt.remove_buffers` takes out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScopeParam {
    /// The buffers a design-rule step inserted (marked `Repair`).
    #[default]
    Marked,
    /// Every plain buffer that is not a hold buffer and that the constraints, the clock network
    /// and the Liberty `dont_touch` leave to the removal.
    All,
}

/// The parameters of `opt.remove_buffers`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveParams {
    /// Which buffers to take out. Default `marked`: the buffers a design-rule step inserted.
    /// `all`: every plain buffer by its Liberty function, also those of the netlist, except
    /// hold buffers, cells with the Liberty `dont_touch`, buffers on a net with a port, routing
    /// or a constant, on the clock network, or named by a constraint.
    #[serde(default)]
    pub scope: ScopeParam,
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
pub(super) fn inserted(snap: &Snapshot) -> Result<Vec<InstId>, Diagnostic> {
    candidates(snap, Scope::Marked)
}

/// The live instances of `snap` that `scope` allows, ascending.
pub(super) fn candidates(snap: &Snapshot, scope: Scope<'_>) -> Result<Vec<InstId>, Diagnostic> {
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return Ok(Vec::new());
    };
    let blocks: Vec<u32> = (0..d.insts.len().div_ceil(remove::BLOCK)).collect();
    let parts = try_map(&blocks, |_, &b| Ok(remove::candidates(d, libs, b, scope)))?;
    Ok(parts.into_iter().flatten().collect())
}

/// The removal plan of `set`, trees in parallel. Under `Scope::All` every tree must be taken
/// out: the buffers that stay were left out of the set by `group_with`.
pub(super) fn plan(
    hier: &Hier<'_>,
    set: &[InstId],
    scope: Scope<'_>,
) -> Result<RemovePlan, Diagnostic> {
    let routed = remove::routed_nets(hier.design);
    let g = remove::group_with(hier, set, &routed, scope, sc_db::InstOrigin::Repair);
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
pub(super) use sc_opt::Commit;

/// Takes out the trees of the marked buffers of `snap` (the latest snapshot of `ctx.db`)
/// whose root or nets are in `only` (every tree when `None`), in one transaction checked by
/// `sc_opt::remove::verify`. Emits one `OPT0039` per reason a tree was kept. Returns what it
/// did and, when it committed, the epoch of the commit with its [`HierDelta`] (the index of
/// `hier` is patched by it).
///
/// # Errors
/// A kernel error, a database error, `OPT0040` or `OPT0094`; nothing is committed then.
#[allow(
    clippy::too_many_arguments,
    reason = "the state of the command and its marks"
)]
pub(super) fn remove_trees(
    ctx: &mut Ctx,
    snap: &Snapshot,
    hier: &Hier<'_>,
    set: &[InstId],
    only: Option<&BTreeSet<NetId>>,
    goes: &dyn Fn(&sc_opt::remove::Tree) -> bool,
    marks: &sc_db::dont_touch::DontTouch,
    blocked: &mut sc_opt::Blocked,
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
pub(super) fn remove_trees_in(
    ctx: &mut Ctx,
    snap: &Snapshot,
    hier: &Hier<'_>,
    set: &[InstId],
    only: Option<&BTreeSet<NetId>>,
    goes: &dyn Fn(&sc_opt::remove::Tree) -> bool,
    scope: Scope<'_>,
    marks: &sc_db::dont_touch::DontTouch,
    blocked: &mut sc_opt::Blocked,
) -> Result<(RemovalOut, Option<Commit>), Diagnostic> {
    let mut out = RemovalOut {
        inserted: set.len() as u64,
        ..RemovalOut::default()
    };
    let mut p = plan(hier, set, scope)?;
    if !marks.is_empty() {
        let mut g = sc_opt::Guard::new(hier.design, marks);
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
                .and_then(|l| super::recover::nets_of(d, l, b))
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
        let name = sc_core::names::NameLookup::name(d, *d.insts.name.get(first.raw()));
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
                    sc_db::InstOrigin::Netlist => "netlist",
                    sc_db::InstOrigin::Repair => "repair",
                    sc_db::InstOrigin::Hold => "hold",
                };
                *out.buffers_by_origin.entry(o.to_owned()).or_insert(0) += 1;
            }
        }
    }
    out.moved = r.moved as u64;
    Ok((out, Some((snap.epoch, change.epoch, delta))))
}

struct RemoveCmd;

impl Command<Ctx> for RemoveCmd {
    type Params = RemoveParams;
    type Output = RemovalOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.remove_buffers",
            "Take out the buffer trees that design-rule repair inserted",
            CommandKind::Mutation,
            Stability::Experimental,
            &["opt", "timing", "wire", "kernel.backend.sta"],
            &[],
        )
        .with_description(
            "Takes out every buffer that a design-rule step inserted (`opt.buffer`, `opt.repair_design`; such cells carry the mark `Repair` in the database) and puts the loads of each tree of them back on the net of the driver above the tree, as the flow does before placement so that the repair after placement starts from the netlist of synthesis.\n\n\
            The buffers are grouped into trees by the net of the driver above them. A tree stays as it is when a cell of it is no plain buffer or has another connected pin, a net of it carries a port, routing or a constant or has another driver or a bidirectional pin, a buffer of it is fixed, or its buffers drive each other in a loop: one note per reason (`OPT0039`). The edit is checked by an independent check (`OPT0040`, `OPT0094` with `scope = \"all\"`) and committed in one transaction. A design with no marked cell is the note `OPT0041`; a design read from a netlist file has none. With the default `scope = \"marked\"` buffers of the netlist are never touched.\n\n\
            With `scope = \"all\"` every plain buffer of the design is a candidate, also those of the netlist, except buffers marked as hold buffers and cells with the Liberty `dont_touch` of the cells the library keeps it for. A buffer stays, and its loads stay on it, when its output net carries a port, has routing, is constant or has another driver, when the buffer is fixed, when its output net is on the clock network (`OPT0108`), or when a constraint names the buffer, a pin of it or its output net (`OPT0109`, with the command and its line). The objects the constraints name are found with the resolver of the timer, so `-hierarchical`, `-of_objects`, `-filter`, queries with no pattern and hierarchy pins count as in the timing; a query it cannot answer, such as `-regexp` or `-nocase`, refuses this scope (`OPT0116`). A tree with a buffer or a net that `set_dont_touch` marks stays as with the default scope (note `OPT0090`). The other buffers kept by the netlist rules are the note `OPT0095`. The output counts the buffers taken out by origin. The result is the same at any thread count.",
        )
        .with_examples(const { &[Example::flow(
            "Take out the buffers that opt.buffer inserted",
            r#"[knobs]
"synth.wire.site" = ["unithd"]
"synth.wire.io_layers_horizontal" = ["met3"]
"synth.wire.io_layers_vertical" = ["met2"]
"timing.hfn.threshold" = 2

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "uniquify"
command = "synthesize"
params = { from = "uniquify", to = "uniquify" }

[[step]]
path = "buffer"
command = "opt.buffer"
params = {}

[[step]]
path = "remove"
command = "opt.remove_buffers"
params = {}
"#,
        )] })
        .with_see_also(&["opt.buffer", "opt.repair_design"])
        .with_diagnostics(&[
            "OPT0003", "OPT0039", "OPT0040", "OPT0041", "OPT0090", "OPT0108", "OPT0109", "OPT0116",
            "OPT0094", "OPT0095", "OPT0102", "OPT0103", "TIM0108", "KRN0003",
        ])
        .with_phases(&["remove"])
        .with_optional_phases(&["build"])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[],
            &[Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, params: RemoveParams) -> Result<RemovalOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let Some(libs) = snap.design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let phase = ctx.env.live.phase("remove");
        let hier = Hier::new(&snap.design, libs)?;
        if params.scope == ScopeParam::All {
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
        let marks = sc_timing::ctx::dont_touch_marks(ctx)?;
        let mut blocked = sc_opt::Blocked::default();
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
        for n in blocked.diagnostics("opt.remove_buffers", &snap.design, &snap.design) {
            ctx.env.emit(n);
        }
        drop(phase);
        metrics(ctx, &out);
        Ok(out)
    }
}

#[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
fn metrics(ctx: &mut Ctx, out: &RemovalOut) {
    for (name, v) in [
        ("inserted", out.inserted),
        ("trees", out.trees),
        ("buffers", out.buffers),
        ("moved", out.moved),
    ] {
        ctx.env
            .events
            .metric(None, &format!("opt.remove_buffers.{name}"), v as f64);
    }
}

/// `scope = all`: takes out every plain buffer the guard leaves to the removal. A tree with a
/// buffer or a net that `set_dont_touch` marks stays, as with the default scope.
fn run_all(
    ctx: &mut Ctx,
    snap: &Snapshot,
    hier: &Hier<'_>,
    libs: &sc_db::LibSet,
) -> Result<RemovalOut, Diagnostic> {
    let set = candidates(snap, Scope::All(&remove::Guard::default()))?;
    let guard = remove_guard::guard(ctx, snap, libs, &set)?;
    let marks = sc_timing::ctx::dont_touch_marks(ctx)?;
    let mut blocked = sc_opt::Blocked::default();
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
    for n in blocked.diagnostics("opt.remove_buffers", &snap.design, &snap.design) {
        ctx.env.emit(n);
    }
    drop(phase);
    metrics(ctx, &out);
    Ok(out)
}
