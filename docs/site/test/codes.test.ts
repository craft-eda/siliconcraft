// Runs the cases of `code-cases.json` through the code link plugin and the site's Markdown
// processor. `xtask-stack/src/codelinks.rs` runs the same cases through `cargo xtask docs`'s check.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { markdownToHtml } from "satteri";
import type { CodeTable } from "../src/lib/codes.ts";
import { codeLinkPlugin } from "../src/plugins/codes.ts";

interface Case {
  name: string;
  md: string;
  codes?: string[];
  error?: string;
}

const all: { table: CodeTable; cases: Case[] } = JSON.parse(
  readFileSync(new URL("./code-cases.json", import.meta.url), "utf8"),
);

async function render(md: string, errors: string[], file = "file:///case.md"): Promise<string> {
  try {
    const out = await markdownToHtml(md, {
      mdastPlugins: [codeLinkPlugin(all.table, errors)],
      features: { gfm: true, smartPunctuation: true, directive: true },
      fileURL: new URL(file),
    });
    return out.html;
  } catch {
    return ""; // The error is in `errors`.
  }
}

for (const c of all.cases) {
  test(c.name, async () => {
    const errors: string[] = [];
    const html = await render(c.md, errors);
    if (c.error !== undefined) {
      assert.ok(
        errors.some((e) => e.includes(c.error as string)),
        `want "${c.error}", got ${JSON.stringify(errors)}`,
      );
    } else {
      assert.deepEqual(errors, []);
      const linked = [...html.matchAll(/href="\/reference\/codes\/#([^"]+)"/g)].map((m) => m[1]);
      assert.deepEqual(linked, c.codes, html);
    }
  });
}

test("a link carries the summary and severity, and keeps a code span", async () => {
  const html = await render("See `TIM0507`.\n", []);
  assert.match(html, /<a href="\/reference\/codes\/#TIM0507"[^>]*title="TIM0507: A clock has no source \(warning\)"/);
  assert.match(html, /<code>TIM0507<\/code><\/a>/);
});

test("the codes page itself is left alone", async () => {
  const html = await render("PLC0601 and PLC9999\n", [], "file:///x/reference/codes.md");
  assert.doesNotMatch(html, /href=/);
});
