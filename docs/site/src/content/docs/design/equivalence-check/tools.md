---
title: Equivalence tools
description: The pinned external tools of the equivalence check, how they are built and run, and the tool manifest.
---

The equivalence check uses external tools as separate processes and never links them. Every tool is pinned to an exact revision with a source hash in `nix/`.

- A check runs CaDiCaL: the [certificate checker](/design/equivalence-check/certificates/#which-checker-decides) asks it, and our [LRAT checker](/design/equivalence-check/lrat/) checks its proof in the same process. CaDiCaL is the one in the `bin/` directory of the pinned certifaiger.
- The slang worker reads the golden RTL. It is the worker of the frontend ([Worker processes](/design/platform/worker-processes/#the-slang-worker)), run in a mode that writes the AST of slang.
- The tests also run certifaiger itself with CaDiCaL and lrat-trim, the independent oracle for witness circuits, and the plain slang driver, which the AST of the worker is compared with (`cargo xtask equiv control`).

## Pinned tools

| Tool | Version | Revision | Licence | Nix file |
|---|---|---|---|---|
| slang driver | 12.1 | `42710c788ce76cd08ce2080773e0b8286c428a05` | MIT | `nix/slang.json` |
| certifaiger | 10.4.0 | `ba86b456c32464929c9457450922cd88b4216afc` | MIT | `nix/certifaiger.nix` |
| CaDiCaL | 3.0.1 | the nixpkgs package | MIT | nixpkgs |
| lrat-trim | 0.2.1-rc2 (`git describe`: `rel-0.2.1-rc2-9-gadba6e6`) | `adba6e61368e91957c79bf952b29800f05dbee51` | MIT | `nix/lrat-trim.nix` |
| aiger tools | development branch | `039ec1a2cc37d3093ac35c4b6df65336b346f409` | MIT | `nix/certifaiger.nix` |
| runlim | master | `188f1e07fa233b787589900e0184092b49167706` | MIT | `nix/certifaiger.nix` |

certifaiger and lrat-trim are not in nixpkgs. The aiger tools come from the development branch because the `check` script of certifaiger calls `aigsplit -n`, which the nixpkgs package (1.9.20) lacks, and the aiger library that certifaiger links is only in that branch.

## How certifaiger is built

The build is `-DSAT=cadical -DPROOF=lrat-trim -DSTATIC=OFF -DCHECK=ON`. The CMake files of certifaiger download aiger, CaDiCaL, lrat-trim and runlim at build time. The nix build has no network, so it replaces each download by a pinned input: the four `deps/*/*_bin.cmake` files are emptied, the aiger library is given with `FETCHCONTENT_SOURCE_DIR_AIGER`, and `bin/` of the output holds symbolic links to the tools in their store paths (CaDiCaL, lrat-trim, runlim and the aiger tools). The `check` script of certifaiger is installed unmodified; it finds its tools next to itself.

The scripts of certifaiger call coreutils, sed and bash through `PATH`. The package wraps `check`, `check_sat`, `check_unsat` and `limit` so the pinned ones come first, and the install check runs `check` with an empty environment (`env -i`). The forged witness must fail with the message `Safety check failed`, not with any other error.

lrat-trim prints `0.2.1-rc2` for `--version`, whatever the revision after the release; that is the version the manifest holds. The install checks of `lrat-trim` and `equiv-tools` fail if the label and the binary (lrat-trim, CaDiCaL) differ.

In certifaiger, CaDiCaL writes an LRAT proof for each obligation and lrat-trim checks it, so an answer of the SAT solver is never taken on trust.

The install check of the package runs `check` on three pairs of files in `nix/certifaiger-test/`: a model with its witness (accepted), the same model with a forged witness that claims an invariant that does not hold (rejected), and a model with no latch, as the combinational cases of the check produce, with its witness (accepted). Rebuilding the `certifaiger` derivation (`nix build .#certifaiger --rebuild`, the aiger and runlim tools cached) takes 7 seconds on an AMD Ryzen 7 7700 (16 threads), including the install check.

## Manifest

`nix/equiv-tools.nix` writes `equiv-tools.json`, and `SC_EQUIV_TOOLS` points at it. It holds the path, version and blake3 digest of each tool:

```json
{"format":1,"tools":{
  "slang":{"path":"…/bin/slang","root":"…","src":"…","version":"12.1","blake3":"…"},
  "certifaiger":{"path":"…/bin/check","version":"10.4.0","blake3":"…",
                 "cadical":"3.0.1","lrat_trim":"0.2.1-rc2"}}}
```

The manifest is set in `nix develop .#synth` and in `nix develop .#ref`. The equivalence tools are in both shells because the frontend check needs the slang worker of `.#synth` and the nightly job runs that shell. `cargo xtask cache --gcroots --synth` and `--ref` root the manifest and with it the closure of the tools, so nix garbage collection keeps them.

## How the tools run

`sc-app` implements the `Runner` of `sc-equiv`: `ProcessRunner::from_env` reads the manifest and compares the blake3 digest of every tool binary. A missing variable, an unreadable manifest or a digest that differs is `EQV0008`. The digest is that of the `check` script of certifaiger; the tools beside it are fixed by the read-only store path that the script lives in.

The solver of `sc-equiv-cert` (`solver.rs`) starts one CaDiCaL for each question, with a cleared environment plus `LC_ALL=C` and no standard input. CaDiCaL writes its LRAT proof to a pipe and the [LRAT checker](/design/equivalence-check/lrat/) reads it from there in the process of the check, so no proof is in memory or on disk. An answer counts only when CaDiCaL exits with 20 and the checker refuted the clauses of the question. Each question gets the time that is left to the hang guard `equiv.time_s` as the limit of the solver. The number of questions that run at once is `equiv.jobs`.

`JobMeter` ends a run when the kernel job is cancelled (`KRN0003`).
