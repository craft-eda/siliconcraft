// One static function called from `always_comb`, `always_ff` and `assign`: each call writes
// the result first, so each lowers like an automatic call.
module static_three_contexts (
    input  logic       clk,
    input  logic [3:0] a,
    output logic [3:0] p,
    output logic [3:0] q,
    output logic [3:0] r
);
  function logic [3:0] inc(input logic [3:0] x);
    inc = x + 4'd1;
  endfunction

  always_comb p = inc(a);
  always_ff @(posedge clk) q <= inc(q);
  assign r = inc(p);
endmodule
