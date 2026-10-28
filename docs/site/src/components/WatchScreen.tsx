// The screen of `sc watch` (`crates/sc-cli/src/watch/ui.rs`, `watch/model.rs`, and the snapshot
// `watch/snapshot.txt` that the test `dashboard_snapshot` compares with). The content is the
// sample of that test: two steps, three diagnostics rows, six lines read of which one is
// malformed. The `f` key cycles the filter all, warnings and errors, errors (`Filter::next`,
// `Filter::allows`, `Filter::label`); only the diagnostics list changes, the header counts every
// diagnostic of the run. The list title reads `diagnostics: <filter> (<shown>/<matching>,
// following)`. The server renders the default (all); the button appears when the script runs.

import { useEffect, useState } from "react";

type Sev = "E" | "W" | "N";

interface Row {
  sev: Sev;
  text: string;
}

const ROWS: Row[] = [
  { sev: "W", text: "API0005 place: metric value not finite" },
  { sev: "E", text: "API0001 place: second" },
  { sev: "W", text: "watch: line 6 is longer than the limit and was skipped" },
];

const FILTERS = [
  { label: "all", allows: (_: Sev) => true },
  { label: "warnings and errors", allows: (s: Sev) => s !== "N" },
  { label: "errors", allows: (s: Sev) => s === "E" },
];

export default function WatchScreen() {
  const [f, setF] = useState(0);
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  useEffect(() => setReady(true), []);

  const shown = ROWS.filter((r) => FILTERS[f].allows(r.sev));
  const next = () => {
    setTouched(true);
    setF((v) => (v + 1) % FILTERS.length);
  };

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
        <div className="fig-screen" role="group" aria-label="The dashboard of sc watch">
          <section aria-label="Header">
            <h4>sc watch out/run1</h4>
            <p>steps: 1 ok, 0 failed, 0 disabled, 1 running</p>
            <p>diagnostics: 1 errors, 1 warnings, 0 notes   lines: 6 (1 malformed)</p>
          </section>
          <section aria-label="Steps">
            <h4>steps</h4>
            <p>
              <span className="fig-ok">ok</span>
              {"       load     lib.load"}
            </p>
            <p>
              <span className="fig-run">running</span>
              {"  place    place.run  E1 W1 N0"}
            </p>
          </section>
          <section aria-label="Diagnostics">
            <h4>{`diagnostics: ${FILTERS[f].label} (${shown.length}/${shown.length}, following)`}</h4>
            {shown.map((r) => (
              <p key={r.text}>
                <span className={r.sev === "E" ? "fig-bad" : "fig-warn"}>{`[${r.sev}]`}</span> {r.text}
              </p>
            ))}
          </section>
          <p className="fig-keys">q quit   f filter   up/down/PgUp/PgDn scroll   End follow</p>
        </div>
      </div>
      {ready && (
        <div className="figure-controls">
          <button type="button" onClick={next}>
            Press f: filter is {FILTERS[f].label}
          </button>
        </div>
      )}
      <p className="figure-stats" aria-live="polite">
        {touched ? (
          <>
        Filter {FILTERS[f].label}: the list shows {shown.length} of 3 rows; the header still counts 1 error
        and 1 warning.
      </>
        ) : null}
      </p>
      <figcaption>
        The screen of the snapshot test: the second diagnostics row is an error, the others are warnings;
        the last row comes from the dashboard itself (a line it could not read) and is not counted in the
        header. The step command and the codes are test data. Scrolling and the follow key are left out.
      </figcaption>
    </figure>
  );
}
