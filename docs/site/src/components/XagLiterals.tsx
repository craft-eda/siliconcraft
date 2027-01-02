// An XOR-AND graph of a full adder, with a complement bit per edge. A literal is
// `node << 1 | complement` (`Lit`, `crates/craft-bit/src/lit.rs`); an `and` computes the AND and an
// `xor` the XOR of its two literals; the fanins of both are sorted by literal
// (`crates/craft-bit/src/ir.rs`). The server renders the graph with no complemented edge, so the
// figure reads without JavaScript; the checkboxes appear when the script runs. The node numbers
// belong to this figure; node 0 is the constant 0 and is not drawn.

import { useEffect, useId, useRef, useState } from "react";

type Kind = "input" | "and" | "xor";

interface Node {
  id: number;
  kind: Kind;
  name: string;
  /** Source node of each fanin. */
  fanin?: [number, number];
}

const NODES: Node[] = [
  { id: 1, kind: "input", name: "a" },
  { id: 2, kind: "input", name: "b" },
  { id: 3, kind: "input", name: "cin" },
  { id: 4, kind: "xor", name: "a ^ b", fanin: [1, 2] },
  { id: 5, kind: "xor", name: "sum", fanin: [4, 3] },
  { id: 6, kind: "xor", name: "a ^ cin", fanin: [1, 3] },
  { id: 7, kind: "and", name: "(a ^ b) & (a ^ cin)", fanin: [4, 6] },
  { id: 8, kind: "xor", name: "carry", fanin: [7, 1] },
];
const OUTPUTS = [
  { name: "sum", node: 5 },
  { name: "carry", node: 8 },
];

/** The flags: one per fanin of each gate, in the order of `NODES`, then one per output. */
const EDGES: { key: string; label: string }[] = [
  ...NODES.flatMap((n) => (n.fanin ? n.fanin.map((s, k) => ({ key: `${n.id}.${k}`, label: `node ${n.id} fanin from node ${s}` })) : [])),
  ...OUTPUTS.map((o) => ({ key: `out.${o.name}`, label: `output ${o.name}` })),
];

export default function XagLiterals() {
  const [ready, setReady] = useState(false);
  const [flags, setFlags] = useState<Record<string, boolean>>({});
  const changed = useRef(false);
  const id = useId();
  useEffect(() => setReady(true), []);

  const flag = (k: string) => (flags[k] ? 1 : 0);
  const lit = (src: number, key: string) => (src << 1) | flag(key);

  // Evaluate all eight input combinations.
  const rows = Array.from({ length: 8 }, (_, m) => {
    const val: Record<number, number> = { 1: m & 1, 2: (m >> 1) & 1, 3: (m >> 2) & 1 };
    for (const n of NODES) {
      if (!n.fanin) continue;
      const [x, y] = n.fanin.map((s, k) => val[s] ^ flag(`${n.id}.${k}`));
      val[n.id] = n.kind === "and" ? x & y : x ^ y;
    }
    const outs = OUTPUTS.map((o) => val[o.node] ^ flag(`out.${o.name}`));
    return { a: m & 1, b: (m >> 1) & 1, c: (m >> 2) & 1, outs };
  });
  const plain = rows.every((r) => r.outs[0] === (r.a ^ r.b ^ r.c) && r.outs[1] === ((r.a & r.b) | (r.a & r.c) | (r.b & r.c)));
  const toggle = (k: string) => {
    changed.current = true;
    setFlags({ ...flags, [k]: !flags[k] });
  };

  return (
    <figure className="figure not-content">
      <table>
        <caption className="sr-only">Nodes of the XOR-AND graph of a full adder</caption>
        <thead>
          <tr>
            <th scope="col">Node</th>
            <th scope="col">Kind</th>
            <th scope="col">Fanin literals, sorted</th>
            <th scope="col">Meaning</th>
          </tr>
        </thead>
        <tbody>
          {NODES.map((n) => {
            const fan = n.fanin ? n.fanin.map((s, k) => lit(s, `${n.id}.${k}`)).sort((p, q) => p - q) : [];
            return (
              <tr key={n.id}>
                <td>{n.id}</td>
                <td>{n.kind}</td>
                <td>{n.fanin ? fan.join(", ") : "none"}</td>
                <td>{n.name}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
      <table>
        <caption className="sr-only">Outputs of the XOR-AND graph</caption>
        <thead>
          <tr>
            <th scope="col">Output</th>
            <th scope="col">Literal</th>
            <th scope="col">Driver</th>
          </tr>
        </thead>
        <tbody>
          {OUTPUTS.map((o) => (
            <tr key={o.name}>
              <td>{o.name}</td>
              <td>{lit(o.node, `out.${o.name}`)}</td>
              <td>{`node ${o.node}${flag(`out.${o.name}`) ? ", complemented" : ""}`}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {ready && (
        <fieldset className="figure-controls fig-fieldset">
          <legend className="fig-note">Complement bit of an edge (literal = node * 2 + bit)</legend>
          {EDGES.map((e) => (
            <label key={e.key} htmlFor={`${id}-${e.key}`}>
              <input id={`${id}-${e.key}`} type="checkbox" checked={!!flags[e.key]} onChange={() => toggle(e.key)} />{" "}
              {e.label}: {flags[e.key] ? "complemented" : "plain"}
            </label>
          ))}
          <button type="button"  onClick={() => {
              changed.current = true;
              setFlags({});
            }}>
            Clear all
          </button>
        </fieldset>
      )}
      <table>
        <caption className="sr-only">Truth table of the two outputs</caption>
        <thead>
          <tr>
            <th scope="col">a</th>
            <th scope="col">b</th>
            <th scope="col">cin</th>
            <th scope="col">sum</th>
            <th scope="col">carry</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r, i) => (
            <tr key={i}>
              <td>{r.a}</td>
              <td>{r.b}</td>
              <td>{r.c}</td>
              <td>{r.outs[0]}</td>
              <td>{r.outs[1]}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="sr-only" aria-live="polite">
        {ready && changed.current ? (plain ? "The outputs are the sum and the carry of a full adder." : "The outputs differ from a full adder.") : ""}
      </p>
      <figcaption>
        {plain
          ? "With no complement bit set, the graph is a full adder: sum is a ^ b ^ cin and carry is the majority."
          : "A complement bit inverts the signal an edge carries, so the function changes."}{" "}
        The builder pushes the complement of an xor into the literal it returns, so a built xor has
        uncomplemented fanins; an edit can store a complemented one, and the xor still computes the
        XOR of its two literals. The node numbers are the figure's own: the builder does not hash or
        merge nodes.
      </figcaption>
    </figure>
  );
}
