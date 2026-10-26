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
cargo xtask ci
```

This is exactly what CI runs.

## Commits and issues

Commits use Conventional Commits with the area as scope, for example `feat(place): add Nesterov solver (#12)`. Issues are short and use the structure and labels in `docs/agents/issue-tracker.md`. The label set is on the Labels page.

## Docs

Docs describe the current state only. Reference pages are generated from code and files and are never edited by hand. To preview the site:

```sh
cargo xtask docs serve
```

`cargo xtask docs build` builds the static site into `docs/site/dist`.

The published site is [siliconcraft.doc.zaruba.email](https://siliconcraft.doc.zaruba.email), accessible on the home LAN or through Tailscale. Successful CI runs on `main` publish the generated files to the private `docs-site` branch. A signed webhook requests deployment to the private web server; an hourly sync also checks for updates. Pull requests do not publish, and GitHub Pages is disabled.
