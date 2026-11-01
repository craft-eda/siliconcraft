# sc-render

## Purpose

Layer 6 sample and snapshot scene canvases. The explicit sample is illustrative. On Unix, the real scene borrows one complete correlated sc-view tile and its metadata; inspection overlays borrow one bounded net page or selected endpoint geometry.

## Invariants

- Object IDs are assigned in creation order and do not change between runs.
- Hidden layers cannot be picked. Decorative labels, density and objectless aggregates are not selection targets.
- Viewport pan and zoom keep world and screen coordinates consistent.
- Painting uses egui's painter and only objects inside the canvas clip rectangle.
- Real scenes retain the charged ReplyHandle<TileReply>; never clone geometry or labels into a second cache.
- Real selection uses scoped sc-view ObjectRef. Raw ID zero is selectable; aggregate None is not.
- Real coordinates are oriented world DBU with positive Y up. The sample keeps positive Y down. Do not reapply placement orientation or infer source units.
- Real painting uses explicit protocol layer order and unchanged source record order within each layer. Point picking reverses physical paint order, except a Pins Rectangle with exact Pin identity prefers the topmost visible Instances Rectangle with exact Instance identity containing the point. This is geometric preference, not pin ownership. Without such a cell the Pin remains selectable. Other winners and explicit same-key overlay priority remain unchanged. Primary real-scene marquee selects only visible Instances Rectangle records with exact Instance identity and positive-area overlap, including partial overlap. It retains physical paint order and identity deduplication, excludes inspection overlays and clears selection when no cells intersect. Rows remain visible and point-pickable.
- Core, rows, labels and other geometry come only from supplied records. Density is explicitly unsupported. Retain partial, unavailable and truncated metadata.
- Scene bounds enclose returned viewport records, not the full design. Sc-ui owns request generations, accepted display keys and lease validity.
- Inspection overlays require the scene's full key. Paint and pick only supplied logical segments and endpoint shapes under the same visibility rules.
