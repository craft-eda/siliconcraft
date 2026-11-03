---
title: Benchmark charts
---

## Decision

The [benchmark pages](/benchmarks/) draw their trend charts with Recharts 3.10.1 (MIT) and `react-is` 19.2.8, both pinned exactly in `docs/site/package.json`. The charts are an enhancement: every page carries a static HTML table of the latest values, the changed list and the list of runs of other hosts, built from `docs/site/generated/benchmarks.json` at build time, so the page reads without JavaScript. The chart island (`BenchTrends.tsx`) is loaded with `client:only="react"` and only on the two corpus pages.

The overview cards use a hand-drawn SVG polyline in an Astro component (about 20 lines, no script): one fixed shape, so a library adds nothing.

How the pages use the library:

- One chart per metric, one line per design, one point per run. The axis label of a point is the short commit hash and the day from the stamp of the result file; there is no legend. Hovering or focusing a point previews that point's design, value, hash, date and marks. Leaving restores the pinned point or all designs. Click, Enter or Space toggles a pinned point; Escape clears it. Emphasis is local to each chart. The tooltip is placed over the chart, so nothing moves. With one design picked, every point is a tab stop; with all designs shown the picker is the keyboard path (hundreds of tab stops would not help).
- Dragging across a plot selects an inclusive run range, shown by a shaded band. Scrolling over the plot zooms around the pointer. Native From and To selectors provide the same range selection by keyboard. Only those runs render points or enter the keyboard order, and the value axis rescales to them. The axis stays logarithmic or linear across range changes. Reset restores all runs and clears the selected point. Changing the range clears the point so its tooltip cannot retain a stale position. Charts fit the content width and omit crowded axis labels; the run selectors retain every hash and date.
- A run that is off main or dirty is not part of any line: its points are hollow and stand alone. A row that is not proved equivalent is a diamond.
- A log axis shows all designs at once (sizes span five orders of magnitude); a design picker switches to one design on a linear axis.
- Colours cycle through teal, purple, orange and blue CSS custom properties (`src/styles/benchmarks.css`), with a palette per theme. The design picker and point labels identify designs independently of colour. Nothing animates (`isAnimationActive` is off), so reduced motion is respected.
- Trends follow the host of the latest run; runs of other hosts are listed, not drawn.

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

Measured here: the island file with Recharts is 275,032 bytes of JavaScript (79,040 bytes gzip) after the build, not counting the shared chunks it imports, loaded only on the two corpus pages. Recharts draws nothing on the server, so a reader without JavaScript sees the tables and lists but no chart; the page text says so in a `noscript` note. Recharts has the best fit for the other rules: CSS-variable theming, no animation, maintained by a large team with a release in the last six months, and the least code of the maintained SVG options.

## What would change it

- A requirement that the charts show without JavaScript: visx, which renders SVG on the server, at the cost of building axes and tooltips.
- Recharts stops releasing, or a release breaks the pinned peer set (`react`, `react-dom`, `react-is`).
- Charts with more than a few thousand points per line: a canvas library (uPlot, ECharts) draws them faster than SVG.
