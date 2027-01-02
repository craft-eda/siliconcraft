// How readers and writers store a name: the plain text and an optional bus bit. The server
// renders the whole table, so the page reads without JavaScript; once the script runs, a radio
// button per row selects it and the stored cells of that row are shown below the table.
// The rows are the cases of the design page "Names and buses": the reader unescapes the name and
// splits a bus bit off it, and the writers escape what their format needs.

import { useEffect, useId, useState } from "react";

/** The `bit` column holds this value for a scalar (`NO_BIT` in `craft-db`). */
const NO_BIT = "i32::MIN";

/** Drawn in place of the trailing space of a Verilog escaped name. */
const SPACE = "\u2423";

interface Row {
  format: "Verilog" | "DEF";
  /** The spelling in the file; a Verilog escaped name ends in a space. */
  spelling: string;
  name: string;
  bit: number | null;
  verilog: string;
  def: string;
}

const ROWS: Row[] = [
  { format: "Verilog", spelling: "\\a+b ", name: "a+b", bit: null, verilog: "\\a+b ", def: "a+b" },
  { format: "Verilog", spelling: "a[0]", name: "a", bit: 0, verilog: "a[0]", def: "a[0]" },
  { format: "Verilog", spelling: "\\a[0] ", name: "a[0]", bit: null, verilog: "\\a[0] ", def: "a\\[0\\]" },
  { format: "DEF", spelling: "a[0]", name: "a", bit: 0, verilog: "a[0]", def: "a[0]" },
  { format: "DEF", spelling: "a\\[0\\]", name: "a[0]", bit: null, verilog: "\\a[0] ", def: "a\\[0\\]" },
  { format: "DEF", spelling: "a\\/b", name: "a/b", bit: null, verilog: "\\a/b ", def: "a/b" },
];

const shown = (s: string) => s.replace(/ $/, SPACE);

export default function NameBits() {
  const [pick, setPick] = useState(2);
  const [ready, setReady] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);
  const row = ROWS[pick];

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
      <table>
        <caption className="sr-only">Spellings in a file and the name and bit that are stored</caption>
        <thead>
          <tr>
            <th scope="col">Reads</th>
            <th scope="col">Spelling</th>
            <th scope="col">Stored name</th>
            <th scope="col">Stored bit</th>
            <th scope="col">Verilog writer</th>
            <th scope="col">DEF writer</th>
          </tr>
        </thead>
        <tbody>
          {ROWS.map((r, i) => (
            <tr key={i} className={ready && i === pick ? "is-on" : undefined}>
              <th scope="row">
                {ready ? (
                  <label>
                    <input
                      type="radio"
                      name={`${id}-row`}
                      checked={i === pick}
                      onChange={() => setPick(i)}
                    />{" "}
                    {r.format}
                  </label>
                ) : (
                  r.format
                )}
              </th>
              <td>
                <code>{shown(r.spelling)}</code>
              </td>
              <td>
                <code>{r.name}</code>
              </td>
              <td>
                <code>{r.bit === null ? "none" : r.bit}</code>
              </td>
              <td>
                <code>{shown(r.verilog)}</code>
              </td>
              <td>
                <code>{r.def}</code>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      </div>
      <p className="figure-stats" aria-live="polite">
          {row.format} <code>{shown(row.spelling)}</code> becomes one row of the net table with{" "}
          <code>name = {row.name}</code> and{" "}
          <code>bit = {row.bit === null ? NO_BIT : row.bit}</code>
          {row.bit === null ? " (no bit)" : ""}.
        </p>
      <figcaption>
        The trailing space of a Verilog escaped name is drawn as {SPACE}; it is part of the
        spelling. The bit <code>a[0]</code> and the scalar named <code>a[0]</code> are different
        rows because the bit is a column of its own. The writers escape a name only when their format
        needs it; the DEF rules for keywords and wildcards are not shown.
      </figcaption>
    </figure>
  );
}
