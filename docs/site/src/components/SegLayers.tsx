// Route segments in `sc-db`: one `SegTable` with the columns net, layer, a, b, width and alive.
// `Design::segs_by_layer` derives `SegsByLayer` from the live rows: `layers`, the distinct layers
// that have a live segment in ascending order, and a `Csr` (`offsets`, `items`) whose row `i`
// holds the segment IDs of `layers[i]` in ID order. The server renders all segments live; a
// checkbox per segment appears when the script runs and recomputes the derived arrays.

import { useEffect, useId, useState } from "react";

interface Seg {
  net: number;
  layer: number;
  a: [number, number];
  b: [number, number];
  width: number;
}

const GRID = 100;
// Every segment is horizontal or vertical (a and b share an X or a Y) and at least 1 wide.
const SEGS: Seg[] = [
  { net: 0, layer: 1, a: [0, 10], b: [60, 10], width: 2 },
  { net: 0, layer: 3, a: [60, 10], b: [60, 50], width: 2 },
  { net: 1, layer: 1, a: [10, 30], b: [40, 30], width: 2 },
  { net: 1, layer: 3, a: [40, 30], b: [40, 80], width: 2 },
  { net: 0, layer: 7, a: [60, 50], b: [90, 50], width: 4 },
  { net: 1, layer: 3, a: [40, 80], b: [80, 80], width: 2 },
];

/** `Design::segs_by_layer`: the layers with a live segment, and a CSR of segment IDs. */
function byLayer(live: boolean[]) {
  const layers = [...new Set(SEGS.filter((_, i) => live[i]).map((s) => s.layer))].sort((x, y) => x - y);
  const offsets = [0];
  const items: number[] = [];
  for (const layer of layers) {
    SEGS.forEach((s, i) => {
      if (live[i] && s.layer === layer) items.push(i);
    });
    offsets.push(items.length);
  }
  return { layers, offsets, items };
}

const ALL_LAYERS = [...new Set(SEGS.map((s) => s.layer))].sort((x, y) => x - y);

// The layers are told apart by line style as well as by colour.
const STYLE = [
  { stroke: "var(--sl-color-text-accent)", dash: undefined },
  { stroke: "var(--sl-color-white)", dash: "6 3" },
  { stroke: "var(--sl-color-gray-2)", dash: "1 3" },
];

export default function SegLayers() {
  const [live, setLive] = useState<boolean[]>(SEGS.map(() => true));
  const [ready, setReady] = useState(false);
  const id = useId();
  useEffect(() => setReady(true), []);

  const d = byLayer(live);
  const summary =
    `layers [${d.layers.join(", ")}], offsets [${d.offsets.join(", ")}], items [${d.items.join(", ")}]`;
  const flip = (i: number) => setLive((l) => l.map((v, k) => (k === i ? !v : v)));
  const pad = 8;
  const y = (v: number) => GRID - v;

  return (
    <figure className="figure not-content">
      <svg
        viewBox={`${-pad} ${-pad} ${GRID + 2 * pad} ${GRID + 2 * pad}`}
        role="img"
        aria-label={`Route segments of two nets. ${summary}`}
      >
        {SEGS.map((s, i) => {
          if (!live[i]) return null;
          const style = STYLE[ALL_LAYERS.indexOf(s.layer)];
          return (
            <g key={i}>
              <line
                x1={s.a[0]}
                y1={y(s.a[1])}
                x2={s.b[0]}
                y2={y(s.b[1])}
                stroke={style.stroke}
                strokeDasharray={style.dash}
                strokeWidth={s.width}
              />
              <text
                x={(s.a[0] + s.b[0]) / 2 + 2}
                y={y((s.a[1] + s.b[1]) / 2) - 3}
                fontSize={6}
                fill="var(--sl-color-white)"
              >
                {i}
              </text>
            </g>
          );
        })}
      </svg>
      <table>
        <caption className="sr-only">The segment table</caption>
        <thead>
          <tr>
            <th scope="col">Seg</th>
            <th scope="col">net</th>
            <th scope="col">layer</th>
            <th scope="col">a</th>
            <th scope="col">b</th>
            <th scope="col">width</th>
            <th scope="col">alive</th>
          </tr>
        </thead>
        <tbody>
          {SEGS.map((s, i) => (
            <tr key={i} className={live[i] ? undefined : "is-dead"}>
              <th scope="row">{i}</th>
              <td>{s.net}</td>
              <td>{s.layer}</td>
              <td>
                ({s.a[0]}, {s.a[1]})
              </td>
              <td>
                ({s.b[0]}, {s.b[1]})
              </td>
              <td>{s.width}</td>
              <td>
                {ready ? (
                  <input
                    type="checkbox"
                    id={`${id}-${i}`}
                    checked={live[i]}
                    aria-label={`Segment ${i} is alive`}
                    onChange={() => flip(i)}
                  />
                ) : (
                  "yes"
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="figure-stats" aria-live="polite">
        SegsByLayer: {summary}.
      </p>
      <figcaption>
        <code>layers</code> lists only layers that have a live segment, so a layer value is never an
        index: the memory depends on the number of segments. Row <code>i</code> of the CSR is{" "}
        <code>items[offsets[i]..offsets[i + 1]]</code>. Clear <code>alive</code> to delete a segment
        and the arrays are rebuilt, as every call of <code>segs_by_layer</code> does. Units are
        database units; the layers are not checked against a library set here.
      </figcaption>
    </figure>
  );
}
