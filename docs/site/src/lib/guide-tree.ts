// The pages of the guide, read from the folder `src/content/docs/guide`. A chapter is a folder with
// an `index.mdx`; its `title` is the one place the chapter title is defined. The sidebar takes the
// chapter titles from here, and so does the generated capabilities page (`cargo xtask docs`, which
// reads the same files). Pure functions of the files; nothing here reads a clock.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

export interface GuidePage {
  /** The path under `guide/` without extension: `getting-started`, `synthesis/mapping`. */
  path: string;
  title: string;
  order: number;
}

export interface GuideChapter {
  /** The folder name; empty for the pages at the root. */
  dir: string;
  title: string;
  order: number;
  /** In `sidebar.order`, without the index. */
  pages: GuidePage[];
}

/** The title of the pages at the root of the guide, which belong to no chapter. */
export const ROOT_TITLE = "Basics";

/** The `title` and the `sidebar.order` of a page, from its front matter. */
export function frontMatter(text: string, where: string): { title: string; order: number } {
  const lines = text.split("\n");
  if (lines[0] !== "---") throw new Error(`${where}: no front matter`);
  const end = lines.indexOf("---", 1);
  const head = lines.slice(1, end < 0 ? lines.length : end);
  const title = head
    .find((l) => l.startsWith("title:"))
    ?.slice("title:".length)
    .trim()
    .replace(/^"(.*)"$/, "$1");
  if (!title) throw new Error(`${where}: no title in the front matter`);
  let order: number | undefined;
  let inSidebar = false;
  for (const l of head) {
    if (!l.startsWith(" ")) inSidebar = l.trimEnd() === "sidebar:";
    else if (inSidebar && l.trim().startsWith("order:")) order = Number(l.trim().slice("order:".length));
  }
  if (order === undefined || Number.isNaN(order)) throw new Error(`${where}: no sidebar.order in the front matter`);
  return { title, order };
}

const isPage = (file: string): boolean => /\.mdx?$/.test(file);
const stem = (file: string): string => file.replace(/\.mdx?$/, "");

function readPage(file: string, path: string): GuidePage {
  const { title, order } = frontMatter(readFileSync(file, "utf8"), file);
  return { path, title, order };
}

const byOrder = <T extends { order: number }>(a: T, b: T, ka: string, kb: string): number =>
  a.order - b.order || (ka < kb ? -1 : ka > kb ? 1 : 0);

/** The root pages first, then the chapters by the order of their index, each with its pages. */
export function readGuide(dir: string): GuideChapter[] {
  const root: GuidePage[] = [];
  const chapters: GuideChapter[] = [];
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) {
      const index = join(path, "index.mdx");
      let head: GuidePage;
      try {
        head = readPage(index, name);
      } catch (e) {
        if ((e as NodeJS.ErrnoException).code === "ENOENT") throw new Error(`${path}: a chapter folder needs an index.mdx`);
        throw e;
      }
      const pages = readdirSync(path)
        .filter((f) => isPage(f) && !f.startsWith("index."))
        .map((f) => readPage(join(path, f), `${name}/${stem(f)}`));
      pages.sort((a, b) => byOrder(a, b, a.path, b.path));
      chapters.push({ dir: name, title: head.title, order: head.order, pages });
    } else if (isPage(name)) {
      root.push(readPage(path, stem(name)));
    }
  }
  root.sort((a, b) => byOrder(a, b, a.path, b.path));
  chapters.sort((a, b) => byOrder(a, b, a.dir, b.dir));
  return [{ dir: "", title: ROOT_TITLE, order: 0, pages: root }, ...chapters];
}

/** The items of the Guide group of the sidebar: the root pages, then one group per chapter. */
export function guideSidebar(dir: string): unknown[] {
  const [root, ...chapters] = readGuide(dir);
  return [
    ...(root?.pages ?? []).map((p) => `guide/${p.path}`),
    ...chapters.map((c) => ({
      label: c.title,
      collapsed: true,
      items: [{ slug: `guide/${c.dir}`, label: "Overview" }, ...c.pages.map((p) => `guide/${p.path}`)],
    })),
  ];
}
