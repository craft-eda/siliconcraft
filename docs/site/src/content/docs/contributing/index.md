---
title: Contributing
description: How to work in the repository.
---

## Development shell

All tools come from the Nix flake:

```sh
nix develop
```

Run single commands with `./dev <command>`, or `./dev .#synth <command>` for another shell of the flake. It is the same shell as `nix develop -c <command>`, but `nix develop` copies every tracked file into the Nix store for each commit and each changed tree, and `./dev` copies only the files the shells are made from.

## Build from source

All tools come from the Nix flake, including the Rust compiler. The compiler version matters: `craft-db` accepts only the release it was audited with, and the flake and `rust-toolchain.toml` both pin it. Without Nix, `rustup` reads `rust-toolchain.toml` and installs that release.

```sh
git clone https://github.com/craft-eda/siliconcraft
cd siliconcraft
nix develop
cargo build --release -p siliconcraft
```

This builds `target/release/siliconcraft`. A clean build of the command line (`cargo build -p siliconcraft` in the release profile, dependencies included) took 12.5 minutes on a 28 thread Linux host that was running other builds at a load average of about 100; an idle machine of that size is faster, and `time cargo build --release -p siliconcraft` gives the figure for yours. The binary is 158 MB and the `target` directory 1.6 GB after the build. Allow 5 GB of free disk for the build, plus the Nix store.

To run it without a checkout:

```sh
nix run github:craft-eda/siliconcraft -- --help
```

A build from source supports Linux x86_64, Linux aarch64 and macOS Apple silicon. macOS Intel is not tested and Windows is not supported.

### Run the example kit from source

The [example kit](/guide/getting-started/) has the designs, the cell library and the flow scripts of the guide. On Linux, build it with the command line in the `synth` shell, which has the SystemVerilog reader (the default shell has none, and `elaborate` fails there with `WRK0001`):

```sh
nix develop .#synth
cargo build --release -p siliconcraft
cargo xtask example-kit build
export PATH="$PWD/target/release:$PATH"
cd target/example-kit/siliconcraft-example-kit
siliconcraft run counter.tcl
```

### Steps that need Nix tools

Everything that runs in its own process works in a plain build: reading and writing design and library files, the library build, timing, placement, routing and the flows. A few steps start an external tool:

| Step | Linux release archive | Needs |
| --- | --- | --- |
| Reading SystemVerilog (`elaborate`) | works | the slang worker, which the archive carries |
| Reading a design of SystemVerilog and VHDL (`elaborate`) | needs Nix | the GHDL worker |
| The equivalence check | needs Nix | the slang worker and CaDiCaL; the tests also need certifaiger with lrat-trim |

The macOS archive carries no worker. On macOS, `nix build .#sc-workers` builds the slang worker and its manifest (without GHDL, which only mixed designs need and which nixpkgs does not build for macOS); set `SC_WORKERS` to its `workers.json` to read SystemVerilog. The `synth` shell, which also needs the equivalence tools, evaluates on Linux only. On Linux the `synth` shell of the flake provides every tool. Enter it with `nix develop .#synth` and the variables `SC_WORKERS` and `SC_EQUIV_TOOLS` point at the pinned tools; `siliconcraft` finds them there. A step that cannot find its tool fails with a diagnostic that names the variable. [Worker processes](/design/platform/worker-processes/) explains why the tools are pinned and run as separate processes.

## Agent worktrees

`.claude/settings.json` sets the Claude Code `WorktreeCreate` and `WorktreeRemove` hooks to `cargo xtask worktree create` and `worktree remove`, run in the main checkout. Create fetches `origin/main` (ten seconds; the cached ref when that fails), adds `.claude/worktrees/<name>` on a new branch `worktree-<name>` at `origin/main` and prints the path. Remove keeps the worktree (it exits non-zero with one line) when it has uncommitted changes, untracked files that are not ignored, or ignored files under `.scratch/`; otherwise it deletes the worktree, and its `worktree-*` branch when `origin/main` contains it. The hooks build `xtask` in their own `.claude/xtask-target`, so they never wait for a build of the checkout. If the branch `worktree-<name>` exists, create fails with a message.

## Build hosts

Builds and tests of agent worktrees and merges run as batch jobs of the site scheduler (LSF), not on the host the agent works on. `cargo xtask lsf` submits a command of the checkout to a small pool of build hosts; the scheduler picks a free one:

```sh
cargo xtask lsf -- cargo xtask ci                        # print the job id and the log path
cargo xtask lsf --wait -- cargo nextest run -p craft-db      # wait, print the end of the log, exit with the job
cargo xtask lsf --shell synth --cores 32 --mem-gib 96 --wait -- cargo xtask ci --full
```

The job runs the command in the checkout with `./dev .#<shell>` (default `default`). The checkout and the log (`target/lsf/<name>.<job id>.log`) are on the shared file system; `TMPDIR`, the target folder (`<scratch>/target/<checkout name>-<hash>`) and the build cache are on the local disk of the host. A later job of the same checkout on the same host finds its target folder; on another host the build cache of that host restores what it has. `--wait` looks at the job every 30 seconds.

The site values are local git config of the repository, never committed:

```sh
git config sc.lsf.profile /path/to/lsf/profile.lsf     # puts bsub on PATH, sets LSF_ENVDIR
git config sc.lsf.hosts "host1 host2 host3 host4"      # the pool; the job may land on any of them
git config sc.lsf.scratch /local/disk/<user>           # the same local folder on every pool host
git config sc.lsf.setup /path/to/env.sh                # optional: sourced first, e.g. puts nix on PATH
git config sc.lsf.queue <queue>                        # optional: unset means the default queue
git config sc.lsf.cacheSize 300GiB                     # optional: the store budget of each host
git config sc.lsf.remoteEnv /path/to/remote-cache.env  # optional: a shared S3 cache, see below
```

The memory request is given in GiB and converted to the unit the site sets in `LSF_UNIT_FOR_LIMITS` of `$LSF_ENVDIR/lsf.conf`. The scratch folder must be on a local disk: mbx refuses a store or target folder on NFS, and its restores are copy-on-write clones on a file system that has them (XFS with reflink, btrfs, APFS). A pool host needs a few hundred GB free there for the store and the target folders.

### Build cache

The dev shell builds through mbx, a Cargo build cache ([Build cache](/design/platform/build-cache/) gives the choice and the measurements), and carries it (`nix/mbx.nix`). It puts the Cargo shim of mbx first on `PATH` and unsets the sccache wrapper, so every `cargo` of the run, nested shells included, goes through mbx; the shell prints one line that names mbx and the store.

`SILICONCRAFT_BUILD_CACHE` picks the cache by hand:

| Value | Build cache |
| --- | --- |
| unset | sccache in a GitHub Actions job (`GITHUB_ACTIONS=true`), mbx everywhere else |
| `mbx` | mbx; the script of a batch job sets it |
| `sccache` | sccache |

Any other value, or an mbx that does not run, ends the shell with an error, never with a silent fallback to sccache.

- **Store.** `~/.cache/mbx` on a workstation, unless `MBX_CACHE_DIR` names another local folder; `<scratch>/mbx-store` on a pool host. All checkouts of the host share it, and mbx keeps it under its budget by itself. Put it on the file system of the checkouts, so that a restore is a copy-on-write clone.
- **Target folder.** The shell sets `MBX_TARGET_VIEWS=0`, so `target/` stays a folder of the checkout. With the default of mbx, `target/` is a link into its cache, and mbx deletes the least recently used ones, also while a program started from it runs.
- **Shared S3 cache.** The batch jobs read and write one when `sc.lsf.remoteEnv` names a settings file. The file is a shell file outside the repository that only you can read (`chmod 600`); a job refuses one that others can read or that lacks a required value:

  ```sh
  AWS_ACCESS_KEY_ID=<key id>
  AWS_SECRET_ACCESS_KEY=<secret>
  MBX_REMOTE_URL=s3://<bucket>
  MBX_REMOTE_NAMESPACE=siliconcraft
  MBX_REMOTE_S3_ENDPOINT=https://<host>
  MBX_REMOTE_S3_REGION=us-east-1
  SC_REMOTE_PIN_CERT=/path/to/endpoint.pem   # only when mbx refuses the certificate of the endpoint
  ```

  The log says `lsf: remote cache on`, or that it is off because it does not answer. It masks the key, the host and the bucket.
- **Inspect.** `mbx cache stats`, `mbx stats` and `mbx gc --dry-run`; on a pool host, run them there with `MBX_CACHE_DIR` set to the store.

### GitHub runner host

`dev` runs the GitHub runner. Its builds go through one sccache server, from the dev shell's sccache (the `nixpkgs` of `flake.lock`), as a user service. `RUSTC_WRAPPER` comes from the dev shell, which picks sccache in a GitHub Actions job: a small wrapper that runs an incremental compilation (a workspace crate in the dev profile, which sccache cannot cache) with rustc directly and every other call through sccache; a client that finds no server starts one itself (sccache has no setting against it), so the cache settings live in the sccache config file, which every server reads, and not only in the unit:

```sh
nix build --inputs-from . nixpkgs#sccache --out-link ~/.local/state/gcroots/sccache
```

`~/.config/sccache/config`:

```toml
# the registry folders of the user and of the runner, so that both share cache keys.
basedirs = ["/home/<user>/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f", "/home/<user>/actions-runner-siliconcraft/cargo-home/registry/src/index.crates.io-1949cf8c6b5b557f"]

[cache.disk]
dir = "/home/<user>/.cache/sccache"
size = 42949672960   # 40 GiB
```

`~/.config/systemd/user/sccache.service`, enabled with `systemctl --user enable --now sccache.service`:

```ini
[Unit]
Description=sccache server of this user
StartLimitIntervalSec=0

[Service]
Environment=SCCACHE_START_SERVER=1
Environment=SCCACHE_NO_DAEMON=1
Environment=SCCACHE_IDLE_TIMEOUT=0
Environment=SCCACHE_SERVER_PORT=4226
ExecStartPre=-/usr/bin/env -u SCCACHE_START_SERVER %h/.local/state/gcroots/sccache/bin/sccache --stop-server
ExecStart=%h/.local/state/gcroots/sccache/bin/sccache
Restart=always
RestartSec=1

[Install]
WantedBy=default.target
```

A client that started its own server while the service was down holds the port; `ExecStartPre` asks it to stop (it finishes its compiles for up to 10 s) before the service binds, and `Restart=always` with no start limit retries a start that loses that race. `SCCACHE_START_SERVER` is unset for `--stop-server`, which refuses to run with it. A server that hangs with clients waiting and no compiler running does not fail, so `Restart=always` does not restart it. The `sccache.service` unit and the config file are host setup: no command generates them.

The GitHub runner is a user unit too: `cargo xtask runner install [--target-dir DIR]` (`dev` uses `--target-dir /build/ci/target`). Its jobs use the host's sccache service (`Wants=sccache.service`, no port or cache of their own). The target folder is outside the runner's checkout (`_work/siliconcraft/siliconcraft`, which `actions/checkout` reuses for every run), so `install` names that checkout in the folder (`sc-source-tree`) when it names no tree yet, and the target claim of `cargo xtask ci` accepts the build already in it. The unit has a hard memory limit only (`MemoryMax=20G`, `OOMPolicy=continue`): at the limit the kernel ends the largest process and the job fails with that. A soft limit (`MemoryHigh`) would throttle the job instead: the runner stops answering GitHub ("lost communication") and systemd-oomd kills the whole unit.

## Checks

```sh
cargo xtask ci                  # changed crates and direct dependents tested, all dependents checked
cargo xtask ci --base <ref>     # the same, against another base than the merge base with origin/main
cargo xtask ci --quick          # the merge gate: cheap checks, clippy and rustdoc of the workspace, tests of the changed crates only
cargo xtask ci --recheck        # the cheap checks, clippy and rustdoc of the workspace, no tests
cargo xtask ci --full           # the whole workspace, the native workstation included
cargo xtask ci --no-test-cache  # run every test binary, also those whose content already passed
cargo xtask ci-times [--last N] # where the time of the recorded `ci` runs went (default 20 runs)
cargo xtask merge <branch>...   # land green branches on main with about one CI run
cargo xtask merge --status      # who is merging now, or `free`
```

A pull request runs `cargo xtask ci --light` on a GitHub-hosted runner (workflow `pr.yml`, a read-only token, no secret, also for forks): the steps that build no workspace crate (taplo, rustfmt, `cargo deny`, `cargo-machete`, layers, ratchets, the lint table and test target check, and the repository text checks: data sources, the digests of the [proofs of craft-lrat and craft-blast](/design/equivalence-check/lrat/#keeping-the-proof-true), vendor names, instance path names, conflict markers, trailers, no `pull_request_target` in the workflows, and the prose errors of the pages that git tracks), and gitleaks over the commits of the pull request. `cargo xtask ci --quick` is the gate of a merge (velocity before correctness): the steps that build no workspace crate, clippy and rustdoc of the whole workspace (`--workspace --all-targets --all-features`; rustdoc with private items, so a broken link in a crate that did not change is found too), and the tests of the crates that own a changed file, without their dependents. A workspace-wide change (`Cargo.lock`, the toolchain, `nix/`) does not widen the tests; the nightly `--full` run is the correctness net, and a failure there is fixed before other work. The feature variants, the isolated tests, parser coverage and the guide, help and docs steps are left to the affected and nightly runs. A push to `main` and a merge queue group run `cargo xtask ci --affected` against the previous `main` commit or the base of the group, on a standard VM that lives for the run (workflow `ci.yml`, see [CI VMs](#ci-vms)); the nightly workflow runs `--full` on such a VM, which runs the tests with the `nightly` profile of `.config/nextest.toml` (the slow tests that the default profile leaves out); the test cache keys and the JUnit report are per profile. The run maps the changed files (committed since the base, in the working tree and untracked) to crates, adds every crate that depends on them (normal, build and dev edges) and runs clippy and rustdoc with `-p` for that set. The tests run for the changed crates and their direct dependents only; the other dependents are built, checked and linted. The feature variants (`sc-app`: no default features, `tracy`; `craft-cli`: no default features, `highlight`; `siliconcraft`: no default features, `tracy`) are tested in the full run; an affected run only builds them, and only for a crate whose own files changed. It prints the selected crates, the tested crates and the reason for every skipped step. Format, layers, conflict markers, trailers, `cargo deny` and `cargo-machete` run in every mode; parser coverage runs in the affected and full modes only (when `xtask-stack` is selected), not in `--light`, `--quick` or `--recheck`. The guide examples, help examples and docs build run when `docs/` (the guide pages for the examples) or the `craft-cli` closure changed. A change under `xtask/`, `xtask-stack/` or `.github/` selects all non-workstation crates and the docs steps; changed GUI files and shared dependencies also select the affected workstation crates. A change to `Cargo.toml`, `Cargo.lock`, `nix/`, `flake.nix`, `flake.lock`, the toolchain files, `clippy.toml` or `.cargo/` selects the full run, and so does a file that belongs to no crate. Two changes are local: a root `Cargo.toml` change of package metadata or of the `members` and `default-members` lists only, and a `Cargo.lock` change that only adds or removes workspace crates or changes the dependency lists of workspace crates. The crates in such a lock change are selected as for a source change. Everything else in the lock stays full: any package from a registry or git source that is added, removed or changed, a path package that is no member, a lock that cannot be read, and the removal or rename of a crate folder. The lock does not record features, so a change of feature unification is not tracked here; the nightly full run covers it. Test binaries are cached: nextest runs only the binaries whose key (the binary bytes, the fixture files its tests may read, the nextest arguments and the test environment) has not passed before, and the run prints `cached: N binaries`. After a rebase most binaries are byte-identical, so a rerun is nearly free. The tests run with `--no-fail-fast` and nextest writes a JUnit report (`.config/nextest.toml`); a binary whose tests all passed is recorded even when another binary failed, so a retry reruns only the failed ones. A failed, crashed or flaky binary is never recorded, and the run still fails. The record is under `target/` and is per host. The native workstation crates (`sc-ui`, `sc-render`, `craft-ui-adapter`) are not default members: a plain `cargo build` or `cargo nextest run` skips them, and they build with `-p` or `--workspace`.

Every `cargo xtask ci` run measures its steps and prints a table at the end (also after a failure): wall time, CPU time of the child processes, the packages cargo compiled and found fresh, the sccache hits and misses, and the shares of compiling, testing and the rest. It appends one JSON line per run (host, commit and tree, selected crates, thread count, load average, the steps) to `sc-ci-times.jsonl` in the git common directory, which all worktrees of a host share and which is never committed; the newest 2000 lines are kept. `cargo xtask ci-times [--last N]` prints the last runs (default 20) and, per step, the median and maximum wall and CPU time and the median compiled packages. The sccache counters are differences of the server totals, so a build by someone else at the same time shows up in them. Nextest steps are read from its stderr, so the progress bar is not drawn and `fresh` is unknown for them.

`cargo xtask merge [--dry-run] [--no-wait] <branch>...` lands agent branches. In a dedicated worktree (config `sc.mergeWorktree`, default `.claude/worktrees/merge`, so its `target/` stays warm) it cherry-picks the commits of each branch that are not upstream onto `origin/main` and drops a branch that conflicts. Rust files use git's text merge (`*.rs merge=text` in `.gitattributes`, which beats a global driver such as mergiraf), so a conflicting `use` list fails the cherry-pick instead of being merged into broken code. It runs `cargo xtask ci --quick` once over the stack; on a failure it halves the batch to find the failing branches, drops them and lands the rest. If `origin/main` did not move, the head commit gets `[skip ci]` (CI passed on exactly the pushed tree) and is pushed, unless the batch changes docs inputs (the docs selection of `cargo xtask ci`): then `[skip ci]` is left out, one line says so, and the head commit gets the trailer `Local-CI: <tree hash of the head commit>` instead. If it moved, the stack is rebuilt on the new `origin/main`: when every branch still applies cleanly, only `cargo xtask ci --recheck` runs (the light steps and the same clippy and rustdoc, no tests) and the stack is pushed; a branch that conflicts is dropped, and a failing recheck sends the batch through the quick gate again. This is repeated at most three times. The GitHub run of a push to `main` asks `cargo xtask local-ci` whether the head commit names its own tree: if so, it skips `cargo xtask ci` and builds and publishes the docs site; if not (a direct push, a cherry-pick, a hand edit), it runs the affected check as for any push. Manual runs and the nightly run are unchanged. Anyone who can push to `main` can write the trailer, so it saves a redundant run among trusted pushers and is not an access control (the nightly full run is the backstop). A clean main checkout is then fast-forwarded. Each landed or dropped branch gets one line, with the reason for a dropped one, and a merge that dropped a branch exits nonzero. Commit messages are kept as written, except that the head subject gets `[skip ci]`, or the head commit gets the `Local-CI` trailer. A branch with merge commits is dropped; rebase it first.

After each run, landed or not, the merge trims `target/` of the merge worktree when it is larger than the limit (`--target-limit-gib`, default 150, on-disk bytes): it removes the incremental folders, which keeps every compiled unit, and the whole folder only if that is not enough (the next run then restores from the build cache). It prints one line with the sizes; `--keep-target` skips this. It always removes `target/doc` before the CI run.

Only one merge runs at a time per user and host, because all runs of a clone share the merge worktree, and a merge from another clone would move `origin/main` under a running one, which then tests again. A run takes an exclusive lock on a file `sc-merge.lock` in the common git directory (shared by every worktree of the clone) and then on one in `~/.cache/siliconcraft/merge/` (shared by all clones), and writes its branches, process id and start time (UTC) to `sc-merge.info` next to it. A second run prints `merge: waiting for the merge of <branches> (pid N, started hh:mm:ss UTC)` and blocks until the first ends; the operating system releases the lock when the process exits or crashes, so it never goes stale. `--no-wait` fails at once and names the holder. `cargo xtask merge --status` prints the holder, or `free`. Start a merge as a background run and wait for its completion notice; do not poll for it.

## Commits and issues

Commits use Conventional Commits with the area as scope, for example `feat(place): add Nesterov solver (#12)`. Issues are short and use the structure and labels in `docs/agents/issue-tracker.md`. The label set is on the Labels page.

## Docs

Docs describe the current state only. Reference pages are generated from code and files and are never edited by hand. To preview the site:

```sh
cargo xtask docs serve
```

`cargo xtask docs build` builds the static site into `docs/site/dist`. It fails when a file of the site is larger than 24 MiB: the deploy refuses a file above 25 MiB.

## The workstation in the browser

`cargo xtask web --out DIR --design NAME=CHECKPOINT` builds the wasm page of the workstation (`sc-ui` for `wasm32-unknown-unknown`, bound with the `wasm-bindgen` of the dev shell, which must be the version of `Cargo.lock`) and writes each design with `sc-ui --export-web` into `DIR/NAME/`. The folder is plain files for any static host; the page opens `?design=NAME`. `cargo xtask web --check` only checks that the browser build compiles; `cargo xtask ci` runs it when `sc-ui` changed. After its place-and-route sweep the workflow `bench-nightly.yml` builds the folder with the routed Ibex of the run and publishes it as the one commit of the branch `demo-site`; a Cloudflare Workers build deploys each push of that branch to [demo.craft-eda.org](https://demo.craft-eda.org) (`crates/sc-ui/web/wrangler.jsonc`), which is public. A run that fails or skips the sweep publishes nothing, and neither does one whose Ibex ended in an earlier attempt on another machine. The design is on the [Workstation in the browser](/design/tools-and-ui/web-workstation/) page.

## Scheduled benchmark runs

The workflow `bench-nightly.yml` runs the rtl-bench corpus benchmark on a Compute Engine spot VM when an input changed; a timer outside GitHub starts it every day at 07:17 UTC (`gh workflow run`, with a login that may dispatch workflows of this repository); `bench-merge.yml` merges the pull request with the results. The design is on the [Scheduled benchmark runs](/design/platform/scheduled-benchmarks/) page. The jobs other than `bench` run on the runner scale set `home`, which needs nix. The jobs `plan`, `cleanup` and (in `bench-merge.yml`) `merge` build into the `target/` folder of their own checkout (`CARGO_TARGET_DIR: target`), because the scale set's runners check out into different folders and the target claim refuses a folder that names another tree. sccache keeps the rebuilds cheap. The owner sets it up once, by hand, in this order.

### GitHub App

Create the App `siliconcraft-bot` and install it on this repository only. Permissions: Administration, Contents, Pull requests, Issues and Actions (write) and Checks (read). Generate a private key.

- Repository secret `BOT_APP_KEY`: the private key (the whole PEM file).
- Repository variable `BOT_CLIENT_ID`: the App's client ID (on the App's settings page).

### Google Cloud project

The project `siliconcraft-ci` and its billing link were set up in the console. The region is us-east1 and the zone us-east1-b. The commands ran in this order:

Shell variables used below.

```sh
PROJECT=siliconcraft-ci
REGION=us-east1
REPO=craft-eda/siliconcraft
REPO_ID=$(gh api repos/$REPO -q .id)
```

Select the project and enable the APIs.

```sh
gcloud config set project $PROJECT
gcloud services enable compute.googleapis.com iam.googleapis.com iamcredentials.googleapis.com sts.googleapis.com
```

Check that the machine types exist in the region, pick the zone and check the quotas of the region. The benchmark VM uses 16 vCPU and each CI VM 32, three at once: the quota needs 112 vCPU (the preemptible quota applies to spot VMs). Check the Hyperdisk Balanced capacity of the region too (`HDB-TOTAL-GB-per-project-region`): the benchmark VM has a boot disk of 50 GB and the cache disk of 100 GB, and each CI VM a boot disk of 200 GB, so the quota needs 750 GB. With less, `cloud vm create` fails with `QUOTA_EXCEEDED`.

```sh
gcloud compute machine-types list --filter="name~^n4d-standard-(16|32)$ AND zone~^$REGION" --format="value(name,zone)"
ZONE=us-east1-b
gcloud compute regions describe $REGION --format=json | grep -B1 -A2 N4D
```

The service accounts and their roles: the VM only writes logs; the launcher creates and deletes VMs, may run them as the VM account, and creates, reads and deletes the images of the family `sc-ci-cache` and the disks they come from (`compute.storageAdmin`).

```sh
gcloud iam service-accounts create sc-ci-vm --display-name="CI VM"
gcloud iam service-accounts create sc-ci-launcher --display-name="CI launcher"
VM_SA=sc-ci-vm@$PROJECT.iam.gserviceaccount.com
LAUNCH_SA=sc-ci-launcher@$PROJECT.iam.gserviceaccount.com
gcloud projects add-iam-policy-binding $PROJECT --member=serviceAccount:$VM_SA --role=roles/logging.logWriter
gcloud projects add-iam-policy-binding $PROJECT --member=serviceAccount:$LAUNCH_SA --role=roles/compute.instanceAdmin.v1
gcloud projects add-iam-policy-binding $PROJECT --member=serviceAccount:$LAUNCH_SA --role=roles/compute.storageAdmin
gcloud iam service-accounts add-iam-policy-binding $VM_SA --member=serviceAccount:$LAUNCH_SA --role=roles/iam.serviceAccountUser
```

The Workload Identity pool and provider for GitHub Actions on `main` of this repository and on the refs of its merge queue (`refs/heads/gh-readonly-queue/main/*`), never for a pull request (matched by the numeric repository ID, which a transfer or rename keeps), and the binding of the launcher account to it (no key). A provider that exists with the older condition (`main` only) takes the same condition with `providers update-oidc`:

```sh
COND="assertion.repository_id == '$REPO_ID' && (assertion.ref == 'refs/heads/main' || assertion.ref.startsWith('refs/heads/gh-readonly-queue/main/')) && assertion.event_name != 'pull_request'"
gcloud iam workload-identity-pools create github --location=global --display-name=GitHub
gcloud iam workload-identity-pools providers create-oidc siliconcraft --location=global \
  --workload-identity-pool=github --issuer-uri=https://token.actions.githubusercontent.com \
  --attribute-mapping="google.subject=assertion.sub,attribute.repository=assertion.repository,attribute.repository_id=assertion.repository_id,attribute.ref=assertion.ref" \
  --attribute-condition="$COND"
# An existing provider: the same condition in place.
gcloud iam workload-identity-pools providers update-oidc siliconcraft --location=global \
  --workload-identity-pool=github --attribute-condition="$COND"
NUM=$(gcloud projects describe $PROJECT --format='value(projectNumber)')
gcloud iam service-accounts add-iam-policy-binding $LAUNCH_SA --role=roles/iam.workloadIdentityUser \
  --member="principalSet://iam.googleapis.com/projects/$NUM/locations/global/workloadIdentityPools/github/attribute.repository_id/$REPO_ID"
```

The cache disk, with a weekly snapshot (about two kept).

```sh
gcloud compute disks create sc-bench-cache --zone=$ZONE --size=100GB --type=hyperdisk-balanced
gcloud compute resource-policies create snapshot-schedule sc-bench-cache-weekly --region=$REGION \
  --weekly-schedule=sunday --start-time=12:00 --max-retention-days=15
gcloud compute disks add-resource-policies sc-bench-cache --zone=$ZONE --resource-policies=sc-bench-cache-weekly
```

A billing budget with alerts at 50, 90 and 100 percent. The amount is the owner's choice and is in the currency of the billing account (`gcloud billing accounts describe $BILLING --format='value(currencyCode)'`); another currency is refused. The Budgets API needs a quota project, so it is enabled in the project and named with `--billing-project`.

```sh
BILLING=<billing account id>
AMOUNT=<monthly budget, for example 150CHF>
gcloud services enable billingbudgets.googleapis.com --project=$PROJECT
gcloud billing budgets create --billing-account=$BILLING --billing-project=$PROJECT \
  --display-name=siliconcraft-ci --filter-projects=projects/$PROJECT --budget-amount=$AMOUNT \
  --threshold-rule=percent=0.5 --threshold-rule=percent=0.9 --threshold-rule=percent=1.0
```

The image family `sc-ci-cache` needs no setup: the first green nightly run on `main` creates its first image, and until then the CI VMs boot the Debian image.

The provider name for the variable below is `projects/<NUM>/locations/global/workloadIdentityPools/github/providers/siliconcraft`, with `<NUM>` the project number from `gcloud projects describe siliconcraft-ci --format='value(projectNumber)'`.

### Repository variables

| Variable | Value |
| --- | --- |
| `BOT_CLIENT_ID` | the App's client ID |
| `GCP_PROJECT` | `siliconcraft-ci` |
| `GCP_ZONE` | `us-east1-b` |
| `GCP_WIF_PROVIDER` | the provider name above |

The secret `BOT_APP_KEY` is required. Three more secrets enable the buckets of Cloudflare R2 (the result files, the run folders, the rows and the snapshots of the designs that run; `bench results push`, `bench upload`, `bench rows` and `bench snapshot`); while any is empty the steps print a notice and skip. When all are set, the step `Check the storage` (`bench probe`) writes a small object to each bucket, reads it back, compares it and deletes it before the sweep starts, with the commands of the commit that is measured, and fails the job when that does not work:

- `R2_ACCOUNT_ID`: the account that owns the buckets `siliconcraft-public` and `siliconcraft-ci`.
- `R2_ACCESS_KEY_ID` and `R2_SECRET_ACCESS_KEY`: an object read and write key for these two buckets.

The domain `data.craft-eda.org` serves `siliconcraft-public` to anyone, which is how the docs build and the gate read the result files without a secret. The lifecycle rule of `siliconcraft-ci` (objects are deleted 30 days after they are written, so the run folders of a nightly can be read for 30 days) and the lock on the prefix `results/` of `siliconcraft-public` are set in the bucket rules, not in this repository.

### Running it by hand

In the Actions tab, run `bench-nightly` with `workflow_dispatch`. The inputs:

- `force`: run every target, whether or not its inputs changed. The first run, which fills the cache disk, uses it.
- `provisioning`: `spot` (default) or `standard`.
- `attempt`: the attempt number, `1` by default. The retry step sets it.
- `commit`: the commit to measure, the head of `main` by default. The retry step sets it to the commit of the first attempt. The VM runs the commands of that commit, so the plan job keeps it only when `bench/nightly-api` there holds the same number as in the workflow; else it measures the head of `main` and prints a warning (`bot pick-commit`).

Without `force`, a run with no changed input reports that and creates no VM.

When the spot VM is reclaimed, the next attempt of the same commit takes the finished rows (`bench rows down`) and, for the design that was running, the snapshot it kept in the private bucket (`--snapshots`, `bench snapshot`): the design goes on after its last long step instead of from its start. The row of such a design says `resumed`, has the times of both parts and is not compared with other runs for time; the time between the snapshot and the loss is in no row. A snapshot is used only for the same commit, target, thread count, tools and flow; any other case runs the design from the start and the log says why. The job summary says how many snapshot commands failed. Run `bench snapshot put|get|drop` with `--store-dir DIR` to try it on a folder, with no bucket.

## CI VMs

`ci.yml` (push to `main`, merge queue, manual) and `nightly.yml` run the gate on standard VMs of the project above. The three jobs `launch`, `ci` and `cleanup` have one task each:

- `launch` (hosted runner, workload identity) asks GitHub for a JIT runner config with the label `gce-ci-<run id>-<attempt>` (the App token of the benchmark workflow), runs `cargo xtask cloud vm create --profile ci` and waits for the runner to register. A stockout or the cap (below) stops the run with a message; a re-run later starts a new VM.
- `ci` runs on the VM, which takes this one job and shuts down. In `nightly.yml` it is the full gate and then the frontend check, on one VM: two of them beside the benchmark VM need 550 GB of disk.
- `cleanup` (hosted runner, `if: always()`) runs `cargo xtask cloud vm delete` for the VM that `launch` made, also when only this job runs again. The maximum run duration of the profile (2 hours) deletes a VM that `cleanup` missed.

The steps of `launch` and `cleanup` run in the dev shell `hosted` of the flake: the Rust toolchain, `gh` and `git`, with no kit and no test input. A download of test data that fails then neither stops a run before its VM exists nor leaves a VM running.

The profiles are a table in `xtask-cloud/src/profile.rs` (the command takes `--profile`, default `bench`):

| Profile | Machine | Boot disk | Cache disk | Run limit | VMs at once |
| --- | --- | --- | --- | --- | --- |
| `bench` | `n4d-standard-16`, spot | Debian 13 | `sc-bench-cache` | 4 h | 1 |
| `ci` | `n4d-highcpu-32`, standard | the newest image of the family `sc-ci-cache`, else Debian 13 (a note says so) | none | 2 h | 3 |

`create` lists the VMs with the label `profile=<name>` and refuses (`created=false`, `cause=cap` in `GITHUB_OUTPUT`) when the profile has its maximum running. A stopped VM does not count. The boot disk of a CI VM is deleted with it: nothing a run writes survives it, except through the image.

The cache image: after a green full run on `main`, the nightly workflow runs `cargo xtask cloud image create --profile ci --from <vm>`. It stops the VM, creates an image of its boot disk in the family `sc-ci-cache` and deletes all but the newest three images of the family. The image holds the Nix store, the cargo registry and the sccache folder (`/mnt/cache` on the boot disk). Only the nightly run on `main` writes it; queue and `main` runs only read it.

## Flow changes

A change of the flow (step order, repair rounds, margins, knobs, a target such as a clock period) makes the benchmark rows of a stage stop comparing with the rows before it. The change that makes it adds a file to `bench/flow-changes/`, named `<YYYY-MM-DD>-<short-slug>.toml` after the day of the commit. One file per change means branches never touch the same file. The fields are at the top level:

```toml
subject = "feat(opt): repair after the clock tree, margins on the limits, levels above dp_sinks split"
commit = "83e32526f10bb5a48e39b51ec68dbdede361aad1"
date = "2026-11-08"
text = "Four repair rounds after the clock tree with a 5 % margin on the limits; recovery in the first only."
stages = ["placement", "cts", "routing"]
```

- `subject`: the subject of the commit that changes the flow, exactly as on main. It finds the commit: `cargo xtask merge` cherry-picks a branch, so its hashes change at landing and its subjects do not. An entry in the commit that makes the change names that commit's own subject.
- `commit` (optional): the full hash of that commit, a cache. It is used when the history has it with the subject, and it picks one when several commits share the subject; a stale hash does no harm.
- `date`: the day of the commit, `YYYY-MM-DD`; it is the day in the file name.
- `text`: what changed, in one short sentence.
- `stages`: the stages of the benchmark pages whose numbers move, from `elaborate`, `synth`, `placement`, `cts` and `routing`: the stage where the change acts and every later stage it reaches.

No other field is read, and the folder holds no other file. The entries are ordered by day, then by the place of their commit in the history (older first); without `git`, by day, then by file name. `cargo xtask docs` finds every entry in the history of HEAD and fails, naming the file, when no commit has its subject or when several have it and no `commit` picks one, so a stale entry cannot silently mark nothing. It gives every run the changes its commit contains (`git merge-base --is-ancestor`). The page of a stage lists its changes under Changes and the rest, each with the first run that has it; the watchlists compare across the changes. The comparison with ORFS lists the changes of every stage. Without `git` the changes are listed and mark no run.

## Runnable examples

The rules for the guide pages (reader, examples, sections) are on [Writing the guide](/contributing/writing-the-guide/). The commands and outputs on the pages under `guide/` are run by `cargo xtask examples`, which is part of `cargo xtask ci`. A fenced block carries marker words after its language:

- ` ```sh run ` is executed from the repository root. Standard output and standard error are merged. `exit=N` is the expected exit status (default 0); a page can show an error with `exit=1`.
- ` ```text out ` (or `json out`) after it, with only blank lines between, is the expected output. It is generated: `cargo xtask examples --bless` rewrites it, and the check fails with a diff when it differs. `--bless` does not record an example that ends with an unexpected exit status, or that prints nothing where the page has an output; it fails and names them. An `out` block without a `run` block before it is an error.
- ` ```toml write title="out/flow.toml" ` is written to that path before the next `run` block. The path must be below `out/`.

Pages run in sidebar order in one folder, the ignored `out/`. A page that uses files of another says `requires: <page>` in its front matter. `--only <page>` runs one page and the pages it requires. The check needs `SC_SKY130_HD`, which `nix develop` sets.

The check is a guard against accidents, not a security boundary. A `run` line must start with `target/debug/siliconcraft `, `mkdir -p out`, `ls out` or an assignment from an allowed variable; `;`, `|`, `&&`, backticks and `$(` are rejected; redirections may only write to `out/`; a block that runs longer than 10 minutes fails (a guard against a hang). The rules, and the filter that replaces unstable text in the output, are in the module documentation of `xtask/src/examples.rs`.

The published site is [docs.craft-eda.org](https://docs.craft-eda.org). Successful CI runs on `main` publish the generated files from the docs build job to the `docs-site` branch, as one commit that replaces the previous one (the branch keeps no history). A Cloudflare Workers build deploys each push to that branch as static files; `wrangler.jsonc` and `.assetsignore` in `docs/site/public` come with the build and configure it. Cloudflare Access limits the site to the maintainers. Pull requests do not publish, and GitHub Pages is disabled. `craft-eda.com`, `craft-eda.dev` and `craft-eda.app` redirect to the same host and path on `craft-eda.org`, and `craft-eda.org` redirects to the docs.
