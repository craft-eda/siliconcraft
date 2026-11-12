// The scatter of the run-time page: one point per step and phase of the latest run, wall time
// (log axis) against efficiency (CPU time over wall time times threads). A phase high and to the
// right is long and parallel; low and to the right is long and serial. The table under the chart
// on the page has the same numbers, so the page reads without JavaScript; Recharts draws no chart
// on the server. One series, so one colour; the hover shows the step and phase. Nothing animates.

import { CartesianGrid, ReferenceLine, ResponsiveContainer, Scatter, ScatterChart, Tooltip, XAxis, YAxis } from "recharts";

export interface RuntimePoint {
  step: string;
  path: string;
  wall: number;
  cpu: number;
  efficiency: number;
  /** Undefined without the `/proc` measurement. */
  singleShare?: number;
}

const H = 320;
const MARGIN = { top: 10, right: 16, bottom: 8, left: 8 };
const seconds = new Intl.NumberFormat("en-US", { maximumSignificantDigits: 3 });
const percent = new Intl.NumberFormat("en-US", { style: "percent", maximumFractionDigits: 0 });

interface DotProps {
  cx?: number;
  cy?: number;
}

function Dot({ cx, cy }: DotProps) {
  if (cx === undefined || cy === undefined) return <g />;
  return <circle className="bench-rt-dot" cx={cx} cy={cy} r={4.5} />;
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

export default function BenchRuntime({ points, threads }: { points: RuntimePoint[]; threads: number }) {
  const top = Math.max(1, ...points.map((p) => p.efficiency));
  return (
    <figure className="bench-chart bench-rt-scatter">
      <figcaption>Wall time against efficiency, one point per phase ({threads} threads)</figcaption>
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
              domain={["auto", "auto"]}
              tickFormatter={(v: number) => seconds.format(v)}
              tickLine={false}
              axisLine={false}
              className="bench-axis"
            />
            <YAxis
              type="number"
              dataKey="efficiency"
              name="Efficiency"
              domain={[0, top]}
              width={48}
              tickFormatter={(v: number) => percent.format(v)}
              tickLine={false}
              axisLine={false}
              className="bench-axis"
            />
            <ReferenceLine y={1} stroke="var(--bench-context)" strokeDasharray="4 4" />
            <Tooltip content={<Tip />} cursor={false} isAnimationActive={false} />
            <Scatter data={points} shape={<Dot />} isAnimationActive={false} />
          </ScatterChart>
        </ResponsiveContainer>
      </div>
      <p className="bench-legend">Dashed line: every thread busy for the whole phase.</p>
    </figure>
  );
}
