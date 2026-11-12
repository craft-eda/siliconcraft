// The scatter of the run-time page: one point per step and phase of the latest run, wall time
// (log axis, ticks at the powers of ten) against efficiency (CPU time over wall time times
// threads). A phase high and to the right is long and parallel; low and to the right is long and
// serial. Only phases of at least `MIN_WALL_S` are drawn, the area of a point is its CPU time, the
// colour is its step (the series palette, with a legend) and the costliest points carry a text
// label. The table under the chart on the page has every phase, so the page reads without
// JavaScript; Recharts draws no chart on the server. Nothing animates.

import { CartesianGrid, ReferenceLine, ResponsiveContainer, Scatter, ScatterChart, Tooltip, XAxis, YAxis } from "recharts";
import { MIN_WALL_S, costliest, decadeAxis, dotRadius, percentAxis, stepSlots } from "../lib/bench-scatter.ts";

export interface RuntimePoint {
  step: string;
  path: string;
  wall: number;
  cpu: number;
  efficiency: number;
  /** Undefined without the `/proc` measurement. */
  singleShare?: number;
}

/** What the page left out of the chart, for the caption. */
export interface Left {
  total: number;
  zeroWall: number;
  small: number;
  unmeasured: number;
  gaps: number;
}

const H = 320;
const MARGIN = { top: 10, right: 16, bottom: 8, left: 8 };
const COLOURS = 8;
const seconds = new Intl.NumberFormat("en-US", { maximumSignificantDigits: 3 });
const percent = new Intl.NumberFormat("en-US", { style: "percent", maximumFractionDigits: 0 });

interface Drawn extends RuntimePoint {
  slot: number;
  r: number;
  label?: string;
}

function Dot({ cx, cy, payload }: { cx?: number; cy?: number; payload?: Drawn }) {
  if (cx === undefined || cy === undefined || !payload) return <g />;
  return (
    <g>
      <circle className="bench-rt-dot" style={{ fill: `var(--bench-series-${payload.slot})` }} cx={cx} cy={cy} r={payload.r} />
      {payload.label ? (
        <text className="bench-rt-label" x={cx + payload.r + 3} y={cy} dominantBaseline="middle">
          {payload.label}
        </text>
      ) : null}
    </g>
  );
}

function Tip({ active, payload }: { active?: boolean; payload?: { payload: RuntimePoint }[] }) {
  const p = active ? payload?.[0]?.payload : undefined;
  if (!p) return null;
  return (
    <div className="bench-tooltip bench-rt-tip" role="tooltip">
      <strong>
        {p.step} / {p.path}
      </strong>
      <div>Wall {seconds.format(p.wall)} s, CPU {seconds.format(p.cpu)} s</div>
      <div>Efficiency {percent.format(p.efficiency)}</div>
      <div>One-thread share {p.singleShare === undefined ? "not measured" : percent.format(p.singleShare)}</div>
    </div>
  );
}

function captionLeft(left: Left, shown: number): string {
  const parts: string[] = [];
  if (left.small > 0) parts.push(`${left.small} under ${MIN_WALL_S} s`);
  if (left.zeroWall > 0) parts.push(`${left.zeroWall} with no wall time (not on a log axis)`);
  if (left.gaps > 0) parts.push(`${left.gaps} measurement ${left.gaps === 1 ? "gap" : "gaps"}`);
  if (left.unmeasured > 0) parts.push(`${left.unmeasured} with no efficiency`);
  return `${shown} of ${left.total} phases are drawn; left out: ${parts.length ? parts.join(", ") : "none"}. The table has every phase.`;
}

export default function BenchRuntime({ points, threads, left }: { points: RuntimePoint[]; threads: number; left: Left }) {
  const x = decadeAxis(points.map((p) => p.wall));
  const y = percentAxis(Math.max(1, ...points.map((p) => p.efficiency)));
  const slots = stepSlots(points.map((p) => p.step), COLOURS);
  const maxCpu = Math.max(0, ...points.map((p) => p.cpu));
  const named = new Set(costliest(points).map((p) => p));
  const data: Drawn[] = points.map((p) => ({
    ...p,
    slot: slots.get(p.step) ?? 0,
    r: dotRadius(p.cpu, maxCpu),
    label: named.has(p) ? p.path : undefined,
  }));
  return (
    <figure className="bench-chart bench-rt-scatter">
      <figcaption>Wall time against efficiency, one point per phase ({threads} threads)</figcaption>
      <ul className="bench-keys">
        {[...slots].map(([step, slot]) => (
          <li key={step}>
            <span className="bench-swatch" style={{ ["--series" as string]: `var(--bench-series-${slot})` }} />
            {step}
          </li>
        ))}
      </ul>
      <div className="bench-plot">
        <ResponsiveContainer width="100%" height={H} minWidth={0}>
          <ScatterChart margin={MARGIN} className="bench-svg" accessibilityLayer={false}>
            <CartesianGrid className="bench-grid" stroke="var(--bench-grid)" />
            <XAxis
              type="number"
              dataKey="wall"
              name="Wall time"
              unit=" s"
              scale="log"
              domain={x.domain}
              ticks={x.ticks}
              allowDataOverflow
              tickFormatter={(v: number) => seconds.format(v)}
              tickLine={false}
              axisLine={false}
              className="bench-axis"
            />
            <YAxis
              type="number"
              dataKey="efficiency"
              name="Efficiency"
              domain={y.domain}
              ticks={y.ticks}
              width={48}
              tickFormatter={(v: number) => percent.format(v)}
              tickLine={false}
              axisLine={false}
              className="bench-axis"
            />
            <ReferenceLine y={1} stroke="var(--bench-context)" strokeDasharray="4 4" />
            <Tooltip content={<Tip />} cursor={false} isAnimationActive={false} offset={14} wrapperStyle={{ zIndex: 2, pointerEvents: "none" }} />
            <Scatter data={data} shape={<Dot />} isAnimationActive={false} />
          </ScatterChart>
        </ResponsiveContainer>
      </div>
      <p className="bench-legend">
        {captionLeft(left, points.length)} Area: CPU time. Colour: step. Labels: the {Math.min(5, points.length)} phases with the most CPU time. Dashed line: every thread busy for the whole phase.
      </p>
    </figure>
  );
}
