// The clock gate latch with the condition `!(clk_i == en_i)`.
module ff_gate_bad_notvar (
    input  logic       clk_i,
    input  logic       en_i,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic en_latch;
  logic gclk;
  always_latch begin
    if (!(clk_i == en_i)) en_latch = en_i;
  end
  assign gclk = clk_i & en_latch;
  always_ff @(posedge gclk) q <= d;
endmodule
