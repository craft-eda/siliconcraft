import assert from "node:assert/strict";
import { test } from "node:test";
import {
  COMPARE_GROUPS,
  type Cell,
  type CompareColumns,
  compareTrendData,
  costBars,
  groupBars,
  likeLabel,
} from "../src/lib/bench-compare.ts";
import { type FlowChange, type Run, type Target, kitTargets } from "../src/lib/benchmarks.ts";

const group = (id: string) => {
  const g = COMPARE_GROUPS.find((x) => x.id === id);
  if (!g) throw new Error(id);
  return g;
};

const cost = (wall_s: number) => ({ wall_s, cpu_s: wall_s * 3, max_rss_mib: 10, load: "1 1 1" });

const columns = (wns: Cell, drc: Cell): CompareColumns => ({
  period_ps: 8000,
  threads: 8,
  orfs_version: "o",
  openroad_version: "r",
  orfs_reused: false,
  rows: [
    { stage: "synth", key: "synth_cells", label: "cells", unit: "", ours: { value: 100 }, orfs: { value: 120 }, note: "own synthesis" },
    { stage: "droute", key: "drt_check_drc", label: "violations, check_drc", unit: "", ours: drc, orfs: { value: 0 }, note: "same checker" },
    { stage: "timing", key: "sta_wns", label: "setup WNS, OpenSTA", unit: "ps", ours: wns, orfs: { value: -5 }, note: "same timer" },
    { stage: "timing", key: "rcx_wns", label: "setup WNS, extracted", unit: "ps", ours: { absent: "no extraction" }, orfs: { value: -7 }, note: "ORFS only" },
  ],
  stages: [
    { stage: "synth", ours: cost(2), orfs: cost(4) },
    { stage: "checks", ours: cost(1), orfs: null },
    { stage: "finish", ours: null, orfs: cost(6) },
  ],
  drc_kinds_ours: {},
  drc_kinds_orfs: {},
  caveats: [],
  failed: [],
});

const run = (id: string, host_id: string, c: CompareColumns, flow_changes: number[] = []): Run => ({
  id,
  file: `${id}.json`,
  commit: `${id}`.padEnd(40, "0"),
  dirty: false,
  date: "2026-11-08T00:00:00Z",
  host_id,
  cores: 8,
  marks: [],
  flow_changes,
  rows: [{ design_id: "pulp/ibex.minimal", status: "ok", wall_s: 3, max_rss_mib: 10, marks: [], compare: c }],
});

const target = (runs: Run[], host_id = "h"): Target => ({ kind: "compare", host_id, runs, changed: { items: [] } });

test("each row is a chart of ours and ORFS with its short like-for-like label and the note as tooltip", () => {
  const t = target([run("a", "h", columns({ value: -10 }, { failed: "step droute: RTE0022" }))]);
  const timing = groupBars(t, group("timing"));
  assert.deepEqual(timing.map((c) => [c.label, c.unit, c.tag, c.tagTitle]), [
    ["setup WNS, OpenSTA", "ps", "same timer, estimated wires", "same timer"],
    ["setup WNS, extracted", "ps", "ORFS only, extracted wires", "ORFS only"],
  ]);
  assert.deepEqual(timing[0]!.rows, [
    { name: "ours", value: -10, series: 0 },
    { name: "ORFS", value: -5, series: 1 },
  ]);
  // A step a tool does not have is absent, never a zero bar.
  assert.deepEqual(timing[1]!.rows[0], { name: "ours", absent: "no extraction" });
  const drc = groupBars(t, group("droute"));
  assert.deepEqual(drc[0]!.rows[0], { name: "ours", failed: "step droute: RTE0022" });
});

test("a row key without a like-for-like label is an error, and every key of the page has one", () => {
  assert.throws(() => likeLabel("new_row"), /new_row has no like-for-like label/);
  for (const g of COMPARE_GROUPS) for (const k of g.keys) assert.ok(likeLabel(k).length > 0, k);
});

test("a stage one flow does not have is absent in the cost bars", () => {
  const [wall, cpu] = costBars(target([run("a", "h", columns({ value: 1 }, { value: 2 }))]));
  assert.equal(wall!.label, "Wall time");
  assert.deepEqual(wall!.rows, [
    { name: "synth, ours", value: 2, series: 0 },
    { name: "synth, ORFS", value: 4, series: 1 },
    { name: "checks, ours", value: 1, series: 0 },
    { name: "checks, ORFS", absent: "ORFS has no stage checks" },
    { name: "finish, ours", absent: "our flow has no stage finish" },
    { name: "finish, ORFS", value: 6, series: 1 },
  ]);
  assert.equal(cpu!.rows[0]!.value, 6);
});

test("trends need two runs, draw a line per flow and split at a change of their stages only", () => {
  const changes: FlowChange[] = [
    { subject: "r", commit: "c".repeat(40), date: "2026-11-08", text: "router", stages: ["routing"], known: true },
  ];
  const one = target([run("a", "h", columns({ value: -10 }, { value: 3 }))]);
  assert.equal(compareTrendData(one, group("droute"), changes), undefined);
  const t = target([
    run("a", "h", columns({ value: -10 }, { value: 3 })),
    run("b", "h", columns({ absent: "gone" }, { value: 1 }), [0]),
  ]);
  const droute = compareTrendData(t, group("droute"), changes)!;
  assert.deepEqual(droute.designs, ["ibex.minimal, ours", "ibex.minimal, ORFS"]);
  assert.deepEqual(droute.metrics.map((m) => m.label), ["violations, check_drc (same checker, ORFS iterates)"]);
  assert.deepEqual(droute.values["drt_check_drc"], [[3, 1], [0, 0]]);
  assert.deepEqual(droute.flows, [0, 1]);
  assert.deepEqual(droute.changes.map((c) => c.at), [1]);
  // An absent value is a gap, not a zero.
  const timing = compareTrendData(t, group("timing"), changes)!;
  assert.deepEqual(timing.values["sta_wns"], [[-10, null], [-5, -5]]);
  // The synthesis lines do not split at a change of routing.
  assert.deepEqual(compareTrendData(t, group("synth"), changes)!.flows, [0, 0]);
});

test("the cost trend is the sum over the stages and takes the host of the target only", () => {
  const c = columns({ value: 1 }, { value: 1 });
  const t = target([run("a", "other", c), run("b", "h", c), run("c", "h", c)]);
  const data = compareTrendData(t, undefined, [])!;
  assert.deepEqual(data.metrics.map((m) => m.key), ["cost:wall_s", "cost:cpu_s"]);
  assert.deepEqual(data.values["cost:wall_s"], [[null, 3, 3], [null, 10, 10]]);
  assert.equal(data.first["cost:wall_s"], 1);
});

test("the comparison has a tab per kit, ASAP7 first", () => {
  const t = target([]);
  const found = kitTargets("flow-compare", {
    "flow-compare": { targets: { "flow-compare-sky130": t, "flow-compare-asap7": t } },
    "corpus/pulp": { targets: { "sc-pnr-sky130": t } },
  });
  assert.deepEqual(found.map((e) => [e.kit, e.label]), [["asap7", "ASAP7"], ["sky130", "sky130"]]);
});
