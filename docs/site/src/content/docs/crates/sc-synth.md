---
title: sc-synth
description: The synthesis passes and the subjects they run on.
---

Layer 3. It may use any crate of a lower layer.

`sc-synth` owns the synthesis passes. It holds:

- the subjects of the pass runner of [craft-pass](/crates/craft-pass/) for the Word IR and the Bit IR, and the refinement check of each,
- the lowering of the Word IR to the Bit IR (`lower`) and its self-check,
- the logic optimisation (`logic_opt`): the script commands as passes on the whole body, and the area estimate of an AIG,
- the knob sets of the synthesis commands,
- the codes (prefix `SYN`).

It depends on `craft-api`, `craft-bit`, `sc-check`, `craft-core`, `craft-db`, `craft-kernel`, `craft-pass`, `craft-sat`, `craft-text`, `craft-word` and `craft-worker`. The lowering is on [Bit lowering](/design/frontend-and-synthesis/bit-lowering/) and the logic optimisation on [Logic optimisation](/design/frontend-and-synthesis/logic-optimisation/).

## The pass runner

One runner, in `craft-pass`, runs every pass. For each pass it:

1. verifies the input and refuses a bad one (`SYN0006`);
2. runs the pass;
3. verifies the result and refuses a bad one (`SYN0001`);
4. compares the result with the input (the self-check);
5. records size metrics before and after, and the work done, and charges the job.

A pass that fails any step leaves its input as it was.

### The self-check

The self-check runs the input and the result on the same random patterns with the reference evaluator and compares every output and every operand of a register, latch, clock gate and instance. The comparison is `craft_word::refines`: a bit that the input cares about must be cared about, and equal, in the result. A pass may fix a don't-care bit. It may not drop a care bit (`SYN0002`).

The first two patterns are all zeros and all ones. The rest come from the run seed and the step path, so a run gives the same patterns every time. The knob `synth.self_check_patterns` sets the count; `run.self_check` turns the check off, which gives the note `SYN0005`.

Modules pair by name, inputs and outputs by port name, registers, latches, clock gates and memories by kind and name, and instances by their position in the module and the module they are of. A pass that adds or removes one of these ops cannot be compared by value (`SYN0003`). The check is of our own work. Sign-off is the external checker on the [equivalence](/design/frontend-and-synthesis/equivalence/) page.

The runner has no clock. The cost of a run is work units: the sizes of the input and the result, once for the pass and once for each pattern. The job budget bounds it.
