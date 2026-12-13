//! The stage `lower`: the Word IR lowered to the Bit IR.
//!
//! The command reads the Word IR and the library set on the snapshot, lowers, verifies the
//! result and checks it against the reference evaluator, and only then opens its transaction,
//! so a failure of any step leaves the design as it was.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Stability};
use sc_api::diag::{Code, Diagnostic, Severity};
use sc_api::knob::Knobs;
use sc_bit::{BitIr, NodeKind};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};
use sc_kernel::{Ctx, TaskKey};
use sc_pass::{run_pass, run_pass_at, run_transition};
use sc_sat::{Budget, SatKnobs};
use sc_synth::codes::{SYN0001, SYN0109, SYN0110};
use sc_synth::inline::KernelPar;
use sc_synth::shared::{
    boundary_names, check_merged_are_boundaries, meet_notes, merge_classes, occurrences_below,
    port_meet_bits, roots_of, shared_boundaries, shared_note,
};
use sc_synth::{
    CsaMerge, CsaRecord, CsaRefinement, DatapathKnobs, DontUse, ExpandArrayGet, ExpandRefinement,
    ExpandShiftx, FfExtract, HierKnobs, Lower, LowerOpts, LowerRefinement, MatchLib, MemoryMap,
    MemoryMapRefinement, RetypeArrayReg, RetypeRefinement, Sroa, SroaRefinement, TOPS, Tops,
    WordPassKnobs, WordRefinement, WordSubject, blocks_in, check_propagation, has_unknown,
    pin_rows, propagate_port_constants_keeping, registers_of, tops_in, word_ids_of,
};
use sc_word::{UNDEF_RECORDS, UndefRecord, UndefRecords, WORD, WordIr};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::lower_inline::{BoundaryPins, InlineIn, Inlining, find_boundary_pins, inline_in};
use super::rtl::contract;
use super::scan_probe::{AreaCtx, ScanReport, probe};
use sc_kernel::fail;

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
    /// With `hier.mode = shared`: the distinct contents, the modules left after the merge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contents: Option<u32>,
    /// With `hier.mode = shared`: the occurrences of all modules below the tops, what a flat
    /// copy would hold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurrences: Option<u64>,
    /// The inlining that follows the lowering (and the merge): the instances copied into their
    /// parents as `hier.mode` says.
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
        contents: None,
        occurrences: None,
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

/// Emits the errors of a verifier report and gives the error `code` that summarises them.
/// Warnings and notes of the report are not an error.
fn refuse(ctx: &mut Ctx, diags: Vec<Diagnostic>, code: Code, side: &str) -> Result<(), Diagnostic> {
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
        format!("the {side} of pass stage `lower` fails the verifier with {n} errors"),
    ))
}

/// Propagates the constants across module boundaries, verifies the result and reports the
/// counts as metrics and the notes `SYN0120`, `SYN0121`, `SYN0124` and `SYN0125`.
#[allow(
    clippy::too_many_arguments,
    reason = "the step context, the Bit IR, the design it reads and the boundaries of the run"
)]
fn propagate_constants(
    ctx: &mut Ctx,
    bit: &mut BitIr,
    design: &sc_db::Design,
    regions: &sc_db::DpRegionTable,
    word: &WordIr,
    opts: Option<&CheckOpts>,
    kept: &[sc_bit::BModuleId],
    applied_names: Option<&std::collections::BTreeSet<String>>,
    pins: &sc_synth::PinKeep,
) -> Result<Tops, Diagnostic> {
    let tops = tops_in(bit, word, design.ext::<Tops>(&TOPS));
    let before = bit.clone();
    let tied = propagate_port_constants_keeping(bit, &tops, kept, &[], pins)
        .map_err(|d| fail(ctx, vec![d], "propagating the constants"))?;
    let report = sc_bit::verify_with(bit, regions, design.libs.as_deref());
    refuse(ctx, report.diags, SYN0001, "result")?;
    tied.verify_premises(bit, &tops, kept)
        .map_err(|d| fail(ctx, vec![d], "checking the constant propagation"))?;
    if let Some(opts) = opts.filter(|_| !tied.modules.is_empty()) {
        let _check = ctx.env.live.phase("propagation_check");
        let reference = tied
            .reference(&before)
            .map_err(|d| fail(ctx, vec![d], "checking the constant propagation"))?;
        if let Err(diags) = check_propagation(&reference, bit, &tied, opts, &ctx.env.job) {
            return Err(fail(ctx, diags, "checking the constant propagation"));
        }
    }
    for (name, v) in [
        ("constant_inputs", tied.ports()),
        ("constant_outputs", tied.outputs()),
        ("folded_gates", tied.gates()),
        ("equal_inputs", tied.equal_ports()),
        ("equal_outputs", tied.equal_outputs()),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.lower.{name}"), f64::from(v));
    }
    for d in tied.notes(bit) {
        ctx.env.emit(d);
    }
    // The boundaries applied here are what the stage `dce` and `synth.check` read.
    let ids = match applied_names {
        // With a merge: the Word IR modules of every member of each boundary.
        Some(names) => word
            .modules()
            .into_iter()
            .filter(|&m| names.contains(word.module_name(m)))
            .map(sc_word::WModuleId::raw)
            .collect(),
        None => word_ids_of(bit, word, kept),
    };
    Ok(design
        .ext::<Tops>(&TOPS)
        .cloned()
        .unwrap_or_default()
        .with_applied(&ids)
        .with_pins(&pin_rows(bit, word, pins))
        .with_pin_files(u32::try_from(design.constraints.files.len()).unwrap_or(u32::MAX)))
}

/// Commits the Bit IR, the record of the applied boundaries and the inlining in one transaction,
/// so one undo takes back all of them.
#[allow(
    clippy::too_many_arguments,
    reason = "the step context, the Bit IR, its records and the inlining of one commit"
)]
fn commit(
    ctx: &mut Ctx,
    bit: BitIr,
    tops: &Tops,
    base: u32,
    regions: &[(String, sc_db::ArithRecord)],
    addends: &[Vec<sc_db::Addend>],
    retired: &[sc_core::id::DpRegionId],
    records: &[UndefRecord],
    inline: (&WordIr, &HierKnobs, Option<&sc_db::LibSet>),
    pins: Option<&BoundaryPins>,
) -> Result<(Vec<Diagnostic>, Inlining), Diagnostic> {
    let hwm = ctx.db.high_water().dp_regions;
    let mut t = ctx.db.begin();
    // The regions of the adders come first: the tags of the Bit IR name them. The first one
    // takes the ID the lowering was given.
    for (i, (name, rec)) in regions.iter().enumerate() {
        let id = t.add_dp_region_with(name, *rec);
        if let Some(a) = addends.get(i).filter(|a| !a.is_empty())
            && let Err(e) = t.set_dp_addends(id, a.clone())
        {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        if id.raw() != base + u32::try_from(i).unwrap_or(u32::MAX) {
            drop(t);
            return Err(Diagnostic::new(
                SYN0001,
                "the arithmetic regions of the lowering do not follow the regions of the design",
            ));
        }
    }
    let bit = Arc::new(bit);
    if let Err(e) = t
        .set_extension(bit.clone() as Arc<dyn sc_db::Extension>)
        .and_then(|()| t.set_extension(Arc::new(tops.clone())))
    {
        drop(t);
        return Err(Diagnostic::from(e));
    }
    // The relations of an earlier lowering name registers of the old Bit IR.
    t.remove_extension(&sc_synth::SEQ_RELATIONS);
    t.remove_extension(&sc_synth::EQUIV_RECORD);
    // The refinements of the free values that the expansion made, only when there are some: the
    // extension of an earlier lowering of the same Word IR is replaced, not appended to.
    if records.is_empty() {
        t.remove_extension(&UNDEF_RECORDS);
    } else {
        let rows: Vec<UndefRecord> = records.to_vec();
        let all = UndefRecords::default().appended(&rows);
        if let Err(e) = t.set_extension(Arc::new(all)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
    }
    // The regions that only merged modules used: no live row names them, so they end here, as
    // a region that lost its signals does in the stage `dce`.
    let notes = match super::marks::dissolve_regions(&mut t, retired) {
        Ok(n) => n,
        Err(e) => {
            drop(t);
            return Err(e);
        }
    };
    // The copy of the instances, last: it reads the regions as they stand after the merge.
    let (word, hier, libs) = inline;
    let inlined = match inline_in(
        &mut ctx.env,
        &mut t,
        &bit,
        tops,
        &InlineIn {
            word,
            hier,
            libs,
            hwm,
            pins,
        },
    ) {
        Ok(i) => i,
        Err(d) => {
            drop(t);
            return Err(d);
        }
    };
    let _ = t.commit("synth.lower");
    Ok((notes, inlined))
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
            &["synth", "run.self_check", "datapath", "check", "sat", "hier", "frontend"],
            &[],
        )
        .with_description(
            "Lowers the Word IR of the design to the Bit IR: one module for each module that is not a library module, with the same name and one port per bit. A module is lowered after the modules it instantiates.\n\n\
            The rules: constants and `extract`, `concat`, `replicate`, `zext` and `sext` make no node. `and`, `or` and `xor` of any number of operands, and the reductions, are balanced trees. `mux` is `(s & t) | (!s & f)` per bit. `onehot_mux` is the OR of the data ANDed with their select bits. `undef` is 0 (`SYN0102`, one note per module), except that a `mux` takes the other arm at a bit where one arm is don't care (`SYN0129`, one note per module). A register is one named flop per bit, a latch one named latch per bit and a clock gate one named element. Every control of a register stays a control of its flops, whatever the library: the enable, the asynchronous reset to a constant and the synchronous reset to a constant; the pass `legalize_dff` of the stage `dce` puts into the data the controls that no usable flop carries. A synchronous reset to a value that is not a constant goes into the data. The name is the declared name of the bit, such as `q[5]`. An instance of a library cell is a fixed cell whose pins are named by their index in the master. A `tristate` that drives an output port is a tri-state port node on the smallest usable cell with a three-state output (`SYN0103` when there is none). Any other `tristate` is `SYN0105`. `add` of two operands, `sub` and `neg` are one Brent-Kung adder (`a - b` is `a + !b + 1`). `icmp` is an XOR and a balanced OR for equality and the carry of `a - b` for the orderings, with the overflow correction for the signed ones. `shl`, `shru` and `shrs` are a logarithmic barrel shifter, and an amount at or above the width gives 0, or the sign fill for `shrs`. `macc` (made by the pass `csa_merge` of each sum of three terms or more, or with a product), `add` of more than two operands and `mul` are a Dadda counter tree of full and half adders followed by the Brent-Kung adder; a product of two sign extensions is a Baugh-Wooley array and a constant factor is a sum of shifts by canonical signed digits. `divu`, `divs`, `modu` and `mods` are an extract or a shift for a power of two and a restoring array otherwise; a divisor that is the constant 0 gives 0 (`SYN0113`). An op without a rule is `SYN0101`. Every node carries the datapath region tag of its op.\n\n\
            After the lowering, constants are propagated across module boundaries (interprocedural constant propagation, Callahan et al. 1986): a constant that every instance of a module ties to the same input bit replaces the input node in the module, and an output bit of a module that is a constant makes the matching output of each instance a constant. Two input bits that every instance connects to the same literal (or to complements of one literal) become one signal in the module, and two output bits that a module drives with the same literal (or complements) become one signal at each instance. The gates a constant or an equality decides are folded and the facts that follow cross the next boundary, until nothing new is found. The ports and the instance connections do not change; an input bit that two instances tie to different values, or that one instance drives with a signal, is left alone. One note `SYN0120` for each module that got constant inputs, `SYN0121` for each that got constant instance outputs, `SYN0124` for equal inputs and `SYN0125` for equal instance outputs. A top (`elaborate` records them) gets no constants on its inputs. The pass checks itself: the facts are read again from the result (`SYN0122`, `SYN0126` for an input equality, `SYN0127` for an output equality) and, with `run.self_check`, each changed module is compared by SAT (`sat.inproc_conflicts`) with the module before the pass with only those constants and equalities substituted, in the optional phase `propagation_check` (`SYN0122`, `SYN0123`). `synth.check` runs the same pass and the same checks on the lowered Word IR before it compares.\n\n\
            With `hier.mode = shared` the modules with equal content are merged first, after the comparison with the Word IR and before the propagation (phase `merge`): two modules have equal content when every field a pass reads is equal, a top never merges, a block only with a module of its own definition, and a module with fewer than `hier.share_min_gates` AND and XOR gates (blocks apart) never merges; `SYN0134` is the note (merged modules, contents and occurrences). The modules that stay shared are the boundaries: the blocks, each module that more than one place uses and that has `hier.share_min_gates` AND and XOR gates or more, and each module with a tri-state or `inout` port. They are recorded as the applied boundaries, and no constant or equality crosses their ports in either direction; `SYN0135` counts, for each of them, the input bits that every occurrence ties to the same constant and that the module therefore keeps as logic. The datapath regions that only merged modules used end with the merge. The output then has `contents` and `occurrences`.\n\n\
            The last part of the command copies the instances into their parents, in the same transaction, so one undo takes back the lowering and the copy together. With `hier.mode = flat` (the default) the Bit IR becomes one module: the top with every instance copied into it, to any depth. The steps after it (the stage `dce`, the stage `logic_opt`, the stage `map`) see one body, so the logic optimisation works across the former module boundaries. The name of a register or fixed cell is the instance path, a `/` and its name in its module; the ports of the top stay. The copy carries the origin of every row (the occurrence it came from, as a scope of the flat module) and its datapath region tags: each region tag of each occurrence is a new region named by the instance path and the old name, so the region tags tell the occurrences apart. Under `hier.mode = shared` the command copies every instance except those of the boundaries: the top and each boundary that has an instance of a module that is no boundary get the partial copy, one plan for each parent content, built in parallel, and the instances of the boundaries stay as instances with the path in their name. The modules that nothing below the top names any more are retired. With no boundary below the top the shared mode takes the flat path, so its result is the flat result byte for byte. The output field `inline` has the counts: `inlined` is false when there is nothing to copy. The command records what it copied in `Tops` (`tops.copied`: the flat or the shared copy); `synth.check` and the stage `dce` read the record to make the same copy of the golden side, and a record of the other `hier.mode` is `SYN1118` there.\n\n\
            The copy refuses, each case with its own code, what it cannot do correctly: no single top (`SYN1002`), a keep boundary below the top with `hier.mode = flat` (`SYN1003`), a tri-state port in a module of the tree (`SYN1004`), pin counts that do not match (`SYN1005`), an input that no port binds or a node with no copy (`SYN1006`), two elements with one flat name (`SYN1007`), a `/` inside the name of an instance, or of a register or fixed cell below the top (`SYN1013`), a cell without outputs (`SYN1008`) and a loop through logic (`SYN1009`; a fixed cell reads the inputs of its functions and unclocked timing arcs with bidirectional pins cut at the boundary, every input when the view lacks arc data (`SYN1012` notes those cells), and `BIT0128` warns and cuts when a cycle crosses an uncharacterized cell with no timing arcs). Nothing is bound to the constant 0 silently. The copy goes through the verifier (`SYN0001`). The copy runs in parallel by block of rows and gives the same result at any thread count; the walk of the module tree, the flat names and the per-module row lists are serial. `synth.check` compares the netlist with the frozen design inlined by the same function.\n\n\
            With `run.self_check` on (it is off by default, and tests, CI and the benchmarks turn it on), the result (before that propagation) is compared with the Word IR of the design by the reference evaluator on `check.sim_words` words of 64 random patterns for each module, on the care bits of the evaluator. A difference is `CHK0001`. This is a check of our own work; sign-off is the external checker. The command fails on any error and leaves the design as it was.",
        )
        .with_see_also(&["elaborate", "lib.load", "synthesize"])
        .with_diagnostics(&[
            "SYN0001", "SYN0002", "SYN0005", "SYN0006", "SYN0101", "SYN0102", "SYN0103", "SYN0105",
            "SYN0106", "SYN0107", "SYN0108", "SYN0109", "SYN0110", "SYN0111", "SYN0113",
            "SYN0120", "SYN0121", "SYN0122", "SYN0123", "SYN0124", "SYN0125", "SYN0126", "SYN0127", "SYN0128",
            "SYN0129", "SYN0134", "SYN0135", "SYN0136", "SYN0138",
            "WRD0140",
            "SYN0003", "SYN0004",
            "SYN0114", "SYN0115", "SYN0116", "SYN0117", "SYN0118", "SYN0119", "SYN0137",
            "SYN1701", "SYN1702", "SYN1703", "SYN1704", "SYN1705", "SYN1706", "SYN1707", "SYN1708", "SYN1709", "SYN1710", "SYN1711", "SYN1712", "SYN1713", "SYN1723",
            "SYN0303", "SYN0304", "SYN1002", "SYN1003", "SYN1004", "SYN1005", "SYN1006", "SYN1007",
            "SYN1008", "SYN1009", "SYN1011", "SYN1012", "SYN1013", "SYN1014", "SYN1015", "SYN1016", "SYN1017", "SYN1018", "SYN1019",
            "BIT0128",
            "CHK0001",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["lower", "commit"])
        .with_optional_phases(&["memory_map", "retype_array_reg", "sroa", "ff_extract", "expand_array_get", "r4", "expand_shiftx", "csa_merge", "verify_input", "verify_result", "self_check", "merge", "propagation_check", "pins", "inline_plan", "inline_build", "inline_verify", "scans", "scan", "plan", "apply", "structure", "specs", "build_web", "sweep", "units"])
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
        let self_check = sc_synth::self_check_on(&ctx.env.knobs)?;
        let datapath = DatapathKnobs::from_values(&ctx.env.knobs)?;
        let check = CheckKnobs::from_values(&ctx.env.knobs)?;
        let hier = HierKnobs::from_values(&ctx.env.knobs)?;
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
        let libs: &sc_db::LibSet = libs_set;
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
        let arith_base = design.dp_regions.len().max(ctx.db.high_water().dp_regions);
        let scans = WordPassKnobs::from_values(&ctx.env.knobs)?.lower_scans;
        // The pass `lower` runs through the runner: it verifies the Word IR, lowers, verifies
        // the Bit IR, charges the job and compares each module with the Word IR.
        let opts = LowerOpts::in_flow(datapath.clone(), arith_base, scans);
        // The memories as registers of array type, the split of those registers and the expansion of
        // the array reads, before the lowering: each pass runs through the runner (`memory_map` is
        // skipped when the Word IR holds no `memory`, `sroa` is skipped when the Word IR
        // holds no value of array type, `expand_array_get` when it holds neither a value of array
        // type nor an `array_get`), and the records of the expansion go to the extension with the
        // Bit IR.
        let mut plan = ctx
            .env
            .pipeline_plan_or(crate::pipelines::LOWER.default_plan());
        // A pass with a switch (`synth.word.*`) is in the default list only while its knob is on.
        if !WordPassKnobs::from_values(&ctx.env.knobs)?.retype_array_reg {
            plan.passes.retain(|p| p.name != RetypeArrayReg::META.name);
        }
        let mut records: Vec<UndefRecord> = Vec::new();
        let mut expanded: Option<WordIr> = None;
        if plan.has(MemoryMap::META.name) {
            let knobs = ctx.env.pass_knobs_of(&plan, MemoryMap::META.name);
            let mut map = MemoryMap::from_knobs(&knobs)?;
            let check = MemoryMapRefinement::default();
            let mut subject = WordSubject {
                ir: word.clone(),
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
            let ran = run_pass(&mut ctx.env, &mut retype, &mut subject, &RetypeRefinement)?;
            if !ran.skipped {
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
                records = std::mem::take(&mut expand.records);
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
        let (lowered_bit, _) = made?;
        let regions = lowered_bit.regions.clone();
        let mut bit = lowered_bit.ir;
        let rest = std::mem::take(&mut pass.rest);
        ctx.env.job.check()?;
        // With `hier.mode = shared` the modules of equal content become one (after the
        // comparison above, which is per lowered module), and the modules that stay shared are
        // the boundaries that no fact crosses.
        let mut retired = Vec::new();
        let mut shared = None;
        let min_gates = u32::try_from(hier.share_min_gates).unwrap_or(u32::MAX);
        let tops = tops_in(&bit, word, design.ext::<Tops>(&TOPS));
        let (kept, applied) = if hier.mode == "shared" {
            let _merge = ctx.env.live.phase("merge");
            let roots = roots_of(&bit, &tops);
            let class = merge_classes(&bit, design, &roots, min_gates);
            let names: std::collections::BTreeMap<sc_bit::BModuleId, String> = bit
                .modules()
                .into_iter()
                .map(|m| (m, bit.module_name(m).to_owned()))
                .collect();
            let report = sc_bit::merge::merge_equal(&mut bit, &KernelPar, &regions, &class);
            retired.clone_from(&report.retired_regions);
            let counts = occurrences_below(&bit);
            let blocks = blocks_in(&bit, design);
            let kept = shared_boundaries(&bit, &blocks, &counts, min_gates);
            check_merged_are_boundaries(&bit, &kept, &report.members)
                .map_err(|d| fail(ctx, vec![d], "merging equal modules"))?;
            ctx.env.emit(shared_note(&report));
            for (name, v) in [
                ("merged", f64::from(report.merged)),
                (
                    "shared_boundaries",
                    f64::from(u32::try_from(kept.len()).unwrap_or(u32::MAX)),
                ),
            ] {
                ctx.env
                    .events
                    .metric(None, &format!("synth.lower.{name}"), v);
            }
            // The golden side keeps every module that the merge joined into a boundary.
            let applied = boundary_names(&names, &kept, &report.members);
            shared = Some((report.contents, report.occurrences));
            (kept, Some(applied))
        } else {
            (blocks_in(&bit, design), None)
        };
        let mut out = counts(&bit);
        trees(&mut out, &rest);
        let words = WordPassKnobs::from_values(&ctx.env.knobs)?;
        if words.count_scans {
            let _scans = ctx.env.live.phase("scans");
            let area = words.scan_area.then_some(AreaCtx {
                libs,
                lib: &lib,
                datapath: &datapath,
            });
            let (report, notes) = probe(word, area.as_ref())?;
            for n in notes {
                ctx.env.emit(n);
            }
            out.scans = Some(report);
        }
        if let Some((contents, occurrences)) = shared {
            out.contents = Some(contents);
            out.occurrences = Some(occurrences);
        }
        // The modules are compared with the Word IR above; from here on a constant that every
        // instance ties to an input is part of the module (`synth.check` does the same).
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
        let check_opts = self_check.then(|| CheckOpts {
            sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
            budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
            escalation: u64::try_from(check.escalation_conflicts).unwrap_or(0),
            members: MEMBER_TRIES,
            local: check.local_match,
            seed: ctx.env.rng(TaskKey(1)).next_u64(),
        });
        // The hierarchy pins that a constraint names (flat only): found on the tree before the
        // facts of the ports, because a kept bit takes none.
        let pins = find_boundary_pins(
            &mut ctx.env,
            &bit,
            design,
            word,
            hier.mode == "flat",
            &kept,
            &lib,
        )?;
        let keep = pins.as_ref().map(|p| p.keep.clone()).unwrap_or_default();
        let tops_rec = propagate_constants(
            ctx,
            &mut bit,
            design,
            &regions,
            word,
            check_opts.as_ref(),
            &kept,
            applied.as_ref(),
            &keep,
        )?
        .with_csa(csa_rec);
        if applied.is_some() {
            let bits = port_meet_bits(&bit, &tops, &kept);
            ctx.env.events.metric(
                None,
                "synth.lower.meet_bits",
                f64::from(u32::try_from(bits.len()).unwrap_or(u32::MAX)),
            );
            for d in meet_notes(&bit, &bits) {
                ctx.env.emit(d);
            }
        }
        let _commit = ctx.env.live.phase("commit");
        let (notes, inlined) = commit(
            ctx,
            bit,
            &tops_rec,
            arith_base,
            &rest.regions,
            &rest.region_addends,
            &retired,
            &records,
            (word, &hier, design.libs.as_deref()),
            pins.as_ref(),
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
