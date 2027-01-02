// How `uniquify` stage names the copies of a shared module (crates/craft-db/src/uniquify.rs `run`
// and `fresh_name`): the instances are taken in ascending ID order; the first instance of a
// module keeps the original; each later instance gets a copy named `<name>_<k>` with the
// smallest `k >= 1` that no live module and no library cell uses. The next `k` to try is kept
// per base name, so a name that is skipped is skipped for the later copies too.

import { useEffect, useState } from "react";

const BASE = "sub";
const INSTS = ["u0", "u1", "u2", "u3"];
const KS = [1, 2, 3, 4];

/** The module of each instance after the pass. */
function names(used: Set<number>): string[] {
  let k = 1;
  return INSTS.map((_, i) => {
    if (i === 0) return BASE;
    while (used.has(k)) k++;
    return `${BASE}_${k++}`;
  });
}

export default function UniquifyNames() {
  const [used, setUsed] = useState<number[]>([2]);
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  useEffect(() => setReady(true), []);
  const result = names(new Set(used));
  const flip = (k: number) => {
    setTouched(true);
    setUsed((u) => (u.includes(k) ? u.filter((x) => x !== k) : [...u, k]));
  };

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">Instances of the module sub in ID order and the module each one has after uniquify</caption>
          <thead>
            <tr>
              <th scope="col">Instance (ID order)</th>
              <th scope="col">Module before</th>
              <th scope="col">Module after</th>
            </tr>
          </thead>
          <tbody>
            {INSTS.map((n, i) => (
              <tr key={n} className={i === 0 ? "is-on" : undefined}>
                <th scope="row">{n}</th>
                <td>
                  <code>{BASE}</code>
                </td>
                <td>
                  <code>{result[i]}</code>
                  {i === 0 ? " (keeps the original)" : ""}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {ready && (
        <fieldset className="fig-fieldset figure-controls">
          <legend>Names already used by a live module or a library cell</legend>
          {KS.map((k) => (
            <label key={k}>
              <input type="checkbox" checked={used.includes(k)} onChange={() => flip(k)} /> <code>{BASE}_{k}</code>{" "}
            </label>
          ))}
        </fieldset>
      )}
      <p className="figure-stats" aria-live={touched ? "polite" : undefined}>
        {INSTS.length - 1} copies: {result.slice(1).join(", ")}.
      </p>
      <figcaption>
        Four instances of one module <code>{BASE}</code> in the top module. The first keeps the module; each later one
        gets a copy with the ports, nets, instances and pins of the original. The example names are invented. A copy
        takes the next free suffix, so the result depends on the design alone.
      </figcaption>
    </figure>
  );
}
