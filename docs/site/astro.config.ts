import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";

export default defineConfig({
  site: "https://siliconcraft.doc.zaruba.email",
  redirects: { "/": "/overview/" },
  integrations: [
    starlight({
      title: "SiliconCraft",
      sidebar: [
        { label: "Overview", items: [{ autogenerate: { directory: "overview" } }] },
        { label: "Design", items: [{ autogenerate: { directory: "design" } }] },
        { label: "Reference", items: [{ autogenerate: { directory: "reference" } }] },
        { label: "Contributing", items: [{ autogenerate: { directory: "contributing" } }] },
      ],
    }),
  ],
});
