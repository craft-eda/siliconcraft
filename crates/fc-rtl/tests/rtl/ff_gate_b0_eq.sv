// The clock gate latch with the condition `1'b0 == clk_i`.
module ff_gate_b0_eq (
    input  logic       clk_i,
    input  logic       en_i,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic en_latch;
  logic gclk;
  always_latch begin
    if (1'b0 == clk_i) en_latch = en_i;
  end
  assign gclk = clk_i & en_latch;
  always_ff @(posedge gclk) q <= d;
endmodule
