---
title: Masks and spacing of cell shapes
---

## Decision

The LEF reader reads every `RECT` and `POLYGON` of a macro pin port or obstruction, with or without `MASK maskNum` [@lefdef60, p. 49]. The mask number is part of the LEF model (`sc_lef::Shape::mask` and `PolygonShape::mask`, `None` when the shape names none). The compiled library does not store it: a shape of a pin or an obstruction is a layer and a rectangle (`sc_db::library::Shape`), and the library build drops the mask and gives the note `LB0166`, once for pin shapes and once for obstruction shapes in a build, with the count.

`LAYER layerName SPACING minSpacing` and `LAYER layerName DESIGNRULEWIDTH value` in an `OBS` give the spacing that other shapes keep to the obstruction [@lefdef60, p. 49]. The library has no place for an obstruction spacing, so the reader skips the clause and its value with the folded note `LEF0003` (context `OBS LAYER`). The shapes after the clause are kept. On a pin port layer both clauses are an error before LEF 6.0 and are skipped with `LEF0010` in a 6.0 file.

## Evidence

- The mask clause is part of the 5.8 syntax of the layer geometries of a macro [@lefdef58wn, p. 10], so a file that uses it is a valid file and the mask cannot be an error.
- Nothing in the library reads a mask: the router, the placement legaliser, the pin access and the GDS writer take layers and rectangles. A mask field on `Shape` would change the library encoding and every consumer for a value none of them uses.
- Tests: `masked_shapes_keep_geometry_and_mask` and `obstruction_spacing_is_ignored_with_a_note_and_keeps_the_shapes` (`sc-lef`) assert the geometry, the mask and the note; `masked_shapes_are_stored_without_the_mask_and_noted_once_per_kind` (`sc-libbuild`) asserts the stored shapes and the counts of `LB0166`.

## Revisit when

A tool of the flow reads masks: a mask-aware pin access, a router that colours, or a checker of same-mask spacing. The mask is then a field of the library shape, with the format page changed in place, and `LB0166` goes. An obstruction spacing is stored when the router or the checker honours it.
