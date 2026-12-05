// The reference database `docs/references.toml`, the citation syntax and the formatting of an
// entry. `cargo xtask docs` checks the same file and the same syntax (`xtask-stack/src/cite.rs`).

import { readFileSync } from "node:fs";
import { parse } from "smol-toml";

export interface Reference {
  key: string;
  authors?: string[];
  title?: string;
  venue?: string;
  publisher?: string;
  edition?: string;
  volume?: string;
  pages?: string;
  year?: number;
  doi?: string;
  url?: string;
  note?: string;
  summary?: string;
  uncited?: boolean;
}

/** Reads the database: one entry per key, in file order. */
export function loadReferences(file: string): Map<string, Reference> {
  const data = parse(readFileSync(file, "utf8")) as Record<string, Omit<Reference, "key">>;
  const refs = new Map<string, Reference>();
  for (const [key, entry] of Object.entries(data)) {
    refs.set(key, { key, ...entry });
  }
  return refs;
}

/** One cited entry of a citation, with its locator (`p. 12`), if any. */
export interface CitePart {
  key: string;
  locator?: string;
}

/** A citation `[@key, locator; @key2]` in text, by its position. */
export interface Citation {
  start: number;
  end: number;
  parts: CitePart[];
}

const KEY = /^@([a-z0-9][a-z0-9-]*)(?:\s*,\s*([^;]*\S))?\s*$/;

/**
 * Finds the citations in `text`. A `[@` that does not open a valid citation is an error, so that
 * a typo never shows up on a page as plain text. `find_citations` in `xtask-stack/src/cite.rs` states
 * the same rule; both are tested on the cases of `docs/site/test/citation-cases.json`.
 */
export function findCitations(text: string): Citation[] {
  const out: Citation[] = [];
  let from = 0;
  for (;;) {
    const start = text.indexOf("[@", from);
    if (start < 0) return out;
    const end = text.indexOf("]", start);
    const inner = end < 0 ? text.slice(start + 1) : text.slice(start + 1, end);
    if (end < 0 || inner.includes("[")) {
      throw new Error(`citation not closed: ${text.slice(start, start + 40)}`);
    }
    const parts = inner.split(";").map((part) => {
      const m = KEY.exec(part.trim());
      if (!m) throw new Error(`malformed citation [${inner}]`);
      return m[2] ? { key: m[1], locator: m[2] } : { key: m[1] };
    });
    out.push({ start, end: end + 1, parts });
    from = end + 1;
  }
}

// Markdown syntax tree nodes, as far as this module builds them.
export type Phrase =
  | { type: "text"; value: string }
  | { type: "emphasis"; children: Phrase[]; data?: NodeData }
  | { type: "inlineCode"; value: string }
  | { type: "link"; url: string; title?: string | null; children: Phrase[]; data?: NodeData };
export interface NodeData {
  hName?: string;
  hProperties?: Record<string, unknown>;
}

const text = (value: string): Phrase => ({ type: "text", value });

/** The surname of a name as printed: its last word. */
function surname(name: string): string {
  const words = name.trim().split(/\s+/);
  return words[words.length - 1];
}

function authorList(authors: string[]): string {
  const etAl = authors[authors.length - 1] === "et al.";
  const names = etAl ? authors.slice(0, -1) : authors;
  if (etAl) return `${names.join(", ")} et al.`;
  if (names.length === 1) return names[0];
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

/** A short label for a tooltip: `Chu and Wong, 2008`, `Lu et al., 2015`. */
export function shortLabel(ref: Reference): string {
  const a = ref.authors ?? [];
  let who: string;
  if (a.length === 0) who = ref.title ?? ref.key;
  else if (a.length === 1) who = surname(a[0]);
  else if (a.length === 2 && a[1] !== "et al.") who = `${surname(a[0])} and ${surname(a[1])}`;
  else who = `${surname(a[0])} et al.`;
  return ref.year ? `${who}, ${ref.year}` : who;
}

/**
 * An entry as text: authors, "title", venue volume, pp. pages, edition, publisher, year, note.
 * A title without a venue (a book or a manual) is set in italics. The DOI and the URL are links.
 */
export function formatReference(ref: Reference): Phrase[] {
  const fields: Phrase[][] = [];
  if (ref.authors?.length) fields.push([text(authorList(ref.authors))]);
  if (ref.title) {
    fields.push(ref.venue ? [text(`"${ref.title}"`)] : [{ type: "emphasis", children: [text(ref.title)] }]);
  }
  if (ref.venue) {
    const venue: Phrase[] = [{ type: "emphasis", children: [text(ref.venue)] }];
    if (ref.volume) venue.push(text(` ${ref.volume}`));
    fields.push(venue);
  }
  if (ref.pages) fields.push([text(`pp. ${ref.pages}`)]);
  for (const f of [ref.edition, ref.publisher, ref.year?.toString(), ref.note]) {
    if (f) fields.push([text(f)]);
  }
  const out: Phrase[] = [];
  fields.forEach((f, i) => {
    if (i > 0) out.push(text(", "));
    out.push(...f);
  });
  out.push(text("."));
  if (ref.doi) {
    out.push(text(" doi: "), { type: "link", url: `https://doi.org/${ref.doi}`, children: [text(ref.doi)] });
  }
  if (ref.url) {
    out.push(text(" "), { type: "link", url: ref.url, children: [text(ref.url)] });
  }
  return out.flatMap(codeDollarNames);
}

/** A `$name` in the text of an entry (an internal cell of a tool) becomes a code span: the site
 *  reads `$...$` as math. */
function codeDollarNames(phrase: Phrase): Phrase[] {
  if (phrase.type === "text") {
    return phrase.value
      .split(/(\$[A-Za-z_][A-Za-z0-9_]*)/)
      .filter((part) => part !== "")
      .map((part): Phrase => (part.startsWith("$") ? { type: "inlineCode", value: part } : text(part)));
  }
  if (phrase.type === "emphasis" || phrase.type === "link") {
    return [{ ...phrase, children: phrase.children.flatMap(codeDollarNames) }];
  }
  return [phrase];
}
