// How the SDC reader puts the name in an object query into the model's form: `scope_query`,
// `model_name` and `flat_name` in `crates/sc-io/src/sdc/eval.rs` and `scope.rs`. The checks run
// in the order of `scope_query`; the first one that fires decides. One pattern is shown, without
// the per-query `-hsc`. The server renders the default state; the controls appear when the
// script runs.

import { useEffect, useId, useState } from "react";

const SEPARATORS = ["/", "@", "^", "#", ".", "|"];
const INSTANCES = ["", "u1", "u1/u2"];
const KINDS = [
  "get_cells",
  "get_pins",
  "get_nets",
  "get_ports",
  "get_clocks",
  "all_inputs",
  "all_outputs",
  "all_registers",
] as const;
type Kind = (typeof KINDS)[number];
const HIERARCHICAL: Kind[] = ["get_cells", "get_pins", "get_nets"];
const HAS_PATTERN: Kind[] = ["get_cells", "get_pins", "get_nets", "get_ports", "get_clocks"];

interface Step {
  text: string;
  state: "pass" | "fire" | "skip";
}
interface Outcome {
  steps: Step[];
  /** The pattern in the model's form, or the code of the error. */
  result: { ok: true; pattern: string | null } | { ok: false; code: "SDC0016" | "SDC0017"; why: string };
}

interface Input {
  inst: string;
  sep: string;
  kind: Kind;
  regexp: boolean;
  nocase: boolean;
  hier: boolean;
  pattern: string;
}

function resolve(i: Input): Outcome {
  const steps: Step[] = [];
  const top = i.inst === "";
  const pat = HAS_PATTERN.includes(i.kind) ? i.pattern : null;
  const fail = (code: "SDC0016" | "SDC0017", why: string, text: string): Outcome => {
    steps.push({ text, state: "fire" });
    return { steps, result: { ok: false, code, why } };
  };
  if (!HIERARCHICAL.includes(i.kind)) {
    if (!top) {
      return fail("SDC0016", `${i.kind} has no cell, pin or net names to rewrite`, "A query without cell, pin or net names, below the top");
    }
    steps.push({ text: "A query without cell, pin or net names, at the top", state: "pass" });
    if (pat !== null && i.sep !== "/" && (/[/\\]/.test(pat) || pat.includes(i.sep))) {
      return fail("SDC0017", `the name has a "/", a backslash or a "${i.sep}"`, "Port or clock name with a level character");
    }
    steps.push({ text: "Port or clock name with a level character", state: "skip" });
    return { steps, result: { ok: true, pattern: pat } };
  }
  const regexp = i.regexp;
  if (regexp && i.sep !== "/") {
    return fail("SDC0017", "a -regexp pattern cannot be rewritten for another separator", "-regexp with a separator other than /");
  }
  steps.push({ text: "-regexp with a separator other than /", state: "skip" });
  if (!top) {
    for (const [on, flag] of [
      [regexp, "-regexp"],
      [i.nocase, "-nocase"],
      [i.hier, "-hierarchical"],
    ] as const) {
      if (on) {
        return fail("SDC0016", `${flag} would change what a prefix matches`, `${flag} below the top`);
      }
    }
    steps.push({ text: "-regexp, -nocase or -hierarchical below the top", state: "skip" });
  }
  let model = pat ?? "";
  if (i.sep !== "/") {
    if (model.includes("\\")) {
      return fail("SDC0017", "a backslash may escape the separator", "Backslash under another separator");
    }
    if (model.includes("/")) {
      return fail("SDC0017", `a "/" inside a level name looks like a level boundary`, "A \"/\" under another separator");
    }
    model = model.split(i.sep).join("/");
    steps.push({ text: `Separator ${i.sep} becomes /`, state: "pass" });
  } else {
    steps.push({ text: "Separator is /, name unchanged", state: "pass" });
  }
  if (!top) {
    if (model.startsWith("/")) {
      return fail("SDC0016", "the name begins with the separator, so it may be absolute", "Pattern begins with the separator, below the top");
    }
    model = `${i.inst}/${model}`;
    steps.push({ text: "Instance path put in front", state: "pass" });
  }
  return { steps, result: { ok: true, pattern: model } };
}

const DEFAULT: Input = {
  inst: "u1",
  sep: "/",
  kind: "get_pins",
  regexp: false,
  nocase: false,
  hier: false,
  pattern: "ff*/D",
};

export default function SdcScope() {
  const [inp, setInp] = useState<Input>(DEFAULT);
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);
  const set = (p: Partial<Input>) => {
    setTouched(true);
    setInp((c) => ({ ...c, ...p }));
  };
  const out = resolve(inp);
  const flagsOk = HIERARCHICAL.includes(inp.kind);
  const hasPattern = HAS_PATTERN.includes(inp.kind);
  const flags = flagsOk
    ? [inp.regexp && "-regexp", inp.nocase && "-nocase", inp.hier && "-hierarchical"].filter(Boolean).join(" ")
    : "";
  const shown = hasPattern ? `{${inp.pattern}}` : "";
  const script = [
    inp.inst === "" ? null : `current_instance ${inp.inst}`,
    inp.sep === "/" ? null : `set_hierarchy_separator ${inp.sep}`,
    `${inp.kind}${flags ? " " + flags : ""}${shown ? " " + shown : ""}`,
  ]
    .filter((l) => l !== null)
    .join("\n");

  return (
    <figure className="figure not-content">
      <div className="fig-split">
        <div>
          <p className="fig-note">SDC text</p>
          <pre className="fig-code" tabIndex={0} role="region" aria-label="SDC text">
            <code>{script}</code>
          </pre>
        </div>
        <div>
          <p className="fig-note">Checks, in the order of the reader</p>
          <ol className="fig-steps" aria-label="Checks in order">
            {out.steps.map((s, k) => (
              <li key={k} data-state={s.state}>
                {s.text}
                {s.state === "fire" ? " (stops here)" : s.state === "skip" ? " (not the case)" : " (applies)"}
              </li>
            ))}
          </ol>
          <p className="fig-wrap">
            Result:{" "}
            {out.result.ok ? (
              <span className="fig-ok">
                {out.result.pattern === null ? (
                  <>accepted, no name to rewrite</>
                ) : (
                  <>
                    stored pattern <code>{out.result.pattern}</code>
                  </>
                )}
              </span>
            ) : (
              <span className="fig-bad">
                error <code>{out.result.code}</code>, {out.result.why}
              </span>
            )}
          </p>
        </div>
      </div>
      {ready && (
        <div className="figure-controls">
          <label htmlFor={`${id}-inst`}>Current instance</label>
          <select id={`${id}-inst`} value={inp.inst} onChange={(e) => set({ inst: e.target.value })}>
            {INSTANCES.map((n) => (
              <option key={n} value={n}>
                {n === "" ? "(top)" : n}
              </option>
            ))}
          </select>
          <label htmlFor={`${id}-sep`}>Separator</label>
          <select id={`${id}-sep`} value={inp.sep} onChange={(e) => set({ sep: e.target.value })}>
            {SEPARATORS.map((s) => (
              <option key={s} value={s}>
                {s}
              </option>
            ))}
          </select>
          <label htmlFor={`${id}-kind`}>Query</label>
          <select id={`${id}-kind`} value={inp.kind} onChange={(e) => set({ kind: e.target.value as Kind })}>
            {KINDS.map((k) => (
              <option key={k} value={k}>
                {k}
              </option>
            ))}
          </select>
          <label htmlFor={`${id}-pat`}>Pattern</label>
          <input
            id={`${id}-pat`}
            type="text"
            value={inp.pattern}
            disabled={!hasPattern}
            onChange={(e) => set({ pattern: e.target.value })}
          />
          <span role="group" aria-label="Flags">
            <label>
              <input type="checkbox" checked={inp.regexp} disabled={!flagsOk} onChange={(e) => set({ regexp: e.target.checked })} />{" "}
              -regexp{" "}
            </label>
            <label>
              <input type="checkbox" checked={inp.nocase} disabled={!flagsOk} onChange={(e) => set({ nocase: e.target.checked })} />{" "}
              -nocase{" "}
            </label>
            <label>
              <input type="checkbox" checked={inp.hier} disabled={!flagsOk} onChange={(e) => set({ hier: e.target.checked })} />{" "}
              -hierarchical
            </label>
          </span>
        </div>
      )}
      <p className="figure-stats fig-wrap" aria-live={touched ? "polite" : undefined}>
        {out.result.ok
          ? out.result.pattern === null
            ? "The query is kept as it is."
            : `The query holds ${out.result.pattern}.`
          : `The reader reports ${out.result.code} and goes on at the next command.`}
      </p>
      <figcaption>
        The model keeps no current instance and no separator, so the reader rewrites each name to levels joined
        by <code>/</code> from the top, or refuses it. <code>SDC0016</code> is an object that cannot be resolved
        relative to the current instance; <code>SDC0017</code> is a name the separator makes ambiguous. The flags
        apply to the three queries with cell, pin or net names. The per-query <code>-hsc</code> and bare names
        are not shown.
      </figcaption>
    </figure>
  );
}
