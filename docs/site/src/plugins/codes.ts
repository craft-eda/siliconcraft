// Diagnostic codes: every registered code named in a page's text or as a whole code span becomes
// a link to its entry on the codes page, with its summary and severity as the tooltip. A name of
// a code that is not registered fails the build. Code blocks, HTML and links are left alone.
//
// It runs on every `.md` and `.mdx` page, generated ones included, so a generated page gets the
// links by naming the codes in its Markdown.

import type { AstroIntegration } from "astro";
import { type CodeTable, codeOfSpan, codeTitle, codeUrl, findCodes, loadCodes } from "../lib/codes.ts";

// The parts of the Satteri plugin API this plugin uses.
interface Node {
  type: string;
  value?: string;
  children?: Node[];
}
interface Ctx {
  replaceNode(node: Node, replacement: unknown[]): void;
}
interface FactoryCtx {
  fileURL: URL | undefined;
}

/** Node types whose content is never linked. */
const SKIP = new Set(["code", "html", "link", "linkReference", "definition", "yaml", "toml"]);

/** The Satteri plugin. Every error is also pushed to `errors`, for the integration to fail the
 *  build on (Astro renders a page whose plugin throws as an empty page). */
export function codeLinkPlugin(table: CodeTable, errors: string[] = []) {
  const prefixes = new Set(table.prefixes);
  return ({ fileURL }: FactoryCtx) => {
    const where = fileURL?.pathname ?? "unknown file";
    // The codes page itself holds the entries.
    if (where.endsWith("/reference/codes.md")) return null;
    const link = (code: string, child: unknown): unknown => {
      const entry = table.codes[code];
      if (!entry) {
        const message = `${where}: unknown diagnostic code ${code}`;
        errors.push(message);
        throw new Error(message);
      }
      return {
        type: "link",
        url: codeUrl(code),
        children: [child],
        data: { hProperties: { title: codeTitle(code, entry), className: ["code-link"] } },
      };
    };
    return {
      name: "siliconcraft-code-links",
      after(root: Node, ctx: Ctx) {
        const walk = (node: Node) => {
          if (SKIP.has(node.type)) return;
          if (node.type === "inlineCode") {
            const code = codeOfSpan(node.value ?? "", prefixes);
            if (code) ctx.replaceNode(node, [link(code, { type: "inlineCode", value: node.value })]);
            return;
          }
          if (node.type === "text") {
            const text = node.value ?? "";
            const found = findCodes(text, prefixes);
            if (found.length === 0) return;
            const out: unknown[] = [];
            let at = 0;
            for (const m of found) {
              if (m.start > at) out.push({ type: "text", value: text.slice(at, m.start) });
              out.push(link(m.code, { type: "text", value: m.code }));
              at = m.end;
            }
            if (at < text.length) out.push({ type: "text", value: text.slice(at) });
            ctx.replaceNode(node, out);
            return;
          }
          for (const child of node.children ?? []) walk(child);
        };
        walk(root);
      },
    };
  };
}

/** The integration: adds the plugin to the Satteri processor and fails the build on errors. */
export function codeLinks(options: { file: string }): AstroIntegration {
  const errors: string[] = [];
  return {
    name: "siliconcraft-code-links",
    hooks: {
      "astro:config:setup": ({ config, addWatchFile }) => {
        const processor = config.markdown.processor as { name: string; options: { mdastPlugins: unknown[] } };
        if (processor.name !== "satteri") {
          throw new Error(`code links need the Satteri Markdown processor, not ${processor.name}`);
        }
        addWatchFile(options.file);
        processor.options.mdastPlugins.push(codeLinkPlugin(loadCodes(options.file), errors));
      },
      "astro:build:done": () => {
        if (errors.length > 0) {
          throw new Error(`diagnostic code errors:\n  ${[...new Set(errors)].join("\n  ")}`);
        }
      },
    },
  };
}
