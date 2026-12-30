---
title: Scheduled benchmark runs
description: The rtl-bench corpus benchmark on a Compute Engine spot VM, with results merged through pull requests.
---

## Decision

The workflow `bench-nightly` is started with `workflow_dispatch` (inputs `force`, `provisioning`, `attempt` and `commit`): every day at 07:17 UTC by a timer outside GitHub that dispatches it, or by hand. When an input of the benchmark changed on `main`, the sweep `sc-pnr-sky130` runs on a Compute Engine spot VM and records its result file. It starts from the RTL, so there is no separate sweep of the elaboration or the synthesis. The result file goes to the public bucket and a pull request adds its entry (see "Result files"); it merges when `ci` passes. A start with no changed input creates no VM and no pull request.

The VM is a just-in-time (JIT) self-hosted GitHub runner. It registers for one job and then shuts down, so GitHub shows the logs and a lost VM shows as a failed job. Three commands do one job each, and no command wraps the work of another:

| Command | Job |
| --- | --- |
| `cargo xtask bench corpus stale`, `--summary` on `elaborate`, `synth` and `pnr` | Decide which targets are out of date; write a Markdown summary against the previous run. |
| `cargo xtask cloud vm create\|delete\|preempted` | Create and delete the VM; tell whether it was preempted. `--profile` (default `bench`, the benchmark VM; `ci` is the VM of the gate) picks a row of the profile table. It knows nothing about benchmarks. |
| `cargo xtask bot results-pr\|merge-check\|retry\|wait-runner` | The actions of the GitHub App `siliconcraft-bot`. |

`cargo xtask bench corpus` stays the only entry point of the benchmarks. The VM runs `bench corpus pnr --kit sky130 --nightly --record` as it is. `pnr --nightly` takes the variants of `bench/corpus/nightly.toml` (one list for each stage of `pnr-budgets.toml`: each variant runs to the end of its stage, and its row says which; checked on every read against the manifest and the periods). A variant joins the list by a line in that file; `--nightly` does not combine with `--variant`. The job has no limit of its own except the emergency stop of 20 hours (the VM is deleted then, `EMERGENCY_STOP_HOURS` of `xtask-cloud/src/profile.rs`, and the job timeout is the same number, checked by a test); the limits are those of each stage of each design, in CPU time. A failed step or a design over its budget fails that row only. Each design appends its row to `rows.jsonl` of the run folder when it ends and `bench rows up` sends the folder's head and rows to the private bucket under `nightly/rows/<commit>/`. The next attempt of a run that lost its VM measures the same commit (input `commit`, set by `bot retry --commit`), also when `main` has moved, but only when the commands of that commit match the workflow (see "Retry and the commit"); it takes these rows (`bench rows down`, `pnr --resume`) and runs the designs that have no row. A run that has no next attempt makes its result file from the rows in the bucket (`pnr-assemble`), pushes it and opens the pull request with the count of the designs missing.

```mermaid
flowchart TD
  cron["Timer outside GitHub at 07:17 UTC, or by hand"] --> stale["plan on home: bench corpus stale"]
  stale -->|"nothing stale"| green["Green, no VM"]
  stale -->|"stale targets"| jit["JIT runner config, label gce-spot-RUNID"]
  jit --> create["cloud vm create"]
  create --> wait["bot wait-runner"]
  wait --> bench["bench on the VM: pnr with --record"]
  bench --> store["bench results push: the result file to the public bucket, read back and checked"]
  store --> up["bench upload: place-and-route run folders to the private bucket"]
  up --> pr["bot results-pr opens the pull request with the entry"]
  pr --> ci["ci on the pull request"]
  ci -->|"success"| check["bench-merge: bot merge-check"]
  check -->|"all rules hold"| merge["Squash merge"]
  check -->|"a rule fails"| open["Comment, PR stays open"]
  bench --> cleanup["cleanup: cloud vm delete"]
  cleanup -->|"no result"| retry["bot retry"]
```

### Change detection

`bench corpus stale` reads the newest result file of each target under `bench/results/corpus/<target>/` (or its entry, see "Result files") with the types of the writers, so there is no second schema and no second target list. A target is stale when one of these holds:

- no result file exists;
- the newest result was made on a dirty tree;
- its `siliconcraft_commit` is not an ancestor of `origin/main`;
- a path of the inputs changed since that commit: `crates/`, `workers/`, `Cargo.lock`, `flake.lock`, `flake.nix`, `nix/`, `bench/corpus/`, `bench/flows/`, `xtask-stack/src/pulp/`;
- `--force` is given.

The recorded ORFS targets (`orfs-pnr-<kit>`, `orfs-front-<kit>`, `orfs-frontat-<kit>` of each kit with a reference flow) are checked by the same steps, with their own list of paths (`ORFS_INPUTS` in `pulp/pnr/orfs.rs`): `nix/` (the pins and builds of ORFS, OpenROAD and the corpus), `flake.nix`, `flake.lock` (the locked Yosys), `bench/corpus/` and `xtask-stack/src/pulp/`, the code that runs and judges the flow. Our crates are no input of a result of ORFS. Two inputs are narrowed to the kit and compared by content: its table in `bench/reference/synth.toml` (with the table it extends and its library table) and its values in the period rows of `bench/corpus/rtl-bench-periods.toml` (its periods, clocks, clock groups, and the keys the ORFS job reads: `cells`, `pnr`, `orfs_min_ps`, `orfs_best_ps`, `pnr_relaxed_ps`). A change of the table of one kit or of its periods leaves the targets of the other kits current. An error in the check of one ORFS target is the reason of that target and does not stop the check of the others or of the place-and-route target.

The ORFS targets only plan: `plan` prints them and writes `orfs=<targets that are stale>`, and the job `bench` follows `pnr` alone. It runs the shell of the synthesis flow, which has no `SC_ORFS` or `SC_OPENROAD`, and it runs our flow over the nightly list; a stale ORFS target is recorded by hand in the shell `.#ref` (`--flow orfs`, with `--front` or `--front-at` for the other two).

With `GITHUB_OUTPUT` set it writes `pnr` (true when the place-and-route target is stale), `orfs` (the stale ORFS targets) and `sha`, the `origin/main` commit of the planning step. The `bench` job checks out exactly that commit, which `--record` needs.

### Runners

`plan`, `cleanup` and the job of `bench-merge` run on GitHub-hosted runners; `bench` runs on the VM. `plan` keeps the build of the xtask stack in the Actions cache, written only by scheduled and manual runs on `main`. Every step takes its tools, `gh` included, from `nix develop`. The steps of `cleanup` that look up or delete the VM and start the next attempt use the small shell `.#hosted`, which has no kit and no test input.

### Start time

07:17 UTC is 02:17 in New York in winter and 03:17 in summer: the hours of least demand in the region of the zone `us-east1-b`, when a spot VM is least likely to be reclaimed. The workflow has no `schedule` trigger: GitHub creates the scheduled runs of this repository 6 to 8 hours after their cron time, which would move the start into the region's working day. A timer that is not part of GitHub or of this repository calls `gh workflow run bench-nightly.yml --ref main` at 07:17 UTC instead. A cold run takes 40 to 90 minutes, so it ends before the working day of the region starts.

### Login

The `plan` and `cleanup` jobs ask GitHub for an OIDC token. Workload Identity Federation (WIF) exchanges it: the pool `github` and provider `siliconcraft` accept the token only when the repository ID is that of `craft-eda/siliconcraft` (it survives a transfer or rename) and the ref is `refs/heads/main` or a ref of the merge queue (`refs/heads/gh-readonly-queue/main/*`) and the event is no pull request. The token then impersonates the service account `sc-ci-launcher`. No key is stored anywhere. The launcher account may create and delete instances and the images of the CI profile in the project `siliconcraft-ci` and may run the VM as `sc-ci-vm`, which holds only the log writer role.

### Retry ladder

`bench` has no result when the VM was lost or the run failed. The `cleanup` job deletes the VM, finds the cause (`stockout` when the create call found no capacity, `preempted` when `cloud vm preempted` names the instance, else `other`) and calls `bot retry`:

| Attempt | Provisioning |
| --- | --- |
| 1 | spot |
| 2 | spot |
| 3 | standard |
| after 3 | one issue labelled `C-bench-nightly`, or a comment on the open one |

The ladder applies to the causes `preempted` and `stockout`. The cause `other` (anything that is not a preemption or a stockout) is not retried: the run stays red and `bot retry` starts nothing.

`bot wait-runner` waits up to 20 minutes for the runner to register, so a VM that never registers fails the plan job instead of leaving `bench` queued.

### Schedule

The sweep of 2026-12-27 (41 designs, 8 threads each, one design at a time on 16 vCPU and 64 GB) took 12.6 hours: the 6 routed designs 1.8 hours (`cvfpu.full` 1.7 hours of them) and the 31 designs that stop at `synth` 10.8 hours, with about 2.8 threads busy on average. The sweep therefore runs the routed designs first, one at a time and alone, so their times stay comparable between sweeps, and then the designs that stop before placement up to 3 at a time, the longest first (`--jobs 3`; the rules, the reservation of memory and the per-step cap are in the [method](/benchmarks/corpus-pnr-method/)). The memory is admitted by sum, not by division: `occamy.q2c2` (22.9 GB recorded, 28.6 GB reserved) needs more than a third of the 56 GB, so it runs beside at most one small design. Measured on 2026-12-29 on the 28-core development host at a load of 17 to 19 (three designs that stop at `synth`, 8 threads each, back to back): `ita.default`, `cheshire.default` and `pulp_c910.default` took 1872 s one at a time and 667 s three at a time (2.8 times faster); the sum of their CPU times went from 4627 s to 4700 s (1.6 percent more) and the three netlists are byte-identical. The expected length follows from the rules, not from a forecast. The routed designs run alone, so their part stays at the recorded 1.8 hours. The other designs are packed three at a time within the memory total, so that part is at least the sum of the recorded wall times divided by 3 (10.8 hours, so 3.6 hours) and the larger of that and the longest design. A design whose newest row is not `ok` has no record: it reserves the whole total and runs alone, and it counts as the longest, so it starts first. Today that is `occamy.q2c2` and `xiangshan.minimal`, so the first nightly with the schedule runs them one after the other, alone, before the packing starts; once a nightly ends them `ok`, they have a record and share the machine. Of the designs with a record, `occamy.q2c2` and `redmule.default` are the largest in memory and leave room for one small design beside them. Sharing a core raises the CPU time of a design (2.8 threads busy on average, but 8 started), so each row records `beside`, and a row with designs beside it is not compared with the times of other runs.

**Budgets of shared designs.** A stage budget (`bench/corpus/pnr-budgets.toml`) guards against a run that does not end; it is not a measurement. The VM has 16 vCPU, which are 8 cores with two hardware threads each, so a design that shares the machine may use up to twice the CPU seconds for the same work: `redmule.default` used 97 percent of its `synth` budget when it ran alone. A design that is not alone in the schedule, in a sweep with `--jobs` above 1, gets every stage budget times 2 (`budget::SHARED_FACTOR`; the wall limit follows, being 4 times the budget). The class decides, never what happens to run beside it, so the budget does not depend on timing. A lone design keeps its budget exactly. The row records the budget that applied (`budget_cpu_s`) and the summary names it; nothing compares it with the file.

### Retry and the commit

The workflow file that a dispatch runs is the one of `main`, but the VM checks out the commit it measures and runs the xtask of that commit. A retry on an old commit would call commands that commit does not have (`bench rows`, `bench snapshot`, `bench results`, `--optional`, `--snapshots`), and every storage step would fail. The number in `bench/nightly-api` is the contract: the change that makes the workflow call a command older commits lack raises it. The `plan` job runs `bot pick-commit`, which keeps the requested commit only when `bench/nightly-api` at that commit holds the number of the workflow's checkout, and else measures the head of `main` with a warning; the rows of the first attempt stay in the bucket under their own commit and are not used. The rule needs no knowledge of which commands exist, and a commit that has the contract has every command the workflow calls.

### Storage check

The first step of `bench` after the checkout is `bench probe --bucket siliconcraft-ci --bucket siliconcraft-public --optional`, run with the commands of the measured commit. It writes a small object under `nightly/probe/` of each bucket, reads it back, compares the text and deletes the object. With the three secrets set a failure fails the job there, within minutes; without them it prints the notice of the other storage steps. A `--after-row` hook that fails stays a note in the sweep, and the sweep counts the failures: a `::warning::` line in the log, the job summary and the summary of the results pull request say how many rows were not copied out of the machine.

### Snapshots of a design that is running

The finished rows go to the bucket after each design, so a lost VM loses the design it was running. For a design that runs for hours that is the whole design. `--snapshots` of `bench corpus pnr` keeps the state of the running design in the private bucket, below `nightly/snapshots/<sha>/<design>/`, one snapshot per design, and the next attempt of the same commit goes on after the last long step.

**When.** After a step ends the harness adds its wall time to the time since the last snapshot of the design; at 900 s (`--snapshot-every`) the next snapshot is taken. The rule needs the step times only, no list of designs: a design that runs in minutes never takes one, a placed design takes one after each long step. The snapshot is of the step that just ended, so a step that is longer than the limit is lost with the machine and the time of the steps in between is the most that is lost besides it.

**What.** The run folder of that step (the checkpoint, which holds the whole database, and what the step after it reads), `out/`, the step logs and `flow-floorplan.toml`, and one file with the identity and the state the steps before carried: the rows of the steps, their outputs, the CPU and wall time spent in each stage and the results the row takes from the logs of the steps (clock tree, route, antenna). The flow file and the knobs of the design are not in it: `prepare` writes them again from the same inputs, and the identity holds their hash. The step after the snapshot reads only the run folder before it (`step_argv`), so nothing older is needed (the run folders of the other steps are not copied).

**How.** The harness stages the folder in the folder of the design: the run folder of the step is linked, not copied (a step writes its run folder once, and the sizes and times of the linked files are compared after the upload; a snapshot whose files changed is deleted), the rest is copied. Then it starts `bench snapshot put` as a child process at low priority (`nice`) and the next step starts at once; the staging is the only wait (a link for each file of the checkpoint folder and a copy of `out/`). A design has at most one upload at a time: a step that ends while one runs takes none. The upload is at most one hour (`UPLOAD_LIMIT_S`); a design that ends stops its upload, because its row is about to be stored. A failed command, an upload past its limit, a staging error and a link in the folder are counted and shown at the end of the sweep like the failed row hooks (`::warning::`, the job summary and the summary of the results pull request), and never fail a design.

**Storage.** `bench snapshot put` stores each file compressed with zstd, one at a time through a temporary file (the disk holds one compressed file beyond the staged folder), as `<seq>/files/<path>.zst`, and then `<seq>/manifest.json` with the bytes and SHA-256 of each file. The manifest is the commit of the snapshot. Only after it is stored are the older snapshots deleted, the manifest first, so a VM lost in the middle of an upload leaves the old snapshot whole, and a folder without a manifest is half written and never used. `get` takes the newest snapshot whose files all come back with the bytes and SHA-256 of the manifest (it falls back to the one before, which a crash between the manifest and the deletes can leave), and leaves the folder empty with a note when none does. `drop` deletes every snapshot of the design. The paths of a manifest are checked (no `..`, no absolute path), and a link in the staged folder is refused.

**Resume.** Before a design starts, `get` fills a folder; the harness uses the snapshot only when its identity is the one of this run: the design, the commit, the tree state, the target, the thread count, the tools (the workers and the lock file), the hash of the flow file and the knobs, and the hash of the step list. Any difference, a failed command, a folder that is not whole or a run folder that is not empty starts the design from its first step with a note that names the difference; it is never an error. The files go into the run folder and the loop goes on with the step after the snapshot, with the carried rows, outputs and spent times. Only the plain flow with one run takes and uses snapshots (not the front modes, the arms, `--compare`, `--keep-steps`, `--rtl-trace` and `--equiv`, which read more than the run folder of the last step).

**The row.** A resumed design has the steps of both parts, so its row looks like one run, and says `resumed` (`after_step`, `earlier_wall_s`, `earlier_cpu_s`). The wall time, CPU time and phases of its steps are those of the two machines. The CPU time of the first part counts against the stage budgets: a design that spent 90 s of a stage of 100 s before the snapshot has 10 s after it. The time between the snapshot and the loss of the machine (the step that was running, and the steps after the snapshot that finished) is in no row. The changed list and the phase check never compare the times of a resumed row, as for a row with designs beside it, and the notes of the sweep name the resumed designs. The netlist, the metrics and the checkpoint hashes are those of a run that was not interrupted: a test kills a design and runs it again from the snapshot only (see Evidence).

**After the row.** When the row is out of the machine (`--after-row` succeeded) the harness runs `drop`, so the bucket holds a snapshot for the designs that run only. A row that did not get out keeps its snapshot. The lifecycle rule of the bucket deletes what stays.

**The 30 s warning.** Compute Engine warns about 30 s before a preemption. Nothing here depends on it: a snapshot is taken at the end of a step and is complete or not used, so a loss at any time leaves the last whole one.

### VM life

The VM is named `sc-bench-<run_id>-<attempt>-<run_attempt>`, which is also the JIT runner name, so a manual re-run of failed jobs asks for a new runner. Its startup script ends with `shutdown -h now`. A shutdown from inside the guest only stops the VM: the termination action `DELETE` applies only when Compute Engine stops it, on a preemption or at the end of the maximum run duration of 20 hours (the emergency stop). The `cleanup` job's `cloud vm delete` is what deletes the VM; preemption and the emergency stop are the backstops. A stopped VM keeps the cache disk attached, so `cloud vm create` first reads the users of the disk `sc-bench-cache`: it deletes an instance named `sc-bench-*` that still holds it, waits for the delete and prints its name, and fails naming any other instance that holds it.

The nix profile of `runner` lives on the cache disk, at `/nix/var/nix/profiles/per-user/runner/profile`. A single-user install for a user other than root puts the profile in `~/.local/state/nix/profiles`, which is on the boot disk and lost on every boot, unless `~/.nix-profile` already is a link; then nix uses its target (nix 2.35.6, `getDefaultProfile` in `src/libstore/profiles.cc`). So the startup script creates the profile folder, owned by `runner`, and the link on every boot before the install. nix is installed when the marker `/mnt/cache/.nix-installed` or `bin/nix` of the profile is missing. The JIT runner has no `.path` file (only `config.sh` writes one), so a job step gets the PATH of the runner process, which the script starts with the profile's `bin`. Profiles under `/nix/var/nix/profiles` are garbage collector roots.

### Cache upkeep

`bench` starts with `cargo xtask cache --gcroots --synth` and ends, whatever happened, with `nix-collect-garbage --max-freed 50G`. The gcroots keep the live closure, so the collection removes only store paths that no run needs. `CARGO_HOME` and `SCCACHE_DIR` are on the cache disk and the build goes into `target/` of the checkout; the dev shell sets `RUSTC_WRAPPER` to its sccache wrapper (incremental compilations bypass sccache).

### Run folders

The VM is deleted after the run, so the step logs, `*.output.json`, `phases.json`, netlists, DEFs and the last checkpoint of each variant (`out/corpus/<sweep>/<variant>/`) would be lost. The step `Upload the run folders` of `bench` uploads them (`--target sc-pnr`). It runs after the sweeps, also when one failed, and never fails the job (`continue-on-error`). With `--optional` it prints a notice and copies nothing when one of the secrets `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID` and `R2_SECRET_ACCESS_KEY` is empty, as in a fork; so do the other steps that use the buckets (`bench rows`, `bench results push`).

There are two buckets of Cloudflare R2. `siliconcraft-public` is read by anyone at `https://data.craft-eda.org/<key>` (no listing, any origin) and holds the result files. `siliconcraft-ci` is not public and holds the run folders and the rows. The S3 endpoint is `https://<account id>.r2.cloudflarestorage.com` and the region `auto`. The commands read the three variables from the environment and give them to `rclone` through its own variables (`RCLONE_S3_*`), so neither a key nor the account id is in an argument or a message; `R2_ENDPOINT` replaces the endpoint, for a local S3 server in a test.

`cargo xtask bench upload [--sweep ID]... [--target TARGET]... [--stamp STAMP] [--optional] [--dry-run]` copies every regular file below the selected sweep folders (a `.log` or `.json` file as `<name>.zst`, see below) to `s3://siliconcraft-ci/nightly/<stamp>/<sweep>/...`. With neither `--sweep` nor `--target` it takes every sweep folder `out/corpus/<UTC stamp>-<target>`; `--target T` keeps the sweeps whose target (the part after the stamp) is `T` or starts with `T-`, so `sc-pnr` is `sc-pnr-sky130` and `sc-pnr-asap7` and not `sc-pnr2`, and with `--sweep` a sweep must meet both. The sweep folders of the run are those that are there: the VM is fresh, so these are the sweeps of the run, and a sweep that failed before it wrote its result file is included. The stamp is the oldest stamp of the sweeps unless `--stamp` is given. After the folders it writes `index.tsv` (path, uploaded bytes, SHA-256 of the uploaded file and original bytes per file, tab separated, paths relative to the prefix); a prefix with an `index.tsv` was copied completely. It prints the prefix, the file count, the uploaded bytes and the original bytes; `--dry-run` prints the keys with both sizes and needs no credentials.

**Compression.** The logs and `*.output.json` files are text and are most of a synthesis sweep. Every file whose name ends in `.log` or `.json` is compressed with zstd (level 3) into a temporary folder, one file at a time and streamed, so memory does not grow with the file, and goes as `<name>.zst`; every other file (netlists, DEFs, checkpoints) goes as it is. The key of a compressed file ends in `.zst` and the index lists the bytes and SHA-256 of that object. `rclone` copies the plain files of a sweep by a list of their names and the compressed files from the temporary folder. `--dry-run` compresses too, since its sizes are those of the objects. The compressor is the `zstd` crate (MIT or Apache-2.0, 0.13.4, maintained by the zstd-rs project), the one `sc-tiles` already uses, so no new package enters the lock file and the nightly shell needs no extra tool; the zstd command-line tool would have needed an addition to `flake.nix`. A reader decompresses with any zstd tool. The prefix is also a line of the body of the results pull request (`bot results-pr --artifacts`). The bucket `siliconcraft-ci` is kept for 30 days, which is the retention.

### Merge rule

The workflow `bench-merge` runs after a successful `pr` run on a branch `bench/nightly-*`. `bot merge-check` passes only when all of these hold:

- the head branch matches `bench/nightly-<YYYYMMDD>-<HHMMSS>`;
- the author is `siliconcraft-bot[bot]`;
- it changes at least one file, and every changed path is under `bench/results/`;
- the head commit has a successful `light` check run.

Then the workflow squash-merges and deletes the branch. A design that fails is a row whose failure class (`<step>/<code or status>`) must have an issue in the file's `issues` map; the harness writes the map empty, so a sweep with a new failure class fails `ci` (`the_recorded_sweeps_parse_and_name_their_failure_classes`). `bench-merge` then does not run and the pull request stays open until someone adds the issue to the file or closes it. Otherwise it comments the first failing rule and leaves the pull request open. `bot results-pr` starts the branch at the current `main` of the remote and adds only the new entries (or, when no bucket was reachable, the result files), which record the measured commit themselves. GitHub compares the workflow files of a new branch with the default branch, so a branch on the measured commit would look like a change of the workflows once `main` changed one, and the App, which has no `workflows` permission, may not push it. A `main` that moves after the push does not block the merge, because the pull request only adds files. Merging is a workflow because `main` has no branch protection or rulesets, so there are no required checks for native auto-merge to wait on. The pull request is opened with an App token, because one opened with `GITHUB_TOKEN` does not trigger `ci`.

### Result files

A recorded run is in one of two forms. The result file `bench/results/<suite>/<target>/<stem>.json` is the form every writer produces. The entry `<stem>.toml` in its place is the form that keeps the repository small: it names the file by its SHA-256, and the text of the file is an object of a store, `results/<sha256>.json.zst` (zstd). The name is the content, so an object never changes and a second push of the same text writes nothing. Every reader goes through one module (`xtask-stack/src/result_store/`): it lists a folder in both forms, and a run that is in both forms is an error that names both files, so a move is never half done. A reader that goes over a folder to carry issues or to choose the previous run (`runs_in`) skips an entry that does not read with a note, so one bad entry does not hide the other runs of the folder.

An entry has the target, the date of the stamp, the SHA-256 and size of the text, and the fields a reader needs without the file: the commit, the dirty flag and the host id when the file has them, the number of designs that passed and failed (from the `status` of its rows), and `issues`, the map from failure class to issue. Only what a reader needs without the file is copied, or what people edit. `issues` is edited in the pull request that names a new failure class, so the map of the entry is the one in force: the text a reader gets for an entry has that map in place of the map of the file, and is the text of the file unchanged when both are equal. The writers still produce the file, with the map carried from the newest earlier run (`carried_issues`, which takes it from an entry without reading an object).

An entry without an `issues` key leaves the map of the file as it is for a reader of the text, and carries no issue for `carried_issues`; the tool writes the key whenever the file has it. The tests that parse every recorded run (the issue table, the build of `benchmarks.json`) read the objects, so a gate run on a checkout with entries reaches the store, which needs no secret (see below).

`bench corpus stale` and the carry of the issues read the entries only, so they need no address and no network. The docs build (`benchmarks.json`), the summary of a run against the previous one and the tests that parse recorded files read the object, by need:

- The address of the store is `address` in `bench/result-store.toml`: `https://data.craft-eda.org`, the public bucket, or a folder; the variable `SC_RESULT_STORE` replaces it. An empty address is an error that names the run and says where to set it. The file is an input of the docs build, so a changed address is never pushed with `[skip ci]`. Objects are fetched with `curl` (the dev shell has it; the example kit is fetched the same way), so no HTTP crate is added.
- The cache is `<user cache folder>/siliconcraft/bench-results/<sha256>.json.zst` (`SC_RESULT_CACHE` replaces the folder), shared by all worktrees. A download goes to a temporary file in that folder and is renamed when its size and SHA-256 are right, so two builds that fetch at once never see a half file. The VMs of the gate keep the folder on their cache disk (`SC_RESULT_CACHE=/mnt/cache/bench-results`), so a run fetches only the objects that are new. The checksum is checked again on every read of the cache; a cache file that fails is removed and fetched again. The size of an entry only limits how much is read, it never sizes a buffer.
- A wrong checksum, a missing object, no network and no address are four errors. Each names the run (the path of the entry) and what to do: `cargo xtask bench results push <file>` for a missing object, `cargo xtask bench results fetch` to fill the cache where the network is up.

`cargo xtask bench results push [FILE...] [--new] (--to DIR | --bucket NAME) [--remove] [--optional]` compresses each file, puts the object in a folder or, with `rclone` and the R2 variables, in a bucket (an object that exists is left as it is), reads the object back from the store, checks its size and SHA-256 against the entry and only then writes the entry beside the file. With `--remove` the file goes after that check, so a file whose object is not proved stays in the tree and the pull request carries it. Every file is tried; the command names each one that failed and exits with an error. `--new` adds every result file under `bench/results` that git does not track, which is what a sweep has just recorded. The nightly pushes to `siliconcraft-public`, whose objects stay: the write key cannot change the rules of the bucket. `fetch [PATH...]` puts the objects of the entries below the paths (default `bench/results`) in the cache. The zstd, SHA-256 and `rclone` code is the one of `bench upload` (`xtask-stack/src/object_io.rs`).

### Tracking, not gating

The sweeps run without `--equiv`. This deviates from the rule that a benchmark netlist that is not proved equivalent fails CI, on purpose: these runs track results over time and are not the sign-off gate. A design that fails to elaborate or synthesise, or times out, is a row of the result file. The job fails only on an infrastructure error: the VM, nix, the build, a result file that does not parse, the push or the pull request. Adding a target (placement, CTS, routing, or `sc-synth-equiv-sky130`) is one more entry in the target list of `bench corpus`.

## Crate choice

The `cloud` commands are the package `xtask-cloud`, forwarded by the driver like `xtask-stack`. They use `google-cloud-compute-v1` 4.1.0 (features `instances`, `disks`, `images`, `global-operations` and `zone-operations`) and `google-cloud-auth` 1.18.0, both from googleapis/google-cloud-rust (Apache-2.0, maintained by Google, GA since 2025-12, released 2026-10) and `tokio` (current-thread runtime, `rt` and `time` only). They fit because they give typed requests for exactly the calls they make and read the credentials file of the WIF login. `gcloud` at run time is rejected: it is a large install on every runner, its output is text to parse and the error of a stockout would be a string. The package is separate because the crates bring an async runtime and an HTTP and TLS stack that the driver and `xtask-stack` do not build, so the driver keeps starting in seconds.

The upload uses `rclone` (MIT, release 1.75, maintained, in nixpkgs; the dev shell `nix develop .#nightly` adds it). It has a Cloudflare provider with a custom endpoint, and uploads large files as multipart streams: with 4 files at a time, 4 parts in flight and 16 MiB parts, its memory is at most about 256 MiB however large a checkpoint is. The remote is a connection string and the key comes in the environment, so there is no config file and no secret in the command line. The Rust crates for S3 (`aws-sdk-s3`, `rust-s3`) would add an async runtime, a TLS stack and our own multipart and proxy code to `xtask-stack` for the same result.

A stockout shows on the finished insert operation, not on the call. `create` then writes `created=false` and `cause=stockout` to `GITHUB_OUTPUT` and exits 0. With `--fallback <model>`, a stockout of a different first model is followed by one more attempt with the fallback, same name, label and JIT config; the cap and other errors never fall back. A created VM writes `provisioning=<spot|standard>`. The benchmark workflow passes no fallback and retries across runs.

## Evidence

- `main` has no branch protection or rulesets: maintainers and their agents push to it directly with `cargo xtask merge`.
- Bench pages are generated from `bench/results/**.json`, so a results-only pull request updates the docs with no page edit.
- Scheduler delay: the 14 scheduled runs of `nightly` (cron `17 2 * * *`) from 2026-10-28 to 2026-11-10 were created between 08:29 and 09:58 UTC, all first attempts.
- Start time: Google publishes no spot reclaim rate by hour; reclaims follow demand in the region. The one reclaim seen so far was at 15:11 UTC on 2026-11-10 (run 42833754829), a weekday morning in the region's time zone.
- Runners: on 2026-11-10, with one host runner shared with `ci`, `cleanup` of run 42850313166 waited 55 minutes (17:45 to 18:40 UTC) to delete a VM that had finished.
- The last recorded `sc-synth-sky130` sweep (2026-11-03) had 20 designs and about 3600 s of summed wall time on a 16-thread, 64 GB host, with step caps of 1800 s CPU, 7200 s wall and 12 GiB.
- Machine choice, measured on 2026-11-10. That sweep used 1.57 threads per design on average (5642 s CPU over 3603 s wall) and peaked at 11.5 GB (redmule). The sweep of 2026-12-27 (41 designs, 8 threads each, one design at a time) took 12.6 hours.
- `n4d-standard-16` (AMD Turin, 4.1 GHz maximum boost) had the lowest spot price among the types with the fastest threads: about 0.18 USD per hour in us-east1. The source is the price list at gcloud-compute.com, read on 2026-11-08. For comparison, `c3d-standard-16` costs 0.17 USD per hour in us-central1 and 0.46 USD per hour in europe-west4, and `c4d-standard-16` 0.32 USD per hour in us-central1.
- The `ci` profile (the VM of the gate, `ci.yml` and `nightly.yml`) uses `n4d-highcpu-32` (32 vCPU, 64 GB): the same family and zone as the benchmark VM, so the Hyperdisk boot disk and the quota apply. 32 vCPU (16 cores): an affected run over all 84 headless crates on a 28-thread host (2026-12-12, wall 1848 s, CPU 22534 s) kept about 19 threads busy building the test binaries and 23 running them. 64 GB rather than the 128 GB of `n4d-standard-32`: the same run passes on a host with 62 GB that other jobs share. A run that runs out of memory on the VM would change it back. It has no cache disk: the boot disk comes from the newest image of the family `sc-ci-cache` (Debian 13 until the family has one), is deleted with the VM, and `/mnt/cache` is a folder on it. Three VMs of the profile run at most at once and each ends after two hours at the latest.
- N4D supports only Hyperdisk, so the boot and cache disks are Hyperdisk Balanced. The cache disk (100 GB, zone us-east1-b) holds the `.#synth` closure (4.1 GB), the sccache folder and the cargo registry (1.1 GB). The cache is kept between runs; a weekly snapshot protects it.
- Size of a run folder, measured on 2026-11-14 with `bench corpus pnr --variant spi_host.default --kit sky130` and `bench upload --dry-run`: 127 files and 92.4 MB, 126 of them (92.3 MB) in the variant folder. Five files hold 90 % of it: `routed.def` 32.6 MB, the checkpoint `timing_route.sckpt` 30.1 MB, `placed.def` 10.5 MB, `design.guide` 7.5 MB and `drc_before.log` 5.8 MB.
- Size of the recorded runs, measured on 2026-12-28 on a temporary copy of `bench/results/`: 62 result files, 50,518,444 bytes. As entries they are 16,255 bytes in total (about 260 bytes each). `benchmarks.json` built from the entries and a folder as the store is byte-identical to the one built from the files, with every file moved and with every second file moved (test `the_recorded_runs_as_entries_build_the_same_benchmarks_json`).
- Snapshots, measured on 2026-12-29 on a shared 64 GB host (load average 10 to 20), with `--snapshot-every 120` and a folder as the store (`bench snapshot --store-dir`), release `siliconcraft`, sky130, synthesis stage only. `ibex.full` (4 threads): three snapshots of 26.6, 53.0 and 54.1 MB staged, 3.0, 6.2 and 6.4 MB stored (zstd level 3, 8.4 to 8.9 times smaller), 22 to 38 files. `cva6.default` (169 k cells, 8 threads): snapshots of 50.9 MB (6.6 MB stored) after `opt` and 81.0 MB (10.9 MB stored) after `check`; `bench snapshot put` to the folder took 0.20 s and 0.36 s, `get` of nothing 0.01 s, the staging that the next step waits for 0.00 s (links and a small copy). The stored size is about 0.13 KB per cell of the design, and the staged size 0.48 KB per cell, so a design of 1 M cells has a snapshot of about 0.5 GB staged and 65 MB stored; its staging is a link for each file and a copy of `out/` (the netlist), which is the part that grows. The upload rate to the bucket is not measured (the key is not on the machine that measured); taking 50 MB/s for one upload and three designs at once, the snapshots above are 0.2 s each and the one of 1 M cells 1.3 s, and an upload of a design at the routing stage (its run folder is 92 MB, see above, and the checkpoint 30 MB) is a few seconds. At 900 s between snapshots the upload time is far below the time it replaces.
- Kill test, 2026-12-29: `bench corpus pnr --variant spi_host.default --to synth --threads 4 --snapshots ... --snapshot-every 0` with a folder as the store, the process group killed with SIGKILL when `map` had ended, the run folder deleted, the same command run again with the store only. The store had snapshot 9 (taken after `datapath`) whole and snapshot 10 without its manifest, which was not used; the second run printed that it resumed after `datapath`, ran the nine steps `map` to `flatten`, and its `netlist.v` and `run-flatten/checkpoints/flatten.sckpt` have the SHA-256 of the files of an uninterrupted run in an equal folder. Its row has 18 steps, `resumed` and the summed CPU time (17.4 s, of which 11.7 s before the snapshot, against 22.4 s for the uninterrupted run, whose steps ran at another load); after the row the harness deleted the 44 objects of the snapshots.
- Tests of the storage side and the harness side (`src/bench_snapshot.rs`, `src/pulp/pnr/snapshot.rs`) are written to fail: the identity of every field, a corrupt, cut off, missing and foreign object, a manifest with a path outside the folder, a store that fails its nth put, a half snapshot, a staged file that changes during the upload, a link in the folder, a failing command, one upload at a time, the budget of both parts and a process of the test binary killed in the middle of a step and resumed in a new folder.
- Tests are pure and written to fail first: the stale decision on temporary git repositories, the merge rule, the retry ladder, the summary text, the commit subject, the instance request for spot and standard, and the stockout classifier, and the key layout, index lines, sweep selection and dry-run text of `bench upload`.

## What would change it

- A store that needs a login to read: the fetch moves from `curl` to a client that signs requests, and the address file names the credential.
- Many more runs per checkout than the docs build reads: the build fetches only the runs a page draws, instead of all of them.

- A rate of reclaims so high that the snapshots are taken too late to matter, or checkpoints that stop being whole after the step that wrote them: the interval, or the use of links, changes.
- Designs that run placement or later taking most of the sweep time with a step longer than the interval: the snapshot moves inside the step (a step that stores its state while it runs).
- GitHub creating scheduled runs on time: the outside timer is replaced by a `schedule` trigger.
- A paid GitHub plan with native auto-merge: the `bench-merge` workflow goes away.
- Reclaims that cluster at another hour in the cause records of the runs: the start time moves.
- A run longer than a spot VM usually survives: the first attempts use standard provisioning, or the sweep is split by target.
- Equivalence becoming part of the scheduled sweeps: the sweeps get `--equiv` and the tracking-only rule goes.
- A sweep that needs more than one VM at a time: the single read-write cache disk becomes one disk per VM.

## Extension points

| Point | Where | Change |
| --- | --- | --- |
| A further target | the target list of `bench corpus` | `stale` and the workflow read the new subcommand; add a step guarded by its `stale` output. |
| Another cloud job | `xtask-cloud` | `cloud vm` takes no benchmark input, so a scheduled fuzz run can use it. |
| Another bot action | `xtask/src/bot/` | The App has general permissions; add the action as a `bot` subcommand. |
