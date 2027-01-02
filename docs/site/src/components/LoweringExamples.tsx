// Procedures next to the Word IR that the lowering makes of them. The source and the ops are
// copied from the recorded fixtures `crates/craft-frontend/tests/rtl/comb_if_case.sv` with
// `tests/word/comb_if_case.word`, and `ff_async_reset.sv` with `ff_async_reset.word`. Left out: the `loc` suffixes, the `output`
// ops, and the other procedures of each fixture (so value numbers have gaps; the second register
// of `ff_async_reset` is one of them). The server renders the first example with all ops, so the figure
// reads without JavaScript; the controls appear when the script runs.

import { useEffect, useId, useState } from "react";

interface Example {
  label: string;
  source: string;
  /** Lines of the Word IR, each with its value number. */
  ops: { id: number; text: string }[];
  note: string;
}

const COMB_INPUTS = [
  { id: 0, text: '%0 = input "sel" : i2' },
  { id: 1, text: '%1 = input "a" : i4' },
  { id: 2, text: '%2 = input "b" : i4' },
  { id: 3, text: '%3 = input "c" : i4' },
];

const EXAMPLES: Example[] = [
  {
    label: "if, else if",
    source: `always_comb begin
  if (sel == 2'd0) y_if = a;
  else if (sel == 2'd1) y_if = b;
  else y_if = c;
end`,
    ops: [
      ...COMB_INPUTS,
      { id: 4, text: "%4 = const 0x0 : i2" },
      { id: 5, text: "%5 = icmp eq %0, %4 : i1" },
      { id: 6, text: "%6 = const 0x1 : i2" },
      { id: 7, text: "%7 = icmp eq %0, %6 : i1" },
      { id: 8, text: "%8 = mux %7, %2, %3 : i4" },
      { id: 9, text: "%9 = mux %5, %1, %8 : i4" },
    ],
    note: "Each branch runs on its own copy of the state, and the copies merge with a chain of mux in source order: the first match is the outermost mux.",
  },
  {
    label: "case with default",
    source: `always_comb begin
  case (sel)
    2'd0: y_case = a;
    2'd1: y_case = b;
    2'd2, 2'd3: y_case = c;
    default: y_case = 4'd0;
  endcase
end`,
    ops: [
      ...COMB_INPUTS,
      { id: 10, text: "%10 = const 0x0 : i2" },
      { id: 11, text: "%11 = icmp eq %0, %10 : i1" },
      { id: 12, text: "%12 = const 0x1 : i2" },
      { id: 13, text: "%13 = icmp eq %0, %12 : i1" },
      { id: 14, text: "%14 = const 0x2 : i2" },
      { id: 15, text: "%15 = icmp eq %0, %14 : i1" },
      { id: 16, text: "%16 = const 0x3 : i2" },
      { id: 17, text: "%17 = icmp eq %0, %16 : i1" },
      { id: 18, text: "%18 = or %15, %17 : i1" },
      { id: 19, text: "%19 = const 0x0 : i4" },
      { id: 20, text: "%20 = mux %18, %3, %19 : i4" },
      { id: 21, text: "%21 = mux %13, %2, %20 : i4" },
      { id: 22, text: "%22 = mux %11, %1, %21 : i4" },
    ],
    note: "One compare per item value. An item with two values ORs its compares. The default is the innermost else.",
  },
  {
    label: "unique case",
    source: `always_comb begin
  unique case (sel)
    2'd0: y_unique = a;
    2'd1: y_unique = b;
    2'd2: y_unique = c;
    2'd3: y_unique = 4'd0;
  endcase
end`,
    ops: [
      ...COMB_INPUTS,
      { id: 23, text: "%23 = const 0x0 : i2" },
      { id: 24, text: "%24 = icmp eq %0, %23 : i1" },
      { id: 25, text: "%25 = const 0x1 : i2" },
      { id: 26, text: "%26 = icmp eq %0, %25 : i1" },
      { id: 27, text: "%27 = const 0x2 : i2" },
      { id: 28, text: "%28 = icmp eq %0, %27 : i1" },
      { id: 29, text: "%29 = const 0x3 : i2" },
      { id: 30, text: "%30 = icmp eq %0, %29 : i1" },
      { id: 31, text: "%31 = const 0x0 : i4" },
      { id: 32, text: "%32 = concat %30, %28, %26, %24 : i4" },
      { id: 33, text: "%33 = onehot_mux %32, %1, %2, %3, %31 : i4" },
    ],
    note: "A unique case merges with one onehot_mux over the match bits. The first operand of a concat is the most significant bit, so the compares appear from the last item to the first, and item 0 selects the first data value.",
  },
  {
    label: "priority if",
    source: `always_comb begin
  priority if (sel[0]) y_prio = a;
  else if (sel[1]) y_prio = b;
  else y_prio = c;
end`,
    ops: [
      ...COMB_INPUTS,
      { id: 34, text: "%34 = extract %0, 0 : i1" },
      { id: 35, text: "%35 = extract %0, 1 : i1" },
      { id: 36, text: "%36 = mux %35, %2, %3 : i4" },
      { id: 37, text: "%37 = mux %34, %1, %36 : i4" },
    ],
    note: "A priority selection merges like a plain one, with a chain of mux. A bit select is an extract.",
  },
  {
    label: "register, async reset",
    source: `always_ff @(posedge clk or negedge rst_n) begin
  if (!rst_n) q <= 8'd0;
  else if (en) q <= d;
end`,
    ops: [
      { id: 0, text: '%0 = input "clk" : i1' },
      { id: 1, text: '%1 = input "rst_n" : i1' },
      { id: 2, text: '%2 = input "en" : i1' },
      { id: 3, text: '%3 = input "d" : i8' },
      { id: 4, text: "%4 = const 0x0 : i8" },
      { id: 5, text: "%5 = not %1 : i1" },
      { id: 6, text: "%6 = mux %2, %3, %7 : i8" },
      { id: 7, text: "%7 = reg \"q[7:0]\" %0, %6 rst async %5, %4 : i8" },
    ],
    note: "The active-low reset is a not on the control. The enable becomes a mux that feeds the register its own output, so %6 reads %7 and the register closes the loop.",
  },
];

/** The value numbers that an op line reads. */
function uses(text: string): number[] {
  const rhs = text.slice(text.indexOf("=") + 1);
  const out: number[] = [];
  for (const m of rhs.matchAll(/%(\d+)/g)) out.push(Number(m[1]));
  return out;
}

export default function LoweringExamples() {
  const [ready, setReady] = useState(false);
  const [which, setWhich] = useState(0);
  const [shown, setShown] = useState(EXAMPLES[0].ops.length);
  const [picked, setPicked] = useState<number | null>(null);
  const id = useId();
  useEffect(() => setReady(true), []);

  const ex = EXAMPLES[which];
  const choose = (i: number) => {
    setWhich(i);
    setShown(EXAMPLES[i].ops.length);
    setPicked(null);
  };
  const used = picked === null ? [] : uses(ex.ops.find((o) => o.id === picked)?.text ?? "");

  return (
    <figure className="figure not-content">
      {ready && (
        <div className="figure-controls" role="group" aria-label="Example procedure">
          {EXAMPLES.map((e, i) => (
            <button key={e.label} type="button" aria-pressed={i === which} onClick={() => choose(i)}>
              {e.label}
            </button>
          ))}
        </div>
      )}
      <div className="fig-split">
        <div>
          <p className="fig-note">SystemVerilog</p>
          <pre className="fig-code">{ex.source}</pre>
        </div>
        <div>
          <p className="fig-note">Word IR, operands first</p>
          <ul className="fig-ops" aria-label="Word IR ops">
            {ex.ops.map((o, i) => {
              const cls = {
                "data-dim": ready && i >= shown ? "true" : undefined,
                "data-use": used.includes(o.id) ? "true" : undefined,
                "data-cur": picked === o.id ? "true" : undefined,
              };
              return (
                <li key={o.id} {...cls}>
                  {ready ? (
                    <button type="button" aria-pressed={picked === o.id} onClick={() => setPicked(picked === o.id ? null : o.id)}>
                      {o.text}
                    </button>
                  ) : (
                    o.text
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      </div>
      {ready && (
        <div className="figure-controls">
          <label htmlFor={`${id}-step`}>
            ops shown {shown} of {ex.ops.length}
          </label>
          <input
            id={`${id}-step`}
            type="range"
            min={1}
            max={ex.ops.length}
            value={shown}
            onChange={(e) => setShown(Number(e.target.value))}
          />
        </div>
      )}
      <p className="sr-only" aria-live="polite">
        {ready && picked !== null ? `Op %${picked} reads ${used.map((u) => `%${u}`).join(", ") || "nothing"}.` : ""}
      </p>
      <figcaption>
        {ex.note} Select an op to mark the values it reads; the slider dims the ops that come later in
        creation order. The ops are the recorded lowering of the fixtures, with the same value numbers, so the numbers have gaps. Left out are the source spans, the output ops, and the other procedures of each fixture (for ff_async_reset, the register on the falling clock edge).
      </figcaption>
    </figure>
  );
}
