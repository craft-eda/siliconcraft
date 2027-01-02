# craft-astli

## Purpose

Layer 2, see `xtask/layers.toml`; same-layer exceptions: `craft-frontend`, for the bundle of sources (`Rtl`), the modules that stand for library cells (`cells`) and the pad wires (`pads`), and `craft-kernel`, for the size of the thread pool. Links the SystemVerilog library `astli` in-process. `elaborate()` reads (with `Options`), checks and elaborates an `Rtl` from its tops, with the cells of a `Library`, and returns the Word IR (`Elaborated`), or the reason that there is none (`Failure`). `elaborate` (`sc-cmd-synth`, `astli.rs`) uses it when the knob `frontend.sv_reader` is `astli`; the default reader is `craft-slang`.

- `astli` is a git dependency pinned to a rev in the workspace `Cargo.toml`, six crates of one repository at one rev.
- Has no codes of its own. A module that stands for a library cell gives the codes of `craft_frontend::cells` and, as an `extern` module, `RTL0444` and `RTL0445` (`Failure::Cells`). What is on a pad wire gives those of `craft_frontend::pads` (`Failure::Pads`, `Elaborated::pads`). A finding carries the code of `astli`, or `UNDRIVEN`, `DEFAULT`, `IGNORED`, `SKIPPED` or `UNCLOSED`; `elaborate` gives it an `RTL` code by its severity, and `RTL0284` for `DEFAULT`; an unsupported use has its construct in words. A Word IR op that is refused is the diagnostic of `craft-word`.
- Use only the public API of `astli`. A gap in it is work in `astli`, not a copy of its code here.
- Test: `./dev cargo nextest run -p craft-astli`. `differential.rs` reads the recorded cases of `craft-frontend`; a new case there that is not equal has to be listed in it.

| Module of `src/` | Does |
| --- | --- |
| `skip` | the text that `translate_off` comments take out of a source |
| `design` | sources to the elaborated design of `astli`, its checks, places |
| `cells` | which modules stand for a library cell, the `extern` declarations of the cells that the sources name, parameter values as slang prints them |
| `lower` | order of the modules, their names, the placeholders of the design |
| `lower/survey` | what has no form in the Word IR, found before anything is built |
| `lower/slices` | which runs of bits of a value are needed |
| `lower/module` | one module: ports, signals, values, registers, latches, instances |
| `lower/wires` | the `inout` ports of a module and what is on a pad wire, from its connections and assignments |
| `lower/names` | names of ports, registers and instances |

## Invariants

- An error of `astli` is never dropped: a design with one gives `Failure::Sources` with every finding. Text that its grammar does not cover is an error too.
- Nothing is left out in silence. What has no form goes through `survey`, and one use fails the whole call with all uses. What has no effect is a finding with `IGNORED`.
- The rule from the ports of a module to the pins of its cell is in `craft_frontend::cells` only. A module that stands for a cell is not looked into: neither its body nor what only it instantiates is judged as hardware.
- The rule of what is one pad wire, its errors and the attach list are in `craft_frontend::pads` only. A connection or an assignment that is on a pad wire has no value: it is skipped where the values are made, and logic on one fails the call.
- One op of `astli` has one form, but for a `Mux` with several arms: a `onehot_mux` when `craft_word::select_decode_under` proves that no two arms hold together or the source says it with `unique` or `unique0`, else a chain of `mux` (`exclusive`). There is no cost in that choice. The only pattern that is looked for stands for an op that `astli` has no op for: an extension (`extension`). Any other choice of form is a pass of `sc-synth`.
- A place that is not one row is the product of the index and the width of a row (`place`), with all its bits: a product that loses its top bits would name another place.
- A value is made only for the runs of bits that something needs, and an assignment is cut where the reads of its signal begin and end. Without this, bits of one word that depend on each other close a cycle (`WRD0104`). An assignment of a signal that only registers and inputs drive is not cut (`held`), so that a register read by another name is its output, which `ff_extract` needs to find a hold.
- A constant operand decides an op by `craft_word::fold::decide`, the rules of the lowering of the exchange. Do not add a rule here.
- The walks keep their own stack: the depth of an expression comes from the input.
- `astli` lowers as many modules at a time as there are threads, so memory is bounded by the threads times the largest module. The ops are added in one order, callees first, so the result does not depend on the threads. This part is serial: the Word IR has one table of ops. The files of one compilation unit are read one after the other too, because each starts from the macros and directives of those before it; they share one set of origins.
