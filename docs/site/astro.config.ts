import mdx from "@astrojs/mdx";
import react from "@astrojs/react";
import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";
import mermaid from "astro-mermaid";
import { fileURLToPath } from "node:url";
import { citations } from "./src/plugins/citations.ts";
import { codeLinks } from "./src/plugins/codes.ts";

export default defineConfig({
  site: "https://siliconcraft.doc.zaruba.email",
  redirects: { "/": "/overview/" },
  integrations: [
    // Mermaid and the citations come before Starlight: Mermaid claims the ```mermaid blocks
    // before the code highlighter, the citations claim `::bibliography` before Starlight
    // restores unclaimed directives as text.
    mermaid({ theme: "neutral", autoTheme: true, enableLog: false }),
    citations({ file: fileURLToPath(new URL("../references.toml", import.meta.url)) }),
    codeLinks({ file: fileURLToPath(new URL("./generated/codes.json", import.meta.url)) }),
    starlight({
      title: "SiliconCraft",
      customCss: ["./src/styles/coverage.css", "./src/styles/site.css"],
      head: [{ tag: "script", attrs: { src: "/coverage-filter.js", defer: true } }],
      sidebar: [
        { label: "Overview", items: [{ autogenerate: { directory: "overview" } }] },
        { label: "Guide", items: [{ autogenerate: { directory: "guide" } }] },
        { label: "Formats", items: [{ autogenerate: { directory: "formats" } }] },
        { label: "Crates", items: [{ autogenerate: { directory: "crates" } }] },
        { label: "Design", items: [{ autogenerate: { directory: "design" } }] },
        { label: "Coverage", items: [{ autogenerate: { directory: "coverage" } }] },
        { label: "Reference", items: [{ autogenerate: { directory: "reference" } }] },
        { label: "Contributing", items: [{ autogenerate: { directory: "contributing" } }] },
      ],
    }),
    mdx({ optimize: true }),
    react(),
  ],
});
