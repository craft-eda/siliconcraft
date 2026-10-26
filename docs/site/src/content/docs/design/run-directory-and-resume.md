---
title: Run directory and resume
---

## Decision

A run owns a fresh run directory. It claims the directory with `create_dir`, so two runs cannot share one (`APP0501`). The directory holds `config.lock`, `config.local`, `events.jsonl`, `metrics.parquet` (only in a build with the `parquet` feature, which is on by default; without it the run says so in a note, `APP0503`), `checkpoints/` with one file per selected step, `report/`, and `work/`. `work/` is created when the first step starts and holds one scratch folder per step (named by the step path) for worker job directories. A step that succeeds has its folder removed; a step that fails keeps it, so the job directories can be debugged. Nothing in `work/` reaches `events.jsonl`, the checkpoints or `report/`.

The step store writes owned checkpoints only in the run directory and maps only files it wrote. Before each save it resolves the real paths of the run directory and of `checkpoints/`, and refuses the write unless the folder is exactly the `checkpoints` folder of the run directory, so a link to another folder (even `work/`) is refused (`APP0504`) and nothing is written. A path that cannot be resolved is `APP0505`. It writes to the resolved path it checked. The writer renames over the file path, so a leftover link there is replaced and its target is not touched. Every other checkpoint is copied before it is mapped, so changing or truncating the source later cannot fault the loaded design.

A resumed run (`--from`) loads its input once, before it claims its own directory:

1. `prepare` checks the flow and computes the step hashes and the facts.
2. The input checkpoint of the first selected step is loaded from the input run. A missing run or file is `APP0601`. A checkpoint with another hash is `APP0602`: a knob, a param, an input file or the step path changed. A checkpoint from another build or with other worker pins is a note, and an error under `--hermetic` (`APP0603`). The tool version a checkpoint records is `<build> workers:<blake3 of the canonical JSON of the worker pins>`; a run without pins hashes the empty object. `sc` reads the pins from the manifest named by `SC_WORKERS`; a bad manifest is `WRK0002` before any step runs.
3. The facts recorded in that checkpoint must equal the facts the flow derives from its root, otherwise `APP0704`.
4. `config.lock` is built and `run.threads` is checked.
5. Only then does the run claim its directory, write the lock files, create the sinks and start. If a sink cannot be created, the sinks already built are finished.

A run without a run directory keeps its checkpoints in a temporary folder and still reads the input run. An input run that the run does not read is a note (`APP0502`). Run-start notes (`APP0502`, `APP0503` and the unknown build id note `APP0302` of the CLI) go through `diag.policy`: `allow` drops one, `deny` refuses the run before the run directory exists.

Every check that can fail before a step runs fails before the directory exists, so a refused resume leaves nothing on disk. A resumed run always writes a new run directory. It never writes the input run.

`run.threads` is run-scoped and does not change results. It is written to `config.local`, not to `config.lock`, and is not part of any step hash. The deterministic outputs (every checkpoint, `events.jsonl`, `metrics.parquet`, `config.lock`) are the same at any thread count, and a resumed run writes the same bytes for its steps as the continuous run.

## Evidence

- Issue #31 and the caller contract of `sc-mmap`: truncating a mapped file in place faults the reader. Tests: `input_copy_survives_truncation`, `stray_checkpoint_is_copied`, `checkpoints_folder_linked_outside_is_refused`, `checkpoints_folder_linked_into_the_run_dir_is_refused`, `leftover_link_at_the_checkpoint_path_is_replaced` and `unresolvable_checkpoints_folder_names_no_host_path` (store).
- Spec M1a done-when 2: the same inputs give bit-identical outputs at any thread count, and a run resumed from a checkpoint equals the continuous run.
- Tests in `sc-app` (`tests/execute.rs`): `flow_is_thread_invariant` (1, 8, 16 and 16 threads, a branch, a disabled step, more than 65 536 rows), `resume_from_every_step`, `from_disabled_step`, `resume_refuses_changed_knob`, `resume_refuses_changed_input_file`, `from_uses_checkpoint_facts` (no run directory is created), `missing_input_is_an_error` and `run_dir_contents`.

## Revisit when

- Resumed runs should write back into their input run.
- Checkpoints must be shared between machines without copying.
