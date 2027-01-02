// A static function (the default) whose variables are written before they are read: one call
// is the same as an automatic one (IEEE 1800-2023 13.3.1). Called from a continuous
// assignment, an always_comb and an always_ff, twice in one block.
module subprog_static (
    input  logic       clk,
    input  logic       rst,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] p,
    output logic [3:0] q,
    output logic [3:0] r,
    output logic [3:0] t
);
  function logic [3:0] inc(input logic [3:0] x);
    logic [3:0] tmp;
    tmp = x + 4'd1;
    inc = tmp;
  endfunction

  always_comb begin
    p = inc(a);
    t = inc(p);
  end
  always_ff @(posedge clk) begin
    if (rst) q <= 4'd0;
    else q <= inc(q);
  end
  assign r = inc(b);
endmodule
