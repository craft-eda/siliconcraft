---
title: Overview
description: What the repository contains.
---

The repository is private. Today it contains:

- `crates/sc-core`: typed IDs, integer geometry, physical units and interned names. No runtime dependencies.
- `crates/sc-api`: typed and type-erased commands, and diagnostics with stable codes.
- `crates/sc-db`: the design database: chunked copy-on-write columns, tables, transactions, snapshots, the undo journal and compaction.
- `xtask`: the repository helpers, run as `cargo xtask <command>`. See the command reference under Reference.
- CI: a workflow that runs only `cargo xtask ci` (format, lint, test, licences, layering, docs build) on a self-hosted runner.
- `GLOSSARY.md`: the shared vocabulary. It is published as the Glossary page.
- `.github/labels.tsv`: the issue label set, published as the Labels page.
- `docs/site`: this site.
