# SiliconCraft

Rust-first platform for physical-aware synthesis, growing into place-and-route.

## Rules

- Private repo. Never make it public.
- Conventional Commits: `type(scope): summary`, scope = area (`db`, `place`, ...).
- No AI attribution in commits or files. No em dashes.
- Algorithms and defaults from published sources only. No vendor product names or proprietary terms; use `GLOSSARY.md`.
- Before adding a new concept (solver, optimiser, data structure, format), check for a good maintained Rust crate first: licence (must pass cargo-deny), last release, maintenance, fit. Record the choice and why on the design page.
- Search before you write: before adding an algorithm, model, estimate or helper, search the workspace and `GLOSSARY.md` for it and reuse what exists. If layering blocks the reuse, move the shared part down to a crate both may use, in its own commit with no change in behaviour. A second implementation of the same thing is a review finding.
- Docs describe the current state only: no history, no plans. Git is the history. Outstanding work and roadmap live in GitHub issues and milestones. Working specs and plans stay in `.scratch/` (ignored).
- Generate docs from schemas and code where possible; write prose for the rest.
- Record design decisions in `docs/site/src/content/docs/design/`: the decision, its evidence (published sources, our measurements with inputs and key numbers) and what would change it. Rewrite in place.
- Docs cite published sources as `[@key]` or `[@key, p. 12]` from `docs/references.toml` (fields copied from the source, unknown fields left out). Diagrams are ```` ```mermaid ```` blocks; interactive figures are React components in `docs/site/src/components/` on `.mdx` pages, readable without JavaScript, in both themes and with reduced motion respected. See the "Writing design pages" contributing page.
- `docs/capabilities.toml` is the capability matrix. The change that implements a capability sets its status in the same commit; this is a review rule, no check enforces it. Notes state the current state only. Notes carry no design names or measured numbers; those are on the design pages. Issue numbers stay in its data and never appear on a page.
- No silent defaults: a missing or unknown value takes a default published in the format's reference (reported as a note) or gives a diagnostic.
- Readers classify every construct of their format's published reference (supported, ignored with a note, or error). No unknown constructs; coverage is generated and checked in CI.
- CI is reproducible: property tests run with a fixed seed in `cargo xtask ci`; exploration belongs in `cargo xtask fuzz`.
- Helpers are `cargo xtask` commands. No one-off shell or Python scripts.
- Tools come from `nix develop`. CI runs `cargo xtask ci`. Agent worktrees start from a clone of the donor build (git config `sc.targetDonor`; needs a copy-on-write filesystem; `cargo xtask worktree`, `cargo xtask donor`; see Contributing).
- Gate: `cargo xtask ci` (changed crates, their dependents and the cheap checks) passes on the exact commit before merge; `cargo xtask ci --full` runs nightly and for workspace-wide changes (Cargo.toml/lock, xtask, CI, toolchain, nix). Agents run the affected mode, not repeated full runs.
- Land agent branches with `cargo xtask merge <branch>...` (one CI run for the batch, `[skip ci]` push when `origin/main` did not move and the batch changes no docs input; otherwise a `Local-CI: <tree>` trailer on the head lets the GitHub run skip the repeated check; the trailer is not an access control).
- Reviews: one review round per change; a second only when the first finds a soundness problem; polish findings become items on the area's polish list (see `docs/agents/issue-tracker.md`), not issues. A finding gets its own issue only when it is a wrong result, needs its own measurement or review, or needs a design decision.
- Focus: follow-up and clean-up issues wait for a later iteration; work stays on the milestones.
- Defaults: a change lands on by default when its measured numbers win against the quality bar of its area (synthesis: issue #1205). A change that lands off names, in its issue, the condition for turning it on and a date; if the condition is not met by then, the knob and its code are removed.
- Prefer agent-driven implementation. Give each job to the cheapest agent that can do it: the strongest model only for the lead, plans and reviews; implementation and long measurements in separate agents (see "Cost" in `docs/agents/workflow.md`).
- Agent process (details in `docs/agents/workflow.md`): name the absolute worktree in every dispatch; never `pkill` by pattern, stop only your own PIDs; delete `target/` of finished worktrees; keep as many independent issues in flight as the box has room for; file issues for a plan only after it is approved; measure on an uncommitted tree, merge in batches.
- Sign-off equivalence is decided by external solvers and proof checkers (CaDiCaL proofs checked by lrat-trim, one per claim); the split into claims and its bookkeeping are trusted code, covered by agreement tests against an independent certificate checker (certifaiger). Checks inside our passes are self-checks. They run in development (tests, CI, benchmarks) and are off in production runs: one session-wide knob, `run.self_check`, default off. A self-check that runs still rejects the result and fails the step on a difference it proves, or finds by simulation and confirms by replay; an output they do not prove within their budgets (conflicts, never time) is a warning and a count, and never rejects the answer of the optimiser or fails the output comparison of `map` stage and `synth.check`; budgets are not raised to avoid it. The proofs that decide a result still run with the knob off: the relation and claim proofs of the hold and register correspondence steps fail or drop on an open result, the prover of the hold step refuses a Bit IR with a loop, and the verifier of the frontend result always runs. The propagation check of `lower` stage follows `run.self_check`, and `logic_opt.check` is gone. The same knob gates the region check of each round of the netlist rewrite engine (`map` stage with a scope, `opt.remap_timing`), the region check of the adder rebuild of `datapath` stage (`SYN1401`) and the independent check of each edit of the design-rule and timing repair commands (`sc_opt::verify` and the removal checks `verify_cells` and `verify_of`); `opt.remove_buffers` keeps its check, because its counts come from it. From the first release candidate on, a benchmark netlist that is not proved equivalent fails CI; only the run time and memory of the check are metrics. Until then the gate for a change is its local proofs (`synth.check` and the self-checks of its passes): an external sign-off that is undecided or runs out of time is tracked as an issue and does not block, and a verdict `different` always blocks.
- Writers (`io.write_*`) do not re-read their output at run time. Round-trip tests and the equivalence check cover them.
- Fix readers, never inputs: real-world files (Liberty, LEF, generated or third-party) are read unmodified, and a reader gap becomes reader work in the same change. Do not shape generated files around a gap.
- Reference and fit data stays in the repo when it makes checks reproducible; its source is recorded per row and its licence does not decide. Code dependencies still pass cargo-deny.
- Format and text-form versions (`sc.word`, checkpoint, library) stay as they are until the first release candidate; until then a change of meaning changes the page in place. From the first release candidate on, a change of meaning bumps the version. The slang worker stamp `worker-<n>` is not a format and may be bumped.
- Short, simple technical language everywhere.
- Docs follow Diátaxis: each page is one kind and does not mix them. The guide (`guide/`) is how-to: tasks, the choices a user makes, runnable examples, how to read the result; no lists of errors or diagnostics. Getting started is the tutorial. Reference pages (commands, formats, codes) are complete and exact. Design pages are explanation. A guide page links to the reference and design pages instead of repeating them. See "Writing design pages".
- A pass or analysis lives in its domain crate (layer 2 or 3) on the `sc-pass` contract; a command body lives in the command crate of its area (layer 4); `sc-app` only registers them. `cargo xtask layers` checks it (`[app]` in `xtask/layers.toml`).
- Each crate (and `xtask/`) carries its own `AGENTS.md` with crate rules and a one-line `CLAUDE.md` that imports it. A new crate gets both. Run a crate's tests with `nix develop -c cargo nextest run -p <crate>`.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation. Assert codes and message details; a test that only counts diagnostics is not a test.
- Integration tests of a crate go in `tests/it/` as modules of `tests/it/main.rs` (one binary per crate). A separate `[[test]]` is only for process-global state (global allocator, tracing subscriber, process-wide counters) or for the file-driven harness of the pass tests (`tests/passes.rs`, `harness = false`), with a comment saying why.
- Pass tests are IR text: a new or changed pass adds cases under `tests/passes/` of its crate (a `.sw` Word IR or `.sb` Bit IR file with the pipeline, `CHECK` lines, the function check and a `MUTATE:` line for each fault hook of the rule; page "Writing pass tests"). A flow test through `sc-app` is kept only as one of a few smoke tests of an area.
- Passes are tested through the pass infrastructure: every registered pass has IR-text cases run by its crate's pass harness, and every rule of a pass has a fault hook that a `MUTATE:` line names and that makes its case fail. A pass without cases, or a fault hook no case names, fails the check of #1703. This holds for every IR (Word, Bit, netlist) and every area that adds passes.
- Mechanical lowering, choices as passes: a translation between IR levels (the frontend, `lower_*`) emits one fixed form per construct, with no cost, knob, library input or heuristic. Every choice between equivalent forms is its own pass on the `sc-pass` contract: `expand_*` for a choice within one IR level, `legalize_*` for a choice driven by the target. Each such pass is orthogonal to the others and has its own tests and self-check; which ops each stage accepts is stated by the verifier's stage legality, not by pass order (the model of LLVM and MLIR). A choice found inside a lowering is moved out into a pass.
- One meaning per diagnostic code. Never widen a code's explanation to cover a new case; add a code. A code constant carries its severity (`Code::error("X")`, `Code::warning(..)`, `Code::note(..)`), and `Diagnostic::new(CODE, ..)` takes the severity from it, so a raise site cannot choose one. The last sentence of the explanation is `Severity: <error|warning|note>.`, appears nowhere else and names the severity of the code (checked for every code). A case that needs another severity needs another code. Only the severity policy changes a severity.
- Scale: the target is designs of millions of gates and flops; Ibex is a smoke test. Prefer decompositions that scale (per-cone and per-module work in parallel, induction over a register correspondence) over whole-design approaches. A pass costs time and memory in proportion to the work it does, not to the design. A per-module or per-region step sizes its arrays by its own nodes (a dense local index), never by the design's node count. No loops over modules times design nodes.
- Parallel by default: a new algorithm or pass runs in parallel from its first version (per level, net, cone, module or region). A serial part is allowed only when it is small compared with the work around it (edit-sized) or inherently ordered; the code and the design page say which and why, and a serial part that grows with the design is a bug.
- Parallel work: output is identical at any thread count, errors and notes come in input order, and peak memory is bounded by threads times the largest unit of work. The code states the bound; the change measures peak RSS and CPU at 1 and N threads against main, back to back, with the load average.
- Balanced parallel work: split work by its cost, not by its count or area (adaptive partitions such as a grid refined where shapes, pins or nets are dense, units sized from a measured or estimated cost, many small tasks for work stealing), so no thread is left with a long tail. A change to a parallel pass reports its parallel efficiency (CPU time over wall time times threads) and the share of wall time spent with one thread busy, on a design large enough to matter.
- Instrumentation (profilers, tracing, probes) costs nothing when compiled out and stays bounded when on: no buffering that grows with run time.
- Determinism: no `HashMap` iteration order in any output, IDs in creation order, floats written exactly, `-0.0` normalised, canonical encodings only.
- Readers and checkpoint loaders never panic on file content and never allocate by a count read from the file.

## Agent skills

### Issue tracker

GitHub issues in `zarubaf/siliconcraft`, with milestones and `C-tracking-issue` epics. See `docs/agents/issue-tracker.md`.

### Triage labels

Rust-style prefixed labels; triage roles map to `needs-triage`, `needs-info`, `S-ready-for-agent`, `S-ready-for-human`, `S-wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` plus current-state docs in `docs/`. See `docs/agents/domain.md`.

### Workflow

Task write-ups, worktrees, processes, pipeline and merging: `docs/agents/workflow.md`.
