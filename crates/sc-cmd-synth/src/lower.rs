//! The stage `lower`: the Word IR lowered to the Bit IR.
//!
//! The command reads the Word IR and the library set on the snapshot, lowers, verifies the
//! result and checks it against the reference evaluator, and only then opens its transaction,
//! so a failure of any step leaves the design as it was.

use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::{Diagnostic, Severity};
use craft_api::knob::Knobs;
use craft_bit::{BitIr, NodeKind};
use craft_kernel::Ctx;
use craft_pass::{run_pass, run_pass_at, run_transition};
use craft_word::{UNDEF_RECORDS, UndefRecord, UndefRecords, WORD, WordIr};
use sc_synth::codes::{SYN0001, SYN0109, SYN0110};
use sc_synth::pins::{meet_notes, port_meet_bits};
use sc_synth::{
    ArrayRecord, BoothRecord, BoundaryPins, Canonicalize, CsaMerge, CsaRecord, CsaRefinement,
    DatapathKnobs, DontUse, ExpandArrayGet, ExpandMul, ExpandRefinement, ExpandShiftx, FfExtract,
    FlattenArrayReg, FlattenRefinement, Gvn, Inline, InlineRefinement, LegalizeBooth, Lower,
    LowerOpts, LowerRefinement, MatchLib, MemoryMap, MemoryMapRefinement, MemoryShare,
    PortConstants, Predecode, PropagationRefinement, RefineUndef, ResourceShare, RetypeArrayReg,
    RetypeRefinement, SplitHoldRuns, SplitRefinement, Sroa, SroaRefinement, TOPS, Tops,
    WidthReduce, WordPassKnobs, WordRefinement, WordSubject, applied_in, blocks_in, has_unknown,
    pin_rows, registers_of, tops_in, word_ids_of,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::lower_inline::{
    Inlining, add_copy_regions, find_boundary_pins, find_surviving_pins, finish_inline,
};
use super::rtl::contract;
use super::scan_probe::{AreaCtx, ScanReport, probe};
use craft_kernel::fail;

/// The parameters of the stage `lower`: none. The knobs `synth`, `datapath` and `check` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LowerParams {}

/// The output of the stage `lower`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Lowering {
    /// The number of Bit IR modules, one for each module that is not a library module.
    pub modules: u32,
    /// The number of AND nodes.
    pub and_nodes: u32,
    /// The number of XOR nodes.
    pub xor_nodes: u32,
    /// The number of flops.
    pub flops: u32,
    /// The number of latches.
    pub latches: u32,
    /// The number of clock gates.
    pub clock_gates: u32,
    /// The number of library cells that the RTL instantiates.
    pub cells: u32,
    /// The number of instances of modules.
    pub instances: u32,
    /// The number of tri-state port bits.
    pub tri_ports: u32,
    /// The number of addend trees: sums of several operands, products, shifts and extensions
    /// that one counter tree and one final adder compute.
    pub fused_trees: u32,
    /// The number of addends of the largest addend tree.
    pub tree_addends_max: u32,
    /// The width in bits of the largest addend tree (the most addends, then the widest).
    pub tree_width_max: u32,
    /// The inlining that follows the lowering: the instances copied into their parents.
    pub inline: Inlining,
    /// The (G, P) chains and prefix-AND/OR patterns of the Word IR, with `synth.word.count_scans`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scans: Option<ScanReport>,
}

pub(crate) struct LowerCmd;

/// The addend trees of the lowering: how many, and the most addends of one with its width.
fn trees(out: &mut Lowering, lowered: &sc_synth::LoweringRest) {
    let mut best = (0usize, 0u32);
    for (k, a) in lowered.region_addends.iter().enumerate() {
        if a.is_empty() {
            continue;
        }
        out.fused_trees += 1;
        best = best.max((a.len(), lowered.regions[k].1.width));
    }
    out.tree_addends_max = u32::try_from(best.0).unwrap_or(u32::MAX);
    out.tree_width_max = best.1;
}

/// The counts of a Bit IR.
fn counts(bit: &BitIr) -> Lowering {
    let mut out = Lowering {
        modules: 0,
        and_nodes: 0,
        xor_nodes: 0,
        flops: 0,
        latches: 0,
        clock_gates: 0,
        cells: 0,
        instances: 0,
        tri_ports: 0,
        fused_trees: 0,
        tree_addends_max: 0,
        tree_width_max: 0,
        inline: Inlining::default(),
        scans: None,
    };
    let n = |x: usize| u32::try_from(x).unwrap_or(u32::MAX);
    for m in bit.modules() {
        out.modules += 1;
        for node in bit.nodes_of(m) {
            let slot = match bit.node_kind(node) {
                NodeKind::And => &mut out.and_nodes,
                NodeKind::Xor => &mut out.xor_nodes,
                NodeKind::Dff => &mut out.flops,
                NodeKind::Latch => &mut out.latches,
                NodeKind::ClockGate => &mut out.clock_gates,
                _ => continue,
            };
            *slot += 1;
        }
        out.cells += n(bit.cells_of(m).len());
        out.instances += n(bit.insts_of(m).len());
        out.tri_ports += n(bit.tris_of(m).len());
    }
    out
}

/// Refuses a result that the verifier finds errors in: the errors are emitted, the first
/// code of the stage `lower` is returned.
fn refuse(
    ctx: &mut Ctx,
    diags: Vec<Diagnostic>,
    code: craft_api::diag::Code,
) -> Result<(), Diagnostic> {
    let bad: Vec<Diagnostic> = diags
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    if bad.is_empty() {
        return Ok(());
    }
    let n = bad.len();
    for d in bad {
        ctx.env.emit(d);
    }
    Err(Diagnostic::new(
        code,
        format!(
            "the result of the propagation of the constants fails the verifier with {n} errors"
        ),
    ))
}

/// The record of what the stage applied: the boundaries (the Word IR modules of each
/// boundary), the hierarchy pins and the merge of addend
/// trees. The golden side of `synth.check` and the stage `dce` read it.
fn tops_record(
    design: &craft_db::Design,
    bit: &BitIr,
    word: &WordIr,
    kept: &[craft_bit::BModuleId],
    pins: &sc_synth::PinKeep,
) -> Tops {
    let ids = word_ids_of(bit, word, kept);
    design
        .ext::<Tops>(&TOPS)
        .cloned()
        .unwrap_or_default()
        .with_applied(&ids)
        .with_pins(&pin_rows(bit, word, pins))
        .with_pin_files(u32::try_from(design.constraints.files.len()).unwrap_or(u32::MAX))
}

/// What the passes of the stage made, for its commit.
struct Made<'a> {
    /// The record of the applied boundaries, the pins and the copy.
    tops: &'a Tops,
    /// The first region ID of the lowering.
    base: u32,
    /// The regions of the adders, their addends and the regions that only merged modules used.
    regions: &'a [(String, craft_db::ArithRecord)],
    addends: &'a [Vec<craft_db::Addend>],
    /// The records of the expansion of free values.
    records: &'a [UndefRecord],
    /// What the pass `inline` made, and the pins it kept.
    inline: &'a sc_synth::InlineOut,
    pins: Option<&'a BoundaryPins>,
}

/// Commits the Bit IR, the record of the applied boundaries and the inlining in one transaction,
/// so one undo takes back all of them.
fn commit(
    ctx: &mut Ctx,
    bit: BitIr,
    made: &Made<'_>,
) -> Result<(Vec<Diagnostic>, Inlining), Diagnostic> {
    let hwm = ctx.db.high_water().dp_regions;
    let mut t = ctx.db.begin();
    // The regions of the adders come first: the tags of the Bit IR name them. The first one
    // takes the ID the lowering was given.
    for (i, (name, rec)) in made.regions.iter().enumerate() {
        let id = t.add_dp_region_with(name, *rec);
        if let Some(a) = made.addends.get(i).filter(|a| !a.is_empty())
            && let Err(e) = t.set_dp_addends(id, a.clone())
        {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        if id.raw() != made.base + u32::try_from(i).unwrap_or(u32::MAX) {
            drop(t);
            return Err(Diagnostic::new(
                SYN0001,
                "the arithmetic regions of the lowering do not follow the regions of the design",
            ));
        }
    }
    // The Bit IR names the regions of the copy, so the table has them before it is set; the
    // regions that only merged modules used and those of the copy that lost their ports end
    // after it is set, so their tags go from the Bit IR of the transaction.
    let regions_made = match add_copy_regions(&mut t, made.inline, hwm) {
        Ok(n) => n,
        Err(d) => {
            drop(t);
            return Err(d);
        }
    };
    let bit = Arc::new(bit);
    if let Err(e) = t
        .set_extension(bit.clone() as Arc<dyn craft_db::Extension>)
        .and_then(|()| t.set_extension(Arc::new(made.tops.clone())))
    {
        drop(t);
        return Err(Diagnostic::from(e));
    }
    // The relations of an earlier lowering name registers of the old Bit IR.
    t.remove_extension(&sc_synth::SEQ_RELATIONS);
    t.remove_extension(&sc_synth::EQUIV_RECORD);
    t.remove_extension(&sc_synth::CLOCK_GATING);
    t.remove_extension(&sc_synth::RELAX_AREA);
    t.remove_extension(&sc_synth::TREE_ARRIVAL);
    // The refinements of the free values that the expansion made, only when there are some: the
    // extension of an earlier lowering of the same Word IR is replaced, not appended to.
    if made.records.is_empty() {
        t.remove_extension(&UNDEF_RECORDS);
    } else {
        let all = UndefRecords::default().appended(made.records);
        if let Err(e) = t.set_extension(Arc::new(all)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
    }
    let (inlined, more) = match finish_inline(&mut t, &bit, made.inline, regions_made, made.pins) {
        Ok(r) => r,
        Err(d) => {
            drop(t);
            return Err(d);
        }
    };
    let _ = t.commit("synth.lower");
    Ok((more, inlined))
}

/// Records the counts as metrics.
fn record(ctx: &mut Ctx, out: &Lowering) {
    for (name, v) in [
        ("modules", out.modules),
        ("and_nodes", out.and_nodes),
        ("xor_nodes", out.xor_nodes),
        ("flops", out.flops),
        ("latches", out.latches),
        ("clock_gates", out.clock_gates),
        ("cells", out.cells),
        ("instances", out.instances),
        ("tri_ports", out.tri_ports),
        ("fused_trees", out.fused_trees),
        ("tree_addends_max", out.tree_addends_max),
        ("tree_width_max", out.tree_width_max),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.lower.{name}"), f64::from(v));
    }
}

impl Command<Ctx> for LowerCmd {
    type Params = LowerParams;
    type Output = Lowering;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.lower",
            "Lower the Word IR to the Bit IR",
            CommandKind::Mutation,
            Stability::Experimental,
            &["synth", "run.self_check", "datapath", "check", "sat", "frontend"],
            &[],
        )
        .with_description(
            "Lowers the Word IR of the design to the Bit IR: one module for each module that is not a library module, with the same name and one port per bit. A module is lowered after the modules it instantiates.\n\n\
            The rules: constants and `extract`, `concat`, `replicate`, `zext` and `sext` make no node. `and`, `or` and `xor` of any number of operands, and the reductions, are balanced trees. `mux` is `(s & t) | (!s & f)` per bit. `onehot_mux` is the OR of the data ANDed with their select bits. `undef` and `freeze` are refused (`WRD0140`): the pass `refine_undef` of this stage removes them. A register is one named flop per bit, a latch one named latch per bit and a clock gate one named element. Every control of a register stays a control of its flops, whatever the library: the enable, the asynchronous reset to a constant and the synchronous reset to a constant; the pass `legalize_dff` of the stage `dce` puts into the data the controls that no usable flop carries. A synchronous reset to a value that is not a constant goes into the data. The name is the declared name of the bit, such as `q[5]`. An instance of a library cell is a fixed cell whose pins are named by their index in the master. A `tristate` that drives an output port is a tri-state port node on the smallest usable cell with a three-state output (`SYN0103` when there is none). Any other `tristate` is `SYN0105`. `add` of two operands, `sub` and `neg` are one Brent-Kung adder (`a - b` is `a + !b + 1`). `icmp` is an XOR and a balanced OR for equality and the carry of `a - b` for the orderings, with the overflow correction for the signed ones. `shl`, `shru` and `shrs` are a logarithmic barrel shifter, and an amount at or above the width gives 0, or the sign fill for `shrs`. `macc` (made by the pass `csa_merge` of each sum of three terms or more, or with a product), `add` of more than two operands and `mul` are a Dadda counter tree of full and half adders followed by the Brent-Kung adder; a product of two sign extensions is a Baugh-Wooley array and a constant factor is a sum of shifts by canonical signed digits. The pass `legalize_booth` writes a product of two factors that are no constants as the plain rows of its radix-4 Booth digits in a `macc` (`synth.word.legalize_booth.rows`, off by default) where the delay estimate of the library takes it (`synth.word.legalize_booth.mode`: `auto`, the default, compares the delay of the sum with the AND rows and with the Booth rows from the full adder, AND, XOR and AND-OR cells of the library, with the margin `synth.word.legalize_booth.margin_pct`; `always`; `never`); the stage records the mode and the delays it used, and `synth.check` runs the same rewrite on the golden side and proves each product it rewrote. `divu`, `divs`, `modu` and `mods` are an extract or a shift for a power of two and a restoring array otherwise. An op without a rule is `SYN0101`. Every node carries the datapath region tag of its op.\n\n\
            After the lowering, constants are propagated across module boundaries (interprocedural constant propagation, Callahan et al. 1986): a constant that every instance of a module ties to the same input bit replaces the input node in the module, and an output bit of a module that is a constant makes the matching output of each instance a constant. Two input bits that every instance connects to the same literal (or to complements of one literal) become one signal in the module, and two output bits that a module drives with the same literal (or complements) become one signal at each instance. The gates a constant or an equality decides are folded and the facts that follow cross the next boundary, until nothing new is found. The ports and the instance connections do not change; an input bit that two instances tie to different values, or that one instance drives with a signal, is left alone. One note `SYN0120` for each module that got constant inputs, `SYN0121` for each that got constant instance outputs, `SYN0124` for equal inputs and `SYN0125` for equal instance outputs. A top (`elaborate` records them) gets no constants on its inputs. The pass checks itself, with `run.self_check`: the facts are read again from the result (`SYN0122`, `SYN0126` for an input equality, `SYN0127` for an output equality) and each changed module is compared by SAT (`sat.inproc_conflicts`) with the module before the pass with only those constants and equalities substituted, in the optional phase `propagation_check` (`SYN0122`, `SYN0123`). `synth.check` runs the same pass and the same checks on the lowered Word IR before it compares.\n\n\
            A block (`design.block`) is a kept scope: the copy stops at the blocks (the top and each block that has an instance get their body copied, the instances of the blocks stay). The step records the copy, with the buffers of the hierarchy pins in the plan of the top. A port bit that a constraint names takes no fact, at any occurrence of its module; `SYN0140` counts, for each module, the input bits that every occurrence ties to the same constant and that a constraint names.\n\n\
            The propagation of the constants and the copy of the instances are the passes `port_constants` and `inline` of the pipeline of the stage; a `pipeline` that leaves one out skips it (no `inline`: nothing is copied and nothing is recorded as copied). The verifier of the propagated result runs whatever `run.self_check` says; the SAT comparison of the propagation follows the knob. The last part of the command copies the instances into their parents, in the same transaction, so one undo takes back the lowering and the copy together. The Bit IR becomes one module, the top with every instance copied into it to any depth, plus each block below the top. The steps after it (the stage `dce`, the stage `logic_opt`, the stage `map`) see one body, so the logic optimisation works across the former module boundaries. The name of a register or fixed cell is the instance path, a `/` and its name in its module; the ports of the top stay. The copy carries the origin of every row (the occurrence it came from, as a scope of the flat module) and its datapath region tags: each region tag of each occurrence is a new region named by the instance path and the old name, so the region tags tell the occurrences apart. The output field `inline` has the counts: `inlined` is false when there is nothing to copy. The command records what it copied in `Tops` (`tops.copied`, also when there was nothing to copy); `synth.check` and the stage `dce` read the record to make the same copy of the golden side.\n\n\
            The copy refuses, each case with its own code, what it cannot do correctly: no single top (`SYN1002`), a tri-state port in a module of the tree (`SYN1004`), pin counts that do not match (`SYN1005`), an input that no port binds or a node with no copy (`SYN1006`), two elements with one flat name (`SYN1007`), a `/` inside the name of an instance, or of a register or fixed cell below the top (`SYN1013`), a cell without outputs (`SYN1008`) and a loop through logic (`SYN1009`; a fixed cell reads the inputs of its functions and unclocked timing arcs with bidirectional pins cut at the boundary, every input when the view lacks arc data (`SYN1012` notes those cells), and `BIT0128` warns and cuts when a cycle crosses an uncharacterized cell with no timing arcs). Nothing is bound to the constant 0 silently. The copy goes through the verifier (`SYN0001`). The copy runs in parallel by block of rows and gives the same result at any thread count; the walk of the module tree, the flat names and the per-module row lists are serial. `synth.check` compares the netlist with the frozen design inlined by the same function.\n\n\
            With `run.self_check` on (it is off by default, and tests, CI and the benchmarks turn it on), the result (before that propagation) is compared with the Word IR of the design by the reference evaluator on `check.sim_words` words of 64 random patterns for each module, on the care bits of the evaluator. A difference is `CHK0001`. This is a check of our own work; sign-off is the external checker. The command fails on any error and leaves the design as it was.",
        )
        .with_see_also(&["elaborate", "lib.load", "synthesize"])
        .with_diagnostics(&[
            "SYN0001", "SYN0002", "SYN0005", "SYN0006", "SYN0101", "SYN0103", "SYN0105",
            "SYN0106", "SYN0107", "SYN0108", "SYN0109", "SYN0110", "SYN0111",
            "SYN0120", "SYN0121", "SYN0122", "SYN0123", "SYN0124", "SYN0125", "SYN0126", "SYN0127", "SYN0128",
            "SYN0138", "SYN0140",
            "WRD0140",
            "SYN0003", "SYN0004",
            "SYN0114", "SYN0115", "SYN0116", "SYN0117", "SYN0118", "SYN0119", "SYN0137",
            "SYN1701", "SYN1702", "SYN1703", "SYN1704", "SYN1705", "SYN1706", "SYN1707", "SYN1708", "SYN1709", "SYN1710", "SYN1711", "SYN1712", "SYN1713", "SYN1723", "SYN1725", "SYN1726", "SYN1727", "SYN1729", "SYN1730", "SYN1731", "SYN1732", "SYN1733",
            "SYN0303", "SYN0304", "SYN1002", "SYN1004", "SYN1005", "SYN1006", "SYN1007",
            "SYN1008", "SYN1009", "SYN1011", "SYN1012", "SYN1013", "SYN1014", "SYN1015", "SYN1016", "SYN1017", "SYN1019", "SYN1020",
            "BIT0128",
            "CHK0001",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["lower", "commit"])
        .with_optional_phases(&["memory_share", "memory_map", "retype_array_reg", "flatten_array_reg", "sroa", "split_hold_runs", "ff_extract", "width_reduce", "gvn", "canonicalize", "resource_share", "expand_array_get", "r4", "expand_shiftx", "predecode", "refine_undef", "csa_merge", "expand_mul", "legalize_booth", "verify_input", "verify_result", "self_check", "merge", "propagation_check", "pins", "inline_plan", "inline_build", "inline_check_sides", "inline_check_hash", "inline_check_cones", "scans", "scan", "plan", "apply", "structure", "specs", "pieces"])
        .with_progress(&[("lower", "modules"), ("self_check", "modules")])
        .with_summary(&["synth.lower.flops", "synth.lower.and_nodes"])
        .with_facts(
            contract("synth.lower").requires,
            contract("synth.lower").provides,
            contract("synth.lower").invalidates,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the steps of the command in the order of the runner: verify, lower, check, commit"
    )]
    fn run(&self, ctx: &mut Ctx, _: LowerParams) -> Result<Lowering, Diagnostic> {
        let datapath = DatapathKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(word) = design.ext::<WordIr>(&WORD) else {
            return Err(Diagnostic::new(
                SYN0109,
                "the design holds no Word IR: run `elaborate` first",
            ));
        };
        let Some(libs_set) = design.libs.as_ref() else {
            return Err(Diagnostic::new(
                SYN0110,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let libs: &craft_db::LibSet = libs_set;
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
        let arith_base = design.dp_regions.len().max(ctx.db.high_water().dp_regions);
        // The pass `lower` runs through the runner: it verifies the Word IR, lowers, verifies
        // the Bit IR, charges the job and compares each module with the Word IR.
        let opts = LowerOpts::in_flow(datapath.array_marks, arith_base);
        // The memories as registers of array type, the split of those registers and the expansion of
        // the array reads, before the lowering: each pass runs through the runner (`memory_map` is
        // skipped when the Word IR holds no `memory`, `sroa` is skipped when the Word IR
        // holds no value of array type, `expand_array_get` when it holds neither a value of array
        // type nor an `array_get`), and the records of the expansion go to the extension with the
        // Bit IR.
        let plan = ctx
            .env
            .pipeline_plan_or(crate::pipelines::LOWER.default_plan_for(&ctx.env.knobs));
        let mut records: Vec<UndefRecord> = Vec::new();
        let mut expanded: Option<WordIr> = None;
        if plan.has(MemoryShare::META.name) {
            let mut share = MemoryShare::default();
            let mut subject = WordSubject {
                ir: word.clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut share, &mut subject, &WordRefinement)?;
            if !ran.skipped {
                expanded = Some(subject.ir);
            }
        }
        if plan.has(MemoryMap::META.name) {
            let knobs = ctx.env.pass_knobs_of(&plan, MemoryMap::META.name);
            let mut map = MemoryMap::from_knobs(&knobs)?;
            let check = MemoryMapRefinement::default();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut map, &mut subject, &check);
            for d in check.take_rest() {
                ctx.env.emit(d);
            }
            let ran = ran?;
            if !ran.skipped {
                ctx.env.events.metric(
                    None,
                    "synth.memory_map.row_check.undecided",
                    f64::from(check.take_undecided()),
                );
                expanded = Some(subject.ir);
            }
        }
        if plan.has(RetypeArrayReg::META.name) {
            let mut retype = RetypeArrayReg::default();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(
                &mut ctx.env,
                &mut retype,
                &mut subject,
                &RetypeRefinement::default(),
            )?;
            if !ran.skipped {
                expanded = Some(subject.ir);
            }
        }
        if plan.has(FlattenArrayReg::META.name) {
            let mut flatten = FlattenArrayReg::default();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let check = FlattenRefinement::default();
            let ran = run_pass(&mut ctx.env, &mut flatten, &mut subject, &check);
            for d in check.take_rest() {
                ctx.env.emit(d);
            }
            let ran = ran?;
            if !ran.skipped {
                ctx.env.events.metric(
                    None,
                    "synth.flatten_array_reg.row_check.undecided",
                    f64::from(check.take_undecided()),
                );
                expanded = Some(subject.ir);
            }
        }
        if plan.has(Sroa::META.name) {
            let knobs = ctx.env.pass_knobs_of(&plan, Sroa::META.name);
            let mut split = Sroa::from_knobs(&knobs)?;
            let check = SroaRefinement::default();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut split, &mut subject, &check);
            for d in check.take_rest() {
                ctx.env.emit(d);
            }
            let ran = ran?;
            if !ran.skipped {
                ctx.env.events.metric(
                    None,
                    "synth.sroa.row_check.undecided",
                    f64::from(check.take_undecided()),
                );
                expanded = Some(subject.ir);
            }
        }
        // The registers of the rows (`sroa`) hold through the write of their row: the controls
        // of each row are taken here, as `elaborate` takes them for a register of one word. The
        // pass is repeatable: each entry of the pipeline runs at its own occurrence, after
        // `sroa` whatever place the text of the pipeline gives it (as every pass of the stage
        // runs in the order of `PIPELINES`). It takes only the registers that the Word IR of
        // the design did not have (the others were seen by `elaborate`), and is not run when
        // there are none.
        let known = std::sync::Arc::new(if plan.has(FfExtract::META.name) {
            registers_of(word)
        } else {
            sc_synth::Known::new()
        });
        // A register of a row whose parts hold under different conditions is cut into one
        // register for each part first, so each part gets its own enable.
        if plan.has(SplitHoldRuns::META.name)
            && plan.has(FfExtract::META.name)
            && has_unknown(expanded.as_ref().unwrap_or(word), &known)
        {
            let mut split = SplitHoldRuns {
                known: Some(known.clone()),
                ..SplitHoldRuns::default()
            };
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut split, &mut subject, &SplitRefinement)?;
            if !ran.skipped {
                expanded = Some(subject.ir);
            }
        }
        for i in 0..plan.passes.len() {
            if plan.passes[i].name != FfExtract::META.name {
                continue;
            }
            if !has_unknown(expanded.as_ref().unwrap_or(word), &known) {
                continue;
            }
            let (_, occurrence) = ctx.env.pass_knobs_at(&plan, i);
            let mut controls = FfExtract {
                known: Some(known.clone()),
                ..FfExtract::default()
            };
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass_at(
                &mut ctx.env,
                occurrence,
                &mut controls,
                &mut subject,
                &WordRefinement,
            )?;
            for d in std::mem::take(&mut controls.notes) {
                ctx.env.emit(d);
            }
            if !ran.skipped {
                expanded = Some(subject.ir);
            }
        }
        // The second instances of the passes of `elaborate`, on the Word IR that `sroa` made:
        // `width_reduce`, `gvn`, `canonicalize` (its default entry is `canonicalize{undef=false}`,
        // which keeps the free values for `refine_undef`) and `resource_share`, each at its own
        // occurrence in the order of the plan. The merges of anchored ops that `gvn` makes are
        // records of the golden side (`Alias`).
        for i in 0..plan.passes.len() {
            let name = plan.passes[i].name.as_str();
            if ![
                WidthReduce::META.name,
                Gvn::META.name,
                Canonicalize::META.name,
                ResourceShare::META.name,
            ]
            .contains(&name)
            {
                continue;
            }
            let (knobs, occurrence) = ctx.env.pass_knobs_at(&plan, i);
            let switches = WordPassKnobs::from_values(&knobs)?;
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = match name {
                n if n == WidthReduce::META.name => {
                    let mut pass = WidthReduce {
                        facts: switches.width_reduce,
                        ..WidthReduce::default()
                    };
                    let ran = run_pass_at(
                        &mut ctx.env,
                        occurrence,
                        &mut pass,
                        &mut subject,
                        &WordRefinement,
                    )?;
                    crate::word_counts::width_reduce(&mut ctx.env, ("lower", occurrence), &pass);
                    ran
                }
                n if n == Gvn::META.name => {
                    let mut pass = Gvn::default();
                    let ran = run_pass_at(
                        &mut ctx.env,
                        occurrence,
                        &mut pass,
                        &mut subject,
                        &WordRefinement,
                    )?;
                    crate::word_counts::gvn(&mut ctx.env, ("lower", occurrence), &pass);
                    records.append(&mut pass.records);
                    ran
                }
                n if n == Canonicalize::META.name => {
                    let mut pass = crate::elaborate::canonicalize_of(&switches);
                    let ran = run_pass_at(
                        &mut ctx.env,
                        occurrence,
                        &mut pass,
                        &mut subject,
                        &WordRefinement,
                    )?;
                    crate::word_counts::canonicalize(&mut ctx.env, ("lower", occurrence), &pass);
                    ran
                }
                _ => {
                    let mut pass = ResourceShare::default();
                    let ran = run_pass_at(
                        &mut ctx.env,
                        occurrence,
                        &mut pass,
                        &mut subject,
                        &WordRefinement,
                    )?;
                    crate::word_counts::resource_share(&mut ctx.env, ("lower", occurrence), &pass);
                    ran
                }
            };
            if !ran.skipped {
                expanded = Some(subject.ir);
            }
        }
        if plan.has(ExpandArrayGet::META.name) {
            let knobs = ctx.env.pass_knobs_of(&plan, ExpandArrayGet::META.name);
            let mut expand = ExpandArrayGet::from_knobs(&knobs)?;
            let check = ExpandRefinement::default();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut expand, &mut subject, &check);
            for d in check.take_rest() {
                ctx.env.emit(d);
            }
            if !ran?.skipped {
                records.append(&mut expand.records);
                expanded = Some(subject.ir);
            }
        }
        if plan.has(ExpandShiftx::META.name) {
            let knobs = ctx.env.pass_knobs_of(&plan, ExpandShiftx::META.name);
            let mut expand = ExpandShiftx::from_knobs(&knobs)?;
            let check = ExpandRefinement::default();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut expand, &mut subject, &check);
            for d in check.take_rest() {
                ctx.env.emit(d);
            }
            if !ran?.skipped {
                records.append(&mut expand.records);
                expanded = Some(subject.ir);
            }
        }
        if plan.has(Predecode::META.name) {
            let mut predecode = Predecode::new();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut predecode, &mut subject, &WordRefinement)?;
            if !ran.skipped {
                expanded = Some(subject.ir);
            }
        }
        if plan.has(RefineUndef::META.name) {
            let mut refine = RefineUndef::new();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut refine, &mut subject, &WordRefinement)?;
            if !ran.skipped {
                records.append(&mut refine.records);
                expanded = Some(subject.ir);
            }
        }
        // What this run did with the pass: `synth.check` and the stage `dce` run the same merge
        // on the golden side (`Tops::csa`).
        let mut csa_rec = CsaRecord::NOT_RUN;
        if plan.has(CsaMerge::META.name) {
            let knobs = ctx.env.pass_knobs_of(&plan, CsaMerge::META.name);
            let mut merge = CsaMerge::from_knobs(&knobs)?;
            csa_rec = CsaRecord {
                ran: true,
                trees: !merge.cfg.off,
                exact_extensions: merge.cfg.exact,
            };
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut merge, &mut subject, &CsaRefinement)?;
            if !ran.skipped {
                expanded = Some(subject.ir);
                ctx.env.events.metric(
                    None,
                    "synth.csa_merge.joined_extensions",
                    f64::from(u32::try_from(merge.last.joined).unwrap_or(u32::MAX)),
                );
            }
        }
        // The products by a constant that `csa_merge` left alone are rewritten by their digits as a shift or one adder.
        if plan.has(ExpandMul::META.name) {
            let mut expand = ExpandMul::new();
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut expand, &mut subject, &WordRefinement)?;
            if !ran.skipped {
                expanded = Some(subject.ir);
            }
        }
        // The products of two factors that are no constants as Booth rows, where the delay
        // estimate of the library takes them. `synth.check` reads the record to run the same
        // rewrite on the golden side (`Tops::booth`).
        let mut booth_rec = BoothRecord::NOT_RUN;
        if plan.has(LegalizeBooth::META.name) {
            let knobs = ctx.env.pass_knobs_of(&plan, LegalizeBooth::META.name);
            let mut booth = LegalizeBooth::from_knobs(&knobs)?.with_lib(&lib);
            booth_rec = BoothRecord::of_cfg(&booth.cfg);
            let mut subject = WordSubject {
                ir: expanded.as_ref().unwrap_or(word).clone(),
                regions: design.dp_regions.clone(),
                onehot_conflicts: 0,
            };
            let ran = run_pass(&mut ctx.env, &mut booth, &mut subject, &WordRefinement)?;
            if !ran.skipped {
                expanded = Some(subject.ir);
            }
        }
        let word: &WordIr = expanded.as_ref().unwrap_or(word);
        let from = WordSubject {
            ir: word.clone(),
            regions: design.dp_regions.clone(),
            onehot_conflicts: 0,
        };
        let mut pass = Lower::new(libs_set, &lib, &design.dp_regions, arith_base, opts);
        let refinement = LowerRefinement::default();
        let made = run_transition(&mut ctx.env, &mut pass, &from, &refinement);
        for d in refinement.take_rest() {
            ctx.env.emit(d);
        }
        let (mut subject, _) = made?;
        let rest = std::mem::take(&mut pass.rest);
        ctx.env.job.check()?;
        // The scope plan: the boundaries are the blocks of the design. No fact of the ports
        // crosses them.
        subject.tops = tops_in(&subject.ir, word, design.ext::<Tops>(&TOPS));
        let tops_before = subject.tops.clone();
        let blocks = blocks_in(&subject.ir, design);
        let mut out = counts(&subject.ir);
        trees(&mut out, &rest);
        let words = WordPassKnobs::from_values(&ctx.env.knobs)?;
        if words.count_scans {
            let _scans = ctx.env.live.phase("scans");
            let area = words.scan_area.then_some(AreaCtx { libs, lib: &lib });
            let (report, notes) = probe(word, area.as_ref())?;
            for n in notes {
                ctx.env.emit(n);
            }
            out.scans = Some(report);
        }
        // The modules are compared with the Word IR above; from here on a constant that every
        // instance ties to an input is part of the module (`synth.check` does the same).
        // The hierarchy pins that a constraint names (flat only): found on the tree before the
        // facts of the ports, because a kept bit takes none.
        subject.tops = tops_in(&subject.ir, word, design.ext::<Tops>(&TOPS));
        // The boundaries as the record will say them, once: the search for the pins and the copy
        // read this one list, so the plan the pins are found on is the plan the copy makes.
        subject.kept = applied_in(
            &subject.ir,
            word,
            Some(&tops_record(
                design,
                &subject.ir,
                word,
                &blocks,
                &sc_synth::PinKeep::new(),
            )),
        );
        let kept = subject.kept.clone();
        let pins = find_boundary_pins(
            &mut ctx.env,
            &subject.ir,
            &subject.tops,
            design,
            &kept,
            &lib,
        )?
        .map(Arc::new);
        // The port bits of the boundaries that stay, which a constraint names: no buffer, but no
        // fact either (the whole module, whatever the occurrence).
        let mut keep = pins.as_ref().map(|p| p.keep.clone()).unwrap_or_default();
        keep.extend(find_surviving_pins(
            &subject.ir,
            &subject.tops,
            design,
            &kept,
        )?);
        if plan.has(PortConstants::META.name) {
            let mut facts = PortConstants {
                keep: keep.clone(),
                ..PortConstants::default()
            };
            let check = PropagationRefinement::default();
            let ran = run_pass(&mut ctx.env, &mut facts, &mut subject, &check);
            for d in check.take_rest() {
                ctx.env.emit(d);
            }
            ran?;
        }
        // The verifier of the propagated result runs whatever `run.self_check` says; only the
        // SAT comparison of the propagation follows the knob.
        let report = craft_bit::verify_with(&subject.ir, &subject.regions, subject.libs.as_deref());
        refuse(ctx, report.diags, SYN0001)?;
        let mut tops_rec = tops_record(design, &subject.ir, word, &kept, &keep)
            .with_csa(csa_rec)
            .with_booth(booth_rec)
            .with_arrays(ArrayRecord {
                retype: plan.has(RetypeArrayReg::META.name),
                flatten: plan.has(FlattenArrayReg::META.name),
            });
        if !keep.is_empty() {
            let bits = port_meet_bits(&subject.ir, &tops_before, &keep);
            ctx.env.events.metric(
                None,
                "synth.lower.pin_kept_bits",
                f64::from(u32::try_from(bits.len()).unwrap_or(u32::MAX)),
            );
            for d in meet_notes(&subject.ir, &bits) {
                ctx.env.emit(d);
            }
        }
        // The copy of the instances, last: it reads the boundaries that the record says
        // were applied.
        let mut inline = Inline {
            pins: pins.clone(),
            ..Inline::default()
        };
        if plan.has(Inline::META.name) {
            subject.tops = tops_in(&subject.ir, word, Some(&tops_rec));
            let check = InlineRefinement::default();
            run_pass(&mut ctx.env, &mut inline, &mut subject, &check)?;
            check.emit_metrics(&mut ctx.env);
            // The record is the mode of the copy, whether or not it had something to copy: the
            // check makes the same (possibly empty) copy.
            tops_rec = tops_rec.with_copied();
        }
        let _commit = ctx.env.live.phase("commit");
        let (notes, inlined) = commit(
            ctx,
            subject.ir,
            &Made {
                tops: &tops_rec,
                base: arith_base,
                regions: &rest.regions,
                addends: &rest.region_addends,
                records: &records,
                inline: &inline.out,
                pins: pins.as_deref(),
            },
        )?;
        // A refusal of the copy leaves the design as it was, so what the command reports comes
        // after the commit.
        record(ctx, &out);
        for d in rest.diags {
            ctx.env.emit(d);
        }
        for n in notes {
            ctx.env.emit(n);
        }
        out.inline = inlined;
        #[allow(clippy::cast_precision_loss, reason = "the counts stay far below 2^52")]
        for (name, v) in [
            ("occurrences", out.inline.occurrences as f64),
            ("regions", f64::from(out.inline.regions)),
            ("nodes_before", f64::from(out.inline.nodes_before)),
            ("nodes_after", f64::from(out.inline.nodes_after)),
            ("pins_kept", f64::from(out.inline.pins_kept)),
            ("pins_area_um2", out.inline.pins_area_um2),
        ] {
            ctx.env
                .events
                .metric(None, &format!("synth.lower.inline.{name}"), v);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod word_entries_tests {
    use craft_api::knob::KnobValues;

    use super::*;

    /// The values of every knob of `synth.word` at its default.
    fn defaults() -> KnobValues {
        let mut v = KnobValues::new();
        for k in WordPassKnobs::defs() {
            v.insert(k.name.clone(), k.default.clone());
        }
        v
    }

    fn lower_plan() -> craft_api::pipeline::PipelinePlan {
        crate::pipelines::LOWER.default_plan()
    }

    /// The second `canonicalize` keeps the free values of the reads that `sroa` made (`undef`
    /// off), where the one of `elaborate` has the rule on.
    #[test]
    fn the_second_canonicalize_of_the_stage_lower_keeps_free_values() {
        let plan = lower_plan();
        let at = plan
            .passes
            .iter()
            .position(|p| p.name == Canonicalize::META.name)
            .unwrap();
        let knobs = plan.values_at(at, &defaults());
        assert!(
            !WordPassKnobs::from_values(&knobs)
                .unwrap()
                .canonicalize_undef
        );
        assert!(
            WordPassKnobs::from_values(&defaults())
                .unwrap()
                .canonicalize_undef
        );
    }

    /// The entries that a switch turns off leave the default plan, and only those.
    #[test]
    fn a_switch_that_is_off_takes_its_entry_out_of_the_plan() {
        let names = |p: &craft_api::pipeline::PipelinePlan| -> Vec<String> {
            p.passes.iter().map(|e| e.name.clone()).collect()
        };
        let mut knobs = defaults();
        let all = names(&crate::pipelines::LOWER.default_plan_for(&knobs));
        for n in ["width_reduce", "gvn", "canonicalize", "ff_extract"] {
            assert!(all.iter().any(|e| e == n), "{n}: {all:?}");
        }
        // `resource_share` is off by default.
        assert!(!all.iter().any(|e| e == "resource_share"), "{all:?}");
        knobs.insert(
            "synth.word.gvn".to_owned(),
            craft_api::knob::KnobValue::Bool(false),
        );
        let left = names(&crate::pipelines::LOWER.default_plan_for(&knobs));
        assert!(!left.iter().any(|e| e == "gvn"), "{left:?}");
        assert!(left.iter().any(|e| e == "canonicalize"), "{left:?}");
        assert_eq!(left.len() + 1, all.len());
    }
}
