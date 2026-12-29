import assert from "node:assert/strict";
import { test } from "node:test";
import type { Row, Run, Target } from "../src/lib/benchmarks.ts";
import { type GoalPoint, type Ours, goalRow, goalRows, latestRouted } from "../src/lib/bench-goals.ts";

const goal: GoalPoint = { period_ns: 13, area_mm2: 0.1, power_mw: 2 };
const ours = (over: Partial<Ours> = {}): Ours => ({
  run: { commit: "a".repeat(40), date: "2026-12-27T19:39:36Z" },
  period_ns: 13,
  area_mm2: 0.11,
  power_mw: 1.8,
  wns_ps: 10,
  ...over,
});

const row = (id: string, over: Partial<Row> = {}, metrics: Record<string, number> = {}): Row => ({
  design_id: id,
  status: "ok",
  until: "routing",
  clock_period_ns: 13,
  wall_s: 1,
  max_rss_mib: 1,
  marks: [],
  metrics: {
    "antenna_repair.area_um2_after": 110000,
    "timing_route.setup_wns_ps": 5,
    "power.scenarios.default.total.total_nw": 1800000,
    ...metrics,
  },
  ...over,
});
const run = (id: string, rows: Row[], marks: string[] = []): Run => ({
  id,
  file: `${id}.json`,
  commit: `${id}0000000`,
  dirty: false,
  date: "2026-12-27T00:00:00Z",
  host_id: "h",
  cores: 8,
  marks,
  flow_changes: [],
  rows,
});
const target = (runs: Run[]): Target => ({ kind: "pnr", host_id: "h", runs, changed: { items: [] } });

test("at the period of the goal and with setup met the gap is in percent of the goal", () => {
  const r = goalRow("d", "area", goal, ours());
  assert.equal(r.state, "gap");
  assert.ok(Math.abs(r.area_gap_pct! - 10) < 1e-9);
  assert.ok(Math.abs(r.power_gap_pct! + 10) < 1e-9);
});

test("a period within 1 percent of the goal period is the goal period, beyond it is not", () => {
  assert.equal(goalRow("d", "area", goal, ours({ period_ns: 13.12 })).state, "gap");
  assert.equal(goalRow("d", "area", goal, ours({ period_ns: 12.88 })).state, "gap");
  const far = goalRow("d", "area", goal, ours({ period_ns: 13.14 }));
  assert.equal(far.state, "other_period");
  assert.equal(far.area_gap_pct, undefined);
  assert.equal(far.power_gap_pct, undefined);
  assert.equal(far.ours?.area_mm2, 0.11);
});

test("a run that misses setup or has no setup slack has no gap", () => {
  assert.equal(goalRow("d", "area", goal, ours({ wns_ps: -1 })).state, "setup_not_met");
  assert.equal(goalRow("d", "area", goal, ours({ wns_ps: -1 })).area_gap_pct, undefined);
  assert.equal(goalRow("d", "area", goal, ours({ wns_ps: 0 })).state, "gap");
  const { wns_ps: _unused, ...none } = ours();
  assert.equal(goalRow("d", "area", goal, none).state, "setup_unknown");
});

test("a design without a routed result says so", () => {
  const r = goalRow("d", "timing", goal, undefined);
  assert.equal(r.state, "no_result");
  assert.equal(r.ours, undefined);
});

test("a run without power has an area gap and no power gap", () => {
  const { power_mw: _unused, ...noPower } = ours();
  const r = goalRow("d", "area", goal, noPower);
  assert.equal(r.state, "gap");
  assert.ok(r.area_gap_pct !== undefined);
  assert.equal(r.power_gap_pct, undefined);
});

test("the latest routed result is the newest unmarked run that finished routing", () => {
  const t = target([
    run("a", [row("d", {}, { "antenna_repair.area_um2_after": 100000 })]),
    run("b", [row("d", {}, { "antenna_repair.area_um2_after": 120000 })]),
    run("c", [row("d", {}, { "antenna_repair.area_um2_after": 130000 })], ["dirty"]),
    run("e", [row("d", { until: "placement" })]),
    run("f", [row("d", { status: "timeout" })]),
    run("g", [row("d", {}, {})].map((r) => ({ ...r, metrics: { "timing_route.setup_wns_ps": 1 } }))),
  ]);
  const o = latestRouted(t, "d")!;
  assert.equal(o.run.commit, "b0000000");
  assert.ok(Math.abs(o.area_mm2 - 0.12) < 1e-12);
  assert.ok(Math.abs(o.power_mw! - 1.8) < 1e-12);
  assert.equal(o.wns_ps, 5);
  assert.equal(latestRouted(t, "other"), undefined);
});

test("two rows per design in design order, the goal for area first", () => {
  const goals = {
    stage: "routed",
    library: "l",
    corner: "c",
    design: {
      "b.x": { area: goal, timing: { ...goal, period_ns: 5 } },
      "a.x": { area: goal, timing: { ...goal, period_ns: 5 } },
    },
  };
  const rows = goalRows(goals, target([run("a", [row("a.x")])]));
  assert.deepEqual(rows.map((r) => `${r.design}/${r.point}/${r.state}`), [
    "a.x/area/gap",
    "a.x/timing/other_period",
    "b.x/area/no_result",
    "b.x/timing/no_result",
  ]);
  assert.equal(goalRows(goals, undefined).every((r) => r.state === "no_result"), true);
});
