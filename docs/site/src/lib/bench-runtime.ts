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

/** One phase of the latest run, for the table, the bars and the scatter. */
export interface LatestPhase extends PhaseKey, RuntimeCell {}

/** The phases of the latest run of the table, in flow order. */
export function latestPhases(table: RuntimeTable): LatestPhase[] {
  const last = table.runs.length - 1;
  return table.keys.flatMap((k, i) => {
    const c = table.cells[i]?.[last];
    return c ? [{ ...k, ...c }] : [];
  });
}

export interface StepBar {
  step: string;
  /** The wall time of the step (its top-level phases and the part `(other)`): the length of the bar. */
  wall: number;
  parts: { path: string; wall: number }[];
}

/** The top-level parts of each step as one bar, in flow order: its top-level phases and the part
 *  `(other)` (a step with no phase has one part, named as the step). A nested phase (its path has
 *  a slash) is inside its parent's time and is not a part of its own. */
export function stepBars(phases: LatestPhase[]): StepBar[] {
  const bars: StepBar[] = [];
  for (const p of phases) {
    if (p.path.includes("/")) continue;
    let bar = bars.find((b) => b.step === p.step);
    if (!bar) {
      bar = { step: p.step, wall: 0, parts: [] };
      bars.push(bar);
    }
    bar.parts.push({ path: p.path, wall: p.wall });
    bar.wall += p.wall;
  }
  return bars;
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
