// Operand and result widths of some Word IR ops. The rules are the width checks of the builder
// (`WordIr::add_op`, `crates/craft-word/src/ir.rs`) and the op table of the page; the codes are the
// ones the builder raises. The server renders `extract` at its defaults, so the figure reads
// without JavaScript; the controls appear when the script runs.

import { useEffect, useId, useRef, useState } from "react";

const MAX_WIDTH = 1 << 24;

type Params = Record<string, number>;

interface Shape {
  /** Operands as `[name, width]`. */
  args: [string, number][];
  /** The text-form line for the op, with `%0`, `%1`, ... for the operands. */
  text: string;
  result: number;
  error?: string;
}

interface OpDef {
  name: string;
  params: { key: string; label: string; min: number; def: number; max?: number }[];
  shape: (p: Params) => Shape;
  note: string;
}

const wrongResult = (w: number) => (w < 1 || w > MAX_WIDTH ? `WRD0101: width ${w} is outside 1 to 2^24` : undefined);

const OPS: OpDef[] = [
  {
    name: "extract",
    params: [
      { key: "w", label: "operand width", min: 1, def: 8 },
      { key: "low", label: "low", min: 0, def: 2 },
      { key: "r", label: "result width", min: 1, def: 4 },
    ],
    shape: ({ w, low, r }) => ({
      args: [["a", w]],
      text: `extract %0, ${low}`,
      result: r,
      error: wrongResult(r) ?? (low + r > w ? `WRD0109: bits ${low}+${r} are outside the ${w}-bit operand` : undefined),
    }),
    note: "Bits low up to low + R of the operand. The condition is low + R <= W.",
  },
  {
    name: "concat",
    params: [
      { key: "wa", label: "first width", min: 1, def: 3 },
      { key: "wb", label: "second width", min: 1, def: 5 },
    ],
    shape: ({ wa, wb }) => ({
      args: [
        ["a (most significant)", wa],
        ["b", wb],
      ],
      text: "concat %0, %1",
      result: wa + wb,
      error: wrongResult(wa + wb),
    }),
    note: "Two or more operands, the first is the most significant. The result width is the sum.",
  },
  {
    name: "replicate",
    params: [
      { key: "w", label: "operand width", min: 1, def: 2 },
      { key: "n", label: "count N", min: 0, def: 3 },
    ],
    shape: ({ w, n }) => ({
      args: [["a", w]],
      text: `replicate %0, ${n}`,
      result: w * n,
      error: n === 0 ? "WRD0109: the count must be at least 1" : wrongResult(w * n),
    }),
    note: "The operand N times, N >= 1. The result width is W * N.",
  },
  {
    name: "zext",
    params: [
      { key: "w", label: "operand width", min: 1, def: 4 },
      { key: "r", label: "result width", min: 1, def: 8 },
    ],
    shape: ({ w, r }) => ({
      args: [["a", w]],
      text: "zext %0",
      result: r,
      error: wrongResult(r) ?? (r <= w ? `WRD0101: result width ${r} must exceed the operand width ${w}` : undefined),
    }),
    note: "Zero extension. sext has the same widths and fills with the sign bit.",
  },
  {
    name: "mux",
    params: [{ key: "w", label: "data width", min: 1, def: 8 }],
    shape: ({ w }) => ({
      args: [
        ["sel", 1],
        ["t", w],
        ["f", w],
      ],
      text: "mux %0, %1, %2",
      result: w,
      error: wrongResult(w),
    }),
    note: "The select has width 1. The result is t when sel is 1.",
  },
  {
    name: "onehot_mux",
    params: [
      { key: "n", label: "data values N", min: 1, def: 3, max: 16 },
      { key: "w", label: "data width", min: 1, def: 4 },
    ],
    shape: ({ n, w }) => ({
      args: [["sel", n], ...Array.from({ length: n }, (_, i): [string, number] => [`d${i}`, w])],
      text: `onehot_mux ${["%0", ...Array.from({ length: n }, (_, i) => `%${i + 1}`)].join(", ")}`,
      result: w,
      error: n < 2 ? `WRD0102: word.onehot_mux takes at least 2 data values, got ${n}` : wrongResult(w),
    }),
    note: "The select has one bit per data value. Bit i selects d_i.",
  },
  {
    name: "icmp",
    params: [{ key: "w", label: "operand width", min: 1, def: 8 }],
    shape: ({ w }) => ({
      args: [
        ["a", w],
        ["b", w],
      ],
      text: "icmp eq %0, %1",
      result: 1,
      error: wrongResult(w),
    }),
    note: "Both operands have one width. The result is one bit. The predicate is one of eq, ne, ult, ule, ugt, uge, slt, sle, sgt, sge; eq is drawn.",
  },
  {
    name: "and_r",
    params: [{ key: "w", label: "operand width", min: 1, def: 8 }],
    shape: ({ w }) => ({
      args: [["a", w]],
      text: "and_r %0",
      result: 1,
      error: wrongResult(w),
    }),
    note: "Reduces all bits of the operand to one bit. or_r and xor_r have the same widths.",
  },
];

const clamp = (v: number, min: number, max: number) => (Number.isFinite(v) ? Math.max(min, Math.min(max, Math.trunc(v))) : min);

export default function WordOpShapes() {
  const [ready, setReady] = useState(false);
  const [which, setWhich] = useState(0);
  const [values, setValues] = useState<Params>(() => Object.fromEntries(OPS[0].params.map((p) => [p.key, p.def])));
  const [announced, setAnnounced] = useState("");
  const changed = useRef(false);
  const id = useId();
  useEffect(() => setReady(true), []);

  const op = OPS[which];
  const pick = (i: number) => {
    changed.current = true;
    setWhich(i);
    setValues(Object.fromEntries(OPS[i].params.map((p) => [p.key, p.def])));
  };
  const s = op.shape(values);
  const line = `%${s.args.length} = ${s.text} : i${s.result}`;
  const summary = `${op.name}: ${s.args.map(([n, w]) => `${n} i${w}`).join(", ")} gives i${s.result}${s.error ? `, rejected: ${s.error}` : ""}`;

  // Screen readers hear the result once it settles, not at every keystroke, and only after
  // the reader has changed something.
  useEffect(() => {
    if (!changed.current) return;
    const timer = setTimeout(() => setAnnounced(summary), 600);
    return () => clearTimeout(timer);
  }, [summary]);

  return (
    <figure className="figure not-content">
      {ready && (
        <div className="figure-controls" role="group" aria-label="Op">
          {OPS.map((o, i) => (
            <button key={o.name} type="button" aria-pressed={i === which} onClick={() => pick(i)}>
              {o.name}
            </button>
          ))}
        </div>
      )}
      {ready && (
        <div className="figure-controls">
          {op.params.map((p) => (
            <label key={p.key} htmlFor={`${id}-${p.key}`}>
              {p.label}{" "}
              <input
                id={`${id}-${p.key}`}
                type="number"
                min={p.min}
                max={p.max ?? MAX_WIDTH}
                value={values[p.key]}
                onChange={(e) => {
                  changed.current = true;
                  setValues({ ...values, [p.key]: clamp(Number(e.target.value), p.min, p.max ?? MAX_WIDTH) });
                }}
              />
            </label>
          ))}
        </div>
      )}
      <table>
        <caption className="sr-only">{`Operands and result of word.${op.name}`}</caption>
        <thead>
          <tr>
            <th scope="col">Operand</th>
            <th scope="col">Type</th>
          </tr>
        </thead>
        <tbody>
          {s.args.map(([n, w], i) => (
            <tr key={i}>
              <td>{`%${i} = ${n}`}</td>
              <td>{`i${w}`}</td>
            </tr>
          ))}
          <tr>
            <th scope="row">Result</th>
            <td>{`i${s.result}`}</td>
          </tr>
        </tbody>
      </table>
      <p>
        <code>{line}</code>{" "}
        {s.error ? <span className="fig-bad">{s.error}</span> : <span className="fig-ok">accepted by the builder</span>}
      </p>
      <p className="sr-only" aria-live="polite">
        {announced}
      </p>
      <figcaption>
        {op.note} Only the width rules are drawn; the table on this page lists every op. The line is
        the text form, with the operands numbered from %0 for the figure.
      </figcaption>
    </figure>
  );
}
