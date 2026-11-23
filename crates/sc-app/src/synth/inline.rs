//! `synth.inline`: with `hier.mode = flat` (the default), every instance copied into the top,
//! so that the later steps see one body; with `shared`, every instance copied except those of
//! the boundaries, once for each parent content.
//!
//! The command builds the copy on the snapshot and opens its transaction only at the end, so a
//! refusal leaves the design as it was.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::knob::Knobs as _;
use sc_bit::{BIT, BitIr};
use sc_core::id::DpRegionId;
use sc_kernel::Ctx;
use sc_synth::codes::{SYN0001, SYN1001};
use sc_synth::inline::{
    Copied, arc_notes, build_flat, copy_shared, plan_flat, reaches_boundary, single_top,
};
use sc_synth::{CopyMode, HierKnobs, TOPS, Tops, applied_in, tops_in};
use sc_word::{WORD, WordIr};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(InlineCmd));
}

/// The parameters of `synth.inline`: none. The knobs `hier` and `logic_opt` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InlineParams {}

/// The output of `synth.inline`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Inlining {
    /// Whether the Bit IR was replaced by its copy (`hier.mode = flat`: one module; `shared`: the
    /// top and the boundaries that had an instance to copy).
    pub inlined: bool,
    /// The occurrences of modules copied, the top included; 0 when nothing was copied. Each is
    /// one origin of the flat body.
    pub occurrences: u64,
    /// The datapath regions the copy created: one for each region tag of each occurrence.
    pub regions: u32,
    /// The modules of the Bit IR before.
    pub modules_before: u32,
    /// The modules of the Bit IR after.
    pub modules_after: u32,
    /// The nodes of the Bit IR before.
    pub nodes_before: u32,
    /// The nodes of the Bit IR after.
    pub nodes_after: u32,
}

struct InlineCmd;

fn n32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Creates one region for each tag of each occurrence, so that two occurrences of one module
/// stay two regions, named by the path and the old name. Returns the first id (none without a
/// tag) and the count; the ids follow each other.
fn add_regions(
    t: &mut sc_db::Txn<'_>,
    design: &sc_db::Design,
    plan: &sc_bit::flat::FlatPlan<'_>,
    hwm: u32,
) -> Result<(Option<u32>, u32), Diagnostic> {
    let mut missing: Option<u32> = None;
    let mut names = Vec::with_capacity(plan.region_count() as usize);
    plan.for_each_region(|occ, old| {
        let region = if old.raw() < design.dp_regions.len() {
            t.name(*design.dp_regions.name.get(old.raw())).to_owned()
        } else {
            missing.get_or_insert(old.raw());
            String::new()
        };
        let path = plan.path(occ);
        names.push(if path.is_empty() {
            region
        } else {
            format!("{path}/{region}")
        });
    });
    if let Some(r) = missing {
        return Err(Diagnostic::new(
            SYN0001,
            format!(
                "the result of pass synth.inline carries the region tag {r}, which the design does not have"
            ),
        ));
    }
    // The record of an arithmetic region goes to each copy of it; the parent is the copy of the
    // parent region in the same occurrence, when it has one.
    let mut listed: Vec<(u32, DpRegionId)> = Vec::with_capacity(names.len());
    plan.for_each_region(|occ, old| listed.push((occ, old)));
    let index: std::collections::HashMap<(u32, DpRegionId), u32> = listed
        .iter()
        .enumerate()
        .map(|(i, &key)| (key, u32::try_from(i).unwrap_or(u32::MAX)))
        .collect();
    let base = t.design().dp_regions.len().max(hwm);
    let mut first: Option<u32> = None;
    let mut made = 0u32;
    for (k, name) in names.iter().enumerate() {
        let (occ, old) = listed[k];
        let id = match design.dp_regions.record(old) {
            Some(rec) => {
                let parent = rec.parent.and_then(|p| index.get(&(occ, p)).copied());
                // The new ids follow each other from the first one, so the parent is known.
                let parent_id = parent.map(|i| DpRegionId::new(base + i));
                t.add_dp_region_with(
                    name,
                    sc_db::ArithRecord {
                        parent: parent_id,
                        ..*rec
                    },
                )
            }
            None => t.add_dp_region(name),
        };
        // The addends go with the record to the copy; the roles name them.
        let addends = design.dp_regions.addends(old);
        if !addends.is_empty()
            && let Err(e) = t.set_dp_addends(id, addends.to_vec())
        {
            return Err(Diagnostic::from(e));
        }
        if *first.get_or_insert(id.raw()) + made != id.raw() {
            return Err(Diagnostic::new(
                SYN0001,
                "the result of pass synth.inline has regions that do not follow each other",
            ));
        }
        made += 1;
    }
    Ok((first, made))
}

impl Command<Ctx> for InlineCmd {
    type Params = InlineParams;
    type Output = Inlining;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.inline",
            "Copy the instances into the top (flat) or into each parent content (shared)",
            CommandKind::Mutation,
            Stability::Experimental,
            &["hier"],
            &[],
        )
        .with_description(
            "With `hier.mode = flat`, replaces the Bit IR by one module: the top with every instance copied into it, to any depth. The steps after it (`synth.logic_opt`, `synth.map`) see one body, so the window planner of the logic optimisation cuts across the former module boundaries. The name of a register or fixed cell is the instance path, a `/` and its name in its module; the ports of the top stay. The copy carries the origin of every row (the occurrence it came from, as a scope of the flat module) and its datapath region tags: each region tag of each occurrence is a new region named by the instance path and the old name, so `logic_opt.region_cuts` cuts the body by occurrence and tag. Under `hier.mode = shared` the command copies every instance except those of the boundaries (the modules `synth.lower` kept: blocks, modules with more than one occurrence and enough gates, modules with a tri-state or `inout` port): the top and each boundary that has an instance of a module that is no boundary get the partial copy, one plan for each parent content, built in parallel, and the instances of the boundaries stay as instances with the path in their name. The modules that nothing below the top names any more are retired. With no boundary below the top the shared mode takes the flat path, so its result is the flat result byte for byte. It reports `inlined = false` when there is nothing to copy. The command records what it copied in `Tops` (`tops.copied`: the flat or the shared copy); `synth.check` and `synth.remove_unread` read the record to make the same copy of the golden side, and a record of the other `hier.mode` is `SYN1118` there.\n\n\
            The command refuses, each case with its own code, what the copy cannot do correctly: no single top (`SYN1002`), a keep boundary below the top with `hier.mode = flat` (`SYN1003`), a tri-state port in a module of the tree (`SYN1004`), pin counts that do not match (`SYN1005`), an input that no port binds or a node with no copy (`SYN1006`), two elements with one flat name (`SYN1007`), a `/` inside the name of an instance, or of a register or fixed cell below the top (`SYN1013`), a cell without outputs (`SYN1008`) and a loop through logic (`SYN1009`; a fixed cell reads the inputs that have a combinational arc to the output in its library view, and every input when the view has no arc data, which `SYN1012` notes). Nothing is bound to the constant 0 silently. The logic optimisation runs its window planner whatever `logic_opt.windows` says for every module that received a copy (a module with a scope tree), because such a body is one big job and a job that is refused would keep its logic with nothing to cut it into pieces. The copy goes through the verifier (`SYN0001`). The design is as it was after any error.\n\n\
            The copy runs in parallel by block of rows and gives the same result at any thread count; the walk of the module tree, the flat names and the per-module row lists are serial. `synth.check` compares the netlist with the frozen design inlined by the same function.",
        )
        .with_examples(const { &[
            Example::flow(
                "Inline a design of one module",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "rtl.read"
params = { sources = ["crates/sc-app/help/data/unread_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "synth.elaborate"
params = { top = ["unread_reg"] }

[[step]]
path = "lower"
command = "synth.lower"

[[step]]
path = "inline"
command = "synth.inline"
"#,
            ),
        ]})
        .with_see_also(&["synth.remove_unread", "synth.logic_opt", "synth.check"])
        .with_diagnostics(&[
            "SYN0001", "SYN1001", "SYN1002", "SYN1003", "SYN1004", "SYN1005", "SYN1006",
            "SYN1007", "SYN1008", "SYN1009", "SYN1011", "SYN1012", "SYN1013",
        ])
        .with_phases(&["plan", "build", "verify", "commit"])
        .with_undoable(true)
        .with_summary(&["synth.inline.occurrences", "synth.inline.nodes_after"])
        .with_facts(
            contract("synth.inline").requires,
            contract("synth.inline").provides,
            contract("synth.inline").invalidates,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "plan, build, verify and commit in order"
    )]
    fn run(&self, ctx: &mut Ctx, _: InlineParams) -> Result<Inlining, Diagnostic> {
        let hier = HierKnobs::from_values(&ctx.env.knobs)?;
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN1001,
                "the design holds no Bit IR: run `synth.lower` first",
            ));
        };
        let before = (n32(bit.modules().len()), bit.node_count());
        let shared = hier.mode != "flat";
        let word = design.ext::<WordIr>(&WORD);
        let tops = design.ext::<Tops>(&TOPS);
        let tops_ext = tops;
        let top_ids = word.map(|w| tops_in(bit, w, tops)).unwrap_or_default();
        let top = single_top(&top_ids)?;
        let kept = word.map(|w| applied_in(bit, w, tops)).unwrap_or_default();
        let phase = ctx.env.live.phase("plan");
        // The notes come first: a plan that is refused for a loop through such a cell has them too.
        for note in arc_notes(bit, top, design.libs.as_deref()) {
            ctx.env.emit(note);
        }
        // Flat (and shared with no boundary below the top, which copies everything): one plan
        // for the top, a boundary below it is refused. Shared with a boundary: the shared copy,
        // one plan for each parent content (the top and each boundary with an instance) in waves,
        // the instances of the boundaries stay.
        let shared = shared && reaches_boundary(bit, top, &kept);
        let hwm = ctx.db.high_water().dp_regions;
        let mut t = ctx.db.begin();
        let (flat, copied) = if shared {
            drop(phase);
            let _build = ctx.env.live.phase("build");
            match copy_shared(bit, top, &kept, design.libs.as_deref(), |plan| {
                add_regions(&mut t, design, plan, hwm)
            }) {
                Ok(x) => x,
                Err(d) => {
                    drop(t);
                    return Err(d);
                }
            }
        } else {
            let plan = match plan_flat(bit, top, &kept, &[], design.libs.as_deref()) {
                Ok(p) => p,
                Err(d) => {
                    drop(t);
                    return Err(d);
                }
            };
            drop(phase);
            let _build = ctx.env.live.phase("build");
            let (first, made) = match add_regions(&mut t, design, &plan, hwm) {
                Ok(x) => x,
                Err(d) => {
                    drop(t);
                    return Err(d);
                }
            };
            let flat = match build_flat(&plan, first) {
                Ok(f) => f,
                Err(d) => {
                    drop(t);
                    return Err(d);
                }
            };
            let copied = vec![Copied {
                parent: sc_bit::BModuleId::new(0),
                occurrences: plan.occurrences(),
                first,
                made,
            }];
            (flat, copied)
        };
        if copied.is_empty() {
            // Nothing to copy: the Bit IR stays, but the record says that the step ran, so the
            // check makes the same (empty) copy.
            let record = tops_ext
                .cloned()
                .unwrap_or_default()
                .with_copied(CopyMode::Shared);
            if let Err(e) = t.set_extension(Arc::new(record)) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
            let _ = t.commit("synth.inline");
            return Ok(Inlining {
                inlined: false,
                occurrences: 0,
                regions: 0,
                modules_before: before.0,
                modules_after: before.0,
                nodes_before: before.1,
                nodes_after: before.1,
            });
        }
        let made: u32 = copied.iter().map(|x| x.made).sum();
        let phase = ctx.env.live.phase("verify");
        let verified = sc_bit::verify_with(&flat, &t.design().dp_regions, design.libs.as_deref());
        let bad: Vec<Diagnostic> = verified
            .diags
            .into_iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        if !bad.is_empty() {
            let n = bad.len();
            drop(t);
            for d in bad {
                ctx.env.emit(d);
            }
            return Err(Diagnostic::new(
                SYN0001,
                format!("the result of pass synth.inline fails the verifier with {n} errors"),
            ));
        }
        drop(phase);
        let _commit = ctx.env.live.phase("commit");
        let out = Inlining {
            inlined: true,
            occurrences: copied.iter().map(|c| c.occurrences).sum(),
            regions: made,
            modules_before: before.0,
            modules_after: n32(flat.modules().len()),
            nodes_before: before.1,
            nodes_after: flat.node_count(),
        };
        #[allow(clippy::cast_precision_loss, reason = "the counts stay far below 2^52")]
        for (name, v) in [
            ("occurrences", out.occurrences as f64),
            ("regions", f64::from(out.regions)),
            ("nodes_before", f64::from(out.nodes_before)),
            ("nodes_after", f64::from(out.nodes_after)),
        ] {
            ctx.env
                .events
                .metric(None, &format!("synth.inline.{name}"), v);
        }
        let flat = Arc::new(flat);
        if let Err(e) = t.set_extension(flat.clone() as Arc<dyn sc_db::Extension>) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        // The record that `synth.check` and the golden side read to make the same copy.
        let record = tops_ext
            .cloned()
            .unwrap_or_default()
            .with_copied(if hier.mode == "flat" {
                CopyMode::Flat
            } else {
                CopyMode::Shared
            });
        if let Err(e) = t.set_extension(Arc::new(record)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        // An arithmetic region of a copy whose boundary signals did not all come across has no
        // ports: it is dissolved with its note, never kept half.
        for c in &copied {
            let (first, made, owner) = (c.first, c.made, c.parent);
            let Some(first) = first else { continue };
            for k in 0..made {
                let r = DpRegionId::new(first + k);
                if t.design().dp_regions.record(r).is_some()
                    && flat.arith_ports(owner, r).is_empty()
                {
                    match t.dissolve_dp_region(r) {
                        Ok(n) => ctx.env.emit(n),
                        Err(e) => {
                            drop(t);
                            return Err(Diagnostic::from(e));
                        }
                    }
                }
            }
        }
        let _ = t.commit("synth.inline");
        Ok(out)
    }
}
