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
  crit_estimate_ns?: number;
  crit_correlate_ns?: number;
  crit_opensta_ns?: number;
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
  kind: "elaborate" | "synth";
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
    | "crit_estimate_ns"
    | "crit_correlate_ns"
    | "crit_opensta_ns"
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
  critEstimate: { key: "crit_estimate_ns", label: "Critical path, estimate", unit: "ns" },
  critCorrelate: { key: "crit_correlate_ns", label: "Critical path, correlate", unit: "ns" },
  critOpensta: { key: "crit_opensta_ns", label: "Critical path, OpenSTA", unit: "ns" },
  wall: { key: "wall_s", label: "Wall time", unit: "s" },
  cpu: { key: "cpu_s", label: "CPU time", unit: "s" },
  rss: { key: "max_rss_mib", label: "Peak memory", unit: "MiB" },
} satisfies Record<string, Metric>;

export const metricsOf = (kind: Target["kind"]): Metric[] =>
  kind === "elaborate" ? [M.ops, M.wall, M.rss] : [
        M.cells,
        M.area,
        M.critEstimate,
        M.critCorrelate,
        M.critOpensta,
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
