# sc-wave

## Purpose

Layer 1, see `xtask/layers.toml`. The reader of VCD and FST files for activity (`activity.rs`) and for sampling at clock edges (`sample.rs`). The hierarchy and names are in `wave.rs` and `names.rs`; one pass over the values of a list of signals is in `stream.rs`. No database, no writer.

- Depends on `sc-api` only; never on `sc-db`. Users convert the result to their own data.
- The format code is the crate `wellen`, used only through its streaming interface (`wellen::stream`). The choice, its limits and the numbers are on the design page `design/formats-and-io/waveform-reader`.
- Codes keep the prefix `WAV` (`codes.rs`), `WAV01xx`.
- Names stay as the file spells them; `names.rs` gives the normalised form (the idea of the SAIF names, for the shared matcher) and the bus bit. `Wave::walk_bits` gives both forms of every bit without allocating per bit.
- Test: `nix develop -c cargo nextest run -p sc-wave`. The ignored tests of `tests/it/measure.rs` time a read of a generated file; run each in its own process in a release build (the header of the file says how). The numbers on the design page come from them.
- `tests/data/sim.vcd` and `sim.fst` are one simulation of `sim_tb.v` by Icarus Verilog 13.0 from the `ref` shell: `vvp sim.vvp +dump=t.vcd` and `vvp sim.vvp -fst +dump=t.fst` after `iverilog -o sim.vvp sim_tb.v`. `basic.vcd` is written by hand from IEEE Std 1364-2005 clause 18.

## Invariants

- The whole trace is never held in memory. A pass keeps one accumulator per selected bit and the value being delivered; the bound is stated in `activity.rs` and `sample.rs` and measured.
- Output is identical at any thread count: each bit is accumulated alone and the chunks are joined in order. A test compares 1, 2, 3 and 8 threads with an oracle that counts tick by tick.
- Nothing is skipped without a code: a variable that is not counted (real, string, event), a value outside 0, 1, X and Z, a window outside the file, a cut file. A new case is a new code.
- The library `wellen` has `assert!` and `unwrap` on file content. Every call into it is inside `wave::guard`, which turns a panic into `WAV0105`. A new call into it goes through `guard`.
- Known gaps of the library that this crate cannot see: a value for an identifier that no `$var` declares is dropped, and a time stamp that goes back makes it drop the changes of that step and print a warning to standard output. Both are in the design page.

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one. The last sentence of an explanation is `Severity: <..>.`.
- Times are ticks of the file. A conversion to seconds uses `Timescale`, and a file without one is `WAV0106`, not a default.
