// The rules of the contributing page "Writing the guide" that a text search can check: a guide page
// names no development tool, repository path or environment variable and shows no TOML flow. A
// page that breaks them today is on the allow list `guide-rules-allow.json`; a page on the list
// that no longer breaks them fails too, so the list only gets shorter.

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join, relative } from "node:path";
import { test } from "node:test";

/** What a guide page must not contain, with the name a failure shows. */
const FORBIDDEN: [string, RegExp][] = [
  ["nix", /\bnix /],
  ["cargo", /\bcargo /],
  ["xtask", /xtask/],
  ["target/", /\btarget\//],
  ["crates/", /\bcrates\//],
  ["$SC_", /\$SC_/],
  ["toml block", /^\s*```toml\b/m],
];

/** The names of the rules that `text` breaks, in the order of `FORBIDDEN`. */
function offences(text: string): string[] {
  return FORBIDDEN.filter(([, re]) => re.test(text)).map(([name]) => name);
}

const guideDir = join(process.cwd(), "src", "content", "docs", "guide");
const allowFile = join(process.cwd(), "test", "guide-rules-allow.json");

/** Every page of the guide, as a path relative to the guide folder, sorted. */
function guidePages(dir = guideDir): string[] {
  const out: string[] = [];
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...guidePages(p));
    else if (/\.mdx?$/.test(e.name)) out.push(relative(guideDir, p));
  }
  return out.sort();
}

/** The entries of the allow list: a JSON array of page paths, relative to the guide folder. */
function allowList(): string[] {
  const list: unknown = JSON.parse(readFileSync(allowFile, "utf8"));
  if (!Array.isArray(list) || !list.every((p) => typeof p === "string")) throw new Error(`${allowFile}: not an array of page paths`);
  return list;
}

test("each forbidden word is found, and ordinary text is not", () => {
  assert.deepEqual(offences("Run `nix develop` first."), ["nix"]);
  assert.deepEqual(offences("cargo build"), ["cargo"]);
  assert.deepEqual(offences("cargo xtask docs"), ["cargo", "xtask"]);
  assert.deepEqual(offences("target/debug/siliconcraft run"), ["target/"]);
  assert.deepEqual(offences("see crates/sc-app"), ["crates/"]);
  assert.deepEqual(offences("HD=$SC_SKY130_HD"), ["$SC_"]);
  assert.deepEqual(offences("text\n```toml\n[[step]]\n```\n"), ["toml block"]);
  assert.deepEqual(offences("text\n```toml write title=\"out/flow.toml\"\n```\n"), ["toml block"]);
  assert.deepEqual(
    offences("Run `siliconcraft run flow.tcl` on unix. The target clock is 1 ns. ```tcl\n"),
    [],
    "unix, a target and a Tcl block are allowed",
  );
});

test("the allow list is sorted, without repeats, and names only guide pages", () => {
  const list = allowList();
  assert.deepEqual(list, [...new Set(list)].sort(), "sorted, each page once");
  const pages = new Set(guidePages());
  assert.deepEqual(
    list.filter((p) => !pages.has(p)),
    [],
    "entries that are not guide pages",
  );
});

test("no guide page outside the allow list breaks the rules, and every page on it still does", () => {
  const allowed = new Set(allowList());
  const bad: string[] = [];
  const fixed: string[] = [];
  for (const page of guidePages()) {
    const found = offences(readFileSync(join(guideDir, page), "utf8"));
    if (found.length > 0 && !allowed.has(page)) bad.push(`${page}: ${found.join(", ")}`);
    if (found.length === 0 && allowed.has(page)) fixed.push(page);
  }
  assert.deepEqual(bad, [], "pages that break the rules of contributing/writing-the-guide");
  assert.deepEqual(fixed, [], "pages that follow the rules now: remove them from test/guide-rules-allow.json");
});
