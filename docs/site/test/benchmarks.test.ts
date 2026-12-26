import assert from "node:assert/strict";
import { test } from "node:test";
import {
  STAGES,
  type Change,
  type FlowChange,
  type RegistryEntry,
  type Row,
  type Run,
  type Target,
  barChart,
  changeText,
  getStage,
  overviewTile,
  registryMetrics,
  splitCharts,
  stageGroups,
  stageTiming,
  stageFlowChanges,
  kitTargets,
  splitMetrics,
  countsText,
  stageCounts,
  stageRows,
  stageState,
  reachedStage,
  type Metric,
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
  const one = splitCharts(stage, target("h", [run("a", "h", [row("d", { hpwl_dbu: 5 })])]));
  assert.deepEqual(one.trends.map((m) => m.key), []);
  assert.deepEqual(one.bars.map((m) => m.key), ["hpwl_dbu"]);
  const two = splitCharts(
    stage,
    target("h", [run("a", "h", [row("d", { hpwl_dbu: 5 })]), run("b", "h", [row("d", { hpwl_dbu: 6 })])]),
  );
  assert.deepEqual(two.trends.map((m) => m.key), ["hpwl_dbu"]);
  assert.deepEqual(two.bars.map((m) => m.key), []);
});

test("the flow changes of a stage are listed with the first run that contains each", () => {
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
  // A change of the flow does not split the trend: one series per design over every run.
  const data = trendData(t, splitCharts(stage, t).trends.filter((x) => x.key === "route_vias"));
  assert.deepEqual(data.values["route_vias"], [[5, 6, 7]]);
});

test("time follows the host of the target and a size takes every host", () => {
  const size: Metric = { key: "cells", label: "Cells", unit: "", digits: 0 };
  const time: Metric = { key: "wall_s", label: "Wall time", unit: "s", digits: 1, hostBound: true };
  const split = splitMetrics(
    target("h", [run("a", "other", [row("d", { cells: 5 })]), run("b", "h", [row("d", { cells: 6 })])]),
    [size, time],
  );
  assert.deepEqual(split.trends.map((m) => m.key), ["cells"]);
  assert.deepEqual(split.bars.map((m) => m.key), ["wall_s"]);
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

const entry = (key: string, stage: RegistryEntry["stage"], fields: Partial<RegistryEntry> = {}): RegistryEntry => ({
  key,
  stage,
  label: `label of ${key}`,
  unit: "ps",
  digits: 1,
  better: "lower",
  host_bound: false,
  stage_timing: false,
  ...fields,
});
const registry: RegistryEntry[] = [
  entry("repair.moves", "placement"),
  entry("timing_legal.end.setup_wns_ps", "placement", { stage_timing: true }),
  entry("cost.repair.wall_s", "placement", { host_bound: true, unit: "s" }),
  entry("cts.buffers", "cts"),
  entry("timing_legal.end.hold_wns_ps", "placement", { stage_timing: true }),
  entry("buffer.moves", "placement"),
  entry("opt.gain", undefined),
];

test("the registry entries of a stage keep the file order and leave out the stage timing", () => {
  const data = { metrics: registry };
  assert.deepEqual(registryMetrics(data, "placement").map((m) => m.key), ["repair.moves", "cost.repair.wall_s", "buffer.moves"]);
  assert.deepEqual(stageTiming(data, "placement").map((m) => m.key), [
    "timing_legal.end.setup_wns_ps",
    "timing_legal.end.hold_wns_ps",
  ]);
  assert.deepEqual(registryMetrics(data, "cts").map((m) => m.key), ["cts.buffers"]);
  assert.deepEqual(registryMetrics(data, "routing"), []);
  const m = registryMetrics(data, "placement")[2]!;
  assert.deepEqual(
    { label: m.label, unit: m.unit, digits: m.digits, better: m.better, hostBound: m.hostBound },
    { label: "label of buffer.moves", unit: "ps", digits: 1, better: "lower", hostBound: undefined },
  );
  assert.equal(registryMetrics(data, "placement")[1]!.hostBound, true);
});

test("a registry metric reads the metrics of a row and is split like any chart", () => {
  const stage = getStage("placement");
  const extra = registryMetrics({ metrics: registry }, "placement");
  const t = target("h", [
    run("a", "h", [row("d", { metrics: { "repair.moves": 4 } })]),
    run("b", "h", [row("d", { metrics: { "repair.moves": 5, "buffer.moves": 1 } })]),
  ]);
  const split = splitCharts(stage, t, extra);
  assert.deepEqual(split.trends.map((m) => m.key), ["repair.moves"]);
  assert.deepEqual(split.bars.map((m) => m.key), ["buffer.moves"]);
  const data = trendData(t, extra);
  assert.deepEqual(data.values["repair.moves"], [[4, 5]]);
  assert.deepEqual(barChart(t, extra[2]!).rows, [{ name: "d", value: 1 }]);
});

test("the charts of a stage group by step in registry order and skip steps without a value", () => {
  const extra = registryMetrics({ metrics: registry }, "placement");
  const t = target("h", [
    run("a", "h", [row("d", { metrics: { "repair.moves": 4, "buffer.moves": 2, "cost.repair.wall_s": 1 } })]),
    run("b", "h", [row("d", { metrics: { "repair.moves": 5, "buffer.moves": 3 } })]),
  ]);
  const groups = stageGroups(t, extra);
  assert.deepEqual(
    groups.map((g) => [g.step, g.trends.map((m) => m.key), g.bars.map((m) => m.key)]),
    [
      ["repair", ["repair.moves"], ["cost.repair.wall_s"]],
      ["buffer", ["buffer.moves"], []],
    ],
  );
  // A step none of whose metrics has a value has no group.
  assert.deepEqual(stageGroups(target("h", [run("a", "h", [row("d", {})])]), extra), []);
});

test("a change of a registry metric shows its label and both values", () => {
  const change: Change = { design_id: "d", kind: "metric", key: "cts.buffers", from: 1234.5, to: 1300, pct: 5.3 };
  const reg = [entry("cts.buffers", "cts", { label: "cts: buffers", unit: "", digits: 0 })];
  assert.equal(changeText(change, reg), "cts: buffers 1,235 to 1,300 (+5.3 %)");
  const withUnit = entry("cts.buffers", "cts", { label: "cts: skew", unit: "ps", digits: 1 });
  assert.equal(changeText(change, [withUnit]), "cts: skew 1,234.5 to 1,300.0 ps (+5.3 %)");
  assert.equal(changeText(change, []), "cts.buffers 1,234.5 to 1,300.0 (+5.3 %)");
  assert.equal(changeText({ design_id: "d", kind: "cpu", from: 1, to: 2, pct: 100 }, []), "CPU time 1.0 to 2.0 s (+100.0 %)");
});

test("a slow phase shows its step, its path, the median and the new wall time", () => {
  const change: Change = { design_id: "d", kind: "phase", step: "global", path: "global/solve", from: 2, to: 3.5, pct: 75 };
  assert.equal(changeText(change), "phase global / global/solve wall time 2.0 s (median of the runs before) to 3.5 s (+75.0 %)");
});

test("the expanded keys of a starred entry are drawn, one trend per key, in the listed order", () => {
  const keys = ["droute.violations_per_pass.1", "droute.violations_per_pass.2", "groute.layers.met1.vias"];
  const listed = keys.map((k) => entry(k, "routing", { label: `label of ${k}` }));
  const extra = registryMetrics({ metrics: listed }, "routing");
  assert.deepEqual(extra.map((m) => m.key), keys);
  const t = target("h", [
    run("a", "h", [row("d", { metrics: { [keys[0]!]: 9, [keys[1]!]: 4, [keys[2]!]: 7 } })]),
    run("b", "h", [row("d", { metrics: { [keys[0]!]: 8, [keys[1]!]: 3, [keys[2]!]: 7 } })]),
  ]);
  const groups = stageGroups(t, extra);
  assert.deepEqual(groups.map((g) => g.step), ["droute", "groute"]);
  assert.deepEqual(trendData(t, extra).values[keys[1]!], [[4, 3]]);
});

test("every chart and column metric of a stage states the direction of an improvement", () => {
  const missing = STAGES.flatMap((s) => [...s.charts, ...s.columns].filter((m) => m.better === undefined).map((m) => `${s.id}: ${m.key}`));
  assert.deepEqual(missing, []);
});

test("the targets of one name in several corpora are one target: runs of one commit, host and state are one run", () => {
  const at = (id: string, commit: string, date: string, rows: Row[], dirty = false): Run => ({ ...run(id, "h", rows), commit, date, dirty });
  const pulp = target("h", [
    at("p1", "c1", "2026-11-14T07:25:00Z", [row("pulp/a", {})]),
    at("p2", "c2", "2026-11-15T07:27:00Z", [row("pulp/a", {}), row("pulp/b", {})]),
  ]);
  pulp.changed = { from: "p1", to: "p2", items: [{ design_id: "pulp/b", kind: "newly_ok" }] };
  const rtl = target("h", [
    at("r1", "c1", "2026-11-14T07:30:00Z", [row("rtl-bench/x", {})]),
    at("r2", "c2", "2026-11-15T07:34:00Z", [row("rtl-bench/x", {})], true),
    at("r3", "c3", "2026-11-16T07:34:00Z", [row("rtl-bench/x", {})]),
  ]);
  const found = kitTargets("sc-pnr", {
    "corpus/pulp": { targets: { "sc-pnr": pulp } },
    "corpus/rtl-bench": { targets: { "sc-pnr": rtl } },
  });
  assert.equal(found.length, 1);
  const t = found[0]!.target;
  assert.equal(found[0]!.suite, "corpus/pulp, corpus/rtl-bench");
  assert.deepEqual(
    t.runs.map((r) => [r.ids ?? [r.id], r.commit, r.dirty, r.date, r.rows.map((x) => x.design_id)]),
    [
      [["p1", "r1"], "c1", false, "2026-11-14T07:30:00Z", ["pulp/a", "rtl-bench/x"]],
      [["p2"], "c2", false, "2026-11-15T07:27:00Z", ["pulp/a", "pulp/b"]],
      [["r2"], "c2", true, "2026-11-15T07:34:00Z", ["rtl-bench/x"]],
      [["r3"], "c3", false, "2026-11-16T07:34:00Z", ["rtl-bench/x"]],
    ],
  );
  assert.equal(t.host_id, "h");
  assert.deepEqual(t.changed.items.map((c) => c.design_id), ["pulp/b"]);
  assert.equal(t.changed.from, "p1");
  const single = kitTargets("sc-pnr", { "corpus/pulp": { targets: { "sc-pnr": pulp } } });
  assert.equal(single[0]!.target, pulp, "one corpus: the target as it is");
});

test("the key metrics of a stage leave run time and memory to the run-time page", () => {
  const timed = STAGES.flatMap((s) => s.charts.filter((m) => m.hostBound).map((m) => `${s.id}: ${m.key}`));
  assert.deepEqual(timed, []);
});

test("a design that failed later is ok on the earlier pages and absent on the later ones", () => {
  const late = row("late", { status: "timeout", failed_step: "droute", failed_stage: "routing" });
  const early = row("early", { status: "error", failed_step: "map", failed_stage: "synth" });
  const unknown = row("unknown", { status: "error", failed_step: "mystery" });
  const good = row("good", {});
  const states = (r: Row) => STAGES.map((s) => stageState(s.id, r));
  assert.deepEqual(states(good), ["ok", "ok", "ok", "ok", "ok"]);
  assert.deepEqual(states(late), ["ok", "ok", "ok", "ok", "failed"]);
  assert.deepEqual(states(early), ["ok", "failed", "not_reached", "not_reached", "not_reached"]);
  // A step the flow does not know is a failure of the first stage.
  assert.deepEqual(states(unknown), ["failed", "not_reached", "not_reached", "not_reached", "not_reached"]);
  const all = [late, early, unknown, good];
  assert.deepEqual(stageRows("synth", all).map((r) => r.design_id), ["late", "early", "good"]);
  assert.deepEqual(stageRows("placement", all).map((r) => r.design_id), ["late", "good"]);
  // The page of the stage counts the failure there, not the failure after it.
  assert.equal(reachedStage(getStage("synth"), late), true);
  assert.equal(reachedStage(getStage("synth"), early), false);
});

test("a stage after the one a design was asked to run is not run: neither ok, failed nor a gap", () => {
  const stopped = row("stopped", { until: "synth", metrics: { "map.cells": 7 } });
  assert.deepEqual(STAGES.map((s) => stageState(s.id, stopped)), ["ok", "ok", "not_run", "not_run", "not_run"]);
  const full = row("full", { hpwl_dbu: 5 });
  assert.deepEqual(stageRows("placement", [stopped, full]).map((r) => r.design_id), ["full"]);
  // The row of a design that did not run the stage is no bar and no gap.
  const chart = barChart(target("h", [run("a", "h", [stopped, full])]), getStage("placement").charts[0]!, "placement");
  assert.deepEqual(chart.rows, [{ name: "full", value: 5 }]);
  // A row without the field was asked to run everything.
  assert.equal(stageState("routing", row("old", {})), "ok");
});

test("a design that failed in a stage shows the failure there and a gap, not a zero, where an old run lacks a value", () => {
  const failed = row("f", { status: "error", failed_step: "map", failed_stage: "synth" });
  const old = row("old", {});
  const cells = getStage("synth").charts[0]!;
  const chart = barChart(target("h", [run("a", "h", [failed, old, row("new", { metrics: { [cells.key]: 3 } })])]), cells, "synth");
  assert.deepEqual(chart.rows, [{ name: "f", failed: "error at map" }, { name: "new", value: 3 }, { name: "old" }]);
});

test("the stages of the pages are the stages of the flow, in flow order", () => {
  assert.deepEqual(STAGES.map((s) => s.id), ["elaborate", "synth", "placement", "cts", "routing"]);
  assert.deepEqual(STAGES.map((s) => s.title), ["Elaboration", "Synthesis", "Placement", "Clock tree", "Routing"]);
});

test("the count line says passed, and failed, failed earlier and not run only where not 0", () => {
  const rows = [
    row("a", {}),
    row("b", {}),
    row("c", { status: "error", failed_step: "map", failed_stage: "synth" }),
    row("d", { until: "synth" }),
  ];
  assert.equal(countsText(stageCounts("synth", rows)), "3 of 4 designs passed, 1 failed");
  assert.equal(countsText(stageCounts("placement", rows)), "2 of 3 designs passed, 1 failed earlier, 1 not run");
  assert.equal(countsText(stageCounts("elaborate", [row("a", {})])), "1 of 1 designs passed");
});

test("the kit with the newest run is the first tab, whatever its name", () => {
  const at = (date: string): Run => ({ ...run("r" + date, "h", [row("d", {})]), date });
  const found = kitTargets("sc-pnr", {
    "corpus/pulp": {
      targets: {
        "sc-pnr-asap7": target("h", [at("2026-11-07T00:00:00Z")]),
        "sc-pnr-sky130": target("h", [at("2026-12-26T00:00:00Z")]),
      },
    },
  });
  assert.deepEqual(found.map((e) => e.kit), ["sky130", "asap7"]);
});

test("every column has a short heading, so a table header is at most two lines", () => {
  const long = STAGES.flatMap((s) => s.columns.filter((m) => m.short === undefined || m.short.length > 16).map((m) => `${s.id}: ${m.key}`));
  assert.deepEqual(long, []);
});
