// The standard clock gate: a latch transparent while the clock is low holds the enable, and the
// gated clock is the clock and the latch output. A register runs on the gated clock.
module ff_gate (
    input  logic       clk_i,
    input  logic       en_i,
    input  logic       test_en_i,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic en_latch;
  logic gclk;
  always_latch begin
    if (!clk_i) en_latch = en_i | test_en_i;
  end
  assign gclk = clk_i & en_latch;
  always_ff @(posedge gclk) q <= d;
endmodule
