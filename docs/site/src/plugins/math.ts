// Math: `$...$` is inline math and `$$...$$` is display math. KaTeX renders both at build time to
// HTML with MathML, so a page reads without JavaScript and screen readers get the MathML.
//
// The site's Markdown processor is Satteri (the default of Astro 7). It parses the math syntax
// itself (`features.math`); this plugin turns its `math` and `inlineMath` nodes into the KaTeX
// markup. It runs on `.md` and `.mdx` pages. Code spans and code blocks are never math.

import type { AstroIntegration } from "astro";
import katex from "katex";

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

/** The KaTeX markup of one formula; throws on invalid TeX or an unsupported command. */
export function renderMath(tex: string, display: boolean): string {
  return katex.renderToString(tex, {
    displayMode: display,
    output: "htmlAndMathml",
    throwOnError: true,
    strict: "error",
  });
}

/** Why inline math is not math, or `undefined`. An accidental pair of dollar signs, as in
 *  `$A and $B`, wraps text that starts or ends with a space or holds a bare English word (a word of
 *  three letters or more at either end or next to a space; a word in a command, as `\mathrm{items}`, is not bare). */
export function notMath(tex: string): string | undefined {
  if (tex.trim() === "") return "it is empty";
  if (tex !== tex.trim()) return "it starts or ends with a space, so it reads like prose";
  if (/(^|\s)[A-Za-z]{3,}(\s|$)/.test(tex)) return "it holds a bare word, so it reads like prose";
  return undefined;
}

/** The Satteri plugin. Every error is also pushed to `errors`, because Astro renders a page whose
 *  plugin throws as an empty page and still exits with 0; the integration fails the build on
 *  them at the end. */
export function mathPlugin(errors: string[] = []) {
  return ({ fileURL }: FactoryCtx) => {
    const where = fileURL?.pathname ?? "unknown file";
    const html = (node: Node, display: boolean): Node => {
      const tex = node.value ?? "";
      const why = notMath(tex);
      if (why && !display) {
        const message = `${where}: \`$${tex}$\` is not math: ${why}`;
        errors.push(message);
        throw new Error(message);
      }
      try {
        return { type: "html", value: renderMath(tex, display) };
      } catch (e) {
        const message = `${where}: invalid math \`${tex}\`: ${(e as Error).message}`;
        errors.push(message);
        throw new Error(message);
      }
    };
    return {
      name: "siliconcraft-math",
      after(root: Node, ctx: Ctx) {
        const walk = (node: Node) => {
          if (node.type === "math") {
            ctx.replaceNode(node, [html(node, true)]);
            return;
          }
          if (node.type === "inlineMath") {
            ctx.replaceNode(node, [html(node, false)]);
            return;
          }
          if (node.type === "text" && node.value?.includes("$")) {
            const at = node.value.indexOf("$");
            const near = JSON.stringify(node.value.slice(Math.max(0, at - 20), at + 20));
            const message = `${where}: a "$" outside math and code near ${near}: put it in a code span`;
            errors.push(message);
            throw new Error(message);
          }
          for (const child of node.children ?? []) walk(child);
        };
        walk(root);
      },
    };
  };
}

/** The integration: turns the math syntax on, adds the plugin to the Satteri processor and fails
 *  the build on errors. */
export function math(): AstroIntegration {
  const errors: string[] = [];
  return {
    name: "siliconcraft-math",
    hooks: {
      "astro:config:setup": ({ config }) => {
        const processor = config.markdown.processor as {
          name: string;
          options: { mdastPlugins: unknown[]; features: Record<string, unknown> };
        };
        if (processor.name !== "satteri") {
          throw new Error(`math needs the Satteri Markdown processor, not ${processor.name}`);
        }
        processor.options.features.math = true;
        processor.options.mdastPlugins.push(mathPlugin(errors));
      },
      "astro:build:done": () => {
        if (errors.length > 0) {
          throw new Error(`math errors:\n  ${[...new Set(errors)].join("\n  ")}`);
        }
      },
    },
  };
}
