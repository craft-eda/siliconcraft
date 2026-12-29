// The PPA goals of the project next to the latest routed result of our flow (`/benchmarks/corpus-goals/`).
// The goals are set by the maintainer of the project, they are not measured results. The data is
// `ppa_goals` of `benchmarks.json` (`bench/reference/ppa-goals.toml`) and the rows of the runs of one
// target. Nothing here judges: it gives the numbers and the gap in percent where the two are at the
// same period.

import { type Row, type Run, type Target, isMarked, rowValue } from "./benchmarks.ts";

/** One goal point of a design: a clock period and the area and power at it. */
export interface GoalPoint {
  period_ns: number;
  area_mm2: number;
  power_mw: number;
}

export interface Goal {
  area: GoalPoint;
  timing: GoalPoint;
}

export interface PpaGoals {
  stage: string;
  library: string;
  corner: string;
  design: Record<string, Goal>;
}

/** The keys of the numbers of our result: the cell area after the antenna repair (the last step
 *  that changes cells; the fillers come after it), the setup slack of the routed design and the
 *  total power of the `power` step. */
export const AREA_KEY = "antenna_repair.area_um2_after";
export const WNS_KEY = "timing_route.setup_wns_ps";
export const POWER_KEY = "power.scenarios.default.total.total_nw";

/** The share of the goal period within which a run is at the period of the goal. */
export const PERIOD_MATCH = 0.01;

/** Our latest routed result of a design. */
export interface Ours {
  /** The commit and date of the run it is from. */
  run: Pick<Run, "commit" | "date">;
  period_ns: number;
  /** Cell area in mm2, without fillers; absent when the row has none. */
  area_mm2: number;
  /** Total power in mW; absent when the `power` step did not give it. */
  power_mw?: number;
  /** The worst setup slack after routing in ps; absent when not recorded. */
  wns_ps?: number;
}

/** The latest routed result of `id` in the runs of `t`: the newest run with no mark (not dirty,
 *  on main) in which the design finished routing and has its area after the antenna repair. */
export function latestRouted(t: Target, id: string): Ours | undefined {
  for (const run of [...t.runs].reverse()) {
    if (isMarked(run)) continue;
    const row: Row | undefined = run.rows.find((r) => r.design_id === id);
    if (!row || row.status !== "ok" || row.until !== "routing") continue;
    const area = rowValue(row, AREA_KEY);
    if (area === undefined || row.clock_period_ns === undefined) continue;
    const power = rowValue(row, POWER_KEY);
    return {
      run,
      period_ns: row.clock_period_ns,
      area_mm2: area / 1e6,
      ...(power === undefined ? {} : { power_mw: power / 1e6 }),
      ...(rowValue(row, WNS_KEY) === undefined ? {} : { wns_ps: rowValue(row, WNS_KEY) }),
    };
  }
  return undefined;
}

/** Why a row has no gap. */
export type GapState = "gap" | "other_period" | "setup_not_met" | "setup_unknown" | "no_result";

export interface GoalRow {
  design: string;
  /** The goal point: the one for area or the one for timing. */
  point: "area" | "timing";
  goal: GoalPoint;
  ours?: Ours;
  state: GapState;
  /** The gap in percent of the goal, (ours - goal) / goal; only in the state `gap`. */
  area_gap_pct?: number;
  power_gap_pct?: number;
}

const gapPct = (ours: number, goal: number): number => (ours / goal - 1) * 100;

/** The row of one goal point against our result. A gap is given only when our run is at the period
 *  of the goal (within `PERIOD_MATCH`) and meets setup; else our numbers stand alone. */
export function goalRow(design: string, point: "area" | "timing", goal: GoalPoint, ours: Ours | undefined): GoalRow {
  if (!ours) return { design, point, goal, state: "no_result" };
  if (Math.abs(ours.period_ns / goal.period_ns - 1) > PERIOD_MATCH) return { design, point, goal, ours, state: "other_period" };
  if (ours.wns_ps === undefined) return { design, point, goal, ours, state: "setup_unknown" };
  if (ours.wns_ps < 0) return { design, point, goal, ours, state: "setup_not_met" };
  return {
    design,
    point,
    goal,
    ours,
    state: "gap",
    area_gap_pct: gapPct(ours.area_mm2, goal.area_mm2),
    ...(ours.power_mw === undefined ? {} : { power_gap_pct: gapPct(ours.power_mw, goal.power_mw) }),
  };
}

/** One row per design and goal point, in design order, the goal for area first. */
export function goalRows(goals: PpaGoals, t: Target | undefined): GoalRow[] {
  return Object.keys(goals.design)
    .sort()
    .flatMap((id) => {
      const g = goals.design[id]!;
      const ours = t ? latestRouted(t, id) : undefined;
      return [goalRow(id, "area", g.area, ours), goalRow(id, "timing", g.timing, ours)];
    });
}

/** The text of a state without a gap, for the table. */
export const STATE_TEXT: Record<GapState, string> = {
  gap: "",
  other_period: "other period, no gap",
  setup_not_met: "setup not met, no gap",
  setup_unknown: "no setup slack, no gap",
  no_result: "no routed result",
};
