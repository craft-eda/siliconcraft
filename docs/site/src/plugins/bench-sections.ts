// The sections of the benchmark result pages start collapsed. Every h2 of a page under
// `benchmarks/` (but not a method page) and the content up to the next h2 are one native
// `<details class="bench-section">`; the heading stays a real heading inside its `<summary>`, so the
// table of contents and the anchors are those of the page. The h3 headings of a section are not
// folded: the steps of a stage page are `details` of their own already, and a second fold on the
// two or three sub-sections of one section would only add clicks.
//
// The summary line of the section `Status` of a stage page says how many designs of the newest run
// are ok and failed (`statusNote`, from the same data and rules as the table under it). Where the
// data is not there the summary has the heading only.
//
// The tags are written as raw HTML nodes around the nodes of the page, so a component of an MDX page
// (`<BenchStage ... />`) sits inside the section as it is. The script `public/bench-sections.js`
// opens the sections of a link target and for printing.

import type { AstroIntegration } from "astro";
import { type Benchmarks, type Stage, STAGES, kitTargets, latestRun, stageCounts } from "../lib/benchmarks.ts";
import { slug } from "../lib/bench-sections.ts";

// The parts of the Satteri plugin API this plugin uses.
interface Node {
  type: string;
  depth?: number;
  value?: string;
  children?: Node[];
}
interface Ctx {
  replaceNode(node: Node, replacement: unknown[]): void;
  insertAfter(node: Node, replacement: unknown): void;
  textContent(node: Node): string;
}
interface FactoryCtx {
  fileURL: URL | undefined;
}

/** The page under `benchmarks/` of a file, or `null` when the file is not folded: the method pages
 *  (`<name>-method`) are text and the overview (`index`) is the summary itself, so both stay open. */
export function benchPageOf(pathname: string | undefined): string | null {
  const m = /\/content\/docs\/benchmarks\/([^/]+)\.mdx?$/.exec(pathname ?? "");
  const page = m?.[1];
  return page === undefined || page === "index" || page.endsWith("-method") ? null : page;
}

const escape = (s: string): string => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
const html = (value: string): Node => ({ type: "html", value });

/** The summary line of the Status section of a stage page: per kit, newest run first, the designs
 *  that passed and, where not 0, those that failed, failed earlier and were not run (the counts of
 *  the table under it). `undefined` when the stage has no run. */
export function statusNote(stage: Stage, suites?: Benchmarks["suites"]): string | undefined {
  const entries = kitTargets(stage.target, suites);
  if (entries.length === 0) return undefined;
  const parts = entries.map((e) => {
    const c = stageCounts(stage.id, latestRun(e.target).rows);
    const text = [
      `${c.passed} passed`,
      c.failed > 0 ? `${c.failed} failed` : "",
      c.failedEarlier > 0 ? `${c.failedEarlier} failed earlier` : "",
      c.notRun > 0 ? `${c.notRun} not run` : "",
    ]
      .filter((t) => t !== "")
      .join(", ");
    return entries.length > 1 ? `${e.label || "all"}: ${text}` : text;
  });
  return parts.join("; ");
}

/** The line in the summary of a section: the status count of a stage page, else `undefined`. */
export function noteOf(page: string, sectionId: string, note: (stage: (typeof STAGES)[number]) => string | undefined = statusNote): string | undefined {
  if (sectionId !== "status") return undefined;
  const stage = STAGES.find((s) => s.href === `/benchmarks/${page}/`);
  return stage ? note(stage) : undefined;
}

/** The Satteri plugin. */
export function benchSectionsPlugin(note: (page: string, sectionId: string) => string | undefined = noteOf) {
  return ({ fileURL }: FactoryCtx) => {
    const page = benchPageOf(fileURL?.pathname);
    if (!page) return null;
    return {
      name: "siliconcraft-bench-sections",
      after(root: Node, ctx: Ctx) {
        const kids = root.children ?? [];
        const heads = kids.filter((n) => n.type === "heading" && n.depth === 2);
        heads.forEach((h, k) => {
          const text = note(page, slug(ctx.textContent(h)));
          const line = text === undefined ? "" : `<span class="bench-section-note">${escape(text)}</span>`;
          ctx.replaceNode(h, [
            ...(k > 0 ? [html("</details>")] : []),
            html('<details class="bench-section"><summary>'),
            h,
            html(`${line}</summary>`),
          ]);
        });
        // The last section ends with the page.
        const last = kids[kids.length - 1];
        if (heads.length > 0 && last) ctx.insertAfter(last, html("</details>"));
      },
    };
  };
}

/** The integration: adds the plugin to the Satteri processor. */
export function benchSections(): AstroIntegration {
  return {
    name: "siliconcraft-bench-sections",
    hooks: {
      "astro:config:setup": ({ config }) => {
        const processor = config.markdown.processor as { name: string; options: { mdastPlugins: unknown[] } };
        if (processor.name !== "satteri") {
          throw new Error(`the benchmark sections need the Satteri Markdown processor, not ${processor.name}`);
        }
        processor.options.mdastPlugins.push(benchSectionsPlugin());
      },
    },
  };
}
