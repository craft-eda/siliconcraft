# SiliconCraft

Rust-first platform for physical-aware synthesis, growing into place-and-route.

## Rules

- Private repo. Never make it public.
- Conventional Commits: `type(scope): summary`, scope = area (`db`, `place`, ...).
- No AI attribution in commits or files. No em dashes.
- Algorithms and defaults from published sources only. Nothing derived from reverse engineering of commercial tools. No vendor product names or proprietary terms; use `GLOSSARY.md`.
- Before adding a new concept (solver, optimiser, data structure, format), check for a good maintained Rust crate first: licence (must pass cargo-deny), last release, maintenance, fit. Record the choice and why on the design page.
- Docs describe the current state only: no history, no plans. Git is the history. Outstanding work and roadmap live in GitHub issues and milestones. Working specs and plans stay in `.scratch/` (ignored).
- Generate docs from schemas and code where possible; write prose for the rest.
- Record design decisions in `docs/site/src/content/docs/design/`: the decision, its evidence (published sources, our measurements with inputs and key numbers) and what would change it. Rewrite in place.
- Docs cite published sources as `[@key]` or `[@key, p. 12]` from `docs/references.toml` (fields copied from the source, unknown fields left out). Diagrams are ```` ```mermaid ```` blocks; interactive figures are React components in `docs/site/src/components/` on `.mdx` pages, readable without JavaScript, in both themes and with reduced motion respected. See the "Writing design pages" contributing page.
- `docs/capabilities.toml` is the capability matrix. The change that implements a capability sets its status in the same commit; this is a review rule, no check enforces it. Notes state the current state only. Issue numbers stay in its data and never appear on a page.
- No silent defaults: a missing or unknown value takes a default published in the format's reference (reported as a note) or gives a diagnostic.
- Readers classify every construct of their format's published reference (supported, ignored with a note, or error). No unknown constructs; coverage is generated and checked in CI.
- CI is reproducible: property tests run with a fixed seed in `cargo xtask ci`; exploration belongs in `cargo xtask fuzz`.
- Helpers are `cargo xtask` commands. No one-off shell or Python scripts.
- Tools come from `nix develop`. CI runs `cargo xtask ci`. Agent worktrees start from a clone of the donor build (git config `sc.targetDonor`; needs a copy-on-write filesystem; `cargo xtask worktree`, `cargo xtask donor`; see Contributing).
- Gate: `cargo xtask ci` (changed crates, their dependents and the cheap checks) passes on the exact commit before merge; `cargo xtask ci --full` runs nightly and for workspace-wide changes (Cargo.toml/lock, xtask, CI, toolchain, nix). Agents run the affected mode, not repeated full runs.
- Land agent branches with `cargo xtask merge <branch>...` (one CI run for the batch, `[skip ci]` push when `origin/main` did not move).
- Reviews: one review round per change; a second only when the first finds a soundness problem; polish findings become issues.
- Focus: follow-up and clean-up issues wait for a later iteration; work stays on the milestones.
- Prefer agent-driven implementation. Give each job to the cheapest agent that can do it.
- Short, simple technical language everywhere.
- Each crate (and `xtask/`) carries its own `AGENTS.md` with crate rules and a one-line `CLAUDE.md` that imports it. A new crate gets both. Run a crate's tests with `nix develop -c cargo nextest run -p <crate>`.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation. Assert codes and message details; a test that only counts diagnostics is not a test.
- Integration tests of a crate go in `tests/it/` as modules of `tests/it/main.rs` (one binary per crate). A separate `[[test]]` is only for process-global state (global allocator, tracing subscriber, process-wide counters), with a comment saying why.
- One meaning per diagnostic code. Never widen a code's explanation to cover a new case; add a code. A code constant carries its severity (`Code::error("X")`, `Code::warning(..)`, `Code::note(..)`), and `Diagnostic::new(CODE, ..)` takes the severity from it, so a raise site cannot choose one. The last sentence of the explanation is `Severity: <error|warning|note>.`, appears nowhere else and names the severity of the code (checked for every code). A case that needs another severity needs another code. Only the severity policy changes a severity.
- Scale: a pass costs time and memory in proportion to the work it does, not to the design. A per-module or per-region step sizes its arrays by its own nodes (a dense local index), never by the design's node count. No loops over modules times design nodes.
- Parallel work: output is identical at any thread count, errors and notes come in input order, and peak memory is bounded by threads times the largest unit of work. The code states the bound; the change measures peak RSS and CPU at 1 and N threads against main, back to back, with the load average.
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
