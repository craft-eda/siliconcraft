// Trend charts of one benchmark target: one chart per metric, one line per design, one point per
// run (label: short hash and date). The static table below it carries the data, so the page reads
// without JavaScript; the charts are drawn in the browser only (Recharts draws no chart on the
// server).
//
// A run that is off main or dirty is not part of a trend line: its points are hollow and stand
// alone. A point of a row that is not proved equivalent is a diamond instead of a circle. Colours
// come from `src/styles/benchmarks.css` (both themes): up to eight designs have a colour and a
// legend each; with more, every line is the context colour and the design under the pointer or
// picked in the picker is the accent, because more hues cannot be told apart. Nothing animates, so
// reduced motion is respected by construction.
//
// A flow change (a file of `bench/flow-changes/`) of the stage is a dashed vertical line before the first
// run that contains it, and a line joins runs of one flow only, so rows that do not compare are not
// joined. The page lists the changes in plain HTML too.
//
// Data shapes: `values[metric][design][run]` is a number, or null when the design did not produce
// the metric in that run. The page builds it from `benchmarks.json` (`trendData` of the page).

import { useEffect, useId, useReducer, useRef, useState } from "react";
import { CartesianGrid, Line, LineChart, ReferenceLine, ResponsiveContainer, XAxis, YAxis } from "recharts";
import { selectionReducer, visibleRows, zoomRange, dragRange } from "../lib/bench-selection";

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
  /** Per metric, the first run with a value: a metric bound to one host starts there. */
  first: Record<string, number>;
  /** `notProved[design][run]`. */
  notProved: boolean[][];
  /** The flow of each run: a line joins runs of one flow. */
  flows: number[];
  /** The flow changes, each before the run `at`. */
  changes: TrendChange[];
}

export interface TrendChange {
  /** The first run of the target that contains the change. */
  at: number;
  hash: string;
  day: string;
  text: string;
}

const W = 760;
const H = 300;
const MARGIN = { top: 10, right: 16, bottom: 4, left: 8 };

/** The most designs that get a colour each; the palette has as many slots. */
const MAX_COLOURS = 8;

const lineColour = (designs: number, d: number, picked: boolean): string =>
  designs > MAX_COLOURS ? (picked ? "var(--bench-accent)" : "var(--bench-context)") : `var(--bench-series-${d})`;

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
  colour: string,
  hollow: boolean,
  pick: Pick,
  pin: Pick,
  clear: () => void,
  focusable: boolean,
  pinned: Hot | null,
  label: (d: number, i: number) => string,
) {
  return function Dot(p: DotProps) {
    const { cx, cy, payload, index } = p;
    if (cx === undefined || cy === undefined || !payload) return <g key={`e${index}`} />;
    const i = payload.x as number;
    const bad = payload[`p${d}`] === true;
    const cls = `bench-pt bench-dd bench-d-${d}${hollow ? " bench-pt-hollow" : ""}`;
    const style = { "--series": colour } as React.CSSProperties;
    const on = (e: { currentTarget: Element }) => pick(d, i, e.currentTarget);
    return (
      <g
        key={`d${index}`}
        className="bench-hit"
        tabIndex={focusable ? 0 : undefined}
        role="button"
        aria-pressed={pinned?.d === d && pinned.i === i}
        aria-label={label(d, i)}
        onMouseEnter={on}
        onFocus={on}
        onClick={(e) => pin(d, i, e.currentTarget)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            pin(d, i, e.currentTarget);
          }
        }}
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
        <span className="bench-swatch" style={{ "--series": lineColour(data.designs.length, hot.d, true) } as React.CSSProperties} />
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
  const start = Math.min(data.first[metric.key] ?? 0, last);
  const [range, setRange] = useState<[number, number]>([start, last]);
  const [selection, dispatch] = useReducer(selectionReducer, { preview: null, pinned: null });
  const hot = selection.preview ?? selection.pinned;
  const plot = useRef<HTMLDivElement>(null);
  const drag = useRef<{ start: number; x: number; moved: boolean } | null>(null);
  const suppressClick = useRef(false);
  const [band, setBand] = useState<[number, number] | null>(null);
  const shown = data.designs.map((_, d) => d).filter((d) => only === null || d === only);
  // One line per design and flow: the key `c<design>f<flow>`.
  const flowsShown = [...new Set(data.flows)].sort((a, b) => a - b);
  const rows = data.runs.map((run, i) => {
    const row: Record<string, number | boolean | null> = { x: i };
    const f = data.flows[i] ?? 0;
    for (const d of shown) {
      const v = series[d]?.[i] ?? null;
      const marked = run.marks.length > 0;
      for (const g of flowsShown) row[`c${d}f${g}`] = !marked && g === f ? v : null;
      row[`m${d}`] = marked ? v : null;
      row[`p${d}`] = data.notProved[d]?.[i] ?? false;
    }
    return row;
  });
  // A log axis needs positive values.
  const log =
    only === null &&
    rows.every((r) =>
      shown.every((d) => flowsShown.every((g) => (r[`c${d}f${g}`] ?? 1) !== 0) && (r[`m${d}`] ?? 1) !== 0),
    );
  const title = `${metric.label}${metric.unit ? ` (${metric.unit})` : ""}`;
  const id = useId();
  const labelId = `${id}-label`;
  const lo = Math.min(range[0], last);
  const hi = Math.min(range[1], last);
  const zoomed = lo !== start || hi !== last;
  const ticks = data.runs.map((_, i) => i).filter((i) => i >= lo && i <= hi);
  const selectPoint = (type: "preview" | "pin"): Pick => (d, i, el) => {
    const f = plot.current?.getBoundingClientRect();
    if (!f) return;
    const r = el.getBoundingClientRect();
    dispatch({ type, point: { d, i, x: r.left - f.left + r.width / 2, y: r.top - f.top + r.height / 2 } });
  };
  const pick = selectPoint("preview");
  const pin = selectPoint("pin");
  const clear = () => dispatch({ type: "leave" });
  const changeRange = (next: [number, number]) => {
    setRange(next);
    dispatch({ type: "reset" });
  };
  // The plot starts after the Y axis; fractions include the X axis's 0.3-run padding.
  const fractionAt = (clientX: number) => {
    const rect = plot.current!.getBoundingClientRect();
    const pixel = Math.max(0, Math.min(1, (clientX - rect.left - 64) / Math.max(1, rect.width - 80)));
    return hi === lo ? 0.5 : Math.max(0, Math.min(1, (pixel * (hi - lo + 0.6) - 0.3) / (hi - lo)));
  };
  useEffect(() => {
    const element = plot.current;
    if (!element) return;
    let accumulated = 0;
    const wheel = (event: WheelEvent) => {
      const rect = element.getBoundingClientRect();
      if (last === 0 || event.clientY - rect.top > H - 78 || event.clientX - rect.left < 64) return;
      event.preventDefault();
      accumulated += event.deltaY * (event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? H : 1);
      if (Math.abs(accumulated) < 40) return;
      changeRange(zoomRange([lo, hi], last, fractionAt(event.clientX), accumulated));
      accumulated = 0;
    };
    element.addEventListener("wheel", wheel, { passive: false });
    return () => element.removeEventListener("wheel", wheel);
  }, [lo, hi, last]);
  const label = (d: number, i: number) => {
    const v = series[d]?.[i];
    const run = data.runs[i];
    const val = v === null || v === undefined ? "no value" : `${full.format(v)} ${metric.unit}`;
    return `${data.designs[d]}, ${val}, ${run?.hash} ${run?.day}`;
  };
  return (
    <figure className="bench-chart" aria-labelledby={labelId} onKeyDown={(e) => {
      if (e.key === "Escape") dispatch({ type: "reset" });
    }}>
      <figcaption id={labelId}>
        {title}
        <button
          type="button"
          className="bench-reset"
          onClick={() => changeRange([start, last])}
          disabled={!zoomed && !hot}
        >
          Reset
        </button>
      </figcaption>
      <div className="bench-plot" ref={plot}
        onClickCapture={(e) => { if (suppressClick.current) { e.stopPropagation(); suppressClick.current = false; } }}
        onPointerDown={(e) => {
          suppressClick.current = false;
          const rect = e.currentTarget.getBoundingClientRect();
          if (e.button !== 0 || last === 0 || e.clientY - rect.top > H - 78 || e.clientX - rect.left < 64) return;
          drag.current = { start: fractionAt(e.clientX), x: e.clientX, moved: false };
        }}
        onPointerMove={(e) => {
          const active = drag.current;
          if (!active || Math.abs(e.clientX - active.x) < 6 && !active.moved) return;
          active.moved = true;
          e.currentTarget.setPointerCapture(e.pointerId);
          const rect = e.currentTarget.getBoundingClientRect();
          setBand([Math.max(64, Math.min(rect.width - 16, active.x - rect.left)), Math.max(64, Math.min(rect.width - 16, e.clientX - rect.left))]);
          dispatch({ type: "reset" });
        }}
        onPointerUp={(e) => {
          const active = drag.current;
          if (active?.moved) {
            suppressClick.current = true;
            changeRange(dragRange([lo, hi], active.start, fractionAt(e.clientX)));
          }
          drag.current = null;
          setBand(null);
          if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
        }}
        onPointerCancel={() => { drag.current = null; setBand(null); }}
        onPointerLeave={() => { if (!drag.current?.moved) drag.current = null; }}
      >
        {band && <div className="bench-zoom-band" style={{ left: Math.min(...band), width: Math.abs(band[1] - band[0]), height: H - 88 }} />}
        <ResponsiveContainer width="100%" height={H} minWidth={0}>
        <LineChart
          data={visibleRows(rows, lo, hi)}
          margin={MARGIN}
          className="bench-svg"
          accessibilityLayer={false}
        >
          <CartesianGrid className="bench-grid" vertical={false} stroke="var(--bench-grid)" />
          <XAxis
            dataKey="x"
            type="number"
            allowDataOverflow
            domain={[lo - 0.3, hi + 0.3]}
            ticks={ticks}
            height={74}
            tickLine={false}
            axisLine={false}
            interval="preserveStartEnd"
            minTickGap={24}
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
            axisLine={false}
            className="bench-axis"
          />
          {data.changes
            .filter((c) => c.at >= lo && c.at <= hi)
            .map((c) => (
              <ReferenceLine
                key={`f${c.at}${c.hash}`}
                x={c.at - 0.5}
                className="bench-flow-mark"
                stroke="var(--bench-context)"
                strokeDasharray="4 3"
                ifOverflow="hidden"
              />
            ))}
          {shown.flatMap((d) => flowsShown.map((g) => {
            const picked = only === d || hot?.d === d;
            return (
              <Line
                key={`c${d}f${g}`}
                dataKey={`c${d}f${g}`}
                type="linear"
                className={`bench-line bench-dd bench-d-${d}`}
                style={{
                  stroke: lineColour(data.designs.length, d, picked),
                  strokeWidth: picked || data.designs.length <= MAX_COLOURS ? 2 : 1,
                  opacity: hot && hot.d !== d ? 0.15 : 1,
                }}
                connectNulls
                isAnimationActive={false}
                dot={makeDot(d, lineColour(data.designs.length, d, picked), false, pick, pin, clear, only !== null, selection.pinned, label)}
                activeDot={false}
              />
            );
          }))}
          {shown.map((d) => (
            <Line
              key={`m${d}`}
              dataKey={`m${d}`}
              type="linear"
              stroke="none"
              style={{ opacity: hot && hot.d !== d ? 0.15 : 1 }}
              isAnimationActive={false}
              dot={makeDot(d, lineColour(data.designs.length, d, only === d || hot?.d === d), true, pick, pin, clear, only !== null, selection.pinned, label)}
              activeDot={false}
            />
          ))}
        </LineChart>
        </ResponsiveContainer>
        {hot && <PointTip hot={hot} data={data} metric={metric} width={plot.current?.clientWidth ?? W} />}
      </div>
      {data.runs.length > 1 && <div className="bench-range">
        <label>From <select value={lo} onChange={(e) => changeRange([Number(e.target.value), hi])}>
          {data.runs.map((run, i) => i >= start && i <= hi && <option key={i} value={i}>{run.hash} · {run.day}</option>)}
        </select></label>
        <label>To <select value={hi} onChange={(e) => changeRange([lo, Number(e.target.value)])}>
          {data.runs.map((run, i) => i >= lo && <option key={i} value={i}>{run.hash} · {run.day}</option>)}
        </select></label>
        <span>{log ? "Log scale" : "Linear scale"}</span>
      </div>}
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
      {data.designs.length <= MAX_COLOURS && (
        <ul className="bench-keys">
          {data.designs.map((name, d) => (
            <li key={name}>
              <span className="bench-swatch" style={{ "--series": lineColour(data.designs.length, d, false) } as React.CSSProperties} />
              {name}
            </li>
          ))}
        </ul>
      )}
      <p className="bench-legend">
        Lines join clean runs on main of one flow. Hollow: off main or dirty. Diamond: not proved equivalent.
        {data.changes.length > 0 ? " Dashed line: a change of the flow, listed below the table." : ""}
      </p>
      {data.metrics.map((m) => (
        <MetricChart key={`${m.key}-${only}`} data={data} metric={m} only={only} />
      ))}
    </div>
  );
}
