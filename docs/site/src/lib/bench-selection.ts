export interface PointSelection {
  d: number;
  i: number;
  x: number;
  y: number;
}

export interface Selection {
  preview: PointSelection | null;
  pinned: PointSelection | null;
}

type Action = { type: "preview" | "pin"; point: PointSelection } | { type: "leave" | "reset" };

/** Chart data, not just its clip rectangle, is restricted to the selected runs. */
export function visibleRows<T>(rows: T[], lo: number, hi: number): T[] {
  return rows.slice(lo, hi + 1);
}

const clamp = (value: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, value));

export function dragRange(range: [number, number], start: number, end: number): [number, number] {
  const run = (fraction: number) => Math.round(range[0] + clamp(fraction, 0, 1) * (range[1] - range[0]));
  return [run(Math.min(start, end)), run(Math.max(start, end))];
}

export function zoomRange(range: [number, number], last: number, anchor: number, direction: number): [number, number] {
  const span = range[1] - range[0];
  const next = clamp(span + Math.sign(direction) * Math.max(2, Math.round(span / 4)), 0, last);
  const fraction = clamp(anchor, 0, 1);
  const lo = clamp(Math.round(range[0] + fraction * (span - next)), 0, last - next);
  return [lo, lo + next];
}

/** Pointer/focus previews never overwrite a deliberate selection. */
export function selectionReducer(state: Selection, action: Action): Selection {
  switch (action.type) {
    case "preview": return { ...state, preview: action.point };
    case "leave": return { ...state, preview: null };
    case "reset": return { preview: null, pinned: null };
    case "pin": return {
      preview: null,
      pinned: state.pinned?.d === action.point.d && state.pinned.i === action.point.i ? null : action.point,
    };
  }
}
