// Route data middleware: the steps of a stage page are `details` inside the kit tabs, so Starlight
// does not see them. Add each step of the first kit with steps as an h3 entry under "Per step"; a link to one
// opens its kit tab and the step (`BenchKitTabs.astro`).
import { defineRouteMiddleware } from "@astrojs/starlight/route-data";
import { registryMetrics, STAGES, loadBenchmarks, stageGroups, stageTargets } from "./lib/benchmarks.ts";
import { withStepEntries } from "./lib/bench-sections.ts";

export const onRequest = defineRouteMiddleware((context) => {
  const route = context.locals.starlightRoute;
  const stage = STAGES.find((s) => `/${route.id.replace(/\/$/, "")}/` === s.href);
  if (!stage || !route.toc) return;
  const data = loadBenchmarks();
  for (const entry of stageTargets(stage)) {
    const steps = stageGroups(entry.target, registryMetrics(data, stage.id)).map((g) => g.step);
    if (steps.length === 0) continue;
    route.toc = { ...route.toc, items: withStepEntries(route.toc.items as never, entry.kit, steps) as never };
    return;
  }
});
