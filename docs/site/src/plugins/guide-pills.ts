// The status pill on the headings of the guide pages. A heading that has rows (its own, and for an
// H2 those of its H3) gets an empty `<span class="cap-pill cap-<status>" data-label="...">`
// inside it. The word is drawn by CSS from `data-label`, so the text of the heading stays the
// plain name: the table of contents of the page, the `id` of the heading, the anchor link and the
// search text carry no pill. The pill is plain HTML, with no script.
//
// The data is `generated/capabilities.json` (`cargo xtask docs`). The plugin gives the headings
// the ids that Astro gives them (`slugify`), so it finds each heading's section by id. A heading
// of an H2 or H3 that is not in the data means the data is stale; that fails the build.

import type { AstroIntegration } from "astro";
import {
  type CapabilityData,
  type Status,
  labelOf,
  loadCapabilities,
  slugify,
  statusOf,
} from "../lib/guide-capabilities.ts";

// The parts of the Satteri plugin API this plugin uses.
interface Node {
  type: string;
  value?: string;
  depth?: number;
  children?: Node[];
  data?: unknown;
}
interface Ctx {
  appendChild(node: Node, child: Node): void;
}
interface FactoryCtx {
  fileURL: URL | undefined;
}

/** The page under `guide/` of a file, or `null` when the file is not a guide page. */
export function guidePageOf(pathname: string | undefined): string | null {
  const m = /\/content\/docs\/guide\/(.+)\.mdx?$/.exec(pathname ?? "");
  return m?.[1] ?? null;
}

/** The plain text of a heading: the text and the code of its parts. */
export function headingText(node: Node): string {
  if (node.type === "text" || node.type === "inlineCode") return node.value ?? "";
  return (node.children ?? []).map(headingText).join("");
}

/** The pill node: an empty `span` whose word is in `data-label`. */
export function pillNode(status: Status): Node {
  return {
    type: "guidePill",
    children: [],
    data: {
      hName: "span",
      hProperties: { className: ["cap-pill", `cap-${status}`, "guide-heading-pill"], dataLevel: status, dataLabel: labelOf(status) },
    },
  };
}

/** The Satteri plugin. Every error is also pushed to `errors`, for the integration to fail the
 *  build on (Astro renders a page whose plugin throws as an empty page). */
export function guidePillPlugin(load: () => CapabilityData, errors: string[] = []) {
  return ({ fileURL }: FactoryCtx) => {
    const where = fileURL?.pathname;
    const page = guidePageOf(where);
    if (!page) return null;
    const entry = load().pages.find((p) => p.page === page);
    // A chapter index has no sections.
    if (!entry) return null;
    return {
      name: "siliconcraft-guide-pills",
      after(root: Node, ctx: Ctx) {
        const seen = new Map<string, number>();
        for (const node of root.children ?? []) {
          if (node.type !== "heading") continue;
          const title = headingText(node);
          const id = slugify(title, seen);
          if (node.depth !== 2 && node.depth !== 3) continue;
          if (!entry.sections.some((s) => s.id === id)) {
            const message = `${where}: the heading "${title}" (#${id}) is not in generated/capabilities.json: run \`cargo xtask docs\``;
            errors.push(message);
            throw new Error(message);
          }
          const status = statusOf(entry.sections, id);
          if (status) ctx.appendChild(node, pillNode(status));
        }
      },
    };
  };
}

/** The integration: adds the plugin to the Satteri processor and fails the build on errors. */
export function guidePills(): AstroIntegration {
  const errors: string[] = [];
  return {
    name: "siliconcraft-guide-pills",
    hooks: {
      "astro:config:setup": ({ config }) => {
        const processor = config.markdown.processor as { name: string; options: { mdastPlugins: unknown[] } };
        if (processor.name !== "satteri") {
          throw new Error(`guide pills need the Satteri Markdown processor, not ${processor.name}`);
        }
        let data: CapabilityData | undefined;
        processor.options.mdastPlugins.push(guidePillPlugin(() => (data ??= loadCapabilities()), errors));
      },
      "astro:build:done": () => {
        if (errors.length > 0) {
          throw new Error(`guide pill errors:\n  ${[...new Set(errors)].join("\n  ")}`);
        }
      },
    },
  };
}
