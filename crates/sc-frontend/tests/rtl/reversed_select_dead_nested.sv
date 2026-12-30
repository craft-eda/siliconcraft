// The selects of `reversed_select_dead` in nested forms: with `W = 0` and `V = 0` each of them is
// against the declared direction and in a branch that is never evaluated.
module reversed_select_dead_nested #(
    parameter int W = 0,
    parameter int V = 0
) (
    input  logic       clk,
    input  logic [3:0] x,
    input  logic [3:0] a,
    input  logic [3:0] b,
    input  logic [0:3] r,
    input  logic [3:0] m[0:3],
    output logic [3:0] both_ways,
    output logic [4:0] sum,
    output logic [3:0] right_arm,
    output logic [3:0] ascending,
    output logic [3:0] table_part,
    output logic       short_and,
    output logic       short_or,
    output logic [3:0] slice[0:1],
    output logic [3:0] in_call,
    output logic [3:0] else_arm,
    output logic [3:0] part_write,
    output logic [3:0] q
);
  localparam logic [3:0][1:0] P = 8'h1b;

  // A dead arm inside a dead arm and inside a live one.
  assign both_ways = W > 0 ? (a[0] ? x[W-1:0] : a) : (V > 0 ? x[V-1:0] : b);
  // The live arm takes the width of the sum, so the carry stays.
  assign sum = a + (W > 0 ? x[W-1:0] : b);
  assign right_arm = W == 0 ? a : x[W-1:0];
  assign ascending = W > 0 ? r[0:W-1] : a;
  assign table_part = W > 0 ? P[W-1:0] : a;
  assign short_and = W > 0 && x[W-1:0] == a[1:0];
  assign short_or = W == 0 || x[W-1:0] == a[1:0];

  function automatic logic [3:0] pick(input logic [3:0] v);
    if (W > 0) return v[W-1:0];
    return ~v;
  endfunction
  assign in_call = pick(a);

  always_comb begin
    if (W > 0) begin
      if (a[0]) else_arm = x[W-1:0];
      else else_arm = a;
    end else begin
      else_arm = b;
      if (V > 0) begin : named
        logic [3:0] t;
        t = x[V-1:0];
        else_arm = t;
      end
    end
  end

  always_comb
    if (W > 0) slice = m[0:W-1];
    else slice = m[2:3];

  always_comb begin
    part_write = a;
    if (W > 0) part_write[W-1:0] = x[1:0];
  end

  always_ff @(posedge clk)
    if (W > 0) q <= x[W-1:0];
    else q <= a;
endmodule
