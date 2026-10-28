// How `sc_io::bookshelf::masters` groups nodes (crates/sc-io/src/bookshelf/masters.rs): the pins
// of a node are its net pins in `.nets` order, each with direction and offset (a missing offset
// is (0, 0)); two nodes share a master when size, kind and that ordered list are equal; masters
// are numbered by their first node in `.nodes` order; `pin_of[n][k]` is the number `i` of the
// master pin `p<i>` that pin `k` of net `n` uses. The design is a small example.

import { useEffect, useId, useState } from "react";

type Dir = "I" | "O" | "B";
type Kind = "movable" | "terminal" | "terminal_NI";
interface Node {
  name: string;
  size: [number, number];
  kind: Kind;
}
interface NetPin {
  node: string;
  dir: Dir;
  offset: [number, number] | null;
}
interface Net {
  name: string;
  pins: NetPin[];
}

const NODES: Node[] = [
  { name: "a", size: [4, 8], kind: "movable" },
  { name: "b", size: [4, 8], kind: "movable" },
  { name: "c", size: [4, 8], kind: "movable" },
  { name: "d", size: [6, 8], kind: "movable" },
  { name: "t", size: [10, 10], kind: "terminal" },
];
const NETS: Net[] = [
  {
    name: "n0",
    pins: [
      { node: "t", dir: "O", offset: null },
      { node: "a", dir: "I", offset: [-1, 0] },
      { node: "b", dir: "I", offset: [-1, 0] },
      { node: "c", dir: "I", offset: [-1, 0] },
      { node: "d", dir: "I", offset: [-1, 0] },
    ],
  },
  {
    name: "n1",
    pins: [
      { node: "a", dir: "O", offset: [1, 0] },
      { node: "b", dir: "O", offset: [1, 0] },
      { node: "c", dir: "O", offset: [1, 0] },
      { node: "d", dir: "O", offset: [1, 0] },
    ],
  },
];

interface Edit {
  label: string;
  apply: (nodes: Node[], nets: Net[]) => [Node[], Net[]];
}
const EDITS: Edit[] = [
  { label: "No change", apply: (n, e) => [n, e] },
  {
    label: "Output of c has no offset",
    apply: (n, e) => [
      n,
      e.map((x) => ({
        ...x,
        pins: x.pins.map((p) => (p.node === "c" && p.dir === "O" ? { ...p, offset: null } : p)),
      })),
    ],
  },
  {
    label: "b is 4 by 9",
    apply: (n, e) => [n.map((x) => (x.name === "b" ? { ...x, size: [4, 9] as [number, number] } : x)), e],
  },
  {
    label: "n1 lists b twice",
    apply: (n, e) => [
      n,
      e.map((x) =>
        x.name === "n1"
          ? { ...x, pins: [...x.pins.slice(0, 2), x.pins[1], ...x.pins.slice(2)] }
          : x,
      ),
    ],
  },
  { label: "t is terminal_NI", apply: (n, e) => [n.map((x) => (x.name === "t" ? { ...x, kind: "terminal_NI" as Kind } : x)), e] },
  { label: ".nets in the other order", apply: (n, e) => [n, [...e].reverse()] },
];

const off = (o: [number, number] | null) => (o === null ? "(0, 0)" : `(${o[0]}, ${o[1]})`);

/** The grouping of `masters()`. */
function group(nodes: Node[], nets: Net[]) {
  const pins: Map<string, { dir: Dir; offset: [number, number] }[]> = new Map(nodes.map((n) => [n.name, []]));
  const pinOf: number[][] = nets.map((net) =>
    net.pins.map((p) => {
      const list = pins.get(p.node)!;
      list.push({ dir: p.dir, offset: p.offset ?? [0, 0] });
      return list.length - 1;
    }),
  );
  const keys = new Map<string, number>();
  const of: number[] = nodes.map((n) => {
    // -0 and 0 are one value in the key, as `bits` adds 0.0.
    const key = JSON.stringify([n.size, n.kind, pins.get(n.name)!.map((p) => [p.dir, p.offset[0] + 0, p.offset[1] + 0])]);
    if (!keys.has(key)) keys.set(key, keys.size);
    return keys.get(key)!;
  });
  return { pins, pinOf, of, count: keys.size };
}

export default function BookshelfMasters() {
  const [edit, setEdit] = useState(0);
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);
  const [nodes, nets] = EDITS[edit].apply(NODES, NETS);
  const g = group(nodes, nets);
  const base = group(NODES, NETS);

  return (
    <figure className="figure not-content">
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">Nodes, their pin lists and the master each node gets</caption>
          <thead>
            <tr>
              <th scope="col">Node</th>
              <th scope="col">Size</th>
              <th scope="col">Kind</th>
              <th scope="col">Pin list (direction, offset)</th>
              <th scope="col">Master</th>
            </tr>
          </thead>
          <tbody>
            {nodes.map((n, i) => {
              const first = g.of.indexOf(g.of[i]) === i;
              return (
                <tr key={n.name} className={first ? "is-on" : undefined}>
                  <th scope="row">{n.name}</th>
                  <td>
                    {n.size[0]} by {n.size[1]}
                  </td>
                  <td>{n.kind}</td>
                  <td>
                    <code>
                      {g.pins
                        .get(n.name)!
                        .map((p, k) => `p${k} ${p.dir} (${p.offset[0]}, ${p.offset[1]})`)
                        .join("; ")}
                    </code>
                  </td>
                  <td>
                    <code>m{g.of[i]}</code>
                    {first ? " (first node)" : ""}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <div className="figure-scroll">
        <table>
          <caption className="sr-only">The nets and the master pin of each net pin</caption>
          <thead>
            <tr>
              <th scope="col">Net</th>
              <th scope="col">Net pins, in .nets order</th>
              <th scope="col">pin_of</th>
            </tr>
          </thead>
          <tbody>
            {nets.map((n, ni) => (
              <tr key={n.name}>
                <th scope="row">{n.name}</th>
                <td>
                  <code>{n.pins.map((p) => `${p.node} ${p.dir} ${off(p.offset)}`).join("; ")}</code>
                </td>
                <td>
                  <code>[{g.pinOf[ni].join(", ")}]</code>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {ready && (
        <div className="figure-controls">
          <label htmlFor={`${id}-edit`}>Change the design</label>
          <select
            id={`${id}-edit`}
            value={edit}
            onChange={(e) => {
              setTouched(true);
              setEdit(Number(e.target.value));
            }}
          >
            {EDITS.map((x, i) => (
              <option key={x.label} value={i}>
                {x.label}
              </option>
            ))}
          </select>
        </div>
      )}
      <p className="figure-stats" aria-live={touched ? "polite" : undefined}>
        {nodes.length} nodes give {g.count} {g.count === 1 ? "master" : "masters"}
        {edit === 0 ? "" : ` (${base.count} without the change)`}.
      </p>
      <figcaption>
        Rows marked as first nodes are the node that makes the master; its number is the order of first
        appearance in <code>.nodes</code>. A pin of the master is named <code>p&lt;i&gt;</code> by the order of the
        net pins of the node. A missing offset reads as (0, 0). The example is small and invented; the real counts are in the tables below.
      </figcaption>
    </figure>
  );
}
