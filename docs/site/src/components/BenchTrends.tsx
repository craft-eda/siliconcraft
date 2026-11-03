// Trend charts of one benchmark target: one chart per metric, one line per design, one point per
// run (label: short hash and date). The static table above it carries the data, so the page reads
// without JavaScript; the charts are drawn in the browser only (Recharts draws no chart on the
// server), so the page shows the tables and lists first and the charts when the script runs.
//
// A run that is off main or dirty is not part of a trend line: its points are hollow and stand
// alone. A point of a row that is not proved equivalent is a diamond instead of a circle. Colours
// come from `src/styles/benchmarks.css` (both themes); nothing animates, so reduced motion is
// respected by construction.
//
// Data shapes: `values[metric][design][run]` is a number, or null when the design did not produce
// the metric in that run. The page builds it from `benchmarks.json` (`trendData` of the page).

import { useId, useRef, useState } from "react";
import { Brush, CartesianGrid, Line, LineChart, XAxis, YAxis } from "recharts";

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
}

export interface TrendData {
  runs: TrendRun[];
  designs: string[];
  metrics: TrendMetric[];
  values: Record<string, (number | null)[][]>;
  /** `notProved[design][run]`. */
  notProved: boolean[][];
}

const W = 760;
const H = 300;
const MARGIN = { top: 10, right: 16, bottom: 4, left: 8 };

/** Golden-angle hues: neighbouring designs get distinct colours. */
const hue = (i: number): number => Math.round((i * 137.508) % 360);

const compact = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 2 });
const full = new Intl.NumberFormat("en-US", { maximumFractionDigits: 2 });

interface DotProps {
  cx?: number;
  cy?: number;
  payload?: Record<string, unknown>;
  index?: number;
}

/** What the pointer or focus is on: a design and a run (an index into `TrendData.runs`) and the
 *  point position in pixels inside the plot. */
interface Hot {
  d: number;
  i: number;
  x: number;
  y: number;
}

type Pick = (d: number, i: number, el: Element) => void;

/** A point: circle, or diamond when the row is not proved equivalent; hollow when the run is
 *  marked. An invisible larger circle is the hit area. `focusable`: a tab stop (only when one
 *  design is shown, so the chart is not hundreds of tab stops). */
function makeDot(
  d: number,
  hollow: boolean,
  pick: Pick,
  clear: () => void,
  focusable: boolean,
  label: (d: number, i: number) => string,
) {
  return function Dot(p: DotProps) {
    const { cx, cy, payload, index } = p;
    if (cx === undefined || cy === undefined || !payload) return <g key={`e${index}`} />;
    const i = payload.x as number;
    const bad = payload[`p${d}`] === true;
    const cls = `bench-pt bench-dd bench-d-${d}${hollow ? " bench-pt-hollow" : ""}`;
    const style = { "--h": hue(d) } as React.CSSProperties;
    const on = (e: { currentTarget: Element }) => pick(d, i, e.currentTarget);
    return (
      <g
        key={`d${index}`}
        className="bench-hit"
        tabIndex={focusable ? 0 : undefined}
        role="img"
        aria-label={label(d, i)}
        onMouseEnter={on}
        onFocus={on}
        onClick={on}
        onMouseLeave={clear}
        onBlur={clear}
      >
        <circle cx={cx} cy={cy} r={8} className="bench-hitarea" />
        {bad ? (
          <path
            className={cls}
            style={style}
            d={`M${cx} ${cy - 4.5}L${cx + 4.5} ${cy}L${cx} ${cy + 4.5}L${cx - 4.5} ${cy}Z`}
          />
        ) : (
          <circle className={cls} style={style} cx={cx} cy={cy} r={3.2} />
        )}
      </g>
    );
  };
}

function Tick(props: { x?: number; y?: number; payload?: { value: number }; runs: TrendRun[] }) {
  const { x = 0, y = 0, payload, runs } = props;
  const r = payload ? runs[payload.value] : undefined;
  if (!r) return <g />;
  return (
    <g transform={`translate(${x},${y + 6}) rotate(-40)`}>
      <text className={`bench-tick${r.marks.length ? " bench-tick-marked" : ""}`} textAnchor="end">
        {r.hash} {r.day.slice(5)}
      </text>
    </g>
  );
}

/** The tooltip of one point: only that design's value at that run. Placed over the chart
 *  (absolute), so showing it moves nothing. */
function PointTip({ hot, data, metric, width }: { hot: Hot; data: TrendData; metric: TrendMetric; width: number }) {
  const run = data.runs[hot.i];
  const v = data.values[metric.key]?.[hot.d]?.[hot.i];
  if (!run || v === undefined || v === null) return null;
  const marks = [...run.marks, ...(data.notProved[hot.d]?.[hot.i] ? ["not_proved_equivalent"] : [])];
  const left = Math.min(Math.max(hot.x, 110), Math.max(width - 110, 110));
  const below = hot.y < 100;
  return (
    <div
      className="bench-tooltip"
      role="tooltip"
      style={{
        left,
        top: hot.y,
        transform: below ? "translate(-50%, 12px)" : "translate(-50%, calc(-100% - 12px))",
      }}
    >
      <strong>
        <span className="bench-swatch" style={{ "--h": hue(hot.d) } as React.CSSProperties} />
        {data.designs[hot.d]}
      </strong>
      <div>
        {full.format(v)} {metric.unit}
      </div>
      <div>
        {run.hash} {run.text}
      </div>
      {marks.length > 0 && <div>{marks.join(", ").replaceAll("_", " ")}</div>}
    </div>
  );
}

function MetricChart({ data, metric, only }: { data: TrendData; metric: TrendMetric; only: number | null }) {
  const series = data.values[metric.key] ?? [];
  const last = Math.max(data.runs.length - 1, 0);
  const [range, setRange] = useState<[number, number]>([0, last]);
  const [hot, setHot] = useState<Hot | null>(null);
  const plot = useRef<HTMLDivElement>(null);
  const shown = data.designs.map((_, d) => d).filter((d) => only === null || d === only);
  const rows = data.runs.map((run, i) => {
    const row: Record<string, number | boolean | null> = { x: i };
    for (const d of shown) {
      const v = series[d]?.[i] ?? null;
      const marked = run.marks.length > 0;
      row[`c${d}`] = marked ? null : v;
      row[`m${d}`] = marked ? v : null;
      row[`p${d}`] = data.notProved[d]?.[i] ?? false;
    }
    return row;
  });
  // A log axis needs positive values.
  const log =
    only === null &&
    rows.every((r) => shown.every((d) => (r[`c${d}`] ?? 1) !== 0 && (r[`m${d}`] ?? 1) !== 0));
  const title = `${metric.label}${metric.unit ? ` (${metric.unit})` : ""}`;
  const id = useId();
  const labelId = `${id}-label`;
  const lo = Math.min(range[0], last);
  const hi = Math.min(range[1], last);
  const zoomed = lo !== 0 || hi !== last;
  const ticks = data.runs.map((_, i) => i).filter((i) => i >= lo && i <= hi);
  const pick: Pick = (d, i, el) => {
    const f = plot.current?.getBoundingClientRect();
    if (!f) return;
    const r = el.getBoundingClientRect();
    setHot({ d, i, x: r.left - f.left + r.width / 2, y: r.top - f.top + r.height / 2 });
  };
  const clear = () => setHot(null);
  const label = (d: number, i: number) => {
    const v = series[d]?.[i];
    const run = data.runs[i];
    const val = v === null || v === undefined ? "no value" : `${full.format(v)} ${metric.unit}`;
    return `${data.designs[d]}, ${val}, ${run?.hash} ${run?.day}`;
  };
  return (
    <figure className="bench-chart" aria-labelledby={labelId}>
      <figcaption id={labelId}>
        {title}
        <button
          type="button"
          className="bench-reset"
          onClick={() => setRange([0, last])}
          disabled={!zoomed}
        >
          Reset zoom
        </button>
      </figcaption>
      <div className="bench-plot" ref={plot}>
        {hot && <style>{`.bench-plot .bench-dd:not(.bench-d-${hot.d}){opacity:.15}`}</style>}
        <LineChart
          width={W}
          height={H}
          data={rows}
          margin={MARGIN}
          className="bench-svg"
          accessibilityLayer={false}
        >
          <CartesianGrid className="bench-grid" vertical={false} />
          <XAxis
            dataKey="x"
            type="number"
            allowDataOverflow
            domain={[lo - 0.3, hi + 0.3]}
            ticks={ticks}
            height={74}
            tickLine={false}
            interval={0}
            tick={(p: object) => (
              <Tick {...(p as { x: number; y: number; payload: { value: number } })} runs={data.runs} />
            )}
            className="bench-axis"
          />
          <YAxis
            width={56}
            scale={log ? "log" : "linear"}
            domain={log ? ["auto", "auto"] : [0, "auto"]}
            tickFormatter={(v: number) => compact.format(v)}
            tickLine={false}
            className="bench-axis"
          />
          {shown.map((d) => (
            <Line
              key={`c${d}`}
              dataKey={`c${d}`}
              type="linear"
              className={`bench-line bench-dd bench-d-${d}`}
              style={{ stroke: `hsl(${hue(d)} var(--bench-s) var(--bench-l))`, strokeWidth: 1.5 }}
              connectNulls
              isAnimationActive={false}
              dot={makeDot(d, false, pick, clear, only !== null, label)}
              activeDot={false}
            />
          ))}
          {shown.map((d) => (
            <Line
              key={`m${d}`}
              dataKey={`m${d}`}
              type="linear"
              stroke="none"
              isAnimationActive={false}
              dot={makeDot(d, true, pick, clear, only !== null, label)}
              activeDot={false}
            />
          ))}
          {data.runs.length > 1 && (
            <Brush
              dataKey="x"
              height={26}
              travellerWidth={10}
              startIndex={lo}
              endIndex={hi}
              tickFormatter={(i: number) => data.runs[i]?.hash ?? ""}
              onChange={(r) => {                if (r.startIndex !== undefined && r.endIndex !== undefined)
                  setRange([r.startIndex, r.endIndex]);
              }}
              className="bench-brush"
            />
          )}
        </LineChart>
        {hot && <PointTip hot={hot} data={data} metric={metric} width={plot.current?.clientWidth ?? W} />}
      </div>
    </figure>
  );
}

export default function BenchTrends({ data }: { data: TrendData }) {
  const [only, setOnly] = useState<number | null>(null);
  const selectId = useId();
  return (
    <div className="bench-trends">
      <div className="bench-picker">
        <label htmlFor={selectId}>Design </label>
        <select
          id={selectId}
          value={only ?? ""}
          onChange={(e) => setOnly(e.target.value === "" ? null : Number(e.target.value))}
        >
          <option value="">All designs</option>
          {data.designs.map((name, d) => (
            <option key={name} value={d}>
              {name}
            </option>
          ))}
        </select>
      </div>
      <p className="bench-legend">
        Solid points are clean runs on main and joined by lines. Hollow points are runs that are off
        main or dirty; they stand alone. A diamond is a row that is not proved equivalent. Hover or
        tap a point for its value; pick one design to reach the points with the keyboard. Drag the
        handles under a chart (arrow keys work on a focused handle) to zoom to a range of runs.
      </p>
      {data.metrics.map((m) => (
        <MetricChart key={m.key} data={data} metric={m} only={only} />
      ))}
    </div>
  );
}
