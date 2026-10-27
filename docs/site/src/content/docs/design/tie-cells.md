---
title: Tie cells
---

## Decision

`synth.insert_ties` moves every load off the constant nets of the design. DEF and Bookshelf cannot write such a net (`DEF0205`, `BKS0205`), so a Verilog netlist with `1'b0` or `1'b1` needs this step before `io.write_def` or `io.write_bookshelf`.

- **What is a load.** An instance pin on a constant net, and a module port that is an output or inout on one. A pin that is an output of its master (a library output pin, or a port of an instance's module that is an output), and an input port of the module, drive the net. Such a net is `APP0903` and nothing changes.
- **Choice of cell, by function.** A tie cell has no signal input, no sequential part, no three-state output, is not `dont_use`, is a core or tie-class cell, and has an output whose Liberty function is a constant truth table of no variables. The name and the LEF class do not decide. For each value (0 and 1) the cell of the smallest area wins, with the lowest cell ID on a tie. A cell with a tie class in LEF and no such Liberty function is not found. No cell is `APP0901`, also when no library is loaded; its message says what a tie cell needs. One cell with two outputs (as the sky130 `conb_1` has) serves both values: the output that matches the value is used and the other is not connected.
- **The knob `tie.cell`.** A table from cell name to `low`, `high` or `both`. A constant with an entry uses that cell; one without takes the choice by function. Every entry is checked before anything else, also for a constant the design does not use: an unknown cell, a cell that does not give a constant it claims, or two cells for one constant is `APP0902`. The default is the empty table.
- **Ties per driver.** One tie cell per constant value per module. All loads of that value in the module share it, taken in net-ID order, then pin-ID order, then port-ID order. A new tie cell starts when the sum of the `cap_ff` of the loads would pass `max_cap_ff` of the tie output pin (the Liberty `max_capacitance`). A load that is over the limit alone gets a tie cell of its own. An output pin without `max_cap_ff` sets no limit. A pin of a module instance and a port count as zero capacitance, because the library has no value for them. Each tie cell drives a new scalar net; the constant net stays in the module with no connections.
- **The knob `tie.max_fanout`.** An extra cap on the loads of one tie cell, on top of the library limit. 0, the default, sets none. It is kept with provenance `proposed`: the library limit is the only published bound, and the knob lets a flow ask for shorter constant nets before a placer can judge the wire. Drop it if no flow needs it.
- **Placement.** The new instances are unplaced. A tie that sits at a load needs a legal site, and the command moves no other cell. A design with any placed or fixed instance gets one note with the number of unplaced ties (`APP0904`).
- **Facts.** The contract is static: the command always invalidates `placed`, `legal` and `parasitics`, also on a second run that changes nothing. A flow that needs `placed` after it must place again.
- **Names and order.** Instance `tie_lo_<k>` or `tie_hi_<k>`, net `tie_lo_<k>_net` or `tie_hi_<k>_net`, `k` counting from 0 per module and value. A `k` whose instance or net name is used in the module is skipped. Groups come in order of module ID, then value (0 first), so the same design always gives the same names and IDs.
- **Idempotent.** Once no pin is on a constant net there is nothing to do: the second run reports zero ties and does not commit, so the epoch does not change.
- **Failures change nothing.** Every check runs on the snapshot, before the transaction is opened.
- **After the step.** The emptied constant nets stay in the design. Each DEF write notes them as `DEF0211`, a constant net without connections.

No crate applies: the step is a loop over nets and a cell lookup in the compiled library.

## Evidence

- The issue asks for one tie cell per constant per module, or per fanout limit. The limit comes from the library: Liberty gives `max_capacitance` for an output pin, and the pin capacitance of each load is in the compiled library.
- The sky130 high-density library has one tie cell, `conb_1` (3.7536 um2), with outputs `HI` and `LO`. Its `max_capacitance` is about 1.9 pF for `HI` and 2.0 pF for `LO`, so the loads of a small design share one tie cell per value.
- Tests with the sky130 library (`crates/sc-app/src/synth/tie/tests.rs`): a netlist with literal constants fails `io.write_def` with `DEF0205` and `io.write_bookshelf` with `BKS0205`, and writes after the step; a library whose tie cells are `dont_use` gives `APP0901`; a second run changes nothing; two runs give the same DEF text.
- Tests with hand-built libraries (`built.rs`): the smaller tie cell wins and the lower ID wins on equal area; a cell with a signal input, a sequential cell, a three-state output, a `dont_use` cell, a block and a cell without a Liberty function are never picked; a one-value cell under `tie.cell` is `APP0902`; an input port on a constant net is `APP0903`; two modules get their own ties with names per module; the `max_cap_ff` limit splits the loads into the groups the test lists. Changing the area comparison in `pick_from` makes the area tests fail.

## Revisit when

A placer exists. Then the effect of one shared tie cell on the wire to far loads can be measured, `tie.max_fanout` can be judged against it, and placed ties can replace unplaced ones. A library marks its tie cells in a way the Liberty function does not show.
