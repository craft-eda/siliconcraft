---
title: Phase recording
description: How a run records the time of every step phase from the tracing spans, and what it costs.
---

## Decision

Phase cost comes from one mechanism. A command marks a phase only with `Live::phase(name)` (pin access, detailed routing and the equivalence check too: their libraries take the `Live` of the step, and no library keeps a timer of its own), which opens a `phase` span inside the `step` span of the runner. `PhaseLayer` (`sc-app` `phases.rs`) is one more layer of the `tracing` registry that `trace.rs` builds, next to the text layer and the Tracy layer. Every `siliconcraft run` with a run directory installs it unless `--no-phases` is given, and writes `<run dir>/phases.json` when the run ends. The other layers see the same spans as before.

A layer filter lets only the `step` and `phase` spans reach the layer, so no other span or event is enabled for it. With `--no-phases` the layer is not installed, and a run without a run directory records nothing.

Each entry is keyed by the step path and the phase path (the phase names from the outermost to the span, joined with `/`). The key is found by walking the parents of the span, never by thread. Open phases on the thread that runs the step, or give a worker span its parent: rayon does not carry spans, so a phase opened in a worker task without a parent is recorded as `<step>/<name>`, under the step that was opened last.

| Field | Meaning |
| --- | --- |
| `calls` | Spans opened for the key. |
| `wall_s` | Wall seconds from the first enter to the last exit of the outermost open instance. Nested or concurrent instances of the same key count once. |
| `cpu_s` | Process CPU seconds (user plus system, `getrusage` of the process and of the children it has waited for) over the same time. It covers work the phase gave to other threads and to child processes, so a step and its phases measure the same thing as the harness does. A child is counted when it is waited for: a child reaped after the phase closes counts in the phase open at that time. |
| `one_thread_s` | Seconds in which at most one thread of the process was running. Linux only; absent without `/proc`. |
| `peak_rss_bytes` | The most resident memory of the process, in bytes, in a look of the sampler while a span of the key was open. A peak between two looks is not seen. Linux only; absent when no look fell into the phase. |

A sampler thread wakes every 10 ms at the soonest, and sleeps 19 times as long as its last look took when that is longer, so it uses at most 5 percent of a core however many tasks the process has. While a phase is open it counts the tasks of the process in state `R` (`/proc/self/task/*/stat`, its own task left out) and, when the count is at most one, adds the interval to every open entry, at most the time the entry has been open, so `one_thread_s` never exceeds `wall_s`. In the same look it reads the resident memory (`/proc/self/status`) and keeps the largest value for every open entry, one number each. It starts with the run, stops when the run ends and holds no strong reference to the recorder, so it never keeps the process alive.

Every 30 s, when the run has a directory, the sampler also writes the table so far to `phases.json` (an open phase counts its time up to then) through a temporary file and a rename, so a step that is killed leaves its totals up to the last write. That file has the field `partial` set to `true`; the write at the end of the run leaves the field out, so a file with `partial` is the file of a run that did not end.

File format (`schema_version` 1): `{"schema_version":1,"partial":true?,"threads":N,"phases":[{"step","path","calls","wall_s","cpu_s","one_thread_s"?,"peak_rss_bytes"?}]}`, rows in first-open order. The file is a measurement: floats are written as they are, `-0.0` as `0.0`, and nothing compares it byte for byte. `threads` is the size of the run's pool.

The corpus harnesses (`bench corpus pnr` and `synth`) run each step as its own `siliconcraft run --run-dir run-<step>` and read that file right after the step into the `phases` of the step row (path, calls, wall, CPU and one-thread time). A missing or unreadable file gives no phases and is never an error of the row. The harness adds the step itself to what the run-time page draws: a step with no phase is one row named as the step, and a step with phases gets a row `(other)` for its time outside its top-level phases. A place-and-route row keeps the phases of both its runs, at one thread and at `--threads N`. The [run-time page](/benchmarks/run-time/) draws the run at `--threads N`.

The timer opens its own phases on the live handle of the job (`Job::live`, set by the session when it makes the job of a step and the job of the sync of the kept analyses; a child job and a meter view take it; the job holds a weak handle, so a clone of the job that outlives its step does not keep the `step` span open, and a job of an ended step opens no phase), inside whichever phase of the command is open, so the commands do not list them (`craft_api::live::TIMER_PHASES`). A build has `pack` (the packed library), `graph`, `constants`, `resolve`, `clocks` (trace and relations), `tables` (loads, endpoints, latches), `wires` and `scenarios`. In `resolve`: `topo` (the connectivity of the recording), `walk` (the commands, for each walk; the object specifications are inside it, with no phase of their own: a phase per specification would be one span and two events per item), `clock_trace` (only when a command reads the clock network), `assemble` and `exceptions` (the index). `clock_refresh` is the refresh of the clock times after an edit of a net of a propagated clock (`pre_pass`, the clock pre-pass of each scenario that is not stale, and `diff`, the comparison with the old times and the marks), opened by the sync. `delay` is a full run of the forward and backward passes, and `rebuild` wraps the build that a sync does when it cannot patch the timer (a bulk change, a library or constraint change, a topology edit the patch rules refuse), in the repair loop and in the sync of the kept analyses, so its build phases are under `rebuild`. A topology edit that hits the log of the resolved constraints and is patched opens `patch_res` with `input` (the connectivity), `case`, `resolve`, `trace` (the second resolution on the patched graph), `diff` (the comparison with the old resolution) and `mark` (the patch); `input`, `case`, `resolve` and `trace` are opened by the resolution that the check of `timing.check_full` and `run.self_check` makes as well, under whichever phase is open.

Bounds. The table has one entry per distinct (step, phase path): the number of steps times the phases of their commands, whatever the design size or the call count. A loop with many short intervals (the waves of a rewrite round) makes its phase once with `Live::phase_span` and enters it for each interval (`PhaseSpan::enter`): the run records one span and one call, and the layer adds the intervals up. A phase enter and exit take one lock and one `getrusage` call, so phases are meant to be coarse (a pass, a round), not per net or per node. The sampler scans the entries at most every 10 ms, which is the same bounded table, and its look at `/proc` costs at most 5 percent of a core. The serial part is the sampler thread and the lock; both are edit-sized next to the work of a phase.

The CPU time comes from the `nix` crate (feature `resource`, a safe `getrusage`). `rustix` 1.1 has no `getrusage`, and `libc` needs `unsafe`, which the workspace forbids. `nix` is in the lock file already for `xtask-stack`, with a licence that passes `cargo deny`.

## Evidence

Measured on the NAS (shared, 20 threads, `run.threads=20`) on 2026-11-11, with `ibex.minimal` of the sky130 corpus. Each step ran as the harness runs it: `siliconcraft run <flow> --from S --to S --input-run <previous step run>`, once with the layer on and once with `--no-phases`, back to back and in alternating order. The load average was 19 to 23 during the `global` runs and 13 to 21 during the `droute` runs, so the wall times carry the noise of other jobs. CPU is user plus system of the process.

| Step | Runs per mode | Mode | Wall min / median | CPU min / median |
| --- | --- | --- | --- | --- |
| `global` | 11 | off | 0.50 s / 0.58 s | 3.56 s / 3.78 s |
| `global` | 11 | on | 0.51 s / 0.67 s | 3.76 s / 3.90 s |
| `droute` | 6 | off | 8.68 s / 11.77 s | 48.1 s / 62.0 s |
| `droute` | 6 | on | 8.53 s / 8.93 s | 45.4 s / 49.5 s |

On `global` the minimum wall time is the same (0.503 s and 0.508 s) and the median CPU is 3 % higher with the layer on, inside the spread of the runs (3.56 s to 4.08 s with the layer off). On `droute` the layer on is not slower in any statistic; the differences come from the load. The cost is below what the shared machine can resolve, so the layer is on by default.

The table is the cost of the layer with the phases of the commands as they were on 2026-11-11 on `global` and `droute` of `ibex.minimal`. The commands open more phases now: the buffering, design-rule and timing repairs (`update`, `edit`, `undo` and the other rounds of `opt.repair_timing`, about 40 rounds on `timing_legal`), the clock tree build and refine, the power grid, the placement and legalisation steps, and the timer. The cost is not measured on a step with that many short phases, such as `timing_legal`; the measured steps are the two above.

A phase span on `global` shows what the file holds: `global` has the phases `model`, `density`, `global` and `commit` and the phase `global` had 0.06 s of one-thread time in 0.42 s of wall time in one run.

## What would change it

The layer goes off by default, or the sampler is removed, if a measurement on a quiet machine shows a cost of more than 2 % of CPU or wall time on a step with many short phases. A command that opens phases in a hot loop is fixed in the command, not by thinning in the layer. `one_thread_s` is replaced if a published, cheaper source of the thread count appears; the read of `/proc` is the part that scales with the thread count, which the back-off bounds.
