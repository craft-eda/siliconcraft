# xtask-cloud

## Purpose

The `cargo xtask cloud` commands: the VM of the scheduled corpus benchmark (`.github/workflows/bench-nightly.yml`). The driver (`../xtask/AGENTS.md`) runs this package on demand (`cargo run --package xtask-cloud -- cloud <arguments>`), so the HTTP and TLS stack below is built only for these commands. It knows nothing about benchmarks. It uses the library of `xtask` only for the runner version and checksum (`xtask::runner`), so the VM installs the runner the host installs. It is not a platform crate and `layers.toml` does not check it.

- `src/main.rs` has the command line: `cloud vm create|delete|preempted`. A command added here also needs a forwarding entry (same name, same description) in `xtask/src/lib.rs`; a test checks both.
- `src/vm.rs` builds the instance (pure, tested) and calls the Compute API. `src/startup.rs` is the startup script of the VM (pure, tested).
- Credentials are Google application default credentials (the file `GOOGLE_APPLICATION_CREDENTIALS` names; `google-github-actions/auth` writes it for workload identity federation). No `gcloud` at run time.
- `create` first reads the users of the disk `sc-bench-cache` (`stale_holders`, pure): it deletes an instance named `sc-bench-*` that holds it (a VM shut down from inside the guest is only stopped and keeps the disk) and fails naming any other holder. It waits for the insert operation. A stockout shows on the finished operation, not on the call: its error list holds `ZONE_RESOURCE_POOL_EXHAUSTED` or `ZONE_RESOURCE_POOL_EXHAUSTED_WITH_DETAILS`. Then `create` writes `created=false` and `cause=stockout` to `GITHUB_OUTPUT` and exits 0; any other error fails. `delete` exits 0 when the instance is gone. `preempted` prints `preempted` when a `compute.instances.preempted` zone operation names the instance, else `no`.
- Tests are pure: no call reaches Google.

## Crate choice

`google-cloud-compute-v1` 4.1.0 (Compute Engine API, features `instances`, `disks` and `zone-operations`) and `google-cloud-auth` 1.18.0 (application default credentials, external-account files), both from googleapis/google-cloud-rust (Apache-2.0, maintained by Google, GA since 2025-12, released 2026-10) and `tokio` (current-thread runtime, `rt` and `time` only). They fit: typed requests for exactly the calls it makes, and the credentials file of the workload identity login. `gcloud` at run time is rejected: it is a large install on the host runner, its output is text to parse, and the error of a stockout would be a string. The package is separate because the crates bring an async runtime and an HTTP and TLS stack, which the driver and `xtask-stack` do not build.
