// The Prim-Dijkstra rule on a small net: a slider moves `alpha` from 0 (Prim, the shortest tree)
// to 1 (Dijkstra, the shortest paths from the driver). The server renders the tree at the default
// of `timing.pd_alpha`, so the figure reads without JavaScript; the controls appear when the
// script runs. The tree is the PD rule only, without the Steinerisation of the timer.

import { useEffect, useId, useMemo, useRef, useState } from "react";

interface Pin {
  x: number;
  y: number;
}

interface Tree {
  parent: number[];
  wirelength: number;
  radius: number;
}

const GRID = 100;
const PINS = 12;
const DEFAULT_ALPHA = 0.45;

/** A deterministic pin set: a linear congruential generator from `seed`, pin 0 the driver. */
function pinsFor(seed: number): Pin[] {
  let s = (seed * 2654435761) >>> 0 || 1;
  const next = () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
  const pins: Pin[] = [];
  while (pins.length < PINS) {
    const p = { x: Math.round(next() * GRID), y: Math.round(next() * GRID) };
    if (!pins.some((q) => q.x === p.x && q.y === p.y)) pins.push(p);
  }
  return pins;
}

const dist = (a: Pin, b: Pin) => Math.abs(a.x - b.x) + Math.abs(a.y - b.y);

/**
 * The Prim-Dijkstra tree: the next pin `v` and its parent `u` minimise
 * `alpha * pathLength(u) + dist(u, v)`; ties go to the lower pin index, then the lower parent.
 */
export function primDijkstra(pins: Pin[], alpha: number): Tree {
  const n = pins.length;
  const parent = new Array<number>(n).fill(-1);
  const path = new Array<number>(n).fill(0);
  const inTree = new Array<boolean>(n).fill(false);
  inTree[0] = true;
  let wirelength = 0;
  for (let step = 1; step < n; step++) {
    let best = Infinity;
    let bu = -1;
    let bv = -1;
    for (let v = 0; v < n; v++) {
      if (inTree[v]) continue;
      for (let u = 0; u < n; u++) {
        if (!inTree[u]) continue;
        const cost = alpha * path[u] + dist(pins[u], pins[v]);
        if (cost < best - 1e-9) {
          best = cost;
          bu = u;
          bv = v;
        }
      }
    }
    inTree[bv] = true;
    parent[bv] = bu;
    path[bv] = path[bu] + dist(pins[bu], pins[bv]);
    wirelength += dist(pins[bu], pins[bv]);
  }
  return { parent, wirelength, radius: Math.max(...path) };
}

function usePrefersReducedMotion(): boolean {
  const [reduce, setReduce] = useState(false);
  useEffect(() => {
    const q = window.matchMedia("(prefers-reduced-motion: reduce)");
    setReduce(q.matches);
    const on = () => setReduce(q.matches);
    q.addEventListener("change", on);
    return () => q.removeEventListener("change", on);
  }, []);
  return reduce;
}

export default function PrimDijkstra() {
  const [seed, setSeed] = useState(1);
  const [alpha, setAlpha] = useState(DEFAULT_ALPHA);
  const [ready, setReady] = useState(false);
  const [sweeping, setSweeping] = useState(false);
  const [announced, setAnnounced] = useState("");
  const reduce = usePrefersReducedMotion();
  const id = useId();
  const frame = useRef(0);
  const changed = useRef(false);
  useEffect(() => setReady(true), []);
  useEffect(() => () => cancelAnimationFrame(frame.current), []);

  const pins = useMemo(() => pinsFor(seed), [seed]);
  const tree = useMemo(() => primDijkstra(pins, alpha), [pins, alpha]);
  const prim = useMemo(() => primDijkstra(pins, 0), [pins]);
  const star = useMemo(() => Math.max(...pins.map((p) => dist(pins[0], p))), [pins]);

  // Sweep alpha from 0 to 1 in three seconds. Not offered to readers who ask for less motion.
  const sweep = () => {
    cancelAnimationFrame(frame.current);
    setSweeping(true);
    const t0 = performance.now();
    const tick = (t: number) => {
      const a = Math.min(1, (t - t0) / 3000);
      setAlpha(Math.round(a * 20) / 20);
      if (a < 1) frame.current = requestAnimationFrame(tick);
      else setSweeping(false);
    };
    frame.current = requestAnimationFrame(tick);
  };

  const pad = 6;
  const view = `${-pad} ${-pad} ${GRID + 2 * pad} ${GRID + 2 * pad}`;
  const summary =
    `alpha ${alpha.toFixed(2)}: wirelength ${tree.wirelength} (Prim tree ${prim.wirelength}), ` +
    `longest driver-to-pin path ${tree.radius} (direct distance ${star})`;

  // Screen readers hear the result once it settles: after a sweep ends, or half a second after
  // the last slider step or new pin set, never every step of a drag or a sweep.
  useEffect(() => {
    if (!changed.current || sweeping) return;
    const timer = setTimeout(() => setAnnounced(`${summary}.`), 500);
    return () => clearTimeout(timer);
  }, [summary, sweeping]);
  const change = (f: () => void) => {
    changed.current = true;
    f();
  };

  return (
    <figure className="figure not-content">
      <svg viewBox={view} role="img" aria-label={`Prim-Dijkstra tree of ${PINS} pins, ${summary}`}>
        <rect x={-pad} y={-pad} width={GRID + 2 * pad} height={GRID + 2 * pad} fill="none" />
        {tree.parent.map((u, v) => {
          if (u < 0) return null;
          const a = pins[u];
          const b = pins[v];
          // A rectilinear edge: horizontal first, then vertical.
          return (
            <polyline
              key={v}
              points={`${a.x},${GRID - a.y} ${b.x},${GRID - a.y} ${b.x},${GRID - b.y}`}
              fill="none"
              stroke="var(--sl-color-text-accent)"
              strokeWidth={1}
              strokeLinejoin="round"
            />
          );
        })}
        {pins.map((p, i) =>
          i === 0 ? (
            <rect key={i} x={p.x - 3} y={GRID - p.y - 3} width={6} height={6} fill="var(--sl-color-white)" />
          ) : (
            <circle key={i} cx={p.x} cy={GRID - p.y} r={2} fill="var(--sl-color-gray-2)" />
          ),
        )}
      </svg>
      {ready && (
        <div className="figure-controls">
          <label htmlFor={`${id}-alpha`}>alpha {alpha.toFixed(2)}</label>
          <input
            id={`${id}-alpha`}
            type="range"
            min={0}
            max={1}
            step={0.05}
            value={alpha}
            disabled={sweeping}
            onChange={(e) => change(() => setAlpha(Number(e.target.value)))}
          />
          {!reduce && (
            <button type="button" onClick={() => change(sweep)} disabled={sweeping}>
              Sweep
            </button>
          )}
          <button type="button" onClick={() => change(() => setSeed((s) => s + 1))} disabled={sweeping}>
            Other pins
          </button>
        </div>
      )}
      <p className="figure-stats" aria-hidden="true">
        {summary}.
      </p>
      <p className="sr-only" aria-live="polite">
        {announced}
      </p>
      <figcaption>
        The square is the driver. At alpha 0 the rule builds the shortest spanning tree (Prim); at 1,
        every pin hangs on its shortest path from the driver (Dijkstra). In between, the wirelength
        grows as the paths from the driver get shorter. Edges are drawn as one horizontal and one
        vertical segment; the Steinerisation that the timer runs next is not shown.
      </figcaption>
    </figure>
  );
}
