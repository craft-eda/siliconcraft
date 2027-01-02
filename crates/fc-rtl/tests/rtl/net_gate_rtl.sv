// The gold of the netlist run tests: a register behind an RTL clock gate (a latch transparent
// while the clock is low and an and), which the netlist builds from a library clock gate.
module net_gate_rtl (input logic clk_i, input logic rst_ni, input logic en_i, input logic d_i,
                     output logic q_o);
  logic en_latch;
  logic gclk;
  always_latch begin
    if (!clk_i) en_latch = en_i;
  end
  assign gclk = en_latch & clk_i;
  always_ff @(posedge gclk or negedge rst_ni) begin
    if (!rst_ni) q_o <= 1'b0;
    else q_o <= d_i;
  end
endmodule
