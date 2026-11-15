// What works today, per guide page: the rows of `docs/capabilities.toml` that name the page, as
// `cargo xtask docs` writes them to `generated/capabilities.json`. Pure functions of that data;
// nothing here reads a clock. The components `GuideCapabilities` and `GuideChapter` render them.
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

export interface PageRows {
  /** The path under `guide/`: `synthesis/mapping`. */
  page: string;
  title: string;
  /** In file order. */
  rows: Row[];
}

export interface CapabilityData {
  /** Every guide page, in chapter and page order. */
  pages: PageRows[];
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

/** The rows of a page; none when the page is not in the data. */
export function rowsOf(data: CapabilityData, page: string): Row[] {
  return data.pages.find((p) => p.page === page)?.rows ?? [];
}

/** The rows with the statuses in the order done, in progress, planned, missing; file order inside one. */
export function byStatus(rows: Row[]): Row[] {
  return STATUSES.flatMap((s) => rows.filter((r) => r.status === s.key));
}

/** The statuses that have a row, with their number. */
export function statusCounts(rows: Row[]): { key: Status; label: string; n: number }[] {
  return STATUSES.map((s) => ({ ...s, n: rows.filter((r) => r.status === s.key).length })).filter((s) => s.n > 0);
}

/** The pages of a chapter with their rows, in page order. */
export function chapterPages(data: CapabilityData, chapter: string): PageRows[] {
  return data.pages.filter((p) => p.page.startsWith(`${chapter}/`));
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
