// Completion, hint and highlight of the interactive `sc run` (`crates/sc-cli/src/tui/complete.rs`, with the
// built-ins from `tui/line.rs` and the catalog of `tui/catalog.rs`). All three are functions of
// the line and a catalog read from the registry and the clap tree. This figure ports the same
// rules for a cursor at the end of the line: an empty first word offers the built-ins and the
// command ids by prefix; a group word (`place `) offers the commands below it; after a command,
// `--` offers the options not yet given (required ones marked) and `--help`; after an option that
// takes an enumeration it offers the values; `set`, `unset` and `knobs` offer knob names
// (`set` adds `=`). A hint shows the command summary, the allowed values, or the required options
// still missing. A command id or known option is coloured; an unknown one is red. The catalog is
// a subset of the real one: the options, summaries and knob docs of the registry (`sc help`).
// File names are not completed here, and words are split at white space only (the real lexer also
// knows quotes and backslashes).

import { useEffect, useState } from "react";

interface Opt {
  flag: string;
  help: string;
  required?: boolean;
  values?: string[];
  file?: boolean;
}
interface Cmd {
  id: string;
  summary: string;
  opts: Opt[];
}

const CMDS: Cmd[] = [
  { id: "db.stats", summary: "Count the live objects of the design", opts: [] },
  {
    id: "floorplan.init",
    summary: "Make the die, placement rows and I/O pins",
    opts: [
      { flag: "--aspect-ratio", help: "Core height over core width, above 0.", required: true },
      {
        flag: "--core-margin-um",
        help: "Space between core and die edge in microns, 0 or more. Rounded up to whole sites in x and whole rows in y.",
        required: true,
      },
      { flag: "--io-layer", help: "The routing layer of the I/O pins.", required: true },
      { flag: "--site", help: "The row site. Required when the library set has more than one CORE site." },
      { flag: "--utilisation", help: "Cell area over core area, above 0 and at most 1.", required: true },
    ],
  },
  {
    id: "io.read_sdc",
    summary: "Read SDC constraint files",
    opts: [{ flag: "--files", help: "The SDC files, read in this order.", required: true, file: true }],
  },
  {
    id: "io.read_verilog",
    summary: "Read structural Verilog into the design",
    opts: [
      { flag: "--files", help: "The structural Verilog files.", required: true, file: true },
      { flag: "--top", help: "The name of the top module. Without it the top is the one module that no other module instantiates." },
    ],
  },
  {
    id: "lib.load",
    summary: "Load compiled libraries for one corner",
    opts: [
      { flag: "--corner", help: "The name of the corner the libraries are for.", required: true },
      { flag: "--sclib", help: "The compiled library files, in LibCellId order.", required: true, file: true },
    ],
  },
  {
    id: "place.global",
    summary: "Global placement of the movable cells",
    opts: [
      {
        flag: "--init",
        help: "Where to start. There is no default.",
        required: true,
        values: ["center", "current"],
      },
    ],
  },
];

const BUILTINS: [string, string, string][] = [
  ["help", "help [COMMAND]", "show this list, or the options of a command"],
  ["commands", "commands [PREFIX]", "list the registry commands"],
  ["knobs", "knobs [PREFIX]", "list the knobs and the values set in this session"],
  ["set", "set NAME=VALUE", "set a knob for the lines that follow"],
  ["unset", "unset NAME", "drop a knob set with `set`"],
  ["log", "log", "list the lines run so far"],
  ["undo", "undo", "take back the last step"],
  ["redo", "redo", "put back the line that `undo` took back"],
  ["save", "save FILE", "write the steps as a flow file for `sc run`"],
  ["explain", "explain CODE", "explain a diagnostic code"],
  ["quit", "quit", "end the session"],
  ["exit", "exit", "end the session"],
];

const KNOBS: [string, string][] = [
  ["place.global.max_iters", "The most iterations."],
  ["run.seed", "The run seed."],
  ["run.threads", "Worker threads. 0 uses all cores."],
  ["run.work_budget", "Work units a step may use. 0 means no limit."],
];

interface Word {
  text: string;
  start: number;
  end: number;
}

function lex(line: string): Word[] {
  const out: Word[] = [];
  for (const m of line.matchAll(/\S+/g)) {
    out.push({ text: m[0], start: m.index!, end: m.index! + m[0].length });
  }
  return out;
}

/** The command a prefix of the words names, in the id form or the space form. */
function find(words: Word[]): [Cmd, number] | null {
  if (!words.length) return null;
  const one = CMDS.find((c) => c.id === words[0].text);
  if (one) return [one, 1];
  if (words.length >= 2) {
    const two = CMDS.find((c) => c.id === `${words[0].text}.${words[1].text}`);
    if (two) return [two, 2];
  }
  return null;
}

interface Cand {
  value: string;
  description: string;
}

function complete(line: string): Cand[] {
  const words = lex(line);
  const atWord = words.length > 0 && words[words.length - 1].end === line.length;
  const prefix = atWord ? words[words.length - 1].text : "";
  const before = atWord ? words.slice(0, -1) : words;
  const starts = (s: string) => s.startsWith(prefix);
  const builtins = () => BUILTINS.filter(([n]) => starts(n)).map(([n, , d]) => ({ value: n, description: d }));
  const ids = () => CMDS.filter((c) => starts(c.id)).map((c) => ({ value: c.id, description: c.summary }));
  if (!before.length) return [...builtins(), ...ids()];
  const head = before[0].text;
  if (BUILTINS.some(([n]) => n === head)) {
    if (before.length > 1) return [];
    switch (head) {
      case "help":
        return [...builtins(), ...ids()];
      case "commands":
        return ids();
      case "knobs":
      case "unset":
        return KNOBS.filter(([n]) => starts(n)).map(([n, d]) => ({ value: n, description: d }));
      case "set":
        return KNOBS.filter(([n]) => starts(n)).map(([n, d]) => ({ value: `${n}=`, description: d }));
      default:
        return [];
    }
  }
  const found = find(before);
  if (found) {
    const [cmd, used] = found;
    const args = before.slice(used);
    const last = args[args.length - 1];
    const pending = last ? cmd.opts.find((o) => o.flag === last.text) : undefined;
    if (pending) {
      if (pending.values) return pending.values.filter(starts).map((v) => ({ value: v, description: "" }));
      return [];
    }
    if (prefix && !prefix.startsWith("-")) return [];
    const out = cmd.opts
      .filter((o) => starts(o.flag) && !args.some((w) => w.text === o.flag))
      .map((o) => ({ value: o.flag, description: `${o.help}${o.required ? " (required)" : ""}` }));
    if ("--help".startsWith(prefix)) out.push({ value: "--help", description: "show the options of the command" });
    return out;
  }
  if (before.length === 1) {
    return CMDS.filter((c) => c.id.startsWith(`${head}.`))
      .map((c) => ({ value: c.id.slice(head.length + 1), description: c.summary }))
      .filter((c) => starts(c.value));
  }
  return [];
}

type Kind = "plain" | "builtin" | "command" | "bad" | "flag" | "badflag";

function highlight(line: string): [Kind, string][] {
  const words = lex(line);
  const kinds: Kind[] = words.map(() => "plain");
  const head = words[0];
  if (head) {
    if (BUILTINS.some(([n]) => n === head.text)) kinds[0] = "builtin";
    else {
      const f = find(words);
      if (f) {
        const [cmd, used] = f;
        for (let i = 0; i < used; i++) kinds[i] = "command";
        words.forEach((w, i) => {
          if (i >= used && w.text.startsWith("--")) {
            kinds[i] = w.text === "--help" || cmd.opts.some((o) => o.flag === w.text) ? "flag" : "badflag";
          }
        });
      } else {
        const partial = CMDS.some((c) => c.id.startsWith(head.text));
        kinds[0] = partial ? "plain" : "bad";
      }
    }
  }
  const out: [Kind, string][] = [];
  let at = 0;
  words.forEach((w, i) => {
    if (w.start > at) out.push(["plain", line.slice(at, w.start)]);
    out.push([kinds[i], line.slice(w.start, w.end)]);
    at = w.end;
  });
  if (at < line.length) out.push(["plain", line.slice(at)]);
  return out;
}

function hint(line: string): string {
  const words = lex(line);
  const head = words[0];
  if (!head) return "";
  const atEnd = words[words.length - 1].end === line.length;
  const b = BUILTINS.find(([n]) => n === head.text);
  if (b) return words.length === 1 ? `-- ${b[2]} (${b[1]})` : "";
  const f = find(words);
  if (!f) return "";
  const [cmd, used] = f;
  const args = words.slice(used);
  if (!args.length && atEnd) return `-- ${cmd.summary}`;
  const last = args[args.length - 1];
  const p = last && !atEnd ? cmd.opts.find((o) => o.flag === last.text) : undefined;
  if (p?.values) return `one of ${p.values.join(" | ")}`;
  const missing = cmd.opts.filter((o) => o.required && !args.some((w) => w.text === o.flag)).map((o) => o.flag);
  return missing.length ? `needs ${missing.join(" ")}` : "";
}

const EXAMPLES = ["", "pl", "place ", "place.global --init ", "floorplan.init --", "set ru", "lib.load --corner tt --"];

export default function ShellComplete() {
  const [line, setLine] = useState("floorplan.init --");
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  useEffect(() => setReady(true), []);

  const cands = complete(line);
  const h = hint(line);
  const parts = highlight(line);
  const set = (v: string) => {
    setTouched(true);
    setLine(v);
  };

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
      <div className="fig-term" role="group" aria-label="The session line">
        <span aria-hidden="true">sc&gt; </span>
        {ready ? (
          <input
            className="fig-line"
            type="text"
            value={line}
            spellCheck={false}
            autoComplete="off"
            aria-label="A session line, the cursor at its end"
            onChange={(e) => set(e.target.value)}
          />
        ) : (
          <span className="fig-line">
            {parts.map(([k, t], i) => (
              <span key={i} className={`fig-${k}`}>
                {t}
              </span>
            ))}
          </span>
        )}
        <span className="fig-hint" aria-hidden="true">
          {h ? `  ${h}` : ""}
        </span>
      </div>
      {ready && (
        <p className="fig-term-colour" aria-hidden="true">
          {parts.map(([k, t], i) => (
            <span key={i} className={`fig-${k}`}>
              {t}
            </span>
          ))}
        </p>
      )}
      </div>
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">The completions that Tab offers for the line, with their descriptions</caption>
          <thead>
            <tr>
              <th scope="col">Tab offers</th>
              <th scope="col">Description</th>
            </tr>
          </thead>
          <tbody>
            {cands.length ? (
              cands.map((c) => (
                <tr key={c.value}>
                  <th scope="row">
                    <code>{c.value}</code>
                  </th>
                  <td>{c.description}</td>
                </tr>
              ))
            ) : (
              <tr>
                <td colSpan={2}>Nothing to complete here.</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      {ready && (
        <div className="figure-controls" role="group" aria-label="Example lines">
          <span>Try</span>
          {EXAMPLES.map((e) => (
            <button type="button" key={e} onClick={() => set(e)} aria-pressed={e === line}>
              {e === "" ? "(empty)" : e}
            </button>
          ))}
        </div>
      )}
      <p className="figure-stats" aria-live="polite">
        {touched ? (
          <>
        {cands.length} {cands.length === 1 ? "candidate" : "candidates"}
        {h ? `; hint: ${h}` : ""}.
      </>
        ) : null}
      </p>
      <figcaption>
        Type a line, or pick one, and read what Tab offers at its end. The hint is the grey text after
        the cursor. Known commands and options are coloured, an unknown option is red. The catalog is a
        part of the registry (six commands, four knobs); the session reads all of it, and also completes
        file names, which this figure leaves out.
      </figcaption>
    </figure>
  );
}
