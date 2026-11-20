import mdx from "@astrojs/mdx";
import react from "@astrojs/react";
import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";
import mermaid from "astro-mermaid";
import starlightLinksValidator from "starlight-links-validator";
import { fileURLToPath } from "node:url";
import { citations } from "./src/plugins/citations.ts";
import { codeLinks } from "./src/plugins/codes.ts";
import { guidePills } from "./src/plugins/guide-pills.ts";
import { math } from "./src/plugins/math.ts";
import { guideSidebar } from "./src/lib/guide-tree.ts";

export default defineConfig({
  site: "https://siliconcraft.doc.zaruba.email",
  redirects: {
    "/": "/overview/",
    "/guide/querying-the-design/": "/guide/working/querying-the-design/",
    "/benchmarks/corpus-synth-asap7/": "/benchmarks/corpus-synth/",
    "/benchmarks/corpus-pnr/": "/benchmarks/corpus-placement/",
    "/benchmarks/corpus-pnr-asap7/": "/benchmarks/corpus-placement/",
  },
  integrations: [
    // Mermaid and the citations come before Starlight: Mermaid claims the ```mermaid blocks
    // before the code highlighter, the citations claim `::bibliography` before Starlight
    // restores unclaimed directives as text.
    // useMaxWidth off: a diagram keeps its natural size (legible text) and scrolls in its box.
    mermaid({
      theme: "neutral",
      autoTheme: true,
      enableLog: false,
      mermaidConfig: { flowchart: { useMaxWidth: false } },
    }),
    citations({ file: fileURLToPath(new URL("../references.toml", import.meta.url)) }),
    codeLinks({ file: fileURLToPath(new URL("./generated/codes.json", import.meta.url)) }),
    math(),
    guidePills(),
    starlight({
      title: "SiliconCraft",
      logo: { src: "../../assets/app-icon/siliconcraft.svg", replacesTitle: false },
      // `public/favicon.png`: the app icon rendered at 64 px (`cargo xtask brand render --size 64`).
      favicon: "/favicon.png",
      // Fails the build on a broken internal link or anchor.
      plugins: [starlightLinksValidator()],
      routeMiddleware: "./src/route-data.ts",
      customCss: ["katex/dist/katex-swap.min.css", "./src/styles/coverage.css", "./src/styles/site.css", "./src/styles/atlas.css", "./src/styles/benchmarks.css"],
      components: {
        Footer: "./src/components/BuildFooter.astro",
        PageTitle: "./src/components/AtlasPageTitle.astro",
        Sidebar: "./src/components/AtlasSidebar.astro",
        TwoColumnContent: "./src/components/TwoColumnContent.astro",
      },
      head: [
        { tag: "script", attrs: { src: "/coverage-filter.js", defer: true } },
        { tag: "script", attrs: { src: "/mermaid-zoom.js", defer: true } },
      ],
      sidebar: [
        { label: "Overview", items: [{ autogenerate: { directory: "overview" } }] },
        // The pages and the chapter titles come from the folder (`src/lib/guide-tree.ts`).
        { label: "Guide", items: guideSidebar(fileURLToPath(new URL("./src/content/docs/guide", import.meta.url))) as never },
        {
          label: "Benchmarks",
          items: [
            "benchmarks",
            "benchmarks/corpus-elaborate",
            "benchmarks/corpus-synth",
            "benchmarks/corpus-placement",
            "benchmarks/corpus-cts",
            "benchmarks/corpus-routing",
            "benchmarks/run-time",
            "benchmarks/ispd2005-placement",
            "benchmarks/ispd2005-bookshelf",
            "benchmarks/placement-sky130",
            {
              label: "Methods",
              collapsed: true,
              items: [
                "benchmarks/corpus-method",
                "benchmarks/corpus-pnr-method",
                "benchmarks/ispd2005-method",
                "benchmarks/placement-sky130-method",
                "benchmarks/routing-method",
                "benchmarks/cts-method",
                "benchmarks/ref-pnr-method",
                "benchmarks/place-eval-method",
                "benchmarks/buffered-model-method",
              ],
            },
          ],
        },
        {
          label: "Design",
          items: [
            "design",
            {
              label: "Platform and database",
              collapsed: true,
              items: [
                "design/platform",
                "design/platform/crate-layering",
                "design/platform/names-and-buses",
                "design/platform/instance-pin-lists",
                "design/platform/route-segments",
                "design/platform/extension-sections",
                "design/platform/hierarchy-record",
                "design/platform/kernel-allocation",
                "design/platform/command-recovery",
                "design/platform/worker-processes",
                "design/platform/sat-solving",
                "design/platform/phase-recording",
                "design/platform/flow-scripts",
                "design/platform/scheduled-benchmarks",
              ],
            },
            {
              label: "Tools and UI",
              collapsed: true,
              items: [
                "design/tools-and-ui",
                "design/tools-and-ui/step-contracts",
                "design/tools-and-ui/flows-and-step-hashes",
                "design/tools-and-ui/run-directory-and-resume",
                "design/tools-and-ui/persistent-sessions",
                "design/tools-and-ui/command-help",
                "design/tools-and-ui/terminal-ui",
                "design/tools-and-ui/native-workstation",
                "design/tools-and-ui/clock-tree-debugger",
                "design/tools-and-ui/drc-markers",
                "design/tools-and-ui/hierarchy-browser",
                "design/tools-and-ui/view-tiles",
                "design/tools-and-ui/view-server",
                "design/tools-and-ui/design-queries",
                "design/tools-and-ui/layer-colours",
                "design/tools-and-ui/benchmark-charts",
                "design/tools-and-ui/documentation",
              ],
            },
            {
              label: "Formats and IO",
              collapsed: true,
              items: [
                "design/formats-and-io",
                "design/formats-and-io/verilog-netlists",
                "design/formats-and-io/def-import",
                "design/formats-and-io/bookshelf-masters",
                "design/formats-and-io/tie-cells",
                "design/formats-and-io/sdc-reader",
                "design/formats-and-io/spef",
                "design/formats-and-io/saif",
                "design/formats-and-io/gds-stream-out",
                "design/formats-and-io/waveform-reader",
              ],
            },
            {
              label: "Library and delay",
              collapsed: true,
              items: [
                "design/library-and-delay",
                "design/library-and-delay/library-identity",
                "design/library-and-delay/library-sets",
                "design/library-and-delay/sram-abstract-views",
                "design/library-and-delay/delay-model",
                "design/library-and-delay/delay-calculation",
                "design/library-and-delay/io-cell-roles",
              ],
            },
            {
              label: "Frontend and synthesis",
              collapsed: true,
              items: [
                "design/frontend-and-synthesis",
                "design/frontend-and-synthesis/rtl-frontend",
                "design/frontend-and-synthesis/rtl-lowering",
                "design/frontend-and-synthesis/word-ir",
                "design/frontend-and-synthesis/bit-ir",
                "design/frontend-and-synthesis/bit-lowering",
                "design/frontend-and-synthesis/multiplier-architecture",
                "design/frontend-and-synthesis/unread-registers",
                "design/frontend-and-synthesis/register-correspondence",
                "design/frontend-and-synthesis/logic-optimisation",
                "design/frontend-and-synthesis/technology-mapping",
                "design/frontend-and-synthesis/reference-synthesis",
                "design/frontend-and-synthesis/pinned-designs",
                "design/frontend-and-synthesis/equivalence",
                "design/frontend-and-synthesis/simulation-kernel",
                {
                  label: "Timing-driven synthesis",
                  collapsed: true,
                  items: [
                    "design/frontend-and-synthesis/timing-driven",
                    "design/frontend-and-synthesis/timing-driven/slack-and-wire-models",
                    "design/frontend-and-synthesis/timing-driven/mapping-with-timing",
                    "design/frontend-and-synthesis/timing-driven/sizing-and-buffering",
                    "design/frontend-and-synthesis/timing-driven/logic-and-datapath",
                    "design/frontend-and-synthesis/timing-driven/verification",
                    "design/frontend-and-synthesis/timing-driven/extension-points",
                  ],
                },
              ],
            },
            {
              label: "Timing",
              collapsed: true,
              items: [
                "design/timing",
                "design/timing/timing-engine",
                "design/timing/timing-graph",
                "design/timing/constraint-model",
                "design/timing/constraint-resolution",
                "design/timing/steiner-trees",
                "design/timing/extraction",
                "design/timing/incremental-timing",
                "design/timing/corners-and-modes",
                "design/timing/timing-speed",
                "design/timing/timing-correlation",
              ],
            },
            {
              label: "Floorplan",
              collapsed: true,
              items: [
                "design/floorplan",
                "design/floorplan/floorplan-init",
                "design/floorplan/pin-rules",
                "design/floorplan/pad-adapters",
                "design/floorplan/pin-assignment",
                "design/floorplan/routing-tracks",
                "design/floorplan/power-grid",
                "design/floorplan/macro-placement",
                "design/floorplan/automatic-macro-placement",
                "design/floorplan/chip-floorplan",
              ],
            },
            {
              label: "Placement",
              collapsed: true,
              items: [
                "design/placement",
                "design/placement/placement-model",
                "design/placement/global-placement",
                "design/placement/legalisation",
                "design/placement/detailed-placement",
                "design/placement/placement-quality",
                "design/placement/timing-driven-placement",
                "design/placement/reference-comparison",
                "design/placement/wire-demand",
              ],
            },
            {
              label: "Clock tree synthesis",
              collapsed: true,
              items: [
                "design/cts",
                "design/cts/tree-building",
                "design/cts/refinement-and-useful-skew",
                "design/cts/timer-requirements",
                "design/cts/verification",
                "design/cts/extension-points",
              ],
            },
            {
              label: "Routing",
              collapsed: true,
              items: [
                "design/routing",
                "design/routing/grid-and-capacity",
                "design/routing/rule-data",
                "design/routing/global-routing",
                "design/routing/estimate",
                "design/routing/detailed-routing",
                "design/routing/rule-checker",
                "design/routing/antenna-check",
                "design/routing/verification",
                "design/routing/extension-points",
              ],
            },
            {
              label: "Power",
              collapsed: true,
              items: ["design/power", "design/power/power-analysis"],
            },
            {
              label: "Equivalence",
              collapsed: true,
              items: [{ autogenerate: { directory: "design/equivalence-check" } }],
            },
          ],
        },
        { label: "Formats", items: [{ autogenerate: { directory: "formats" } }] },
        { label: "Coverage", items: [{ autogenerate: { directory: "coverage" } }] },
        { label: "Reference", items: [{ autogenerate: { directory: "reference" } }] },
        { label: "Contributing", items: [{ autogenerate: { directory: "contributing" } }] },
        { label: "Crates", collapsed: true, items: [{ autogenerate: { directory: "crates" } }] },
      ],
    }),
    mdx({ optimize: true }),
    react(),
  ],
});
