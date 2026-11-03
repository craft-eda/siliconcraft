import assert from "node:assert/strict";
import { test } from "node:test";
import { selectionReducer, visibleRows, zoomRange, dragRange } from "../src/lib/bench-selection.ts";

test("wheel zoom preserves its anchor and expands at boundaries", () => {
  assert.deepEqual(zoomRange([0, 16], 16, 0.5, -1), [2, 14]);
  assert.deepEqual(zoomRange([0, 3], 16, 0, 1), [0, 5]);
  assert.deepEqual(zoomRange([13, 16], 16, 1, 1), [11, 16]);
  assert.deepEqual(zoomRange([0, 0], 0, 0.5, -1), [0, 0]);
  assert.deepEqual(zoomRange([8, 8], 16, 0.5, 1), [7, 9]);
});

test("drag zoom handles reverse selection and clamps to the run range", () => {
  assert.deepEqual(dragRange([0, 16], 0.75, 0.25), [4, 12]);
  assert.deepEqual(dragRange([4, 12], -1, 2), [4, 12]);
  assert.deepEqual(dragRange([4, 12], 0.5, 0.5), [8, 8]);
});

test("a run range excludes hidden points and preserves global run IDs and marks", () => {
  const rows = [
    { x: 0, c0: 9000, m0: null, p0: false },
    { x: 1, c0: null, m0: 20, p0: true },
    { x: 2, c0: 30, m0: null, p0: false },
    { x: 3, c0: 8000, m0: null, p0: false },
  ];
  assert.deepEqual(visibleRows(rows, 1, 2), [rows[1], rows[2]]);
  assert.deepEqual(visibleRows(rows, 2, 2), [rows[2]]);
  assert.deepEqual(visibleRows(rows, 0, 3), rows);
});

test("leaving a preview restores the pinned point, or all designs when unpinned", () => {
  const point = { d: 0, i: 2, x: 10, y: 20 };
  const other = { d: 1, i: 3, x: 30, y: 40 };
  const empty = { preview: null, pinned: null };
  const hover = selectionReducer(empty, { type: "preview", point });
  assert.deepEqual(hover, { preview: point, pinned: null });
  assert.deepEqual(selectionReducer(hover, { type: "leave" }), empty);
  const pinned = selectionReducer(hover, { type: "pin", point });
  const preview = selectionReducer(pinned, { type: "preview", point: other });
  assert.deepEqual(selectionReducer(preview, { type: "leave" }), { preview: null, pinned: point });
  assert.deepEqual(selectionReducer(pinned, { type: "pin", point }), empty);
  assert.deepEqual(selectionReducer(preview, { type: "reset" }), empty);
});
