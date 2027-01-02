import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { markdownToHtml } from "satteri";
import {
  type CapabilityData,
  type Row,
  type Section,
  type Status,
  chapterPages,
  loadCapabilities,
  noteHtml,
  pageKey,
  rollup,
  sectionStatus,
  sectionsOf,
  slugify,
  statusOf,
} from "../src/lib/guide-capabilities.ts";
import { ROOT_TITLE, frontMatter, guideSidebar, readGuide } from "../src/lib/guide-tree.ts";
import { guidePageOf, guidePillPlugin } from "../src/plugins/guide-pills.ts";

const row = (name: string, status: Status, extra: Partial<Row> = {}): Row => ({
  name,
  need: `${name} need`,
  status,
  note: null,
  own: false,
  ...extra,
});

const sec = (id: string, level: 2 | 3, ...statuses: Status[]): Section => ({
  id,
  level,
  title: id.toUpperCase(),
  rows: statuses.map((s, i) => row(`${id}${i}`, s)),
});

const data: CapabilityData = {
  pages: [
    { page: "start", title: "Start", description: "d", sections: [] },
    {
      page: "one/a",
      title: "A",
      description: "da",
      sections: [sec("x", 2, "planned", "done"), sec("y", 3, "missing")],
    },
    { page: "one/b", title: "B", description: "db", sections: [] },
    { page: "two/c", title: "C", description: "dc", sections: [sec("z", 2, "done")] },
  ],
};

test("pageKey takes the page from a URL or a route id", () => {
  assert.equal(pageKey("/guide/synthesis/mapping/"), "synthesis/mapping");
  assert.equal(pageKey("guide/concepts"), "concepts");
  assert.equal(pageKey("/guide/working/gui"), "working/gui");
});

test("a page with no sections, or not in the data, has none", () => {
  assert.deepEqual(sectionsOf(data, "one/b"), []);
  assert.deepEqual(sectionsOf(data, "nope/page"), []);
  assert.deepEqual(
    sectionsOf(data, "one/a").map((s) => s.id),
    ["x", "y"],
  );
});

test("the pages of a chapter keep their order and leave out other chapters", () => {
  assert.deepEqual(
    chapterPages(data, "one").map((p) => p.page),
    ["one/a", "one/b"],
  );
  assert.deepEqual(chapterPages(data, "on"), [], "a chapter name matches whole");
});

test("the roll-up of rows gives each of the four outcomes", () => {
  assert.equal(rollup(["done", "done"]), "done");
  // Some done or in progress, not all done: in progress, whatever the rest is.
  assert.equal(rollup(["done", "planned"]), "in-progress");
  assert.equal(rollup(["done", "missing"]), "in-progress");
  assert.equal(rollup(["in-progress"]), "in-progress");
  assert.equal(rollup(["planned", "in-progress", "missing"]), "in-progress");
  // None started: planned when one is planned, else missing.
  assert.equal(rollup(["planned", "planned"]), "planned");
  assert.equal(rollup(["missing", "planned"]), "planned");
  assert.equal(rollup(["missing", "missing"]), "missing");
  // No rows, no pill.
  assert.equal(rollup([]), null);
});

test("an H2 rolls up the rows of its H3, an H3 only its own, and no rows is no pill", () => {
  const sections = [
    sec("a", 2, "done"),
    sec("a1", 3, "planned"),
    sec("a2", 3),
    sec("b", 2),
    sec("b1", 3, "missing"),
    sec("c", 2),
    sec("c1", 3),
    sec("d", 2, "planned"),
  ];
  const at = (id: string) => statusOf(sections, id);
  assert.equal(at("a"), "in-progress", "own done and an H3 planned");
  assert.equal(at("a1"), "planned", "an H3 does not take the rows of the H2 or its siblings");
  assert.equal(at("a2"), null, "an H3 without rows");
  assert.equal(at("b"), "missing", "an H2 without rows of its own takes the H3 rows");
  assert.equal(at("b1"), "missing");
  assert.equal(at("c"), null, "an H2 and its H3 without rows");
  assert.equal(at("d"), "planned", "the H3 of an earlier H2 are not counted");
  assert.equal(at("nope"), null);
  assert.equal(sectionStatus(sections, 99), null);
});

test("slugify gives the ids of github-slugger", () => {
  // The same table as the Rust test `heading_ids_follow_the_slug_rule_of_the_site`.
  const titles = [
    "Registers",
    "Registers",
    "Registers",
    "Don't care: a (small) [test]",
    "A & B, or C/D?",
    "Code and Under_score 3D",
    "Registers-1",
    "C++ 1.0",
    "x - y",
    "\u00dcber caf\u00e9",
    "Tie cell insertion",
  ];
  const mine = new Map<string, number>();
  const got = titles.map((t) => slugify(t, mine));
  // The real slugger, as Astro uses it, found from the package of astro.
  const Slugger = createRequire(import.meta.resolve("astro/package.json"))("github-slugger") as {
    default?: new () => { slug(t: string): string };
  } & (new () => { slug(t: string): string });
  const real = new (Slugger.default ?? Slugger)();
  assert.deepEqual(
    got,
    titles.map((t) => real.slug(t)),
  );
  assert.deepEqual(got.slice(0, 3), ["registers", "registers-1", "registers-2"]);
  assert.equal(got[3], "dont-care-a-small-test");
  assert.equal(got[4], "a--b-or-cd");
  assert.equal(got[6], "registers-1-1");
});

test("a note is escaped and its code spans become code elements", () => {
  assert.equal(noteHtml(null), "");
  assert.equal(noteHtml("a `b<c>` & d"), "a <code>b&lt;c&gt;</code> &amp; d");
  assert.equal(noteHtml("open `tick <x>"), "open `tick &lt;x&gt;");
  assert.equal(noteHtml("`a` and `b`"), "<code>a</code> and <code>b</code>");
});

const pageData: CapabilityData = {
  pages: [
    {
      page: "ch/pg",
      title: "Pg",
      description: "d",
      sections: [
        sec("registers", 2),
        sec("inner", 3, "planned"),
        sec("done-one", 2, "done"),
        sec("plain", 2),
      ],
    },
  ],
};
const guideFile = (page: string, ext = "mdx") => new URL(`file:///repo/docs/site/src/content/docs/guide/${page}.${ext}`);
const render = async (md: string, file = guideFile("ch/pg"), errors: string[] = []) =>
  markdownToHtml(md, { mdastPlugins: [guidePillPlugin(() => pageData, errors)], fileURL: file }).html;
/** The text of every heading of the HTML, tags removed: what the table of contents shows. */
const headingTexts = (html: string) =>
  [...html.matchAll(/<h([1-6])[^>]*>(.*?)<\/h\1>/g)].map((m) => m[2].replace(/<[^>]*>/g, ""));

test("a heading with rows gets one pill, the heading text stays the plain name", async () => {
  const html = await render("# Pg\n\n## Registers\n\n### Inner\n\n## Done one\n\n## Plain\n");
  assert.equal((html.match(/guide-heading-pill/g) ?? []).length, 3, html);
  assert.match(html, /<h2>Registers<span class="cap-pill cap-planned guide-heading-pill" data-level="planned" data-label="planned"><\/span><\/h2>/);
  assert.match(html, /<h3>Inner<span class="cap-pill cap-planned guide-heading-pill"/);
  assert.match(html, /<h2>Done one<span class="cap-pill cap-done guide-heading-pill" data-level="done" data-label="done"><\/span><\/h2>/);
  assert.match(html, /<h2>Plain<\/h2>/, "no rows, no pill");
  // The text of the headings, which is what the table of contents and the anchors carry.
  assert.deepEqual(headingTexts(html), ["Pg", "Registers", "Inner", "Done one", "Plain"]);
});

test("the pill is empty: the word comes from the attribute, in plain HTML without script", async () => {
  const html = await render("## Registers\n");
  assert.match(html, /<span [^>]*data-label="planned"><\/span>/);
  assert.doesNotMatch(html, /<script/);
});

test("pages outside the guide, chapter indexes and other extensions are handled", async () => {
  assert.equal(guidePageOf("/r/docs/site/src/content/docs/guide/ch/pg.mdx"), "ch/pg");
  assert.equal(guidePageOf("/r/docs/site/src/content/docs/design/x.md"), null);
  assert.equal(guidePageOf(undefined), null);
  const other = await render("## Registers\n", new URL("file:///repo/docs/site/src/content/docs/design/x.md"));
  assert.doesNotMatch(other, /cap-pill/, "a page outside the guide has no pills");
  const index = await render("## Anything\n", guideFile("ch/index"));
  assert.doesNotMatch(index, /cap-pill/, "a page that is not in the data has no pills");
  const md = await render("## Registers\n", guideFile("ch/pg", "md"));
  assert.match(md, /cap-planned/);
});

test("a heading that is not in the data fails the build and says which", async () => {
  const errors: string[] = [];
  await assert.rejects(render("## Registers\n\n## Brand new\n", guideFile("ch/pg"), errors), /"Brand new" \(#brand-new\) is not in generated\/capabilities\.json/);
  assert.equal(errors.length, 1);
  assert.match(errors[0], /ch\/pg\.mdx/);
});

test("a repeated heading takes the id with its number, as the site does", async () => {
  const withRepeat: CapabilityData = {
    pages: [{ page: "ch/pg", title: "Pg", description: "d", sections: [sec("registers", 2, "done"), sec("registers-1", 3, "planned")] }],
  };
  const { html } = markdownToHtml("## Registers\n\n### Registers\n", {
    mdastPlugins: [guidePillPlugin(() => withRepeat)],
    fileURL: guideFile("ch/pg"),
  });
  // The H3 is #registers-1, so it has its own rows (planned); the H2 adds them to its done row.
  assert.match(html, /<h2>Registers<span class="cap-pill cap-in-progress/);
  assert.match(html, /<h3>Registers<span class="cap-pill cap-planned/);
});

test("front matter gives the title and the order", () => {
  const text = '---\ntitle: "Quoted: title"\ndescription: d\nsidebar:\n  order: 7\n---\nbody\n';
  assert.deepEqual(frontMatter(text, "x"), { title: "Quoted: title", order: 7 });
  assert.throws(() => frontMatter("---\ntitle: T\n---\n", "p.mdx"), /p\.mdx: no sidebar\.order/);
  assert.throws(() => frontMatter("---\nsidebar:\n  order: 1\n---\n", "p.mdx"), /p\.mdx: no title/);
  assert.throws(() => frontMatter("title: T\n", "p.mdx"), /p\.mdx: no front matter/);
});

const fixtures: string[] = [];
after(() => {
  for (const dir of fixtures) rmSync(dir, { recursive: true, force: true });
});

function fixture(): string {
  const dir = mkdtempSync(join(tmpdir(), "guide-"));
  fixtures.push(dir);
  const w = (rel: string, title: string, order: number) => {
    const file = join(dir, rel);
    mkdirSync(join(file, ".."), { recursive: true });
    writeFileSync(file, `---\ntitle: ${title}\nsidebar:\n  order: ${order}\n---\n\nbody\n`);
  };
  w("zeta.md", "Zeta", 2);
  w("alpha.mdx", "Alpha", 1);
  w("b/index.mdx", "Chapter B", 4);
  w("b/two.mdx", "Two", 2);
  w("b/one.mdx", "One", 1);
  w("a/index.mdx", "Chapter A", 3);
  w("a/only.mdx", "Only", 1);
  return dir;
}

test("the guide is the root pages, then the chapters by the order of their index", () => {
  const g = readGuide(fixture());
  assert.deepEqual(
    g.map((c) => [c.title, c.pages.map((p) => p.path)]),
    [
      [ROOT_TITLE, ["alpha", "zeta"]],
      ["Chapter A", ["a/only"]],
      ["Chapter B", ["b/one", "b/two"]],
    ],
  );
});

test("a chapter folder without an index is an error", () => {
  const dir = fixture();
  mkdirSync(join(dir, "c"));
  assert.throws(() => readGuide(dir), /a chapter folder needs an index\.mdx/);
});

test("the sidebar labels a chapter with the title of its index", () => {
  assert.deepEqual(guideSidebar(fixture()), [
    "guide/alpha",
    "guide/zeta",
    { label: "Chapter A", collapsed: true, items: [{ slug: "guide/a", label: "Overview" }, "guide/a/only"] },
    {
      label: "Chapter B",
      collapsed: true,
      items: [{ slug: "guide/b", label: "Overview" }, "guide/b/one", "guide/b/two"],
    },
  ]);
});

const guideDir = join(process.cwd(), "src", "content", "docs", "guide");

/** The titles in the index of each chapter folder, in the order of the folders by their index. */
function indexTitles(): string[] {
  return readdirSync(guideDir, { withFileTypes: true })
    .filter((e) => e.isDirectory())
    .map((e) => frontMatter(readFileSync(join(guideDir, e.name, "index.mdx"), "utf8"), e.name))
    .sort((a, b) => a.order - b.order)
    .map((h) => h.title);
}

test("the sidebar chapters carry the titles of the index pages", () => {
  const groups = guideSidebar(guideDir).filter((i): i is { label: string } => typeof i === "object");
  assert.deepEqual(
    groups.map((g) => g.label),
    indexTitles(),
  );
});

test("the generated capabilities page has the chapter titles of the index pages", () => {
  const file = join(process.cwd(), "src", "content", "docs", "overview", "capabilities.md");
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch {
    throw new Error(`${file} is missing: run \`cargo xtask docs\` first`);
  }
  const headings = text
    .split("\n")
    .filter((l) => l.startsWith("## "))
    .map((l) => l.slice(3));
  // A chapter whose pages have no row has no section.
  // The developer tooling rows (field `docs`) close the page, after the chapters.
  const expected = [ROOT_TITLE, ...indexTitles(), "Developer tooling"];
  assert.deepEqual(
    headings,
    expected.filter((t) => headings.includes(t)),
    "the headings are chapter titles in chapter order",
  );
  assert.ok(headings.length > 0);
});

/** The H2 and H3 headings of an MDX page and the `GuideSection` ids, in order, outside code blocks. */
function outline(text: string): { level: number; title: string; id: string; section: string | null }[] {
  const lines = text.split("\n");
  const end = lines.indexOf("---", 1);
  const seen = new Map<string, number>();
  const out: { level: number; title: string; id: string; section: string | null }[] = [];
  let fence = false;
  for (const line of lines.slice(end + 1)) {
    if (/^```/.test(line)) fence = !fence;
    if (fence) continue;
    const h = /^(#{1,6}) (.*)$/.exec(line);
    if (h) {
      const title = h[2].replace(/`/g, "");
      const id = slugify(title, seen);
      if (h[1].length === 2 || h[1].length === 3) out.push({ level: h[1].length, title, id, section: null });
      continue;
    }
    const g = /^<GuideSection id="([^"]*)"(?: written)?>$/.exec(line);
    if (g) {
      const last = out[out.length - 1];
      if (last) last.section = g[1];
      else throw new Error(`a GuideSection before any heading: ${g[1]}`);
    }
  }
  return out;
}

/** Pages that had text before the outline, with more headings than an outline page. */
const WRITTEN = ["getting-started", "install", "concepts"];

function guideFiles(): { path: string; file: string; chapter: string }[] {
  const out: { path: string; file: string; chapter: string }[] = [];
  for (const chapter of readGuide(guideDir)) {
    for (const p of chapter.pages) {
      const dir = join(guideDir, chapter.dir);
      const file = readdirSync(dir).find((f) => f.replace(/\.mdx?$/, "") === p.path.split("/").pop());
      out.push({ path: p.path, file: join(dir, file ?? ""), chapter: chapter.dir });
    }
  }
  return out;
}

test("every guide page is an outline: 3 to 8 topics, each heading followed by its section", () => {
  const bad: string[] = [];
  for (const { path, file } of guideFiles()) {
    const text = readFileSync(file, "utf8");
    if (!text.includes('import GuideSection from "')) bad.push(`${path}: no GuideSection import`);
    const heads = outline(text);
    const h2 = heads.filter((h) => h.level === 2).length;
    if (h2 < 3 || h2 > 8) bad.push(`${path}: ${h2} H2 headings`);
    for (const h of heads) {
      // The text pages keep their own prose under the headings they had.
      if (h.section === null && !WRITTEN.includes(path)) bad.push(`${path}: "${h.title}" has no GuideSection`);
      if (h.section !== null && h.section !== h.id) bad.push(`${path}: "${h.title}" is #${h.id} but its section says ${h.section}`);
    }
  }
  assert.deepEqual(bad, []);
});

test("every heading with capabilities has a GuideSection, and every heading is in the generated data", () => {
  const data = loadCapabilities();
  const bad: string[] = [];
  for (const { path, file } of guideFiles()) {
    const sections = sectionsOf(data, path);
    const heads = outline(readFileSync(file, "utf8"));
    // The ids the Rust check computed are the ids of the page.
    assert.deepEqual(
      sections.map((s) => [s.level, s.id, s.title]),
      heads.map((h) => [h.level, h.id, h.title]),
      `${path}: the headings differ from generated/capabilities.json; run cargo xtask docs`,
    );
    for (const s of sections) {
      const h = heads.find((x) => x.id === s.id);
      if (s.rows.length > 0 && h?.section !== s.id) bad.push(`${path}#${s.id} has rows and no GuideSection`);
    }
  }
  assert.deepEqual(bad, []);
});

test("the generated data lists every guide page with its description", () => {
  const data = loadCapabilities();
  assert.deepEqual(
    data.pages.map((p) => p.page),
    guideFiles().map((f) => f.path),
  );
  for (const p of data.pages) assert.ok(p.description.length > 0, p.page);
});

test("every chapter index lists its pages", () => {
  const missing: string[] = [];
  for (const chapter of readGuide(guideDir)) {
    if (!chapter.dir) continue;
    const index = readFileSync(join(guideDir, chapter.dir, "index.mdx"), "utf8");
    if (!index.includes("<GuideChapter />") || !index.includes('import GuideChapter from "')) missing.push(`${chapter.dir}/index`);
  }
  assert.deepEqual(missing, []);
});
