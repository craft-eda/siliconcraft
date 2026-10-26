---
title: Worker processes
---

## Decision

Solvers and front ends run as separate processes (workers), started by `sc-worker`. A worker is a pinned binary, and a job is one process.

- **Pins.** The worker manifest `workers.json` (named by `SC_WORKERS`) lists each worker with an absolute path, a version and a blake3 digest. Worker names use only `A-Za-z0-9._-` and are not `.` or `..`. Unknown fields, a relative path, a digest that is not 64 lower-case hex digits and a format other than 1 are `WRK0002`. A worker that is not listed is `WRK0001`. The digest of a binary is checked once per `Workers` set, before its first start; a mismatch is `WRK0003` and the worker does not start. An unreadable path is `WRK0101`. The identity lists `<version> blake3:<hex>` per worker, and the worker pins are part of the identity tuple.
- **Exchange.** An `Exchange` builds the request (arguments, standard input, files, declared outputs) and reads the response (exit code, standard output and error, output files). The runner makes a job directory `<scratch>/<worker>-<task>` and writes the files there. Standard input comes from a file, and standard output and error go to files, so the runner needs no reader threads and cannot block on a full pipe. Names of tasks, files and outputs are limited to `A-Za-z0-9._-`, not `.` or `..`, files may not be called `stdin`, `stdout` or `stderr`, and a name may not appear twice or be both an input file and an output (`WRK0106`). An existing job directory is `WRK0105`.
- **How a command gets its workers.** `Env.workers` holds the pinned set (an `Arc<Workers>` behind `dyn Any`, because `sc-kernel` cannot name the type) and `Env.scratch` holds the step's folder for job directories. `WorkerEnv::of(&env)` reads both, the job and the limits from the `worker.*` knobs. An empty slot or another type is `WRK0001` (with the `SC_WORKERS` hint), a missing scratch folder is `WRK0107`. A session sets both before each step. Its scratch root is a temporary folder that it owns; a run uses `<run>/work` instead. The step folder is `<root>/<step path>` (a step path has only dot segments, so it is a folder name). It is removed if it exists (a job directory left by an earlier run would be `WRK0105`) and created again, and a failure to do so fails the step with `IO0002`. A step that succeeds has its folder removed; a failed step keeps it. Nothing under `work/` reaches `events.jsonl`, the checkpoints or `report/`.
- **Environment.** The worker starts with a cleared environment plus `LC_ALL=C` and `TZ=UTC`, and the job directory as working directory. The same request gives the same response.
- **Budgets are semantic.** The exchange places the budgets in the request (arguments, or recipe text). `sc-worker` never invents one. Running out of a budget is a result, `Outcome::Exhausted`, not an error, so the same input exhausts at the same point on every machine.
- **The hang guard is not semantic.** `worker.hang_guard` (default 3600 s, non-semantic) is a wall-clock limit. Reaching it kills the worker and fails the step with `WRK0103`. It is the only use of wall-clock time in the crate, and it never reaches a result.
- **Cancellation by polling.** The runner polls the worker every 10 ms. On `Job::is_cancelled` it kills the worker's process group with SIGKILL (the worker runs in its own group, so its children die too), reaps the worker and returns `KRN0003`. A cancelled job does not start a worker.
- **No absolute paths.** No diagnostic message or payload holds an absolute path, so run outputs do not depend on the machine: job files are named relative to the scratch directory, and a manifest or worker binary by its file name. Paths under the scratch directory in the stderr tail are made relative too. Paths a tool prints outside the scratch directory (for example store paths) are the tool's own text and are not rewritten.
- **Failures keep the directory.** A signal exit is `WRK0102`, a missing declared output is `WRK0104`. A failure carries the last 4 096 bytes of standard error and the name of the job directory, relative to the scratch directory, in its payload (`job_dir`, never an absolute path, so run outputs do not depend on the machine) and keeps the directory. Success removes it.

## Evidence

- Spec section 11 (worker processes: pinned binaries, file exchange, budgets and the hang guard).
- Tests in `sc-worker` (`tests/worker.rs`, with the `sc-test-worker` binary): `echo_round_trips_stdin_and_files`, `budgets_are_passed_through`, `hang_guard_fails_the_step`, `cancel_kills_worker`, `cancelled_job_does_not_spawn`, `crash_is_wrk0102`, `diagnostics_have_no_absolute_path`, `exit_code_reaches_exchange`, `missing_output_is_wrk0104`, `bad_file_name_is_wrk0106`, `bad_task_name`, `bad_output_name`, `worker_env_of_env`, `missing_binary_is_wrk0101`, `existing_job_dir_is_wrk0105`, `env_is_cleared`, `digest_mismatch_is_wrk0003`, `unknown_worker_is_wrk0001`, `manifest_not_valid_is_wrk0002`, `identity_lists_version_and_digest` and `same_request_same_response`. The hang and cancel tests check that `/proc/<pid>` of the worker is gone. In `sc-app`: `step_env_has_workers_and_scratch`, `default_scratch_is_a_session_temp_folder`, `scratch_failure_fails_the_step` and `scratch_not_in_outputs`.

## Revisit when

- A worker starts a child that leaves the process group.
- A job needs a streaming exchange instead of files.
- The runner itself can die while a worker runs. The worker would keep running; `PR_SET_PDEATHSIG` would end it.
