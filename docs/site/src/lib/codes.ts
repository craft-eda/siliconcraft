// The diagnostic code table that `cargo xtask docs` writes (`docs/site/generated/codes.json`),
// the rule that finds a code in text and the link to a code's entry on the codes page.
// `xtask-stack/src/codelinks.rs` states the same rule; both are tested on the cases of
// `docs/site/test/code-cases.json`.

import { readFileSync } from "node:fs";

export interface CodeEntry {
  summary: string;
  severity: string;
}

export interface CodeTable {
  /** The letter prefixes of the registered codes. */
  prefixes: string[];
  codes: Record<string, CodeEntry>;
}

/** Reads the table. It is generated, so a missing file means the pages were not generated. */
export function loadCodes(file: string): CodeTable {
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch {
    throw new Error(`${file} is missing: run \`cargo xtask docs\` first`);
  }
  return JSON.parse(text) as CodeTable;
}

/** A code named in a text, by its position. */
export interface CodeMention {
  start: number;
  end: number;
  code: string;
}

const WORD = /[A-Za-z0-9_]+/g;
const SHAPE = /^([A-Z]{2,4})[0-9]{4}$/;

/**
 * The codes named in `text`: each word (a maximal run of ASCII letters, digits and `_`) of two to
 * four capital letters and four digits whose letters are a registered prefix.
 */
export function findCodes(text: string, prefixes: ReadonlySet<string>): CodeMention[] {
  const out: CodeMention[] = [];
  for (const m of text.matchAll(WORD)) {
    const shape = SHAPE.exec(m[0]);
    if (shape && prefixes.has(shape[1])) {
      out.push({ start: m.index, end: m.index + m[0].length, code: m[0] });
    }
  }
  return out;
}

/** The code that a code span names: only a span that is exactly one code. */
export function codeOfSpan(value: string, prefixes: ReadonlySet<string>): string | undefined {
  const found = findCodes(value, prefixes);
  return found.length === 1 && found[0].start === 0 && found[0].end === value.length ? found[0].code : undefined;
}

/** The URL of a code's entry on the codes page. */
export function codeUrl(code: string): string {
  return `/reference/codes/#${code}`;
}

/** The tooltip of a code link: `TIM0201: summary (error)`. */
export function codeTitle(code: string, entry: CodeEntry): string {
  return `${code}: ${entry.summary} (${entry.severity})`;
}
