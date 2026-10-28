// Resume checks (`crates/sc-app/src/run.rs` `execute` and `start_input`,
// `crates/sc-app/src/store.rs` `load_input`, codes in `crates/sc-app/src/codes.rs`). A resumed run
// loads the input checkpoint of its first selected step from the input run: the output of the step
// before it. The checkpoint must exist (APP0601) and carry the hash that the new flow computes for
// that step (APP0602); another build or other worker pins is a note (APP0603) and an error under
// `--hermetic` (APP0605). All of it happens before the run directory is created. A first selected
// step without an input step reads nothing; an input run that was given is then a note (APP0502).
// The steps from the first selected one on run again. The server renders the default state; the
// choices appear when the script runs.

import { useEffect, useId, useState } from "react";

const STEPS = ["lib", "netlist", "floorplan", "place", "legalize"];

type Kind = "none" | "semantic" | "knob" | "build" | "missing";

interface Outcome {
  code: string;
  text: string;
  bad: boolean;
  created: boolean;
}

function check(from: number, kind: Kind, at: number, hermetic: boolean): Outcome {
  if (from === 0) {
    return {
      code: "APP0502",
      text: "The first step has no input step, so the input run is not read; if an input run was given, the note APP0502 says so. Every step runs.",
      bad: false,
      created: true,
    };
  }
  const input = STEPS[from - 1];
  if (kind === "missing") {
    return {
      code: "APP0601",
      text: `The checkpoint of ${input} does not exist in the input run.`,
      bad: true,
      created: false,
    };
  }
  if (kind === "semantic" && at <= from - 1) {
    return {
      code: "APP0602",
      text: `The checkpoint of ${input} was written for other knobs, params or input files than the flow has now: ${STEPS[at]} changed, and its hash is part of every later hash.`,
      bad: true,
      created: false,
    };
  }
  if (kind === "build") {
    return hermetic
      ? {
          code: "APP0605",
          text: "The checkpoint comes from another build or other worker pins, and the run is hermetic.",
          bad: true,
          created: false,
        }
      : {
          code: "APP0603",
          text: "The checkpoint comes from another build or other worker pins (a note). The run goes on.",
          bad: false,
          created: true,
        };
  }
  const re = STEPS.slice(from).join(", ");
  return {
    code: "none",
    text:
      kind === "semantic"
        ? `The input checkpoint is accepted. ${re} run again; ${STEPS[at]} changed, so it runs with the new value.`
        : `The input checkpoint is accepted. ${re} run again.`,
    bad: false,
    created: true,
  };
}

export default function ResumeCheck() {
  const [from, setFrom] = useState(3);
  const [kind, setKind] = useState<Kind>("none");
  const [at, setAt] = useState(1);
  const [hermetic, setHermetic] = useState(false);
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);

  const out = check(from, kind, at, hermetic);
  const t = <T,>(set: (v: T) => void) => (v: T) => {
    setTouched(true);
    set(v);
  };

  const kinds: [Kind, string][] = [
    ["none", "Nothing changed"],
    ["semantic", "A param, semantic knob or input file changed"],
    ["knob", "A non-semantic knob changed (run.work_budget)"],
    ["build", "The input run is from another build or other worker pins"],
    ["missing", "The checkpoint file of the input step is gone"],
  ];

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">
            The steps of the earlier run and the new run: which one the resume starts at and what the
            resume check says
          </caption>
          <thead>
            <tr>
              <th scope="col">Step</th>
              <th scope="col">Role in the resume</th>
            </tr>
          </thead>
          <tbody>
            {STEPS.map((s, i) => (
              <tr key={s} className={out.bad ? undefined : i >= from ? "is-on" : undefined}>
                <th scope="row">{s}</th>
                <td>
                  {i === from - 1
                    ? "its checkpoint is the input, loaded from the earlier run"
                    : i < from
                      ? "not run again"
                      : out.bad
                        ? "not run: the resume is refused"
                        : i === from
                          ? "first selected step, runs again"
                          : "runs again"}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {ready && (
        <div className="figure-controls">
          <label htmlFor={`${id}-from`}>Resume from</label>
          <select id={`${id}-from`} value={from} onChange={(e) => t(setFrom)(Number(e.target.value))}>
            {STEPS.map((s, i) => (
              <option key={s} value={i}>
                {s}
              </option>
            ))}
          </select>
          <label htmlFor={`${id}-kind`}>Since the earlier run</label>
          <select id={`${id}-kind`} value={kind} onChange={(e) => t(setKind)(e.target.value as Kind)}>
            {kinds.map(([k, l]) => (
              <option key={k} value={k}>
                {l}
              </option>
            ))}
          </select>
          {kind === "semantic" && (
            <>
              <label htmlFor={`${id}-at`}>in step</label>
              <select id={`${id}-at`} value={at} onChange={(e) => t(setAt)(Number(e.target.value))}>
                {STEPS.map((s, i) => (
                  <option key={s} value={i}>
                    {s}
                  </option>
                ))}
              </select>
            </>
          )}
          <label>
            <input type="checkbox" checked={hermetic} onChange={(e) => t(setHermetic)(e.target.checked)} />{" "}
            --hermetic
          </label>
        </div>
      )}
      <p className="figure-stats" aria-live="polite">
        {touched ? (
          <>
        <strong className={out.bad ? "fig-bad" : undefined}>{out.code === "none" ? "Accepted" : out.code}</strong>
        : {out.text} {out.created ? "The run directory is created." : "No run directory is created."}
      </>
        ) : null}
      </p>
      <figcaption>
        The check runs before the run directory exists, so a refused resume leaves nothing on disk. A
        change in a step before the first selected one changes the hash of the input checkpoint, and the
        resume is refused; a change in a step that runs again is simply used. The facts check (
        <code>APP0704</code>) and the other start-up checks are left out.
      </figcaption>
    </figure>
  );
}
