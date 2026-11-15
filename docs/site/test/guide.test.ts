import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import {
  type CapabilityData,
  type Row,
  byStatus,
  chapterPages,
  noteHtml,
  pageKey,
  rowsOf,
  statusCounts,
} from "../src/lib/guide-capabilities.ts";
import { ROOT_TITLE, frontMatter, guideSidebar, readGuide } from "../src/lib/guide-tree.ts";

const row = (name: string, status: Row["status"], extra: Partial<Row> = {}): Row => ({
  name,
  need: `${name} need`,
  status,
  note: null,
  own: false,
  ...extra,
});

const data: CapabilityData = {
  pages: [
    { page: "start", title: "Start", rows: [] },
    {
      page: "one/a",
      title: "A",
      rows: [row("p", "planned"), row("d1", "done"), row("m", "missing"), row("w", "in-progress"), row("d2", "done")],
    },
    { page: "one/b", title: "B", rows: [] },
    { page: "two/c", title: "C", rows: [row("x", "done")] },
  ],
};

test("pageKey takes the page from a URL or a route id", () => {
  assert.equal(pageKey("/guide/synthesis/mapping/"), "synthesis/mapping");
  assert.equal(pageKey("guide/concepts"), "concepts");
  assert.equal(pageKey("/guide/working/gui"), "working/gui");
});

test("rows come by status, done first, in file order inside a status", () => {
  const rows = byStatus(rowsOf(data, "one/a"));
  assert.deepEqual(
    rows.map((r) => r.name),
    ["d1", "d2", "w", "p", "m"],
  );
  assert.deepEqual(
    statusCounts(rows).map((c) => [c.key, c.label, c.n]),
    [
      ["done", "done", 2],
      ["in-progress", "in progress", 1],
      ["planned", "planned", 1],
      ["missing", "missing", 1],
    ],
  );
});

test("a page with no rows, or not in the data, has none", () => {
  assert.deepEqual(rowsOf(data, "one/b"), []);
  assert.deepEqual(rowsOf(data, "nope/page"), []);
  assert.deepEqual(byStatus([]), []);
  assert.deepEqual(statusCounts([]), []);
});

test("the pages of a chapter keep their order and leave out other chapters", () => {
  assert.deepEqual(
    chapterPages(data, "one").map((p) => p.page),
    ["one/a", "one/b"],
  );
  assert.deepEqual(chapterPages(data, "on"), [], "a chapter name matches whole");
});

test("a note is escaped and its code spans become code elements", () => {
  assert.equal(noteHtml(null), "");
  assert.equal(noteHtml("a `b<c>` & d"), "a <code>b&lt;c&gt;</code> &amp; d");
  assert.equal(noteHtml("open `tick <x>"), "open `tick &lt;x&gt;");
  assert.equal(noteHtml("`a` and `b`"), "<code>a</code> and <code>b</code>");
});

test("front matter gives the title and the order", () => {
  const text = '---\ntitle: "Quoted: title"\ndescription: d\nsidebar:\n  order: 7\n---\nbody\n';
  assert.deepEqual(frontMatter(text, "x"), { title: "Quoted: title", order: 7 });
  assert.throws(() => frontMatter("---\ntitle: T\n---\n", "p.mdx"), /p\.mdx: no sidebar\.order/);
  assert.throws(() => frontMatter("---\nsidebar:\n  order: 1\n---\n", "p.mdx"), /p\.mdx: no title/);
  assert.throws(() => frontMatter("title: T\n", "p.mdx"), /p\.mdx: no front matter/);
});

function fixture(): string {
  const dir = mkdtempSync(join(tmpdir(), "guide-"));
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
  const expected = [ROOT_TITLE, ...indexTitles()];
  assert.deepEqual(
    headings,
    expected.filter((t) => headings.includes(t)),
    "the headings are chapter titles in chapter order",
  );
  assert.ok(headings.length > 0);
});

test("every guide page shows the capabilities, and every chapter index lists its pages", () => {
  const missing: string[] = [];
  for (const chapter of readGuide(guideDir)) {
    for (const p of chapter.pages) {
      const file = readdirSync(join(guideDir, chapter.dir)).find((f) => f.replace(/\.mdx?$/, "") === p.path.split("/").pop());
      const text = readFileSync(join(guideDir, chapter.dir, file ?? ""), "utf8");
      if (!text.includes("<GuideCapabilities />") || !text.includes('import GuideCapabilities from "')) missing.push(p.path);
    }
    if (chapter.dir) {
      const index = readFileSync(join(guideDir, chapter.dir, "index.mdx"), "utf8");
      if (!index.includes("<GuideChapter />")) missing.push(`${chapter.dir}/index`);
    }
  }
  assert.deepEqual(missing, []);
});
