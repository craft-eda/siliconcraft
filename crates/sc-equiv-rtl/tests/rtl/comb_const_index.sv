// A local counter that is a constant on every path indexes the writes of the block: the index
// is read at its place (10.4.1), so each write is to one element (the snitch_cluster shape).
// `w` is not a constant on every path (it depends on `c`), so its write stays a write at a
// computed index, and so does an index that is the same constant with an x bit on every path.
module comb_const_index #(
    parameter bit A = 1'b1,
    parameter bit B = 1'b0
) (
    input  logic       c,
    input  logic [3:0] d0,
    input  logic [3:0] d1,
    input  logic [3:0] d2,
    input  logic [3:0] d3,
    output logic [11:0] yo,
    output logic [7:0]  zo,
    output logic [7:0]  qo,
    output logic [11:0] ro
);
  logic [3:0] r [3];
  assign ro = {r[2], r[1], r[0]};
  logic [3:0] q [2];
  assign qo = {q[1], q[0]};
  logic [3:0] y [3];
  logic [3:0] z [2];
  assign yo = {y[2], y[1], y[0]};
  assign zo = {z[1], z[0]};
  always_comb begin
    automatic int unsigned i;
    i = 0;
    y[i] = d0; i++;
    if (A) begin
      y[i] = d1; i++;
    end
    if (B) begin
      y[i] = d3; i++;
    end
    if (A) y[i] = d2;
  end

  always_comb begin
    automatic int unsigned w;
    w = 0;
    if (c) w = 1;
    z[0] = d1;
    z[1] = d1;
    z[w] = d0;
  end

  // A constant index outside the array writes nothing (7.4.5).
  always_comb begin
    automatic int unsigned j;
    j = 0;
    r[j] = d0; j++;
    r[j] = d1; j++;
    r[j] = d2; j++;
    if (c) r[j] = d3;
  end

  // A constant with an x bit is no index of one element: the write merges the elements the
  // index can name.
  always_comb begin
    automatic logic v;
    v = 1'bx;
    q[0] = d1;
    q[1] = d1;
    q[v] = d0;
  end
endmodule
