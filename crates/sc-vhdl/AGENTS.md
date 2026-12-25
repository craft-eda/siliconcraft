# sc-vhdl

## Purpose

Layer 2, see `xtask/layers.toml`; no same-layer exception. Links the VHDL library `downto` in-process: `elaborate()` gives the sources to a `downto` session, runs its `design` stage for one top entity and returns the names of the top unit and its ports with their modes (`Top`, `Port`), or the reason that there is none (`Failure`). No command and no other crate uses it; VHDL is read through `sc-ghdl`.

- Depends on `downto` only, a git dependency pinned to a rev in the workspace `Cargo.toml`. `downto` brings its own STD and IEEE packages as text in the binary (notice in `THIRD-PARTY-NOTICES`).
- Has no codes. A finding carries the diagnostic of `downto` with its `DT` code.
- Use only the public API of `downto`. A gap in it is work in `downto`, not a copy of its code here.
- Test: `nix develop -c cargo nextest run -p sc-vhdl`.

## Invariants

- The id of a source in `downto` is its position in the slice of the caller.
- An error of `downto` is never dropped: a design with one gives `Failure::Sources` with every finding. Warnings and notes of a good design are in `Top::findings`.
