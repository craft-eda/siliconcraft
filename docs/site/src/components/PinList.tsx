// The pin list of an instance in `sc-db`: `InstTable.last_pin` holds the newest pin of each
// instance and `PinTable.prev_in_inst` the pin added to the same instance before it
// (`u32::MAX` for none). `Design::pins_of` starts at `last_pin`, follows `prev_in_inst`, skips
// dead pins and returns the pins in ascending ID order. `Txn::delete_inst` kills the pins on the
// list and no others. The server renders the walk for instance u0; the controls appear when the
// script runs. The columns are built from `pins.inst` in pin-ID order, as `rebuild_pin_links`
// does, which gives the same columns as `Txn::add_pin` calls in that order.

import { useEffect, useId, useMemo, useState } from "react";

const NONE = 4294967295; // u32::MAX
const INSTS = ["u0", "u1", "u2"];
/** The instance of each pin, in the order the pins were added. */
const PIN_INST = [0, 1, 0, 2, 1, 0, 2, 0];

interface Links {
  last: number[];
  prev: number[];
}

function links(alive: boolean[]): Links {
  const last = INSTS.map(() => NONE);
  const prev: number[] = [];
  PIN_INST.forEach((inst, p) => {
    if (alive[p]) {
      prev.push(last[inst]);
      last[inst] = p;
    } else {
      prev.push(NONE);
    }
  });
  return { last, prev };
}

/** The pins a walk visits, newest first, and the live ones in ascending order. */
function walk(l: Links, alive: boolean[], inst: number) {
  const visited: number[] = [];
  for (let p = l.last[inst]; p !== NONE; p = l.prev[p]) visited.push(p);
  return { visited, result: visited.filter((p) => alive[p]).reverse() };
}

const fmt = (v: number) => (v === NONE ? "none" : String(v));

export default function PinList() {
  const [inst, setInst] = useState(0);
  const [deleted, setDeleted] = useState<boolean[]>(INSTS.map(() => false));
  const [ready, setReady] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);

  // The columns were built before any deletion; a delete only clears `alive`.
  const base = useMemo(() => links(PIN_INST.map(() => true)), []);
  const alive = PIN_INST.map((i) => !deleted[i]);
  const w = walk(base, alive, inst);
  const onList = new Set(w.visited);

  const toggle = (i: number) => setDeleted((d) => d.map((v, k) => (k === i ? !v : v)));

  return (
    <figure className="figure not-content">
      <table>
        <caption className="sr-only">The pin table: instance, previous pin of the instance, alive</caption>
        <thead>
          <tr>
            <th scope="col">Pin</th>
            <th scope="col">inst</th>
            <th scope="col">prev_in_inst</th>
            <th scope="col">alive</th>
          </tr>
        </thead>
        <tbody>
          {PIN_INST.map((i, p) => (
            <tr
              key={p}
              className={[onList.has(p) ? "is-on" : "", alive[p] ? "" : "is-dead"].join(" ").trim() || undefined}
            >
              <th scope="row">{p}</th>
              <td>{INSTS[i]}</td>
              <td>{fmt(base.prev[p])}</td>
              <td>{alive[p] ? "yes" : "no"}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <table>
        <caption className="sr-only">The instance table: last_pin</caption>
        <thead>
          <tr>
            <th scope="col">Instance</th>
            <th scope="col">last_pin</th>
            <th scope="col">pins_of, ascending</th>
          </tr>
        </thead>
        <tbody>
          {INSTS.map((name, i) => (
            <tr key={name} className={i === inst ? "is-on" : undefined}>
              <th scope="row">{name}</th>
              <td>{fmt(base.last[i])}</td>
              <td>{walk(base, alive, i).result.join(", ") || "none"}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {ready && (
        <div className="figure-controls">
          <span id={`${id}-pick`}>Walk the list of</span>
          <span role="radiogroup" aria-labelledby={`${id}-pick`}>
            {INSTS.map((name, i) => (
              <label key={name}>
                <input
                  type="radio"
                  name={`${id}-inst`}
                  checked={i === inst}
                  onChange={() => setInst(i)}
                />{" "}
                {name}{" "}
              </label>
            ))}
          </span>
          <span id={`${id}-del`}>Delete</span>
          <span role="group" aria-labelledby={`${id}-del`}>
            {INSTS.map((name, i) => (
              <label key={name}>
                <input type="checkbox" checked={deleted[i]} onChange={() => toggle(i)} /> {name}{" "}
              </label>
            ))}
          </span>
        </div>
      )}
      <p className="figure-stats" aria-live="polite">
        {INSTS[inst]}: last_pin is {fmt(base.last[inst])}; the walk visits{" "}
        {w.visited.join(", then ") || "no pin"} and returns {w.result.join(", ") || "no pin"}.
      </p>
      <figcaption>
        The highlighted rows are the pins on the list of the chosen instance. The walk goes from the
        newest pin to the oldest; the result is reversed into ascending ID order. Deleting an instance
        clears <code>alive</code> on the pins of its list only, so the other lists are unchanged. The
        links of a dead pin stay in the column here; checkpoint load and compaction rebuild them.
      </figcaption>
    </figure>
  );
}
