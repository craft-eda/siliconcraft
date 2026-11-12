import assert from "node:assert/strict";
import { test } from "node:test";
import type { Row, Run, StepPhase, Target } from "../src/lib/benchmarks.ts";
import {
  type LatestPhase,
  designsWithPhases,
  efficiency,
  heatStyle,
  heatmapCells,
  latestPhases,
  mergeKeys,
  runtimeTable,
  singleShare,
  stepBars,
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
  rows: [{ design_id: "pulp/d", status: "ok", wall_s: 1, max_rss_mib: 1, marks: [], phases, threads: 4 } satisfies Row],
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
  assert.deepEqual(designsWithPhases(t), ["pulp/d"]);
  const table = runtimeTable(t, "pulp/d", short);
  assert.deepEqual(table.runs.map((r) => r.hash), ["r1", "r3", "r4", "r5"]);
  assert.deepEqual(table.keys.map((k) => k.path), ["optimise", "new", "verify"]);
  const optimise = table.cells[0] ?? [];
  assert.deepEqual(optimise.map((c) => c?.ratio), [null, null, 1.5, 1.5]);
  assert.equal(optimise[0]?.efficiency, 1 / 2);
  assert.equal(table.cells[1]?.[0], null);
  assert.equal(table.cells[1]?.[2]?.wall, 1);
  assert.equal(table.cells[2]?.[3], null);
  assert.deepEqual(designsWithPhases(target([{ ...run("r1", "h", []) }])), []);
});

test("latestPhases and stepBars take the latest column and count top-level phases only", () => {
  const t = target([
    run("r1", "h", [phase("buffer", "trial", 1)]),
    run("r2", "h", [
      phase("buffer", "trial", 2.4),
      phase("buffer", "trial/global", 2.3),
      phase("buffer", "build", 0.5),
      phase("lower", "lower", 0.05),
    ]),
  ]);
  const latest: LatestPhase[] = latestPhases(runtimeTable(t, "pulp/d", short));
  assert.deepEqual(latest.map((p) => `${p.step}/${p.path}`), ["buffer/trial", "buffer/trial/global", "buffer/build", "lower/lower"]);
  const bars = stepBars(latest);
  assert.deepEqual(bars.map((b) => [b.step, b.parts.map((p) => p.path), Math.round(b.wall * 100) / 100]), [
    ["buffer", ["trial", "build"], 2.9],
    ["lower", ["lower"], 0.05],
  ]);
});

test("a step with no phase is a bar of its own and the part (other) is a part of its step", () => {
  const t = target([
    run("r1", "h", [phase("def", "def", 0.4), phase("buffer", "build", 1), phase("buffer", "(other)", 0.5)]),
    run("r2", "h", [phase("def", "def", 0.4), phase("buffer", "build", 1), phase("buffer", "(other)", 0.5)]),
  ]);
  const bars = stepBars(latestPhases(runtimeTable(t, "pulp/d", short)));
  assert.deepEqual(bars.map((b) => [b.step, b.parts.map((p) => p.path), b.wall]), [
    ["def", ["def"], 0.4],
    ["buffer", ["build", "(other)"], 1.5],
  ]);
});
