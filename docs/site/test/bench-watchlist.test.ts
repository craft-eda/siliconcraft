import assert from "node:assert/strict";
import { test } from "node:test";
import type { TrendData } from "../src/lib/benchmarks.ts";
import { deltaText, previousPoint, sparkline, tone, watchRows } from "../src/lib/bench-watchlist.ts";

const run = (hash: string, marks: string[] = []) => ({ hash, day: "2026-11-15", text: hash, marks });
const data: TrendData = {
  runs: [run("a"), run("b"), run("c", ["dirty"]), run("d")],
  designs: ["pulp/x", "pulp/y", "pulp/z", "pulp/w"],
  metrics: [{ key: "m", label: "M", unit: "" }],
  values: {
    m: [
      [100, 100, 500, 110],
      [null, 50, null, 50],
      [null, null, null, 7],
      [10, 20, null, null],
    ],
  },
  first: { m: 0 },
  notProved: [[], [], [], []],
};

test("watchRows compares the latest value with the previous clean one and sorts by the size of the change", () => {
  const rows = watchRows(data, "m");
  assert.deepEqual(
    rows.map((r) => [r.design, r.latest?.i, r.latest?.v, r.previous?.i, r.change, r.pct]),
    [
      ["pulp/x", 3, 110, 1, 10, 10],
      ["pulp/y", 3, 50, 1, 0, 0],
      ["pulp/z", 3, 7, undefined, undefined, undefined],
      ["pulp/w", 1, 20, 0, 10, 100],
    ],
  );
  assert.equal(rows[3]?.stale, true, "w has no value in the latest run: last");
  assert.equal(rows[0]?.stale, false);
});

test("tone follows the direction of the metric and is neutral without one or without a change", () => {
  assert.equal(tone(5, "lower"), "worse");
  assert.equal(tone(-5, "lower"), "better");
  assert.equal(tone(5, "higher"), "better");
  assert.equal(tone(5, "none"), "neutral");
  assert.equal(tone(5, undefined), "neutral");
  assert.equal(tone(0, "lower"), "same");
  assert.equal(tone(undefined, "lower"), "none");
});

test("sparkline places clean runs on a shared run axis, scales each design to its own range with a floor of 10 % of the value", () => {
  const line = sparkline([100, 100, 500, 110], [false, false, true, false], 4, 90, 20, 2);
  assert.deepEqual(
    line.points.map((p) => [p.i, p.x, p.y]),
    [
      [0, 2, 17.3],
      [1, 30.7, 17.3],
      [3, 88, 2.7],
    ],
  );
  assert.equal(line.yOf(105), 10);
  const flat = sparkline([null, 5, null, 5], [false, false, false, false], 4, 90, 20, 2);
  assert.deepEqual(flat.points.map((p) => [p.x, p.y]), [[30.7, 10], [88, 10]]);
  const zero = sparkline([0, 0], [false, false], 2, 90, 20, 2);
  assert.deepEqual(zero.points.map((p) => p.y), [10, 10]);
  assert.deepEqual(sparkline([3], [false], 1, 90, 20, 2).points.map((p) => [p.x, p.y]), [[45, 10]]);
  assert.deepEqual(sparkline([null], [false], 1, 90, 20, 2).points, []);
});

test("previousPoint is the latest earlier run with a value that is not marked", () => {
  const values = [10, null, 12, 13, 20];
  const marked = [false, false, false, true, false];
  assert.deepEqual(previousPoint(values, marked, 4), { i: 2, v: 12 });
  assert.deepEqual(previousPoint(values, marked, 2), { i: 0, v: 10 });
  assert.deepEqual(previousPoint(values, marked, 3), { i: 2, v: 12 });
  assert.equal(previousPoint(values, marked, 0), null);
  assert.equal(previousPoint([null, 5], [false, false], 1), null);
});

test("deltaText gives the signed difference and percentage, two significant digits below 1 % and none from zero", () => {
  assert.equal(deltaText(1050, 1000), "+50 (+5.0 %)");
  assert.equal(deltaText(90, 120), "-30 (-25.0 %)");
  assert.equal(deltaText(7, 7), "0 (0.0 %)");
  assert.equal(deltaText(3, 0), "+3");
  assert.equal(deltaText(0.123456, 0.1), "+0.023 (+23.5 %)");
  assert.equal(deltaText(25012, 25003), "+9 (+0.036 %)");
  assert.equal(deltaText(729805, 733364), "-3,559 (-0.49 %)");
});
