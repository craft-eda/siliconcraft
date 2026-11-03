// A two-bit operand compared with zero is not "the clock is 0": refused.
module ff_gate_bad_wide (
    input  logic [1:0] clk_w,
    input  logic       en_i,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic en_latch;
  logic gclk;
  always_latch begin
    if (clk_w == 1'b0) en_latch = en_i;
  end
  assign gclk = clk_w[0] & en_latch;
  always_ff @(posedge gclk) q <= d;
endmodule
