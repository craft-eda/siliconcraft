// How the DEF loader treats the divider of a name (crates/sc-io/src/def/load.rs `divider_notes`
// and crates/sc-io/src/def/annotate.rs `nl_name`). Annotate mode (the design has a netlist)
// replaces every divider of the file by `/`, the divider of the database, before it compares
// the name; an escaped divider is a divider too, because the model holds unescaped names. Build
// mode (no netlist) stores the name as written and notes each component, pin and net name that
// contains a divider other than `/` with `DEF0132`. The server renders the divider `|`; the
// choice appears when the script runs.

import { useEffect, useId, useState } from "react";

const DIVIDERS = ["/", "|", "."];

interface Row {
  /** The spelling in the file. */
  file: string;
  /** The name the model holds (escapes removed). */
  model: string;
}

function rows(d: string): Row[] {
  const other = d === "/" ? "|" : "/";
  return [
    { file: `u_core${d}ff1`, model: `u_core${d}ff1` },
    { file: `u_core\\${d}ff1`, model: `u_core${d}ff1` },
    { file: "clk", model: "clk" },
    { file: `x_y${other}z`, model: `x_y${other}z` },
  ];
}

export default function DefNames() {
  const [div, setDiv] = useState("|");
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);
  const rs = rows(div);
  const noted = div === "/" ? 0 : rs.filter((r) => r.model.includes(div)).length;

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">
            Names in a file with DIVIDERCHAR {div}: the name in the model, the name compared in annotate mode, the name
            stored in build mode
          </caption>
          <thead>
            <tr>
              <th scope="col">In the file</th>
              <th scope="col">Name in the model</th>
              <th scope="col">Annotate mode: compared as</th>
              <th scope="col">Build mode: stored as</th>
              <th scope="col">Build mode: note</th>
            </tr>
          </thead>
          <tbody>
            {rs.map((r) => {
              const cmp = div === "/" ? r.model : r.model.split(div).join("/");
              const note = div !== "/" && r.model.includes(div);
              return (
                <tr key={r.file} className={note ? "is-on" : undefined}>
                  <td>
                    <code>{r.file}</code>
                  </td>
                  <td>
                    <code>{r.model}</code>
                  </td>
                  <td>
                    <code>{cmp}</code>
                  </td>
                  <td>
                    <code>{r.model}</code>
                  </td>
                  <td>{note ? <code>DEF0132</code> : "none"}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {ready && (
        <div className="figure-controls">
          <span id={`${id}-div`}>DIVIDERCHAR of the file</span>
          <span role="radiogroup" aria-labelledby={`${id}-div`}>
            {DIVIDERS.map((d) => (
              <label key={d}>
                <input
                  type="radio"
                  name={`${id}-d`}
                  checked={d === div}
                  onChange={() => {
                    setTouched(true);
                    setDiv(d);
                  }}
                />{" "}
                <code>{d}</code>{" "}
              </label>
            ))}
          </span>
        </div>
      )}
      <p className="figure-stats" aria-live={touched ? "polite" : undefined}>
        {div === "/"
          ? "The divider is the database divider: no name changes and no note."
          : `${noted} of ${rs.length} names contain ${div}: annotate mode maps them to /, build mode stores them as written and counts them in one note.`}
      </p>
      <figcaption>
        The highlighted rows are the names that build mode counts. A name with the other divider character is
        not a divider of this file and is never changed. The writer always declares <code>/</code>, so a name stored
        with another divider does not round-trip. Bus bits and the keyword rules of DEF names are not shown.
      </figcaption>
    </figure>
  );
}
