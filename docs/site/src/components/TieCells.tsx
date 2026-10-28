// How `synth.insert_ties` (crates/sc-app/src/synth/tie.rs) chooses the tie cells and cuts the
// loads. `tie_output` and `pick_from` choose by function: no signal input, no sequential part, a
// non-three-state output whose function is constant, usable (`dont_use`), a core or tie class; the
// smallest area wins and the lowest cell ID on a tie. `tie.cell` overrides the choice for a
// value (`choose`, `named`). `split` cuts the loads of one value at the output limit and at
// `tie.max_fanout`; `add_module` pairs the k-th groups of both values when one cell serves both.
// The cells are an example except `conb_1` (sky130 high-density, 3.7536 um2); the load
// capacitances and the output limit are example numbers in fF.

import { useEffect, useId, useState } from "react";

interface Cell {
  name: string;
  area: number;
  /** The constant of each output, e.g. `LO` gives 0. */
  outs: { pin: string; value: 0 | 1 | null }[];
  signalInput?: boolean;
  seq?: boolean;
  threeState?: boolean;
  dontUse?: boolean;
  klass: "core" | "tie" | "block";
}

/** Cells in cell ID order. */
const CELLS: Cell[] = [
  { name: "conb_1", area: 3.7536, outs: [{ pin: "HI", value: 1 }, { pin: "LO", value: 0 }], klass: "tie" },
  { name: "tie0_s", area: 2.5, outs: [{ pin: "Z", value: 0 }], klass: "tie" },
  { name: "tie1_s", area: 2.5, outs: [{ pin: "Z", value: 1 }], klass: "tie" },
  { name: "tie0_l", area: 5, outs: [{ pin: "Z", value: 0 }], klass: "tie" },
  { name: "tie1_d", area: 1.25, outs: [{ pin: "Z", value: 1 }], dontUse: true, klass: "tie" },
  { name: "buf_s", area: 2, outs: [{ pin: "X", value: null }], signalInput: true, klass: "core" },
  { name: "tri0_s", area: 2, outs: [{ pin: "Z", value: 0 }], threeState: true, klass: "core" },
];

/** Why a cell is not a tie cell for `value`, or null when it is one. */
function reject(c: Cell, value: 0 | 1): string | null {
  if (c.signalInput) return "has a signal input";
  if (c.seq) return "is sequential";
  if (!c.outs.some((o) => o.value === value && !c.threeState)) {
    return c.threeState ? "has a three-state output" : `has no output that is constant ${value}`;
  }
  if (c.dontUse) return "is dont_use";
  if (c.klass === "block") return "is not a core or tie class cell";
  return null;
}

/** `pick_from`: the smallest area, the lowest ID on a tie. */
function pick(value: 0 | 1): number | null {
  let best: number | null = null;
  CELLS.forEach((c, i) => {
    if (reject(c, value) === null && (best === null || c.area < CELLS[best].area)) best = i;
  });
  return best;
}

type Override = "none" | "conb_1";

const LOADS: [number[], number[]] = [
  [0.9, 1.1, 1.0, 0.8], // constant 0 loads, fF, in load order
  [1.2, 0.7, 1.0, 1.5, 0.9, 1.1], // constant 1 loads
];

/** `split`: a new group starts when the sum would pass the limit or the group is full. */
function split(caps: number[], limit: number, maxFanout: number): number[][] {
  const groups: number[][] = [];
  let sum = 0;
  caps.forEach((cap, i) => {
    const g = groups[groups.length - 1];
    if (g === undefined || g.length >= maxFanout || sum + cap > limit) {
      groups.push([]);
      sum = 0;
    }
    groups[groups.length - 1].push(i);
    sum += cap;
  });
  return groups;
}

interface Tie {
  inst: string;
  cell: string;
  outs: { pin: string; value: 0 | 1; nets: string; loads: number[] }[];
}

function plan(override: Override, limit: number, maxFanout: number) {
  const choose = (v: 0 | 1): number | null => (override === "conb_1" ? 0 : pick(v));
  const low = choose(0);
  const high = choose(1);
  const pin = (c: number, v: 0 | 1) => CELLS[c].outs.find((o) => o.value === v)!.pin;
  const g0 = low === null ? [] : split(LOADS[0], limit, maxFanout);
  const g1 = high === null ? [] : split(LOADS[1], limit, maxFanout);
  const shared = low !== null && low === high;
  const ties: Tie[] = [];
  const counters = { tie_both: 0, tie_lo: 0, tie_hi: 0 };
  const rest: { v: 0 | 1; loads: number[] }[] = [];
  const m = Math.min(g0.length, g1.length);
  for (let k = 0; k < Math.max(g0.length, g1.length); k++) {
    const a = g0[k];
    const b = g1[k];
    if (k < m && shared) {
      const inst = `tie_both_${counters.tie_both++}`;
      ties.push({
        inst,
        cell: CELLS[low!].name,
        outs: [
          { pin: pin(low!, 0), value: 0, nets: `${inst}_lo_net`, loads: a },
          { pin: pin(high!, 1), value: 1, nets: `${inst}_hi_net`, loads: b },
        ],
      });
    } else {
      if (a) rest.push({ v: 0, loads: a });
      if (b) rest.push({ v: 1, loads: b });
    }
  }
  rest.sort((x, y) => x.v - y.v); // stable: constant 0 first
  for (const r of rest) {
    const stem = r.v === 1 ? "tie_hi" : "tie_lo";
    const inst = `${stem}_${counters[stem]++}`;
    const c = r.v === 1 ? high! : low!;
    ties.push({ inst, cell: CELLS[c].name, outs: [{ pin: pin(c, r.v), value: r.v, nets: `${inst}_net`, loads: r.loads }] });
  }
  return { low, high, shared, ties };
}

export default function TieCells() {
  const [override, setOverride] = useState<Override>("none");
  const [limit, setLimit] = useState(3);
  const [fanout, setFanout] = useState(0);
  const [fanoutText, setFanoutText] = useState("0");
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);
  const p = plan(override, limit, fanout > 0 ? fanout : Infinity);
  const touch = (f: () => void) => {
    setTouched(true);
    f();
  };
  const name = (i: number | null) => (i === null ? "none" : CELLS[i].name);

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">Candidate cells and the verdict for constant 0 and constant 1</caption>
          <thead>
            <tr>
              <th scope="col">Cell</th>
              <th scope="col">Area (um2)</th>
              <th scope="col">Constant 0</th>
              <th scope="col">Constant 1</th>
            </tr>
          </thead>
          <tbody>
            {CELLS.map((c, i) => (
              <tr key={c.name} className={p.low === i || p.high === i ? "is-on" : undefined}>
                <th scope="row">{c.name}</th>
                <td>{c.area}</td>
                {([0, 1] as const).map((v) => {
                  const why = reject(c, v);
                  const chosen = (v === 0 ? p.low : p.high) === i;
                  return (
                    <td key={v}>
                      {chosen ? (
                        <strong>chosen</strong>
                      ) : why ? (
                        <span className="fig-note">{why}</span>
                      ) : override === "conb_1" ? (
                        "not chosen, tie.cell names conb_1"
                      ) : (
                        "usable, larger"
                      )}
                    </td>
                  );
                })}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">The tie cells made for one module and the loads each output drives</caption>
          <thead>
            <tr>
              <th scope="col">Instance</th>
              <th scope="col">Cell</th>
              <th scope="col">Output, net and loads</th>
            </tr>
          </thead>
          <tbody>
            {p.ties.map((t) => (
              <tr key={t.inst}>
                <th scope="row">{t.inst}</th>
                <td>{t.cell}</td>
                <td>
                  {t.outs.map((o) => (
                    <div key={o.pin}>
                      <code>{o.pin}</code> gives {o.value}, net <code>{o.nets}</code>, loads{" "}
                      {o.loads.map((l) => l + 1).join(", ")}
                    </div>
                  ))}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {ready && (
        <div className="figure-controls">
          <label htmlFor={`${id}-cell`}>tie.cell</label>
          <select
            id={`${id}-cell`}
            value={override}
            onChange={(e) => touch(() => setOverride(e.target.value as Override))}
          >
            <option value="none">empty (choose by function)</option>
            <option value="conb_1">conb_1 = both</option>
          </select>
          <label htmlFor={`${id}-lim`}>Output limit (fF)</label>
          <input
            id={`${id}-lim`}
            type="range"
            min={1}
            max={8}
            step={0.5}
            value={limit}
            onChange={(e) => touch(() => setLimit(Number(e.target.value)))}
          />
          <output htmlFor={`${id}-lim`}>{limit}</output>
          <label htmlFor={`${id}-fan`}>tie.max_fanout</label>
          <input
            id={`${id}-fan`}
            type="number"
            min={0}
            max={10}
            value={fanoutText}
            onChange={(e) => setFanoutText(e.target.value)}
            onBlur={() =>
              touch(() => {
                const v = Math.max(0, Math.min(10, Math.floor(Number(fanoutText) || 0)));
                setFanout(v);
                setFanoutText(String(v));
              })
            }
            onKeyDown={(e) => {
              if (e.key === "Enter") e.currentTarget.blur();
            }}
          />
        </div>
      )}
      <p className="figure-stats" aria-live={touched ? "polite" : undefined}>
        Constant 0 uses {name(p.low)}, constant 1 uses {name(p.high)}
        {p.shared ? ", the same cell, so the k-th groups of both values share an instance" : ""}: {p.ties.length}{" "}
        {p.ties.length === 1 ? "instance" : "instances"}.
      </p>
      <figcaption>
        Loads are numbered from 1 in the list of their value: constant 0 has four loads of 0.9, 1.1, 1.0 and 0.8 fF, constant
        1 has six of 1.2, 0.7, 1.0, 1.5, 0.9 and 1.1 fF. A group closes when its sum would pass the output limit.
        Only <code>conb_1</code> (3.7536 um2) is a library cell; the other cells, the loads and the limit are
        examples, since the limit of a real output pin is its Liberty <code>max_capacitance</code>. A constant
        with no cell gives <code>APP0901</code>, which is not shown.
      </figcaption>
    </figure>
  );
}
