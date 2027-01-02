---
title: sc-drc
description: The design rule engine, rule queries for the router and checks of routed shapes, one implementation of every rule.
---

Layer 3. It may use any crate of a lower layer.

`sc-drc` owns the design rules of routed shapes. It holds:

- `Tech`, the rules of each layer compiled from the library, and the rule queries: spacing by width and parallel run length, end of line of both kinds, end-of-line keep-out, corner spacing, cut spacing, enclosure, minimum step, area and width,
- the shapes of a design with their owner and class, and the scope of a check,
- the exact union of touching rectangles: area, maximal rectangles, slices, boundary and holes,
- `Engine`, polygons and a region index, built in parallel and changed by edits,
- the checks of a region, and the windows of a full check, sized by cost,
- the violations with one code per rule kind (prefix `DRC`).

It depends on `craft-api`, `craft-core`, `craft-db` and `craft-kernel`. The command `route.check` is in `sc-app`.

Design page: [Rule checker](/design/routing/rule-checker/).
