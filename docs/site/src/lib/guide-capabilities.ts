// What works today, per guide page and per section: the rows of `docs/capabilities.toml` that name
// the section (`page#heading-id`), as `cargo xtask docs` writes them to `generated/capabilities.json`.
// Pure functions of that data; nothing here reads a clock. The component `GuideSection`, the
// component `GuideChapter` and the plugin `guide-pills` render them.
import { readFileSync } from "node:fs";
import { join } from "node:path";

export type Status = "done" | "in-progress" | "planned" | "missing";

/** The statuses in the order of the page, with the word shown. */
export const STATUSES: { key: Status; label: string }[] = [
  { key: "done", label: "done" },
  { key: "in-progress", label: "in progress" },
  { key: "planned", label: "planned" },
  { key: "missing", label: "missing" },
];

export interface Row {
  name: string;
  need: string;
  status: Status;
  note: string | null;
  own: boolean;
}

/** An H2 or H3 of a guide page with the rows that name it. */
export interface Section {
  /** The anchor Starlight gives the heading. */
  id: string;
  level: 2 | 3;
  title: string;
  /** In file order. */
  rows: Row[];
}

export interface PageData {
  /** The path under `guide/`: `synthesis/mapping`. */
  page: string;
  title: string;
  description: string;
  /** In the order of the page. */
  sections: Section[];
}

export interface CapabilityData {
  /** Every guide page, in chapter and page order. */
  pages: PageData[];
}

/** Reads the data. It is generated, so a missing file means the pages were not generated. */
export function loadCapabilities(): CapabilityData {
  const file = join(process.cwd(), "generated", "capabilities.json");
  try {
    return JSON.parse(readFileSync(file, "utf8")) as CapabilityData;
  } catch {
    throw new Error(`${file} is missing or unreadable: run \`cargo xtask docs\` first`);
  }
}

/** `/guide/synthesis/mapping/` or `guide/synthesis/mapping` as `synthesis/mapping`. */
export function pageKey(route: string): string {
  return route.replace(/^\/+/, "").replace(/^guide\//, "").replace(/\/+$/, "");
}

/** The sections of a page; none when the page is not in the data. */
export function sectionsOf(data: CapabilityData, page: string): Section[] {
  return data.pages.find((p) => p.page === page)?.sections ?? [];
}

/**
 * The status shown for a set of rows, or `null` when there is none:
 * done when every row is done; in progress when some row is done or in progress but not all are
 * done; planned when none is started and one is planned; missing otherwise.
 */
export function rollup(statuses: Status[]): Status | null {
  if (statuses.length === 0) return null;
  if (statuses.every((s) => s === "done")) return "done";
  if (statuses.some((s) => s === "done" || s === "in-progress")) return "in-progress";
  if (statuses.some((s) => s === "planned")) return "planned";
  return "missing";
}

/**
 * The status of the heading at `index`: its own rows, and for an H2 the rows of the H3 sections
 * that follow it up to the next H2.
 */
export function sectionStatus(sections: Section[], index: number): Status | null {
  const head = sections[index];
  if (!head) return null;
  const rows = [...head.rows];
  if (head.level === 2) {
    for (const s of sections.slice(index + 1)) {
      if (s.level === 2) break;
      rows.push(...s.rows);
    }
  }
  return rollup(rows.map((r) => r.status));
}

/** The status of the section with the id, or `null` for no rows or no such section. */
export function statusOf(sections: Section[], id: string): Status | null {
  return sectionStatus(
    sections,
    sections.findIndex((s) => s.id === id),
  );
}

/** The word shown for a status. */
export function labelOf(status: Status): string {
  return STATUSES.find((s) => s.key === status)?.label ?? status;
}

/** The pages of a chapter, in page order. */
export function chapterPages(data: CapabilityData, chapter: string): PageData[] {
  return data.pages.filter((p) => p.page.startsWith(`${chapter}/`));
}

/**
 * The slug of `github-slugger`, the slugger of Astro and so of Starlight: lower case, every
 * character that is not a letter, a digit, `_`, `-` or a space removed, each space a `-`; a repeat
 * gets `-1`, `-2` and so on. `seen` holds the count of the page and is shared by all its headings.
 * A test compares it with the real slugger. Non-ASCII marks and symbols that the slugger keeps are
 * dropped here; guide headings are ASCII.
 */
export function slugify(text: string, seen: Map<string, number>): string {
  const base = [...text.toLowerCase()]
    .filter((c) => /[\p{L}\p{N}_ -]/u.test(c))
    .join("")
    .replace(/ /g, "-");
  let id = base;
  while (seen.has(id)) {
    const n = (seen.get(base) ?? 0) + 1;
    seen.set(base, n);
    id = `${base}-${n}`;
  }
  seen.set(id, 0);
  return id;
}

const escapeHtml = (s: string): string => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

/** A note as HTML: the text is escaped and each pair of backticks makes a `code` element. */
export function noteHtml(note: string | null): string {
  if (!note) return "";
  const parts = note.split("`");
  return parts
    .map((part, i) => {
      if (i % 2 === 0) return escapeHtml(part);
      // The last part of an odd count has no closing backtick: keep it as text.
      return i === parts.length - 1 ? `\`${escapeHtml(part)}` : `<code>${escapeHtml(part)}</code>`;
    })
    .join("");
}
