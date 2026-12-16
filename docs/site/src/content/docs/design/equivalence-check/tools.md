---
title: Equivalence tools
description: The pinned external tools of the equivalence check, how they are built and run, and the tool manifest.
---

The equivalence check runs three external tools, all as separate processes and never linked: the slang driver (reads the golden RTL), certifaiger (checks a certificate) and rIC3 (an untrusted proof engine, knob `equiv.engine`). Every tool is pinned to an exact revision with a source hash in `nix/`.

## Pinned tools

| Tool | Version | Revision | Licence | Nix file |
|---|---|---|---|---|
| slang driver | 12.1 | `42710c788ce76cd08ce2080773e0b8286c428a05` | MIT | `nix/slang.json` |
| certifaiger | 10.4.0 | `ba86b456c32464929c9457450922cd88b4216afc` | MIT | `nix/certifaiger.nix` |
| CaDiCaL | 3.0.1 | the nixpkgs package | MIT | nixpkgs |
| lrat-trim | 0.2.1-rc2 (`git describe`: `rel-0.2.1-rc2-9-gadba6e6`) | `adba6e61368e91957c79bf952b29800f05dbee51` | MIT | `nix/lrat-trim.nix` |
| aiger tools | development branch | `039ec1a2cc37d3093ac35c4b6df65336b346f409` | MIT | `nix/certifaiger.nix` |
| rIC3 | 1.5.2 | `4d638992d8b58f5ac0295e41c690878bd9326571` | BSD-3-Clause (the LICENSE file; its Cargo.toml says GPL-3.0) | `nix/ric3.nix` |
| runlim | master | `188f1e07fa233b787589900e0184092b49167706` | MIT | `nix/certifaiger.nix` |

certifaiger and lrat-trim are not in nixpkgs. The aiger tools come from the development branch because the `check` script of certifaiger calls `aigsplit -n`, which the nixpkgs package (1.9.20) lacks, and the aiger library that certifaiger links is only in that branch.

## How certifaiger is built

The build is `-DSAT=cadical -DPROOF=lrat-trim -DSTATIC=OFF -DCHECK=ON`. The CMake files of certifaiger download aiger, CaDiCaL, lrat-trim and runlim at build time. The nix build has no network, so it replaces each download by a pinned input: the four `deps/*/*_bin.cmake` files are emptied, the aiger library is given with `FETCHCONTENT_SOURCE_DIR_AIGER`, and `bin/` of the output holds symbolic links to the tools in their store paths (CaDiCaL, lrat-trim, runlim and the aiger tools). The `check` script of certifaiger is installed unmodified; it finds its tools next to itself.

The scripts of certifaiger call coreutils, sed and bash through `PATH`. The package wraps `check`, `check_sat`, `check_unsat` and `limit` so the pinned ones come first, and the install check runs `check` with an empty environment (`env -i`). The forged witness must fail with the message `Safety check failed`, not with any other error.

lrat-trim prints `0.2.1-rc2` for `--version`, whatever the revision after the release; that is the version the manifest holds. The install checks of `lrat-trim` and `equiv-tools` fail if the label and the binary (lrat-trim, CaDiCaL) differ.

CaDiCaL writes an LRAT proof for each obligation and lrat-trim checks it, so an answer of the SAT solver is never taken on trust.

The install check of the package runs `check` on three pairs of files in `nix/certifaiger-test/`: a model with its witness (accepted), the same model with a forged witness that claims an invariant that does not hold (rejected), and a model with no latch, as the combinational cases of the check produce, with its witness (accepted). Rebuilding the `certifaiger` derivation (`nix build .#certifaiger --rebuild`, the aiger and runlim tools cached) takes 7 seconds on an AMD Ryzen 7 7700 (16 threads), including the install check.

## Manifest

`nix/equiv-tools.nix` writes `equiv-tools.json`, and `SC_EQUIV_TOOLS` points at it. It holds the path, version and blake3 digest of each tool:

```json
{"format":1,"tools":{
  "slang":{"path":"…/bin/slang","root":"…","version":"12.1","blake3":"…"},
  "certifaiger":{"path":"…/bin/check","version":"10.4.0","blake3":"…",
                 "cadical":"3.0.1","lrat_trim":"0.2.1-rc2"},
  "ric3":{"path":"…/bin/ric3","version":"1.5.2","blake3":"…","rev":"4d638992…"}}}
```

The manifest is set in `nix develop .#synth` and in `nix develop .#ref`. The equivalence tools are in both shells because the frontend check needs the slang worker of `.#synth` and the nightly job runs that shell. Yosys and rIC3 are also in `.#synth`, for the sign-off of our own netlists (`bench synth-area`); OpenSTA and OpenROAD are in `.#ref` only. `cargo xtask cache --gcroots --synth` and `--ref` root the manifest and with it the closure of the tools, so nix garbage collection keeps them.

## How the tools run

`sc-app` implements the `Runner` of `sc-equiv` on the supervision of `sc-worker` (`proc.rs`), the same code that runs the workers. `ProcessRunner::from_env` takes the job to cancel and reads the manifest; it checks the blake3 digest of every tool binary. A missing variable, an unreadable manifest, a digest that differs or a tool that cannot start is `EQV0008`. Tree memory limits require Linux; on other platforms the runner reports `EQV0018` before starting the tool.

- **Process.** The tool starts in its own process group, in the working directory of the invocation, with no standard input, a cleared environment plus `LC_ALL=C`, `TZ=UTC` and the variables of the invocation (the certificate check sets `TMPDIR`). No sandbox: the tools need the run directory.
- **Tree.** On Linux, the certifaiger `check` script starts a limiter that moves its child into a process group of its own, so the group does not hold the real work (CaDiCaL, lrat-trim). The runner therefore follows the parent links, not the group: every 150 ms it reads the children of each process from `/proc/<pid>/task/<tid>/children` (a scan of `/proc` where the kernel lacks the file) and holds a pidfd for each process it has seen. To stop a tool it freezes the held processes with `SIGSTOP`, so none can start another process, then sends `SIGKILL` through the pidfds and to the group. The pidfds stay valid when a parent exits and its children leave the tree, and they cannot name a process that reused a pid. A kernel without pidfds (before 5.3) holds a process by pid and start time instead, and a held pid is signalled only while its start time still matches. The same kill runs when the tool exits by itself, before the tool is reaped, so a helper seen at any sample does not outlive the call. A helper that is born and loses its parent between two samples is not held and dies only if it stayed in the tool's group. The tool is not put in a session of its own, because that needs `unsafe` code, which the workspace forbids, and the runner is not a subreaper, because that would take the exit statuses of other child processes of the program. On other platforms supervision kills only the process group, and helpers that leave it can survive.
- **Streams.** A memory capture reads a pipe in a thread that keeps at most its cap and drops the rest, so a tool that prints without end fills neither memory nor disk; `truncated` is set when more was written. A file capture writes to the file, relative to the working directory; it is not bounded while the tool runs, only by the time limit, so a tool that prints without end can fill the disk until it is stopped.
- **Limits.** The time limit is wall-clock time. The memory cap is on the sum of the resident sets of the tree, sampled every 150 ms (`MEMORY_POLL`). A tool can allocate what it manages in 150 ms plus the time of one scan before it is stopped, so the cap is a bound on the steady state, not on a peak. Passing a limit kills the tree and sets the stop reason (`Time`, `Memory`, or `Cancelled` when the job of the runner is cancelled); the exit code is then absent.
- **Meter.** `JobMeter` charges the work units of the search to a kernel job. A charge over the budget is `EQV0004` and every later call fails the same way; a cancellation is `KRN0003`. Neither the meter nor any metric reads a clock.
