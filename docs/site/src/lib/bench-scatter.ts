// The pure parts of the run-time scatter (`BenchRuntime.tsx`): which phases are drawn, the ticks of
// both axes, the size of a point and which points get a label. No imports, so the browser island
// can use them without the data loader.

/** A phase is drawn when it took at least this long (s). Shorter ones stay in the table. */
export const MIN_WALL_S = 0.1;

/** The number of points with a text label. */
export const LABELLED = 5;

/** The largest radius of a point (px); the area follows the CPU time up to it. */
export const MAX_RADIUS = 12;
export const MIN_RADIUS = 3;

export interface Axis {
  ticks: number[];
  domain: [number, number];
}

/** The powers of ten that cover the positive values: the domain runs from the decade below the
 *  smallest to the decade above the largest, so every tick is a decade and the grid has no more
 *  lines. Values of 0 or less are ignored; with none, the decades 0.1 to 10. */
export function decadeAxis(values: number[]): Axis {
  const v = values.filter((x) => x > 0 && Number.isFinite(x));
  if (v.length === 0) return { ticks: [0.1, 1, 10], domain: [0.1, 10] };
  let lo = Math.floor(Math.log10(Math.min(...v)));
  let hi = Math.ceil(Math.log10(Math.max(...v)));
  if (lo === Math.log10(Math.min(...v))) lo -= 1;
  if (hi === Math.log10(Math.max(...v))) hi += 1;
  const ticks: number[] = [];
  for (let k = lo; k <= hi; k++) ticks.push(Number(`1e${k}`));
  return { ticks, domain: [ticks[0]!, ticks[ticks.length - 1]!] };
}

/** The efficiency axis: from 0 to the larger of 100 % and the top value rounded up to a tick. The
 *  ticks are 0, 25, 50, 75 and 100 %, and above 100 % every 25 % up to 200 %, every 50 % up to
 *  400 % and every 100 % beyond. */
export function percentAxis(top: number): Axis {
  const t = Number.isFinite(top) ? Math.max(1, top) : 1;
  const step = t <= 2 ? 0.25 : t <= 4 ? 0.5 : 1;
  const end = Math.ceil(t / step - 1e-9) * step;
  const ticks = [0, 0.25, 0.5, 0.75, 1];
  for (let x = 1 + step; x <= end + 1e-9; x += step) ticks.push(Math.round(x * 1000) / 1000);
  return { ticks, domain: [0, end] };
}

export interface Split<T> {
  /** The phases to draw. */
  shown: T[];
  /** Phases with no wall time: they cannot sit on a log axis. */
  zeroWall: number;
  /** Phases with a wall time under `MIN_WALL_S`. */
  small: number;
  /** Phases with no efficiency. */
  unmeasured: number;
  /** Measurement gaps: their efficiency is not drawn. */
  gaps: number;
}

/** Splits the phases of the latest run into the ones to draw and the counts of the others. */
export function splitPhases<T extends { wall: number; efficiency?: number; gap?: boolean }>(phases: T[]): Split<T> {
  const out: Split<T> = { shown: [], zeroWall: 0, small: 0, unmeasured: 0, gaps: 0 };
  for (const p of phases) {
    if (!(p.wall > 0)) out.zeroWall++;
    else if (p.wall < MIN_WALL_S) out.small++;
    else if (p.gap) out.gaps++;
    else if (p.efficiency === undefined) out.unmeasured++;
    else out.shown.push(p);
  }
  return out;
}

/** The radius of a point: its area follows the CPU time, capped at `MAX_RADIUS`. */
export function dotRadius(cpu: number, maxCpu: number): number {
  if (!(cpu > 0) || !(maxCpu > 0)) return MIN_RADIUS;
  return Math.min(MAX_RADIUS, MIN_RADIUS + (MAX_RADIUS - MIN_RADIUS) * Math.sqrt(Math.min(1, cpu / maxCpu)));
}

/** The `n` points with the most CPU time, the largest first; ties keep the input order. */
export function costliest<T extends { cpu: number }>(points: T[], n: number = LABELLED): T[] {
  return points
    .map((p, i) => ({ p, i }))
    .sort((a, b) => b.p.cpu - a.p.cpu || a.i - b.i)
    .slice(0, n)
    .map((x) => x.p);
}

/** The slot of each step in the series palette, in order of first appearance. */
export function stepSlots(steps: string[], slots: number): Map<string, number> {
  const m = new Map<string, number>();
  for (const s of steps) if (!m.has(s)) m.set(s, m.size % slots);
  return m;
}
