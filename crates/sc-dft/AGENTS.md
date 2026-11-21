# sc-dft

## Purpose

Layer 3, see `xtask/layers.toml`; may use `sc-sat`, its same-layer exception. Owns design for test: the scan chain record (extension `scan`, `record.rs`: `ScanRecord`, `TestPorts`, `ModeValues`, `Chain`, `ChainCell`, `DomainKey`, `ScanEnd`, the section `scan.record`), its transaction hook (`hook.rs`) and the scan rule check (`rules/`: `check`, `RuleReport`, `UnscannedClass`, `TestConstants`, `RuleOpts`). The commands `dft.*` are in `sc-app` (`dft/`).

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-kernel`, `sc-sat`, `sc-text`, `serde`, `serde_json` and `postcard` (the body encoding, exact version as in `sc-db`). No dependency on `sc-app`, the timer, synthesis or the equivalence checker.
- Codes use the prefix `DFT`, in `CODES`: `DFT00xx` the record and the rule check.
- Design page: `design/frontend-and-synthesis/scan-insertion.md`.
- Test: `nix develop -c cargo nextest run -p sc-dft`.

## Invariants

- The record names design rows by ID. Every read of the design checks the range first, so a crafted record never panics; the loader never allocates by a count from the file beyond what postcard bounds, and refuses bytes that do not encode back to themselves.
- A row the record named that is gone (a deleted cell, a compaction) stays as the ID `u32::MAX`, so the chain keeps its length and order; the next rule check names the chain and the position (`DFT0001`).
- The hook (`hook.rs`) follows `design.flatten` by instance names and by the recorded hierarchy; every other edit leaves the record as it is, and the rule check finds a deleted or cut cell.
- The rule check works per module on dense local indices (nets and instances of the module only), top down by depth, one parallel level at a time; the per-flop rules run with `try_map_costed` by the size of the module of the flop. Nothing loops over modules times design rows.
- SAT (`cone.rs`) runs only for a net that the three-valued propagation leaves at X on a clock or control path, with one solver and one job per query and the budget of `sat.inproc_conflicts`; an undecided query is `DFT0010` and a count, never silent.
- Every flop is scannable or in exactly one `UnscannedClass` with its own code; every latch and every macro is counted.
- Output order is total (domain key, hierarchy path, instance name) and the same at any thread count.

## Recurring mistakes

- A new class or rule gets its own code; never widen one.
- A change of the meaning of a stored field changes the section doc of `SCAN` and the design page in place (the checkpoint format stays at its version until the first release candidate).
