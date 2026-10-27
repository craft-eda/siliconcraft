import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";

export default defineConfig({
  site: "https://siliconcraft.doc.zaruba.email",
  redirects: { "/": "/overview/" },
  integrations: [
    starlight({
      title: "SiliconCraft",
      customCss: ["./src/styles/coverage.css"],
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
  ],
});
