# Agent workflow

How agents and the lead session work in this repository. The short rules are in `AGENTS.md`; this page has the detail. Checks, the merge command and the worktree hooks are on the Contributing page.

## Writing a task

Before a task is dispatched, its write-up says:

- Purpose: what it is for and what it enables.
- Reuse: the existing code (crate, module, tests) the task must use, found by searching the workspace and `GLOSSARY.md` before dispatch, and which maintained crates or tools exist (see the crate rule in `AGENTS.md`).
- Independence: which part is on the verdict path of the equivalence checker. Only semantics are independent: the checker does not reuse the code it proves (synthesis passes, frontend lowering, place-and-route edit passes) and owns its reading of the RTL. Answer finding (SAT, search) and all infrastructure (worker, readers and writers, database, JSON, kernel) are shared. The slang settings and the way slang is called are one definition for the synthesiser and the checker.
- Docs: current state only, no before and after, no defence of standard tool behaviour. Results are settings, a table and one line per failing case (code, construct, file).

## Plans and issues

- A new spec or plan is written in `.scratch/`. Issues for it are filed only after the plan is approved explicitly, not after a few answered questions.
- Once a design is approved, its decisions, extension points and open experiments are captured in the repository the same way: design pages (decision, evidence, what would change it, an extension points table) and issues. A spec in `.scratch/` alone is not enough. No decision closes a door to another published strategy: each alternative gets an interface and a recorded experiment.
- Before filing issues, list all existing issues of the area, open and closed. Extend existing epics and issues, put new issues under the existing epic, fold an experiment into the issue of the method it tests and keep a stage overview in the milestone description. Do not start a parallel tracker.
- A decision that is not implemented yet goes into its issue as a comment with the numbers; the design page is written when it lands. Experiment code and full results go to `.scratch/experiments/<topic>/`; the scratchpad of a session is temporary.
- Follow-up and clean-up issues are filed and left. Agents work on the main fronts of the milestones.

## Worktrees

- Every dispatch and every resume of an agent names the absolute path of its worktree. The agent runs git only there and never runs `reset`, `checkout` or `rebase` in the worktree of another task.
- Dispatch from the main checkout: a worktree branches from the working directory of the dispatcher.
- A worktree is removed when it has no changes, so an agent that only writes ignored files (`.scratch/`) loses them. Such an agent writes to an absolute path in the main checkout's `.scratch/` or runs without isolation.
- Each worktree builds its own `target/` and `docs/site/node_modules`. Delete both when the branch is merged and the agent is finished. Never delete them for a running agent, nor for a worktree whose build or CI is running, nor for a worktree whose branch was just cut from main. The merge worktree keeps its `target/` warm, but `cargo xtask merge` trims it after a run when it is above 150 GiB on disk (the incremental folders first, about two thirds of a grown `target/`, with every compiled unit kept; the whole folder only if that is not enough) (`--target-limit-gib`, `--keep-target` to skip): one such `target/` grew to 416 GB over many gate runs on a 945 GB disk and filled it twice ("Disk full" in linking and rustdoc). It also removes `target/doc` before each CI run, because a stale one once made rustdoc grow past 11 GB and get killed.
- Check `df -h /` before dispatching and when CI fails oddly. At most about six heavy agents run at once; at most three of them build.

## Processes

- An agent stops only the processes it started, by PID, or with the stop of its own background task. Never `pkill` or `killall` by name or pattern: other sessions share the host.
- Stopping an agent does not stop its background shells. After a stop, look for the scripts and builds it left and stop them by PID.
- Wait for a long command with a background run and its completion notice, or one blocking wait. Never poll in short loops.

## Pipeline

- Keep independent issues in flight, as many as the box has room for (see Cost). When one finishes, start the next at once, choosing issues that avoid the files busy branches touch.
- An agent that has been quiet for 30 to 45 minutes may be done without a report. Look at its worktree (`git log`, `git status`, running processes) and at its logs. If the branch is committed, run the checks on it and merge it. Agents write a fallback report file in the scratchpad.
- A follow-up task goes to a fresh agent with a pointer to the notes of the last one, not to an agent that has used about 300k tokens.
- Progress notices ("waiting on background work") get a one-line answer or none. Act on real reports only.

## Cost

- Model by job: the lead and planning, design and review agents run on the strongest model; implementation, integration and measurement agents on the middle one; search, lookup, issue filing and mechanical edits on the cheapest. A change is not given the strongest model only because it is large.
- One job per agent: implementation (code, tests, one review, gate) and long measurements (benchmark sweeps, multi-design runs) go to separate agents. A measurement agent runs the commands and reports the numbers.
- An agent does not keep a large context alive through hours of runs. When a job needs a long run before it can go on, it hands back with its notes and a fresh agent continues from them.
- The number of agents in flight is a property of the box: its cores, memory, disk and load average. Start an agent when the box has room for it, not to fill a count.

## Two loops

- Experiment loop: patch, build one test, measure. It runs on an uncommitted tree or the current commit in its own worktree and never waits for CI or review.
- Merge loop: commit, check, review, merge. It runs on batches. Tooling that only serves a measurement stays out of the commits on the verdict path, so the affected CI run stays small.

## Merging

- While working, an agent runs the tests of the crates it touches (`./dev cargo nextest run -p <crate>`). The gate is `cargo xtask ci --quick` inside `cargo xtask merge` (the cheap checks, clippy and rustdoc of the whole workspace, the tests of the changed crates only); the agent does not run `cargo xtask ci` before it. The nightly `--full` run is the correctness net.
- A push to `main` whose exact tree passed the quick gate locally (or, after a clean rebase onto a moved `origin/main`, clippy and rustdoc of the workspace and the cheap checks) gets `[skip ci]`, except a push that changes docs inputs (the docs selection of `cargo xtask ci`): the head commit then gets the trailer `Local-CI: <tree hash>` (written by `cargo xtask merge` after its gate passed on that tree), and the push workflow runs `cargo xtask local-ci`: for a valid trailer it skips `cargo xtask ci` and only builds and publishes the docs; for a missing or different one (a direct push, a cherry-pick, a hand edit) it runs `cargo xtask ci --affected`. Anyone who can push to `main` can also write the trailer; it saves a redundant run among trusted pushers and is not an access control, and the nightly full run is the backstop. The nightly run publishes the docs too. Agents never run `--full` when GitHub CI or the nightly run will.
- The implementer runs the one review round itself (a reviewer agent, fix, report the verdict) before handing back. The lead adds a second round only for soundness findings: a wrong verdict, a false pass, a crash. The review checks that no new function or type duplicates one in the workspace.
- Land finished branches as a train: `cargo xtask merge <a> <b> <c>` runs about one CI run for all of them and drops a branch that conflicts or fails. An agent working through small tickets lands 3 to 4 per train; the lead puts the branches of agents that finish together into one train. A finished branch does not wait for a train that is not ready.
- Start `cargo xtask merge` as a background run and wait for its completion notice; it waits for a running merge by itself (`--no-wait` fails instead, `--status` shows the holder). Never wait for a merge with a `pgrep -f` loop: the pattern matches the loop's own command line.
- A branch that selects the full CI run (Cargo.toml beyond package metadata, Cargo.lock, toolchain, nix, the CI driver; see `xtask/AGENTS.md`) goes in its own train, after the others.
- An agent reports a fix as soon as it lands; long measurements follow as a separate report.
- After a push to `main`, fast-forward the main checkout (`git merge --ff-only origin/main`, only when it is clean): worktrees branch from its local HEAD.
- After every push, check `gh run list --limit 3` and fix a failing run first. A local pass does not replace it. A run whose `ci` job stays queued means the VM runner never registered: look at the `launch` job, then `gh run rerun`.
- The CI inside `cargo xtask merge` runs in the dev shell of the merge worktree (`<worktree>/dev cargo xtask ci`), not in that of the checkout that started the merge, so a change of `flake.nix` is tested as it will be used.
- Check the exit code of a merge run before closing an issue.
