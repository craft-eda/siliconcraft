//! The diagnostic codes of this crate.
//!
//! `SYN00xx` belong to the pass runner. `SYN01xx` are lowering, `SYN02xx` logic optimisation,
//! `SYN03xx` library and `dont_use`, `SYN04xx` mapping, `SYN05xx` netlist, import and check and
//! `SYN06xx` the removal of unread registers, `SYN07xx` the trial placement knobs, `SYN08xx` the keep boundaries and `SYN09xx` hold constants (registers that only hold their reset
//! value) and `SYN10xx` the inline step of flat synthesis, `SYN12xx` the clock gate insertion, `SYN16xx` the netlist subject of the pass runner and `SYN17xx` the expansion of array ops. The tie codes keep their `APP09xx` numbers.

use craft_api::diag::{Code, CodeInfo};

/// The result of a pass fails the IR verifier.
pub const SYN0001: Code = Code::error("SYN0001");
/// The result of a pass does not refine its input.
pub const SYN0002: Code = Code::error("SYN0002");
/// The self-check cannot pair the result with its input.
pub const SYN0003: Code = Code::error("SYN0003");
/// The self-check cannot evaluate a module.
pub const SYN0004: Code = Code::error("SYN0004");
/// The self-check is off.
pub const SYN0005: Code = Code::note("SYN0005");
/// The input of a pass fails the IR verifier.
pub const SYN0006: Code = Code::error("SYN0006");
/// An op has no lowering to the Bit IR.
pub const SYN0101: Code = Code::error("SYN0101");
/// No usable cell drives a tri-state port.
pub const SYN0103: Code = Code::error("SYN0103");
/// A tri-state driver does not drive a port.
pub const SYN0105: Code = Code::error("SYN0105");
/// An instantiated module has a tri-state port.
pub const SYN0106: Code = Code::error("SYN0106");
/// The ops of a module cannot be ordered.
pub const SYN0107: Code = Code::error("SYN0107");
/// A library module names a cell that the loaded library does not have.
pub const SYN0108: Code = Code::error("SYN0108");
/// The design has no Word IR to lower.
pub const SYN0109: Code = Code::error("SYN0109");
/// The design has no library set to lower with.
pub const SYN0110: Code = Code::error("SYN0110");
/// A library module has a port that the cell has no pin for.
pub const SYN0111: Code = Code::error("SYN0111");
// `SYN0112` (a port of a library module wider than one bit) is retired and never reused: a
// port of several bits binds to the bit pins of the cell, and a missing pin is `SYN0111`.
/// The controls taken from the data of a register are not exact.
pub const SYN0114: Code = Code::error("SYN0114");
/// A register keeps its multiplexers: the check of its controls did not finish.
pub const SYN0115: Code = Code::note("SYN0115");
/// The SAT model of the check of register controls is not a difference.
pub const SYN0116: Code = Code::error("SYN0116");
/// A hold removed from a register as redundant was not redundant.
pub const SYN0117: Code = Code::error("SYN0117");
/// A register keeps a hold: the proof that its data already holds did not finish.
pub const SYN0118: Code = Code::note("SYN0118");
/// The SAT model of the proof of a redundant hold is not a difference.
pub const SYN0119: Code = Code::error("SYN0119");
/// Input bits of a module are tied to the same constant at every instance.
pub const SYN0120: Code = Code::note("SYN0120");
/// Outputs of instances are constant because the callee drives them with a constant.
pub const SYN0121: Code = Code::note("SYN0121");
/// The constant propagation across modules fails its own check.
pub const SYN0122: Code = Code::error("SYN0122");
/// The check of the constant propagation across modules does not decide.
pub const SYN0123: Code = Code::error("SYN0123");
/// Input bits of a module are one signal at every instance.
pub const SYN0124: Code = Code::note("SYN0124");
/// Outputs of instances are one signal because the callee drives them alike.
pub const SYN0125: Code = Code::note("SYN0125");
/// An equality of two input bits across module boundaries does not hold.
pub const SYN0126: Code = Code::error("SYN0126");
/// An equality of two output bits across module boundaries does not hold.
pub const SYN0127: Code = Code::error("SYN0127");
/// A wire of the Word IR cannot be lowered.
pub const SYN0128: Code = Code::error("SYN0128");
/// Register enables kept on the flop only for clock gating.
pub const SYN0130: Code = Code::note("SYN0130");
/// A counter tree of the golden side of `synth.check` is not proved and is lowered as chained
/// adders.
pub const SYN0132: Code = Code::note("SYN0132");
/// The golden side of `synth.check` lowered a chained sum as a counter tree again.
pub const SYN0133: Code = Code::error("SYN0133");
// `SYN0134` and `SYN0136` (modules of equal content merged; a merged module that is no boundary)
// are retired and never reused: the merge is gone.
/// The split of the hold entries of a `onehot_mux` changed what a module shows.
pub const SYN0137: Code = Code::error("SYN0137");
/// Regions of the lowering (adders, sums, carry chains and array reads) could not open, so they
/// are not marked.
pub const SYN0138: Code = Code::note("SYN0138");
/// A flop keeps an enable or a synchronous control that no usable flop carries.
pub const SYN0139: Code = Code::error("SYN0139");
/// Input bits tied to one constant at every occurrence are not used because a constraint names them.
pub const SYN0140: Code = Code::note("SYN0140");
// `SYN0141` to `SYN0144` (a list of forced definitions that is unknown, refused or not read) are
// retired and never reused: the list is gone.
/// The exact proof of the holds that `legalize_dff` took out of the data left some flops open.
pub const SYN0145: Code = Code::warning("SYN0145");
/// The design has no Bit IR to optimise.
pub const SYN0206: Code = Code::error("SYN0206");
/// The design has no library set to price the logic optimisation with.
pub const SYN0207: Code = Code::error("SYN0207");
/// No usable cell implements a function the synthesis needs.
pub const SYN0301: Code = Code::error("SYN0301");
/// A cell that the RTL instantiates is not usable (no pass raises it yet).
pub const SYN0302: Code = Code::note("SYN0302");
/// A pattern of `synth.dont_use` is not valid.
pub const SYN0303: Code = Code::error("SYN0303");
/// The libraries have no usable inverter.
pub const SYN0304: Code = Code::error("SYN0304");
/// A cell that the RTL instantiates has a special purpose.
pub const SYN0305: Code = Code::note("SYN0305");
/// The libraries have more cells than a candidate of the cover can name.
pub const SYN0306: Code = Code::error("SYN0306");

/// No cell of the libraries, usable or not, covers a node.
pub const SYN0401: Code = Code::error("SYN0401");
/// A latch enable needs an inverter.
pub const SYN0402: Code = Code::note("SYN0402");
/// No usable clock-gate cell for a clock gate.
pub const SYN0403: Code = Code::error("SYN0403");
/// No usable flop for a register.
pub const SYN0404: Code = Code::error("SYN0404");
/// Only cells that may not be chosen cover a node.
pub const SYN0405: Code = Code::error("SYN0405");
/// No usable latch for a latch.
pub const SYN0406: Code = Code::error("SYN0406");
/// Only special-purpose cells cover a node.
pub const SYN0407: Code = Code::error("SYN0407");
/// A node of the cover reads a node that was not covered before it.
pub const SYN0408: Code = Code::error("SYN0408");
/// How the registers of a module were built.
pub const SYN0409: Code = Code::note("SYN0409");
// `SYN0410` (relaxed outputs of a whole-design delay map), `SYN0412` (a delay map without an area
// map to time), `SYN0424` and `SYN0425` (`map.load_rounds` and `map.timer_rounds` ignored) are
// retired and never reused: the delay cover has no whole-design map, no load rounds and no timer
// rounds.
/// A demand of a timed cover arrives after the time it is held to.
pub const SYN0411: Code = Code::error("SYN0411");
/// A delay cover cannot implement a node because the model has no delay for the cells.
pub const SYN0413: Code = Code::error("SYN0413");
/// A scoped map whose regions are all empty changes nothing.
pub const SYN0414: Code = Code::note("SYN0414");
// `SYN0415` (a scoped map without an earlier map) and `SYN0417` (a copy that lacks a name of
// its origin's literal table) are retired and never reused: a scoped map reads its regions from
// the netlist as it is now.
/// The cover of a region does not fit the netlist around it.
pub const SYN0416: Code = Code::error("SYN0416");
/// A region could not be put into its arrival-driven form.
pub const SYN0436: Code = Code::error("SYN0436");
/// Leaves of a region without an arrival time, taken at time zero.
pub const SYN0418: Code = Code::note("SYN0418");
/// An instance given to a region is not a gate of its module.
pub const SYN0428: Code = Code::error("SYN0428");
/// A region and its remap compute different functions on a random pattern.
pub const SYN0429: Code = Code::error("SYN0429");
// `SYN0430` (a region with a gate of constant function is left as it is) is retired and never
// reused: such a gate is cut out of its region, and `SYN0432` is the code of a region that has
// nothing else.
/// A region whose gates are all of constant function, which is left as it is.
pub const SYN0432: Code = Code::warning("SYN0432");
/// A candidate of an arithmetic catalogue is not the function it stands for.
pub const SYN0434: Code = Code::error("SYN0434");
/// A prefix graph that does not have the positions of the adder it is given for.
pub const SYN0435: Code = Code::error("SYN0435");
/// A region with a gate of several outputs of which only some are constant, left as it is.
pub const SYN0433: Code = Code::warning("SYN0433");
/// A region whose cover drives an output with a buffer, and no usable buffer exists.
pub const SYN0431: Code = Code::warning("SYN0431");
/// A region with logic that no usable cell of the libraries covers, left as it is.
pub const SYN0437: Code = Code::warning("SYN0437");
/// The choice of the flop builds asks for a gate that the builds did not make.
pub const SYN0438: Code = Code::error("SYN0438");
/// A latch in clock-gate form stays a latch: its output is also read elsewhere.
pub const SYN0419: Code = Code::note("SYN0419");
/// A latch in clock-gate form stays a latch: no usable clock-gate cell.
pub const SYN0420: Code = Code::note("SYN0420");
/// A latch in clock-gate form stays a latch: its complemented output gates the clock.
pub const SYN0421: Code = Code::note("SYN0421");
/// A latch in clock-gate form stays a latch: its data reads the gated clock.
pub const SYN0422: Code = Code::note("SYN0422");
/// Flops stay on a gated clock in the comparison: they read the gated clock complemented.
pub const SYN0544: Code = Code::note("SYN0544");
/// Flops stay on a gated clock in the comparison: a gate enable reads a gated clock of its chain.
pub const SYN0545: Code = Code::note("SYN0545");
/// The knob `map.critical_range` was given and replaces the measured timer error.
pub const SYN0461: Code = Code::note("SYN0461");
/// No measured timer error for the model of a scoped map: the registered range applies.
pub const SYN0465: Code = Code::note("SYN0465");

/// A literal that a cell pin or a port reads has no driver in the cover.
pub const SYN0501: Code = Code::error("SYN0501");
/// A tri-state cell has no pins the netlist can connect.
pub const SYN0502: Code = Code::error("SYN0502");
/// A cell of the Bit IR is not a fixed cell and has no pin names.
pub const SYN0503: Code = Code::error("SYN0503");
/// The cover or the sequential mapping does not match the Bit IR.
pub const SYN0504: Code = Code::error("SYN0504");
/// The design has a netlist already.
pub const SYN0505: Code = Code::error("SYN0505");
/// An element of the Bit IR has no cell binding.
pub const SYN0508: Code = Code::error("SYN0508");
/// A gate has another number of inputs than its cell has input pins.
pub const SYN0509: Code = Code::error("SYN0509");
/// A gate names a cell that is not a combinational cell.
pub const SYN0510: Code = Code::error("SYN0510");
/// A cell or a callee has no pin for what the netlist connects.
pub const SYN0511: Code = Code::error("SYN0511");
/// A port bit does not fit a bit index.
pub const SYN0512: Code = Code::error("SYN0512");
/// Several modules are not instantiated, so the netlist has no top.
pub const SYN0513: Code = Code::warning("SYN0513");
/// The design has no Bit IR to map.
pub const SYN0506: Code = Code::error("SYN0506");
/// The design has no library set to map with.
pub const SYN0507: Code = Code::error("SYN0507");
/// A cell of the netlist whose function or sequential data the import cannot read.
pub const SYN0514: Code = Code::error("SYN0514");
/// A net of the netlist that is read but has no driver.
pub const SYN0515: Code = Code::error("SYN0515");
/// A net of the netlist with more than one driver.
pub const SYN0516: Code = Code::error("SYN0516");
/// A combinational loop in the netlist.
pub const SYN0517: Code = Code::error("SYN0517");
/// The netlist has no top module.
pub const SYN0518: Code = Code::error("SYN0518");
// `SYN0205`, `SYN0529` and `SYN0531` (an open output refuses a result) are retired and never
// reused: an open output is a warning and a count (`SYN0542`, `SYN0543`).
// `SYN0201`, `SYN0202`, `SYN0203`, `SYN0208` to `SYN0212`, `SYN0214`, `SYN0215`, `SYN0223` and
// `SYN0224` (the job path of the logic optimisation: its worker, its answers, its windows and
// its result cache) and `SYN0917`, `SYN0919`, `SYN0920` and `SYN0922` (the window and job cuts of
// arithmetic and array regions) are retired and never reused: the stage runs whole-body passes.
// `SYN0204` (the self-check of an answer of the worker found a difference) and `SYN0216` (an
// answer of the worker used although the self-check did not prove it) are retired and never
// reused: `logic_opt.check` and the check of the answers are gone.
// `SYN0519` (a port of the netlist is an inout port) is retired and never reused: the Bit IR
// holds `inout` ports, a netlist that has them is imported with their wires, and `SYN0540` and
// `SYN0541` are the codes of what the import still refuses.
/// A port of the netlist has a negative bit index.
pub const SYN0520: Code = Code::error("SYN0520");
/// An instance has a pin that its cell or module lacks.
pub const SYN0521: Code = Code::error("SYN0521");
/// A module instantiates itself.
pub const SYN0522: Code = Code::error("SYN0522");
/// A three-state output of the netlist is read as a signal.
pub const SYN0523: Code = Code::error("SYN0523");
/// A three-state port in a module that is flattened.
pub const SYN0524: Code = Code::error("SYN0524");
/// A connected pin of a cell that is neither an input nor an output.
pub const SYN0525: Code = Code::error("SYN0525");
/// A cell kept as it is has another master in the netlist.
pub const SYN0526: Code = Code::error("SYN0526");
/// An instance has another module in the netlist.
pub const SYN0527: Code = Code::error("SYN0527");
/// A module of the netlist has other ports than the Bit IR.
pub const SYN0528: Code = Code::error("SYN0528");
/// A register has no partner in the check of the netlist against the frozen Word IR.
pub const SYN0530: Code = Code::error("SYN0530");
/// The design holds no frozen Word IR.
pub const SYN0532: Code = Code::error("SYN0532");
/// The frozen Word IR has no module for the top of the netlist.
pub const SYN0533: Code = Code::error("SYN0533");
/// A gate lists other outputs than the output pins of its cell.
pub const SYN0534: Code = Code::error("SYN0534");
/// The check units of a module do not partition its outputs.
pub const SYN0535: Code = Code::error("SYN0535");
/// `synth.check` proved registers that the netlist lacks to hold their reset value.
pub const SYN0536: Code = Code::note("SYN0536");
// `SYN0537` (a scoped map on a netlist with copies of a gate) is retired and never reused: a
// region is read from the netlist, and a gate it does not take stays as it is.
/// The copies of a gate in a cover are not valid.
pub const SYN0538: Code = Code::error("SYN0538");
/// A net that an inout port or pin is on is also read or driven by logic.
pub const SYN0540: Code = Code::error("SYN0540");
/// The import that flattens the hierarchy cannot keep a wire.
pub const SYN0541: Code = Code::error("SYN0541");
/// The self-check of the netlist left outputs unproved.
pub const SYN0542: Code = Code::warning("SYN0542");
/// The check of the netlist against the frozen Word IR left outputs unproved.
pub const SYN0543: Code = Code::warning("SYN0543");
/// Register bits that nothing reads were removed from a module.
pub const SYN0601: Code = Code::note("SYN0601");
/// The design has no Bit IR to remove unread registers from.
pub const SYN0602: Code = Code::error("SYN0602");
/// The nodes that a pass removed cannot be removed from the input together.
pub const SYN0603: Code = Code::error("SYN0603");
/// A pass that removes nodes changed the number of nodes.
pub const SYN0604: Code = Code::error("SYN0604");
/// A pass that removes nodes made a dead node live again.
pub const SYN0605: Code = Code::error("SYN0605");
/// A pass that removes nodes changed more than which nodes are live.
pub const SYN0606: Code = Code::error("SYN0606");
/// A pass that removes nodes removed one that the instance tree reads.
pub const SYN0607: Code = Code::error("SYN0607");
/// Register facts of the run cannot be recorded for sign-off.
pub const SYN0608: Code = Code::note("SYN0608");

/// The site knob of the trial holds more than one name.
pub const SYN0708: Code = Code::error("SYN0708");
/// A tap cell knob of the trial holds more than one name.
pub const SYN0709: Code = Code::error("SYN0709");

// `SYN0801` (the design has no Word IR to name a module of a keep boundary in) and `SYN0802`
// (the Word IR has no module of the name a keep boundary asks for) are retired and never
// reused: `design.block` names a definition and works with or without a Word IR.

/// Registers that hold in some instances of a shared module and not in all.
pub const SYN0902: Code = Code::note("SYN0902");
/// Register bits replaced by their reset constant, and gates folded.
pub const SYN0901: Code = Code::note("SYN0901");
/// `equiv.resets` is empty.
pub const SYN0903: Code = Code::note("SYN0903");
/// Registers whose reset is not a listed reset port at its active level.
pub const SYN0904: Code = Code::note("SYN0904");
/// Sync-reset registers whose clock is not the top clock port through pins.
pub const SYN0905: Code = Code::note("SYN0905");
/// Sync-reset registers whose step-0 cone is not safe.
pub const SYN0906: Code = Code::note("SYN0906");
/// Latches that hold one value.
pub const SYN0907: Code = Code::note("SYN0907");
/// Clock gates that hold one value.
pub const SYN0908: Code = Code::note("SYN0908");
/// Registers whose reset comes from a synchroniser flop.
pub const SYN0909: Code = Code::note("SYN0909");
/// Registers whose reset enters through a kept boundary.
pub const SYN0910: Code = Code::note("SYN0910");
/// An `equiv.resets` name that the top does not have.
pub const SYN0911: Code = Code::warning("SYN0911");
/// The round bound of the fixpoint across modules was reached.
pub const SYN0915: Code = Code::error("SYN0915");
/// The prover refutes a claim or hypothesis of the pass.
pub const SYN0912: Code = Code::error("SYN0912");
/// Claims or hypotheses dropped as undecided within the SAT budget.
pub const SYN0913: Code = Code::note("SYN0913");
/// The result differs from the input with the proven claims substituted.
pub const SYN0914: Code = Code::error("SYN0914");
/// The `equiv.clock` port that the top does not have.
pub const SYN0916: Code = Code::warning("SYN0916");

/// A role of an arithmetic region has no net after the mapping.
pub const SYN0546: Code = Code::error("SYN0546");
/// A boundary buffer of the Bit IR names a scope its module does not have.
pub const SYN0547: Code = Code::error("SYN0547");
/// The exact passes of the area cover ended at their bound while they still gained.
pub const SYN0548: Code = Code::note("SYN0548");
/// The area cover took no tied form because the design has no recorded room for them.
pub const SYN0549: Code = Code::note("SYN0549");

/// An arithmetic region lost the roles of outputs that nothing reads.
pub const SYN0918: Code = Code::note("SYN0918");
/// An array region lost the roles of row selects or data bits that nothing reads.
pub const SYN0921: Code = Code::note("SYN0921");
/// An arithmetic region lost the roles of operand bits that nothing reads.
pub const SYN0923: Code = Code::note("SYN0923");
/// A command of the logic optimisation dropped the roles of an arithmetic region at its commit.
pub const SYN0924: Code = Code::note("SYN0924");
/// The port of a command of the logic optimisation refused the stored body of a module.
pub const SYN0925: Code = Code::error("SYN0925");
/// The pass `expand_xor` dropped the roles of an arithmetic region at its commit.
pub const SYN0926: Code = Code::note("SYN0926");
/// The parallel sweep of the logic optimisation stopped with pairs pending and none ready.
pub const SYN0927: Code = Code::error("SYN0927");
/// What the pass `late_cofactor` did in a module.
pub const SYN0930: Code = Code::note("SYN0930");
/// The pass `late_cofactor` made no change: the trial map has no root that misses its required
/// time by the least miss.
pub const SYN0931: Code = Code::note("SYN0931");
/// The pass `late_cofactor` could not open the scratch session of the trial of a root.
pub const SYN0932: Code = Code::error("SYN0932");
/// The pass `late_cofactor` made no change: the step model has no gate delay for its unit.
pub const SYN0933: Code = Code::note("SYN0933");
/// The pass `relax_area` found the worst slack of the trial map below the margin.
pub const SYN0934: Code = Code::note("SYN0934");
/// What the pass `relax_area` applied.
pub const SYN0935: Code = Code::note("SYN0935");
/// The pass `relax_area` found no timed endpoint in the trial map.
pub const SYN0937: Code = Code::note("SYN0937");
/// The pass `relax_area` found no clock to take the margin from.
pub const SYN0938: Code = Code::note("SYN0938");
/// The pass `relax_area` found nothing to apply and ran no trial map.
pub const SYN0939: Code = Code::note("SYN0939");
/// The pipeline of the stage `logic_opt` names `relax_area` before its last entry.
pub const SYN0940: Code = Code::error("SYN0940");
/// The pass `relax_area` has no `fx` in its script for the don't-care step.
pub const SYN0941: Code = Code::note("SYN0941");
/// The pass `late_cofactor` made no change: no node that misses is a gate it may rebuild.
pub const SYN0942: Code = Code::note("SYN0942");
/// The pass `late_cofactor` made no change: the trial map misses by less than the margin.
pub const SYN0945: Code = Code::note("SYN0945");
/// The pass `late_cofactor` ran without its margin gate: the constraints have no clock period.
pub const SYN0946: Code = Code::note("SYN0946");
/// The pass `relax_area` ended adder regions by the slack at their own results.
pub const SYN0947: Code = Code::note("SYN0947");
/// `equiv.reset_steps` is 0, so no register is claimed to hold its reset value.
pub const SYN0948: Code = Code::note("SYN0948");

/// A rebuilt adder region differs from the region it replaces.
pub const SYN1401: Code = Code::error("SYN1401");
/// The stage `datapath` leaves adder regions as lowered: their boundary is not intact.
pub const SYN1402: Code = Code::note("SYN1402");
/// The stage `datapath` finds no Bit IR.
pub const SYN1403: Code = Code::error("SYN1403");
/// The stage `datapath` finds no library set.
pub const SYN1404: Code = Code::error("SYN1404");
/// A candidate adder of the stage `datapath` has a constant output.
pub const SYN1405: Code = Code::error("SYN1405");
/// The library has no inverter to drive the candidate adders of the stage `datapath`.
pub const SYN1406: Code = Code::error("SYN1406");
/// A datapath region record holds an architecture code that no adder has.
pub const SYN1407: Code = Code::error("SYN1407");
/// An entry of `datapath.force` or `datapath.exclude` has a bad form.
pub const SYN1408: Code = Code::error("SYN1408");
/// An entry of `datapath.force` or `datapath.exclude` names no adder region.
pub const SYN1409: Code = Code::error("SYN1409");
/// An entry of `datapath.force` names an architecture the region cannot take.
pub const SYN1410: Code = Code::error("SYN1410");
/// An entry of `datapath.force` or `datapath.exclude` names a region that is left as lowered.
pub const SYN1411: Code = Code::error("SYN1411");
/// A region is named twice by `datapath.force` and `datapath.exclude`.
pub const SYN1412: Code = Code::error("SYN1412");
/// An adder was to be built as the architecture `profile` without its graph.
pub const SYN1413: Code = Code::error("SYN1413");
/// The check of a rebuilt adder region was not decided.
pub const SYN1414: Code = Code::warning("SYN1414");
/// A counter tree rebuilt from arrival times differs from the region it replaces.
pub const SYN1415: Code = Code::error("SYN1415");
/// The check of a counter tree rebuilt from arrival times was not decided.
pub const SYN1416: Code = Code::warning("SYN1416");
/// The pass `tree_arrival` leaves sum regions as lowered.
pub const SYN1417: Code = Code::note("SYN1417");
/// The library has no full adder or no half adder cell: the pass `tree_arrival` times it as
/// the gates it is built of.
pub const SYN1418: Code = Code::note("SYN1418");
/// The library has no timed two-input XOR, AND or OR cell: the pass `tree_arrival` plans no tree.
pub const SYN1419: Code = Code::note("SYN1419");

// `SYN1001` (the design has no Bit IR to inline) is retired and never reused: the stage `lower`
// makes the Bit IR it inlines.
/// The design has no single top module to inline into.
pub const SYN1002: Code = Code::error("SYN1002");
/// A module below the top has a tri-state port.
pub const SYN1004: Code = Code::error("SYN1004");
/// An instance or cell has other pin counts than its module or its outputs.
pub const SYN1005: Code = Code::error("SYN1005");
/// An input that no port binds, or a node that has no copy.
pub const SYN1006: Code = Code::error("SYN1006");
/// Two elements get the same flat name.
pub const SYN1007: Code = Code::error("SYN1007");
/// A cell has no outputs.
pub const SYN1008: Code = Code::error("SYN1008");
/// A loop through logic that no instance breaks.
pub const SYN1009: Code = Code::error("SYN1009");
// `SYN1010` (flat synthesis needs the windows of the job path) is retired and never reused: the flat
// view sets the windows itself.
/// The flat copy cannot keep a wire.
pub const SYN1011: Code = Code::error("SYN1011");
/// A fixed cell has an output that the loop checks of the flat copy take as reading every input.
pub const SYN1012: Code = Code::note("SYN1012");
/// A name of an instance, element or fixed cell holds the hierarchy separator.
pub const SYN1013: Code = Code::error("SYN1013");
/// A pin of a constraint is an `inout` port bit, which no buffer can keep.
pub const SYN1014: Code = Code::warning("SYN1014");
/// A constraint names pins of a hierarchy and the library has no usable buffer.
pub const SYN1015: Code = Code::error("SYN1015");
/// A port bit that a constraint names has no binding at its occurrence.
pub const SYN1016: Code = Code::error("SYN1016");
/// Pin queries of the constraints have a shape that cannot name a pin of a dissolved scope.
pub const SYN1017: Code = Code::note("SYN1017");
// `SYN1018` (a constraint names a pin of a hierarchy under the shared copy) is retired and
// never reused: the copy keeps a buffer on each pin of a scope that it dissolves.
/// Matching the pin patterns of the constraints against the ports of the scopes ran over its budget.
pub const SYN1019: Code = Code::error("SYN1019");
/// The buffers of the hierarchy pins were planned for a module that the copy did not write.
pub const SYN1020: Code = Code::error("SYN1020");
/// The object index of the Bit IR cannot name a port bit or a boundary pin cell.
pub const SYN1021: Code = Code::error("SYN1021");
/// Register bits replaced by a constant or merged into another register.
pub const SYN1101: Code = Code::note("SYN1101");
/// Register correspondence candidates dropped on the conflict budget or the round cap.
pub const SYN1102: Code = Code::note("SYN1102");
/// The register correspondence result does not refine its input.
pub const SYN1103: Code = Code::error("SYN1103");
/// Registers that the netlist lacks, proved constant or merged by `synth.check`.
pub const SYN1104: Code = Code::note("SYN1104");
/// A recorded name of the register correspondence is no live flop.
pub const SYN1106: Code = Code::error("SYN1106");
/// A recorded relation joins flops of another clock or asynchronous control.
pub const SYN1107: Code = Code::error("SYN1107");
/// The recorded relations lead back to themselves.
pub const SYN1108: Code = Code::error("SYN1108");
/// Two recorded relations for one register.
pub const SYN1109: Code = Code::error("SYN1109");
/// A recorded relation does not hold at the end of the reset phase.
pub const SYN1110: Code = Code::error("SYN1110");
/// A recorded relation is not closed under the step although every relation was assumed.
pub const SYN1111: Code = Code::error("SYN1111");
/// Recorded relations not decided on the conflict budget by `synth.check`.
pub const SYN1112: Code = Code::warning("SYN1112");
/// A recorded relation names a module that the golden side does not sweep.
pub const SYN1113: Code = Code::error("SYN1113");
/// A module with recorded relations has no model of its flops.
pub const SYN1114: Code = Code::error("SYN1114");
/// The golden side of a design without blocks is not one module.
pub const SYN1115: Code = Code::error("SYN1115");
pub const SYN1116: Code = Code::error("SYN1116");
/// The netlist of a design without blocks has more than one module at the check.
pub const SYN1117: Code = Code::error("SYN1117");
// `SYN1118` (the copy that the stage `lower` recorded is not one that the golden side makes) is
// retired and never reused: the golden side makes the one copy of flat synthesis.
/// The base simulation of the register correspondence failed to allocate its buffers.
pub const SYN1119: Code = Code::error("SYN1119");
/// Flops of the register correspondence whose asynchronous control reads their own output.
pub const SYN1120: Code = Code::note("SYN1120");
/// Relations of the register correspondence that its self-check did not decide again.
pub const SYN1121: Code = Code::warning("SYN1121");
/// Recorded relations that `synth.check` could not decide after the escalation and assumed.
pub const SYN1122: Code = Code::warning("SYN1122");
/// The replay of the refinement of the register correspondence failed to allocate its values.
pub const SYN1123: Code = Code::error("SYN1123");
/// The replay of the register correspondence did not tell a refuted member from its class.
pub const SYN1124: Code = Code::error("SYN1124");
/// The classes of the register correspondence gave a register without a relation one.
pub const SYN1125: Code = Code::error("SYN1125");
/// Register bits that share new clock gates by their enable.
pub const SYN1201: Code = Code::note("SYN1201");
/// Register bits that joined the gate of an enable that their own enable implies.
pub const SYN1202: Code = Code::note("SYN1202");
/// Register bits that no gate stops because they have no enable.
pub const SYN1203: Code = Code::note("SYN1203");
/// Register bits in groups below the least width of a gate.
pub const SYN1204: Code = Code::note("SYN1204");
/// Register bits left ungated because an implication was not decided within the budget.
pub const SYN1205: Code = Code::note("SYN1205");
/// Register bits in groups kept apart because an equality was not decided within the budget.
pub const SYN1206: Code = Code::note("SYN1206");
/// Register bits on a falling or inverted clock.
pub const SYN1207: Code = Code::note("SYN1207");
/// Register bits whose clock is not traced to a root (a module input or, with the knob, a clock
/// source of the constraints).
pub const SYN1208: Code = Code::note("SYN1208");
/// Latch bits that the clock gate pass leaves alone.
pub const SYN1209: Code = Code::note("SYN1209");
/// The libraries have no usable clock-gate cell.
pub const SYN1210: Code = Code::note("SYN1210");
/// The result of the clock gate pass does not refine its input.
pub const SYN1211: Code = Code::error("SYN1211");
/// Relations the clock gate pass applied were not proved again within the budget.
pub const SYN1212: Code = Code::warning("SYN1212");
/// The design holds no Bit IR for the clock gate step.
pub const SYN1213: Code = Code::error("SYN1213");
/// The design holds no library set for the clock gate step.
pub const SYN1214: Code = Code::error("SYN1214");
/// The clock gate step is off.
pub const SYN1215: Code = Code::note("SYN1215");
/// A clock gate record names a gate or an OR that it does not make.
pub const SYN1216: Code = Code::error("SYN1216");
/// Register bits left ungated because the search for an implied enable ended at its limit.
pub const SYN1217: Code = Code::note("SYN1217");
/// Register bits that the search for a hold condition skipped: the window is over a cap.
pub const SYN1218: Code = Code::note("SYN1218");
/// Register bits with no hold condition found, and a query that ended undecided at its cap.
pub const SYN1219: Code = Code::note("SYN1219");
/// Register bits with no hold condition found, and no query undecided.
pub const SYN1220: Code = Code::note("SYN1220");
/// Nodes of a hold search that stay because a reader lies outside the gated bits.
pub const SYN1221: Code = Code::note("SYN1221");
/// The sequential run of the hold search cannot be built for a module.
pub const SYN1222: Code = Code::error("SYN1222");
/// Hold relations the clock gate pass applied were not proved again within the budget.
pub const SYN1223: Code = Code::warning("SYN1223");
/// Register bits left alone by the hold search because their module has no sequential model.
pub const SYN1224: Code = Code::note("SYN1224");
/// Gated bits whose data the clock gate pass did not rewrite under their enable: not proved.
pub const SYN1225: Code = Code::note("SYN1225");
/// Data rewrite relations the clock gate pass applied were not proved again within the budget.
pub const SYN1226: Code = Code::warning("SYN1226");
/// Register bits whose hold function over the cut is zero: no cover can exist.
pub const SYN1228: Code = Code::note("SYN1228");
/// Register bits whose cover search ended at its step cap.
pub const SYN1230: Code = Code::note("SYN1230");
/// A cover of a clock gate record is empty, has an empty cube or reads a node of another module.
pub const SYN1231: Code = Code::error("SYN1231");
/// Clock sources of the constraints that name no object of the Bit IR.
pub const SYN1232: Code = Code::note("SYN1232");
/// Clock sources that need the connectivity of a netlist (`-of_objects`, `-filter`).
pub const SYN1233: Code = Code::note("SYN1233");
/// Clock sources that name an object of a kind a clock cannot be defined on.
pub const SYN1234: Code = Code::note("SYN1234");
/// Clock sources that name an input pin of a fixed cell.
pub const SYN1235: Code = Code::note("SYN1235");
/// Clock sources in a constraint file stored after the stage `lower`, on a dissolved scope.
pub const SYN1236: Code = Code::note("SYN1236");
/// `set_sense` and `set_clock_sense` commands that the clock trace does not apply.
pub const SYN1237: Code = Code::note("SYN1237");
/// Clock sources that the lookup of the timer could not resolve.
pub const SYN1238: Code = Code::note("SYN1238");
/// Flops left as plain flops because a pattern of `dft.exclude` matches their name.
pub const SYN1301: Code = Code::note("SYN1301");
/// Flops left as plain flops because no scan cell has their function and `dft.no_scan_twin` is
/// `exclude`.
pub const SYN1302: Code = Code::note("SYN1302");
/// Flops with no scan cell of their function that took a multiplexer in front of their data pin.
pub const SYN1303: Code = Code::note("SYN1303");
/// Flops need a scan multiplexer, and the libraries have no usable 2-input multiplexer.
pub const SYN1304: Code = Code::error("SYN1304");
/// An entry of `dft.exclude` is not a valid pattern.
pub const SYN1305: Code = Code::error("SYN1305");
/// Patterns of `dft.exclude` that match no flop.
pub const SYN1306: Code = Code::note("SYN1306");
/// A cell that the stage `scan` added does not resolve in functional mode.
pub const SYN1307: Code = Code::error("SYN1307");
/// A cell that the stage `scan` added is gone or is no library cell the top reaches.
pub const SYN1308: Code = Code::error("SYN1308");
/// A port that only carries test signals is read by functional logic.
pub const SYN1309: Code = Code::error("SYN1309");
/// A test port that the golden design also has is held at its functional value on both sides.
pub const SYN1310: Code = Code::note("SYN1310");
/// With `scan` on, a clock gate took a cell without a test pin.
pub const SYN1311: Code = Code::note("SYN1311");

/// The pipeline text of a `pass.<ir>` command does not follow the grammar.
pub const SYN1501: Code = Code::error("SYN1501");
/// The pipeline of a `pass.<ir>` command is anchored on another IR than the command.
pub const SYN1502: Code = Code::error("SYN1502");
/// The pipeline of a `pass.<ir>` command names a pass that cannot run on an IR text.
pub const SYN1503: Code = Code::error("SYN1503");
/// An option of a pass in a `pass.<ir>` pipeline is unknown or has a value of another type.
pub const SYN1504: Code = Code::error("SYN1504");
/// The pipeline of a `pass.<ir>` command has a nest.
pub const SYN1505: Code = Code::error("SYN1505");
/// A pass test names a mutation that no pass has.
pub const SYN1506: Code = Code::error("SYN1506");
/// The segments of the pipeline of a pass command are not the ones the command runs.
pub const SYN1507: Code = Code::error("SYN1507");
/// A pass that changes the IR is followed by a pass in its segment.
pub const SYN1508: Code = Code::error("SYN1508");
/// The constraints of a pass test do not read.
pub const SYN1509: Code = Code::error("SYN1509");
/// The library set of a pass test cannot be put in the database of the run.
pub const SYN1510: Code = Code::error("SYN1510");
/// A block that a pass in a `pass.<ir>` pipeline names is no module of the IR text.
pub const SYN1511: Code = Code::error("SYN1511");

/// The input of a netlist pass fails the netlist verifier.
pub const SYN1601: Code = Code::error("SYN1601");
/// The result of a netlist pass fails the netlist verifier.
pub const SYN1602: Code = Code::error("SYN1602");
/// The result of a netlist pass changes what a load reads.
pub const SYN1603: Code = Code::error("SYN1603");
/// The result of a netlist pass was not compared with its input.
pub const SYN1604: Code = Code::note("SYN1604");
/// A pin or port of a netlist is on a dead net or on a net of another module.
pub const SYN1605: Code = Code::error("SYN1605");

/// Two loads of a netlist have one name, so the self-check cannot pair them.
pub const SYN1606: Code = Code::error("SYN1606");
/// The commit of a netlist pass could not be taken back or its journal mark released.
pub const SYN1607: Code = Code::error("SYN1607");
/// The row check proved a next state of `sroa` different from the one before it.
pub const SYN1701: Code = Code::error("SYN1701");
/// A unit of the row check was not decided within its conflict budget.
pub const SYN1702: Code = Code::warning("SYN1702");
/// A counterexample of the row check is not confirmed by the evaluator.
pub const SYN1703: Code = Code::error("SYN1703");
/// The records of an expand pass do not turn its mechanical form into its output.
pub const SYN1704: Code = Code::error("SYN1704");
/// The row check found a clock, enable, reset, keep flag, region tag, anchor or name that `sroa` did not carry.
pub const SYN1705: Code = Code::error("SYN1705");
/// A comparison of an expand pass with its mechanical form was not decided.
pub const SYN1706: Code = Code::warning("SYN1706");
/// An op that an expand pass expands has no anchor.
pub const SYN1707: Code = Code::error("SYN1707");
/// The array of an `array_get` is made by an op that the expansion does not read.
pub const SYN1708: Code = Code::error("SYN1708");
/// Two refinements of one free value differ.
pub const SYN1709: Code = Code::error("SYN1709");
/// The name of an array register does not name its elements.
pub const SYN1710: Code = Code::error("SYN1710");
/// The array values of a web cannot be read element by element.
pub const SYN1711: Code = Code::error("SYN1711");
/// The row check could not map or compare the cone of a web.
pub const SYN1712: Code = Code::error("SYN1712");
/// The row check found a copy of a free value that is not read by its row only.
pub const SYN1713: Code = Code::error("SYN1713");
/// A kept module was given to the Bit target of the rewrite driver.
pub const SYN1714: Code = Code::error("SYN1714");
/// A free value of the golden side of `synth.check` has no record of its refinement.
pub const SYN1715: Code = Code::error("SYN1715");
/// A record of the refinement of a free value cannot be applied on the golden side.
pub const SYN1716: Code = Code::error("SYN1716");
/// A record of the refinement of a free value names a free value that the golden side does not
/// have.
pub const SYN1717: Code = Code::error("SYN1717");
/// The mechanical form of an array read or a computed extract on the golden side differs from
/// the op as the Word IR defines it.
pub const SYN1718: Code = Code::error("SYN1718");
/// The solver did not decide whether a mechanical form on the golden side equals its op.
pub const SYN1719: Code = Code::warning("SYN1719");
/// A unit of the row check of a pass of the golden side was not decided.
pub const SYN1720: Code = Code::warning("SYN1720");

/// On the golden side `csa_merge` changed an op that is no root it listed or op inside one.
pub const SYN1721: Code = Code::error("SYN1721");
/// A root of `csa_merge` is not proved against the snapshot and is excluded.
pub const SYN1722: Code = Code::note("SYN1722");
/// `csa_merge` could not apply an edit.
pub const SYN1723: Code = Code::error("SYN1723");

/// The sweep of the miter of a web of the row check of `sroa` proved nothing.
pub const SYN1724: Code = Code::note("SYN1724");

/// A free value that `refine_undef` refines has no anchor, so no record can name it.
pub const SYN1725: Code = Code::error("SYN1725");
/// `refine_undef` could not apply an edit.
pub const SYN1726: Code = Code::error("SYN1726");
/// `predecode` could not apply an edit.
pub const SYN1727: Code = Code::error("SYN1727");
/// `mark_array_reads` could not set a mark.
pub const SYN1728: Code = Code::error("SYN1728");
/// `expand_mul` could not apply an edit.
pub const SYN1729: Code = Code::error("SYN1729");
/// One anchor names free values of two widths in the check of an expand pass.
pub const SYN1730: Code = Code::error("SYN1730");
/// `legalize_booth` could not apply an edit.
pub const SYN1731: Code = Code::error("SYN1731");
/// The delay estimate of `legalize_booth` takes the unit delays: the library gives none.
pub const SYN1732: Code = Code::note("SYN1732");
/// The two delay estimates of a product that `legalize_booth` chose for.
pub const SYN1733: Code = Code::note("SYN1733");
/// A product that `legalize_booth` rewrote is not proved on the golden side.
pub const SYN1734: Code = Code::note("SYN1734");
/// A plan of the record `tree_arrival` is not built on the golden side.
pub const SYN1735: Code = Code::note("SYN1735");
/// The counter tree of a plan of the record `tree_arrival` is not proved on the golden side and
/// its sum is chained adders.
pub const SYN1736: Code = Code::note("SYN1736");

/// The library has no tie cell for a constant that the design uses.
pub const TIE_NO_CELL: Code = Code::error("APP0901");
/// The tie cell named by the `tie.cell` knob does not give a needed constant.
pub const TIE_CELL_CHOICE: Code = Code::error("APP0902");
/// A constant net has a driver.
pub const TIE_CONSTANT_DRIVEN: Code = Code::error("APP0903");
/// The tie cell named by `tie.cell` is flagged `dont_use` in Liberty and used.
pub const TIE_CELL_FLAGGED: Code = Code::note("APP0905");
/// The tie cell named by `tie.cell` is excluded by `synth.dont_use`.
pub const TIE_CELL_EXCLUDED: Code = Code::error("APP0906");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SYN0001,
        summary: "the result of a pass fails the verifier",
        explanation: "A synthesis pass finished, and the IR it left fails the IR verifier. The \
                      verifier diagnostics are reported first; the payload names the pass and \
                      the number of verifier errors. The pass is a bug. The IR is as it was \
                      before the pass. Severity: error.",
    },
    CodeInfo {
        code: SYN0002,
        summary: "the result of a pass does not refine its input",
        explanation: "The self-check ran the module before and after a pass on the same random \
                      patterns, and a value after the pass differs from the value before it on \
                      a bit that the value before cares about, or no longer cares about it. The \
                      message names the module, the compared value and the pattern; the payload \
                      holds both values. A pass may fix a don't-care bit but must keep every \
                      care bit. The pass is a bug. The IR is as it was before the pass. This is \
                      a check of our own work; sign-off is the external checker. Severity: \
                      error.",
    },
    CodeInfo {
        code: SYN0003,
        summary: "the self-check cannot pair the result with its input",
        explanation: "The self-check pairs modules by name, inputs and outputs by port name, and \
                      registers, latches, clock gates and memories by kind and name, and \
                      instances by their position in the module and the module they are of. \
                      After the pass a module, a port or one of these ops is missing, was \
                      added, or has another width. A pass that adds or removes such an op \
                      cannot be compared by value and must not use this check. The message \
                      names the module and the unpaired object. The IR is as it was before \
                      the pass. Severity: error.",
    },
    CodeInfo {
        code: SYN0004,
        summary: "the self-check cannot evaluate a module",
        explanation: "The reference evaluator refused a module, before or after the pass, for \
                      example because of a combinational cycle. The message names the module \
                      and carries the evaluator message; the payload holds its code. The IR is \
                      as it was before the pass. Severity: error.",
    },
    CodeInfo {
        code: SYN0005,
        summary: "the self-check is off",
        explanation: "The knob `run.self_check` is false, which is the default, so the verifiers \
                      of the pass did not run on its input and result and the result was not \
                      compared with its input. Severity: note.",
    },
    CodeInfo {
        code: SYN0006,
        summary: "the input of a pass fails the verifier",
        explanation: "A synthesis pass was given an IR that fails the IR verifier, so the pass \
                      did not run. The verifier diagnostics are reported first. An earlier step \
                      left a bad IR. The IR is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SYN0101,
        summary: "op has no lowering to the Bit IR",
        explanation: "The lowering from the Word IR to the Bit IR has no rule for this op or for this `icmp` predicate. Ops that are not legal at the expand stage (array and memory ops, array types) are refused before the rule match with `WRD0140`; every other op kind and predicate of a Word IR that passes its verifier has a rule, so the code reports an IR that the verifier would have refused. The message names the module, the op, its kind and its number of operands. The command fails and the design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SYN0103,
        summary: "no usable tri-state cell",
        explanation: "A module drives an output port with a tri-state driver, and no usable cell of the loaded libraries has a three-state output. The port node of the Bit IR binds the smallest usable tri-state cell. A cell is usable when its Liberty `dont_use` flag is off, no pattern of `synth.dont_use` matches its name and it has no special purpose (isolation, level shifter, always-on, retention, power switch or backup supply), so a pattern that is too wide can cause this. The message names the module and the port. Severity: error.",
    },
    CodeInfo {
        code: SYN0105,
        summary: "tri-state driver does not drive a port",
        explanation: "A `tristate` op feeds something other than an output port of its own module, directly or through `concat` only: it feeds a logic op, a register, an instance or nothing. The Bit IR holds a tri-state driver only as a port node. Lowering of tri-state nets inside a module is not available. The message names the module and the tri-state op. Severity: error.",
    },
    CodeInfo {
        code: SYN0106,
        summary: "an instantiated module has a tri-state port",
        explanation: "A module has an output port driven by a tri-state driver, and another module instantiates it. The Bit IR does not instantiate a module with a tri-state port, because the port node has no value to hand to the parent. The message names the module that instantiates, the instance and the callee. Severity: error.",
    },
    CodeInfo {
        code: SYN0107,
        summary: "the ops of a module cannot be ordered",
        explanation: "The lowering orders the ops of a module so that each op comes after the ops it reads, and a register, latch, clock gate or instance may read a value that depends on its own result. The ops that remain have a combinational loop, which the Word IR verifier refuses, so the Word IR was edited after it was verified. The message names the module and the first op that remains. Severity: error.",
    },
    CodeInfo {
        code: SYN0108,
        summary: "a library module names a cell that the library does not have",
        explanation: "A module of the Word IR stands for a library cell, and the loaded library set has no cell of that name. The library set was replaced after the Word IR was made, or the Word IR does not come from this tool. The message names the instance and the cell. Severity: error.",
    },
    CodeInfo {
        code: SYN0111,
        summary: "a library module has a port that the cell has no pin for",
        explanation: "A module of the Word IR stands for a library cell, and a port of the module has no pin of the cell in the loaded library set: a port `p` of one bit is the pin `p` or `p[0]`, and a port of `w` bits is the pins `p[0]` to `p[w-1]`. The library set was replaced after the Word IR was made, or the Word IR does not come from this tool. The message names the instance, the cell and the port. Severity: error.",
    },
    CodeInfo {
        code: SYN0114,
        summary: "register controls taken from the data are not exact",
        explanation: "`ff_extract` makes the hold multiplexers and constant reset branches of a register its enable and synchronous reset, and then checks every register it changed exactly: the selects of the multiplexers and of the controls are the variables, the arms (the data, the constants, the register itself) are opaque, and for every value of the selects the old data and controls and the new ones must choose the same arm. The check tries every value when there are at most 8 selects and proves it with the SAT solver when there are more. The register here chooses another arm for the select values the message names, or its flags are not valid, or its clock or asynchronous reset changed. A check that does not finish within its bounds is not this code but the note `SYN0115`. The fault is in the pass, not in the design; the Word IR is left as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0115,
        summary: "a register keeps its multiplexers: the check of its controls did not finish",
        explanation: "`ff_extract` makes the hold multiplexers and constant reset branches of a register its enable and synchronous reset only when its exact check (see `SYN0114`) finishes. The check of one register is bounded: at most 10000 multiplexers on its selects and ops of its controls and, for more than 8 selects, at most 10000 conflicts of the SAT proof. The register here reached a bound, so it keeps its operands as they were and its multiplexers stay in the data; the result is exact either way, and the flops of this register get no enable or synchronous reset from the pass. The message names the module, the register, the number of selects and the bound. Severity: note.",
    },
    CodeInfo {
        code: SYN0116,
        summary: "the SAT model of the check of register controls is not a difference",
        explanation: "The exact check of the controls that `ff_extract` took (see `SYN0114`) proves a register with more than 8 selects with the SAT solver, and turns a model of the solver back into select values that it walks through the register before and after. Here the walk chooses the same arm on both sides, so the clauses of the check do not describe the register as the walk reads it. The fault is in the check, not in the design or in the pass; the Word IR is left as it was. The message names the module and the register. Severity: error.",
    },
    CodeInfo {
        code: SYN0117,
        summary: "a hold removed from a register as redundant was not redundant",
        explanation: "After it takes the controls, `ff_extract` removes a hold of a register that its data already makes: a hold multiplexer on top of the data, or the enable, whose data is the register itself on every bit wherever the hold does not load. It then checks the register exactly against its operands before: the data is cut into runs of bits that no `concat` splits, each run is followed through `extract`, `concat` and the multiplexers of one-bit selects, and for every value of the atoms of the selects and controls the two sides must reach the same bits. The register here reaches other bits for the select values and the bits the message names, or its clock or reset changed. A check that does not finish is not this code but the note `SYN0118`. The fault is in the pass, not in the design; the Word IR is left as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0118,
        summary: "a register keeps a hold: the proof that its data already holds did not finish",
        explanation: "`ff_extract` removes a hold of a register (a hold multiplexer on top of its data, or its enable) only when it proves that the data is the register itself on every bit wherever the hold does not load (see `SYN0117`). The proof of one register is bounded like the check of the controls: at most 10000 multiplexers and control ops read and, for more than 8 atoms, at most 10000 conflicts of the SAT proof. The register here reached a bound, so it keeps the hold; the result is exact either way. The message names the module, the register, the number of atoms and the bound. Severity: note.",
    },
    CodeInfo {
        code: SYN0119,
        summary: "the SAT model of the proof of a redundant hold is not a difference",
        explanation: "The proof that a hold of a register is redundant, and the check after its removal (see `SYN0117`), use the SAT solver above 8 atoms, and turn a model of the solver back into atom values that they walk through both sides. Here the walk reaches the same bits on both sides, so the clauses do not describe the register as the walk reads it. The fault is in the check, not in the design or in the pass; the Word IR is left as it was. The message names the module and the register. Severity: error.",
    },
    CodeInfo {
        code: SYN0120,
        summary: "input bits of a module are tied to the same constant at every instance",
        explanation: "Modules are lowered once and used by every instance, so a parent that ties an input of a child to a constant cannot change the logic of the child by itself. The lowering propagates the constant into the child when every instance of the child ties the bit to the same constant (a constant that comes through the input of the parent counts when all instances of the parent tie it): the input node is replaced by the constant in the child and the gates it decides are folded. A top gets none, even when another module instantiates it. The message names the module, the number of input bits and the number of gates folded. The ports and the instance connections do not change. An input bit that two instances tie to different values, or that any instance drives with a signal, is left alone. One note for each module that got a constant input. Severity: note.",
    },
    CodeInfo {
        code: SYN0121,
        summary: "outputs of instances are constant because the callee drives them with a constant",
        explanation: "Modules are kept and lowered once. When a module drives an output port bit with a constant, the matching output of each instance of the module is that constant, and the lowering replaces the instance output node in the parent by it and folds the gates it decides. The message names the module that holds the instances, the number of instance outputs and the number of gates folded. The ports and the instance connections do not change. One note for each module that got a constant instance output. Severity: note.",
    },
    CodeInfo {
        code: SYN0122,
        summary: "the constant propagation across modules fails its own check",
        explanation: "After it propagates constants across module boundaries (see `SYN0120`), the lowering reads the facts again from the result (every instance of the module ties the bit to the constant; the callee drives the instance output with the constant) and compares each changed module with the module before the pass with only those constants substituted and no gate folded. A fact that does not hold, or a module that differs from that reference, is this code; the message names the module and, for a difference, gives a counterexample. The fault is in the pass, not in the design; the Bit IR is left as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0123,
        summary: "the check of the constant propagation across modules does not decide",
        explanation: "The comparison of a module after the constant propagation (see `SYN0122`) is bounded by `sat.inproc_conflicts`. The module here has outputs that the comparison leaves open, so the result is not accepted: an unchecked output is never a pass. Raise the budget to decide it. The message names the module and the number of open outputs. The Bit IR is left as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0124,
        summary: "input bits of a module are one signal at every instance",
        explanation: "Modules are kept and lowered once. When every instance of a module connects two input bits to the same literal, or to complements of one literal, the two bits are one signal inside the module. The lowering replaces the later input node by the earlier one (complemented in the second case) and folds the gates that the equality decides; a bit that the instances of a parent pass on from its own inputs is found again once the parent has its equalities. A top gets none. The ports and the instance connections do not change. The message names the module, the number of input bits and the number of gates folded. One note for each module that got an equal input bit. Severity: note.",
    },
    CodeInfo {
        code: SYN0125,
        summary: "outputs of instances are one signal because the callee drives them alike",
        explanation: "Modules are kept and lowered once. When a module drives two output port bits with the same literal, or with complements of one literal, the two matching outputs of each instance are one signal in the parent. The lowering replaces the later instance output node by the earlier one (complemented in the second case) and folds the gates that the equality decides. An output bit that is a constant is `SYN0121`. The ports and the instance connections do not change. The message names the module that holds the instances, the number of instance outputs and the number of gates folded. One note for each module that got an equal instance output. Severity: note.",
    },
    CodeInfo {
        code: SYN0126,
        summary: "an equality of two input bits across module boundaries does not hold",
        explanation: "After it propagates equalities across module boundaries (see `SYN0124`), the lowering reads each fact again from the result: every instance of the module connects the two input bits to the same literal (or to complements, when the replacement is complemented), and the module is no top. A fact that does not hold, or an equated node that is not the input bit its fact names, is this code, and so is a golden copy that does not show the fact when `synth.check` reads it again. The class of instances is refused; the Bit IR is left as it was. The message names the module and the bits. Severity: error.",
    },
    CodeInfo {
        code: SYN0127,
        summary: "an equality of two output bits across module boundaries does not hold",
        explanation: "After it propagates equalities across module boundaries (see `SYN0125`), the lowering reads each fact again from the result: the callee drives the two output port bits with the same literal (or with complements, when the replacement is complemented). A fact that does not hold, or an equated node that is not the instance output its fact names, is this code, and so is a golden copy that does not show the fact when `synth.check` reads it again. The class of instances is refused; the Bit IR is left as it was. The message names the module, the instance and the bits. Severity: error.",
    },
    CodeInfo {
        code: SYN0128,
        summary: "a wire of the Word IR cannot be lowered",
        explanation: "The lowering writes each entry of the attach list of a Word module as one wire for each bit, with the `inout` ports of the module as `inout` port bits. A member has no place in the Bit IR when the callee of an instance failed to lower, when the cell of the library lacks the pin that the `inout` port names (a port `p` of one bit is the pin `p`, or `p[0]`; a port of `w` bits is the pins `p[0]` to `p[w-1]`), or when the instance has no output or input bit of that number. The wire is not dropped: the module fails. The message names the module, the wire and the member. Severity: error.",
    },
    CodeInfo {
        code: SYN0130,
        summary: "enables kept on the flop for clock gating",
        explanation: "With `synth.clock_gating.enable` on, the pass `legalize_dff` keeps the enable of a register on its flop whether or not a library flop carries it, so that the stage `clock_gating` reads it as a literal. Per module, the flop bits whose enable no usable library flop carries together with their asynchronous controls: a register that the stage `clock_gating` does not gate has the enable built by the stage `map` as logic in front of the data pin, which the logic optimisation did not see. The message names the module, the bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN0132,
        summary: "a counter tree of the golden side is not proved and is chained adders",
        explanation: "The golden side of `synth.check` lowers a sum of plain addends as one counter tree and one final adder, the shape of the netlist, and proves the tree against the Word IR sum it replaces before the tree is used: the terms of the `macc` that `csa_merge` made of the sum (proved against the Word IR before the pass by `prove_macc`) give the sum as a linear form over the operand bits, each full and half adder the lowering built is checked by its truth table, the two rows of the final adder are rewritten backwards through the adders to the operand bits and must give that form, and the final adder is proved equal to the sum of its rows by SAT within `sat.inproc_conflicts` conflicts, doubled while the calls fit in `check.escalation_conflicts`. This tree is not proved: the budget ran out, the sum has a shape that the proof does not read, or a step does not hold (the proof never refutes; it does not decide whether the lowering or the log is wrong). The golden side lowers this sum as the ops it was (the root is excluded from `csa_merge`), chained adders, so nothing is accepted without proof, and if the tree of the netlist is wrong, the comparison of the netlist with the golden side finds the difference. Trees with a product are out of scope and give no note, and a root wider than 256 bits is no tree on either side. The message names the Word IR op of the sum, its width, its module and the reason. Severity: note.",
    },
    CodeInfo {
        code: SYN0133,
        summary: "a chained sum came back as a counter tree on the golden side",
        explanation: "When the proof of a counter tree of the golden side of `synth.check` does not finish (`SYN0132`), the root of the sum goes into the exclusion set of `csa_merge`, the pass runs again from the Word IR before it and the golden side is lowered again, with that root as the ops it was (chained adders). An excluded root was proved again as a counter tree, or no root was new, so another lowering would give the same circuit and the loop would not end. This is a fault of the lowering, not of the design or the netlist; the check stops. Report it with the design. Severity: error.",
    },
    CodeInfo {
        code: SYN0137,
        summary: "the split of the hold entries of a onehot_mux changed what the module shows",
        explanation: "Before it takes the controls, `ff_extract` splits the entry of a `onehot_mux` that is the register output off the data of the register, `mux(bit, q, onehot_mux(rest))`. The split is an equality: the value of every op that something reads is the same, `undef` bits included, so it is not a refinement of an `undef`. The pass checks it on random patterns, with all zeros and all ones, by the reference evaluator on the module before and after: the outputs, the operands of the latches, clock gates and instances, the next state of every register and the asynchronous reset signal and value. The message names the value and the pattern. The fault is in the pass, not in the design; the Word IR is left as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0139,
        summary: "a flop keeps a control that no usable flop carries",
        explanation: "After the pass `legalize_dff`, every enable and every constant synchronous control that is left on a flop is carried by a usable flop of the library (an enable pin together with the asynchronous controls of the flop, a synchronous reset for a 0 bit, a synchronous set for a 1 bit), or the enable stays for clock gating (`synth.clock_gating.enable`). The check of the pass found a flop that keeps another control. The message names the module, the flop and the control. The fault is in the pass, not in the design. A pipeline that leaves `legalize_dff` out raises nothing: the mapping builds a control that no flop carries as logic in front of the data pin (the ladder of the register builds), after the logic optimisation. Severity: error.",
    },
    CodeInfo {
        code: SYN0140,
        summary: "constants at the inputs of a module are not used because a constraint names the pins",
        explanation: "A constraint can name a pin of an instance, and a pin that a constraint names keeps its meaning at every occurrence of its module: no fact of the ports is applied to the bit. This note counts, for one module, the input bits that every occurrence ties to the same constant and that a constraint names, so the module keeps the logic that the constant would fold, and names the first of them. The count is read from the instance pins after the propagation. One note for each module with such bits. Severity: note.",
    },
    CodeInfo {
        code: SYN0145,
        summary: "the proof of the next state of flops that took their holds left some open",
        explanation: "The rule `holds` of the pass `legalize_dff` moves the holds in the data of a flop into its enable. The check of the pass compares the next state on random patterns and, for each flop the rule changed, proves the next state before and after equal by SAT over its combinational cone within `sat.inproc_conflicts` conflicts. The solver did not decide some of these flops within the budget, and the simulation found no difference. The result stays (an undecided proof never rejects it) and `synth.check` compares the netlist with the design. A difference that the proof finds is a mismatch of the self-check and fails the step. The message gives the number of flops and the first one. The limit is a count of conflicts, never time. Severity: warning.",
    },
    CodeInfo {
        code: SYN0138,
        summary: "regions could not open: their adders, sums, carry chains and array reads are not marked",
        explanation: "The lowering opens a region for every adder, carry chain, sum and marked array read, and numbers the regions from the first free region of the design. The tag of a region is its number plus one and the key of the gate hash holds at most `sc_bit::hash::MAX_TAG`, so a region whose number is past that limit, whose number overflows 32 bits, or whose count does not fit 32 bits cannot open. Its gates are built without a region of their own and carry the region of the op, so the circuit is the same and the later passes that read the marks see no adder there. A region is counted only when its build made a gate, as an open region would have been kept. The note is raised once per lowering run and gives the count of regions that could not open. Severity: note.",
    },
    CodeInfo {
        code: SYN0540,
        summary: "a net with inout pins is read or driven by logic",
        explanation: "The netlist has a net that an `inout` port or the `inout` pin of a cell or instance is on (a wire), and something other than the connections of a wire is on it: a gate, a flop, a latch, a clock gate, a tie or a three-state cell, an input port of a module that is instantiated, an output port that reads it, or a read of it as a signal. A wire carries no value in the Bit IR: it joins `inout` pins, at most one output pin of a cell or instance that drives it, and input pins of cells that read it (loads). Anything else is tri-state logic, which the Bit IR does not hold. The message names the module, the cell or net. Severity: error.",
    },
    CodeInfo {
        code: SYN0541,
        summary: "the flat import cannot keep a wire",
        explanation: "The import of a netlist that joins the hierarchy into one module (`flatten`) found a module with an `inout` port or a net with `inout` pins. The flat import has no form for the wires of the modules between, so it refuses the module before reading it. Import without flattening, or use the flat copy of the Bit IR (`SYN1011` for what it cannot keep). The message names the module. Severity: error.",
    },
    CodeInfo {
        code: SYN0542,
        summary: "the self-check of the netlist left outputs unproved",
        explanation: "The self-check of the stage `map` compared the netlist read back with the Bit IR it was written from, and found no output that differs, but did not prove every output equal within its budgets: `sat.inproc_conflicts` a call, the rounds of doubled budgets within `check.escalation_conflicts` per module. A warning `CHK0002` names each open output. The netlist is committed. The message gives the number of open outputs and of outputs compared; the step counts them in `outputs_unproved`. A difference is still `CHK0001` and fails the step. Severity: warning.",
    },
    CodeInfo {
        code: SYN0543,
        summary: "the check against the frozen Word IR left outputs unproved",
        explanation: "`synth.check` compared the netlist with the frozen Word IR and found no output that differs, but did not prove every output equal within its budgets: `sat.inproc_conflicts` a call, the rounds of doubled budgets within `check.escalation_conflicts` per module. A warning `CHK0002` names each open output. The command ends ok. The message gives the number of open outputs and of outputs compared; the step counts them in `outputs_unproved`. A difference is still `CHK0001` and fails the command. Severity: warning.",
    },
    CodeInfo {
        code: SYN0109,
        summary: "the design has no Word IR",
        explanation: "The stage `lower` lowers the Word IR of the design, and the design has none. Run `elaborate` first. Severity: error.",
    },
    CodeInfo {
        code: SYN0110,
        summary: "the design has no library set",
        explanation: "The stage `lower` binds library cells that the RTL instantiates and the cell of each tri-state port, so it needs the loaded library set, and the design has none. Run `lib.load` first. Severity: error.",
    },
    CodeInfo {
        code: SYN0206,
        summary: "the design has no Bit IR to optimise",
        explanation: "The stage `logic_opt` reads the Bit IR of the design, and the design holds none. Run the stage `lower` first. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0207,
        summary: "the design has no library set to price the logic optimisation with",
        explanation: "The stage `logic_opt` prices the area of its steps by the smallest usable 2-input AND and XOR cell of the loaded libraries, and the design holds no library set. Run `lib.load` first. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0301,
        summary: "no usable cell implements a function",
        explanation: "A function that the synthesis must implement has no usable cell in the loaded libraries, in any input order or phase (no member of its NPN class). The message names the function and the number of inputs. A cell is usable when its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name, so a pattern that is too wide can cause this. Load a library that has a cell for the function, or narrow the patterns. Severity: error.",
    },
    CodeInfo {
        code: SYN0302,
        summary: "a cell that the RTL instantiates is not usable",
        explanation: "The RTL instantiates a library cell by name, and the cell is marked `dont_use` in Liberty or a pattern of `synth.dont_use` matches its name. The instance stays as written, because an explicit choice wins over `dont_use`: synthesis never replaces a cell that the design names, and never chooses it for another function. The message names the instance, the cell and the reason. No pass raises this note yet. Severity: note.",
    },
    CodeInfo {
        code: SYN0305,
        summary: "a cell that the RTL instantiates has a special purpose",
        explanation: "The RTL instantiates a library cell by name, and the Liberty cell declares a special purpose: isolation, clock isolation, level shifting, an always-on supply, retention, power switching or a backup supply pin. Such a cell is no general-purpose gate, flop or latch, so synthesis never chooses it for a function of the design. The instance stays as written, because an explicit choice wins: synthesis never replaces a cell that the design names. The message names the instance and the cell. No pass raises this note yet. Severity: note.",
    },
    CodeInfo {
        code: SYN0303,
        summary: "a dont_use pattern is not valid",
        explanation: "An entry of `synth.dont_use` is empty or ends in a lone backslash. A pattern is a cell name pattern: `*` stands for any run of characters, `?` for one character and a backslash makes the next character plain. The message names the position of the entry and its text. Fix the entry. Severity: error.",
    },
    CodeInfo {
        code: SYN0304,
        summary: "the libraries have no usable inverter",
        explanation: "No usable cell of the loaded libraries has one input and the negated input as its output. Mapping inserts inverters to fix the phase of a signal, so it cannot run. A cell is usable when its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name, so a pattern that is too wide can cause this. Severity: error.",
    },
    CodeInfo {
        code: SYN0306,
        summary: "the libraries have more cells than the cover can name",
        explanation: "The loaded libraries hold more than 65536 cells in all, usable or not. A candidate of the area cover names its cell by a 16-bit entry of the table of the cells of its module, so a library of more cells cannot be mapped. The message gives the count and the limit. Load fewer libraries or a library with fewer cells. Severity: error.",
    },
    CodeInfo {
        code: SYN0401,
        summary: "no cell of the libraries covers a node",
        explanation: "The area cover cannot implement a node of the Bit IR. Every cut of the node was matched against the libraries, and no cell implements the function of any cut in any input order or phase, not even a cell that `dont_use` or its special purpose keeps out. The message names the module, the node, and the function of its smallest cut by its truth table and number of inputs. A library without a cell of the function cannot map this design: load one that has it. When a cell exists but a `dont_use` rule keeps it out, the code is SYN0405 instead, and when only cells with a special purpose exist, SYN0407. Severity: error.",
    },
    CodeInfo {
        code: SYN0402,
        summary: "a latch enable needs an inverter",
        explanation: "A latch of the Bit IR is transparent while its enable literal is 1. The usable latch cell that suits the design best is transparent at the other level of the pin, so the pin is driven by the complement of the net and the netlist gets an inverter on the enable. The message names the module, the latch, the net polarity and the cell polarity. Mapping goes on. A library with a latch of the other enable polarity removes the inverter. Severity: note.",
    },
    CodeInfo {
        code: SYN0403,
        summary: "no usable clock-gate cell",
        explanation: "A `clock_gate` of the Bit IR is `clk & latch(en | te)` with the latch transparent while the clock is low. No usable integrated clock-gate cell implements it: the cell must be latch-based, suit rising-edge registers and have a usable output. A cell of the falling edge computes the complement of this gate and is not used. The message names the module, the clock gate and how many usable clock-gate cells the libraries have. The fallback of a latch and an AND gate is not built. Load a library with a clock-gate cell or instantiate one in the RTL. Severity: error.",
    },
    CodeInfo {
        code: SYN0404,
        summary: "no usable flop for a register",
        explanation: "A register (`dff`) of the Bit IR has no usable flop cell. The flop must have a next state that is the data, or the data with an enable pin, a synchronous set or reset pin, or both in either priority (each pin of one level), a clock pin of one level, an asynchronous clear when the register resets and an asynchronous preset when it sets, and an output that carries the stored value. Scan flops are not used. The message names the module, the register, what the register needs and what the usable flops lack. Load a library with such a flop or change the `dont_use` patterns. Severity: error.",
    },
    CodeInfo {
        code: SYN0405,
        summary: "only cells that may not be chosen cover a node",
        explanation: "The area cover cannot implement a node of the Bit IR with a usable cell, but cells that implement a function of one of its cuts exist and are kept out: their Liberty `dont_use` flag is set or a pattern of `synth.dont_use` matches their name. The message names the module, the node and the cells with the reason for each. Synthesis never chooses such a cell. When the only cells that would cover the node are kept out for their special purpose, the code is SYN0407 instead. Narrow the patterns, load a library with a usable cell, or instantiate the cell in the RTL, where an explicit choice wins. Severity: error.",
    },
    CodeInfo {
        code: SYN0406,
        summary: "no usable latch for a latch",
        explanation: "A `latch` of the Bit IR has no usable latch cell. The cell must have a data input, an enable pin of one level, no asynchronous clear or preset, and an output that carries the stored value. The message names the module, the latch and how many usable latch cells the libraries have. Load a library with a latch or change the `dont_use` patterns. Severity: error.",
    },
    CodeInfo {
        code: SYN0407,
        summary: "only special-purpose cells cover a node",
        explanation: "The area cover cannot implement a node of the Bit IR with a usable cell, and the cells that implement a function of one of its cuts are all kept out for their special purpose: isolation, level shifting, an always-on supply, retention, power switching or a backup supply pin, as the Liberty cell declares. No such cell is a general-purpose gate. The message names the module, the node and the cells. Synthesis never chooses such a cell. Load a library with a general-purpose cell of the function or instantiate the cell in the RTL, where an explicit choice wins. Severity: error.",
    },
    CodeInfo {
        code: SYN0408,
        summary: "a node of the cover reads a node that has no implementation yet",
        explanation: "The area cover visits the nodes of a module with the fanins first, and every cut of a node reads only nodes that come before it. A node has cuts, but a node that one of its cuts reads comes later in the order, so it had no implementation when the node was visited and the node cannot be covered. The cuts do not belong to the Bit IR they are covered with: they were enumerated before the IR was edited, or for another IR. The message names the module, the node and the node its cut reads. Enumerate the cuts again on the IR that is covered. Severity: error.",
    },
    CodeInfo {
        code: SYN0409,
        summary: "how the registers of a module were built",
        explanation: "The register mapping chose, for each flop of the module with an enable or a synchronous set or reset, a library flop that has the control on a pin or a plain flop with the control as logic in front of its data pin, by area and by the delay of the data path. The message names the module and counts the flop bits: enables on a pin and in the data, synchronous controls on a pin and in the data, and the bits where the delay and not the area decided. Mapping goes on. Severity: note.",
    },
    CodeInfo {
        code: SYN0411,
        summary: "a timed cover misses a required time after a pass",
        explanation: "In a delay cover (a scoped map), every area-recovery pass of the cover chooses only implementations that meet the required times of their nodes, and a forward walk over the chosen cells then checks every output of the module against the time it is held to. An output arrived later: the passes broke their own invariant. The message names the module, the literal, the pass, the arrival and the required time in femtoseconds. This is a fault of the mapper, not of the design: report it with the design. Severity: error.",
    },
    CodeInfo {
        code: SYN0413,
        summary: "a delay cover without a delay for the cells it needs",
        explanation: "In a delay cover (a scoped map), a cell is a candidate only when the delay model gives a delay for every arc from its inputs to its output; the default model reads the fitted line or the delay table of the cell at the target gain. The area cover implements an output of the module, but no candidate with a delay does: the cells that would implement it have an input pin without a combinational arc in the library. The message names the module, the literal and the count of such cells; the payload lists them. Load a library whose cells have their timing arcs, or map with `map.scope = all`. Severity: error.",
    },
    CodeInfo {
        code: SYN0414,
        summary: "a scoped map with nothing to remap",
        explanation: "With `map.scope = critical` or `noncritical`, the selector `map.critical` picked no gate for the scope in any module (for `critical`: no gate has a slack the selector takes; for `noncritical`: every gate is critical or excluded). The command changes nothing and keeps the database epoch. The message names the scope and the selector; the payload counts the gates. Severity: note.",
    },
    CodeInfo {
        code: SYN0416,
        summary: "a region cover that does not fit its netlist",
        explanation: "A scoped map covers a region of a module apart and splices the cells into the netlist: each literal a new cell or a buffer reads must have a net (a leaf of the region or a new cell), and an output must be driven by a net other than itself. One of them is not. This is a fault of the mapper, not of the design; the netlist is not changed. The message names the module and the literal. Severity: error.",
    },
    CodeInfo {
        code: SYN0436,
        summary: "a region that cannot be decomposed by the arrivals of its leaves",
        explanation: "Before its cover, a region of a scoped map may be given a second form of the same function in which the AND trees are built again with the latest leaf nearest the output. The step works on a copy of the Bit IR of the region. The balancing session on that copy could not be opened or written, or its result does not have the ports, the outputs or the gates of the region. This is a fault of the step, not of the design; the netlist is not changed. The message says which part failed. Severity: error.",
    },
    CodeInfo {
        code: SYN0434,
        summary: "a candidate is not its function",
        explanation: "The check of a built candidate of an arithmetic catalogue (an adder architecture, a multiplier form, a counter tree) builds it alone and compares it with the function it stands for. The step of the stage `datapath` that measures the serial step runs it for the ripple adder (`check_adder`), and the tests run it for every candidate. The function is the sum of its operands, their integer product, or the sum of the terms of a tree. The check simulates every pattern up to 16 input bits and seeded patterns above, and one output differs. This is a fault of the builder of the candidate, not of the design; the candidate is not used. The message names the candidate, the output and the operands of the first pattern that differs. Severity: error.",
    },
    CodeInfo {
        code: SYN0435,
        summary: "a prefix graph does not fit its adder",
        explanation: "An adder is built over a prefix graph that no architecture names (one made from the arrival profile of its operands), and the graph has a different number of positions than the adder has live positions (the operand bits above the low bits that make no carry, and one more for a carry-in). The adder is not built. This is a fault of the caller that made the graph, not of the design. The message gives both numbers. Severity: error.",
    },
    CodeInfo {
        code: SYN0431,
        summary: "a region with an output that needs a buffer is left as it is: no usable buffer",
        explanation: "A scoped map covers a region and finds an output with no gate of its own: it equals a leaf, another output, the complement of one of them or a constant. The splice drives that output with a buffer, so its net stays. The libraries have no buffer the mapping may choose (a buffer that is not marked `dont_use`, that no pattern of `synth.dont_use` matches and that has no special purpose). The region is not remapped and its gates stay. The message names the module and the number of such outputs. Severity: warning.",
    },
    CodeInfo {
        code: SYN0437,
        summary: "a region with logic no usable cell covers is left as it is",
        explanation: "A pass covers a region of a netlist again and the cover finds a node of the region that no cell the mapping may choose implements: the region holds a cell whose function, or the function of one of its outputs, has no usable single cell in the libraries (a half adder cell in a library with no XOR cell, or an XOR cell that `synth.dont_use` keeps out). The netlist is legal as it is, so the region is not covered again and its cells stay. The message names the module and gives the message of the cover. The synthesis remap does not raise this code: there a node that cannot be covered is the error of the cover. Severity: warning.",
    },
    CodeInfo {
        code: SYN0438,
        summary: "the choice of a flop build asks for a gate the builds did not make",
        explanation: "The mapping of the flops builds every candidate of every register once, in the Bit IR, and keeps the table of the gates it made. The choice of the build of a register makes its candidates again from that table and finds every gate in it. A gate that is not in the table means the two builds of the register differ, which is an internal fault. The module is not mapped. Severity: error.",
    },
    CodeInfo {
        code: SYN0418,
        summary: "leaves of a region without an arrival time",
        explanation: "A scoped map covers a region under the times of the timer: the arrival time of each leaf and the required time of each output. The timer gives no arrival time for some leaves (their net has no driver in the timing graph, or no path reaches it), and the cover takes them at time zero. The message names the module and the number of such leaves. Severity: note.",
    },
    CodeInfo {
        code: SYN0428,
        summary: "an instance given to a region is not a gate of its module",
        explanation: "A region of a scoped map is a set of gates of one module: library cells whose instance name is `g<k>` (after the last `/` of a flattened name), whose Liberty function is a truth table of one to six inputs, that are neither a buffer nor a tie cell, and, for the caller that lists them, that are not cells the RTL instantiated. The restructuring of a placed netlist does not ask for the name, and takes buffers and inverters as gates. The region holds an instance that is none of these, or one of another module. The message names the instance and the reason. Severity: error.",
    },
    CodeInfo {
        code: SYN0429,
        summary: "a region and its remap differ",
        explanation: "After a scoped map has spliced the cells of a region into the netlist, the region is read again from the netlist (the new cells, with the same leaf nets and the same output nets) and compared with the region before the splice on random patterns, the first two all zeros and all ones. The two compute different values on an output net, or the nets of the two do not pair. The netlist is not changed. The message names the output net. Severity: error.",
    },
    CodeInfo {
        code: SYN0432,
        summary: "every gate of a region is of constant function",
        explanation: "A scoped map reads each gate of a region from its Liberty function. A gate whose function is a constant (an input is tied so that it decides the output) has no logic to replace and is cut out of the region: it stays as it is, and the rest of the region is remapped. Every gate of this region is of that kind, so nothing is left to read. Nets that compute the same function are no case of this code: each keeps its own node. The region is not remapped and its gates stay. The message names the net and the instance. Severity: warning.",
    },
    CodeInfo {
        code: SYN0433,
        summary: "a gate of the region has some outputs of constant function and some not",
        explanation: "A scoped map cuts a gate of constant function out of its region and leaves it as it is. A cell with several outputs is one gate that a splice deletes whole, so it can be cut only when every output is a constant. This cell has a constant output (an input is tied so that it decides the output) and an output that is not, and the readers of the constant output outside the region would lose their driver. The region is not remapped and its gates stay. The message names the net and the instance. Severity: warning.",
    },
    CodeInfo {
        code: SYN0419,
        summary: "a latch in clock-gate form is read elsewhere and stays a latch",
        explanation: "The mapping takes a latch whose output gates a clock (the AND of the latch output and a literal `c`, the latch transparent while `c` is 0) as a clock gate and maps it to a clock-gate cell. This latch has that form, but its output is also read by other logic, ports, cells or elements, which a clock-gate cell does not drive. The latch and the AND stay and are mapped to a latch cell and a gate. The message names the module, the latch and the number of other reads. Severity: note.",
    },
    CodeInfo {
        code: SYN0420,
        summary: "a latch in clock-gate form stays a latch: no usable clock-gate cell",
        explanation: "The mapping takes a latch whose output gates a clock (the AND of the latch output and a literal `c`, the latch transparent while `c` is 0) as a clock gate and maps it to a clock-gate cell. The libraries have no usable latch-based clock-gate cell for rising-edge registers, so the latch and the AND stay and are mapped to a latch cell and a gate. The message names the module and the latch. Severity: note.",
    },
    CodeInfo {
        code: SYN0421,
        summary: "a latch gates a clock with its complemented output and stays a latch",
        explanation: "The mapping takes a latch whose output gates a clock (the AND of the latch output and a literal `c`, the latch transparent while `c` is 0) as a clock gate and maps it to a clock-gate cell. Here the AND reads the complement of the latch output. A clock-gate cell would hold the complement of the latch, so its state would not pair with the latch of the design by name; the latch and the AND stay and are mapped to a latch cell and a gate. The message names the module and the latch. Severity: note.",
    },
    CodeInfo {
        code: SYN0422,
        summary: "a latch in clock-gate form whose data reads the gated clock stays a latch",
        explanation: "The mapping takes a latch whose output gates a clock (the AND of the latch output and a literal `c`, the latch transparent while `c` is 0) as a clock gate and maps it to a clock-gate cell. Here the data of the latch, or a term of its OR, is that AND, so the clock gate would read its own output. The latch and the AND stay and are mapped to a latch cell and a gate. The message names the module and the latch. Severity: note.",
    },
    CodeInfo {
        code: SYN0544,
        summary: "flops on a gated clock read complemented stay on it in the comparison",
        explanation: "`synth.check` and the read-back of the stage `map` read a gated clock (a clock gate, or the AND of a literal `c` and a latch transparent while `c` is 0) as the enable of the flops it clocks. A flop that reads the gated clock complemented runs on the other edge of the gate output, which an enable cannot say, so it is not read that way: the gate stays in the comparison and the clock of the flop is compared as it is. The message names the circuit, the module, the number of flops and the first one; the payload has the same. One note for each module and circuit. Severity: note.",
    },
    CodeInfo {
        code: SYN0545,
        summary: "flops on a gated clock whose gate enable reads a gated clock of its chain stay on it in the comparison",
        explanation: "`synth.check` and the read-back of the stage `map` read a gated clock (a clock gate, or the AND of a literal `c` and a latch transparent while `c` is 0, along a chain) as the enable of the flops it clocks. When the enable of a gate of the chain reads a gated clock of that chain, the enable would depend on the clock that it gates, so the flops are not read that way: the gate stays in the comparison and the clock of the flop is compared as it is. The message names the circuit, the module, the number of flops and the first one; the payload has the same. One note for each module and circuit. Severity: note.",
    },
    CodeInfo {
        code: SYN0461,
        summary: "map.critical_range replaces the measured timer error",
        explanation: "`map.critical = wns_range` takes the gates whose slack is within an epsilon of the worst slack. The epsilon is the measured error of the timer of the step's model (Singh, Wang, Brayton and Sangiovanni-Vincentelli, 1988, the epsilon-critical network; [@singh88]), but the knob `map.critical_range` was given a value (also its registered value), and a given value wins: the epsilon is that multiple of the delay of the worst path. The message names the value and, when an error is measured, the error that was not used. Remove the knob to take the measured error. Severity: note.",
    },
    CodeInfo {
        code: SYN0465,
        summary: "no measured timer error for the model, the registered range applies",
        explanation: "`map.critical = wns_range` takes the gates whose slack is within an epsilon of the worst slack, and that epsilon is the measured error of the timer of the step's model (Singh, Wang, Brayton and Sangiovanni-Vincentelli, 1988, the epsilon-critical network; [@singh88]). No error is measured for the model the step reads, so the epsilon is the registered `map.critical_range` times the delay of the worst path. The message names the model. Severity: note.",
    },
    CodeInfo {
        code: SYN0501,
        summary: "a pin reads a literal that nothing drives",
        explanation: "The netlist writer connects a pin of a cell, an instance or a port to the net of the literal it reads, and no cell, wire, source or constant of the cover implements that literal. The cover covers every literal that `netlist::demands` lists, so this is a fault of the mapping and not of the design. The message names the module, the consumer and the literal. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0502,
        summary: "a tri-state cell has pins the netlist cannot connect",
        explanation: "A tri-state port node is bound to a library cell, and the cell has no output that is a buffer of one input with a three-state condition on one other pin. The netlist connects the data, the enable and the output by those pins. The enable pin is driven by the enable or its complement, as the three-state condition says. The message names the module, the port and the cell. Load a library whose three-state cell has that shape. Severity: error.",
    },
    CodeInfo {
        code: SYN0503,
        summary: "a cell of the Bit IR has no pin names",
        explanation: "The Bit IR holds a cell that is not a fixed cell (a full adder, a half adder or a 4:2 compressor). Only a fixed cell keeps its pins by master pin index, so the netlist cannot connect any other kind. Lowering does not make them. The message names the module and the kind. Severity: error.",
    },
    CodeInfo {
        code: SYN0504,
        summary: "a module of the Bit IR has no cover",
        explanation: "The netlist writer got no cover for a module of the Bit IR. Every module is covered before it is written, so this is a fault of the caller. The message names the module. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0505,
        summary: "the design has a netlist already",
        explanation: "The design holds a module, so the mapped netlist cannot be written next to it. Mapping makes the netlist of the Bit IR and nothing else; it does not merge into a netlist read from a file. Start from a design without a netlist. Severity: error.",
    },
    CodeInfo {
        code: SYN0508,
        summary: "a flop, latch or clock gate has no cell binding",
        explanation: "The netlist writer found a sequential element of the Bit IR that the sequential mapping gave no cell, so it cannot name the cell or connect its pins. The mapping binds every element or fails, so this is a fault of the caller. The message names the module and the element. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0509,
        summary: "a gate has another number of inputs than its cell",
        explanation: "A gate of the cover lists a different number of input literals than the cell has input pins, the pins being the variables of its function. The cover builds each gate from a match of that cell, so this is a fault of the caller. The message names the module, the gate, the cell and both counts. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0510,
        summary: "a gate uses a cell that is not a combinational cell",
        explanation: "A gate of the cover names a cell whose first output has no function over its pins only (a flop or latch, for example), so the writer cannot tell the input pins from the state. The cover chooses combinational cells only, so this is a fault of the caller. The message names the module, the gate and the cell. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0511,
        summary: "a cell or a callee has no pin that the netlist connects",
        explanation: "The netlist connects a pin by its index in the master of a cell, or an instance output to the port of the callee, and the master or the callee has no such pin or port. A fixed cell of the Bit IR keeps the pin indices the RTL used, so a cell instantiated with a pin that its master lacks ends here. The message names the module, the cell or instance and the index. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0512,
        summary: "a port bit does not fit a bit index",
        explanation: "A port of a module is a vector, and one of its bits is above the largest bit index that the design stores (2147483647). The message names the module and the port bit. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0513,
        summary: "several modules are not instantiated, so the netlist has no top",
        explanation: "The Bit IR has more than one module that no other module instantiates, as when `elaborate` was given several top modules. The design stores one top, so the netlist is written without it and the modules stay as they are. With `run.self_check` on, the stage `map` then fails with `SYN0518`, because the self-check imports the netlist from its top and does not guess one; with it off, the netlist is written and this warning names the modules. Elaborate one top module or instantiate the others under it. Severity: warning.",
    },
    CodeInfo {
        code: SYN0506,
        summary: "the design has no Bit IR to map",
        explanation: "The stage `map` maps the Bit IR of the design, and the design holds none. Run the stage `lower` first. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0507,
        summary: "the design has no library set to map with",
        explanation: "The stage `map` chooses cells from the loaded libraries, and the design holds no library set. Run `lib.load` first. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0514,
        summary: "the import cannot read a cell",
        explanation: "The netlist import (the self-check of the stage `map`) turns each library cell into Bit IR from its Liberty data. A cell named like a mapped gate has no output function that is a truth table or an AIG of its own pins, or a cell named like a mapped flop, latch or clock gate has sequential data that the import does not read (a flop without a clock pin, data pin and output, with a second clock condition, with two active asynchronous controls, a latch with a clear, a clock gate that is not latch based on the rising edge). The message names the instance, the cell and the reason. The netlist is not imported and the pass that wrote it fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0515,
        summary: "a net of the netlist has no driver",
        explanation: "The netlist import follows each net that a pin or an output port reads to the pin, input port or constant that drives it. A net with none, an input pin of a cell that is not connected, or an output port with no net, cannot be turned into Bit IR. The message names the module and the net, pin or port. The netlist is not imported and the pass that wrote it fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0516,
        summary: "a net of the netlist has several drivers",
        explanation: "Two output pins, or an output pin and an input port, drive one net of a module. The Bit IR is strictly 2-state with one driver per signal, so the netlist is not imported. The message names the module, the net and both drivers. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0517,
        summary: "a combinational loop in the netlist",
        explanation: "Following the gates of a module from a net back to its sources reaches the net again without passing a flop, a latch, a clock gate, a cell kept as it is or an instance. The netlist is not imported. The message names the module and a net on the loop. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0518,
        summary: "the netlist has no top module",
        explanation: "The import starts at the top module of the design, and the design has none: it has no module, or several modules that no other module instantiates, so the top was left unset (`SYN0513`). The import does not guess one. The message names the modules that nothing instantiates. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0520,
        summary: "a port of the netlist has a negative bit index",
        explanation: "A port of a vector in the netlist has a negative bit index, and the Bit IR numbers port bits from 0. The message names the module and the port bit. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0521,
        summary: "an instance has a pin its master lacks",
        explanation: "An instance in the netlist has a pin that the library cell, or the module it instantiates, does not have. The pin is not skipped, because it could carry a signal. The message names the module, the instance, the pin and the master. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0522,
        summary: "a module instantiates itself",
        explanation: "Following the instances of the netlist from the top reaches a module again. The Bit IR has no recursion, so the netlist is not imported. The message names the module. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0523,
        summary: "a three-state output is read as a signal",
        explanation: "The output of a three-state cell drives a net that a gate, a flop or a pin reads. The Bit IR holds a three-state output only as a port, so the netlist is not imported. The message names the module and the net. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0524,
        summary: "a three-state port in a flattened module",
        explanation: "A module that is flattened into its parent has an output port driven by a three-state cell. A three-state port cannot be inlined, so the netlist is not imported flat. The message names the module and the port. Severity: error.",
    },
    CodeInfo {
        code: SYN0525,
        summary: "a connected pin of a cell is neither an input nor an output",
        explanation: "A cell kept as it is has an inout or internal pin with a net. The Bit IR has input and output pins of cells only, so the netlist is not imported. The message names the module, the instance, the cell and the pin. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0526,
        summary: "a cell kept as it is has another master",
        explanation: "The cell that the RTL instantiated by name is paired with the instance of the same name in the netlist, and the two are instances of different library cells. A cell kept as it is must stay what it was, whatever its pins are. The message names the module, the instance and both cells. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0527,
        summary: "an instance has another module",
        explanation: "An instance of the Bit IR is paired with the instance of the same name in the netlist, and the two instantiate different modules. The message names the module, the instance and both modules. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0528,
        summary: "a module of the netlist has other ports than the Bit IR",
        explanation: "The ports of a module of the netlist (name, bit and direction) are not the ports of the Bit IR module of the same name. The import reads instance pins by the port names of the module, so the lists must agree. The message names the module and the first port that differs. The pass that wrote the netlist fails. Severity: error.",
    },
    CodeInfo {
        code: SYN0530,
        summary: "a register has no partner in the check against the frozen Word IR",
        explanation: "`synth.check` pairs the registers, latches and clock gates of the Bit IR lowered from the frozen Word IR with those of the netlist by name (`sc_bit::name_key`). A register has a name on one side and none on the other. The only registers a pass may remove are the ones that nothing reads (the stage `dce`); such a register of the Word IR side is not paired and is not reported, because the check proves on the lowered Word IR that nothing reads it. The stage `dce` must run before the stage `logic_opt`. Any other register without a partner is a bug in a pass. The message names the module, the register and the side that has it. Severity: error.",
    },
    CodeInfo {
        code: SYN0532,
        summary: "the design holds no frozen Word IR",
        explanation: "`synth.check` compares the netlist with the frozen copy of the Word IR that `elaborate` makes, and the design has none. Run `elaborate` first. Severity: error.",
    },
    CodeInfo {
        code: SYN0533,
        summary: "the frozen Word IR has no module for the top of the netlist",
        explanation: "`synth.check` compares the modules of the netlist with the modules of the frozen Word IR of the same name, starting at the top of the netlist. The frozen Word IR has no module with the name of that top, so nothing would be compared and the check would pass without checking. The message names the top. Severity: error.",
    },
    CodeInfo {
        code: SYN0534,
        summary: "a gate drives other outputs than the output pins of its cell",
        explanation: "A gate of the cover has outputs (a position among the output pins of its cell, in pin order, and a literal each), and one of them is not an output pin of the cell, or the positions are not ascending and distinct. A cell with several outputs, as a full or half adder, is one gate with a root for each output that is read; an output that nothing reads has no root and stays unconnected. The cover builds each gate from a match of that cell, so this is a fault of the caller. The message names the module, the gate, the cell and the output. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0535,
        summary: "the check units of a module do not partition its outputs",
        explanation: "The self-check of a module proves its outputs in units (groups of outputs) and puts the reports of the units back in the order of the outputs. The units must hold every output exactly once, and the report of a unit must hold the outputs of the unit, each with the cut point of its pair. Here an output is in two units or in none, or a report is for other outputs than its unit, so the check gives no verdict on the module and the netlist is not shown equal. This is a fault of the splitting of the check, not of the netlist. The message names the fault. Severity: error.",
    },
    CodeInfo {
        code: SYN0536,
        summary: "synth.check proved registers that the netlist lacks to hold their reset value",
        explanation: "`synth.check` with `equiv.resets` set found registers of the frozen Word IR that the netlist lacks and that pass the base of the prover (a listed reset port at its active level, for a synchronous reset the top clock and a step-0 cone that step 0 overrides; the claimed value is the reset value). They were proved to hold that value with the shared prover of `synth.seq_constprop` (SAT within `sat.inproc_conflicts` conflicts a query, Houdini rounds), replaced by their constant on the Word IR side and the constants propagated across the modules with the checked propagation; the comparison then runs as before. The message names the module, the number of register bits and the Houdini rounds of the run; the payload has the same. One note for each module with such registers. A register that is not proved stays `SYN0530`. Severity: note.",
    },
    CodeInfo {
        code: SYN0538,
        summary: "the copies of a gate in a cover are not valid",
        explanation: "A cover may hold several copies of the gate of a literal, each with its own readers. The copies of a root must be numbered 0, 1, 2 and so on with no number twice, and a gate that lists the copy each of its inputs reads (`input_copies`) must list one for every input. One of these does not hold, so the writer cannot tell which net a pin reads. This is a fault of the caller. The message names the module, the gate and the literal. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0601,
        summary: "register bits that nothing reads were removed",
        explanation: "The stage `dce` removed flops, latches and clock gates of a module that no output port bit, instance input, cell input or tri-state port node reads, directly or through other unread registers, together with the AND and XOR gates that fed only them. The message names the module and gives the number of register bits and of gates; the payload has the same counts. One note for each module that lost a register bit. Severity: note.",
    },
    CodeInfo {
        code: SYN0602,
        summary: "the design has no Bit IR to remove unread registers from",
        explanation: "The stage `dce` reads the Bit IR of the design, and the design holds none. Run the stage `lower` first. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0603,
        summary: "the nodes a pass removed cannot be removed from the input together",
        explanation: "The self-check of a pass that removes nodes from the Bit IR (the stage `dce`) pairs the input and the result by node ID. The nodes that are live in the input and dead in the result must be removable together from a copy of the input, and a live row outside the set still reads one of them (or the set has a node that cannot be removed, such as an input or a cell output). The result would change what a remaining cut point reads. The message names the node. The pass is a bug and the design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0604,
        summary: "a pass that removes nodes changed the number of nodes",
        explanation: "The self-check of a pass that removes nodes from the Bit IR pairs the input and the result by node ID, and the two have a different number of nodes, so they cannot be paired. A pass of this kind only marks nodes dead and never adds a row. The message gives both numbers. The pass is a bug and the design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0605,
        summary: "a pass that removes nodes made a dead node live again",
        explanation: "The self-check of a pass that removes nodes from the Bit IR pairs the input and the result by node ID, and a node that is dead in the input is live in the result. A pass of this kind only kills nodes. The message names the node. The pass is a bug and the design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0606,
        summary: "a pass that removes nodes changed more than which nodes are live",
        explanation: "The self-check of a pass that removes nodes from the Bit IR (the stage `dce`) connects to 0 the instance inputs and output port bits that read a removed node, kills the removed nodes in a copy of the input and compares the copy with the result row for row, and they differ: the pass changed something besides which nodes are live and which dead pins read 0. The pass is a bug and the design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0607,
        summary: "a pass that removes nodes removed one that the instance tree reads",
        explanation: "The self-check of a pass that removes nodes from the Bit IR (the stage `dce`) runs the walk across the instance tree again on the input (outputs of the tops and cell pins are read, an instance input only when the callee reads it, an output bit of a callee only when an instance output of it is read) and a node the pass removed is not unread in it. The pass is a bug and the design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0608,
        summary: "register facts cannot be recorded for sign-off",
        explanation: "The stage `dce` proved register facts (registers that hold a constant, registers equal to another or to its complement) but has no golden side to name their registers on, because `synth.scorr` is off. The facts are applied as before, and the design gets no `equiv_record` entry for them, so `equiv.netlist` with `record` has no hint for the registers that were removed. The message gives the number of facts and the reason. Severity: note.",
    },
    CodeInfo {
        code: SYN0708,
        summary: "a trial knob holds more than one name",
        explanation: "The knob `synth.wire.site` is a list of at most one name, because a knob cannot hold free text. The message names the knob and the number of names. Severity: error.",
    },
    CodeInfo {
        code: SYN0709,
        summary: "a tap cell knob of the trial holds more than one name",
        explanation: "The knob `synth.wire.tap_master` or `synth.wire.tap_endcap_master` is a list of at most one name, because a knob cannot hold free text: the one tap cell, or end cap cell, of the trial floorplan. The message names the knob and the number of names. Severity: error.",
    },
    CodeInfo {
        code: SYN0902,
        summary: "registers that hold in some instances of a shared module and not in all",
        explanation: "Per module with several instances, the register bits that hold their reset value when the module is run on the pins of one instance, but not in the meet over all its instances. The fixpoint gives a shared module one value per input bit (no cloning), so these are not claimed. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN0901,
        summary: "register bits replaced by their reset constant",
        explanation: "Per module, the register bits that `synth.seq_constprop` proved to hold their reset value and replaced by that constant, and the gates that the constant propagation then folded in the module. The message names the module and both counts. Severity: note.",
    },
    CodeInfo {
        code: SYN0903,
        summary: "`equiv.resets` is empty",
        explanation: "`synth.seq_constprop` is on and `equiv.resets` lists no reset port. A register is claimed to hold its reset value only through a listed reset port at its active level, so nothing is claimed and the Bit IR is as it was. List the reset ports with their active levels in `equiv.resets`. Severity: note.",
    },
    CodeInfo {
        code: SYN0904,
        summary: "registers whose reset is not a listed reset port at its active level",
        explanation: "Per module, the register bits with an asynchronous or synchronous reset control that does not come, through instance pins and complements only, from a port of the top listed in `equiv.resets` at its active level, and not from a synchroniser flop (`SYN0909`) or through a kept boundary (`SYN0910`). The control is logic, another signal, a port at the opposite level or an unlisted port. These registers are not claimed. A register with no reset control, or with a constant one, is not counted. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN0905,
        summary: "synchronous-reset registers whose clock is not the top clock port",
        explanation: "Per module, the register bits whose reset is a listed reset port at its active level on the synchronous control only, and whose clock is not the clock port of `equiv.clock` through instance pins and complements (a gated, divided or other clock, or no `equiv.clock`). A synchronous reset acts at an edge of the clock it is read on; only the top clock port is known to tick during the reset phase, so these registers are not claimed. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN0906,
        summary: "synchronous-reset registers whose step-0 cone is not safe",
        explanation: "Per module, the register bits with a synchronous reset on a listed port and the top clock whose value at step 0 (before the first edge, when the reset has not acted yet) reaches, through gates, something that step 0 does not override: a flop that no listed reset resets in step 0, the asynchronous control or the clock of a flop, a latch, a clock gate, a cell or black-box input, a tri-state node, an input pin of a kept module, or, followed through the instance tree in every instance, any of those in a parent that reads it through an instance output or in a child that reads it through an input bit. Making the register constant would change that value at step 0, so it is not claimed. Reaching a flop that a listed reset overrides (on its data, enable or synchronous control) or an output port is safe. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN0907,
        summary: "latches that hold one value",
        explanation: "Per module, the latches whose data input is a constant after the in-module fixpoint, so the latch can only hold that constant or its unknown start. A latch has no reset, so it is not claimed and stays unknown in the fixpoint. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN0908,
        summary: "clock gates that hold one value",
        explanation: "Per module, the clock gates whose clock is a constant, or whose enable and test enable are both constant 0, after the in-module fixpoint: the gated clock holds one value. A clock gate is not claimed and stays unknown in the fixpoint. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN0909,
        summary: "registers whose reset comes from a synchroniser flop",
        explanation: "Per module, the register bits whose reset control is the output of a register that, through registers only (at most 8 deep), takes a listed reset port as its data or as its own reset control: a reset synchroniser. The control is a register output, not the port, so these registers are not claimed. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN0910,
        summary: "registers whose reset enters through a kept boundary",
        explanation: "Per module, the register bits whose reset control comes through the input pins of a module kept as a boundary in some instance: a block (`design.block`). No reset fact crosses the ports of a boundary, so these registers are not claimed. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN0911,
        summary: "an `equiv.resets` name that the top does not have",
        explanation: "`equiv.resets` names a port that no uninstantiated module of the Bit IR has as an input. No register is claimed from that entry. The message names the port and the tops. Severity: warning.",
    },
    CodeInfo {
        code: SYN0915,
        summary: "the round bound of the fixpoint across modules was reached",
        explanation: "The rounds across modules (Jacobi, one run of each module whose ports changed) are bounded by 2 times the delivered port bits plus 1, because a port value goes down at most twice (unset, constant, x). Reaching the bound with port values still changing is a fault of the pass, not of the design. The pass fails and the Bit IR is as it was. The message names the bound and the port bits. Severity: error.",
    },
    CodeInfo {
        code: SYN0912,
        summary: "the prover refutes a claim or hypothesis of the hold constants",
        explanation: "`synth.seq_constprop` found a claim (a register that only holds its reset value) or a hypothesis (a constant port bit) that the prover refutes: the register fails the reset rules read again from the Bit IR (no reset, a reset that is not a listed port at its active level, a synchronous reset off the top clock or with an unsafe step-0 cone, or a different reset value), the exact next-state function of the register is not its reset value although every claim and hypothesis is assumed, an output bit is not the hypothesised constant, or an instance drives an input bit with something else. The ternary fixpoint is sound by construction, so this is a fault of the pass. The message names the module and the item. The Bit IR is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SYN0913,
        summary: "claims or hypotheses dropped as undecided within the SAT budget",
        explanation: "Per module, the claims and hypotheses whose proof the solver did not finish within `sat.inproc_conflicts` conflicts, and the claims that depended on them. They are dropped, the fixpoint runs again without them, and the rest is proved again; the registers stay as they are. The message names the module, the dropped items and the dependents. Severity: note.",
    },
    CodeInfo {
        code: SYN0914,
        summary: "the hold constants differ from the input with the proven claims substituted",
        explanation: "The self-check of `synth.seq_constprop` proved the final claims again on the input with the same budget per query and rebuilt the result as the input with every proven register replaced by its constant followed by the checked constant propagation. A claim is not proved again, or the result is not the rebuilt Bit IR. The message names the module and the difference. The Bit IR is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SYN0916,
        summary: "the `equiv.clock` port that the top does not have",
        explanation: "`equiv.clock` names a port that no uninstantiated module of the Bit IR has as an input. No register with a synchronous reset is claimed. The message names the port and the tops. Severity: warning.",
    },
    CodeInfo {
        code: SYN0546,
        summary: "a role of an arithmetic region has no net after the mapping",
        explanation: "The stage `map` asks the cover for every signal of a role of an arithmetic region, in the polarity its readers use, and sets the nets of the roles as the boundary of the region. A signal that is not a constant has neither its net nor the net of its complement in the literal table of the mapping, so the region cannot name it. This is a fault of the mapping, not of the design. The message names the role and the region. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0547,
        summary: "a boundary buffer names a scope its module does not have",
        explanation: "The stage `map` writes one row of the hierarchy record for each boundary buffer that a constraint named, on the scope of the buffer in the scope tree of its module. A buffer of the Bit IR names a scope number that the tree of the module does not have, so no row can be written and the timer would not find the pin. This is a fault of the Bit IR, not of the design. The message names the buffer, the module and the scope. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN0549,
        summary: "the area cover took no tied form because the design has no recorded room for them",
        explanation: "With `map.tied_pins` at `relaxed` or `room`, the area cover of the stage `map` puts one signal on two inputs of a cell only in a design with room, and the room is the one that the pass `relax_area` of the stage `logic_opt` recorded from its trial map: the worst slack against `logic_opt.relax_area_margin` (`relaxed`) or against `logic_opt.relax_area_regions_margin` (`room`) of the longest clock period. This design has less than the value of the knob asks for, or has no record because the pass made no trial map (the pass is off or not in the pipeline, it had nothing to apply, the constraints have no clock or the timer has no endpoint), so the cover is the one of `map.tied_pins = off`. The message says which. `map.tied_pins = on` takes the forms whatever the room. Severity: note.",
    },
    CodeInfo {
        code: SYN0548,
        summary: "the exact passes of the area cover ended at their bound while they still gained",
        explanation: "The area cover of the stage `map` runs exact local area passes after its area-flow pass. The passes of a module end at the first one that does not lower the area of its cover, and after at most `map.exact_passes` passes. In the modules that the message counts, the last pass allowed still lowered the area, so the bound ended the passes and one more might gain. The netlist is correct and is the cover after the last pass. Raise `map.exact_passes` to let the passes go on; the cost of a pass is one visit of every node of the module. Severity: note.",
    },
    CodeInfo {
        code: SYN0918,
        summary: "an arithmetic region lost the roles of outputs that nothing reads",
        explanation: "A pass removed the node of a sum bit or of the carry-out of an arithmetic region because nothing reads it. The region stays an adder with fewer outputs and loses the roles of those outputs. The message names the region and the number of roles. A region that loses its last output is dissolved instead (`DB0016`). Severity: note.",
    },
    CodeInfo {
        code: SYN0921,
        summary: "an array region lost the roles of signals that nothing reads",
        explanation: "A pass removed the node of a row select (`Row`) or of a data bit (`RData`) of an array region because nothing reads it: a row whose data is constant has no gate that reads its select, and an unused bit has no reader. The region stays the read of a memory with fewer rows or bits and loses those roles. The message names the region and the number of roles. A region that loses its last data bit is dissolved instead (`DB0016`). Severity: note.",
    },
    CodeInfo {
        code: SYN0923,
        summary: "an arithmetic region lost the roles of operand bits that nothing reads",
        explanation: "A pass removed the node of an operand bit or of the carry-in of an arithmetic region because nothing reads it: only outputs that nothing reads needed it, as the top bits of a product wider than the bits the design keeps. The region stays an adder of the operand bits left and loses the roles of those bits. The message names the region and the number of roles. Severity: note.",
    },
    CodeInfo {
        code: SYN0924,
        summary: "a command of the logic optimisation dropped the roles of an arithmetic region at its commit",
        explanation: "A command of the logic optimisation (`balance`, `rewrite`, `refactor`, `resub`, `fraig` or `dc2`) ended a replacement chain at a gate that the session made and then deleted, so the node that held a role of an arithmetic region has no row after the commit. The roles that were on it are dropped with it and the region stays with the roles left; a region left with no output or with a lost operand is dissolved at the end of the run (`DB0016`). The roles of rows that nothing reads are taken out by the prune before the compaction and are noted by `SYN0918`, `SYN0921` and `SYN0923`, not by this code. The message names the module and the number of roles. Severity: note.",
    },
    CodeInfo {
        code: SYN0925,
        summary: "the port of a command of the logic optimisation refused the stored body of a module",
        explanation: "A pass of the script (`balance`, `rewrite`, `refactor`, `resub`, `fraig` or `dc2`) opens a session on the stored body of a module and runs the port of one command on it. The port returned an error: a command whose options are outside the ranges it accepts (`resub` with `-K` below 4, for example), a network that a pass refuses, or a network too large for the simulation graph of the sweep. The message names the command, the module and the cause. A cancelled job or an exhausted work budget is not wrapped: its own code (`KRN0002` or `KRN0003`) comes through. The Bit IR is as it was before the command. Severity: error.",
    },
    CodeInfo {
        code: SYN0926,
        summary: "the pass expand_xor dropped the roles of an arithmetic region at its commit",
        explanation: "The pass `expand_xor` replaces each XOR row by three AND rows and moves the role references of the row to the result. A role whose node the session made and then deleted has no row after the commit, so the role is dropped with it and the region stays with the roles left; a region left with no output or with a lost operand is dissolved at the end of the run (`DB0016`). The message names the module and the number of roles. Severity: note.",
    },
    CodeInfo {
        code: SYN0927,
        summary: "the parallel sweep of the logic optimisation stopped with pairs pending and none ready",
        explanation: "The command `fraig` of the pass `logic_command` calls the pairs of nodes that are ready: a pair is ready when no pair that is still to be called lies in the cones of its two nodes. The sweep found pairs still to be called and none of them ready, which cannot happen on a correct sweep, so it stopped and made no change to the Bit IR. This is a fault of the sweep and not of the design or of the options. The message names the command, the module and the number of pairs. Severity: error.",
    },
    CodeInfo {
        code: SYN0930,
        summary: "what the pass late_cofactor did in a module",
        explanation: "The pass `late_cofactor` of the stage `logic_opt` (knob `logic_opt.late_cofactor`) maps the Bit IR once in a trial, times it with the step model and takes as roots the AND gates that a register, a port or a cell reads, that the passes of the stage may change and whose net misses its required time by at least `logic_opt.late_cofactor_min_miss` gate units; a module with no root gets no such note. The arrivals are the unit levels of the Bit IR, or with `logic_opt.late_cofactor_unit_levels` off the arrivals of the trial map in gate units. Each root is cofactored on the late signal that gives it the earliest arrival: the root becomes a select on that signal between the two cofactors. The trials are ranked by their gain (the arrival gain, at most the negative slack) per gate made and committed until the budget of gates of the module is used. The message names the module and has the latest arrival of a root before and after in gate units, the roots, the trials with a gain, the worst slack of a root in fs, the roots replaced, the rounds, the gain in fs, the gates made, the roots left for the budget, the roots whose commit did not keep the gain, the roots left because the readers of their select signal took the gain below the least gain (counted in each round that tried them, with the most readers of the select signal of a replaced root, counted before the old cone of the root goes) and the windows over the bound. Severity: note.",
    },
    CodeInfo {
        code: SYN0931,
        summary: "the pass late_cofactor made no change: no root misses its required time by the least miss",
        explanation: "The pass `late_cofactor` of the stage `logic_opt` found no node that a register, a port or a cell reads whose net misses its required time in the trial map by at least `logic_opt.late_cofactor_min_miss` gate units: the design meets its constraints in the step model or is within that reach of them, or it has no clock or no constraint that gives a required time. The pass made no gate and left the Bit IR as it was. Severity: note.",
    },
    CodeInfo {
        code: SYN0932,
        summary: "the pass late_cofactor could not open the scratch session of a trial",
        explanation: "The pass `late_cofactor` of the stage `logic_opt` copies the cone of each root into a scratch session of its own to try the select there. The copy of one cone did not open as a strashed job, which cannot happen on a correct copy, so the pass stopped and the stage left the design as it was. This is a fault of the pass and not of the design or of the options. The message names the module, the output slot of the root and the step that failed. Severity: error.",
    },
    CodeInfo {
        code: SYN0933,
        summary: "the pass late_cofactor made no change: the step model has no gate delay",
        explanation: "The pass `late_cofactor` of the stage `logic_opt` reads the arrivals of the trial map in gate units: one unit is the delay of the smallest usable 2-input AND cell of the library (else the inverter) at the reference load of the step model. The step model gives no delay for that cell, so the pass has no unit, made no gate and left the Bit IR as it was. Severity: note.",
    },
    CodeInfo {
        code: SYN0934,
        summary: "the pass relax_area made no change: the worst slack of the trial map is below the margin",
        explanation: "The pass `relax_area` maps the Bit IR once in a trial and applies the area forms only when the worst slack of the trial is at least `logic_opt.relax_area_margin` of the clock period (the longest period of the clocks of the constraints). The trial has a smaller worst slack and no adder region ended by the slack at its own results (`SYN0947`), so the Bit IR is as the default pipeline left it. The message gives the worst slack, the slack it asked for and the period. Severity: note.",
    },
    CodeInfo {
        code: SYN0935,
        summary: "the pass relax_area applied the area forms",
        explanation: "The worst slack of the trial map met the margin, so the pass `relax_area` ended the adder regions with an operand that is all constant and ran the script of the logic optimisation once more with the don't-care step of `fx` on. The message gives the worst slack of the trial and the clock period, the number of regions that ended and the AND rows before and after. Severity: note.",
    },
    CodeInfo {
        code: SYN0937,
        summary: "the pass relax_area made no change: the trial map has no timed endpoint",
        explanation: "The timer of the trial map of the pass `relax_area` has no timed endpoint, because the constraints time no endpoint of the design, so there is no slack to give away and the pass makes no change. Severity: note.",
    },
    CodeInfo {
        code: SYN0938,
        summary: "the pass relax_area made no change: the constraints have no clock",
        explanation: "The margin of the pass `relax_area` is a share of the clock period, and the constraints of the design have no clock to take the period from, so the pass makes no change. The pass looks for the clock in the constraints before the trial map, so a design with no clock pays for no trial. Severity: note.",
    },
    CodeInfo {
        code: SYN0939,
        summary: "the pass relax_area made no change and ran no trial map: nothing to apply",
        explanation: "The area forms of the pass `relax_area` are two changes: the adder and carry regions with an operand that is all constant end, and the script runs once more with the don't-care step of `fx` on. The design has no region that the rule ends, and every `fx` of the script has the don't-care step on already (`logic_opt.fx_dc` or the option `dc` of the entry), so the pass has nothing to apply and runs no trial map. Severity: note.",
    },
    CodeInfo {
        code: SYN0940,
        summary: "the pipeline of the stage logic_opt names relax_area before its last entry",
        explanation: "The pass `relax_area` runs the entries before it once more, and the entries it ran are numbered by their place among those of their name, so it must be the last entry of the pipeline of the stage `logic_opt`. The pipeline names an entry after it. Move `relax_area` to the end or take it out. Severity: error.",
    },
    CodeInfo {
        code: SYN0941,
        summary: "the pass relax_area has no fx in its script: the don't-care step has nowhere to run",
        explanation: "The pass `relax_area` runs the entries before it once more with the don't-care step of `fx` on, and none of those entries is `fx`, so the second run has no don't-care step. The adder regions with a constant operand still end and the script still runs. Severity: note.",
    },
    CodeInfo {
        code: SYN0942,
        summary: "the pass late_cofactor made no change: no node that misses is a gate it may rebuild",
        explanation: "The pass `late_cofactor` of the stage `logic_opt` found nodes whose net misses its required time in the trial map by at least `logic_opt.late_cofactor_min_miss` gate units, and none of them is a root it may cofactor. A root is an AND gate that a register, a port or a cell reads and that the passes of the stage may change: a gate of an arithmetic region or of an array region, a multiplexer shape that `logic_opt.keep_mux` keeps, an XOR gate and a cut point (an input, a register or a cell output) stay as they are. The pass made no gate and left the logic as it was. The message has the number of nodes that miss. Severity: note.",
    },
    CodeInfo {
        code: SYN0945,
        summary: "the pass late_cofactor made no change: the trial map misses by less than the margin",
        explanation: "The pass `late_cofactor` of the stage `logic_opt` acts only when the worst slack of its trial map is below minus `logic_opt.late_cofactor_margin` of the longest clock period. A design that misses by less is within reach of the steps after the map, and the selects of the pass would cost area and run time there for no gain. The pass made no gate and left the Bit IR as it was. The message has the worst slack, the slack the gate asks for and the period. Set the knob to 0 to let the pass act on any miss. Severity: note.",
    },
    CodeInfo {
        code: SYN0946,
        summary: "the pass late_cofactor ran without its margin gate: no clock period",
        explanation: "The margin gate of the pass `late_cofactor` is a share of the longest clock period (`logic_opt.late_cofactor_margin`). The trial map has a negative slack and the constraints have no clock with a period, so there is no period to take the share from: the gate does not apply and the pass acts on every root that misses by the least miss. Severity: note.",
    },
    CodeInfo {
        code: SYN0947,
        summary: "the pass relax_area ended adder regions by the slack at their own results",
        explanation: "The worst slack of the trial map of the pass `relax_area` is below `logic_opt.relax_area_margin` of the longest clock period, so the design as a whole has no room for the area forms. The worst slack is at least `logic_opt.relax_area_regions_margin` of that period, and some adder or carry regions with an operand that is all constant have the margin at their own results (their sum bits and carry-out) in the same trial. With `logic_opt.relax_area_regions` on, those regions end and the script runs once more; the regions without the margin stay regions, and the don't-care step of `fx` stays as the first run had it, because it works on the whole body. The message has the regions ended and the regions of the rule, the worst slack, the slack asked for, the period and the AND rows before and after. Severity: note.",
    },
    CodeInfo {
        code: SYN0948,
        summary: "`equiv.reset_steps` is 0",
        explanation: "`synth.seq_constprop` is on, `equiv.resets` lists reset ports and `equiv.reset_steps` is 0: the run has no reset phase, so no reset is ever forced and every register starts at any value. No register is claimed to hold its reset value, the Bit IR is as it was, and `synth.check` does not look for such registers. With a claim here the sign-off, which reads the same knob, could not decide the outputs that the register reaches. Severity: note.",
    },
    CodeInfo {
        code: SYN1401,
        summary: "a rebuilt adder region differs from the region it replaces",
        explanation: "The stage `datapath` builds the chosen architecture of an adder region into the Bit IR and compares it with the region it replaces: the sum and carry-out literals of both are simulated on patterns over the operand role nodes (all zeros, all ones, full propagate with and without the carry-in, a carry generated or killed at each bit, and random patterns). An output that differs there is compared again with the logic that drives the operands, down to the inputs and registers of the module, because the region may have been simplified for operand values that never occur; the error is a difference that this comparison proves and replays. It is a fault of the builder or of the splice. The message names the architecture, the region and the first output that differs. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1402,
        summary: "adder regions left as lowered by the stage `datapath`",
        explanation: "The stage `datapath` chooses the architecture only of the adder regions whose boundary is intact: every gate of the region reads gates of the region, operand role nodes or constants, and the logic outside reads only its sum and carry-out role nodes. The message counts the regions left as they are by reason: no gates, operands that are not two runs of bits, outputs that are constant or shared, a gate that reads outside, an inner gate that is read from outside, an operand that is a gate of the region. Severity: note.",
    },
    CodeInfo {
        code: SYN1403,
        summary: "the stage `datapath` finds no Bit IR",
        explanation: "The stage `datapath` works on the Bit IR that the stage `lower` makes. The design has none. The design is as it was. Run the stage `lower` first. Severity: error.",
    },
    CodeInfo {
        code: SYN1404,
        summary: "the stage `datapath` finds no library set",
        explanation: "The stage `datapath` maps and times the design and each candidate adder against the loaded libraries. The design has none. The design is as it was. Run `lib.load` first. Severity: error.",
    },
    CodeInfo {
        code: SYN1405,
        summary: "a candidate adder of the stage `datapath` has a constant output",
        explanation: "The candidate that the stage `datapath` rebuilds a region as makes a result bit that is a constant or an operand, where the region it replaces has a gate. The ranking leaves out such a candidate, so a rebuild that reaches this is a fault of the builder. The message names the architecture and the region. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1406,
        summary: "the library has no inverter to drive the candidate adders",
        explanation: "The stage `datapath` ranks each candidate adder alone with its operands behind the smallest inverter of the usable library, as a driver, and takes the load of an unloaded result from that inverter. The usable library has no inverter. Check `synth.dont_use`. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1407,
        summary: "a datapath region record holds an architecture code that no adder has",
        explanation: "The record of an adder region stores the architecture it was built as. The stage `datapath` found a code that no adder architecture of the catalogue has, in a checkpoint or a record made by another build. The message names the region and the code. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1408,
        summary: "an entry of `datapath.force` or `datapath.exclude` has a bad form",
        explanation: "An entry of `datapath.force` is `<region>=<architecture>` and an entry of `datapath.exclude` is `<region>`, where the region is the name of its datapath region record (module path and region name, as the `region` field of the stage `datapath` report spells it). The message names the entry. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1409,
        summary: "an entry of `datapath.force` or `datapath.exclude` names no adder region",
        explanation: "The region of the entry is no adder region of the Bit IR. The message names the entry and gives the adder regions of the design. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1410,
        summary: "an entry of `datapath.force` names an architecture the region cannot take",
        explanation: "The architecture of the entry is not in the catalogue of prefix adders over the live positions of the region (names as the stage `datapath` reports them, such as `brent_kung`, `sklansky`, `kogge_stone`, `tax_l1_f0` or `sparse4`). The message names the entry and gives the catalogue. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1411,
        summary: "an entry of `datapath.force` or `datapath.exclude` names a region that is left as lowered",
        explanation: "The region is an adder region, but its boundary is not intact (`SYN1402`), so the stage `datapath` does not choose its architecture and cannot force it. The message names the entry and the reason. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1412,
        summary: "a region is named twice by `datapath.force` and `datapath.exclude`",
        explanation: "A region has one control: it is forced to one architecture, or excluded, once. The message names the region. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1413,
        summary: "the architecture `profile` without its graph",
        explanation: "The architecture `profile` of an adder is a prefix graph built for the arrival times of its operands, which the width alone does not give. An adder was to be built as `profile` and no graph came with it. This is a fault of the caller, not of the design: nothing is built in its place. Report it with the design and the step knobs. Severity: error.",
    },
    CodeInfo {
        code: SYN1414,
        summary: "the check of a rebuilt adder region was not decided",
        explanation: "The stage `datapath` compares each rebuilt adder region with the region it replaces (`SYN1401`). The two differ for some value of the operands, and the solver did not decide within `sat.inproc_conflicts` whether the logic that drives the operands can give such a value. The result stays, and `synth.check` compares the netlist with the design. The message gives the number of outputs that are not decided and the first one. The limit is a count of conflicts, never time. Severity: warning.",
    },
    CodeInfo {
        code: SYN1415,
        summary: "a counter tree rebuilt from arrival times differs from the region it replaces",
        explanation: "The pass `tree_arrival` of the stage `datapath` builds the counter tree of a sum region again from the arrival times of its bits, closes it with the adder of the table and compares the result with the region it replaces: the sum literals of both are simulated on patterns over the operand role nodes (all zeros, all ones and random patterns), and an output that differs there is compared again with the logic that drives the operands, down to the inputs and registers of the module. The error is a difference that this comparison proves and replays, or a plan that cannot be built from the bits of the region. It is a fault of the builder, the plan or the splice. The message names the region and the first output that differs. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1416,
        summary: "the check of a counter tree rebuilt from arrival times was not decided",
        explanation: "The pass `tree_arrival` compares each sum region it rebuilds with the region it replaces (`SYN1415`). The two differ for some value of the operands, and the solver did not decide within `sat.inproc_conflicts` whether the logic that drives the operands can give such a value. The result stays, and `synth.check` compares the netlist with the design. The message gives the number of outputs that are not decided and the first one. The limit is a count of conflicts, never time. Severity: warning.",
    },
    CodeInfo {
        code: SYN1417,
        summary: "sum regions left as lowered by the pass `tree_arrival`",
        explanation: "The pass `tree_arrival` rebuilds the counter tree only of a sum region whose record names its addends, that holds one final adder region, whose operand roles hold every bit the record names and whose boundary is intact (the rule of the adder regions, `SYN1402`, over the region and its final adder). A region whose sum bit is an operand or a constant that the rebuilt tree would give as another signal is left too. The message counts the regions left as they are by reason. Severity: note.",
    },
    CodeInfo {
        code: SYN1418,
        summary: "the pass `tree_arrival` times a counter as the gates it is built of",
        explanation: "The pass `tree_arrival` plans a counter tree with the delay from each input pin to the sum and the carry of the smallest full adder and half adder cells of the library, read at the gain of the cover; an output that is the complement of the sum or the carry counts, since the cover absorbs or adds the inverter. The usable library has no such cell with an arc from every input for the full adder, the half adder or both, so the plan times that counter as the gates the pass builds it of, with the arcs of the smallest two-input XOR, AND and OR cells at the same gain: the sum two XOR deep from the slow pins and one from the fast pin, the carry an XOR, an AND and an OR deep from the slow pins and an AND and an OR from the fast pin. The times stay in one unit, so the plan is not changed in kind. The message names the counters and the gate delays. Severity: note.",
    },
    CodeInfo {
        code: SYN1419,
        summary: "the pass `tree_arrival` has no model in time and plans no tree",
        explanation: "The pass `tree_arrival` times its counters and partial products with the arcs of the two-input XOR, AND and OR cells of the library (and of its full adder and half adder cells where it has them), at the gain of the cover. The usable library has no cell of one of those functions (or of their class with complemented pins) with a timed arc, so no plan can be made in time, and a plan in units that are not time is never made. Every sum region keeps the counter tree of the lowering. The message gives the number of sum regions. Severity: note.",
    },
    CodeInfo {
        code: SYN1002,
        summary: "the design has no single top module to inline into",
        explanation: "The stage `lower` copies every instance into the one top module of the design (`elaborate` records the tops). The design has none or several, so there is no one body to make. The message gives the number of tops and names the `top` parameter of `elaborate`. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1004,
        summary: "a module of the tree has a tri-state port",
        explanation: "The copy of the stage `lower` has no tri-state ports: a tri-state port of the top or of a module below it would be dropped with its driver. The message names the module and the port. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1005,
        summary: "pin counts do not match in an inlined instance or cell",
        explanation: "An instance has other input pins than the input ports of its module, or a signal reads an output pin that its instance or cell does not have. The copy would bind the missing pin to a constant, so the stage `lower` refuses. The message names the instance, the module and the counts. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1006,
        summary: "an inlined signal has no binding",
        explanation: "An input node that no port of its module binds, or a node that the copy has not made when a reader needs it. The copy would read it as the constant 0, so the stage `lower` refuses. The message names the module and the node. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1007,
        summary: "two inlined elements get the same flat name",
        explanation: "The name of a register or of a fixed cell in the copy is the instance path, a `/` and its name in its module. Two elements get the same name, for example a name of the top that holds a `/` that equals a path. The name of an element below the top that holds a `/` is `SYN1013`. The message names the element and its module. Rename one of them. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1008,
        summary: "a cell has no outputs",
        explanation: "A cell of a module of the tree has no output nodes. The stage `lower` refuses it. The message names the cell and the module. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1009,
        summary: "a loop through logic that no instance breaks",
        explanation: "The copy found a loop through gates and cells that no instance breaks, so no order of the copy exists. An output of a fixed cell reads the inputs of its functions and unclocked arcs (bidirectional pins cut instance self-paths), all inputs when the view has no arc data other than `NoArcs` (`SYN1012`), and cuts uncharacterized outputs with no timing arcs (`NoArcs`, warned as `BIT0128`). The message of a loop inside one module names the node, the module and the nodes of the loop in order, each reading the next. The message of a loop across the ports of instances names the first cell on it with its instance path, and the nodes of the loop in order, each as an instance path and a node or a cell output. At most eight nodes are listed. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1011,
        summary: "the flat copy cannot keep a wire",
        explanation: "A module of the tree has a wire that the copy cannot keep: the output of an instance of a module drives it (the driver would be the logic of the callee, not a cell), or a member of it has no copy. The copy keeps the wires of the tree as the wires of the one module, merged through the `inout` ports of the modules between. The message names the module and the wire. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1012,
        summary: "a fixed cell has an output that reads every input in the loop checks",
        explanation: "The loop checks of the flat copy evaluate each output pin of a fixed cell from its library view, following `sc-equiv-net` on functions and clocked-only views (or stricter on async controls and unclocked arcs), except that an output with neither a function nor timing arcs (`NoArcs`) cuts definite checks and raises warning `BIT0128` if a cycle crosses it, while conservative checks (`BIT0128` and sign-off equivalence) take it as reading every input. An output with a function reads the input pins of its function, its three-state function and unclocked arcs (with bidirectional pins cut at the cell boundary); an unfunctioned output of a non-sequential view whose timing groups are all clock edges reads none; and every other output reads every input in conservative checks. This library cell has outputs that are uncharacterized or read every input in conservative checks, and the message gives the reasons that apply: the library set has no data for the cell; its view has no Liberty data; the output has no function and no timing arcs (cut in definite checks and warned as `BIT0128` if a cycle crosses it); the output has no function and timing that is not clock edges only; the output has no function in a sequential cell; its function reads the state of a latch or clock gate, which is read as transparent; or its function or an arc names a pin or state that is no input, output or bidirectional pin of the cell. A loop that runs through such a cell may be reported as `BIT0103` (or `BIT0128` for no-arc cells) although the cell breaks it. The message names the library cell and the number of cells of it in the modules of the tree. The copy goes on. Severity: note.",
    },
    CodeInfo {
        code: SYN1013,
        summary: "a name in the flat copy holds the hierarchy separator",
        explanation: "The name of an instance, or of a sequential element or a fixed cell in a module below the top, holds `/`, for example an escaped RTL identifier `a/b`. The flat copy joins instance names with `/`, so the flat name would read back as two names and could pair with another object. The copy refuses the name even when no other object has the same flat name (`SYN1007` is the case of two objects with one flat name). The message names the object, its name and the module. Rename the object in the source. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1014,
        summary: "a pin of a constraint is an `inout` port bit",
        explanation: "A hierarchy pin that a constraint names keeps its port bit as a buffer, so the constraint still has an object when the copy dissolves the scope. A pattern matched the bit of an `inout` port: no buffer can stand on a bidirectional port, so the bit is not kept and the constraint finds no pin there (the timing commands report it as `TIM0241`). The message names the pin. Severity: warning.",
    },
    CodeInfo {
        code: SYN1015,
        summary: "a constraint names pins of a hierarchy and the library has no usable buffer",
        explanation: "The copy keeps each hierarchy pin that a constraint names as the smallest usable buffer of the library (under `synth.dont_use`), chosen by its function. The library set has no usable cell that is a buffer, so no pin can be kept. Load a library with a buffer, or drop the cells of `synth.dont_use` that hold the buffers. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1016,
        summary: "a port bit that a constraint names has no binding at its occurrence",
        explanation: "The copy was asked to keep a port bit as a buffer, and the bit is no input or output of the module of its occurrence, or the occurrence is the top: no value crosses it, so the buffer has nothing to hold. The message gives the row of the port and the occurrence. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1017,
        summary: "pin queries of the constraints cannot name a pin of a dissolved scope",
        explanation: "A pin query with `-regexp`, `-filter` or `-of_objects` has no pattern that can be matched against the names of the ports before the netlist exists, so the copy keeps no pin for it: the query finds only the pins of the netlist. The message gives the number of such queries. Severity: note.",
    },
    CodeInfo {
        code: SYN1019,
        summary: "matching the pin patterns of the constraints ran over its budget",
        explanation: "The patterns of the pin queries of the stored constraints are matched against the flat text of the port bits of the scopes (`path/port`). Each step of a match takes one step from one budget, the budget of a lookup of the timer (2^30 steps and 2048 more for each node of the Bit IR). A pattern of the form `*/name` with no other wildcard takes no step. The matching spent more than the budget, so a pattern may have found fewer pins than it names, and the copy stops instead of keeping a part of them. Narrow the patterns of the pin queries, for example with the name of the scope first. The message names the number of steps. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1020,
        summary: "the buffers of the hierarchy pins were planned for a module the copy did not write",
        explanation: "The search for the pins that the constraints name finds them in the plan of each module whose content the copy writes (the top, and each boundary that has an instance of its own), and the copy puts each buffer into the plan of that module. A module with buffers had no plan to copy: the search and the copy disagree on the boundaries, and the netlist would lack the pin. The message names the module. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1021,
        summary: "the object index of the Bit IR cannot name a port bit or a boundary pin cell",
        explanation: "The lookup of the constraints before the mapping reads the ports of the top and the boundary pin cells of the Bit IR and names them as the netlist names them. A port bit has a number that no name can carry, or a boundary pin cell has a scope that the scope tree of the module does not have, or its name is not the name that its scope, port and bit give: the table of the pin cells and the module disagree, and a constraint on the pin would find nothing or another object. The message names the port or the cell. Nothing is changed. Severity: error.",
    },
    CodeInfo {
        code: SYN1101,
        summary: "register bits replaced by a constant or merged into another",
        explanation: "Per module, the flops that `synth.scorr` proved by induction to stay at one constant, or to stay equal to or the complement of another flop, and replaced by that constant or by the other flop. The message names the module, both counts, the number of candidates that the simulation found and the rounds of the induction. Severity: note.",
    },
    CodeInfo {
        code: SYN1102,
        summary: "register correspondence candidates dropped on the budget",
        explanation: "Per module, the candidates of the register correspondence that a solver call could not decide within `sat.inproc_conflicts` conflicts, or that were dropped because the rounds of the induction reached their cap. A dropped candidate is never applied; the registers stay as they were. The message names the module and the count. Severity: note.",
    },
    CodeInfo {
        code: SYN1103,
        summary: "the register correspondence result does not refine its input",
        explanation: "The self-check of `synth.scorr` proved the final set of relations again on the input and rebuilt the result from the input and the set. Either a relation is not closed under the step or does not hold at the reference point, or the result is not the input with the proved registers replaced. The pass is wrong. The Bit IR is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1104,
        summary: "registers that the netlist lacks, proved constant or merged",
        explanation: "`synth.check` took the relations that `synth.scorr` recorded (constant, equal, complement, by register name), proved them together on the golden side (the base at the end of the reset phase, then the induction with the whole set and the hold constants substituted, dropping what fails and proving the rest again) and compared the golden side with the set of the last round substituted. The message names the module and the counts; the payload gives the rows, the proved and dropped relations, the dependents (relations that failed only because another was dropped) and the rounds. Severity: note.",
    },
    CodeInfo {
        code: SYN1106,
        summary: "a recorded name is no live flop",
        explanation: "A relation that `synth.scorr` recorded names a register, or a representative, that the golden side does not have as a live flop: a latch, a clock gate, a missing name. The record does not belong to this design, or a step after the pass changed names. The message names the row and the name. Severity: error.",
    },
    CodeInfo {
        code: SYN1107,
        summary: "a recorded relation joins flops of another clock or control",
        explanation: "An equal or complement relation joins two flops that do not have the same clock literal and the same asynchronous control literal. The induction models a flop correctly only inside one such key, and the pass never merges across keys, so the record is wrong. The message names the register. Severity: error.",
    },
    CodeInfo {
        code: SYN1108,
        summary: "recorded relations lead back to themselves",
        explanation: "Following the recorded relations from a register through representatives, later and earlier runs alike, comes back to a register of the path. A set with a cycle cannot be applied. The message names a register of the cycle. Severity: error.",
    },
    CodeInfo {
        code: SYN1109,
        summary: "two recorded relations for one register",
        explanation: "The record has two rows for one golden register, in one run or in two (after the expansion of a module over its occurrences in flat mode). The pass removes a register once. The message names both rows. Severity: error.",
    },
    CodeInfo {
        code: SYN1110,
        summary: "a recorded relation does not hold at the end of the reset phase",
        explanation: "`synth.check` unrolled the golden side, as the lowering made it and before any substitution of the hold step or of a recorded relation, for `equiv.reset_steps` steps from a free state with the listed resets active, with nothing assumed, and found a run in which the recorded relation does not hold after those steps. The relations hold from that point on or not at all, so the relation is wrong. The message names the register and the steps. Severity: error.",
    },
    CodeInfo {
        code: SYN1111,
        summary: "a recorded relation is not closed under the step",
        explanation: "`synth.check` assumed the whole recorded set and the hold constants in a state and found a step after which a recorded relation does not hold, in the first round, while every row resolved, every claim of the hold step was proved and nothing was dropped. The relation is wrong. The message names the register. Severity: error.",
    },
    CodeInfo {
        code: SYN1112,
        summary: "recorded relations not decided on the budget",
        explanation: "`synth.check` could not decide a recorded relation at the reference point (the base) within `sat.inproc_conflicts` conflicts and the escalation of `check.escalation_conflicts` (the budget doubled while the allowance lasts). The relation is not refuted. It stays in the set as the pass has it, assumed and not asked in the step, and the check is no proof of it: the count joins the open results of the check. A relation that is open in the step is `SYN1122`; one that is refuted is `SYN1110` or `SYN1111`. The message names the module and the count. Severity: warning.",
    },
    CodeInfo {
        code: SYN1113,
        summary: "a recorded relation names a module the golden side does not sweep",
        explanation: "A relation that `synth.scorr` recorded names a module that is not in the golden side, that is a keep boundary (the pass never sweeps one), or that has no occurrence in the flat body. The record does not belong to this design. The message names the row and the module. Severity: error.",
    },
    CodeInfo {
        code: SYN1114,
        summary: "a module with recorded relations has no model of its flops",
        explanation: "`synth.check` cannot build the model of the flops of a module that has recorded relations (a flop without a clock literal, or a loop through logic), so its relations can be neither unrolled nor proved. The message names the module. Severity: error.",
    },
    CodeInfo {
        code: SYN1115,
        summary: "the golden side under flat synthesis is not one module",
        explanation: "The golden side of a design without blocks is copied into one module and the recorded relations are resolved there. The copy has another number of modules, so no name can be resolved. The message names the row. Severity: error.",
    },
    CodeInfo {
        code: SYN1116,
        summary: "the register correspondence of the stage `dce` has no frozen Word IR",
        explanation: "The stage `dce` runs the register correspondence (`synth.scorr`, on by default). Its base case is asked on the golden side, the frozen copy of the Word IR that `elaborate` makes, lowered again, and the design has none. Run `elaborate` first, or switch `synth.scorr` off. Severity: error.",
    },
    CodeInfo {
        code: SYN1117,
        summary: "the netlist under flat synthesis has more than one module at the check",
        explanation: "`synth.check` copies the golden side of a design without blocks into one module and compares it with the netlist. The netlist still has several modules (the netlist was not made from one module), so the modules cannot be paired and the comparison would report lost registers. The message names the module count. Lower the design (the stage `lower`) before the check. Severity: error.",
    },
    CodeInfo {
        code: SYN1119,
        summary: "the register correspondence simulation failed to allocate its buffers",
        explanation: "The base simulation of the register correspondence (`BaseSim`) could not allocate the word or state buffers required to step a module on `sc-sim` (`TryReserveError`). The message names the module and the allocator refusal. The Bit IR is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1120,
        summary: "flops whose asynchronous control reads their own output",
        explanation: "Per module, the flops of the register correspondence whose asynchronous reset or set depends on logic that reads the flop's own output, directly or through a ring of such flops (a self-clearing flop, `always_ff @(posedge clk or posedge clr)` with `clr` computed from the flop). The output of such a flop shows its reset value in the step where the control is active, and the control reads the output, so the two have no order. The pass reads the output of each flop it cuts as a free value in every step instead: every relation it proves stays sound, and only the relations that need the exact value of that output are lost. The flop itself and every other flop of the module go through the pass as before. The message names the module, the count and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1121,
        summary: "register correspondence relations not decided again by the self-check",
        explanation: "Per module, the relations that `synth.scorr` proved and applied, and that the self-check of the pass, asking every one of them once more on the input, could not decide within `sat.inproc_conflicts` conflicts. The pass proved each of them itself in its own rounds, and the self-check is a second check with another packing of the calls: an answer that the budget stops is counted and the result is kept. A relation that the self-check refutes is `SYN1103`. The message names the module, the count and the first register. Severity: warning.",
    },
    CodeInfo {
        code: SYN1122,
        summary: "recorded relations assumed by synth.check after the escalation",
        explanation: "`synth.check` could not decide a recorded relation in the step of the induction within `sat.inproc_conflicts` conflicts and the escalation of `check.escalation_conflicts` (the budget doubled while the allowance lasts). The relation is not refuted. It is assumed as the pass has it, not asked again, and the rest of the set is proved with it, so the comparison is made against the netlist and not against a register that the netlist lacks; the check is no proof of the relation, and the count joins the open results of the check. A relation that is open at the reference point is `SYN1112`; one that is refuted is `SYN1111`. The message names the module and the count. Severity: warning.",
    },
    CodeInfo {
        code: SYN1123,
        summary: "the register correspondence refinement failed to allocate its values",
        explanation: "The refinement of the classes of the register correspondence replays the models of its checks on the kernel (`sc-sim`, one step for 64 lanes of a model of the cones of the members of the classes) and could not allocate the values that this takes (a row of one word for each node of those cones). The message names the allocator refusal. The Bit IR is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1124,
        summary: "the register correspondence replay did not tell a refuted member from its class",
        explanation: "The register correspondence refutes the relation of a member of a class by a counterexample of the induction and replays that counterexample on the kernel to cut the class by the next-state values of its members. The replay under the relations of the round did not give the refuted member another value than its class has in any lane of any counterexample, so the cut would leave the same relation to be refuted again. The counterexample was missed or the replay and the encoding of the induction disagree about the next state: this is a fault of the pass, not of the design. The message names the register by its index in the module. The Bit IR is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1125,
        summary: "the register correspondence classes gave a register without a relation one",
        explanation: "Inside one fixed point of the induction of the register correspondence, a register that is the representative of its class (or has no relation) must keep none: the lists that decide which obligations are asked again after a drop are complete only under that rule, since they leave out the registers without a relation. The classes, after a cut, gave such a register a relation, so a class was merged where classes only split. This is a fault of the pass, not of the design. The message names the register by its index in the module. The Bit IR is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1201,
        summary: "register bits share new clock gates by their enable",
        explanation: "Per module, the register bits that the stage `clock_gating` put behind new clock gates: the flops that share a clock and an enable literal (and, when a synchronous reset wins over the enable, that reset) are one group, and a group of at least `synth.clock_gating.min_width` bits gets one gate. The flops keep their names and lose their enable pin or enable mux; the gate holds the enable. The message names the module, the bits, the gates and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1202,
        summary: "register bits joined the gate of an enable that their own enable implies",
        explanation: "Per module, the register bits of groups below `synth.clock_gating.min_width` that the stage `clock_gating` put behind the gate of another group because their enable implies the enable of that gate (`synth.clock_gating.implication`). Each implication was proved by SAT within `synth.clock_gating.implication_conflicts` conflicts. The flops keep their own enable, so they load only when it holds, and the gate stops their clock when its enable does not hold. The message names the module, the bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1203,
        summary: "register bits have no enable, so no gate stops their clock",
        explanation: "Per module, the flops that the stage `clock_gating` leaves as they are because their enable is absent or a constant: an absent or constant 1 enable loads on every clock edge, so a gate would never stop their clock, and a constant 0 enable never loads, so the flop stays as it is. The message names the module, the bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1204,
        summary: "register bits are in groups below the least width of a gate",
        explanation: "Per module, the flops of groups (same clock and enable) with fewer bits than `synth.clock_gating.min_width`. They get no new gate and keep their enable, even when their clock is already behind a gate. The message names the module, the bits, the least width and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1205,
        summary: "register bits stay ungated: an implication was not decided",
        explanation: "Per module, the register bits of groups below `synth.clock_gating.min_width` that stay ungated because the proof that their enable implies the enable of a gated group of the same clock was not decided within `synth.clock_gating.implication_conflicts` conflicts, and no other gated group was proved. The pass applies only what it proved. The message names the module, the bits, the conflicts and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1206,
        summary: "register bits are in groups kept apart because an equality was not decided",
        explanation: "Per module, the register bits of groups whose enable equals the enable of another group of the same clock by simulation, merging them would reach `synth.clock_gating.min_width`, but the proof of the equality was not decided within `synth.clock_gating.implication_conflicts` conflicts, so the two groups share no gate. The bits are also in the class of what became of them (they may have a gate of their own). The message names the module, the bits, the conflicts, how many of the bits have a gate and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1207,
        summary: "register bits are on a falling or inverted clock",
        explanation: "Per module, the flops whose clock reaches a root through an odd number of inversions (a complemented literal or an inverter on the path), counted from the flop to the root. A root is a module input or, with `synth.clock_gating.constraint_roots`, a clock source of the constraints, the first one met. The pass gates rising-edge flops only, with the library gate cell for rising-edge registers. The message names the module, the bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1208,
        summary: "register bits have a clock that is not traced to a module input",
        explanation: "Per module, the flops whose clock the pass cannot follow to a root through clock gates, library clock-gate cells and buffers: the clock comes from logic, a flop, an instance, a cell that passes no clock or a constant. A root is a module input or, with `synth.clock_gating.constraint_roots`, a clock source of the constraints, the first one met. The flops stay as they are. The message names the module, the bits and the first names. With `synth.clock_gating.constraint_roots` on it also says how many traces ended first at logic or a constant, the output of a register, a cell that passes no clock, or the output of an instance, and the payload field `first_stop` has the counts. Severity: note.",
    },
    CodeInfo {
        code: SYN1209,
        summary: "latch bits are not gated",
        explanation: "Per module, the latches that the stage `clock_gating` leaves alone: the pass gates flops only. The message names the module, the bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1210,
        summary: "the libraries have no usable clock-gate cell",
        explanation: "No cell of the libraries is a latch-based clock gate for rising-edge registers that `synth.dont_use` leaves usable, so the stage `clock_gating` gates no register and leaves the design as it is. Every flop and latch bit is counted in this class. The message gives the number of register bits. One note per run that has at least one register bit. Severity: note.",
    },
    CodeInfo {
        code: SYN1211,
        summary: "the clock gate result does not refine its input",
        explanation: "The self-check of the stage `clock_gating` found that the result is not the input with the recorded edits, or that a recorded edit does not keep the behaviour of a register: the enable along its new clock is not its old enable, the gate clock is not its old clock, a recorded relation does not hold, a recorded take is not a latch in clock-gate form in the input, the record cannot be applied to the input, the pass changed the Bit IR and recorded nothing, or a relation has no cone to prove (a literal outside its module, or a cone on a loop). The message names the first reason and the register or relation. This is a fault of the pass. The IR is as it was before the pass. Severity: error.",
    },
    CodeInfo {
        code: SYN1212,
        summary: "relations the clock gate pass applied were not proved again",
        explanation: "The self-check of the stage `clock_gating` proves again each equality or implication the pass recorded, on the result, with a conflict budget. The solver did not decide some of them within that budget. The pass proved them itself, so the result is kept; the message gives the module, the number of relations and the first of them. One warning per module. Severity: warning.",
    },
    CodeInfo {
        code: SYN1213,
        summary: "the design holds no Bit IR for the clock gate step",
        explanation: "The stage `clock_gating` needs the Bit IR that the stage `lower` makes, and the design holds none. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1214,
        summary: "the design holds no library set for the clock gate step",
        explanation: "The stage `clock_gating` reads the clock-gate cells of the libraries, and the design holds no library set. Run `lib.load` first. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1215,
        summary: "the clock gate step is off",
        explanation: "The knob `synth.clock_gating.enable` is off, so the stage `clock_gating` gates no register and leaves the design as it is. The output reports `enabled: false` and zero counts. Severity: note.",
    },
    CodeInfo {
        code: SYN1217,
        summary: "register bits stay ungated: the search for an implied enable ended at its limit",
        explanation: "Per module, the register bits of groups below `synth.clock_gating.min_width` that the stage `clock_gating` left ungated because it did not look at every gated group of their clock. The search for an enable that the group implies tries the parts of its own enable first, then scans the gated groups ordered by the ones in their signature, for at most 16 entries for each of `synth.clock_gating.max_candidates`; a group whose enable the simulation never makes true has no signature to search by. The search ended without a candidate that was proved. The message names the module, the bits, the limit and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1218,
        summary: "register bits are skipped by the hold search: candidates over the cap",
        explanation: "Per module, the register bits with no enable that the search for a hold condition of the stage `clock_gating` (`synth.clock_gating.hold`) did not try because the cone of their data holds more candidate nodes than `synth.clock_gating.hold_candidates`. The bits stay with no enable. The message names the module, the bits, the cap and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1219,
        summary: "register bits have no hold condition, and a query was not decided",
        explanation: "Per module, the register bits with no enable that the search for a hold condition of the stage `clock_gating` (`synth.clock_gating.hold`) found no condition for, where at least one query ended undecided within `synth.clock_gating.hold_conflicts` conflicts. A larger cap might find a condition. The bits stay with no enable. The message names the module, the bits, the conflict cap and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1220,
        summary: "register bits have no hold condition",
        explanation: "Per module, the register bits with no enable that the search for a hold condition of the stage `clock_gating` (`synth.clock_gating.hold`) found no condition for, and no query ended undecided: every candidate was refuted or filtered. The bits stay with no enable. The message names the module, the bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1221,
        summary: "nodes of the hold search stay because a reader is outside the gated bits",
        explanation: "Per module, the number of gates (a condition node with one found enable) whose constant the data rewrite of the stage `clock_gating` did not put into the data of the gated bits, because a flop, a port, an instance pin or a gate outside those data cones reads the node, or a reader has a datapath region tag. The count does not change the class of a bit. The message names the module and the number. Severity: note.",
    },
    CodeInfo {
        code: SYN1223,
        summary: "hold relations the clock gate pass applied were not proved again",
        explanation: "The self-check of the stage `clock_gating` proves again each hold relation `(!g & !r) -> d == q` that the hold search of the pass recorded (`synth.clock_gating.hold`), on the result, with a conflict budget. The solver did not decide some of them within that budget. The pass proved them itself, so the result is kept; the message gives the module, the number of relations and the first of them. One warning per module. Severity: warning.",
    },
    CodeInfo {
        code: SYN1224,
        summary: "the hold search skipped a module that has no sequential model",
        explanation: "The choice of the hold search of the stage `clock_gating` (`synth.clock_gating.hold`) counts the cycles of each proved condition on a sequential model of the module, as `scorr` does for its candidates. A module with a loop through gates only, or a literal outside it, has no such model. The search skips the module the way `scorr` does: when it has proved conditions, none is chosen, so none of its bits gets a hold enable and they stay in the class `SYN1203` (no enable), and the IR is as it was. One note per module; the message gives the module, the number of bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1225,
        summary: "the data of gated bits is not rewritten under their enable: not proved",
        explanation: "The data rewrite of the stage `clock_gating` (`synth.clock_gating.hold`) replaces the node of a hold condition by its constant in the data of the bits that got the gate of the found enable, and proves for each bit that the new data equals the old one wherever the enable holds. The solver refuted the claim or did not decide it within the budget of the pass (`synth.clock_gating.implication_conflicts`). The data of those bits stays as it was. The message names the module, the number of bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1226,
        summary: "data rewrite relations the clock gate pass applied were not proved again",
        explanation: "The self-check of the stage `clock_gating` proves again each data rewrite relation `(g & !r) -> d2 == d` that the pass recorded (`synth.clock_gating.hold`), on the result, with a conflict budget. The solver did not decide some of them within that budget. The pass proved them itself, so the result is kept; the message gives the module, the number of relations and the first of them. One warning per module. Severity: warning.",
    },
    CodeInfo {
        code: SYN1228,
        summary: "the hold function over the cut is zero",
        explanation: "The cover search of the stage `clock_gating` (`synth.clock_gating.hold_cover`) builds the function that is 1 where the data of a bit equals its flop output and the synchronous control is off, over the cut of the data cone. For the bits counted here that function is 0: over the cut there is no value of the leaves at which the flop holds, so no cover exists and the bit keeps its class from the hold search. The message names the module, the number of bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1232,
        summary: "clock sources of the constraints name no object of the Bit IR",
        explanation: "`create_clock` or `create_generated_clock` of the stage `clock_gating` names a port or pin that the Bit IR has no object for: a name that matches nothing, or a register or latch pin (a flop output is a node but no pin object before the mapping). Each source is named with its mode and with its file and the byte offset where its command starts (written `file@byte`: the stored constraints keep no line table). Severity: note.",
    },
    CodeInfo {
        code: SYN1233,
        summary: "clock sources need the connectivity of the netlist",
        explanation: "A clock definition is given by `-of_objects` or `-filter`, which read the nets and cells of a netlist. The Bit IR has no nets, so the stage `clock_gating` cannot resolve them before the mapping. Each source is named with its mode and with its file and the byte offset where its command starts (written `file@byte`: the stored constraints keep no line table). Severity: note.",
    },
    CodeInfo {
        code: SYN1234,
        summary: "clock sources are objects of a kind that cannot carry a clock",
        explanation: "A clock definition names a net or a cell, an object of a kind the definition does not take (the same rule as `TIM0216`). Each source is named with its mode and with its file and the byte offset where its command starts (written `file@byte`: the stored constraints keep no line table). Severity: note.",
    },
    CodeInfo {
        code: SYN1235,
        summary: "clock sources are input pins of fixed cells",
        explanation: "A clock definition names an input pin of a fixed cell (a black box or a library cell the RTL instantiates). Such a pin has no node in the Bit IR: a clock on it reaches nothing the trace follows. Each source is named with its mode and with its file and the byte offset where its command starts (written `file@byte`: the stored constraints keep no line table). Severity: note.",
    },
    CodeInfo {
        code: SYN1236,
        summary: "clock sources are in files stored after the stage lower",
        explanation: "A clock definition names a pin of a scope that the stage `lower` dissolved, in a constraint file that was stored after it, so no buffer keeps the pin (the Bit IR form of `TIM0243`). Each source is named with its mode and with its file and the byte offset where its command starts (written `file@byte`: the stored constraints keep no line table). Severity: note.",
    },
    CodeInfo {
        code: SYN1237,
        summary: "set_sense or set_clock_sense commands are not applied to the clock trace",
        explanation: "The trace of the stage `clock_gating` does not apply `set_sense` and `set_clock_sense`: their pins are mostly given by `-of_objects`, which the Bit IR cannot resolve, and they cannot make a gate wrong, since the gate takes the clock literal of the flop it gates. The message names the mode and the commands with their files and the byte where they start. Severity: note.",
    },
    CodeInfo {
        code: SYN1238,
        summary: "clock sources that the lookup of the timer could not resolve",
        explanation: "The lookup of the timer that finds the clock sources of the constraints for the stage `clock_gating` gave a diagnostic for a source (for example a pin of a scope that synthesis dissolved, an ambiguous bare name, a pin kind a clock cannot take, or a pin that a constant drives). The source is no root of the clock trace. The message names the mode and each source with the timer's code, its message, its file and the byte where its command starts (written `file@byte`); the payload field `lookup` has the code and the message of each. A broken invariant of the lookup is an error, not this note. Severity: note.",
    },
    CodeInfo {
        code: SYN1231,
        summary: "a cover edit of a clock gate record is malformed",
        explanation: "An edit of the record of the stage `clock_gating` builds the condition of a cover (an OR of cubes, each an AND of literals of one module) that has no cube, has an empty cube, or reads a node that is not in its module. The record is not the one of a run of the pass. The message names the module and the fault. The IR is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1230,
        summary: "the cover search ended at its step cap",
        explanation: "The prime selection of the cover search of the stage `clock_gating` (`synth.clock_gating.hold_cover`) is a branch and bound that stops after `synth.clock_gating.hold_cover_steps` recursion steps for one bit and one probability constraint. For the bits counted here a search stopped at the cap, so the best selection found so far was used and a smaller cover may exist. The message names the module, the number of bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1222,
        summary: "the sequential run of the hold search cannot be built",
        explanation: "The choice of the hold search of the stage `clock_gating` (`synth.clock_gating.hold`) simulates the whole module that has proved conditions on the simulation kernel. A node of a proved condition is not in the model, or the run does not fit in memory. A module with no sequential model is not this error: the search skips it (`SYN1224`). The message names the module and the reason. The IR is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1216,
        summary: "a clock gate record names a gate or an OR that it does not make",
        explanation: "An edit of the record of the stage `clock_gating` moves a flop behind a gate, gives a gate an enable, that no earlier edit of the record makes. The record is not the one of a run of the pass. The message names the element and the index. The IR is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1301,
        summary: "flops left plain because `dft.exclude` names them",
        explanation: "With `scan` on, the stage `map` of `synthesize` maps a flop to a scan cell. A pattern of `dft.exclude` matches the instance name of these flops (the name the netlist gives them, such as `q_reg[5]`, within their module), so they map as plain flops and have no multiplexer. One note per module; the message gives the module, the count and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1302,
        summary: "flops left plain because no scan cell has their function",
        explanation: "With `scan` on and `dft.no_scan_twin` set to `exclude`, a flop whose function (its asynchronous control) no scan cell of the libraries has maps as a plain flop, is not in a scan chain and has no multiplexer. One note per module; the message gives the module, the count and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1303,
        summary: "flops got a scan multiplexer because no scan cell has their function",
        explanation: "With `scan` on and `dft.no_scan_twin` set to `mux`, a flop whose function no scan cell of the libraries has maps as a plain flop with a library 2-input multiplexer (or an AND-OR cell where the libraries have none) in front of its data pin. The multiplexer is a cell named `<flop>_scanmux` whose select and second input are the constant 0, so the mapping area and timing include it; It is a kept cell: the mapping steps do not change it. One note per module; the message gives the module, the count and the first names. Severity: note.",
    },
    CodeInfo {
        code: SYN1304,
        summary: "no usable multiplexer for flops without a scan cell",
        explanation: "With `scan` on and `dft.no_scan_twin` set to `mux`, flops that no scan cell of the libraries fits need a 2-input multiplexer in front of their data pin, and the libraries have no usable cell whose output is `s ? b : a` of three inputs or `a&b | c&d` of four (an AND-OR cell, which the mapping uses with the complement of the select on its own pin). Set `dft.no_scan_twin` to `exclude` or load a library with a multiplexer. The message gives the module, the count and the first names. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1305,
        summary: "an entry of `dft.exclude` is not a valid pattern",
        explanation: "An entry of the knob `dft.exclude` is empty or ends in a lone backslash. A pattern is an instance name pattern: `*` stands for any run of characters, `?` for one character and a backslash makes the next character plain. The message names the position and the text. Severity: error.",
    },
    CodeInfo {
        code: SYN1306,
        summary: "patterns of `dft.exclude` match no flop",
        explanation: "With `scan` on, the stage `map` of `synthesize` matches each pattern of `dft.exclude` against the instance name of every flop within its module (such as `q_reg[5]`). Some patterns match no flop of any module, so they leave nothing out. The message gives the count and the patterns. One note for the design. Severity: note.",
    },
    CodeInfo {
        code: SYN1307,
        summary: "an inserted scan cell does not resolve in functional mode",
        explanation: "The design holds a scan record, so `synth.check` and the check of the stage `map` of `synthesize` read the netlist in functional mode: the scan enable, the test mode and the other test ports at their functional values. Every cell the record lists as added by the stage `scan` (multiplexers, reset fixes, the output multiplexer of a shared scan out) must reduce under those values to a constant or a wire, or drive only scan in pins and scan out ports. This cell does not: an output is read by something else. The message names the cell and the first such reader. The check does not run. Severity: error.",
    },
    CodeInfo {
        code: SYN1308,
        summary: "an inserted scan cell is gone or unreadable",
        explanation: "The scan record lists a cell that the stage `scan` added, but the design has no such instance, or the instance is not a library cell in a module the top reaches, so it cannot be resolved in functional mode. The message names the cell. The check does not run. Severity: error.",
    },
    CodeInfo {
        code: SYN1309,
        summary: "functional logic reads a port that only carries test signals",
        explanation: "With a scan record, the netlist side of the check leaves out the ports that only carry test signals (scan in, the ports punched through the hierarchy). An input of this kind carries live scan data in functional mode, so it may be read only by scan in pins, cells that the stage `scan` added and test ports of child modules. Here something else reads it, so leaving the port out would hide the dependence. The message names the port and the first reader. The check does not run. Severity: error.",
    },
    CodeInfo {
        code: SYN1310,
        summary: "a test port is held at its functional value on both sides of the check",
        explanation: "The design holds a scan record, and a port that the record holds at a functional value (the scan enable, the test mode or a held port) also exists in the frozen Word IR, for example an RTL test enable that already drives a clock gate. The check reads the port at its functional value on the netlist side and on the Word IR side, so the claim is: equal while the port is at that value. The message names each port and its value. One note for the design. Severity: note.",
    },
    CodeInfo {
        code: SYN1311,
        summary: "a clock gate has no cell with a test pin",
        explanation: "With `scan` on, the stage `map` of `synthesize` takes a clock-gate cell with a test pin, so the stage `scan` can connect the scan enable to it. The libraries have no such cell for the edge of this gate, so the gate took the cheapest cell without one and its scan enable cannot be wired (the stage `scan` fails with `DFT0009`). The message gives the number of gates, the number of usable clock-gate cells and the libraries. One note for the design. Severity: note.",
    },
    CodeInfo {
        code: SYN1501,
        summary: "the pipeline text of a pass command does not parse",
        explanation: "`pass.run` reads a pipeline written as in the `pipeline` key of a flow step, such as `word(canonicalize{decoders=false}, width_reduce)`: an anchor, then passes with optional options in braces. The text does not follow that grammar. The message gives the column of the first problem and what is wrong. Nothing runs and the input is not read. Severity: error.",
    },
    CodeInfo {
        code: SYN1502,
        summary: "the pipeline of a pass command is anchored on another IR than the one it works on",
        explanation: "A pass command takes the IR of its subject (for `pass.run`, the header of the text: `word(` for a Word IR text, `bit(` for a Bit IR text, `netlist(` for a netlist). A segment of the pipeline is anchored on another IR than the subject has at that point, so its passes work on another IR. The message names both. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1503,
        summary: "a pass of the pipeline cannot run on an IR text",
        explanation: "A generic pass command runs only the passes of the IR it works on. The pipeline names a pass that does not exist or does not run on that IR text. The message lists the passes the command runs. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1504,
        summary: "an option of a pass in the pipeline is not valid",
        explanation: "The options of a pass in a pipeline text are written as `name=value` in braces after the pass. The pass has no option of this name, or the value is of another type than the option takes (a boolean, an integer in a range, a string or a list of strings; the message names the type). The message names the pass, the column and the options the pass has. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1505,
        summary: "a pass command takes no nest in its pipeline",
        explanation: "A nest such as `modules(canonicalize)` runs its passes for each unit of the IR. The passes that a generic pass command runs already work on their units in parallel, so the command takes no nest. The message names the column and the unit. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1506,
        summary: "a pass test names a mutation that does not exist",
        explanation: "A `MUTATE:` line of a pass test names a test-only fault of a pass: `fold.<fault>` for the compare rules of `canonicalise`, `width_reduce.<rule>` for the rules of `narrow` and `facts.<rule>` for its analysis, `dce.read_register` for `remove_unread`, `insert_ties.wrong_value` and `insert_ties.skip_load` for `insert_ties`, and `ff_extract.onehot_unproved`, `ff_extract.onehot_no_assumptions` `ff_extract.onehot_total`, `ff_extract.onehot_flip_hold`, `ff_extract.onehot_flip_reset`, `ff_extract.onehot_in_place` and `ff_extract.onehot_drop_hold_bit` for the hold entries of `ff_extract`. The name is none of them. The test fails before it runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1507,
        summary: "the segments of the pipeline are not the ones the command runs",
        explanation: "A pass command runs a fixed shape of pipeline: one segment on the IR it works on and no pass that hands another IR over, or the exact segments of a pass test (`word(lower),bit(datapath)`), or one pass alone (the technology map). The pipeline has more or other segments, a pass that changes the IR in a command that runs none, or other passes than the shape names. The message names the pipeline and what the command runs. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1508,
        summary: "a pass that changes the IR is not the last of its segment",
        explanation: "A pass such as `lower` hands another IR over, so the passes after it cannot run in the same segment: they need an anchor of the IR it made, as in `word(width_reduce,lower),bit(dce)`. The pipeline puts a pass behind it in the same segment. The message names the pass. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1509,
        summary: "the constraints of a pass test do not read",
        explanation: "A pass test that reads the constraints of its `SDC:` file (`datapath`) could not read the text, and the reader gave no diagnostic of its own. The message names the file. The test fails before the pass runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1510,
        summary: "the library set of a pass test cannot be put in the database of the run",
        explanation: "A pass test or a pass command that runs on an IR text gives the library set to the database it runs in, and the database refused it. The message gives the reason. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1511,
        summary: "a block that a pass in the pipeline names is no module",
        explanation: "The option `blocks` of a pass in a pipeline text lists definition names that the pass keeps as blocks, as `design.block` does. A name of the list matches no module of the IR text, so the pass would keep nothing for it. The message names the pass, the column and the name. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: SYN1601,
        summary: "the input of a netlist pass fails the verifier",
        explanation: "A pass on the netlist was given a design that fails the netlist verifier (`SYN1605`), so the pass did not run. The verifier diagnostics are reported first. An earlier step left a bad netlist. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: SYN1602,
        summary: "the result of a netlist pass fails the verifier",
        explanation: "A pass on the netlist finished, and the design it left fails the netlist verifier (`SYN1605`). The verifier diagnostics are reported first; the payload names the pass and the number of errors. The pass is a bug. The commit of the pass is taken back. Severity: error.",
    },
    CodeInfo {
        code: SYN1603,
        summary: "the result of a netlist pass changes what a load reads",
        explanation: "The self-check paired each load of the netlist before a pass (an instance pin that is not an output, an output port) with the same load after it, by module, instance and pin name, and ran what each one reads on the same patterns: a constant, or its driver (named by module, instance, pin and master). The check is of the connectivity: it does not evaluate cell functions. A load reads another value after the pass, or the load is gone. The message names the module, the load and the first pattern; the payload holds both values. The pass is a bug. The commit of the pass is taken back. This is a check of our own work; sign-off is the external checker. Severity: error.",
    },
    CodeInfo {
        code: SYN1604,
        summary: "a netlist pass was not compared with its input",
        explanation: "The knob `run.self_check` is false, which is the default, so the netlist verifier did not run on the input and the result of the pass and the loads of the result were not compared with those of its input. Severity: note.",
    },
    CodeInfo {
        code: SYN1605,
        summary: "a pin or port is on a dead net or a net of another module",
        explanation: "The netlist verifier found an instance pin or a module port that is connected to a net that is dead or that belongs to another module than the instance or the port. The message names the pin or port and the net. The netlist is inconsistent: a command or pass left it so. Severity: error.",
    },
    CodeInfo {
        code: SYN1606,
        summary: "two loads of a netlist have one name",
        explanation: "The self-check of a netlist pass pairs the loads of the input with those of the result by module, instance and pin name (or port name and bit). Two loads of one side have the same name, for example two instances of a module with one name, so the pairing is not decided and the result cannot be compared. The message names the module and the name. The commit of the pass is taken back. Severity: error.",
    },
    CodeInfo {
        code: SYN1607,
        summary: "the commit of a netlist pass could not be taken back",
        explanation: "A pass on the netlist ran on a mark of the journal of the database. After a failed pass the mark could not take the commit back, or after a good pass the mark could not be released: the journal no longer holds the groups of the mark. This is an internal fault. For a failed pass, its message says that the rollback failed, so the database may hold the commit of that pass; for a good pass, the pass fails with this code and its commit stays. Severity: error.",
    },
    CodeInfo {
        code: SYN1701,
        summary: "the row check proved a next state of sroa or memory_map different",
        explanation: "`sroa` splits each register of array type into one register per element, and `memory_map` makes each memory a register of array type. The self-check of each builds, for each web of array values (for `memory_map`, for each memory, with the next contents of a row as the format page gives them), the cone of the next state of every row (and of every read that the pass replaced) before and after the pass, over the same free inputs: the current rows, paired by index, and every other value by its id. Both cones are mapped by the Word IR side of the equivalence checker and compared on every input by a SAT call under `sat.inproc_conflicts`; the model of the solver was replayed on the reference evaluator and the result after the pass does not refine the result before it. The message names the module, the compared value and the inputs. The result of the pass is dropped. Severity: error.",
    },
    CodeInfo {
        code: SYN1702,
        summary: "a unit of the row check was not decided",
        explanation: "The row check of `sroa` and `memory_map` proves each next state and each replaced read: a SAT sweep of the miter of the web merges what the two sides compute alike, and each bit that stays is one call on the solver of its unit under the conflict budget `sat.inproc_conflicts` (conflicts, never time). A call for a bit of the first unit named in the message did not decide within the budget, so that unit is not proved. The result stays and the count is the metric `synth.sroa.row_check.undecided` (`synth.memory_map.row_check.undecided`); the budget is not raised to avoid it. Severity: warning.",
    },
    CodeInfo {
        code: SYN1703,
        summary: "a counterexample of the row check is not confirmed",
        explanation: "The SAT call of the row check of `sroa` or `memory_map` found an input for which the two cones differ, but the reference evaluator, run on that input, gives values that agree on every care bit. The encoding of the equivalence checker and the evaluator disagree, which is an internal fault of one of them; the result of the pass is dropped. The message names the module, the value and the input. Severity: error.",
    },
    CodeInfo {
        code: SYN1704,
        summary: "the records of an expand pass do not turn its mechanical form into its output",
        explanation: "An expand pass such as `expand_array_get` builds, for each op it expands, the mechanical form of the op (a tree of selects on the low bits of the index, with a free value as padding) and its own output, and records each free value that the output refines (to a constant or to the other arm of its select). The self-check lowers both with the fill of the lowering (a free value that a select reads takes the other arm, any other free value is 0), the mechanical form with its records applied, and compares them on every value of the index and on patterns of the entries. They differ, so the output is not the mechanical form refined by its records, and a check that reads the records would accept a wrong result. The message names the module, the anchor, the index value and the entry pattern. The result of the pass is dropped. Severity: error.",
    },
    CodeInfo {
        code: SYN1705,
        summary: "the row check found a part that sroa or memory_map did not carry",
        explanation: "For each register of array type that `sroa` split, each element register has the clock, the enable, the reset kind and signal, the keep flag, the region tag and a name that the old register gives it: `sc_word::array_element_name` of its name. Each read that `sroa` rebuilt carries the anchor and the region tag of the read it replaces. For `memory_map`, the register of a memory has the name, the keep flag and the region tag of the memory, the clock of its write ports (a constant 0 with none), no enable and no reset; each read port is an `array_get` of the register at its address with its anchor and tag, and each op made for a port carries its region tag. The check compares them by structure, not by SAT, and one differs. The message names the module, the register or read and the part. The result of the pass is dropped. Severity: error.",
    },
    CodeInfo {
        code: SYN1706,
        summary: "a comparison of an expand pass with its mechanical form was not decided",
        explanation: "The self-check of an expand pass compares the mechanical form of each expanded op, with its records, with the output on every value of the index. An index of more bits than the check enumerates (the work is the values of the index times the patterns of the entries times the ops) is not decided. The result stays, and the message gives the number of ops that were not compared and the first one. The limit is a count of evaluations, never time. Severity: warning.",
    },
    CodeInfo {
        code: SYN1707,
        summary: "an op that an expand pass expands has no anchor",
        explanation: "The expand passes name each free value that they make by the anchor of the op they expand (`undef.rs`, the column `ops_anchor`), so that a record can say which free value became what. The op (an `array_get` for `expand_array_get`, a `shiftx` for `expand_shiftx`) has no anchor, so its padding could not be named and the pass leaves the design as it was. The frontend gives an anchor to every source op before the frozen copy; an op made by a pass of its own must carry one too. The message names the module and the op. Severity: error.",
    },
    CodeInfo {
        code: SYN1708,
        summary: "the array of an array_get is a source that the expansion cannot read",
        explanation: "The input of the pass `expand_array_get` is first checked against the stage after `sroa` (`WRD0140` for an op that stage does not allow). A source that stage allows can still be one that the pass cannot read: it reads the elements of the array operand of an `array_get` from `array_create` (its operands), a constant of array type (its slices) or `bitcast` of an integer (its slices), and a `bitcast` of an array value is not one of them. The stage check before the pass refuses every such source, so this is an internal fault. The elements are not known, so the design is left as it was. The message names the module, the `array_get` and the op. Severity: error.",
    },
    CodeInfo {
        code: SYN1709,
        summary: "two refinements of one free value differ",
        explanation: "An expand pass writes one record for each free value it refines, named by the anchor of the op it expands and the leaf of the free value. Two ops of one module have the same anchor, and the pass refines the same free value of both, to values that differ, so no single record can say what the free value became. Equal refinements of one key are written once. The result is dropped. The message names the module, the key and both values. Severity: error.",
    },
    CodeInfo {
        code: SYN1710,
        summary: "the name of an array register does not name its elements",
        explanation: "`sroa` names the register of element `k` of an array register of `N` elements of `W` bits by `sc_word::array_element_name` of the name of the array register. The name of the register must therefore name all `N * W` bits in the form of `bit_names`, as `mem[0:15][7:0]` does; this name does not, so no element name exists and the design is left as it was. Severity: error.",
    },
    CodeInfo {
        code: SYN1711,
        summary: "the array values of a web cannot be read element by element",
        explanation: "`sroa` reads the elements of every array value of a web in the order of their producers, from the register outputs. The array values of this web have a combinational loop, or an op of a kind that makes an array and that the pass does not read. The verifier of the Word IR refuses a loop first, so this is an internal fault. The design is left as it was. The message names the module and the op. Severity: error.",
    },
    CodeInfo {
        code: SYN1712,
        summary: "the row check could not map or compare the cone of a web",
        explanation: "The row check of `sroa` copies the cones of a web into two small Word IR modules and hands them to the Word IR side of the equivalence checker. The mapping, the verifier of its model or the miter refused the pair, which is an internal fault: the cones are legal Word IR and have one set of inputs. The message names the module and gives the refusal. The result of the pass is dropped. Severity: error.",
    },
    CodeInfo {
        code: SYN1713,
        summary: "a copy of a free value that `sroa` made for a row is not read by its row only",
        explanation: "`sroa` may give each row of an inject its own copy of a free value (`undef`), because the inject writes one row and the rows read the write data under disjoint conditions: the copies are one choice. That holds only if the source and every op that read it are gone, and each copy is reached only through the then-arm of the multiplexer of its row, whose select is `eq(i, k)` of one index `i` that is no copy and the same for all copies of the source. The row check reads this from the result before it treats the copies as the free value of their source. A source that is still live, a copy read anywhere else (as the index of the compare, by a register or by an output), a select that is not such a compare, two copies for one row or copies at different indices are each this error: the pass would give one op two choices in one step. The message names the module, the source and the reason. The result of the pass is dropped. Severity: error.",
    },
    CodeInfo {
        code: SYN1714,
        summary: "a kept module was given to the Bit target of the rewrite driver",
        explanation: "The Bit target of the rewrite driver (`BitTarget`) edits the stored body of one module: it replaces nodes by other literals and frees what they read. A kept module is a boundary of the hierarchy that the design planning treats as a unit, and its outputs and instance pins are read as roots by the removal of unread logic, so a rewrite that changes which node drives them is not one the target may make on its own. The target refuses the module before it opens a session and writes nothing. The message names the module. Pass the other modules, or take the module out of the kept set first. Severity: error.",
    },
    CodeInfo {
        code: SYN1715,
        summary: "a free value of the golden side has no record of its refinement",
        explanation: "The golden side of `synth.check` lowers the frozen Word IR. Every pass of `synthesize` that gives a free value (`undef`) a value writes a record of it (the anchor of the value and a constant, or the other arm of the one `mux` that reads it), and the golden side applies the records and lowers what is left mechanically, so it holds no free value and the comparison stays two-valued. A free value that is left with no record is not given a value by this check: it is never an extra input of the comparison and never filled in silently. The check refuses it. The message names the module and the anchor of the first free value without a record and counts the others. Run the passes that refine free values through the runner, which writes their records, or give the value a record. Severity: error.",
    },
    CodeInfo {
        code: SYN1716,
        summary: "a record of the refinement of a free value cannot be applied on the golden side",
        explanation: "A record names the free value of an anchor and says what became of it: a constant, or the other arm of the one `mux` that reads it. The golden side applies each record to the free value of that anchor in the frozen Word IR after the mechanical expansions. A record is refused when its constant has another width than the free value, or when it says the other arm and the free value is not an arm of exactly one `mux`. The message names the module, the anchor and the reason. The comparison does not run. Severity: error.",
    },
    CodeInfo {
        code: SYN1717,
        summary: "a record of the refinement of a free value names no free value of the golden side",
        explanation: "A record says what a pass did with the free value of an anchor in a module. The golden side applies each record to the free value of that anchor after the mechanical expansions of the frozen Word IR (a record that is an alias is followed to the record it names). A record that no free value of the golden side reaches is not a refinement of anything the check compares, so it is refused and not dropped: either the pass refined a value the frozen copy does not have in that form, or the record is stale. The message names the module, the anchor and the number of other such records. The comparison does not run. Severity: error.",
    },
    CodeInfo {
        code: SYN1718,
        summary: "the mechanical form of an op on the golden side differs from the op",
        explanation: "The golden side of `synth.check` takes each `array_get` and each `shiftx` apart into its mechanical form (the tree of selects, the shift) with the same builders the netlist side starts from. Because shared code is not a check of itself, each form is compared with the op as the Word IR defines it (`sc-equiv-word`, a miter over the entries and the index, the free values of the form as inputs, the op's free bits as don't-care), one solver for each op with one call for each bit under `sat.inproc_conflicts`. This error says the two differ for some input: the builders have a fault, and the golden side is not used. The message names the module, the anchor and a counterexample. Severity: error.",
    },
    CodeInfo {
        code: SYN1719,
        summary: "the solver did not decide whether a mechanical form on the golden side equals its op",
        explanation: "The comparison of a mechanical form with its op (`SYN1718`) is one solver for each op with one call for each bit under the budget `sat.inproc_conflicts`, counted in conflicts and never in time, and the budget is not raised to avoid this. The ops that it did not decide are counted. The netlist side is built by the same code as the form, so a fault in that code is in both sides and no comparison of the netlist with the golden side shows it: an op that is not decided leaves the verdict of `synth.check` open. Each is counted in the outputs that the check reports as not proved (`SYN0543`, `CHK0002`), so the result is never reported as equal; the command still ends ok, and the budget is not raised to avoid it. The message gives the count and the first module and anchor. Severity: warning.",
    },
    CodeInfo {
        code: SYN1720,
        summary: "a unit of the row check of a pass of the golden side was not decided",
        explanation: "The golden side of `synth.check` runs `memory_map` and `sroa` with their row checks always on (as in the stage `lower`, see `SYN1702`). The netlist side is built by the same code, so a fault in it is in both sides and no comparison of the netlist with the golden side shows it. A unit that the budget `sat.inproc_conflicts` did not decide therefore leaves the verdict of `synth.check` open: each is counted in the outputs that the check reports as not proved (`SYN0543`, `CHK0002`), so the result is never reported as equal. The command still ends ok, and the budget is not raised to avoid it. The message gives the count and the first unit. Severity: warning.",
    },
    CodeInfo {
        code: SYN1721,
        summary: "the golden side of csa_merge changed an op that no listed root explains",
        explanation: "The golden side of `synth.check` runs `csa_merge` on a copy of the Word IR it takes as the truth, and the pass hands over the list of roots it rewrote. Every op that differs between the copy and the result must be such a root, or an op the walk of the proof reaches from one (an op that `csa_merge` killed). This op is changed, added or killed and belongs to none, so the pass did more than it says and the golden side is not used. This is a fault of the pass, not of the design. The message names the module and the op. Severity: error.",
    },
    CodeInfo {
        code: SYN1722,
        summary: "a root of csa_merge is not proved against the snapshot on the golden side",
        explanation: "The golden side of `synth.check` proves each `macc` that `csa_merge` made equal to the sum of ops it replaced, by an independent walk of the Word IR taken before the pass (the sum as a polynomial over the operands modulo `2^W`). A root whose polynomial is not the polynomial of its terms, or that the walk cannot read, is not trusted: it is put back as the ops it was, the pass runs again without it, and the netlist side is compared with that form. The proof never refutes. The message names the module, the root and the reason. Severity: note.",
    },
    CodeInfo {
        code: SYN1723,
        summary: "csa_merge could not apply an edit",
        explanation: "The pass `csa_merge` rewrites the root of each tree into a `macc` in place and kills the ops inside the tree. The Word IR refused one of these edits (an operand that is the result of the root itself, a killed op that another op still reads, an op that cannot be rewritten). The pass finds each tree from the IR it was given, so this is an internal fault. The design is left as it was. The message names the module, the op and the refusal. Severity: error.",
    },
    CodeInfo {
        code: SYN1724,
        summary: "the sweep of the miter of a web of the row check of sroa proved nothing",
        explanation: "The row check of `sroa` sweeps the miter of each web once (a SAT sweep, serial for one web) before it asks one call for each bit, and a bit that merged with the constant 0 needs no call. A web that the sweep could not take (a network that does not fit the numbering of the sweep, a simulation graph that is too large) is not swept: nothing is proved by it, every bit of the web has a call of its own under `sat.inproc_conflicts`, and the result of `sroa` is kept. The message names the module and the reason. A cancelled job or an exhausted work budget is not this note: it ends the step with its own code. Severity: note.",
    },
    CodeInfo {
        code: SYN1725,
        summary: "a free value that refine_undef refines has no anchor",
        explanation: "The pass `refine_undef` gives every `undef` a value and writes a record of it (`UNDEF_RECORDS`), so that the golden side of `synth.check` can apply the same refinement. A record names the free value by its anchor (`undef.rs`, the column `ops_anchor`), and this `undef` has none, so the refinement could not be named and the pass leaves the design as it was. The frontend gives an anchor to every `undef` before the frozen copy; an `undef` made by a pass of its own must carry one too. The message names the module and the op. Severity: error.",
    },
    CodeInfo {
        code: SYN1726,
        summary: "refine_undef could not apply an edit",
        explanation: "The pass `refine_undef` replaces each `undef` by a constant or by the other arm of the `mux` that reads it, and each `freeze` by its operand. The Word IR refused one of these edits (a width that differs, an op that is gone, an operand that is no operand). The pass finds each edit from the IR it was given, so this is an internal fault. The design is left as it was. The message names the module, the op and the refusal. Severity: error.",
    },
    CodeInfo {
        code: SYN1727,
        summary: "predecode could not apply an edit",
        explanation: "The pass `predecode` builds the equality tests of one value with constants as joins of shared field compares, and removes the old tests. The Word IR refused one of these edits (a width that differs, a killed op that another op still reads, an operand that is no operand). The pass finds each edit from the IR it was given, so this is an internal fault. The design is left as it was. The message names the module and the refusal. Severity: error.",
    },
    CodeInfo {
        code: SYN1728,
        summary: "mark_array_reads could not set a mark",
        explanation: "The pass `mark_array_reads` marks a `onehot_mux` that reads a table of signals by an index as the read of an array. The Word IR refused the mark: the op is gone or is no `onehot_mux`. The pass finds each op from the IR it was given, so this is an internal fault. The design is left as it was. The message names the module and the op. Severity: error.",
    },
    CodeInfo {
        code: SYN1729,
        summary: "expand_mul could not apply an edit",
        explanation: "The pass `expand_mul` takes each product by a constant out of the counter tree where a shift, a `neg` or one `add` or `sub` has fewer gates. The Word IR refused one of its edits (a width that differs, a killed op that another op still reads, an operand that is no operand). The pass finds each edit from the IR it was given, so this is an internal fault. The design is left as it was. The message names the module and the refusal. Severity: error.",
    },
    CodeInfo {
        code: SYN1730,
        summary: "one anchor names free values of two widths",
        explanation: "The self-check of an expand pass such as `expand_array_get` compares the mechanical form of an op with the output of the pass. A free value that no record refines is one input of both, named by its anchor, so both must have it with the same width. Here one anchor names two free values of different widths, so they cannot be one input and the comparison has no meaning. This is a fault of the pass, not of the design. The message names the module, the anchor of the op, the free value and both widths. The result of the pass is dropped. Severity: error.",
    },
    CodeInfo {
        code: SYN1731,
        summary: "legalize_booth could not apply an edit",
        explanation: "The pass `legalize_booth` writes a product of two factors that are no constants as the radix-4 Booth rows of its multiplier, as plain terms of a `macc`, and rewrites the `macc` or the `mul` in place. The Word IR refused one of these edits (a width that differs, a term that breaks the rules of a `macc`, an op that cannot be rewritten). The pass finds each edit from the IR it was given, so this is an internal fault. The design is left as it was. The message names the module and the refusal. Severity: error.",
    },
    CodeInfo {
        code: SYN1732,
        summary: "the delay estimate of legalize_booth takes the unit delays",
        explanation: "With `synth.word.legalize_booth.mode` at `auto`, the pass `legalize_booth` estimates the delay of the sum of each product with its AND rows and with its Booth rows from the cells of the library: the full adder from its slowest input to the sum, the smallest cells of the 2-input AND and XOR classes and of the class of `a & b | c & d`. This library gives no such delays (it has no full adder and half adder cells with an arc from every input to both outputs, or no usable AND or XOR cell), or the pass runs with no library (a pass test). The estimate then takes the unit delays of the lowering: AND 1, XOR 2, the select 2 and the full adder 4, and the choice follows them. The message names the reason. Severity: note.",
    },
    CodeInfo {
        code: SYN1733,
        summary: "the two delay estimates of a product that legalize_booth chose for",
        explanation: "With `synth.word.legalize_booth.mode` at `auto`, the pass `legalize_booth` writes a product as Booth rows when `T_booth + margin_pct / 100 * T_and <= T_and`, with `T_and = d(and2) + stages(h_and) * d_fa` and `T_booth = d(xor2) + d(select) + stages(h_booth) * d_fa`, the stages of a Dadda tree of the heights of the sum with the AND rows and with the Booth rows. The first few products of a run get this note: the module, the op and the index of the product among its terms, both estimates in fs (or in the unit delays, `SYN1732`), both heights, the margin and the choice. Severity: note.",
    },
    CodeInfo {
        code: SYN1734,
        summary: "a product that legalize_booth rewrote is not proved on the golden side",
        explanation: "The golden side of `synth.check` runs `legalize_booth` as the stage `lower` recorded it and proves each rewritten product against the product it replaced, by reading the new terms back: the terms of each digit against the digit times the multiplicand for every value of the three bits of its window, the digits against the multiplier, and the places, signs and extensions of the terms. A product that is not proved (a term that reads a bit outside its window, a row that is not a multiple of the multiplicand, a wrong digit, terms at other places, a product of one value with itself, a result wider than 256 bits) is not trusted: it stays the product, the pass runs again without it, and the netlist side is compared with that form. The proof never refutes. The message names the module, the op, the index of the product and the reason. Severity: note.",
    },
    CodeInfo {
        code: SYN1735,
        summary: "a plan of the record tree_arrival is not built on the golden side",
        explanation: "The pass `tree_arrival` of the stage `datapath` builds the counter tree of a sum region again from arrival times and records its plan (the extension `tree_arrival`). The golden side of `synth.check` builds the tree of each plan for the `macc` of the same module, width and addends, so the two sides share the points of the tree, and proves it like every tree it builds. This plan is not built: no `macc` of the golden side has the module, width and addends of its region (a sum that the golden side does not merge, a product that is no `macc`, a region of a copy of a module with plans in several occurrences), the region is dissolved or no sum, or the plan does not fit the matrix of the golden side (other column heights, a counter that reads a signal made after it or two columns, a row that names a signal of another column, a signal read twice or by nothing). The golden side builds the Dadda tree of the lowering for that sum, and the comparison decides; the outputs behind the tree may be left unproved. The message names the region and the reason. Severity: note.",
    },
    CodeInfo {
        code: SYN1736,
        summary: "the counter tree of a plan of the record tree_arrival is not proved on the golden side",
        explanation: "The golden side of `synth.check` built the counter tree of a plan of the record `tree_arrival` (`SYN1735` says when it does not) and proves it as it proves every tree: each full and half adder by its truth table, the rows rewritten backwards through the adders to the operand bits of the `macc` (to the bits of its matrix for a sum with a product, whose rows the lowering places as for the Dadda tree), and the final adder equal to the sum of its rows by SAT within `sat.inproc_conflicts` conflicts, doubled while the calls fit in `check.escalation_conflicts`. This tree is not proved: the plan is wrong, the budget ran out, or a step does not hold (the proof never refutes). The golden side lowers the sum as the ops it was (the root is excluded from `csa_merge`), chained adders, and the comparison decides. The message names the Word IR op of the sum, its width, its module, the region of the plan and the reason. Severity: note.",
    },
    CodeInfo {
        code: TIE_NO_CELL,
        summary: "the library has no tie cell for a constant",
        explanation: "The pass `insert_ties` (command the stage `ties`) found a constant net with a load, and no usable cell of the loaded libraries has an output that is that constant and no signal input. The cell is chosen by function, not by name or LEF class: it needs a Liberty output function that is constant, so a cell with a tie class in LEF and no such function is not found. A cell marked `dont_use` is skipped. Load a library that has a tie cell for the constant; the message names the constant, and says so when no library is loaded. Severity: error.",
    },
    CodeInfo {
        code: TIE_CELL_CHOICE,
        summary: "the tie.cell choice does not give the constant",
        explanation: "The `tie.cell` knob of the pass `insert_ties` names a cell that is not in the loaded libraries, or has a signal input, or has no output that is the constant the design needs, or it gives one constant to more than one cell. One cell serves both constants only if it has an output for each. Change the knob or clear it to choose by function. The message names the cell and the constant. Severity: error.",
    },
    CodeInfo {
        code: TIE_CONSTANT_DRIVEN,
        summary: "a constant net has a driver",
        explanation: "The pass `insert_ties` (command the stage `ties`) found a constant net that an instance output or an input port of its module also drives. A tie cell would add a second driver, so nothing is changed. Remove the driver or clear the constant mark. The message names the net and the driver. Severity: error.",
    },
    CodeInfo {
        code: TIE_CELL_FLAGGED,
        summary: "the tie.cell choice has the Liberty dont_use flag",
        explanation: "The `tie.cell` knob of the pass `insert_ties` names a cell whose Liberty `dont_use` flag is set. An explicit choice wins over the flag, so the cell is used as named. The flag still keeps the cell out of the choice by function. The message names the cell. Severity: note.",
    },
    CodeInfo {
        code: TIE_CELL_EXCLUDED,
        summary: "the tie.cell choice is excluded by synth.dont_use",
        explanation: "The `tie.cell` knob of the pass `insert_ties` names a cell that a pattern of the knob `synth.dont_use` matches. Both knobs are the user's own choice and they contradict each other, so neither wins. Remove the cell from one of them. The message names the cell. Severity: error.",
    },
];
