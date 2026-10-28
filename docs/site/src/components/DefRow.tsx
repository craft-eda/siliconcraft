// How the DEF loader turns `ROW name site x y orient DO a BY b [STEP sx sy]` into the count and
// step the database stores (crates/sc-io/src/def/load.rs `row_geometry`): both counts above 1 is
// `DEF0005`; a row of one site is horizontal with the step (0, 0); a vertical row has a = 1 and
// b > 1; a row of several sites needs a step along the row and none across it, else `DEF0002`;
// a missing STEP is the site size along the row. The site is `unithd` of the test file
// `crates/sc-io/testdata/def/sky130_small.def`: 460 by 2720 units at 1000 units per micron.
// The check that the row fits 32 bits is not shown.

import { useEffect, useId, useState } from "react";

const SITE = { x: 460, y: 2720 };

interface Input {
  a: number;
  b: number;
  step: boolean;
  sx: number;
  sy: number;
}
const DEFAULT: Input = { a: 65, b: 1, step: true, sx: 460, sy: 0 };

type Result =
  | { ok: true; kind: "horizontal" | "vertical"; n: number; step: [number, number] }
  | { ok: false; code: "DEF0005" | "DEF0002"; why: string };

function geometry(i: Input): Result {
  if (i.a > 1 && i.b > 1) {
    return { ok: false, code: "DEF0005", why: `DO ${i.a} BY ${i.b}: one of the values must be 1` };
  }
  const vertical = i.a === 1 && i.b > 1;
  const n = Math.max(i.a, i.b);
  const kind = vertical ? "vertical" : "horizontal";
  let step: [number, number];
  if (n === 1) step = [0, 0];
  else if (i.step) step = [i.sx, i.sy];
  else step = vertical ? [0, SITE.y] : [SITE.x, 0];
  if (n > 1) {
    const [along, across] = vertical ? [step[1], step[0]] : [step[0], step[1]];
    if (along === 0 || across !== 0) {
      return {
        ok: false,
        code: "DEF0002",
        why: `a ${kind} row of ${n} sites needs a STEP along the row and none across it`,
      };
    }
  }
  return { ok: true, kind, n, step };
}

export default function DefRow() {
  const [inp, setInp] = useState<Input>(DEFAULT);
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const [draft, setDraft] = useState<Partial<Record<"a" | "b" | "sx" | "sy", string>>>({});
  const id = useId();
  useEffect(() => setReady(true), []);
  const set = (p: Partial<Input>) => {
    setTouched(true);
    setInp((c) => ({ ...c, ...p }));
  };
  const r = geometry(inp);
  const text = `ROW row0 unithd 0 0 N DO ${inp.a} BY ${inp.b}${inp.step ? ` STEP ${inp.sx} ${inp.sy}` : ""} ;`;
  const num = (key: "a" | "b" | "sx" | "sy", label: string, min: number) => (
    <label>
      {label}{" "}
      <input
        type="number"
        min={min}
        max={100000}
        value={draft[key] ?? String(inp[key])}
        onChange={(e) => setDraft((d) => ({ ...d, [key]: e.target.value }))}
        onBlur={() => {
          const t = draft[key];
          if (t !== undefined) set({ [key]: Math.min(100000, Math.max(min, Math.floor(Number(t) || 0))) } as Partial<Input>);
          setDraft((d) => ({ ...d, [key]: undefined }));
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") e.currentTarget.blur();
        }}
      />
    </label>
  );

  return (
    <figure className="figure not-content">
      <div className="fig-split">
        <div>
          <p className="fig-note">DEF text</p>
          <pre className="fig-code" tabIndex={0} role="region" aria-label="DEF row statement">
            <code>{text}</code>
          </pre>
        </div>
        <div>
          <p className="fig-note">Stored in the database</p>
          <table>
            <caption className="sr-only">The row as the database stores it</caption>
            <tbody>
              {r.ok ? (
                <>
                  <tr>
                    <th scope="row">Direction</th>
                    <td>{r.kind}</td>
                  </tr>
                  <tr>
                    <th scope="row">Count</th>
                    <td>{r.n}</td>
                  </tr>
                  <tr>
                    <th scope="row">Step</th>
                    <td>
                      ({r.step[0]}, {r.step[1]}){r.n === 1 ? ", none for a single site" : ""}
                    </td>
                  </tr>
                </>
              ) : (
                <tr>
                  <th scope="row">Error</th>
                  <td>
                    <span className="fig-bad">
                      <code>{r.code}</code>, {r.why}
                    </span>
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      </div>
      {ready && (
        <div className="figure-controls">
          {num("a", "DO", 1)}
          {num("b", "BY", 1)}
          <label>
            <input type="checkbox" checked={inp.step} onChange={(e) => set({ step: e.target.checked })} /> STEP
          </label>
          {num("sx", "x", 0)}
          {num("sy", "y", 0)}
          <button type="button" onClick={() => {
              setDraft({});
              set({ a: 1, b: 40, step: true, sx: 0, sy: 2720 });
            }}>
            Vertical example
          </button>
          <button type="button" onClick={() => {
              setDraft({});
              setInp(DEFAULT);
            }}>
            Reset
          </button>
        </div>
      )}
      <p className="figure-stats" aria-live={touched ? "polite" : undefined}>
        {r.ok
          ? `${r.n} ${r.n === 1 ? "site" : "sites"}, ${r.kind}, step (${r.step[0]}, ${r.step[1]}).`
          : `The load fails with ${r.code} and commits nothing.`}
      </p>
      <figcaption>
        The site is <code>unithd</code> of the test file, 460 by 2720 units. A row of one site is horizontal whatever
        STEP says and stores no step. Without STEP a row steps by the site along the row. Orientation, origin and the
        32-bit range check are not shown.
      </figcaption>
    </figure>
  );
}
