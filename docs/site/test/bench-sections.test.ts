import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import {
  COMPARE_SECTIONS,
  RUNTIME_GROUPS,
  RUNTIME_SECTIONS,
  STAGE_SECTIONS,
  stageSections,
  type TocItem,
  slug,
  stepId,
  withStepEntries,
} from "../src/lib/bench-sections.ts";
import { COMPARE_GROUPS } from "../src/lib/bench-compare.ts";

const page = (name: string) => readFileSync(new URL(`../src/content/docs/benchmarks/${name}.mdx`, import.meta.url), "utf8");
const component = (name: string) => readFileSync(new URL(`../src/components/${name}`, import.meta.url), "utf8");
/** The headings of an MDX page as [level, text] and the `section` of the component after each. */
function outline(mdx: string): { level: number; text: string; sections: string[] }[] {
  const out: { level: number; text: string; sections: string[] }[] = [];
  for (const line of mdx.split("\n")) {
    const h = /^(#{2,3}) (.+)$/.exec(line);
    if (h) out.push({ level: h[1]!.length, text: h[2]!, sections: [] });
    const c = /<Bench\w+ [^>]*section="([^"]+)"/.exec(line);
    if (c) out[out.length - 1]!.sections.push(c[1]!);
  }
  return out;
}

test("the ids of the sections are the slugs of their titles, readable and stable", () => {
  assert.deepEqual(
    STAGE_SECTIONS.map((s) => s.id),
    ["status", "quality-of-results", "timing", "key-metrics", "per-step", "changes-and-the-rest"],
  );
  assert.deepEqual(
    RUNTIME_SECTIONS.map((s) => s.id),
    ["heatmap", "wall-time-against-efficiency", "table"],
  );
  for (const s of [...STAGE_SECTIONS, ...RUNTIME_SECTIONS, ...COMPARE_SECTIONS]) assert.equal(s.id, slug(s.title));
  assert.equal(slug("Wall time & efficiency (s)"), "wall-time-efficiency-s");
});

test("every stage page has the stage sections as headings, each with its component", () => {
  const stages = { "corpus-elaborate": "elaborate", "corpus-synth": "synth", "corpus-placement": "placement", "corpus-cts": "cts", "corpus-routing": "routing" };
  for (const [name, stage] of Object.entries(stages)) {
    const mdx = page(name);
    const o = outline(mdx);
    const want = stageSections(stage);
    assert.deepEqual(o.map((h) => h.text), want.map((s) => s.title), name);
    assert.deepEqual(o.map((h) => h.level), want.map((s) => s.level ?? 2), name);
    assert.deepEqual(o.map((h) => h.sections), want.map((s) => (s.headingOnly ? [] : [s.id])), name);
    assert.equal(mdx.split(`<BenchStage stage="${stage}"`).length - 1, want.filter((s) => !s.headingOnly).length, name);
  }
});

test("the comparison page has a heading for each section, in order", () => {
  const o = outline(page("flow-compare"));
  assert.deepEqual(o.map((h) => h.text), COMPARE_SECTIONS.map((s) => s.title));
  assert.deepEqual(o.map((h) => h.sections), COMPARE_SECTIONS.map((s) => [s.id]));
  // One section per part of the flow, so a new part needs a heading.
  assert.deepEqual(COMPARE_SECTIONS.filter((s) => s.group).map((s) => s.group), COMPARE_GROUPS.map((g) => g.id));
});

test("the run-time page has the two groups as h2 and the four sections as h3 under each", () => {
  const o = outline(page("run-time"));
  const expected = RUNTIME_GROUPS.flatMap((g) => [
    { level: 2, text: g.title, sections: [] as string[] },
    ...RUNTIME_SECTIONS.map((s) => ({ level: 3, text: s.title, sections: [s.id] })),
  ]);
  assert.deepEqual(o, expected);
  const mdx = page("run-time");
  for (const g of RUNTIME_GROUPS) assert.equal(mdx.split(`group="${g.id}"`).length - 1, RUNTIME_SECTIONS.length);
});

test("the overview page has a heading for each stage", () => {
  const o = outline(page("index"));
  assert.deepEqual(o.map((h) => h.text), ["Elaboration", "Synthesis", "Placement", "Clock tree", "Routing"]);
});

test("every section is drawn for every kit, in tabs that share their selection", () => {
  const tabs = component("BenchKitTabs.astro");
  assert.match(tabs, /<Tabs syncKey="bench-kit">/);
  assert.match(tabs, /entries\.map\(\(entry\) =>[\s\S]*<TabItem label=\{entry\.label\}>/);
  assert.match(tabs, /data-kit=\{entry\.kit\}/);
  assert.match(tabs, /bench-kit-name/);
  assert.match(tabs, /noscript/);
  for (const c of ["BenchStage.astro", "BenchRuntimePage.astro"]) assert.match(component(c), /<BenchKitTabs\s/, c);
});

test("the changed lists are collapsed by default and show their count", () => {
  for (const c of ["BenchTarget.astro", "BenchCompare.astro"]) {
    const src = component(c);
    assert.doesNotMatch(src, /<details[^>]*\bopen\b/, c);
  }
  assert.match(component("BenchTarget.astro"), /Changed between .*\{t\.changed\.items\.length\}/);
  assert.match(component("BenchCompare.astro"), /Changes of the flow \(\{listed\.length\}\)/);
});

test("stepId is readable and has one id per kit and step", () => {
  assert.equal(stepId("asap7", "synth"), "per-step-asap7-synth");
  assert.equal(stepId("", "Map & Legalize"), "per-step-all-map-legalize");
  assert.notEqual(stepId("asap7", "cts"), stepId("sky130", "cts"));
});

test("withStepEntries puts the steps as h3 entries under the Per step entry and leaves other pages alone", () => {
  const item = (slug: string, children: TocItem[] = []): TocItem => ({ depth: 2, slug, text: slug, children });
  const toc = [item("status"), item("per-step"), item("charts")];
  const out = withStepEntries(toc, "asap7", ["floorplan", "place"]);
  assert.deepEqual(out.map((i) => i.slug), ["status", "per-step", "charts"]);
  assert.deepEqual(out[1]!.children, [
    { depth: 3, slug: "per-step-asap7-floorplan", text: "floorplan", children: [] },
    { depth: 3, slug: "per-step-asap7-place", text: "place", children: [] },
  ]);
  assert.deepEqual(withStepEntries(toc, "asap7", []), toc);
  assert.deepEqual(withStepEntries([item("status")], "asap7", ["x"]), [item("status")]);
});
