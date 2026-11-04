// Runs Markdown through the math plugin and the site's Markdown processor: formulas render to
// KaTeX with MathML, dollar signs in code are left alone, and an accidental or invalid math
// delimiter is an error.

import assert from "node:assert/strict";
import { test } from "node:test";
import { markdownToHtml } from "satteri";
import { formatReference } from "../src/lib/references.ts";
import { mathPlugin, notMath } from "../src/plugins/math.ts";

async function render(md: string, errors: string[]): Promise<string> {
  try {
    const out = await markdownToHtml(md, {
      mdastPlugins: [mathPlugin(errors)],
      features: { gfm: true, smartPunctuation: true, directive: true, math: true },
      fileURL: new URL("file:///case.md"),
    });
    return out.html;
  } catch {
    return ""; // The error is in `errors`.
  }
}

test("inline math renders with MathML", async () => {
  const errors: string[] = [];
  const html = await render("The cost is $O(n \\log n)$ per net.\n", errors);
  assert.deepEqual(errors, []);
  assert.match(html, /class="katex"/);
  assert.match(html, /<math xmlns="http:\/\/www\.w3\.org\/1998\/Math\/MathML"/);
  assert.match(html, /<annotation encoding="application\/x-tex">O\(n \\log n\)<\/annotation>/);
  assert.doesNotMatch(html, /katex-display/);
});

test("display math renders as a block", async () => {
  const errors: string[] = [];
  const html = await render("Text.\n\n$$\n\\frac{a}{b}\n$$\n", errors);
  assert.deepEqual(errors, []);
  assert.match(html, /class="katex-display"/);
});

test("dollar signs in code are not math", async () => {
  const errors: string[] = [];
  const html = await render("Set `$SC_A` and `$SC_B`, then run:\n\n```sh\necho $A $B\n```\n", errors);
  assert.deepEqual(errors, []);
  assert.doesNotMatch(html, /katex/);
  assert.match(html, /<code>\$SC_A<\/code>/);
  assert.match(html, /echo \$A \$B/);
});

test("a dollar sign outside math and code is an error", async () => {
  const errors: string[] = [];
  await render("It costs $5 today.\n", errors);
  assert.ok(errors.some((e) => e.includes('a "$" outside math and code')), JSON.stringify(errors));
});

test("an accidental pair of dollar signs is an error", async () => {
  const errors: string[] = [];
  await render("Compare $A and $B for each net.\n", errors);
  assert.ok(
    errors.some((e) => e.includes("reads like prose")),
    JSON.stringify(errors),
  );
});

test("invalid TeX is an error with the formula", async () => {
  const errors: string[] = [];
  await render("Bad $\\frac{a$ here.\n", errors);
  assert.ok(
    errors.some((e) => e.includes("invalid math") && e.includes("\\frac{a")),
    JSON.stringify(errors),
  );
});

test("an unknown command is an error", async () => {
  const errors: string[] = [];
  await render("Bad $\\nosuchcommand{x}$ here.\n", errors);
  assert.ok(errors.some((e) => e.includes("invalid math")), JSON.stringify(errors));
});

test("prose check keeps formulas that name words in commands", () => {
  assert.equal(notMath("\\mathrm{path\\ length}(u) + d"), undefined);
  assert.equal(notMath("O(\\mathrm{items} \\log \\mathrm{items})"), undefined);
  assert.equal(notMath("\\lvert \\mathrm{ours} - x \\rvert"), undefined);
  assert.equal(notMath("\\frac{2}{N} \\sum_n X_n \\sin x"), undefined);
  assert.match(notMath("A and ") ?? "", /starts or ends with a space/);
  assert.match(notMath("5 and 6") ?? "", /bare word/);
  assert.match(notMath(" ") ?? "", /empty/);
});

test("a $name in a reference is a code span, not math", () => {
  const phrases = formatReference({ key: "k", title: "The cells $sdffe and $sdffce", year: 2020 });
  const flat = phrases.flatMap((p) => (p.type === "emphasis" ? p.children : [p]));
  const codes = flat.flatMap((p) => (p.type === "inlineCode" ? [p.value] : []));
  assert.deepEqual(codes, ["$sdffe", "$sdffce"]);
  assert.ok(flat.every((p) => p.type !== "text" || !p.value.includes("$")));
});
