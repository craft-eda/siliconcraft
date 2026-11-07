// The suites without recorded result files: their numbers live in `docs/site/data/*.toml`, each with
// the command and build it came from. Each page section is built from one file, so no number is
// written on a page by hand.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { parse } from "smol-toml";
import { type BarChart, num } from "./benchmarks.ts";

export interface LoggedSection {
  /** One line: what the numbers are and where they come from. */
  meta: string;
  charts: BarChart[];
  head: string[];
  /** The first column is the row name; numeric columns are right aligned. */
  rows: string[][];
}

const load = <T>(file: string): T => parse(readFileSync(join(process.cwd(), file), "utf8")) as T;

const signed = (v: number, digits: number): string => `${v >= 0 ? "+" : ""}${v.toFixed(digits)} %`;
const barChart = (label: string, unit: string, rows: [string, number][]): BarChart => ({
  label,
  unit,
  rows: rows.map(([name, value]) => ({ name, value })),
});

interface IspdPlacementRow {
  hpwl_lg: number;
  hpwl_dp: number;
  gp_over_ref: number;
  legal_errors: number;
  lg_over_gp_pct: number;
  dp_under_lg_pct: number;
  gp_iterations: number;
  dp_passes: number;
  global_s: number;
  detailed_s: number;
  all_s: number;
  peak_gib: number;
  load: number[];
}
interface IspdPlacement {
  source: { command: string; build: string; threads: number; log: string };
  limits: { geomean: number; each: number };
  benchmark: Record<string, IspdPlacementRow>;
}
interface IspdReference {
  source: { scale: number };
  benchmark: Record<string, { hpwl: number }>;
}

export function ispdGate(): LoggedSection {
  const d = load<IspdPlacement>("data/ispd2005-placement.toml");
  const ref = load<IspdReference>("../../bench/reference/ispd2005.toml");
  const rows = Object.entries(d.benchmark).map(([name, r]) => {
    const pinned = ref.benchmark[name];
    if (!pinned) throw new Error(`no ISPD 2005 reference for ${name}`);
    const reference = pinned.hpwl * ref.source.scale;
    return { name, r, reference, lg: r.hpwl_lg / reference, dp: r.hpwl_dp / reference };
  });
  const geomean = Math.exp(rows.reduce((a, x) => a + Math.log(x.dp), 0) / rows.length);
  const worst = rows.reduce((a, b) => (b.dp > a.dp ? b : a));
  return {
    meta: `Geometric mean ${geomean.toFixed(4)} (limit ${d.limits.geomean.toFixed(2)}), largest ratio ${worst.dp.toFixed(4)} on ${worst.name} (limit ${d.limits.each.toFixed(2)}). ${d.source.command}, build ${d.source.build}, ${d.source.threads} threads.`,
    charts: [
      barChart("HPWL after detailed placement over the reference", "%", rows.map((x) => [x.name, (x.dp - 1) * 100])),
      barChart("Legalisation over global placement", "%", rows.map((x) => [x.name, x.r.lg_over_gp_pct])),
      barChart("Global placement iterations", "", rows.map((x) => [x.name, x.r.gp_iterations])),
    ],
    head: ["Benchmark", "HPWL after LG", "HPWL after DP", "Reference", "GP / ref", "LG / ref", "DP / ref", "LG over GP", "DP under LG", "GP iterations", "DP passes", "legal2.pl errors"],
    rows: rows.map((x) => [
      x.name,
      num(x.r.hpwl_lg),
      num(x.r.hpwl_dp),
      num(x.reference),
      x.r.gp_over_ref.toFixed(4),
      x.lg.toFixed(4),
      x.dp.toFixed(4),
      signed(x.r.lg_over_gp_pct, 1),
      signed(-x.r.dp_under_lg_pct, 1),
      num(x.r.gp_iterations),
      num(x.r.dp_passes),
      num(x.r.legal_errors),
    ]),
  };
}

export function ispdCost(): LoggedSection {
  const d = load<IspdPlacement>("data/ispd2005-placement.toml");
  const rows = Object.entries(d.benchmark);
  return {
    meta: `The same run, on a shared host: the times vary from run to run with the load.`,
    charts: [
      barChart("All six steps", "s", rows.map(([n, r]) => [n, r.all_s])),
      barChart("Peak resident memory", "GiB", rows.map(([n, r]) => [n, r.peak_gib])),
    ],
    head: ["Benchmark", "global (s)", "detailed (s)", "All six steps (s)", "Peak resident (GiB)", "Load average at the end"],
    rows: rows.map(([n, r]) => [n, num(r.global_s, 1), num(r.detailed_s, 1), num(r.all_s), num(r.peak_gib, 2), r.load.map((l) => l.toFixed(2)).join(" ")]),
  };
}

interface Bookshelf {
  source: { masters_command: string; load_command: string; load_note: string };
  peak: { all_loads_kib: number; load_average: string };
  benchmark: Record<string, { nodes: number; masters: number; odd_size_nodes: number; terminals: number; nets: number; pins: number; rows: number; load_s: number[] }>;
}

export function bookshelfMasters(): LoggedSection {
  const d = load<Bookshelf>("data/ispd2005-bookshelf.toml");
  const rows = Object.entries(d.benchmark);
  return {
    meta: d.source.masters_command,
    charts: [
      barChart("Nodes", "", rows.map(([n, r]) => [n, r.nodes])),
      barChart("Masters", "", rows.map(([n, r]) => [n, r.masters])),
    ],
    head: ["Benchmark", "Nodes", "Masters", "Nodes per master", "Odd-size nodes"],
    rows: rows.map(([n, r]) => [n, num(r.nodes), num(r.masters), num(r.nodes / r.masters, 2), num(r.odd_size_nodes)]),
  };
}

export function bookshelfLoad(): LoggedSection {
  const d = load<Bookshelf>("data/ispd2005-bookshelf.toml");
  const rows = Object.entries(d.benchmark);
  const gib = d.peak.all_loads_kib / (1024 * 1024);
  return {
    meta: `${d.source.load_command}, two runs on a shared host. Peak resident ${gib.toFixed(2)} GiB over all eight loads (load average ${d.peak.load_average}). ${d.source.load_note}`,
    charts: [barChart("Load time, faster run", "s", rows.map(([n, r]) => [n, Math.min(...r.load_s)]))],
    head: ["Benchmark", "Terminals", "Nets", "Pins", "Rows", "Load, run 1 (s)", "Load, run 2 (s)"],
    rows: rows.map(([n, r]) => [n, num(r.terminals), num(r.nets), num(r.pins), num(r.rows), ...r.load_s.map((s) => num(s, 2))]),
  };
}

interface TimingDriven {
  source: { pinned: string; generated: string; runtime: string };
  design: {
    name: string;
    kind: string;
    cells: number;
    period_ps: number;
    off_wns_ps: number;
    off_tns_ps: number;
    off_hpwl: number;
    off_iterations: number;
    on_iterations: number;
    wns_pct: number;
    tns_pct: number;
    hpwl_pct: number;
    off_s?: number;
    on_s?: number;
  }[];
}

export function timingDrivenDefaults(): LoggedSection {
  const d = load<TimingDriven>("data/placement-sky130.toml");
  const rows = d.design;
  return {
    meta: `Timing weights at the default knobs against none. Pinned: ${d.source.pinned}. Generated: ${d.source.generated}.`,
    charts: [
      barChart("TNS improved by", "%", rows.map((r) => [r.name, r.tns_pct])),
      barChart("WNS improved by", "%", rows.map((r) => [r.name, r.wns_pct])),
      barChart("HPWL longer by", "%", rows.map((r) => [r.name, r.hpwl_pct])),
    ],
    head: ["Design", "Cells", "Period (ps)", "WNS, no weights (ps)", "TNS, no weights (ps)", "HPWL, no weights (dbu)", "Iterations, without and with", "WNS", "TNS", "HPWL"],
    rows: rows.map((r) => [
      r.name,
      num(r.cells),
      num(r.period_ps),
      num(r.off_wns_ps, 1),
      num(r.off_tns_ps, 1),
      num(r.off_hpwl),
      `${r.off_iterations} / ${r.on_iterations}`,
      signed(r.wns_pct, 1),
      signed(r.tns_pct, 1),
      signed(r.hpwl_pct, 2),
    ]),
  };
}

export function timingDrivenRuntime(): LoggedSection {
  const d = load<TimingDriven>("data/placement-sky130.toml");
  const rows = d.design.flatMap((r) => (r.off_s !== undefined && r.on_s !== undefined ? [{ name: r.name, off: r.off_s, on: r.on_s }] : []));
  return {
    meta: `place.global, ${d.source.runtime}.`,
    charts: [barChart("Run time with weights over without", "times", rows.map((r) => [r.name, r.on / r.off]))],
    head: ["Design", "Without weights (s)", "With weights (s)", "Ratio"],
    rows: rows.map((r) => [r.name, num(r.off, 2), num(r.on, 2), (r.on / r.off).toFixed(1)]),
  };
}
