// One net as `timing.write_spef` hands it to `sc_io::spef::write_spef_string`. The Steiner tree
// has the driver and two sinks as pins (tree nodes 0 to 2) and one Steiner point (tree node 3).
// `RcTree::build` (sc-timing, wire/elmore.rs) numbers the nodes in tree edge order, puts half of
// each edge capacitance on both of its nodes and gives each edge one resistor; `records`
// (sc-app, timing/write_spef.rs) writes one capacitor per RC node and one resistor per edge from
// the parent. The tree is the one the builder gives for these pins: `root`
// (sc-timing, wire/steiner/mod.rs) visits the children of a node in (x, y) order, so the edges
// are (0,3), (3,2), (3,1). The text follows `write_spef_string`, `write_net` and `escape` (sc-io,
// spef/write.rs). The unit RC is an example with exact binary fractions, so the numbers read
// without rounding.

import { useEffect, useId, useState } from "react";

const H = { r: 0.125, c: 0.125 }; // example kOhm and fF per um, horizontal
const V = { r: 0.25, c: 0.25 }; // example kOhm and fF per um, vertical
const CELL = "sky130_fd_sc_hd__buf_1";

interface Pin {
  inst: string;
  pin: string;
  dir: "I" | "O";
  x: number;
  y: number;
}
/** The pins in tree node order; the instances are in name order, as `*NAME_MAP` numbers them. */
const PINS: Pin[] = [
  { inst: "u1", pin: "X", dir: "O", x: 0, y: 0 },
  { inst: "u2", pin: "A", dir: "I", x: 12, y: 4 },
  { inst: "u3", pin: "A", dir: "I", x: 12, y: -2 },
];

interface Net {
  label: string;
  name: string;
  bit: number | null;
}
const SX = 12; // the Steiner point of the builder's tree for these pins is at (12, 0)
const NETS: Net[] = [
  { label: "n1", name: "n1", bit: null },
  { label: "bit 1 of g[2].q", name: "g[2].q", bit: 1 },
];

/** `escape` of write.rs for a name without a backslash. */
function esc(name: string, brackets: boolean): string {
  let out = "";
  for (const c of name) {
    const plain = /[A-Za-z0-9_/]/.test(c) || (!brackets && (c === "[" || c === "]"));
    out += plain ? c : "\\" + c;
  }
  return out;
}

/** The written number: `-0.0` is `0`; JS and Rust both print the shortest text that reads back. */
const num = (v: number) => String(v === 0 ? 0 : v);

const netText = (net: Net) => esc(net.name, true) + (net.bit === null ? "" : `[${net.bit}]`);

/** The SPEF text of the tree with the Steiner point at (SX, 0). */
function build(net: Net, map: boolean) {
  const text = netText(net);
  // Tree nodes: 0 driver, 1 and 2 sinks, 3 Steiner point. Edges (parent, child) in preorder.
  const xy: [number, number][] = [...PINS.map((p) => [p.x, p.y] as [number, number]), [SX, 0]];
  const edges: [number, number][] = [
    [0, 3],
    [3, 2],
    [3, 1],
  ];
  // RC node k is the child of the (k-1)-th edge; RC node 0 is the root.
  const order = [0, ...edges.map((e) => e[1])];
  const rcOf: number[] = [];
  order.forEach((t, k) => (rcOf[t] = k));
  const parent = [0, ...edges.map((e) => rcOf[e[0]])];
  const r = [0];
  const c = order.map(() => 0);
  edges.forEach(([p, ch], i) => {
    const dx = Math.abs(xy[p][0] - xy[ch][0]);
    const dy = Math.abs(xy[p][1] - xy[ch][1]);
    const er = H.r * dx + V.r * dy;
    const ec = H.c * dx + V.c * dy;
    r.push(er);
    c[i + 1] += 0.5 * ec;
    c[rcOf[p]] += 0.5 * ec;
  });
  // The instances are numbered after the nets (one here), in name order.
  const instId = (inst: string) => 2 + PINS.findIndex((p) => p.inst === inst);
  const node = (t: number) => {
    if (t < PINS.length) {
      const p = PINS[t];
      return map ? `*${instId(p.inst)}:${p.pin}` : `${p.inst}:${p.pin}`;
    }
    return map ? `*1:${t - PINS.length + 1}` : `${text}:${t - PINS.length + 1}`;
  };
  const total = c.reduce((a, b) => a + b, 0);
  const lines: string[] = [
    '*SPEF "ieee 1481-1999"',
    '*DESIGN "top"',
    '*DATE "1970-01-01 00:00:00"',
    '*VENDOR "SiliconCraft"',
    '*PROGRAM "SiliconCraft"',
    '*VERSION "1.0"',
    '*DESIGN_FLOW "NAME_SCOPE LOCAL" "PIN_CAP NONE"',
    "*DIVIDER /",
    "*DELIMITER :",
    "*BUS_DELIMITER []",
    "*T_UNIT 1 PS",
    "*C_UNIT 1 FF",
    "*R_UNIT 1 KOHM",
    "*L_UNIT 1 HENRY",
  ];
  if (map) {
    lines.push("", "*NAME_MAP", `*1 ${text}`);
    PINS.forEach((p) => lines.push(`*${instId(p.inst)} ${p.inst}`));
  }
  lines.push("", `*D_NET ${map ? "*1" : text} ${num(total)}`, "*CONN");
  PINS.forEach((p) =>
    lines.push(`*I ${map ? `*${instId(p.inst)}` : p.inst}:${p.pin} ${p.dir} *C ${p.x} ${p.y} *D ${CELL}`),
  );
  lines.push("*CAP");
  order.forEach((t, k) => lines.push(`${k + 1} ${node(t)} ${num(c[k])}`));
  lines.push("*RES");
  for (let k = 1; k < order.length; k++) {
    lines.push(`${k} ${node(order[parent[k]])} ${node(order[k])} ${num(r[k])}`);
  }
  lines.push("*END");
  return { text: lines.join("\n"), xy, edges, order, total };
}

export default function SpefNet() {
  const [net, setNet] = useState(0);
  const [map, setMap] = useState(false);
  const [ready, setReady] = useState(false);
  const [touched, setTouched] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);
  const b = build(NETS[net], map);

  // Drawing: x 0..12 um to 30..270 px, y -2..4 um (up is positive, 4 at the top).
  const px = (x: number) => 25 + x * 18;
  const py = (y: number) => 25 + (4 - y) * 20;
  const names = ["u1:X", "u2:A", "u3:A", ""];
  const change = (f: () => void) => () => {
    setTouched(true);
    f();
  };
  const internal = map ? "*1:1" : `${netText(NETS[net])}:1`;

  return (
    <figure className="figure not-content">
      <div className="fig-split">
        <svg
          viewBox="0 0 300 175"
          role="img"
          aria-label={`Steiner tree of one net: driver u1:X at 0,0, a Steiner point at ${SX},0, sinks u2:A at 12,4 and u3:A at 12,-2. Resistors R1 to R3 are the edges, drawn as horizontal then vertical segments.`}
        >
          {b.edges.map(([p, ch], i) => {
            const [x1, y1] = b.xy[p];
            const [x2, y2] = b.xy[ch];
            const dx = Math.abs(x1 - x2);
            const dy = Math.abs(y1 - y2);
            // Horizontal first, then vertical, as the segments of the tree are.
            const label = [dx > 0 ? `${dx}h` : "", dy > 0 ? `${dy}v` : ""].filter(Boolean).join(" ");
            return (
              <g key={i}>
                <polyline
                  points={`${px(x1)},${py(y1)} ${px(x2)},${py(y1)} ${px(x2)},${py(y2)}`}
                  fill="none"
                  stroke="var(--sl-color-gray-3)"
                  strokeWidth={2}
                />
                <text
                  x={dx > 0 ? (px(x1) + px(x2)) / 2 : px(x2) + 8}
                  y={dx > 0 ? py(y1) - 6 : (py(y1) + py(y2)) / 2}
                  fontSize={11}
                  textAnchor={dx > 0 ? "middle" : "start"}
                  fill="var(--sl-color-text-accent)"
                >
                  {`R${i + 1} ${label}`}
                </text>
              </g>
            );
          })}
          {b.xy.map(([x, y], t) => (
            <g key={t}>
              <circle
                cx={px(x)}
                cy={py(y)}
                r={5}
                fill={t === 3 ? "var(--sl-color-bg)" : "var(--sl-color-text-accent)"}
                stroke="var(--sl-color-text-accent)"
                strokeWidth={2}
              />
              <text x={px(x)} y={py(y) + 18} fontSize={11} textAnchor="middle" fill="var(--sl-color-white)">
                {names[t]}
              </text>
            </g>
          ))}
        </svg>
        <pre className="fig-code" tabIndex={0} role="region" aria-label="SPEF text of the net">
          <code>{b.text}</code>
        </pre>
      </div>
      {ready && (
        <div className="figure-controls">
          <label htmlFor={`${id}-net`}>Net</label>
          <select
            id={`${id}-net`}
            value={net}
            onChange={(e) => change(() => setNet(Number(e.target.value)))()}
          >
            {NETS.map((n, i) => (
              <option key={n.label} value={i}>
                {n.label}
              </option>
            ))}
          </select>
          <label>
            <input type="checkbox" checked={map} onChange={(e) => change(() => setMap(e.target.checked))()} /> Name
            map
          </label>
        </div>
      )}
      <p className="figure-stats" aria-live={touched ? "polite" : undefined}>
        {b.order.length} capacitors sum to {num(b.total)} fF, the total of <code>*D_NET</code>; {b.edges.length}{" "}
        resistors. The Steiner point is the node <code>{internal}</code>.
      </p>
      <figcaption>
        The tree is the one the builder returns for these three pins, with the Steiner point at (12, 0); the pins and the net are an example. The driver and the two sinks are pins; the Steiner point is an internal node.
        Each edge is one resistor from its parent, and half of the capacitance of an edge sits on each of its
        two nodes. The unit RC is an example (horizontal 0.125 kOhm and 0.125 fF per um, vertical 0.25 and
        0.25); the command takes it from the technology. An edge is split into its horizontal and vertical parts, which use their own unit RC. Pin capacitances, coupling capacitors and the{" "}
        <code>*PORTS</code> section (this net has no port) are not shown. <code>timing.write_spef</code> never turns the name map on; the checkbox shows the writer option.
      </figcaption>
    </figure>
  );
}
