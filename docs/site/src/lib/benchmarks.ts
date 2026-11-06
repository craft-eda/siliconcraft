// The recorded benchmark runs that `cargo xtask docs` writes (`docs/site/generated/benchmarks.json`,
// `xtask-stack/src/benchmarks.rs`), and the helpers the benchmark pages share. Dates come from the
// run stamps in the data; nothing here reads a clock.

import { readFileSync } from "node:fs";
import { join } from "node:path";

export interface Row {
  design_id: string;
  status: string;
  failed_step?: string;
  error_code?: string;
  cells?: number;
  flops?: number;
  area_um2?: number;
  // The placement and clock tree columns of a pnr row.
  hpwl_dbu?: number;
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
  // The delay of the worst setup path (no wires, harness period) by timer; `async` is the worst
  // recovery or removal path of OpenSTA.
  setup_path_delay_estimate_ns?: number;
  setup_path_delay_correlate_ns?: number;
  setup_path_delay_opensta_ns?: number;
  async_path_delay_opensta_ns?: number;
  // The worst setup endpoint of one timer timed in the other.
  cross_ours_in_opensta_delta_relative?: number;
  cross_ours_in_opensta_agrees?: boolean;
  cross_opensta_in_ours_delta_relative?: number;
  cross_opensta_in_ours_agrees?: boolean;
  // The setup checks at the clock period of the variant.
  tns_at_design_period_estimate_ns?: number;
  tns_at_design_period_correlate_ns?: number;
  tns_at_design_period_opensta_ns?: number;
  wns_at_design_period_estimate_ns?: number;
  wns_at_design_period_correlate_ns?: number;
  wns_at_design_period_opensta_ns?: number;
  violating_endpoints_at_design_period_estimate?: number;
  violating_endpoints_at_design_period_correlate?: number;
  violating_endpoints_at_design_period_opensta?: number;
  ops?: number;
  registers?: number;
  wall_s: number;
  cpu_s?: number;
  max_rss_mib: number;
  equiv?: string;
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
  rows: Row[];
}

export interface Change {
  design_id: string;
  kind: "newly_ok" | "newly_failing" | "area" | "cpu" | "equiv";
  from_status?: string;
  to_status?: string;
  from?: number;
  to?: number;
  pct?: number;
}

export interface Target {
  kind: "elaborate" | "synth" | "pnr";
  host_id: string;
  runs: Run[];
  changed: { from?: string; to?: string; items: Change[] };
}

export interface Benchmarks {
  git: { available: boolean; main_ref: string; note?: string };
  thresholds: { area_pct: number; cpu_pct: number; quiet_load_per_core: number };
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

/** The target, or `undefined` when no run of it is recorded yet. */
export function findTarget(suite: string, target: string): Target | undefined {
  return loadBenchmarks().suites[suite]?.targets[target];
}

export function getTarget(suite: string, target: string): Target {
  const t = loadBenchmarks().suites[suite]?.targets[target];
  if (!t) throw new Error(`no benchmark target ${suite} / ${target} in benchmarks.json`);
  return t;
}

export const shortHash = (commit: string): string => commit.slice(0, 7);

/** `2026-10-30T19:30:16Z` as `2026-10-30 19:30 UTC`. */
export const stampText = (date: string): string => `${date.slice(0, 10)} ${date.slice(11, 16)} UTC`;

/** The runs of the host that the target follows, oldest first. */
export const hostRuns = (t: Target): Run[] => t.runs.filter((r) => r.host_id === t.host_id);

/** Runs of other hosts, listed but not trended. */
export const otherHostRuns = (t: Target): Run[] => t.runs.filter((r) => r.host_id !== t.host_id);

export const latestRun = (t: Target): Run => {
  const run = t.runs[t.runs.length - 1];
  if (!run) throw new Error("a benchmark target has no runs");
  return run;
};

export const okCount = (r: Run): number => r.rows.filter((x) => x.status === "ok").length;

/** A run is marked when it is off main or dirty: drawn apart and left out of trend lines. */
export const isMarked = (r: Run): boolean => r.marks.length > 0;

export interface Metric {
  key:
    | "ops"
    | "registers"
    | "cells"
    | "flops"
    | "area_um2"
    | "hpwl_dbu"
    | "hpwl_after_cts_dbu"
    | "cts_skew_ps"
    | "cts_buffers"
    | "setup_path_delay_estimate_ns"
    | "setup_path_delay_correlate_ns"
    | "setup_path_delay_opensta_ns"
    | "async_path_delay_opensta_ns"
    | "wall_s"
    | "cpu_s"
    | "max_rss_mib";
  label: string;
  unit: string;
}

const M = {
  ops: { key: "ops", label: "Word operations", unit: "" },
  cells: { key: "cells", label: "Cells", unit: "" },
  area: { key: "area_um2", label: "Area", unit: "um^2" },
  setupEstimate: { key: "setup_path_delay_estimate_ns", label: "Setup path delay, estimate", unit: "ns" },
  setupCorrelate: { key: "setup_path_delay_correlate_ns", label: "Setup path delay, correlate", unit: "ns" },
  setupOpensta: { key: "setup_path_delay_opensta_ns", label: "Setup path delay, OpenSTA", unit: "ns" },
  asyncOpensta: { key: "async_path_delay_opensta_ns", label: "Recovery or removal path delay, OpenSTA", unit: "ns" },
  hpwl: { key: "hpwl_dbu", label: "Wirelength after detailed placement", unit: "dbu" },
  hpwlCts: { key: "hpwl_after_cts_dbu", label: "Wirelength after the clock tree", unit: "dbu" },
  skew: { key: "cts_skew_ps", label: "Clock skew", unit: "ps" },
  clockBuffers: { key: "cts_buffers", label: "Clock buffers", unit: "" },
  wall: { key: "wall_s", label: "Wall time", unit: "s" },
  cpu: { key: "cpu_s", label: "CPU time", unit: "s" },
  rss: { key: "max_rss_mib", label: "Peak memory", unit: "MiB" },
} satisfies Record<string, Metric>;

export const metricsOf = (kind: Target["kind"]): Metric[] =>
  kind === "elaborate" ? [M.ops, M.wall, M.rss] : kind === "pnr" ? [
        M.cells,
        M.hpwl,
        M.hpwlCts,
        M.skew,
        M.clockBuffers,
        M.wall,
        M.cpu,
        M.rss,
      ] : [
        M.cells,
        M.area,
        M.setupEstimate,
        M.setupCorrelate,
        M.setupOpensta,
        M.asyncOpensta,
        M.wall,
        M.cpu,
        M.rss,
      ];

/** The data of the trend charts (`BenchTrends.tsx`): the runs of the target's host, the designs
 *  that any of them has, and per metric the value of each design in each run. */
export function trendData(t: Target) {
  const runs = hostRuns(t);
  const designs: string[] = [];
  for (const run of runs) {
    for (const r of run.rows) if (!designs.includes(r.design_id)) designs.push(r.design_id);
  }
  designs.sort();
  const metrics = metricsOf(t.kind);
  const find = (run: Run, d: string) => run.rows.find((r) => r.design_id === d);
  const values: Record<string, (number | null)[][]> = {};
  for (const m of metrics) {
    values[m.key] = designs.map((d) =>
      runs.map((run) => {
        const row = find(run, d);
        const v = row?.status === "ok" ? row[m.key] : undefined;
        return v === undefined ? null : v;
      }),
    );
  }
  return {
    runs: runs.map((r) => ({
      hash: shortHash(r.commit),
      day: r.date.slice(0, 10),
      text: stampText(r.date),
      marks: r.marks,
    })),
    designs,
    metrics,
    values,
    notProved: designs.map((d) =>
      runs.map((run) => find(run, d)?.marks.includes("not_proved_equivalent") ?? false),
    ),
  };
}

export const num = (v: number | undefined, digits = 0): string =>
  v === undefined
    ? ""
    : v.toLocaleString("en-US", { maximumFractionDigits: digits, minimumFractionDigits: digits });
