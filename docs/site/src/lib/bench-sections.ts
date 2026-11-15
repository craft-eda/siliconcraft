// The sections of the benchmark result pages. The MDX of a page holds the headings (so Starlight's
// "On this page" list has them); under each heading a component renders that section for every kit
// in tabs. The ids are the slugs of the titles, so they are stable and readable.
import { COMPARE_GROUPS } from "./bench-compare.ts";

export interface Section {
  id: string;
  title: string;
  /** The heading level; 2 when absent. */
  level?: 3;
  /** A heading with no component of its own: its sections are the h3 under it. */
  headingOnly?: true;
}

/** The id Starlight gives a heading: lower case, runs of other characters as one dash. */
export const slug = (title: string): string =>
  title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");

const section = (title: string): Section => ({ id: slug(title), title });

/** The sections of a flow stage page, in page order. Quality of results is a heading over the
 *  timing of the stage and its key metrics. */
export const STAGE_SECTIONS: Section[] = [
  section("Status"),
  { ...section("Quality of results"), headingOnly: true },
  { ...section("Timing"), level: 3 },
  { ...section("Key metrics"), level: 3 },
  section("Per step"),
  section("Changes and the rest"),
];

/** The sections of the page of one stage: elaboration has no timing. */
export const stageSections = (stage: string): Section[] =>
  STAGE_SECTIONS.filter((s) => s.id !== "timing" || stage !== "elaborate");

/** The sections of the comparison page: status, one per part of the flow, the cost, the rest. */
export const COMPARE_SECTIONS: (Section & { group?: string })[] = [
  section("Status"),
  ...COMPARE_GROUPS.map((g) => ({ ...section(g.title), group: g.id })),
  section("Cost per stage"),
  section("Changes and the rest"),
];

/** The two groups of the run-time page and the sections under each. */
export const RUNTIME_GROUPS = [
  { id: "pnr", title: "Place and route", target: "sc-pnr" },
  { id: "synth", title: "Synthesis", target: "sc-synth" },
] as const;
export const RUNTIME_SECTIONS: Section[] = ["Heatmap", "Wall time against efficiency", "Table"].map(section);

/** The id of the `details` of one step of a stage page in the tab of one kit. */
export const stepId = (kit: string, step: string): string => `per-step-${kit === "" ? "all" : slug(kit)}-${slug(step)}`;

export interface TocItem {
  depth: number;
  slug: string;
  text: string;
  children: TocItem[];
}

/** The table of contents with the steps of the page as h3 entries under the "Per step" entry. A
 *  page without that entry, or without steps, is returned as it is. */
export function withStepEntries(items: TocItem[], kit: string, steps: string[]): TocItem[] {
  return items.map((item) =>
    item.slug === "per-step" && steps.length > 0
      ? {
          ...item,
          children: steps.map((step) => ({ depth: 3, slug: stepId(kit, step), text: step, children: [] })),
        }
      : item,
  );
}
