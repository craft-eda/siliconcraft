---
title: Writing design pages
description: Citations, diagrams, interactive figures and the capability matrix.
---

Design pages live in `docs/site/src/content/docs/design/`. A page is Markdown (`.md`), or MDX (`.mdx`) when it uses a component. `cargo xtask docs` checks the citations and the capability matrix; `cargo xtask ci` runs it as part of the docs build.

## Where a page goes

The design pages are in thirteen groups, one directory each, in this sidebar order (rough order of appearance in the flow): `platform`, `tools-and-ui`, `formats-and-io`, `library-and-delay`, `frontend-and-synthesis`, `timing`, `floorplan`, `placement`, `cts`, `routing`, `power`, `power-intent` and `equivalence-check`. Each group has an `index.md` with a diagram of how its pieces fit and a list of its pages in reading order; the top `design/index.md` has the flow of the whole tool. A new page goes into the group whose data it describes, is added to the sidebar list of that group in `docs/site/astro.config.ts` (`cargo xtask docs` fails for a page that is not listed), and to the reading order of the group page. Link to a page by its full path, such as `/design/timing/timing-graph/`. The site build fails on a broken internal link or anchor.

## Citations

Every published source is an entry of `docs/references.toml`, one table per key:

```toml
[flute08]
authors = ["Chris Chu", "Yiu-Chung Wong"]
title = "FLUTE: Fast Lookup Table Based Rectilinear Steiner Minimal Tree Algorithm for VLSI Design"
venue = "IEEE TCAD"
volume = "27(1)"
pages = "70-83"
year = 2008
doi = "10.1109/TCAD.2007.907068"
```

- Keys are short and stable: lower-case letters, digits and `-` (`eplace15`, `ieee1800-2023`).
- Copy the fields from the source itself. Leave out a field that is not known; never guess one.
- Citation data only. The texts are not redistributed.
- `summary` is optional: two to four sentences in our own words on what the source gives SiliconCraft (the method or result we take, the pass, engine, format or check that uses it, what we leave out). Never copy or paraphrase the abstract. The [Bibliography](/reference/bibliography/) shows it under the entry; the reference list of a page does not.

A page cites an entry in its text:

| Write | Shows |
|---|---|
| `[@flute08]` | `[1]` |
| `[@flute08, section VI]` | `[1, section VI]` |
| `[@flute08; @pd18]` | `[1, 2]` |
| `[@flute08, Table IX; @pd18]` | `[1, Table IX; 2]` |

Numbers count in the order of first citation on the page, and each links to the "References" list that the site adds at the end of the page. The [Bibliography](/reference/bibliography/) lists every entry. Citations in code spans and code blocks are text.

Two checks apply the same rule (tested on the same cases, `docs/site/test/citation-cases.json`):

- `cargo xtask docs` fails on an unknown key, on a `[@` that is not a valid citation, and on an entry that no page cites, with the page and line. An entry that is kept without a citation carries `uncited = true`; the check also fails when such an entry is cited, so the flag goes when the first citation comes.
- The site build (`pnpm build`) fails on an unknown key or an invalid citation.

## Diagnostic codes

A registered code named in the text, or as a whole code span (`` `TIM0201` ``), links to its entry on the [Diagnostic codes](/reference/codes/) page, with its summary and severity as the tooltip. A code is a word of two to four capital letters and four digits whose letters are the prefix of a registered code; a code span with more text in it, code blocks, HTML and link text are left alone. Every page gets the links, generated pages included.

A code that is not registered fails `cargo xtask docs` (with the page and line) and the site build. Both apply the same rule, tested on the cases of `docs/site/test/code-cases.json`. `cargo xtask docs` writes the table of codes that the site reads (`docs/site/generated/codes.json`).

## Diagrams

A fenced block with the language `mermaid` is a diagram:

````md
```mermaid
flowchart LR
  read["Read"] --> place["Place"] --> write["Write"]
```
````

The diagram is drawn in the browser, in the colours of the current theme. Without JavaScript the reader sees its source text, so keep the labels readable as text. A diagram flows top-down (`flowchart TD`) unless it is short, and long labels are shortened. A diagram keeps its natural size and scrolls in its box when it is wider than the page; the reader can open any diagram enlarged.

## Math

Formulas are TeX between dollar signs. `$O(n \log n)$` is inline math and a block between two lines of `$$` is display math:

```md
The cost is $O(n \log n)$ for $n$ pins. The field of a bin is

$$
\xi = \mathrm{idct2}\left(\frac{A\,\omega_u}{\omega_u^2 + \omega_v^2}\right)
$$
```

- Math is for formulas: an equation, an inequality, a bound such as $O(n \log n)$, a power such as $2^{k-1}$, a fit or a delay equation. Code is for knob names, identifiers, commands, file names, literals and expressions of the source code (`a ^ b` on bits, `x << 3`, `logic_opt.recipes`, `$SC_SKY130_HD`).
- Name a word in a formula with `\mathrm{...}`, a subscript with `_{...}`, and use `\le`, `\ge`, `\cdot`, `\lvert x \rvert` (not a bare `|`, which splits a table cell).
- KaTeX renders the formulas when the site is built, with MathML for screen readers. The page reads without JavaScript, in both themes, and the fonts come from the site. Invalid TeX fails the site build with the file and the formula.
- A dollar sign that is not math (a shell variable, a price) goes in a code span. A `$` in the text outside code fails the site build, and so does inline math that reads like prose (it starts or ends with a space, or is a word of three letters or more, or has one next to a space), which is what an accidental pair such as `$A and $B` looks like. Both checks are tested in `docs/site/test/math.test.ts`.
- Formulas with braces work in MDX pages too. A `{` or `<` in prose outside math starts markup in MDX.

## Benchmark results

Full result tables do not go on design pages. The split:

- A design page keeps the decision and its evidence: the inputs, the measurements and sweeps, the full tables behind them, what would change the decision. It links to the Benchmarks page for the current results of a suite.
- A Benchmarks result page holds charts and a compact table, and at most two lines of text with a link to its method page. Each suite has one method page (inputs and their source, commands, harness, the gate the suite must pass, what the charts and columns mean). Where a harness records result files, the result page is generated from them; where results exist only in logs, they go in a file of `docs/site/data/` with the command and the build commit (and it says when the original gave none), and the page is generated from that file. No number on a result page is written by hand.
- A suite with no harness yet has a method page that pins its sets and states its gates, and no data page.
- Every number that moves keeps its source: the command, the inputs and the commit or load of the host, as the page it came from gave them.

## Style

- Current state only. No before and after, no counts of past errors, no changelog prose.
- Do not defend or mention standard tool behaviour that every reader of the format does (for example `translate_off` regions are not synthesised).
- A results page is the settings, the current table and one line per failing case (code, construct, file).
- The "On this page" list is a narrow column on the right on wide screens. Content takes the rest of the width and is never overlapped; prose is not capped to a line length.
- A diagram is legible without zooming: top-down, short labels, no wide left-to-right chains.

## Interactive figures

A figure never replaces page text or a diagram. The benchmark result pages may use a chart library.

Components are React files in `docs/site/src/components/`. A page that uses one is `.mdx`, imports it below the front matter and renders it with a client directive:

```mdx
import PrimDijkstra from "../../../../components/PrimDijkstra.tsx";

<PrimDijkstra client:visible />
```

A component:

- renders a useful static figure on the server, so the page reads without JavaScript, and shows its controls only once it runs in the browser;
  (the scatter of the benchmark run-time page is the exception: Recharts draws nothing on the server, so that page carries the static table and the scatter appears when the script runs);
- uses the Starlight colour variables (`--sl-color-*`), so both themes work;
- offers no animation to readers who ask for reduced motion (`prefers-reduced-motion`);
- shows what the code does: the same rule, the same defaults, and a caption that says what is left out.

The page text states the decision on its own; the figure helps to understand it. In MDX, `<` and `{` in prose start markup: put them in code spans.

## Capabilities

`docs/capabilities.toml` holds one row per capability, with the guide section that covers it (`page#heading-id`, an H2 or H3 of the page), a status (`done`, `in-progress`, `planned` or `missing`), the issues of the work and a short note. The [Capabilities](/overview/capabilities/) page is generated from it, with a status pill per row, grouped by guide chapter, with a filter. A guide page is an outline of headings. Each heading shows a status pill rolled up from its rows, and its own rows under its line of scope (`GuideSection`, from `docs/site/generated/capabilities.json`). A heading you add to a guide page needs a `<GuideSection id="...">` with the id of the heading, and `cargo xtask docs` fails when a row names a heading that does not exist.

The docs follow Diátaxis [@diataxis], which separates four kinds of page and keeps each page to one kind:

| Kind | Here | It answers |
|---|---|---|
| Tutorial | [Getting started](/guide/getting-started/) | "Show me, step by step, on an example." |
| How-to | the guide chapters | "How do I do this task?" |
| Reference | commands, formats, diagnostic codes, knobs | "What exactly does this option or field do?" |
| Explanation | the design pages | "Why does it work this way?" |

A guide page shows how the tool is meant to be used: what a step is for, the choices a user makes, a worked example and how to read its result. Headings name tasks ("Make a floorplan", "Change the tracks of a layer"). It does not list the errors and diagnostics of a command, nor the exact rules a command follows; those are on the command's reference page and the design page, which the guide links.

Write in plain sentences, in the active voice and the present tense, with one word for one meaning (`GLOSSARY.md`). Keep an instruction under about 20 words and a description under about 25, the limits of ASD-STE100 [@asd-ste100]. These are limits, not a target: join facts that belong together with "so", "because" or "which", and let the length vary, since a run of short sentences reads as choppy as a long one reads as heavy. A list is better than a long sentence of choices. Examples are runnable blocks (`cargo xtask examples`), so their output is generated, never typed. A written section has `<GuideSection id="..." written>`; without `written` it shows "Not written yet".

- The change that implements a capability sets its status in the same commit. This is a review rule: no check can tell that a change implements a capability.
- `cargo xtask docs` checks the rest. A row that is not `done` names at least one issue. Issue numbers are data only: the page never shows them, and the text of a row never names an issue.
- A note states the current state only. The check rejects a note that mentions `.scratch`, a plan, `in review`, `not yet`, `pending`, `in scope`, `todo` or `see` (a reference to some other list).

## Prose checks

[Vale](https://vale.sh/) checks the prose of every page, the generated pages included; `cargo xtask docs build` runs it (config `.vale.ini`, rules in `docs/vale/`) and CI runs that step when `docs/` changed. The light steps of `cargo xtask ci`, which every pull request and every gate runs, check the pages that git tracks and stop at an error. Vale is a prose linter that reads Markdown (MDX is read as Markdown), skips code blocks and code spans and takes its rules from small YAML files. We use it instead of a hand-written check because it already parses Markdown, scopes rules to headings, block quotes and sentences, and has rules for words, regular expressions and counts. It comes from the Nix dev shell, so the pinned version runs everywhere. A hit in a generated page is fixed in its source (the help text, the code explanation or the generator), never by leaving the page out. An error fails the step; a warning is printed.

- `SC.EmDash` (error): no em dashes.
- `SC.Vendor` (error): no vendor product names or proprietary terms; the list is in the rule and `GLOSSARY.md` has the naming rule.
- `SC.Future` (error): no `will`, `in the future`, `soon`, `roadmap`, `for now` or `not yet`, because a page describes the current state. A word inside a quotation of a cited source (double quotes on the same line) or a block quote is not a hit.
- `SC.Filler` (warning): no `simply`, `easily`, `obviously`, `basically`, `very`, `really`, `of course` or `just`. The name "just-in-time" is allowed.
- `SCGuide.GuideCodes` (error, guide pages only): no diagnostic code such as `FLP0045` in guide prose; a guide page shows how to use a step, and the codes are on the reference pages. Code blocks are not prose.
- `SCGuide.SentenceLength` (warning, guide pages only): a sentence of more than 35 words. The limits above are for the writer; the check flags only a sentence that is clearly too long.

There is no rule for passive voice and no readability gate.
