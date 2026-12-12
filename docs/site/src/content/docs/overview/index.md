---
title: Overview
description: What the repository contains.
---

The repository is public, under the Apache-2.0 licence. It contains:

- `crates/`: the workspace crates, one page each under [Crates](/crates/). To try the tool, see [Getting started](/guide/getting-started/).
- `xtask`: the repository helpers, run as `cargo xtask <command>`. See the command reference under Reference.
- CI: a workflow that runs only `cargo xtask ci` (format, lint, test, licences, layering, docs build; the affected crates on a push, everything nightly) on a Compute Engine VM that lives for one run; pull requests run the light checks on GitHub-hosted runners.
- `GLOSSARY.md`: the shared vocabulary. It is published as the Glossary page.
- `.github/labels.tsv`: the issue label set, published as the Labels page.
- `docs/site`: this site.
