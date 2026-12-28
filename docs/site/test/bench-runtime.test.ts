import assert from "node:assert/strict";
import { test } from "node:test";
import type { Row, Run, StepPhase, Target } from "../src/lib/benchmarks.ts";
import {
  type LatestPhase,
  MAX_COLUMNS,
  designHref,
  designSummary,
  designsWithPhases,
  heatmapView,
  pageNames,
  runtimePages,
  efficiency,
  heatStyle,
  heatmapCells,
  latestPhases,
  mergeKeys,
  runtimeTable,
  singleShare,
  stepRows,
} from "../src/lib/bench-runtime.ts";

test("heatmapCells is 1 for a run equal to its median and null with fewer than 2 runs before", () => {
  assert.deepEqual(heatmapCells([2, 2, 2]), [null, null, 1]);
  assert.deepEqual(heatmapCells([2]), [null]);
  assert.deepEqual(heatmapCells([2, 4]), [null, null]);
  assert.deepEqual(heatmapCells([2, 4, 6]), [null, null, 2]);
});

test("heatmapCells uses the median of the latest 7 runs before, skips missing ones, and ignores a zero median", () => {
  // Eight runs of 10 s, then seven of 2 s, then 3 s: only the last seven count.
  const walls = [...Array(8).fill(10), ...Array(7).fill(2), 3];
  assert.equal(heatmapCells(walls)[15], 1.5);
  // A run without the phase is no value and is not counted before.
  assert.deepEqual(heatmapCells([2, undefined, 2, 4]), [null, null, null, 2]);
  assert.deepEqual(heatmapCells([0, 0, 1]), [null, null, null]);
});

test("efficiency is CPU over wall times threads and the single-thread share needs its measurement", () => {
  const p: StepPhase = { step: "global", path: "global", calls: 2, wall_s: 0.5, cpu_s: 4, one_thread_s: 0.125 };
  assert.equal(efficiency(p, 20), 0.4);
  assert.equal(efficiency(p, 0), undefined);
  assert.equal(efficiency({ ...p, wall_s: 0 }, 20), undefined);
  assert.equal(singleShare(p), 0.25);
  // A measurement gap has no efficiency, whatever its CPU time.
  assert.equal(efficiency({ ...p, cpu_s: 40, measurement_gap: true }, 20), undefined);
  assert.equal(singleShare({ ...p, one_thread_s: undefined }), undefined);
});

test("mergeKeys keeps flow order and puts a new phase after the one before it", () => {
  const k = (step: string, path: string) => ({ step, path });
  const merged = mergeKeys([
    [k("a", "x"), k("a", "z")],
    [k("a", "x"), k("a", "y"), k("a", "z"), k("b", "w")],
  ]);
  assert.deepEqual(merged, [k("a", "x"), k("a", "y"), k("a", "z"), k("b", "w")]);
  assert.deepEqual(mergeKeys([[k("a", "n")], [k("a", "m"), k("a", "n")]]), [k("a", "m"), k("a", "n")]);
});

test("heatStyle is centred on 1 and capped at twice or half the median", () => {
  assert.deepEqual(heatStyle(null), { dir: "none", percent: 0 });
  assert.deepEqual(heatStyle(1), { dir: "even", percent: 0 });
  assert.deepEqual(heatStyle(2), { dir: "slow", percent: 60 });
  assert.deepEqual(heatStyle(9), { dir: "slow", percent: 60 });
  assert.deepEqual(heatStyle(0.5), { dir: "fast", percent: 60 });
  assert.deepEqual(heatStyle(Math.SQRT2), { dir: "slow", percent: 30 });
});

const phase = (step: string, path: string, wall_s: number): StepPhase => ({ step, path, calls: 1, wall_s, cpu_s: wall_s * 2, one_thread_s: 0 });
const run = (id: string, host_id: string, phases: StepPhase[], marks: string[] = []): Run => ({
  id,
  file: `${id}.json`,
  commit: `${id}000000000`,
  dirty: false,
  date: `2026-11-0${id.slice(1)}T00:00:00Z`,
  host_id,
  cores: 8,
  marks,
  flow_changes: [],
  rows: [{ design_id: "d", status: "ok", wall_s: 1, max_rss_mib: 1, marks: [], phases, threads: 4 } satisfies Row],
});
const target = (runs: Run[]): Target => ({ kind: "pnr", host_id: "h", runs, changed: { items: [] } });
const short = (c: string) => c.slice(0, 2);

test("runtimeTable has a column per run of the host with phases and a ratio against the runs before", () => {
  const t = target([
    run("r1", "h", [phase("opt", "optimise", 2), phase("opt", "verify", 1)]),
    run("r2", "other", [phase("opt", "optimise", 99)]),
    run("r3", "h", [phase("opt", "optimise", 2), phase("opt", "verify", 1)]),
    run("r4", "h", [phase("opt", "optimise", 3), phase("opt", "new", 1)]),
    run("r5", "h", [phase("opt", "optimise", 3)]),
  ]);
  assert.deepEqual(designsWithPhases(t), ["d"]);
  const table = runtimeTable(t, "d", short);
  assert.deepEqual(table.runs.map((r) => r.hash), ["r1", "r3", "r4", "r5"]);
  assert.deepEqual(table.keys.map((k) => k.path), ["optimise", "new", "verify"]);
  const optimise = table.cells[0] ?? [];
  assert.deepEqual(optimise.map((c) => c?.ratio), [null, null, 1.5, 1.5]);
  assert.equal(optimise[0]?.efficiency, 1 / 2);
  assert.equal(optimise[0]?.gap, false);
  assert.equal(table.cells[1]?.[0], null);
  assert.equal(table.cells[1]?.[2]?.wall, 1);
  assert.equal(table.cells[2]?.[3], null);
  assert.deepEqual(designsWithPhases(target([{ ...run("r1", "h", []) }])), []);
});

test("latestPhases takes the latest column in flow order", () => {
  const t = target([
    run("r1", "h", [phase("buffer", "trial", 1)]),
    run("r2", "h", [
      phase("buffer", "trial", 2.4),
      phase("buffer", "trial/global", 2.3),
      phase("buffer", "build", 0.5),
      phase("lower", "lower", 0.05),
    ]),
  ]);
  const latest: LatestPhase[] = latestPhases(runtimeTable(t, "d", short));
  assert.deepEqual(latest.map((p) => `${p.step}/${p.path}`), ["buffer/trial", "buffer/trial/global", "buffer/build", "lower/lower"]);
  assert.deepEqual(latest.map((p) => p.wall), [2.4, 2.3, 0.5, 0.05]);
});

test("stepRows sums the top-level parts of each step per run, with a ratio against the runs before", () => {
  const t = target([
    run("r1", "h", [phase("def", "def", 0.4), phase("buffer", "build", 1), phase("buffer", "build/inner", 0.9), phase("buffer", "(other)", 1)]),
    run("r2", "h", [phase("def", "def", 0.4), phase("buffer", "build", 1), phase("buffer", "(other)", 1)]),
    run("r3", "h", [phase("buffer", "build", 3), phase("buffer", "(other)", 1)]),
  ]);
  const table = runtimeTable(t, "d", short);
  const rows = stepRows(table);
  assert.deepEqual(rows.map((r) => [r.step, r.keys]), [
    ["def", [0]],
    ["buffer", [1, 2, 3]],
  ]);
  assert.deepEqual(rows[0]?.folds, false);
  assert.deepEqual(rows[1]?.folds, true);
  const buffer = rows[1]?.cells ?? [];
  assert.deepEqual(buffer.map((c) => c?.wall), [2, 2, 4]);
  assert.deepEqual(buffer.map((c) => c?.cpu), [4, 4, 8]);
  assert.deepEqual(buffer.map((c) => c?.ratio), [null, null, 2]);
  assert.equal(buffer[0]?.efficiency, 1 / 2);
  assert.equal(buffer[0]?.calls, 1);
  assert.deepEqual(rows[0]?.cells.map((c) => c?.wall), [0.4, 0.4, undefined]);
  assert.equal(rows[0]?.cells[2], null);
});

test("a step row has no efficiency when one of its parts is a measurement gap", () => {
  const gap = { ...phase("buffer", "(other)", 1), measurement_gap: true };
  const t = target([run("r1", "h", [phase("buffer", "build", 1), gap])]);
  const cell = stepRows(runtimeTable(t, "d", short))[0]?.cells[0];
  assert.equal(cell?.gap, true);
  assert.equal(cell?.efficiency, undefined);
});

import {
  LABELLED,
  MAX_RADIUS,
  MIN_RADIUS,
  costliest,
  decadeAxis,
  dotRadius,
  percentAxis,
  splitPhases,
  stepSlots,
} from "../src/lib/bench-scatter.ts";

test("decadeAxis ticks the powers of ten from the decade below the smallest to the decade above the largest", () => {
  assert.deepEqual(decadeAxis([0.37, 2.5, 41]), { ticks: [0.1, 1, 10, 100], domain: [0.1, 100] });
  // A value on a power of ten gets a decade on each side.
  assert.deepEqual(decadeAxis([1, 10]), { ticks: [0.1, 1, 10, 100], domain: [0.1, 100] });
  // Zero and negative values do not count; nothing left is the default.
  assert.deepEqual(decadeAxis([0, 3]), { ticks: [1, 10], domain: [1, 10] });
  assert.deepEqual(decadeAxis([0]), { ticks: [0.1, 1, 10], domain: [0.1, 10] });
  // Every tick is exactly a power of ten, with no float drift.
  assert.deepEqual(decadeAxis([0.0004, 5]).ticks, [0.0001, 0.001, 0.01, 0.1, 1, 10]);
});

test("percentAxis ticks 0 to 100 % in quarters, always reaches 100 % and rounds the top up to a tick", () => {
  assert.deepEqual(percentAxis(0.4), { ticks: [0, 0.25, 0.5, 0.75, 1], domain: [0, 1] });
  assert.deepEqual(percentAxis(1), { ticks: [0, 0.25, 0.5, 0.75, 1], domain: [0, 1] });
  assert.deepEqual(percentAxis(1.3), { ticks: [0, 0.25, 0.5, 0.75, 1, 1.25, 1.5], domain: [0, 1.5] });
  assert.deepEqual(percentAxis(3.1), { ticks: [0, 0.25, 0.5, 0.75, 1, 1.5, 2, 2.5, 3, 3.5], domain: [0, 3.5] });
  assert.equal(percentAxis(7.2).domain[1], 8);
  assert.deepEqual(percentAxis(Number.NaN).domain, [0, 1]);
});

test("splitPhases drops a phase with no wall time, a short one and one with no efficiency, and counts each", () => {
  const ph = [
    { wall: 0, efficiency: 1 },
    { wall: 0.05, efficiency: 1 },
    { wall: 0.1, efficiency: 0.5 },
    { wall: 2, efficiency: undefined },
    { wall: 3, efficiency: 0.2 },
  ];
  const s = splitPhases(ph);
  assert.deepEqual(s.shown, [ph[2], ph[4]]);
  assert.deepEqual([s.zeroWall, s.small, s.unmeasured, s.gaps], [1, 1, 1, 0]);
});

test("splitPhases does not draw a measurement gap and counts it; the axis stays at 100 % plus the tolerance", () => {
  // The efficiency of a gap is undefined (see `efficiency`), but even a stray value is not drawn.
  const ph = [
    { wall: 2, efficiency: 7.54, gap: true },
    { wall: 2, efficiency: 1.04 },
    { wall: 3, efficiency: 0.5 },
  ];
  const s = splitPhases(ph);
  assert.deepEqual(s.shown, [ph[1], ph[2]]);
  assert.equal(s.gaps, 1);
  assert.equal(s.unmeasured, 0);
  assert.deepEqual(percentAxis(Math.max(1, ...s.shown.map((p) => p.efficiency))).domain, [0, 1.25]);
});

test("a gap row of the data reaches the cell without an efficiency", () => {
  const gap: StepPhase = { step: "opt", path: "(other)", calls: 1, wall_s: 0.98, cpu_s: 58.9, measurement_gap: true };
  const t = target([
    { ...run("r1", "h", []), rows: [{ design_id: "d", status: "ok", wall_s: 1, max_rss_mib: 1, marks: [], phases: [gap], threads: 8 } satisfies Row] },
  ]);
  const cell = runtimeTable(t, "d", short).cells[0]?.[0];
  assert.equal(cell?.gap, true);
  assert.equal(cell?.efficiency, undefined);
});

test("dotRadius grows with the square root of the CPU time and is capped", () => {
  assert.equal(dotRadius(0, 10), MIN_RADIUS);
  assert.equal(dotRadius(10, 10), MAX_RADIUS);
  assert.equal(dotRadius(1000, 10), MAX_RADIUS);
  assert.equal(dotRadius(2.5, 10), MIN_RADIUS + (MAX_RADIUS - MIN_RADIUS) * Math.sqrt(0.25));
  assert.equal(dotRadius(5, 0), MIN_RADIUS);
});

test("costliest takes the points with the most CPU time, largest first, ties in input order", () => {
  const pts = [{ id: "a", cpu: 1 }, { id: "b", cpu: 9 }, { id: "c", cpu: 5 }, { id: "d", cpu: 9 }, { id: "e", cpu: 2 }, { id: "f", cpu: 3 }, { id: "g", cpu: 4 }];
  assert.deepEqual(costliest(pts).map((p) => p.id), ["b", "d", "c", "g", "f"]);
  assert.equal(LABELLED, 5);
  assert.deepEqual(costliest(pts, 2).map((p) => p.id), ["b", "d"]);
  assert.deepEqual(costliest([], 5), []);
});

test("stepSlots numbers the steps in order of first appearance and repeats the palette after its size", () => {
  const m = stepSlots(["a", "b", "a", "c", "d"], 3);
  assert.deepEqual([...m], [["a", 0], ["b", 1], ["c", 2], ["d", 0]]);
});

test("heatmapView keeps the latest columns and the ratios over the runs before the first one", () => {
  const walls = [2, 2, 2, 2, 4];
  const t = target(walls.map((w, i) => run(`r${i + 1}`, "h", [phase("opt", "optimise", w), phase("opt", "(other)", 1)])));
  const table = runtimeTable(t, "d", short);
  const view = heatmapView(table, 2);
  assert.deepEqual(view.table.runs.map((r) => r.hash), ["r4", "r5"]);
  assert.equal(view.before, 3);
  // The first column has a ratio from the runs before it, which are not columns.
  assert.deepEqual(view.table.cells[0]?.map((c) => c?.ratio), [1, 2]);
  assert.deepEqual(view.steps[0]?.cells.map((c) => c?.ratio), [1, 5 / 3]);
  assert.deepEqual(view.table.cells.map((row) => row.length), [2, 2]);
  assert.deepEqual(view.steps.map((r) => r.cells.length), [2]);
  // Fewer runs than the limit: all of them.
  assert.equal(heatmapView(table).table.runs.length, 5);
  assert.equal(heatmapView(table).before, 0);
  assert.equal(MAX_COLUMNS, 30);
});

test("designSummary is the wall time of all steps in the latest run over the median of the runs before", () => {
  const t = target([2, 2, 2, 6].map((w, i) => run(`r${i + 1}`, "h", [phase("a", "a", w), phase("b", "b", 1)])));
  const s = designSummary(runtimeTable(t, "d", short));
  assert.deepEqual(s, { design: "d", runs: 4, latestWall: 7, ratio: 7 / 3 });
  const one = designSummary(runtimeTable(target([run("r1", "h", [phase("a", "a", 2)])]), "d", short));
  assert.equal(one.ratio, null);
});

test("pageNames are valid in an address, and two designs with one name are an error", () => {
  const names = pageNames(["ibex/small", "cva6 core", "a.b_c-d"]);
  assert.deepEqual([...names.values()], ["ibex-small", "cva6-core", "a.b_c-d"]);
  for (const n of names.values()) assert.match(n, /^[A-Za-z0-9][A-Za-z0-9._-]*$/);
  assert.throws(() => pageNames(["a/b", "a-b"]), /same page name "a-b"/);
  assert.throws(() => pageNames(["//"]), /no name valid/);
  assert.equal(designHref("asap7", "ibex-small"), "/benchmarks/run-time/asap7/ibex-small/");
  assert.equal(designHref("", "x"), "/benchmarks/run-time/all/x/");
});

test("runtimePages lists exactly the designs with phases of each kit", () => {
  const two = (id: string, phases: StepPhase[]): Run => {
    const r = run(id, "h", phases);
    return { ...r, rows: [...r.rows, { ...r.rows[0]!, design_id: "z/none", phases: [] }, { ...r.rows[0]!, design_id: "e", phases }] };
  };
  const a = target([two("r1", [phase("a", "a", 1)])]);
  const pages = runtimePages([
    { kit: "asap7", target: a },
    { kit: "", target: a },
  ]);
  assert.deepEqual(pages.map((p) => `${p.kit}/${p.name}`), ["asap7/d", "asap7/e", "all/d", "all/e"]);
  assert.deepEqual(pages.map((p) => p.design), ["d", "e", "d", "e"]);
  assert.throws(() => runtimePages([{ kit: "x", target: a }, { kit: "x", target: a }]), /two pages for x\/d/);
});
