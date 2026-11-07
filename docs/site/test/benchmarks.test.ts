import assert from "node:assert/strict";
import { test } from "node:test";
import {
  type FlowChange,
  type Row,
  type Run,
  type Target,
  barChart,
  getStage,
  overviewTile,
  splitCharts,
  stageFlowChanges,
  trendData,
} from "../src/lib/benchmarks.ts";

const row = (design_id: string, fields: Partial<Row>): Row => ({
  design_id,
  status: "ok",
  wall_s: 1,
  max_rss_mib: 1,
  marks: [],
  ...fields,
});
const run = (id: string, host_id: string, rows: Row[]): Run => ({
  id,
  file: `${id}.json`,
  commit: `${id}0000000`,
  dirty: false,
  date: "2026-11-07T00:00:00Z",
  host_id,
  cores: 8,
  marks: [],
  flow_changes: [],
  rows,
});
const target = (host_id: string, runs: Run[]): Target => ({
  kind: "pnr",
  host_id,
  runs,
  changed: { items: [] },
});

test("a metric with one run is bars and one with two runs is a trend", () => {
  const stage = getStage("placement");
  const one = splitCharts(stage, target("h", [run("a", "h", [row("d", { hpwl_dbu: 5, cells: 3 })])]));
  assert.deepEqual(one.trends.map((m) => m.key), []);
  assert.deepEqual(one.bars.map((m) => m.key), ["hpwl_dbu", "cells", "wall_s", "max_rss_mib"]);
  const two = splitCharts(
    stage,
    target("h", [run("a", "h", [row("d", { hpwl_dbu: 5 })]), run("b", "h", [row("d", { hpwl_dbu: 6 })])]),
  );
  assert.deepEqual(two.trends.map((m) => m.key), ["hpwl_dbu", "wall_s", "max_rss_mib"]);
  assert.deepEqual(two.bars.map((m) => m.key), []);
});

test("a flow change of the stage splits the lines and marks its first run", () => {
  const stage = getStage("routing");
  const changes: FlowChange[] = [
    { subject: "a", commit: "a".repeat(40), date: "2026-11-07", text: "placement only", stages: ["placement"], known: true },
    { subject: "b", commit: "b".repeat(40), date: "2026-11-08", text: "router", stages: ["routing"], known: true },
    { subject: "c", commit: "c".repeat(40), date: "2026-11-09", text: "later", stages: ["routing"], known: true },
    { subject: "d", commit: "", date: "2026-11-09", text: "gone", stages: ["routing"], known: false },
  ];
  const runs = [
    run("r1", "h", [row("d", { route_vias: 5 })]),
    run("r2", "h", [row("d", { route_vias: 6 })]),
    run("r3", "h", [row("d", { route_vias: 7 })]),
  ];
  runs[1]!.flow_changes = [0, 1];
  runs[2]!.flow_changes = [0, 1];
  const t = target("h", runs);
  const listed = stageFlowChanges(stage, t, changes);
  assert.deepEqual(listed.map((c) => [c.change.text, c.first]), [["router", 1], ["later", undefined], ["gone", undefined]]);
  const m = splitCharts(stage, t).trends.filter((x) => x.key === "route_vias");
  const data = trendData(t, m, stage, changes);
  // The placement change does not split a routing line; the router change does, before run 2.
  assert.deepEqual(data.flows, [0, 1, 1]);
  assert.deepEqual(data.changes, [{ at: 1, hash: "bbbbbbb", day: "2026-11-08", text: "router" }]);
});

test("a change that the first run already has needs no marker", () => {
  const stage = getStage("routing");
  const changes: FlowChange[] = [
    { subject: "b", commit: "b".repeat(40), date: "2026-11-08", text: "router", stages: ["routing"], known: true },
  ];
  const runs = [run("r1", "h", [row("d", { route_vias: 5 })]), run("r2", "h", [row("d", { route_vias: 6 })])];
  runs[0]!.flow_changes = [0];
  runs[1]!.flow_changes = [0];
  const t = target("h", runs);
  const data = trendData(t, splitCharts(stage, t).trends, stage, changes);
  assert.deepEqual(data.flows, [1, 1]);
  assert.deepEqual(data.changes, []);
});

test("time follows the host of the target and a size takes every host", () => {
  const stage = getStage("placement");
  const split = splitCharts(
    stage,
    target("h", [run("a", "other", [row("d", { hpwl_dbu: 5 })]), run("b", "h", [row("d", { hpwl_dbu: 6 })])]),
  );
  assert.deepEqual(split.trends.map((m) => m.key), ["hpwl_dbu"]);
  assert.deepEqual(split.bars.map((m) => m.key), ["wall_s", "max_rss_mib"]);
});

test("a failed design keeps its step and code in place of the bar", () => {
  const stage = getStage("cts");
  const metric = stage.charts[0];
  assert.equal(metric?.key, "hpwl_after_cts_dbu");
  const chart = barChart(
    target("h", [
      run("a", "h", [
        row("b", { hpwl_after_cts_dbu: 7 }),
        row("a", { status: "error", failed_step: "cts", error_code: "CTR0202" }),
        row("c", { status: "timeout", failed_step: "cts_report" }),
        row("d", {}),
      ]),
    ]),
    metric!,
  );
  assert.deepEqual(chart.rows, [
    { name: "a", failed: "error at cts, CTR0202" },
    { name: "b", value: 7 },
    { name: "c", failed: "timeout at cts_report" },
    { name: "d" },
  ]);
});

test("the overview compares runs over the designs they share", () => {
  const stage = getStage("placement");
  const hpwl = stage.overview[0];
  assert.equal(hpwl?.metric.key, "hpwl_dbu");
  const tile = overviewTile(
    target("h", [
      // A design that left the set does not count, however large it is.
      run("a", "h", [row("x", { hpwl_dbu: 100 }), row("gone", { hpwl_dbu: 1e9 })]),
      // A design that joined the set counts for the value and not for the comparison.
      run("b", "h", [row("x", { hpwl_dbu: 200 }), row("new", { hpwl_dbu: 50 })]),
    ]),
    hpwl!,
  );
  assert.equal(tile?.value, 250);
  assert.deepEqual(tile?.points.map((p) => p.ratio), [0.5, 1]);
  assert.equal(tile?.delta, 100);
  assert.equal(tile?.deltaAgainst, "a000000");
});

test("a target without the metric has no tile", () => {
  const stage = getStage("cts");
  const none = overviewTile(target("h", [run("a", "h", [row("d", {})])]), stage.overview[0]!);
  assert.equal(none, undefined);
});
