// Step contracts (`crates/sc-app/src/contract.rs`, `crates/sc-api/src/fact.rs`). The table is a
// flow of eight steps in a chain; each row holds the contract that the command declares in its
// `CommandMeta::with_facts` (lib.load in io/lib.rs, io.read_verilog in io/verilog.rs, io.read_sdc
// in io/sdc.rs, floorplan.init in floorplan.rs, place.global in place/global.rs, place.legalize
// in place/legalize.rs, timing.write_spef in timing/write_spef.rs, place.detailed in
// place/detailed.rs). The walk is `check_contracts`: facts start empty at the root, a disabled
// step passes its facts on and its requires are not checked, an enabled step checks its requires
// and then adds its provides and removes its invalidates. A failure is APP0702 when a disabled
// step on the chain would provide the fact and the fact would still hold there (`survives`),
// otherwise APP0701 with the nearest enabled provider on the chain as a hint. The server renders
// the default state (all steps enabled); the switches appear when the script runs.

import { useEffect, useId, useState } from "react";

interface Step {
  path: string;
  command: string;
  requires: string[];
  provides: string[];
  invalidates: string[];
}

const STEPS: Step[] = [
  { path: "lib", command: "lib.load", requires: [], provides: ["library"], invalidates: [] },
  { path: "netlist", command: "io.read_verilog", requires: ["library"], provides: ["netlist"], invalidates: [] },
  { path: "sdc", command: "io.read_sdc", requires: [], provides: ["constraints"], invalidates: [] },
  {
    path: "floorplan",
    command: "floorplan.init",
    requires: ["library", "netlist"],
    provides: ["floorplan"],
    invalidates: ["placed", "legal", "parasitics"],
  },
  {
    path: "place",
    command: "place.global",
    requires: ["library", "netlist", "floorplan"],
    provides: ["placed"],
    invalidates: ["legal", "parasitics"],
  },
  {
    path: "legalize",
    command: "place.legalize",
    requires: ["library", "netlist", "floorplan", "placed"],
    provides: ["legal"],
    invalidates: ["parasitics"],
  },
  {
    path: "spef",
    command: "timing.write_spef",
    requires: ["library", "netlist", "constraints", "placed"],
    provides: ["parasitics"],
    invalidates: [],
  },
  {
    path: "detail",
    command: "place.detailed",
    requires: ["library", "netlist", "floorplan", "legal"],
    provides: [],
    invalidates: ["parasitics"],
  },
];

interface Row {
  after: string[] | null; // null: unknown (this step or an earlier one failed)
  verdict: string;
  bad: boolean;
}

/** Whether `fact`, provided by step `j`, still holds before step `i` (enabled steps between). */
function survives(on: boolean[], j: number, i: number, fact: string): boolean {
  let holds = true;
  for (let k = j + 1; k < i; k++) {
    if (!on[k]) continue;
    if (STEPS[k].provides.includes(fact)) holds = true;
    if (STEPS[k].invalidates.includes(fact)) holds = false;
  }
  return holds;
}

function walk(on: boolean[]): Row[] {
  const rows: Row[] = [];
  let facts = new Set<string>();
  let failed = false;
  STEPS.forEach((s, i) => {
    if (failed) {
      rows.push({ after: null, verdict: "not checked", bad: false });
      return;
    }
    if (!on[i]) {
      rows.push({ after: [...facts], verdict: "disabled: passes its input through", bad: false });
      return;
    }
    const miss = s.requires.find((f) => !facts.has(f));
    if (miss) {
      failed = true;
      // A disabled provider on the chain whose fact would still hold takes precedence.
      let off = -1;
      for (let j = i - 1; j >= 0; j--) {
        if (!on[j] && STEPS[j].provides.includes(miss) && survives(on, j, i, miss)) {
          off = j;
          break;
        }
      }
      if (off >= 0) {
        rows.push({
          after: null,
          verdict: `APP0702: ${STEPS[off].path} is disabled but would provide ${miss}`,
          bad: true,
        });
      } else {
        let near = -1;
        for (let j = i - 1; j >= 0; j--) {
          if (on[j] && STEPS[j].provides.includes(miss)) {
            near = j;
            break;
          }
        }
        const hint = near >= 0 ? `; ${STEPS[near].path} provides it, but it does not hold here` : "";
        rows.push({ after: null, verdict: `APP0701: requires ${miss}, which does not hold${hint}`, bad: true });
      }
      return;
    }
    const next = new Set(facts);
    s.provides.forEach((f) => next.add(f));
    s.invalidates.forEach((f) => next.delete(f));
    facts = next;
    rows.push({ after: [...facts], verdict: "ok", bad: false });
  });
  return rows;
}

const list = (v: string[]) => (v.length ? v.join(", ") : "none");

export default function ContractFlow() {
  const [on, setOn] = useState<boolean[]>(STEPS.map(() => true));
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);

  const rows = walk(on);
  const bad = rows.find((r) => r.bad);
  const toggle = (i: number) => {
    setTouched(true);
    setOn((o) => o.map((v, k) => (k === i ? !v : v)));
  };

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">
            A flow of eight steps, each reading the step before: the contract of each command and the
            facts that hold after it
          </caption>
          <thead>
            <tr>
              <th scope="col">Step</th>
              {ready && <th scope="col">On</th>}
              <th scope="col">requires</th>
              <th scope="col">provides</th>
              <th scope="col">invalidates</th>
              <th scope="col">Facts after</th>
              <th scope="col">Check</th>
            </tr>
          </thead>
          <tbody>
            {STEPS.map((s, i) => (
              <tr key={s.path} className={on[i] ? undefined : "is-dead"}>
                <th scope="row">
                  {s.path}
                  <br />
                  <code>{s.command}</code>
                </th>
                {ready && (
                  <td>
                    <input
                      type="checkbox"
                      checked={on[i]}
                      onChange={() => toggle(i)}
                      aria-label={`Step ${s.path} enabled`}
                      id={`${id}-${i}`}
                    />
                  </td>
                )}
                <td>{list(s.requires)}</td>
                <td>{list(s.provides)}</td>
                <td>{list(s.invalidates)}</td>
                <td>{rows[i].after ? list(rows[i].after!) : "unknown"}</td>
                <td className={rows[i].bad ? "fig-bad" : undefined}>{rows[i].verdict}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {ready && (
        <div className="figure-controls">
          <button
            type="button"
            onClick={() => {
              setTouched(true);
              setOn(STEPS.map(() => true));
            }}
          >
            Enable all
          </button>
        </div>
      )}
      <p className="figure-stats" aria-live={touched ? "polite" : undefined}>
        {bad ? `The flow is refused before any step runs: ${bad.verdict}.` : "The flow passes the contract check."}
      </p>
      <figcaption>
        A possible flow; each step reads the one above it. Switch a step off to see what the check
        does: a step that needs a fact which a disabled step would provide is <code>APP0702</code>; a
        fact that is missing or was invalidated is <code>APP0701</code>. Switch off{" "}
        <code>place</code> to see <code>legalize</code> refused. Note that <code>detail</code> clears{" "}
        <code>parasitics</code> after <code>spef</code> set it. The contracts are those of the
        commands; hooks and branches are left out.
      </figcaption>
    </figure>
  );
}
