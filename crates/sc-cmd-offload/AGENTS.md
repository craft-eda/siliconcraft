# sc-cmd-offload

## Purpose

Layer 4, a command crate (`command-layer` in `xtask/layers.toml`). Holds the offload commands (`offload.submit`, `offload.attach`, `offload.status`, `offload.fetch`, `offload.cancel`, `offload.clean`, `offload.hosts`) over `craft_worker::offload`, and the reading of the host configuration and the engine manifests (`config.rs`, TOML). `register(reg)` adds the commands; `sc-app` registers it (`registry::entries`).

- Depends on `craft-api`, `craft-kernel`, `craft-worker`, `serde`, `serde_json`, `schemars` and `toml`. Never `sc-app`.
- Codes: none of its own; the commands raise the `WRK02xx` codes of `craft-worker`.
- Reference pages: `formats/offload.md` (configuration, engine manifest, job contract). Design: the offload section of `design/platform/worker-processes.md`. Guide: `guide/working/threads.mdx#remote-jobs`.
- Test: `./dev cargo nextest run -p sc-cmd-offload`; the commands end to end are the help examples (`cargo xtask help-examples`), on a host of this machine with the engine `sc-test-engine` of `craft-worker`, which the help examples build. `poll_s` of 0 is refused before anything is sent (`WRK0218`).

## Invariants

- The commands change nothing in the design (queries). They write files only under `out` (fetched outputs and `result.json`).
- The host configuration is the `config` parameter, else the file named by `SC_OFFLOAD_CONFIG`, else `siliconcraft/offload.toml` under `XDG_CONFIG_HOME`, else under `$HOME/.config` (`craft_worker::offload::config_path`). No file found is `WRK0229`. It never lives in the repository. Relative engine manifest paths are relative to the directory of the configuration file.
- A host that takes a default (a time limit it does not give) emits the note `WRK0228` on every command that opens it.
- Waiting (`offload.submit` with `wait`, `offload.attach`) polls the job; cancelling the step stops the wait, never the remote job. `offload.cancel` stops the remote job.
- Progress goes to the metrics `offload.step` and `offload.progress.<name>` (numeric engine metrics with a valid name), one record per new step, at most `PROGRESS_RECORDS` per step.
