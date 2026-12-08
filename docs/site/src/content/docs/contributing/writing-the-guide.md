---
title: Writing the guide
description: Who reads the guide, what an example may show, what a guide page must not name, and when a section is written.
---

The guide (`docs/site/src/content/docs/guide/`) tells a user how to do a task with the installed tool. It is how-to in the sense of [Diátaxis](https://diataxis.fr/): tasks, the choices a user makes and how to read the result. Getting started is the tutorial. The reference pages (commands, formats, codes) are complete and exact; the design pages explain why. A guide page links to them instead of repeating them.

## The reader

The reader has installed `siliconcraft` with the release installer and has it on `PATH`. They have downloaded the example kit and work in its folder. They have not cloned the repository and do not build the tool. They know chip design, but not this tool.

Write for that reader only. A step that needs the repository, a build or a development tool does not belong in the guide.

## Examples

An example has one of three forms:

- A Tcl flow script, shown as a ` ```tcl ` block with its file name, and run with `siliconcraft run flow.tcl`. The page [Tcl flow scripts](/guide/working/tcl-flow-scripts/) shows the form.
- A single command line: `siliconcraft <command> <options>`, such as `siliconcraft timing report ...`.
- A help line: `siliconcraft help`, `siliconcraft help <command>`, `siliconcraft help knob <name>` or `siliconcraft explain <code>`.

The input files of an example come from the example kit: its libraries, its design (RTL and SDC) and its Tcl scripts. Use the file names of the kit, relative to its folder. Show the output the reader sees, and say which lines of it answer the question of the section.

## What a guide page must not name

- `nix`, `cargo`, `xtask` or any other development tool.
- A path of the repository, such as `crates/`, `target/` or `docs/`.
- An environment variable, such as `$SC_SKY130_HD`.
- A TOML flow (a ` ```toml ` block). TOML flows are for development only.
- How a PDK works, or anything that holds only for one PDK. A PDK name appears only as the data of an example: the sky130 files of the kit. A choice that depends on the library is explained in terms of the library (its cells, layers, sites), so it reads the same for any PDK.

The test `docs/site/test/guide-rules.test.ts` checks the first four by text search: it fails on a guide page that contains `nix `, `cargo `, `xtask`, `target/`, `crates/`, `$SC_` or a ` ```toml ` block. The pages that break the rules today are listed in `docs/site/test/guide-rules-allow.json`, a list of page paths. A page that no longer breaks them must leave the list (the test fails until it does), and no page is added to it. The PDK rule is a review rule.

## How examples are checked

A runnable example is a fenced block marked `sh run`, followed by a `text out` block with its output. `cargo xtask examples` runs the blocks of every guide page in sidebar order and compares the output; `cargo xtask examples --bless` writes it. Never type an `out` block by hand. The module docs of `xtask/src/examples.rs` give the exact rules: the lines a `run` block may hold, `exit=N`, `requires:` between pages, and the normalisation of the output.

The checker accepts only lines that start with `target/debug/siliconcraft `, which breaks the rules above, so every page with a `run` block is on the allow list. A Tcl block that is not run says so in one line under it.

## Sections and their capabilities

Every H2 and H3 of a guide page is followed by its `GuideSection` (`docs/site/src/components/GuideSection.astro`), whose `id` is the anchor of the heading. A row of `docs/capabilities.toml` names its section in `guide` (`<page>#<heading id>`); the section shows those rows with their status, and the heading shows a pill rolled up from them. `cargo xtask docs` fails on a row whose section does not exist, and the site tests fail on a heading without its section.

A section is in one of two states:

- An outline: one line that says what the section will cover, and no `written` prop, so the page shows "Not written yet". This is right while none of its capabilities is `done` or `in-progress`.
- Written: the `written` prop and the text. A section with a capability that is `done` or `in-progress` is written, and covers what works today. It names no plan and no missing feature; the capability box beside the text shows the status.

Change the status of a capability in the commit that implements it, and write its section in the same change or file the guide work as an issue. Keep the chapters and pages as they are. A new heading updates the data with `cargo xtask docs`.

## How a section reads

- Start with the task, in one or two sentences: what the reader wants and when.
- Show the example, then how to read its result: which field or line, which number is good.
- Name the choices: the options and knobs that matter for this task, what each changes, and a sensible first value. Link to the command reference (`/reference/commands/<group>-<command>/`) for the full list of options instead of copying it.
- Link to the design page for why the tool works as it does.
- No lists of errors or diagnostics; link to the [codes reference](/reference/codes/) when a reader needs one.
- Short, simple sentences. One task per section.
