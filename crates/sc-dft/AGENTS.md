# sc-dft

## Purpose

Layer 3, see `xtask/layers.toml`; may use `sc-sat`, its same-layer exception. Owns design for test: the scan chain record (extension `scan`, `record.rs`: `ScanRecord`, `TestPorts`, `ModeValues`, `Chain`, `ChainCell`, `DomainKey`, `ScanEnd`, the section `scan.record`), its transaction hook (`hook.rs`) and the scan rule check (`rules/`: `check`, `RuleReport`, `UnscannedClass`, `TestConstants`, `RuleOpts`) and the stitching (`insert/`: `insert`, `InsertOpts`, `InsertReport`; `domain.rs` groups and chain lengths, `segment.rs` the read-only plan of each cell, `apply.rs` the serial edits, `cells.rs` the library cells it adds, `scan.rs` the parallel reads of the tables: names of new cells and nets, top ports, clashing names, unread inputs). `shift.rs` is the shift proof of every link of every chain (`prove`, `ShiftReport`) and `functional.rs` the record in functional mode (`functional_mode`: constants of the module input ports, the ports that only carry test signals, and the resolution of the inserted cells; `sc-synth` reads it). The commands `dft.*` are in `sc-app` (`dft/`).

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-kernel`, `sc-sat`, `sc-text`, `serde`, `serde_json` and `postcard` (the body encoding, exact version as in `sc-db`). No dependency on `sc-app`, the timer, synthesis (`sc-synth` reads the record from this crate) or the equivalence checker; so not on `sc-opt` either; the namer is `sc_db::Names`, which `sc-opt` wraps.
- Codes use the prefix `DFT`, in `CODES`: `DFT0001` to `DFT0023` the record and the rule check, `DFT0024` to `DFT0045` the insertion, `DFT0046` to `DFT0048` the shift proof.
- Design page: `design/frontend-and-synthesis/scan-insertion.md`.
- Test: `nix develop -c cargo nextest run -p sc-dft`.

## Invariants

- The record names design rows by ID. Every read of the design checks the range first, so a crafted record never panics; the loader never allocates by a count from the file beyond what postcard bounds, and refuses bytes that do not encode back to themselves.
- A row the record named that is gone (a deleted cell, a compaction) stays as the ID `u32::MAX`, so the chain keeps its length and order; the next rule check names the chain and the position (`DFT0001`).
- The hook (`hook.rs`) follows `design.flatten` by instance names and by the recorded hierarchy; every other edit leaves the record as it is, and the rule check finds a deleted or cut cell.
- The rule check works per module on dense local indices (nets and instances of the module only), top down by depth, one parallel level at a time; the per-flop rules run with `try_map_costed` by the size of the module of the flop. Nothing loops over modules times design rows.
- SAT (`cone.rs`) runs only for a net that the three-valued propagation leaves at X on a clock or control path, with one solver and one job per query and the budget of `sat.inproc_conflicts`; an undecided query is `DFT0010` and a count, never silent.
- Every flop is scannable or in exactly one `UnscannedClass` with its own code; every latch and every macro is counted.
- The insertion analyses read only and in parallel (plans per segment and per reset fix, costed, in input order) and edits serially, edit-sized: one connection per link, one port, pin and net per module boundary a link crosses. Nothing sizes an array by the design. The reads of the flat tables (`insert/scan.rs`) run in parallel over row chunks and join small results; no serial scan of the design is left. Every default name, created port, kept or rewired gate and fixed control is counted and noted.
- The shift proof (`shift.rs`) proves each link of each chain on its own, in parallel (`try_map_costed`, cost the size of the module of the cell), with a dense hash-map index of the nets of its cone, one solver per link, and the budget of `sat.inproc_conflicts`: a refuted link is an error naming the chain and the position, an undecided one (budget, or a cone above 2048 cells) is `DFT0048` and a count. Memory is threads times the largest cone. The serial part is one read of the record per link. A link that no constant resolves is proved by the solver, never assumed.
- `functional.rs` is trusted bookkeeping for `synth.check`: it never changes the design, finds the test ports by tracing the chain data through ports, and classifies every inserted cell; it does not replace the proofs.
- Output order is total (domain key, hierarchy path, instance name) and the same at any thread count.

## Recurring mistakes

- A new class or rule gets its own code; never widen one.
- A change of the meaning of a stored field changes the section doc of `SCAN` and the design page in place (the checkpoint format stays at its version until the first release candidate).
