// Runs the cases of `citation-cases.json` through the citation plugin and the site's Markdown
// processor. `xtask-stack/src/cite.rs` runs the same cases through `cargo xtask docs`'s check, so that
// the two find the same citations and reject the same text.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { markdownToHtml } from "satteri";
import { citationPlugin } from "../src/plugins/citations.ts";
import type { Reference } from "../src/lib/references.ts";

interface Case {
  name: string;
  md: string;
  cites?: string[];
  error?: string;
}

const cases: Case[] = JSON.parse(readFileSync(new URL("./citation-cases.json", import.meta.url), "utf8"));
const refs = new Map<string, Reference>();
for (const c of cases) for (const key of c.cites ?? []) refs.set(key, { key, title: key });

for (const c of cases) {
  test(c.name, async () => {
    const errors: string[] = [];
    let html = "";
    try {
      const out = await markdownToHtml(c.md, {
        mdastPlugins: [citationPlugin(refs, errors)],
        features: { gfm: true, smartPunctuation: true, directive: true },
        fileURL: new URL("file:///case.md"),
      });
      html = out.html;
    } catch {
      // The error is in `errors`.
    }
    if (c.error !== undefined) {
      assert.ok(
        errors.some((e) => e.includes(c.error as string)),
        `want "${c.error}", got ${JSON.stringify(errors)}`,
      );
    } else {
      assert.deepEqual(errors, []);
      const cited = [...html.matchAll(/href="#ref-([^"]+)"/g)].map((m) => m[1]);
      assert.deepEqual(cited, c.cites);
    }
  });
}

test("an unknown key is an error", async () => {
  const errors: string[] = [];
  try {
    await markdownToHtml("A [@nope] b.\n", { mdastPlugins: [citationPlugin(refs, errors)] });
  } catch {
    // The error is in `errors`.
  }
  assert.ok(errors.some((e) => e.includes("unknown reference key @nope")), JSON.stringify(errors));
});
