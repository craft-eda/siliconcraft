// The data of the run-time page (`benchmarks/run-time`): the phases of every step of a design, one
// column per recorded run. Pure functions of `benchmarks.json`; nothing here reads a clock.

import { type Row, type Run, type StepPhase, type Target, hostRuns } from "./benchmarks.ts";

/** The runs a cell is compared with: the latest ones before it. */
export const MEDIAN_RUNS = 7;

/** The fewest earlier runs that give a median. */
export const MIN_BEFORE = 2;

/** The median of a non-empty list. */
export function median(values: number[]): number {
  const v = [...values].sort((a, b) => a - b);
  const mid = v.length >> 1;
  return v.length % 2 === 1 ? (v[mid] as number) : ((v[mid - 1] as number) + (v[mid] as number)) / 2;
}

/**
 * The wall time of each run divided by the median of the (up to `MEDIAN_RUNS`) latest runs before
 * it that have a value. `null` where the run has no value, fewer than `MIN_BEFORE` runs before it
 * have one, or the median is zero.
 */
export function heatmapCells(walls: (number | undefined)[]): (number | null)[] {
  return walls.map((wall, i) => {
    if (wall === undefined) return null;
    const before = walls.slice(0, i).filter((w): w is number => w !== undefined).slice(-MEDIAN_RUNS);
    if (before.length < MIN_BEFORE) return null;
    const med = median(before);
    return med > 0 ? wall / med : null;
  });
}

/** CPU time over wall time times threads: 1 when every thread is busy the whole time. Undefined for a
 *  measurement gap (`measurement_gap`), which has no efficiency. */
export const efficiency = (p: StepPhase, threads: number): number | undefined =>
  p.wall_s > 0 && threads > 0 && !p.measurement_gap ? p.cpu_s / (p.wall_s * threads) : undefined;

/** The share of the wall time with at most one thread busy; undefined without the measurement. */
export const singleShare = (p: StepPhase): number | undefined =>
  p.one_thread_s !== undefined && p.wall_s > 0 ? p.one_thread_s / p.wall_s : undefined;

export interface PhaseKey {
  step: string;
  path: string;
}

const keyText = (k: PhaseKey): string => `${k.step}\u0000${k.path}`;

/** The union of the phase lists in flow order: a phase that a list adds goes after the phase before
 *  it in that list. */
export function mergeKeys(lists: PhaseKey[][]): PhaseKey[] {
  const out: PhaseKey[] = [];
  const seen = new Set<string>();
  for (const list of lists) {
    let at = 0;
    for (const k of list) {
      const id = keyText(k);
      if (seen.has(id)) {
        at = out.findIndex((o) => keyText(o) === id) + 1;
      } else {
        seen.add(id);
        out.splice(at, 0, k);
        at += 1;
      }
    }
  }
  return out;
}

export interface RuntimeRun {
  id: string;
  hash: string;
  /** `2026-10-30`. */
  day: string;
  threads: number;
  marked: boolean;
}

export interface RuntimeCell {
  wall: number;
  cpu: number;
  calls: number;
  /** Wall time over the median of the runs before; null with too few runs before. */
  ratio: number | null;
  /** The row is a measurement gap: its CPU time is above its wall time times the threads. */
  gap?: boolean;
  /** Undefined without `threads`, and for a gap. */
  efficiency?: number;
  singleShare?: number;
}

export interface RuntimeTable {
  design: string;
  runs: RuntimeRun[];
  keys: PhaseKey[];
  /** `cells[key][run]`; null where the run has no such phase. */
  cells: (RuntimeCell | null)[][];
}

const rowOf = (r: Run, design: string): Row | undefined => r.rows.find((x) => x.design_id === design);

/** The designs of the target that have phases in some run, sorted. */
export const designsWithPhases = (t: Target): string[] =>
  [...new Set(t.runs.flatMap((r) => r.rows.filter((x) => (x.phases?.length ?? 0) > 0).map((x) => x.design_id)))].sort();

/** The phases of one design: a column per run of the target's host that recorded phases for it,
 *  oldest first. Wall time depends on the host, so runs of other hosts are not columns. */
export function runtimeTable(t: Target, design: string, shortHash: (c: string) => string): RuntimeTable {
  const runs = hostRuns(t).filter((r) => (rowOf(r, design)?.phases?.length ?? 0) > 0);
  const keys = mergeKeys(runs.map((r) => (rowOf(r, design)?.phases ?? []).map(({ step, path }) => ({ step, path }))));
  const phase = (r: Run, k: PhaseKey) => rowOf(r, design)?.phases?.find((p) => p.step === k.step && p.path === k.path);
  const cells = keys.map((k) => {
    const ratios = heatmapCells(runs.map((r) => phase(r, k)?.wall_s));
    return runs.map((r, i): RuntimeCell | null => {
      const p = phase(r, k);
      if (!p) return null;
      const threads = rowOf(r, design)?.threads ?? 0;
      return {
        wall: p.wall_s,
        cpu: p.cpu_s,
        calls: p.calls,
        ratio: ratios[i] ?? null,
        gap: p.measurement_gap === true,
        efficiency: efficiency(p, threads),
        singleShare: singleShare(p),
      };
    });
  });
  return {
    design,
    runs: runs.map((r) => ({
      id: r.id,
      hash: shortHash(r.commit),
      day: r.date.slice(0, 10),
      threads: rowOf(r, design)?.threads ?? 0,
      marked: r.marks.length > 0,
    })),
    keys,
    cells,
  };
}

/** One step of the heatmap: its own row, with the rows of its phases folded under it. */
export interface StepRow {
  step: string;
  /** The indexes of its phases in `RuntimeTable.keys`, in flow order. */
  keys: number[];
  /** Whether it has phases to fold: false for a step with no phase (one row named as the step). */
  folds: boolean;
  /** Per run: the sum of its top-level parts (a nested phase, with a slash in its path, is inside its parent), the ratio from `heatmapCells` over these
   *  sums; null where the run has none of its parts. */
  cells: (RuntimeCell | null)[];
}

/** The steps of the table in flow order, each with its wall and CPU time per run. */
export function stepRows(table: RuntimeTable): StepRow[] {
  const rows: StepRow[] = [];
  table.keys.forEach((k, i) => {
    let row = rows.find((r) => r.step === k.step);
    if (!row) {
      row = { step: k.step, keys: [], folds: false, cells: [] };
      rows.push(row);
    }
    row.keys.push(i);
  });
  for (const row of rows) {
    const first = table.keys[row.keys[0] as number];
    row.folds = row.keys.length > 1 || first?.path !== row.step;
    const sums = table.runs.map((r, j): RuntimeCell | null => {
      const parts = row.keys
        .filter((i) => !(table.keys[i]?.path ?? "").includes("/"))
        .map((i) => table.cells[i]?.[j])
        .filter((c): c is RuntimeCell => !!c);
      if (parts.length === 0) return null;
      const wall = parts.reduce((a, c) => a + c.wall, 0);
      const cpu = parts.reduce((a, c) => a + c.cpu, 0);
      const gap = parts.some((c) => c.gap === true);
      return {
        wall,
        cpu,
        calls: 1,
        ratio: null,
        gap,
        efficiency: !gap && wall > 0 && r.threads > 0 ? cpu / (wall * r.threads) : undefined,
      };
    });
    const ratios = heatmapCells(sums.map((c) => c?.wall));
    row.cells = sums.map((c, j) => (c ? { ...c, ratio: ratios[j] ?? null } : null));
  }
  return rows;
}

/** The most runs a design page draws as columns: the latest ones. The page stays the same size
 *  as the number of runs grows; the ratios still use every run before the first column. */
export const MAX_COLUMNS = 30;

/** The last `n` of a list (all of it when it is shorter). */
const tail = <T>(list: T[], n: number): T[] => list.slice(Math.max(0, list.length - n));

/** The heatmap of a design: its runs, the table and the step rows cut to the latest `n` runs. The
 *  ratios are those over all runs, so the first column keeps the ratio to the runs before it. */
export function heatmapView(table: RuntimeTable, n: number = MAX_COLUMNS): { table: RuntimeTable; steps: StepRow[]; before: number } {
  const steps = stepRows(table);
  const before = Math.max(0, table.runs.length - n);
  return {
    table: { ...table, runs: tail(table.runs, n), cells: table.cells.map((row) => tail(row, n)) },
    steps: steps.map((s) => ({ ...s, cells: tail(s.cells, n) })),
    before,
  };
}

/** The numbers of a design on the entry page: the wall time of all steps in the latest run and
 *  its ratio to the median of the runs before it (the rule of the heatmap). */
export interface DesignSummary {
  design: string;
  runs: number;
  latestWall: number;
  /** Null with fewer than `MIN_BEFORE` runs before. */
  ratio: number | null;
}

export function designSummary(table: RuntimeTable): DesignSummary {
  const steps = stepRows(table);
  const totals = table.runs.map((_, j) => {
    const cells = steps.flatMap((s) => (s.cells[j] ? [s.cells[j] as RuntimeCell] : []));
    return cells.length === 0 ? undefined : cells.reduce((a, c) => a + c.wall, 0);
  });
  return {
    design: table.design,
    runs: table.runs.length,
    latestWall: totals[totals.length - 1] ?? 0,
    ratio: heatmapCells(totals)[totals.length - 1] ?? null,
  };
}

/** The part of a design id in the address of its page: letters, digits, `.`, `_` and `-`, every other
 *  run of characters one dash. Two designs that give one name are an error, never one page. */
export function pageNames(designs: string[]): Map<string, string> {
  const out = new Map<string, string>();
  const used = new Map<string, string>();
  for (const d of designs) {
    const name = d.replace(/[^A-Za-z0-9._-]+/g, "-").replace(/^[-.]+|[-.]+$/g, "");
    if (name === "") throw new Error(`design "${d}" has no name valid in an address`);
    const other = used.get(name);
    if (other !== undefined && other !== d) throw new Error(`designs "${other}" and "${d}" have the same page name "${name}"`);
    used.set(name, d);
    out.set(d, name);
  }
  return out;
}

/** The kit part of the address: the kit, or `all` for a target with no kit. */
export const kitPage = (kit: string): string => (kit === "" ? "all" : kit.replace(/[^A-Za-z0-9._-]+/g, "-"));

/** The address of the heatmap page of a design. */
export const designHref = (kit: string, name: string): string => `/benchmarks/run-time/${kitPage(kit)}/${name}/`;

/** One phase of the latest run, for the table and the scatter. */
export interface LatestPhase extends PhaseKey, RuntimeCell {}

/** The phases of the latest run of the table, in flow order. */
export function latestPhases(table: RuntimeTable): LatestPhase[] {
  const last = table.runs.length - 1;
  return table.keys.flatMap((k, i) => {
    const c = table.cells[i]?.[last];
    return c ? [{ ...k, ...c }] : [];
  });
}


/** How a heatmap cell is drawn: `fast` or `slow` against the median, `even` at 1, `none` with no
 *  ratio. `percent` is the share of the full colour (0 to 60): the strongest colour is at twice the
 *  median or at half of it. */
export function heatStyle(ratio: number | null): { dir: "fast" | "slow" | "even" | "none"; percent: number } {
  if (ratio === null || !(ratio > 0)) return { dir: "none", percent: 0 };
  const t = Math.min(1, Math.abs(Math.log2(ratio)));
  const percent = Math.round(t * 60);
  if (percent === 0) return { dir: "even", percent: 0 };
  return { dir: ratio > 1 ? "slow" : "fast", percent };
}

/** The pages of the run-time benchmark: one per design with recorded phases in each kit. The
 *  designs of a kit have distinct page names. */
export function runtimePages<E extends { kit: string; target: Target }>(
  entries: E[],
): { kit: string; name: string; entry: E; design: string }[] {
  const out: { kit: string; name: string; entry: E; design: string }[] = [];
  const seen = new Set<string>();
  for (const entry of entries) {
    const designs = designsWithPhases(entry.target);
    const names = pageNames(designs);
    for (const design of designs) {
      const kit = kitPage(entry.kit);
      const name = names.get(design)!;
      if (seen.has(`${kit}/${name}`)) throw new Error(`two pages for ${kit}/${name}`);
      seen.add(`${kit}/${name}`);
      out.push({ kit, name, entry, design });
    }
  }
  return out;
}
