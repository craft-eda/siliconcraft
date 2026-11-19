# sc-wave

## Purpose

Layer 1, see `xtask/layers.toml`. The reader of VCD and FST files for activity (`activity.rs`) and for sampling at clock edges (`sample.rs`). The hierarchy and names are in `wave.rs` and `names.rs`; one pass over the values of a list of signals is in `stream.rs`. No database, no writer.

- Depends on `sc-api` only; never on `sc-db`. Users convert the result to their own data.
- A VCD is read by the reader of this crate (`vcd/`): windows of whole words from a buffered reader (`lex.rs`, no memory map), the declarations (`header.rs`), the table of identifier codes built from the `$var` commands (`ids.rs`) and the scan of the body (`body.rs`). The FST format is read by the library `wellen` (`wellen::stream`) until it is replaced. The choice, its limits and the numbers are on the design page `design/formats-and-io/waveform-reader`.
- The construct table (`constructs.rs`) and `data/vcd-inventory.tsv` come from IEEE Std 1364-2005 clause 18. The text is not held, so the clause numbers are unchecked and there are no pages. `cargo xtask coverage` checks the table against the inventory, and `tests/it/constructs.rs` has one small file per row. A new construct needs a row, an inventory line and a case. The FST path has no inventory.
- Codes keep the prefix `WAV` (`codes.rs`), `WAV01xx`. A new failure is a new code.
- Names stay as the file spells them; `names.rs` gives the normalised form exactly as `sc-saif` normalises (the tests carry the strings of its tests) and the bus bit with `escaped`. `Wave::walk_bits` gives both forms of every bit without allocating per bit. A variable is never merged with another: split bits stay one variable each.
- Test: `nix develop -c cargo nextest run -p sc-wave`. The ignored tests of `tests/it/measure.rs` time a read of a generated file; run each in its own process in a release build (the header of the file says how). The numbers on the design page come from them.
- `fuzz::vcd` reads a VCD from memory once and cut into byte ranges and requires the same result; `tests/it/fuzz.rs` runs it on mutated seeds with a fixed generator, `cargo xtask fuzz vcd` explores.
- `tests/data/sim.vcd` and `sim.fst` are one simulation of `sim_tb.v` by Icarus Verilog 13.0 from the `ref` shell: `vvp sim.vvp +dump=t.vcd` and `vvp sim.vvp -fst +dump=t.fst` after `iverilog -o sim.vvp sim_tb.v`. `basic.vcd` is written by hand from IEEE Std 1364-2005 clause 18.

## Invariants

- The reader never panics on file content and never allocates by a number of the file. The table of identifier codes and the names grow with the header read. Limits, each with `WAV0141`: 256 nested scopes, 2^20 bits per variable, 2^28 bits in all, a word of at most the read window of 1 MiB. The bits of a read are allocated with `try_reserve_exact` (`WAV0142`). At most 16 errors are listed (`WAV0144`).
- Output is identical at any thread count and any cut of the body. A byte range of a VCD starts at a line that starts a time stamp, and its bits keep the state the join needs (`acc.rs`). If a range has an error, ends inside a command or a value, or starts below the stamps before it, the whole body is read again by one range. A test cuts files at every word; the fuzz entry compares cut reads.
- Activity follows the definitions at the top of `activity.rs` (toggles across X or Z, excursions, the rule for changes at the begin and the end of the window, SAIF mapping). A change to a definition changes the design page in the same commit.
- Nothing is skipped without a code: a variable that is not counted (real, string, event), identifier codes that no variable declares, `$dumpoff` periods, a window outside the file, a cut file, time stamps that go back. A new case is a new code.
- The library `wellen` has `assert!` and `unwrap` on file content. Every call into it is inside `wave::guard`, which turns a panic into `WAV0105`. A new call into it goes through `guard`.

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one. The last sentence of an explanation is `Severity: <..>.`.
- Times are ticks of the file. A conversion to seconds uses `Timescale`, and a file without one is `WAV0106`, not a default.
- A word after `b`, `B`, `r`, `R`, `s` or `S` is an identifier code whatever it looks like (`#3`). Never classify a word of the body by its first byte alone.
