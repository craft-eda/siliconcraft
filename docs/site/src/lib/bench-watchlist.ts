// The watchlist of a trend metric: one row per design with its latest value, its change from the
// previous clean run and a small trend line on its own scale. Pure functions of the trend data
// (`trendData`), drawn on the server by `BenchWatchlist.astro`.

import type { TrendData } from "./benchmarks.ts";

/** The point a value is compared with: the latest earlier run of the design with a value that is
 *  not marked (off main or dirty). */
export function previousPoint(values: (number | null | undefined)[], marked: boolean[], i: number): { i: number; v: number } | null {
  for (let j = i - 1; j >= 0; j--) {
    const v = values[j];
    if (v !== null && v !== undefined && !marked[j]) return { i: j, v };
  }
  return null;
}

const whole = new Intl.NumberFormat("en-US", { maximumFractionDigits: 0 });
const small = new Intl.NumberFormat("en-US", { maximumSignificantDigits: 2 });

/** `+50 (+5.0 %)`: the change from `before` to `now`; no percentage from zero; below 1 % two
 *  significant digits (`+0.036 %`), so a small change is not shown as 0.0 %. */
export function deltaText(now: number, before: number): string {
  const d = now - before;
  const sign = d > 0 ? "+" : d < 0 ? "-" : "";
  const abs = Math.abs(d);
  const text = `${sign}${abs >= 100 ? whole.format(abs) : small.format(abs)}`;
  if (before === 0) return text;
  const a = Math.abs((d / Math.abs(before)) * 100);
  const ptext = a >= 1 || a === 0 ? a.toFixed(1) : String(Number(a.toPrecision(2)));
  return `${text} (${sign}${ptext} %)`;
}

export interface WatchRow {
  design: string;
  /** The design index in `TrendData.designs`. */
  d: number;
  /** The latest run with a value. */
  latest?: { i: number; v: number };
  /** The latest earlier clean run with a value. */
  previous?: { i: number; v: number };
  change?: number;
  /** Undefined without a previous value or from zero. */
  pct?: number;
  /** The latest value is from an earlier run than the latest run of the target. */
  stale: boolean;
}

/** The rows of one metric: changed designs first by the size of the change in percent, then
 *  designs with no previous value, then designs with no value in the latest run. */
export function watchRows(data: TrendData, key: string): WatchRow[] {
  const marked = data.runs.map((r) => r.marks.length > 0);
  const last = data.runs.length - 1;
  const rows = data.designs.flatMap((design, d): WatchRow[] => {
    const values = data.values[key]?.[d] ?? [];
    let i = values.length - 1;
    while (i >= 0 && (values[i] === null || values[i] === undefined)) i--;
    if (i < 0) return [];
    const latest = { i, v: values[i] as number };
    const previous = previousPoint(values, marked, i) ?? undefined;
    const change = previous ? latest.v - previous.v : undefined;
    const pct = previous && previous.v !== 0 && change !== undefined ? (change / Math.abs(previous.v)) * 100 : undefined;
    return [{ design, d, latest, previous, change, pct, stale: i !== last }];
  });
  const rank = (r: WatchRow) => (r.stale ? 3 : r.pct !== undefined ? 0 : r.change !== undefined ? 1 : 2);
  return rows.sort((a, b) => rank(a) - rank(b) || Math.abs(b.pct ?? 0) - Math.abs(a.pct ?? 0) || a.design.localeCompare(b.design));
}

export type Tone = "better" | "worse" | "neutral" | "same" | "none";

/** How a change reads for a metric with the direction `better`. */
export function tone(change: number | undefined, better: "lower" | "higher" | "none" | undefined): Tone {
  if (change === undefined) return "none";
  if (change === 0) return "same";
  if (better === "lower") return change < 0 ? "better" : "worse";
  if (better === "higher") return change > 0 ? "better" : "worse";
  return "neutral";
}

const r1 = (v: number) => Math.round(v * 10) / 10;

/** The smallest y range of a trend line, as a share of its largest absolute value: a change of
 *  0.1 % does not fill the height. */
export const MIN_SPAN = 0.1;

export interface Sparkline {
  /** The clean runs with a value, in run order. */
  points: { i: number; v: number; x: number; y: number }[];
  /** The y of a value on this line's scale. */
  yOf: (v: number) => number;
}

/** A trend line `w` by `h` px with `pad` px inside: x on the run axis shared by all rows (`n` runs),
 *  y on the range of this design alone, at least `MIN_SPAN` of its largest absolute value, centred. */
export function sparkline(values: (number | null)[], marked: boolean[], n: number, w: number, h: number, pad: number): Sparkline {
  const pts = values.flatMap((v, i) => (v === null || v === undefined || marked[i] ? [] : [{ i, v }]));
  const lo = pts.length ? Math.min(...pts.map((p) => p.v)) : 0;
  const hi = pts.length ? Math.max(...pts.map((p) => p.v)) : 0;
  const span = Math.max(hi - lo, MIN_SPAN * Math.max(Math.abs(lo), Math.abs(hi)));
  const mid = (hi + lo) / 2;
  const yOf = (v: number) => (span === 0 ? h / 2 : r1(h - pad - ((v - (mid - span / 2)) / span) * (h - 2 * pad)));
  return {
    points: pts.map(({ i, v }) => ({ i, v, x: n <= 1 ? w / 2 : r1(pad + (i / (n - 1)) * (w - 2 * pad)), y: yOf(v) })),
    yOf,
  };
}
