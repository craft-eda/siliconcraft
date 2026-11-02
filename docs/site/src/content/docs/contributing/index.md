---
title: Contributing
description: How to work in the repository.
---

## Development shell

All tools come from the Nix flake:

```sh
nix develop
```

Run single commands with `nix develop -c <command>`.

## Checks

```sh
cargo xtask ci                  # affected crates, their dependents and the cheap checks
cargo xtask ci --base <ref>     # the same, against another base than the merge base with origin/main
cargo xtask ci --full           # the whole workspace, the native workstation included
cargo xtask ci --no-test-cache  # run every test binary, also those whose content already passed
cargo xtask merge <branch>...   # land green branches on main with about one CI run
```

CI on a push or pull request runs `cargo xtask ci --affected` against the previous `main` commit or the pull request base; the nightly workflow runs `--full`. The run maps the changed files (committed since the base, in the working tree and untracked) to crates, adds every crate that depends on them (normal, build and dev edges) and runs clippy, rustdoc and the tests with `-p` for that set. It prints the selected crates and the reason for every skipped step. Format, layers, codes, conflict markers, trailers, `cargo deny`, `cargo-machete` and parser coverage run in every mode. The guide examples, help examples and docs build run when `docs/` (the guide pages for the examples) or the `sc-cli` closure changed. A change to `Cargo.toml`, `Cargo.lock`, `xtask/`, `.github/`, `nix/`, `flake.nix`, `flake.lock`, the toolchain files, `clippy.toml` or `.cargo/` selects the full run, and so does a file that belongs to no crate. Test binaries are cached: nextest runs only the binaries whose key (the binary bytes, the fixture files its tests may read, the nextest arguments and the test environment) has not passed before, and the run prints `cached: N binaries`. After a rebase most binaries are byte-identical, so a rerun is nearly free. The record is under `target/` and is per host; a failing run records nothing. The native workstation crates (`sc-ui`, `sc-render`, `sc-craft-adapter`) are not default members: a plain `cargo build` or `cargo nextest run` skips them, and they build with `-p` or `--workspace`.

`cargo xtask merge [--dry-run] <branch>...` lands agent branches. In a dedicated worktree (config `sc.mergeWorktree`, default `.claude/worktrees/merge`, so its `target/` stays warm) it cherry-picks the commits of each branch that are not upstream onto `origin/main` and drops a branch that conflicts. It runs `cargo xtask ci` (affected mode) once over the stack; on a failure it halves the batch to find the failing branches, drops them and lands the rest. If `origin/main` did not move, the head commit gets `[skip ci]` (CI passed on exactly the pushed tree) and is pushed; if it moved, the stack is rebuilt and tested again, at most three times. A clean main checkout is then fast-forwarded. Each landed or dropped branch gets one line, with the reason for a dropped one. Commit messages are kept as written, except that the head subject gets `[skip ci]`. A branch with merge commits is dropped; rebase it first.

## Commits and issues

Commits use Conventional Commits with the area as scope, for example `feat(place): add Nesterov solver (#12)`. Issues are short and use the structure and labels in `docs/agents/issue-tracker.md`. The label set is on the Labels page.

## Docs

Docs describe the current state only. Reference pages are generated from code and files and are never edited by hand. To preview the site:

```sh
cargo xtask docs serve
```

`cargo xtask docs build` builds the static site into `docs/site/dist`.

## Runnable examples

The commands and outputs on the pages under `guide/` are run by `cargo xtask examples`, which is part of `cargo xtask ci`. A fenced block carries marker words after its language:

- ` ```sh run ` is executed from the repository root. Standard output and standard error are merged. `exit=N` is the expected exit status (default 0); a page can show an error with `exit=1`.
- ` ```text out ` (or `json out`) after it, with only blank lines between, is the expected output. It is generated: `cargo xtask examples --bless` rewrites it, and the check fails with a diff when it differs. An `out` block without a `run` block before it is an error.
- ` ```toml write title="out/flow.toml" ` is written to that path before the next `run` block. The path must be below `out/`.

Pages run in sidebar order in one folder, the ignored `out/`. A page that uses files of another says `requires: <page>` in its front matter. `--only <page>` runs one page and the pages it requires. The check needs `SC_SKY130_HD`, which `nix develop` sets.

The check is a guard against accidents, not a security boundary. A `run` line must start with `target/debug/sc `, `mkdir -p out`, `ls out` or an assignment from an allowed variable; `;`, `|`, `&&`, backticks and `$(` are rejected; redirections may only write to `out/`; a block that runs longer than 120 s fails. The rules, and the filter that replaces unstable text in the output, are in the module documentation of `xtask/src/examples.rs`.

The published site is [siliconcraft.doc.zaruba.email](https://siliconcraft.doc.zaruba.email), accessible on the home LAN or through Tailscale. Successful CI runs on `main` publish the generated files to the private `docs-site` branch. A signed webhook requests deployment to the private web server; an hourly sync also checks for updates. Pull requests do not publish, and GitHub Pages is disabled.
