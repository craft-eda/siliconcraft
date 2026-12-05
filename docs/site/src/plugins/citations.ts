// Citations: `[@key]`, `[@key, p. 12]` and `[@a; @b]` in a page become numbered links `[1]`,
// `[1, p. 12]` and `[1, 2]` to a "References" list at the end of the page, numbered in the order
// of first citation. The leaf directive `::bibliography` becomes the list of every entry.
//
// The site's Markdown processor is Satteri (the default of Astro 7), so this is a Satteri mdast
// plugin, not a remark plugin. It runs on `.md` and `.mdx` pages.

import type { AstroIntegration } from "astro";
import {
  type Phrase,
  type Reference,
  findCitations,
  formatReference,
  loadReferences,
  shortLabel,
} from "../lib/references.ts";

// The parts of the Satteri plugin API this plugin uses.
interface Node {
  type: string;
  value?: string;
  name?: string;
  attributes?: Record<string, unknown> | null;
  children?: Node[];
}
interface Ctx {
  replaceNode(node: Node, replacement: unknown[]): void;
  removeNode(node: Node): void;
  appendChild(node: Node, children: unknown[]): void;
}
interface FactoryCtx {
  fileURL: URL | undefined;
  source: string;
}

/** Node types whose text is never a citation. */
const SKIP = new Set(["code", "inlineCode", "html", "link", "linkReference", "definition", "yaml", "toml"]);

/** The text of a node that can hold part of a citation, or `undefined`. A text directive (`:21`
 *  in `p. A:21`) without label or attributes is text that the parser split off. */
function textOf(node: Node): string | undefined {
  if (node.type === "text") return node.value;
  if (
    node.type === "textDirective" &&
    (node.children?.length ?? 0) === 0 &&
    Object.keys(node.attributes ?? {}).length === 0
  ) {
    return `:${node.name}`;
  }
  return undefined;
}

function referenceList(order: Reference[], idPrefix: string, numbered: boolean): unknown {
  return {
    type: "list",
    ordered: numbered,
    start: numbered ? 1 : null,
    spread: false,
    data: { hProperties: { className: [numbered ? "references" : "bibliography"] } },
    children: order.map((ref) => {
      const body: Phrase[] = formatReference(ref);
      if (!numbered) body.unshift({ type: "inlineCode", value: ref.key }, { type: "text", value: " " });
      return {
        type: "listItem",
        spread: false,
        data: { hProperties: { id: `${idPrefix}${ref.key}` } },
        children: [
          { type: "paragraph", children: body },
          ...(!numbered && ref.summary
            ? [
                {
                  type: "paragraph",
                  data: { hProperties: { className: ["summary"] } },
                  children: [{ type: "text", value: ref.summary }],
                },
              ]
            : []),
        ],
      };
    }),
  };
}

/** The Satteri plugin. Every error is also pushed to `errors`, because Astro renders a page whose
 *  plugin throws as an empty page and still exits with 0; the integration fails the build on
 *  them at the end. */
export function citationPlugin(refs: Map<string, Reference>, errors: string[] = []) {
  return ({ fileURL, source }: FactoryCtx) => {
    if (!source.includes("[@") && !source.includes("::bibliography")) return null;
    const where = fileURL?.pathname ?? "unknown file";
    const fail = (message: string): never => {
      errors.push(message);
      throw new Error(message);
    };
    const lookup = (key: string): Reference =>
      refs.get(key) ?? fail(`${where}: unknown reference key @${key} (docs/references.toml)`);
    return {
      name: "siliconcraft-citations",
      leafDirective(node: Node) {
        if (node.name !== "bibliography") return undefined;
        const all = [...refs.values()].sort((a, b) => a.key.localeCompare(b.key));
        return referenceList(all, "bib-", false);
      },
      after(root: Node, ctx: Ctx) {
        const number = new Map<string, number>();
        const order: Reference[] = [];
        const cite = (key: string): number => {
          const ref = lookup(key);
          let n = number.get(key);
          if (n === undefined) {
            n = order.push(ref);
            number.set(key, n);
          }
          return n;
        };
        const replaceRun = (run: Node[]) => {
          const joined = run.map((n) => textOf(n) as string).join("");
          let found;
          try {
            found = findCitations(joined);
          } catch (e) {
            fail(`${where}: ${(e as Error).message}`);
          }
          if (found.length === 0) return;
          const out: unknown[] = [];
          let at = 0;
          for (const c of found) {
            if (c.start > at) out.push({ type: "text", value: joined.slice(at, c.start) });
            const sep = c.parts.some((p) => p.locator) ? "; " : ", ";
            const inner: unknown[] = [{ type: "text", value: "[" }];
            c.parts.forEach((p, i) => {
              if (i > 0) inner.push({ type: "text", value: sep });
              const ref = lookup(p.key);
              inner.push({
                type: "link",
                url: `#ref-${p.key}`,
                children: [{ type: "text", value: String(cite(p.key)) }],
                data: { hProperties: { title: shortLabel(ref) } },
              });
              if (p.locator) inner.push({ type: "text", value: `, ${p.locator}` });
            });
            inner.push({ type: "text", value: "]" });
            out.push({
              type: "emphasis",
              children: inner,
              data: { hName: "span", hProperties: { className: ["citation"] } },
            });
            at = c.end;
          }
          if (at < joined.length) out.push({ type: "text", value: joined.slice(at) });
          ctx.replaceNode(run[0], out);
          for (const n of run.slice(1)) ctx.removeNode(n);
        };
        const walk = (node: Node) => {
          if (!node.children || SKIP.has(node.type)) return;
          let run: Node[] = [];
          for (const child of node.children) {
            if (textOf(child) !== undefined) {
              run.push(child);
              continue;
            }
            if (run.length) replaceRun(run);
            run = [];
            walk(child);
          }
          if (run.length) replaceRun(run);
        };
        walk(root);
        if (order.length === 0) return;
        ctx.appendChild(root, [
          { type: "heading", depth: 2, children: [{ type: "text", value: "References" }] },
          referenceList(order, "ref-", true),
        ]);
      },
    };
  };
}

/** The integration: adds the plugin to the Satteri processor. List it before Starlight, so that it
 *  claims `::bibliography` before Starlight restores unclaimed directives as text. */
export function citations(options: { file: string }): AstroIntegration {
  const errors: string[] = [];
  return {
    name: "siliconcraft-citations",
    hooks: {
      "astro:config:setup": ({ config, addWatchFile }) => {
        const processor = config.markdown.processor as { name: string; options: { mdastPlugins: unknown[] } };
        if (processor.name !== "satteri") {
          throw new Error(`citations need the Satteri Markdown processor, not ${processor.name}`);
        }
        addWatchFile(options.file);
        processor.options.mdastPlugins.push(citationPlugin(loadReferences(options.file), errors));
      },
      "astro:build:done": () => {
        if (errors.length > 0) {
          throw new Error(`citation errors:\n  ${[...new Set(errors)].join("\n  ")}`);
        }
      },
    },
  };
}
