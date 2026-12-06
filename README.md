# SiliconCraft

A modern place-and-route tool, written in Rust. It starts at physical-aware synthesis and grows
into full place-and-route.

- **Open.** Every step is a command in a TOML flow. Add an algorithm as a new step, replace
  one, or reorder the flow. Algorithms and defaults come from published sources, cited in the
  docs.
- **Physical-aware synthesis.** Synthesis sees placement, wires and timing. A trial placement,
  wire estimates and an incremental timer drive buffering and sizing while the netlist is
  still being built.
- **Built for speed and scale.** The target is designs of millions of gates. A pass costs time
  and memory in proportion to the work it does, not to the design. The incremental timer
  updates after an edit in microseconds instead of retiming the design.
- **Parallel by default.** Algorithms run on all cores, and the output is identical at any
  thread count.
- **Every parameter is a knob.** Each knob is typed and documented, with its default and its
  source. Set it in the flow, per step, or on the command line, and compare runs.
- **Proven correct.** Every netlist is checked equivalent to its RTL. External SAT solvers
  decide the claims, and independent proof checkers verify every proof.
- **Modern data formats.** No more grepping logs. Diagnostics carry stable codes, severities and
  object locations, metrics are written as Parquet, and every step writes a checkpoint you can
  reopen and compare. Runs are deterministic.
- **Ask the design anything.** Query the design from the CLI, from flows and from the GUI
  through one engine. A lookup by name is one step in an index of every module, instance, net,
  pin and port name; a search by SDC pattern or by typing a few characters, fzf-style, walks that
  index in parallel under a work budget.
- **Real-world inputs.** Liberty, LEF, DEF, SDC, Verilog and SystemVerilog files are read
  unmodified. Every construct of a format's reference is classified as supported, ignored with
  a note, or an error, and that coverage is checked in CI.
- **Modular front ends.** One library behind a CLI, a terminal UI that watches a live run, and
  a native desktop GUI that attaches to running headless sessions or opens their checkpoints.
- **Modular architecture.** Crates by area, with their layering checked in CI.
- **Ready for accelerators.** Each compute kernel picks its backend by a knob. The CPU backend
  ships today.

Documentation: `docs/site` (build with `cargo xtask docs`). Contributing rules: `AGENTS.md`.

## Licence

Apache-2.0. See `LICENSE` and `NOTICE`; third-party code and data keep their own licences (`THIRD-PARTY-NOTICES`, `THIRD_PARTY.md`).
