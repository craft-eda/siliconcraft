// Step hashes (`crates/sc-db/src/checkpoint/hash.rs` `CheckpointHash::step`, and
// `crates/sc-app/src/config.rs` `step_hashes`, `step_key_bytes`, `step_knobs`, `file_digest`).
// The hash of a step covers the hash of its input step, the schema version, the command, the step
// path and the canonical step key (semantic knobs, params, hooks, input digests). So a change in
// the key of one step changes its hash and, through the input hash, the hash of every step after
// it on the chain. Not hashed: non-semantic knobs (`run.work_budget` is one), the tool version and
// the order of keys in the flow file; a `.sclib` file enters as its body digest, so the same
// library built again changes nothing, while its path is a param and is hashed. `run.seed` is
// read by every step; `place.global.max_iters` only by `place.global` (`sc help knob`).
// The server renders the default (no change); the choices appear when the script runs.

import { useEffect, useId, useState } from "react";

const STEPS = [
  { path: "lib", command: "lib.load", key: "sclib path, corner" },
  { path: "netlist", command: "io.read_verilog", key: "files and their digests" },
  { path: "floorplan", command: "floorplan.init", key: "utilisation, aspect_ratio, ..." },
  { path: "place", command: "place.global", key: "init, place.global knobs" },
  { path: "legalize", command: "place.legalize", key: "its params and knobs" },
];

interface Change {
  id: string;
  label: string;
  /** The steps whose own key changes. */
  own: number[];
  note: string;
}

const CHANGES: Change[] = [
  { id: "none", label: "No change", own: [], note: "Every step keeps its hash." },
  {
    id: "util",
    label: "Change utilisation of floorplan.init",
    own: [2],
    note: "A param is part of the key of its step. The steps after it read its output, so their hashes change too.",
  },
  {
    id: "verilog",
    label: "Edit the Verilog file, same path",
    own: [1],
    note: "An input file enters the key by the blake3 of its bytes.",
  },
  {
    id: "move",
    label: "Move the library file to another path, same bytes",
    own: [0],
    note: "The digest of a .sclib is its body digest, which is the same, but the path is a param and is hashed.",
  },
  {
    id: "rebuild",
    label: "Build the same library again",
    own: [],
    note: "A .sclib enters the key as its body digest, so a rebuild with the same content changes nothing.",
  },
  {
    id: "iters",
    label: "Set place.global.max_iters",
    own: [3],
    note: "A semantic knob is in the key of the steps whose command reads it, here place.global.",
  },
  {
    id: "seed",
    label: "Set run.seed",
    own: [0, 1, 2, 3, 4],
    note: "run.seed is in the key of every step.",
  },
  {
    id: "budget",
    label: "Set run.work_budget",
    own: [],
    note: "A non-semantic knob decides only whether a step finishes. It is not hashed.",
  },
  {
    id: "order",
    label: "Reorder the keys of a params table",
    own: [],
    note: "The key is hashed as canonical JSON with sorted keys.",
  },
];

export default function HashChain() {
  const [pick, setPick] = useState("none");
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);

  const change = CHANGES.find((c) => c.id === pick) ?? CHANGES[0];
  const first = change.own.length ? Math.min(...change.own) : STEPS.length;
  const changed = STEPS.map((_, i) => i >= first);

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">
            A chain of five steps: what each step key holds, whether its own key changed, and whether its
            hash changed
          </caption>
          <thead>
            <tr>
              <th scope="col">Step</th>
              <th scope="col">Key holds, for example</th>
              <th scope="col">Own key</th>
              <th scope="col">Input hash</th>
              <th scope="col">Step hash</th>
            </tr>
          </thead>
          <tbody>
            {STEPS.map((s, i) => {
              const own = change.own.includes(i);
              const input = i > 0 && changed[i - 1];
              return (
                <tr key={s.path} className={changed[i] ? "is-on" : undefined}>
                  <th scope="row">
                    {s.path}
                    <br />
                    <code>{s.command}</code>
                  </th>
                  <td>{s.key}</td>
                  <td>{own ? "changed" : "same"}</td>
                  <td>{i === 0 ? "empty root" : input ? "changed" : "same"}</td>
                  <td className={changed[i] ? "fig-bad" : undefined}>{changed[i] ? "changed" : "same"}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {ready && (
        <fieldset className="fig-fieldset">
          <legend className="figure-stats">What changes between two runs</legend>
          <div className="figure-controls" role="radiogroup" aria-label="What changes between two runs">
            {CHANGES.map((c) => (
              <label key={c.id}>
                <input
                  type="radio"
                  name={`${id}-change`}
                  checked={c.id === pick}
                  onChange={() => {
                    setTouched(true);
                    setPick(c.id);
                  }}
                />{" "}
                {c.label}
              </label>
            ))}
          </div>
        </fieldset>
      )}
      <p className="figure-stats" aria-live={touched ? "polite" : undefined}>
        {change.label}: {change.note}{" "}
        {first < STEPS.length
          ? `A resume from a later step than ${STEPS[first].path} would refuse the input checkpoint of the earlier run.`
          : "A resume from any step accepts the input checkpoint of the earlier run."}
      </p>
      <figcaption>
        The hash of a step covers the hash of its input, so a change travels down the chain. A step
        before the change keeps its hash and its checkpoint. The hash values themselves are not shown;
        the figure shows only whether they differ. The keys listed are examples, not the full key.
      </figcaption>
    </figure>
  );
}
