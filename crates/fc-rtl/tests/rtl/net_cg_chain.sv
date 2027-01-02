// The gold of the chain test: an RTL clock gate (a latch transparent while the clock is low and
// an and) clocks a two-bit register with an enable, which a gate insertion puts behind a second
// gate under the first.
module net_cg_chain (input logic clk_i, input logic rst_ni, input logic gate_i, input logic en_i,
                     input logic [1:0] d_i, output logic [1:0] q_o);
  logic gate_latch;
  logic gclk;
  always_latch begin
    if (!clk_i) gate_latch = gate_i;
  end
  assign gclk = gate_latch & clk_i;
  always_ff @(posedge gclk or negedge rst_ni) begin
    if (!rst_ni) q_o <= 2'b00;
    else if (en_i) q_o <= d_i;
  end
endmodule
