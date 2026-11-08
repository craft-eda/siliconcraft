// Our flow against OpenROAD-flow-scripts (ORFS) per kit: the records of `bench flow-compare`
// (`xtask-stack/src/flow_compare.rs`), one run of a `flow-compare-<kit>` target per record, its one
// row holding both flows in `compare`. This file turns them into the bars of the latest run
// (`BenchBars.astro`) and the trend lines over the runs (`BenchTrends.tsx`).

import type { TrendData } from "../components/BenchTrends.tsx";
import {
  type BarChart,
  type BarRow,
  type FlowChange,
  type Row,
  type Run,
  type Target,
  flowChangesOf,
  flowsOf,
  hostRuns,
  shortHash,
  stampText,
} from "./benchmarks.ts";

/** A number of one flow: a value, `absent` (the tool has no such step, with what it does not do)
 *  or `failed` (with the reason). Never a zero in place of either. */
export type Cell = { value: number } | { absent: string } | { failed: string };

export interface CompareRow {
  stage: string;
  key: string;
  label: string;
  unit: string;
  ours: Cell;
  orfs: Cell;
  /** How far the row is like for like, in full. */
  note: string;
}

export interface Cost {
  wall_s: number;
  cpu_s: number;
  max_rss_mib: number;
  load: string;
}

/** A stage a flow does not have is null. */
export interface StageCost {
  stage: string;
  ours: Cost | null;
  orfs: Cost | null;
}

export interface CompareColumns {
  period_ps: number;
  period_source?: string;
  threads: number;
  orfs_version: string;
  openroad_version: string;
  orfs_reused: boolean;
  rows: CompareRow[];
  stages: StageCost[];
  drc_kinds_ours: Record<string, number>;
  drc_kinds_orfs: Record<string, number>;
  caveats: string[];
  failed: string[];
}

export const SIDES = [
  { id: "ours", label: "ours" },
  { id: "orfs", label: "ORFS" },
] as const;

/** The short like-for-like label of each row key; the full note of the record is its tooltip. A
 *  row key that is not here is an error, so a new row of the record gets a label. */
export const LIKE: Record<string, string> = {
  synth_cells: "own synthesis each",
  synth_area: "own synthesis each",
  place_hpwl: "same measure, different placers",
  cts_latency_min: "same timer",
  cts_latency_max: "same timer",
  cts_skew: "same timer",
  cts_pair_skew: "same timer",
  cts_buffers: "same count",
  hold_buffers: "ORFS only",
  resized: "ORFS only",
  grt_wire: "own reports, same form",
  grt_vias: "own counts",
  grt_overflow: "own reports",
  drt_wire: "same measure",
  drt_vias: "same measure",
  drt_check_drc: "same checker, ORFS iterates",
  drt_own: "own checkers",
  drt_first: "own checkers, first pass",
  drt_opens: "ours only",
  sta_wns: "same timer, estimated wires",
  sta_tns: "same timer, estimated wires",
  sta_violators: "same timer, estimated wires",
  sta_hold_wns: "same timer, estimated wires",
  rcx_wns: "ORFS only, extracted wires",
  rcx_tns: "ORFS only, extracted wires",
  rcx_hold_wns: "ORFS only, extracted wires",
};

export const likeLabel = (key: string): string => {
  const label = LIKE[key];
  if (label === undefined) throw new Error(`flow-compare row ${key} has no like-for-like label: add it to LIKE in bench-compare.ts`);
  return label;
};

/** One section of the page: the rows of one part of the flow. `flowStages` are the stages of
 *  `bench/flow-changes.toml` whose changes split its trend lines. */
export interface CompareGroup {
  id: string;
  title: string;
  keys: string[];
  flowStages: string[];
}

export const ALL_STAGES = ["synth", "placement", "cts", "routing"];

export const COMPARE_GROUPS: CompareGroup[] = [
  { id: "synth", title: "Synthesis", keys: ["synth_cells", "synth_area"], flowStages: ["synth"] },
  { id: "place", title: "Placement", keys: ["place_hpwl"], flowStages: ["placement"] },
  { id: "cts", title: "Clock tree", keys: ["cts_latency_min", "cts_latency_max", "cts_pair_skew", "cts_buffers"], flowStages: ["cts"] },
  { id: "groute", title: "Global route", keys: ["grt_wire", "grt_vias", "grt_overflow"], flowStages: ["routing"] },
  { id: "droute", title: "Detailed route", keys: ["drt_wire", "drt_vias", "drt_check_drc"], flowStages: ["routing"] },
  { id: "timing", title: "Timing", keys: ["sta_wns", "sta_tns", "sta_hold_wns", "rcx_wns", "rcx_tns", "rcx_hold_wns"], flowStages: ALL_STAGES },
];

/** The cost metrics of a stage, per flow. */
export const COSTS = [
  { key: "wall_s", label: "Wall time", unit: "s" },
  { key: "cpu_s", label: "CPU time", unit: "s" },
] as const;

export const valueOf = (c: Cell | undefined): number | undefined => (c && "value" in c ? c.value : undefined);

/** A cell as a bar of one flow: the value, or the reason it has none. */
export function cellBar(name: string, c: Cell | undefined, series: number): BarRow {
  if (c === undefined) return { name, failed: "not in the record" };
  if ("value" in c) return { name, value: c.value, series };
  if ("absent" in c) return { name, absent: c.absent };
  return { name, failed: c.failed };
}

const design = (r: Row): string => r.design_id.replace(/^pulp\//, "");

/** The latest row of each design of the target, by design name. */
export function latestRows(t: Target): { run: Run; row: Row & { compare: CompareColumns } }[] {
  const out = new Map<string, { run: Run; row: Row & { compare: CompareColumns } }>();
  for (const run of t.runs) {
    for (const row of run.rows) if (row.compare) out.set(row.design_id, { run, row: row as Row & { compare: CompareColumns } });
  }
  return [...out.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([, v]) => v);
}

/** One chart per row key of `group`: per design of the latest run, ours and ORFS. The caption has
 *  the short like-for-like label; the full note is its tooltip. */
export function groupBars(t: Target, group: CompareGroup): BarChart[] {
  const latest = latestRows(t);
  return group.keys.flatMap((key) => {
    const found = latest.map(({ row }) => ({ row, cr: row.compare.rows.find((x) => x.key === key) }));
    const first = found.find((f) => f.cr)?.cr;
    if (!first) return [];
    return [{
      label: first.label,
      unit: first.unit,
      tag: likeLabel(key),
      tagTitle: first.note,
      rows: found.flatMap(({ row, cr }) =>
        SIDES.map((s, i) => cellBar(latest.length > 1 ? `${design(row)}, ${s.label}` : s.label, cr?.[s.id], i)),
      ),
    }];
  });
}

/** Per design of the latest run, the wall time and the CPU time of each stage, ours and ORFS. A
 *  stage a flow does not have is absent. */
export function costBars(t: Target): BarChart[] {
  return latestRows(t).flatMap(({ row }) =>
    COSTS.map((m) => ({
      label: latestRows(t).length > 1 ? `${m.label}, ${design(row)}` : m.label,
      unit: m.unit,
      tag: "same measure, each flow's own stages",
      rows: row.compare.stages.flatMap((st) =>
        SIDES.map((s, i) => {
          const c = st[s.id];
          const name = `${st.stage}, ${s.label}`;
          return c ? { name, value: c[m.key], series: i } : { name, absent: `${s.label === "ours" ? "our flow" : "ORFS"} has no stage ${st.stage}` };
        }),
      ),
    })),
  );
}

/** The value of one line (`key` of a row, or `cost:<metric>` summed over the stages) of a row and
 *  flow. */
function lineValue(row: Row, key: string, side: "ours" | "orfs"): number | null {
  const c = row.compare;
  if (!c) return null;
  if (key.startsWith("cost:")) {
    const metric = key.slice(5) as (typeof COSTS)[number]["key"];
    const costs = c.stages.flatMap((st) => (st[side] ? [st[side]![metric]] : []));
    return costs.length === 0 ? null : costs.reduce((a, b) => a + b, 0);
  }
  return valueOf(c.rows.find((x) => x.key === key)?.[side]) ?? null;
}

/** The trend data of a group (or of the total cost when `group` is undefined): one line per design
 *  and flow, one chart per row key that two runs or more have. A time has values from the host of
 *  the target only. `undefined` when no key has two runs. */
export function compareTrendData(t: Target, group: CompareGroup | undefined, changes: FlowChange[]): TrendData | undefined {
  const runs = t.runs;
  const designs = [...new Set(runs.flatMap((r) => r.rows.map((x) => x.design_id)))].sort();
  const lines = designs.flatMap((d) => SIDES.map((s) => ({ d, side: s.id, name: `${d.replace(/^pulp\//, "")}, ${s.label}` })));
  const metrics = group
    ? group.keys.flatMap((key) => {
        const cr = runs.flatMap((r) => r.rows).flatMap((r) => r.compare?.rows ?? []).find((x) => x.key === key);
        return cr ? [{ key, label: `${cr.label} (${likeLabel(key)})`, unit: cr.unit, host: false }] : [];
      })
    : COSTS.map((m) => ({ key: `cost:${m.key}`, label: `${m.label}, all stages`, unit: m.unit, host: true }));
  const own = hostRuns(t);
  const values: Record<string, (number | null)[][]> = {};
  const first: Record<string, number> = {};
  const kept = metrics.filter((m) => {
    const series = lines.map((l) =>
      runs.map((run) => {
        if (m.host && !own.includes(run)) return null;
        const row = run.rows.find((x) => x.design_id === l.d);
        return row ? lineValue(row, m.key, l.side) : null;
      }),
    );
    const withValue = runs.filter((_, i) => series.some((s) => s[i] !== null)).length;
    if (withValue < 2) return false;
    values[m.key] = series;
    first[m.key] = Math.max(0, runs.findIndex((_, i) => series.some((s) => s[i] !== null)));
    return true;
  });
  if (kept.length === 0) return undefined;
  const stages = group?.flowStages ?? ALL_STAGES;
  return {
    runs: runs.map((r) => ({ hash: shortHash(r.commit), day: r.date.slice(0, 10), text: stampText(r.date), marks: r.marks })),
    designs: lines.map((l) => l.name),
    metrics: kept.map(({ key, label, unit }) => ({ key, label, unit })),
    values,
    first,
    notProved: lines.map(() => runs.map(() => false)),
    flows: flowsOf(stages, t, changes),
    changes: flowChangesOf(stages, t, changes)
      .filter((c) => c.first !== undefined && c.first > 0)
      .map((c) => ({ at: c.first!, hash: shortHash(c.change.commit), day: c.change.date, text: c.change.text })),
  };
}

/** A cell as table text. */
export const cellText = (c: Cell | undefined, digits: number): string => {
  if (c === undefined) return "not in the record";
  if ("value" in c) return c.value.toLocaleString("en-US", { maximumFractionDigits: digits, minimumFractionDigits: digits });
  return "absent" in c ? "absent" : "failed";
};
