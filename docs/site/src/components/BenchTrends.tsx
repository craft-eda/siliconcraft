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

import { useId, useState } from "react";
import { CartesianGrid, Line, LineChart, Tooltip, XAxis, YAxis } from "recharts";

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

/** A point: circle, or diamond when the row is not proved equivalent; hollow when the run is
 *  marked. */
function makeDot(d: number, hollow: boolean) {
  return function Dot(p: DotProps) {
    const { cx, cy, payload, index } = p;
    if (cx === undefined || cy === undefined || !payload) return <g key={`e${index}`} />;
    const bad = payload[`p${d}`] === true;
    const cls = `bench-pt${hollow ? " bench-pt-hollow" : ""}`;
    const style = { "--h": hue(d) } as React.CSSProperties;
    return bad ? (
      <path
        key={`d${index}`}
        className={cls}
        style={style}
        d={`M${cx} ${cy - 4.5}L${cx + 4.5} ${cy}L${cx} ${cy + 4.5}L${cx - 4.5} ${cy}Z`}
      />
    ) : (
      <circle key={`d${index}`} className={cls} style={style} cx={cx} cy={cy} r={3.2} />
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

function ChartTooltip(props: {
  active?: boolean;
  label?: number;
  payload?: { dataKey?: string; value?: number }[];
  data: TrendData;
  metric: TrendMetric;
}) {
  const { active, label, payload, data, metric } = props;
  if (!active || label === undefined || !payload?.length) return null;
  const run = data.runs[label];
  if (!run) return null;
  const items = payload
    .filter((p) => p.value !== undefined && p.value !== null)
    .map((p) => {
      const d = Number(String(p.dataKey).slice(1));
      return { d, name: data.designs[d] ?? "", value: p.value as number, bad: data.notProved[d]?.[label] };
    })
    .sort((a, b) => b.value - a.value);
  return (
    <div className="bench-tooltip">
      <strong>
        {run.hash} {run.text}
      </strong>
      {run.marks.length > 0 && <div>Marked: {run.marks.join(", ").replaceAll("_", " ")}</div>}
      <ul>
        {items.slice(0, 12).map((it) => (
          <li key={it.d}>
            <span className="bench-swatch" style={{ "--h": hue(it.d) } as React.CSSProperties} />
            {it.name}: {full.format(it.value)} {metric.unit}
            {it.bad ? " (not proved equivalent)" : ""}
          </li>
        ))}
        {items.length > 12 && <li>and {items.length - 12} more</li>}
      </ul>
    </div>
  );
}

function MetricChart({ data, metric, only }: { data: TrendData; metric: TrendMetric; only: number | null }) {
  const series = data.values[metric.key] ?? [];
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
  return (
    <figure className="bench-chart" aria-labelledby={labelId}>
      <figcaption id={labelId}>{title}</figcaption>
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
          domain={[-0.3, Math.max(data.runs.length - 1, 0) + 0.3]}
          ticks={data.runs.map((_, i) => i)}
          height={74}
          tickLine={false}
          interval={0}
          tick={(p: object) => <Tick {...(p as { x: number; y: number; payload: { value: number } })} runs={data.runs} />}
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
        <Tooltip
          isAnimationActive={false}
          cursor={{ className: "bench-cursor" }}
          content={(p) => (
            <ChartTooltip
              active={p.active}
              label={p.label as number | undefined}
              payload={p.payload as { dataKey?: string; value?: number }[]}
              data={data}
              metric={metric}
            />
          )}
        />
        {shown.map((d) => (
          <Line
            key={`c${d}`}
            dataKey={`c${d}`}
            type="linear"
            className="bench-line"
            style={{ stroke: `hsl(${hue(d)} var(--bench-s) var(--bench-l))`, strokeWidth: 1.5 }}
            connectNulls
            isAnimationActive={false}
            dot={makeDot(d, false)}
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
            dot={makeDot(d, true)}
            activeDot={false}
          />
        ))}
      </LineChart>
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
        main or dirty; they stand alone. A diamond is a row that is not proved equivalent.
      </p>
      {data.metrics.map((m) => (
        <MetricChart key={m.key} data={data} metric={m} only={only} />
      ))}
    </div>
  );
}
