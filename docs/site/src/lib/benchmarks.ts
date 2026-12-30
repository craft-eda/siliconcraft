// The recorded benchmark runs that `cargo xtask docs` writes (`docs/site/generated/benchmarks.json`,
// `xtask-stack/src/benchmarks.rs`), and the helpers the benchmark pages share. Dates come from the
// run stamps in the data; nothing here reads a clock.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import type { PpaGoals } from "./bench-goals.ts";

/** One phase of a flow step (`phases.json` of the step; `design/platform/phase-recording`). */
export interface StepPhase {
  /** The flow step the phase ran in. */
  step: string;
  path: string;
  calls: number;
  wall_s: number;
  cpu_s: number;
  /** The time with at most one thread busy; absent where the host has no `/proc`. */
  one_thread_s?: number;
  /** Set where the CPU time is above the wall time times the threads (plus 5 %): the two were not
   *  measured over the same work, so there is no efficiency. */
  measurement_gap?: boolean;
}

/** The stages of the flow, in flow order: the pages of `STAGES`. */
export const STAGE_IDS = ["elaborate", "synth", "placement", "cts", "routing"] as const;
export type StageId = (typeof STAGE_IDS)[number];

export interface Row {
  design_id: string;
  status: string;
  failed_step?: string;
  /** The stage of `failed_step`; absent for a step the flow does not know (read as the first stage). */
  failed_stage?: StageId;
  /** The last stage the design was asked to run; a stage after it was not run. */
  until?: StageId;
  error_code?: string;
  cells?: number;
  // The placement and clock tree columns of a pnr row.
  hpwl_dbu?: number;
  hpwl_after_repair_dbu?: number;
  hpwl_after_cts_dbu?: number;
  cts_skew_ps?: number;
  cts_latency_min_ps?: number;
  cts_latency_max_ps?: number;
  cts_buffers?: number;
  cts_buffer_area_um2?: number;
  cts_wire_dbu?: number;
  route_overflow_um?: number;
  route_overflow_gcell_layers?: number;
  route_peak_utilisation?: number;
  route_grid_wirelength_um?: number;
  route_run_wirelength_um?: number;
  route_vias?: number;
  route_iterations?: number;
  route_wall_s?: number;
  route_max_rss_mib?: number;
  // The clock period the run used.
  clock_period_ns?: number;
  wall_s: number;
  cpu_s?: number;
  max_rss_mib: number;
  equiv?: string;
  /** The numbers of the steps, by the key of the registry (`Benchmarks.metrics`); absent when the
   *  row has none (old files have the `cost.*` keys only). */
  metrics?: Record<string, number>;
  /** The phases of every step of the run, in flow order (a pnr row: the run at `threads`); absent
   *  when the run recorded none. */
  phases?: StepPhase[];
  /** The thread count of the run the times are from; absent in old files. */
  threads?: number;
  marks: string[];
}

export interface Run {
  id: string;
  file: string;
  commit: string;
  dirty: boolean;
  on_main?: boolean;
  date: string;
  host_id: string;
  cores: number;
  load?: number;
  marks: string[];
  /** The indexes of the flow changes (`Benchmarks.flow_changes`) that the commit contains. */
  flow_changes: number[];
  rows: Row[];
  /** The ids of the runs of several corpora that make this run (`mergeTargets`); absent for one. */
  ids?: string[];
}

/** One change of the flow (a file of `bench/flow-changes/`): the rows of its stages do not compare with
 *  the rows before it. */
export interface FlowChange {
  /** The subject of the commit, by which the generator finds it. */
  subject: string;
  /** The hash it was found at; empty when `git` was not there. */
  commit: string;
  date: string;
  text: string;
  stages: string[];
  /** Whether the commit was found: false only when `git` was not there. */
  known: boolean;
}

export interface Change {
  design_id: string;
  kind: "newly_ok" | "newly_failing" | "cpu" | "equiv" | "metric" | "phase";
  /** The key of the registry, for the kind `metric`. */
  key?: string;
  /** The flow step and the phase path, for the kind `phase`. */
  step?: string;
  path?: string;
  from_status?: string;
  to_status?: string;
  from?: number;
  to?: number;
  pct?: number;
}

export interface Target {
  kind: "pnr";
  host_id: string;
  runs: Run[];
  changed: { from?: string; to?: string; items: Change[] };
}

/** One entry of the metric registry (`bench/metrics.toml`) as the generator writes it. */
export interface RegistryEntry {
  key: string;
  /** The page it is drawn on; absent for a key of no stage. */
  stage?: StageId;
  label: string;
  unit: string;
  digits: number;
  better: "lower" | "higher" | "none";
  change?: { abs?: number; pct?: number };
  host_bound: boolean;
  stage_timing: boolean;
}

export interface Benchmarks {
  git: { available: boolean; main_ref: string; note?: string };
  thresholds: { cpu_pct: number; quiet_load_per_core: number };
  flow_changes: FlowChange[];
  /** The registry in file order, `cost.*` expanded once per step. */
  metrics?: RegistryEntry[];
  /** The goals set by the project (`bench/reference/ppa-goals.toml`); not measured results. */
  ppa_goals?: PpaGoals;
  suites: Record<string, { targets: Record<string, Target> }>;
}

/** Reads the data. It is generated, so a missing file means the pages were not generated. */
export function loadBenchmarks(): Benchmarks {
  const file = join(process.cwd(), "generated", "benchmarks.json");
  try {
    return JSON.parse(readFileSync(file, "utf8")) as Benchmarks;
  } catch {
    throw new Error(`${file} is missing or unreadable: run \`cargo xtask docs\` first`);
  }
}

export const shortHash = (commit: string): string => commit.slice(0, 7);

/** `2026-10-30T19:30:16Z` as `2026-10-30 19:30 UTC`. */
export const stampText = (date: string): string => `${date.slice(0, 10)} ${date.slice(11, 16)} UTC`;

/** The runs of the host that the target follows, oldest first. */
export const hostRuns = (t: Target): Run[] => t.runs.filter((r) => r.host_id === t.host_id);

/** Runs of other hosts: their sizes are drawn, their times and memory are not. */
export const otherHostRuns = (t: Target): Run[] => t.runs.filter((r) => r.host_id !== t.host_id);

export const latestRun = (t: Target): Run => {
  const run = t.runs[t.runs.length - 1];
  if (!run) throw new Error("a benchmark target has no runs");
  return run;
};

/** A run is marked when it is off main or dirty: left out of the trend lines and the comparisons. */
export const isMarked = (r: Run): boolean => r.marks.length > 0;

// ---------------------------------------------------------------------------------------
// Metrics

export type MetricKey = {
  [K in keyof Row]-?: Row[K] extends number | undefined ? K : never;
}[keyof Row];

export interface Metric {
  /** A column of the row (`MetricKey`), or a key of the registry (`Row.metrics`). */
  key: string;
  label: string;
  /** The heading of a column of a table (at most two lines; the label is its tooltip). */
  short?: string;
  unit: string;
  /** Digits in a table cell. */
  digits: number;
  /** The value depends on the host (time, memory), so only runs of one host compare. */
  hostBound?: boolean;
  /** The direction of an improvement, for a metric of the registry. */
  better?: RegistryEntry["better"];
}

/** The value of a metric in a row: its column, or its key in the `metrics` of the row. */
export function rowValue(r: Row, key: string): number | undefined {
  const v = r.metrics?.[key] ?? (r as unknown as Record<string, unknown>)[key];
  return typeof v === "number" ? v : undefined;
}

/** The value of a metric in a row that may not exist. */
const valueIn = (r: Row | undefined, key: string): number | undefined => (r ? rowValue(r, key) : undefined);

const toMetric = (e: RegistryEntry): Metric => ({
  key: e.key,
  label: e.label,
  unit: e.unit,
  digits: e.digits,
  better: e.better,
  ...(e.host_bound ? { hostBound: true } : {}),
});

/** The registry metrics drawn on a stage, in registry order, without the stage timing. */
export const registryMetrics = (data: Pick<Benchmarks, "metrics">, stage: Stage["id"]): Metric[] =>
  (data.metrics ?? []).filter((e) => e.stage === stage && !e.stage_timing).map(toMetric);

/** The setup and hold slack of a stage, shown at the top of its page. */
export const stageTiming = (data: Pick<Benchmarks, "metrics">, stage: Stage["id"]): Metric[] =>
  (data.metrics ?? []).filter((e) => e.stage === stage && e.stage_timing).map(toMetric);

/** The step of a registry key: its first segment, or the one after `cost.`. */
export const stepOf = (key: string): string => {
  const parts = key.split(".");
  return parts[0] === "cost" ? (parts[1] ?? "cost") : (parts[0] ?? key);
};

// `better`: the direction of an improvement, drawn by the watchlist. `none` for a size of the
// design or an input of the run, where a change is neither good nor bad.
const M = {
  sources: { key: "read.sources", short: "Sources", label: "Source files", unit: "", digits: 0, better: "none" },
  sourceBytes: { key: "read.bytes", short: "Bytes", label: "Source bytes", unit: "B", digits: 0, better: "none" },
  modules: { key: "elaborate.modules", short: "Modules", label: "Modules", unit: "", digits: 0, better: "none" },
  ops: { key: "elaborate.ops", short: "Operations", label: "Operations", unit: "", digits: 0, better: "none" },
  instances: { key: "elaborate.instances", short: "Instances", label: "Instances", unit: "", digits: 0, better: "none" },
  mapCells: { key: "map.cells", short: "Cells", label: "Cells after the map", unit: "", digits: 0, better: "none" },
  mapArea: { key: "map.area_um2", short: "Area", label: "Area after the map, each module once", unit: "um^2", digits: 1, better: "lower" },
  mapSeqArea: { key: "map.seq_area_um2", short: "Sequential area", label: "Sequential area after the map", unit: "um^2", digits: 1, better: "lower" },
  mapFlops: { key: "map.flops", short: "Flops", label: "Flops after the map", unit: "", digits: 0, better: "none" },
  mapGates: { key: "map.clock_gates", short: "Clock gates", label: "Clock gates after the map", unit: "", digits: 0, better: "none" },
  mapDepth: { key: "map.aig_levels", short: "Logic depth", label: "Logic depth at the map input (AIG levels)", unit: "", digits: 0, better: "lower" },
  optNodesBefore: { key: "opt.aig_ands_before", short: "Nodes before", label: "AIG nodes before optimisation", unit: "", digits: 0, better: "none" },
  optNodesAfter: { key: "opt.aig_ands_after", short: "Nodes after", label: "AIG nodes after optimisation", unit: "", digits: 0, better: "none" },
  optAreaBefore: { key: "opt.area_before_um2", short: "Area before", label: "Area before optimisation", unit: "um^2", digits: 1, better: "lower" },
  optAreaAfter: { key: "opt.area_after_um2", short: "Area after", label: "Area after optimisation", unit: "um^2", digits: 1, better: "lower" },
  period: { key: "clock_period_ns", short: "Period", label: "Clock period of the run", unit: "ns", digits: 3, better: "none" },
  hpwl: { key: "hpwl_dbu", short: "HPWL", label: "HPWL after detailed placement", unit: "dbu", digits: 0, better: "lower" },
  hpwlCts: { key: "hpwl_after_cts_dbu", short: "HPWL", label: "HPWL after the clock tree", unit: "dbu", digits: 0, better: "lower" },
  skew: { key: "cts_skew_ps", short: "Skew", label: "Clock skew", unit: "ps", digits: 1, better: "lower" },
  latencyMin: { key: "cts_latency_min_ps", short: "Latency min", label: "Clock latency, min", unit: "ps", digits: 1, better: "none" },
  latencyMax: { key: "cts_latency_max_ps", short: "Latency max", label: "Clock latency, max", unit: "ps", digits: 1, better: "lower" },
  clockBuffers: { key: "cts_buffers", short: "Buffers", label: "Clock buffers", unit: "", digits: 0, better: "lower" },
  clockArea: { key: "cts_buffer_area_um2", short: "Buffer area", label: "Clock buffer area", unit: "um^2", digits: 1, better: "lower" },
  clockWire: { key: "cts_wire_dbu", short: "Clock wire", label: "Clock wire", unit: "dbu", digits: 0, better: "lower" },
  routeOverflow: { key: "route_overflow_um", short: "Overflow", label: "Route overflow", unit: "um", digits: 1, better: "lower" },
  routeOverflowCells: { key: "route_overflow_gcell_layers", short: "Overflow", label: "Route overflow", unit: "GCell-layers", digits: 0, better: "lower" },
  routePeak: { key: "route_peak_utilisation", short: "Peak use", label: "Route peak utilisation", unit: "", digits: 2, better: "lower" },
  routeGrid: { key: "route_grid_wirelength_um", short: "Wire, GCell", label: "Route wire, GCell centres", unit: "um", digits: 0, better: "lower" },
  routeRun: { key: "route_run_wirelength_um", short: "Wire", label: "Route wire, reported form", unit: "um", digits: 0, better: "lower" },
  routeVias: { key: "route_vias", short: "Vias", label: "Route vias", unit: "", digits: 0, better: "lower" },
  routeIterations: { key: "route_iterations", short: "Iterations", label: "Route iterations", unit: "", digits: 0, better: "none" },
  routeWall: { key: "route_wall_s", short: "Route wall", label: "Route time", unit: "s", digits: 1, hostBound: true, better: "lower" },
  routeRss: { key: "route_max_rss_mib", short: "Route memory", label: "Route peak memory", unit: "MiB", digits: 0, hostBound: true, better: "lower" },
} satisfies Record<string, Metric>;

/** The time and memory of the steps of one stage of a run (`stage_<stage>_wall_s`, ... of the
 *  generator): the steps of a stage are counted on its page only, so the stages add up to the
 *  flow. */
const stageCost = (id: StageId) =>
  ({
    wall: { key: `stage_${id}_wall_s`, short: "Wall", label: "Wall time of the stage", unit: "s", digits: 1, hostBound: true, better: "lower" },
    cpu: { key: `stage_${id}_cpu_s`, short: "CPU", label: "CPU time of the stage", unit: "s", digits: 1, hostBound: true, better: "lower" },
    rss: { key: `stage_${id}_max_rss_mib`, short: "Memory", label: "Peak memory of the stage", unit: "MiB", digits: 0, hostBound: true, better: "lower" },
  }) satisfies Record<string, Metric>;
const COST = Object.fromEntries(STAGE_IDS.map((id) => [id, stageCost(id)])) as Record<StageId, ReturnType<typeof stageCost>>;

// ---------------------------------------------------------------------------------------
// Flow stages and kits

/** One value of the overview: `sum` over the designs, or the `max` of them. */
export interface OverviewMetric {
  metric: Metric;
  agg: "sum" | "max";
}

export interface Stage {
  id: StageId;
  title: string;
  href: string;
  /** The targets of the stage: this name, or this name and a kit after a dash. */
  target: string;
  /** Charts, in this order. */
  charts: Metric[];
  /** Columns of the compact table. */
  columns: Metric[];
  /** A design that has this value reached the stage; `undefined`: its status is ok. */
  reached?: MetricKey;
  overview: OverviewMetric[];
}

const sum = (metric: Metric): OverviewMetric => ({ metric, agg: "sum" });
const max = (metric: Metric): OverviewMetric => ({ metric, agg: "max" });

export const STAGES: Stage[] = [
  {
    id: "elaborate",
    title: "Elaboration",
    href: "/benchmarks/corpus-elaborate/",
    target: "sc-pnr",
    charts: [M.sources, M.modules, M.ops, M.instances],
    columns: [M.sources, M.modules, M.ops, COST.elaborate.wall, COST.elaborate.cpu, COST.elaborate.rss],
    overview: [sum(M.ops), sum(COST.elaborate.wall), max(COST.elaborate.rss)],
  },
  {
    id: "synth",
    title: "Synthesis",
    href: "/benchmarks/corpus-synth/",
    target: "sc-pnr",
    charts: [M.mapCells, M.mapArea, M.mapSeqArea, M.mapFlops, M.mapGates, M.mapDepth, M.optNodesBefore, M.optNodesAfter, M.optAreaBefore, M.optAreaAfter],
    columns: [M.mapCells, M.mapArea, M.mapSeqArea, M.mapFlops, M.mapGates, M.mapDepth, COST.synth.wall, COST.synth.cpu, COST.synth.rss],
    overview: [sum(M.mapArea), sum(COST.synth.wall), max(COST.synth.rss)],
  },
  {
    id: "placement",
    title: "Placement",
    href: "/benchmarks/corpus-placement/",
    target: "sc-pnr",
    charts: [M.hpwl],
    columns: [M.period, M.hpwl, COST.placement.wall, COST.placement.cpu, COST.placement.rss],
    reached: "hpwl_dbu",
    overview: [sum(M.hpwl), sum(COST.placement.wall), max(COST.placement.rss)],
  },
  {
    id: "cts",
    title: "Clock tree",
    href: "/benchmarks/corpus-cts/",
    target: "sc-pnr",
    charts: [M.hpwlCts, M.skew, M.latencyMax, M.clockBuffers, M.clockArea, M.clockWire],
    columns: [M.hpwlCts, M.skew, M.latencyMin, M.latencyMax, M.clockBuffers, M.clockArea, M.clockWire, COST.cts.wall, COST.cts.rss],
    reached: "hpwl_after_cts_dbu",
    overview: [sum(M.hpwlCts), max(M.skew), sum(M.clockBuffers)],
  },
  {
    id: "routing",
    title: "Routing",
    href: "/benchmarks/corpus-routing/",
    target: "sc-pnr",
    charts: [M.routeOverflow, M.routePeak, M.routeRun, M.routeVias],
    columns: [M.routeOverflow, M.routeOverflowCells, M.routePeak, M.routeGrid, M.routeRun, M.routeVias, M.routeIterations, M.routeWall, M.routeRss, COST.routing.wall, COST.routing.rss],
    reached: "route_run_wirelength_um",
    overview: [sum(M.routeRun), sum(M.routeOverflow), sum(M.routeWall), max(M.routeRss)],
  },
];

export const getStage = (id: Stage["id"]): Stage => {
  const stage = STAGES.find((s) => s.id === id);
  if (!stage) throw new Error(`no benchmark stage ${id}`);
  return stage;
};

const KIT_LABELS: Record<string, string> = { asap7: "ASAP7", sky130: "sky130" };

/** The first tab of kits with the same newest run: the more modern node. */
const FIRST_KIT = "asap7";

export interface StageTarget {
  suite: string;
  name: string;
  /** Empty when the stage does not depend on a kit. */
  kit: string;
  label: string;
  target: Target;
}

/** The targets named `prefix`, or `prefix` and a kit after a dash, in tab order: the kit with the
 *  newest run first, then ASAP7 and the others by name. A kit in the data appears here without a new page. */
export function kitTargets(prefix: string, suites: Benchmarks["suites"] = loadBenchmarks().suites): StageTarget[] {
  const found: StageTarget[] = [];
  for (const [suite, s] of Object.entries(suites)) {
    for (const [name, target] of Object.entries(s.targets)) {
      if (name === prefix) found.push({ suite, name, kit: "", label: "", target });
      else if (name.startsWith(`${prefix}-`)) {
        const kit = name.slice(prefix.length + 1);
        found.push({ suite, name, kit, label: KIT_LABELS[kit] ?? kit, target });
      }
    }
  }
  // A target of one name in several corpora (`corpus`, `corpus/rtl-bench`) is one target: its
  // designs are one list.
  const merged: StageTarget[] = [];
  for (const e of found) {
    const same = merged.find((m) => m.name === e.name);
    if (!same) merged.push(e);
    else {
      same.suite = `${same.suite}, ${e.suite}`;
      same.target = mergeTargets(same.target, e.target);
    }
  }
  // The kit with the newest run is the first tab; equal dates keep the ASAP7 first, then the names.
  const newest = (e: StageTarget) => e.target.runs.map((r) => r.date).sort().at(-1) ?? "";
  const rank = (kit: string) => (kit === FIRST_KIT ? "" : kit);
  return merged.sort((a, b) => newest(b).localeCompare(newest(a)) || rank(a.kit).localeCompare(rank(b.kit)));
}

/** Two targets of one name from two corpora as one: the runs of one commit, host and state (dirty,
 *  on main) are one run with the rows of both, dated by the later one; the others stay as they are.
 *  Runs in date order, the host that of the latest run, the changed lists one after the other.
 *  Needed while each corpus is its own sweep; goes when one sweep records every corpus (#1360). */
export function mergeTargets(a: Target, b: Target): Target {
  const key = (r: Run) => `${r.commit}|${r.host_id}|${r.dirty}|${r.on_main}`;
  const groups = new Map<string, Run[]>();
  for (const r of [...a.runs, ...b.runs]) groups.set(key(r), [...(groups.get(key(r)) ?? []), r]);
  const runs = [...groups.values()].map((g): Run => {
    if (g.length === 1) return g[0]!;
    const first = g[0]!;
    const loads = g.flatMap((r) => (r.load === undefined ? [] : [r.load]));
    return {
      ...first,
      ids: g.map((r) => r.id),
      date: g.map((r) => r.date).sort().at(-1)!,
      ...(loads.length ? { load: Math.max(...loads) } : {}),
      marks: [...new Set(g.flatMap((r) => r.marks))],
      flow_changes: [...new Set(g.flatMap((r) => r.flow_changes))].sort((x, y) => x - y),
      rows: g.flatMap((r) => r.rows).sort((x, y) => x.design_id.localeCompare(y.design_id)),
    };
  });
  runs.sort((x, y) => x.date.localeCompare(y.date));
  const withItems = [a, b].find((t) => t.changed.items.length > 0) ?? a;
  return {
    kind: a.kind,
    host_id: runs.at(-1)?.host_id ?? a.host_id,
    runs,
    changed: { ...withItems.changed, items: [...a.changed.items, ...b.changed.items] },
  };
}

/** The targets of a stage in tab order. */
export const stageTargets = (stage: Stage): StageTarget[] => kitTargets(stage.target);

/** Recorded targets that no stage page draws: the sweeps of ORFS (`bench corpus pnr --flow orfs`, also from the files of our flow),
 *  the runs of `--front` and `--min-search`, which `--front-summary` reads, and the runs of
 *  `--front-at` and `--all-out`, which the grade of `--front-summary --front-at` reads. */
const UNDRAWN_TARGETS = ["orfs-pnr", "orfs-from-sc", "sc-front", "orfs-front", "sc-frontat", "orfs-frontat", "sc-allout"];

/** Throws on a recorded target that belongs to no stage: it would be on no page. */
export function checkTargetsHaveStage(): void {
  for (const [suite, s] of Object.entries(loadBenchmarks().suites)) {
    for (const name of Object.keys(s.targets)) {
      const pages = [...STAGES.map((st) => st.target), ...UNDRAWN_TARGETS];
      if (!pages.some((p) => name === p || name.startsWith(`${p}-`))) {
        throw new Error(`benchmark target ${suite}/${name} belongs to no stage: add it to STAGES in benchmarks.ts`);
      }
    }
  }
}

/** The runs that compare for a metric, oldest first. */
export const metricRuns = (t: Target, m: Metric): Run[] => (m.hostBound ? hostRuns(t) : t.runs);

/** What a stage page says of a design in a run: `ok` (the stage ran through), `failed` (it failed in
 *  this stage), `not_reached` (it failed in an earlier stage) or `not_run` (it was not asked to
 *  run this stage). A failure in a later stage leaves this stage `ok`. */
export type StageState = "ok" | "failed" | "not_reached" | "not_run";

/** The last stage a design was asked to run: the field of the row, `routing` for a row without
 *  one (every recorded run). The one place that reads it. */
const untilOf = (r: Row): StageId => r.until ?? "routing";

const stageIndex = (id: StageId): number => STAGE_IDS.indexOf(id);

export function stageState(id: StageId, r: Row): StageState {
  if (stageIndex(id) > stageIndex(untilOf(r))) return "not_run";
  if (r.status === "ok") return "ok";
  const at = stageIndex(r.failed_stage ?? STAGE_IDS[0]);
  return at < stageIndex(id) ? "not_reached" : at === stageIndex(id) ? "failed" : "ok";
}

/** The designs of a run by what a stage page says of them. */
export interface StageCounts {
  passed: number;
  failed: number;
  failedEarlier: number;
  notRun: number;
}

export function stageCounts(id: StageId, rows: Row[]): StageCounts {
  const n = (s: StageState) => rows.filter((r) => stageState(id, r) === s).length;
  return { passed: n("ok"), failed: n("failed"), failedEarlier: n("not_reached"), notRun: n("not_run") };
}

/** `6 of 6 designs passed`, then `1 failed`, `2 failed earlier` and `3 not run` where the count is
 *  not 0. The designs not run are not in the total. */
export function countsText(c: StageCounts): string {
  const total = c.passed + c.failed + c.failedEarlier;
  const more = [
    c.failed > 0 ? `${c.failed} failed` : "",
    c.failedEarlier > 0 ? `${c.failedEarlier} failed earlier` : "",
    c.notRun > 0 ? `${c.notRun} not run` : "",
  ].filter((t) => t !== "");
  return [`${c.passed} of ${total} designs passed`, ...more].join(", ");
}

/** The rows a stage page lists: the designs asked to run the stage that got to it. */
export const stageRows = (id: StageId, rows: Row[]): Row[] =>
  rows.filter((r) => {
    const s = stageState(id, r);
    return s === "ok" || s === "failed";
  });

/** Whether the design got through the stage in the run, with the value that marks the stage when
 *  the stage has one (a run of an old flow may lack it). */
export const reachedStage = (stage: Stage, r: Row): boolean =>
  stageState(stage.id, r) === "ok" && (stage.reached ? r[stage.reached] !== undefined : true);

const statusText = (r: Row): string =>
  r.failed_step ? `${r.status} at ${r.failed_step}` : r.status;

/** Why a row is not ok, for a chart or a list: status, failed step and code. */
export const failureText = (r: Row): string =>
  r.error_code ? `${statusText(r)}, ${r.error_code}` : statusText(r);

// ---------------------------------------------------------------------------------------
// Charts

/** The latest run of one metric as bars (`BenchBars.astro`). A row has a value, or `failed` when
 *  the design has none because it failed, or `absent` when the tool has no such step (with what it
 *  does not do), or none of them when it was not measured. */
export interface BarRow {
  name: string;
  value?: number;
  failed?: string;
  absent?: string;
  /** A categorical colour slot (`--bench-series-<n>`) instead of the bar colour. */
  series?: number;
}

export interface BarChart {
  label: string;
  unit: string;
  /** A short label after the title, such as how far the chart is like for like; `tagTitle` is
   *  its tooltip. */
  tag?: string;
  tagTitle?: string;
  rows: BarRow[];
}

/** The metrics of a stage on a target: `trends` have values in two runs or more and are drawn over
 *  the runs; `bars` have them in one run and are drawn per design. A metric without any value is in
 *  neither. */
export function splitCharts(stage: Stage, t: Target, extra: Metric[] = []): { trends: Metric[]; bars: Metric[] } {
  return splitMetrics(t, [...stage.charts, ...extra]);
}

/** The metrics of `metrics` on a target, split as `splitCharts` does. */
export function splitMetrics(t: Target, metrics: Metric[]): { trends: Metric[]; bars: Metric[] } {
  const trends: Metric[] = [];
  const bars: Metric[] = [];
  for (const m of metrics) {
    const runs = metricRuns(t, m).filter((run) => run.rows.some((r) => rowValue(r, m.key) !== undefined)).length;
    if (runs > 1) trends.push(m);
    else if (runs === 1) bars.push(m);
  }
  return { trends, bars };
}

/** The charts of one step of the flow. */
export interface StepGroup {
  step: string;
  trends: Metric[];
  bars: Metric[];
}

/** The registry metrics of a target grouped by step, the steps in the order of their first
 *  metric in the registry; a metric without a value is left out and so is a step without any. */
export function stageGroups(t: Target, metrics: Metric[]): StepGroup[] {
  const steps: string[] = [];
  for (const m of metrics) if (!steps.includes(stepOf(m.key))) steps.push(stepOf(m.key));
  return steps
    .map((step) => ({ step, ...splitMetrics(t, metrics.filter((m) => stepOf(m.key) === step)) }))
    .filter((g) => g.trends.length + g.bars.length > 0);
}

/** The text of a change of the changed list. `registry` names and formats a change of kind `metric`. */
export function changeText(c: Change, registry: RegistryEntry[] = []): string {
  const pct = c.pct === undefined ? "" : ` (${c.pct >= 0 ? "+" : ""}${c.pct.toFixed(1)} %)`;
  switch (c.kind) {
    case "newly_ok":
      return `now ok (was ${c.from_status ?? "absent"})`;
    case "newly_failing":
      return `now ${c.to_status ?? "failing"} (was ${c.from_status ?? "absent"})`;
    case "cpu":
      return `CPU time ${num(c.from, 1)} to ${num(c.to, 1)} s${pct}`;
    case "equiv":
      return `equivalence ${c.from_status ?? "absent"} to ${c.to_status ?? "absent"}`;
    case "metric": {
      const e = registry.find((x) => x.key === c.key);
      const digits = e?.digits ?? 1;
      const unit = e?.unit ? ` ${e.unit}` : "";
      return `${e?.label ?? c.key ?? "metric"} ${num(c.from, digits)} to ${num(c.to, digits)}${unit}${pct}`;
    }
    case "phase":
      return `phase ${c.step ?? "?"} / ${c.path ?? "?"} wall time ${num(c.from, 1)} s (median of the runs before) to ${num(c.to, 1)} s${pct}`;
  }
}

/** One metric of the latest run that has it, per design. */
export function barChart(t: Target, m: Metric, stage?: StageId): BarChart {
  const run = metricRuns(t, m).findLast((r) => r.rows.some((row) => rowValue(row, m.key) !== undefined)) ?? latestRun(t);
  // On a stage page a design that was not asked to run the stage, or failed before it, is no bar.
  const listed = stage === undefined ? run.rows : stageRows(stage, run.rows);
  const rows = [...listed].sort((a, b) => a.design_id.localeCompare(b.design_id));
  return {
    label: m.label,
    unit: m.unit,
    rows: rows.map((r) => {
      const value = rowValue(r, m.key);
      if (value !== undefined) return { name: r.design_id, value };
      const failed = stage === undefined ? r.status !== "ok" : stageState(stage, r) === "failed";
      return failed ? { name: r.design_id, failed: failureText(r) } : { name: r.design_id };
    }),
  };
}

/** A flow change of a stage on a target: the change and the first run of the target (an index into
 *  `t.runs`) whose commit contains it; `undefined` when no run does yet. */
export interface StageFlowChange {
  change: FlowChange;
  first?: number;
}

/** The flow changes that name `stage`, in file order, with the first run of `t` that contains each. */
export const stageFlowChanges = (stage: Stage, t: Target, changes: FlowChange[]): StageFlowChange[] =>
  flowChangesOf([stage.id], t, changes);

/** The flow changes that name any of `stages`, in file order, with the first run of `t` that
 *  contains each. */
export function flowChangesOf(stages: string[], t: Target, changes: FlowChange[]): StageFlowChange[] {
  return changes
    .map((change, i) => ({ change, i }))
    .filter(({ change }) => change.stages.some((s) => stages.includes(s)))
    .map(({ change, i }) => {
      const first = t.runs.findIndex((r) => r.flow_changes.includes(i));
      return first < 0 ? { change } : { change, first };
    });
}

export interface TrendRun {
  hash: string;
  /** `2026-10-30`. */
  day: string;
  /** `2026-10-30 19:30 UTC`. */
  text: string;
  marks: string[];
}

export interface TrendMetric {
  key: string;
  label: string;
  unit: string;
  /** The direction of an improvement; undefined: none known. */
  better?: RegistryEntry["better"];
}

/** The values of metrics over the runs of a target, for the watchlist (`BenchWatchlist.astro`).
 *  `values[metric][design][run]` is a number, or null when the design has no value in that run. */
export interface TrendData {
  runs: TrendRun[];
  designs: string[];
  metrics: TrendMetric[];
  values: Record<string, (number | null)[][]>;
  /** Per metric, the first run with a value: a metric bound to one host starts there. */
  first: Record<string, number>;
  /** `notProved[design][run]`. */
  notProved: boolean[][];
}

/** The trend data of a target: all runs, the designs that any of them has, and per metric the
 *  value of each design in each run. A metric bound to a host has values from the host of the
 *  target only; `first` is the first run of a metric with a value. */
export function trendData(t: Target, metrics: Metric[]): TrendData {
  const runs = t.runs;
  const designs: string[] = [];
  for (const run of runs) {
    for (const r of run.rows) if (!designs.includes(r.design_id)) designs.push(r.design_id);
  }
  designs.sort();
  const find = (run: Run, d: string) => run.rows.find((r) => r.design_id === d);
  const values: Record<string, (number | null)[][]> = {};
  const first: Record<string, number> = {};
  for (const m of metrics) {
    const keep = metricRuns(t, m);
    const series = designs.map((d) =>
      runs.map((run) => (keep.includes(run) ? (valueIn(find(run, d), m.key) ?? null) : null)),
    );
    values[m.key] = series;
    first[m.key] = Math.max(0, runs.findIndex((_, i) => series.some((s) => s[i] !== null)));
  }
  return {
    runs: runs.map((r) => ({
      hash: shortHash(r.commit),
      day: r.date.slice(0, 10),
      text: stampText(r.date),
      marks: r.marks,
    })),
    designs,
    metrics: metrics.map(({ key, label, unit, better }) => ({ key, label, unit, ...(better ? { better } : {}) })),
    values,
    first,
    notProved: designs.map((d) =>
      runs.map((run) => find(run, d)?.marks.includes("not_proved_equivalent") ?? false),
    ),
  };
}

// ---------------------------------------------------------------------------------------
// The overview

export interface OverviewPoint {
  /** The value over the designs the run shares with the latest run, as a share of the same value
   *  of the latest run. */
  ratio: number;
  marked: boolean;
  label: string;
}

export interface OverviewTile {
  label: string;
  unit: string;
  agg: OverviewMetric["agg"];
  /** Over all designs of the latest run with a value. */
  value: number;
  /** Change in percent from the run before, over the designs both have. */
  delta?: number;
  deltaAgainst?: string;
  points: OverviewPoint[];
}

/** A value per run, comparable across runs even when the set of designs changes: each run is
 *  compared with the latest run over the designs both have. */
export function overviewTile(t: Target, o: OverviewMetric): OverviewTile | undefined {
  const { metric: m, agg } = o;
  const runs = metricRuns(t, m).filter((run) => run.rows.some((r) => rowValue(r, m.key) !== undefined));
  const latest = runs[runs.length - 1];
  if (!latest) return undefined;
  const combine = (xs: number[]) => (agg === "sum" ? xs.reduce((a, b) => a + b, 0) : Math.max(...xs));
  const valuesOf = (run: Run) => {
    const out = new Map<string, number>();
    for (const r of run.rows) {
      const v = rowValue(r, m.key);
      if (v !== undefined) out.set(r.design_id, v);
    }
    return out;
  };
  const last = valuesOf(latest);
  const points: OverviewPoint[] = [];
  for (const run of runs) {
    const here = valuesOf(run);
    const common = [...here.keys()].filter((d) => last.has(d));
    if (common.length === 0) continue;
    const bottom = combine(common.map((d) => last.get(d) as number));
    if (bottom === 0) continue;
    const ratio = combine(common.map((d) => here.get(d) as number)) / bottom;
    points.push({
      ratio,
      marked: isMarked(run),
      label: `${shortHash(run.commit)}, ${run.date.slice(0, 10)}: ${(ratio * 100).toFixed(1)} % of the latest run over ${common.length} designs`,
    });
  }
  const tile: OverviewTile = { label: m.label, unit: m.unit, agg, value: combine([...last.values()]), points };
  const before = runs[runs.length - 2];
  if (before) {
    const here = valuesOf(before);
    const common = [...here.keys()].filter((d) => last.has(d));
    const from = combine(common.map((d) => here.get(d) as number));
    if (common.length > 0 && from !== 0) {
      tile.delta = (combine(common.map((d) => last.get(d) as number)) / from - 1) * 100;
      tile.deltaAgainst = shortHash(before.commit);
    }
  }
  return tile;
}

export const num = (v: number | undefined, digits = 0): string =>
  v === undefined
    ? ""
    : v.toLocaleString("en-US", { maximumFractionDigits: digits, minimumFractionDigits: digits });

const compactFormat = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 2 });

/** `7.29B`, `1.08K`, `0.43`. */
export const compact = (v: number): string => compactFormat.format(v);
