---
title: Benchmark charts
---

## Decision

The [benchmark pages](/benchmarks/) are charts first. They draw their trend charts with Recharts 3.10.1 (MIT) and `react-is` 19.2.8, both pinned exactly in `docs/site/package.json`. The lines are an enhancement: every page carries a static HTML table of the latest values, the changed list and the list of runs of other hosts, built from `docs/site/generated/benchmarks.json` at build time, so the page reads without JavaScript. The chart island (`BenchTrends.tsx`) is loaded with `client:only="react"` and only on the stage pages with a metric of two runs or more.

A metric with values in one run has no line to draw, so it is a bar per design of that run: plain HTML and CSS (`BenchBars.astro`, no script), which also serves the suites without result files (`docs/site/data/`). Values that span more than two orders of magnitude take a log scale and the caption says so. A design that failed before the value shows its status, failed step and code in place of the bar.

Every number a flow step prints is a chart. The metric registry (`bench/metrics.toml`) reaches the site through `benchmarks.json` (`metrics`, with the values in the `metrics` of each row). A stage page starts with the stage timing (setup and hold slack, the `stage_timing` entries), then the hand-picked charts, both open, and below them one collapsed `details` section per step, in registry order, with the charts of that step's metrics (the cost of a step with its step). A metric without a value in the target is left out, and so is a step without any. A step's trend lines are drawn when its section opens (`lazy` in `BenchTrends.tsx`), so a page with a few hundred metrics stays light; the bars are plain HTML. A change of a registry metric in the changed list shows its label and both values with the unit.

The corpus has one page per flow stage with one tab per kit in the data (`BenchStage.astro`, Starlight `Tabs` with a `syncKey`), the first ASAP7. Starlight hides the other panels on the server, so a `noscript` style shows all panels in order, each under its name, and drops the tab bar.

The comparison of our flow with ORFS (`BenchCompare.astro`, the same tabs) has one section per part of the flow: one bar chart per row of the record with a bar for each flow (ours and ORFS in the first two categorical slots), the short like-for-like label of the row in the caption with the full note as its tooltip, and from two runs on a trend chart with one line per design and flow. A number that a flow has no step for is shown as absent and one that could not be read as failed with its reason, never as a zero bar; a trend line has a gap there. The cost section has the wall and CPU time of each stage of both flows. A row of the record without a short label fails the site build.

The overview cards show the kits of a stage side by side with a hand-drawn SVG polyline per value in an Astro component (no script): one fixed shape, so a library adds nothing. Each point compares a run with the latest over the designs both have, because a sum over a changing design set would step without any change in the tool.

The run-time page (`benchmarks/run-time`, `BenchRuntimePage.astro`) lists the place-and-route and synthesis targets of the corpus, one section per kit and, in it, one per design that has recorded phases. The rows keep the phases of each step (`phases.json` of the step's run directory, read right after the step; a missing file is no phases, never an error of the row). A step that opens no phase has one row named as the step, with the wall and CPU time of the step; a step with phases has a row `(other)` for the wall and CPU time outside its top-level phases, a negative part clamped to 0. The page uses the run at the sweep's thread count. Its columns are the runs of the target's host in time order. It has three views of the same numbers:

- A heatmap with a row per step and phase in flow order and a column per run. The colour is the wall time divided by the median of the latest 7 runs before it that have the phase (`heatmapCells`); no ratio with fewer than 2 runs before. It is a diverging scale on the first two categorical hues (blue faster, orange slower) with a neutral midpoint at 1, strongest colour at half or twice the median. The strongest colour is 60 % of the hue, so the number keeps a contrast of at least 4.5 to 1 against its cell in both themes. It is plain HTML, so it needs no JavaScript; each cell shows its ratio (or its wall time where there is none), and its tooltip and accessible name give wall time, CPU time, efficiency and the one-thread share.
- The latest run as a bar per step: the wall time of the step, split into its top-level phases and the part `(other)` outside them (plain HTML and CSS; a phase nested in another is inside its time).
- A scatter of wall time (log axis) against efficiency, a point per row of the heatmap (`BenchRuntime.tsx`, the only script of the page). A table of the latest run (step, phase, calls, wall, CPU, efficiency, one-thread share) has the same numbers without JavaScript.

The efficiency of a phase is its CPU time over its wall time times the threads of the run, and its one-thread share is `one_thread_s` over its wall time; the share is meaningful on a quiet host only and is absent without `/proc`. The changed list flags a row (a phase, a step with no phase or the part `(other)`) when all of these hold: the latest run was quiet; the phase took at least 1 s; and at least 2 earlier quiet comparable runs have the phase, with its wall time above 1.5 times their median (the latest 7 of them at most) (`phase_changes`).

How the pages use the library:

- One chart per metric, one line per design, one point per run. The axis label of a point is the short commit hash and the day from the stamp of the result file; up to eight designs have a legend. Hovering or focusing a point previews that point's design, value, hash, date and marks. Leaving restores the pinned point or all designs. Click, Enter or Space toggles a pinned point; Escape clears it. Emphasis is local to each chart. The tooltip is placed over the chart, so nothing moves. With one design picked, every point is a tab stop; with all designs shown the picker is the keyboard path (hundreds of tab stops would not help).
- Dragging across a plot selects an inclusive run range, shown by a shaded band. Scrolling over the plot zooms around the pointer. Native From and To selectors provide the same range selection by keyboard. Only those runs render points or enter the keyboard order, and the value axis rescales to them. The axis stays logarithmic or linear across range changes. Reset restores all runs and clears the selected point. Changing the range clears the point so its tooltip cannot retain a stale position. Charts fit the content width and omit crowded axis labels; the run selectors retain every hash and date.
- A run that is off main or dirty is not part of any line: its points are hollow and stand alone. A row that is not proved equivalent is a diamond.
- A line joins every clean run on main of a design, across changes of the flow: the charts track the results over time, and a change of the flow is part of that trend. The changes of the flow that name the stage (files of `bench/flow-changes/`, format on the [contributing page](/contributing/#flow-changes)) are listed in plain HTML below the table, each with the first run that contains it, so a step in a line can be traced to its change. The first run of a change is computed when the data is generated, from the ancestry of its commit.
- A log axis shows all designs at once (sizes span five orders of magnitude); a design picker switches to one design on a linear axis.
- Every design takes one of the eight categorical slots in a fixed order (`src/styles/benchmarks.css`), a set per theme that passes the colour vision check on adjacent pairs against the surface of each theme. With more than eight designs the slots repeat, because no further hue can be told apart; colour then separates neighbouring lines, and the design picker and the tooltip name the design. While a point is under the pointer or pinned, every other design turns to the grey context colour. Nothing animates (`isAnimationActive` is off), so reduced motion is respected.
- Sizes and delays do not depend on the host, so their lines take the runs of every host. Time and memory follow the host of the latest run; runs of other hosts are listed, not drawn for them.

## Evidence

Surveyed on 2026-11-03 against the npm registry (`npm view`); sizes are the unpacked package size of the registry.

| Library | Licence | Latest release | Unpacked size | Notes |
| --- | --- | --- | --- | --- |
| Recharts 3.10.1 | MIT | 3.10.1 on 2026-07-25 (3.11 canaries up to 2026-11-03) | 7.5 MB | React components over SVG, composable; styling through class names and `style`, so CSS variables work; animation can be switched off per element; tooltip, log axis and custom dots are built in. Draws no chart in a server render (the wrapper is empty until the browser measures it). |
| Apache ECharts 6.1.0 | Apache-2.0 | 2026-05-19 | 60 MB | Most features; canvas by default (an SVG renderer exists). Themes are objects, not CSS, so a theme switch needs a re-init. `echarts-for-react` 3.0.6 (MIT) draws on mount only. Heaviest in the browser. |
| Nivo `@nivo/line` 0.99.0 | MIT | 2025-05-23 | 0.4 MB | Good defaults and server rendering for fixed sizes; the last release is over a year old at the time of the survey. |
| visx `@visx/xychart` 4.0.0 | MIT | 2026-06-11 | 0.4 MB | Low-level SVG primitives; renders on the server. Axes, tooltips, log scales and the picker are ours to build. |
| Chart.js 4.6.1 with `react-chartjs-2` 5.3.1 | MIT | 2026-10-22 / 2025-10-27 | 6.2 MB / 0.06 MB | Canvas: no CSS theming, the colours are read in code. No server render. |
| uPlot 1.6.32 | MIT | 2025-03-14 | 0.5 MB | Fast canvas, no React binding, small feature set. |
| Observable Plot 0.6.17 | ISC | 2026-11-02 | 1.5 MB | SVG from a DOM (not React); needs a DOM to render, so it is not a React island. |

Measured here: the island file with Recharts is 275,032 bytes of JavaScript (79,040 bytes gzip) after the build, not counting the shared chunks it imports, loaded only on the stage pages that have a line to draw. Recharts draws nothing on the server, so a reader without JavaScript sees the tables and lists but no chart; the page text says so in a `noscript` note. Recharts has the best fit for the other rules: CSS-variable theming, no animation, maintained by a large team with a release in the last six months, and the least code of the maintained SVG options.

## What would change it

- A requirement that the charts show without JavaScript: visx, which renders SVG on the server, at the cost of building axes and tooltips.
- Recharts stops releasing, or a release breaks the pinned peer set (`react`, `react-dom`, `react-is`).
- Charts with more than a few thousand points per line: a canvas library (uPlot, ECharts) draws them faster than SVG.
