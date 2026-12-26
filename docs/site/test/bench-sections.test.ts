import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { benchPageOf, benchSectionsPlugin, noteOf } from "../src/plugins/bench-sections.ts";
import {
  RUNTIME_SECTIONS,
  STAGE_SECTIONS,
  type TocItem,
  stageSections,
  slug,
  stepId,
  withStepEntries,
} from "../src/lib/bench-sections.ts";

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
  for (const s of [...STAGE_SECTIONS, ...RUNTIME_SECTIONS]) assert.equal(s.id, slug(s.title));
  assert.equal(slug("Wall time & efficiency (s)"), "wall-time-efficiency-s");
});

test("every stage page has the stage sections as headings, each with its component", () => {
  const stages = {
    "corpus-elaborate": "elaborate",
    "corpus-synth": "synth",
    "corpus-placement": "placement",
    "corpus-cts": "cts",
    "corpus-routing": "routing",
  };
  for (const [name, stage] of Object.entries(stages)) {
    const mdx = page(name);
    const o = outline(mdx);
    // Elaboration and synthesis print no slack, so they have no Timing section.
    const want = stageSections(stage);
    assert.equal(want.some((s) => s.id === "timing"), !["elaborate", "synth"].includes(stage), name);
    assert.deepEqual(o.map((h) => h.text), want.map((s) => s.title), name);
    assert.deepEqual(o.map((h) => h.level), want.map((s) => s.level ?? 2), name);
    assert.deepEqual(o.map((h) => h.sections), want.map((s) => (s.headingOnly ? [] : [s.id])), name);
    assert.equal(mdx.split(`<BenchStage stage="${stage}"`).length - 1, want.filter((s) => !s.headingOnly).length, name);
  }
});

test("the run-time page has the sections as h2, each with its component", () => {
  const o = outline(page("run-time"));
  const expected = RUNTIME_SECTIONS.map((s) => ({ level: 2, text: s.title, sections: [s.id] }));
  assert.deepEqual(o, expected);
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
  for (const c of ["BenchTarget.astro"]) {
    const src = component(c);
    assert.doesNotMatch(src, /<details[^>]*\bopen\b/, c);
  }
  assert.match(component("BenchTarget.astro"), /Changed between .*\{t\.changed\.items\.length\}/);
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

test("the result pages fold every h2 into a details and leave the method pages open", () => {
  assert.equal(benchPageOf("/x/src/content/docs/benchmarks/corpus-cts.mdx"), "corpus-cts");
  assert.equal(benchPageOf("/x/src/content/docs/benchmarks/run-time.mdx"), "run-time");
  assert.equal(benchPageOf("/x/src/content/docs/benchmarks/corpus-method.md"), null);
  assert.equal(benchPageOf("/x/src/content/docs/benchmarks/index.mdx"), null);
  assert.equal(benchPageOf("/x/src/content/docs/guide/a.md"), null);
  assert.equal(benchPageOf(undefined), null);
  const plugin = benchSectionsPlugin((page, id) => (id === "status" ? `note of ${page} <b>` : undefined));
  assert.equal(plugin({ fileURL: new URL("file:///x/src/content/docs/benchmarks/corpus-method.md") }), null);
  const h = (text: string) => ({ type: "heading", depth: 2, text });
  const para = { type: "paragraph" };
  const [status, per, rest] = [h("Status"), h("Per step"), h("Changes and the rest")];
  const root = { type: "root", children: [para, status, para, per, para, rest, para] };
  const calls: [string, unknown, unknown][] = [];
  const ctx = {
    replaceNode: (n: unknown, r: unknown) => calls.push(["replace", n, r]),
    insertAfter: (n: unknown, r: unknown) => calls.push(["after", n, r]),
    textContent: (n: { text: string }) => n.text,
  };
  const p = plugin({ fileURL: new URL("file:///x/src/content/docs/benchmarks/corpus-cts.mdx") });
  p!.after(root, ctx as never);
  const values = (r: unknown) => (r as { type: string; value?: string }[]).map((x) => (x.type === "html" ? x.value : "<heading>"));
  // The first section opens before its heading; the note is escaped and in the summary.
  assert.deepEqual(values(calls[0]![2]), [
    '<details class="bench-section"><summary>',
    "<heading>",
    '<span class="bench-section-note">note of corpus-cts &lt;b&gt;</span></summary>',
  ]);
  // The next sections close the one before and have no note.
  assert.deepEqual(values(calls[1]![2]), ["</details>", '<details class="bench-section"><summary>', "<heading>", "</summary>"]);
  assert.equal(values(calls[2]![2])[0], "</details>");
  // The last section ends with the page, and the intro before the first h2 stays outside.
  assert.deepEqual(calls[3], ["after", para, { type: "html", value: "</details>" }]);
  assert.equal(calls.length, 4);
  // A page with no h2 is left as it is.
  const none: unknown[] = [];
  p!.after({ type: "root", children: [para] }, { ...ctx, insertAfter: (...a: unknown[]) => none.push(a) } as never);
  assert.deepEqual(none, []);
});

test("the Status summary names the stage page and the others have none", () => {
  const seen: string[] = [];
  const note = (s: { id: string }) => (seen.push(s.id), "3 ok");
  assert.equal(noteOf("corpus-synth", "status", note), "3 ok");
  assert.deepEqual(seen, ["synth"]);
  assert.equal(noteOf("corpus-synth", "per-step", note), undefined);
  assert.equal(noteOf("run-time", "status", note), undefined);
});
