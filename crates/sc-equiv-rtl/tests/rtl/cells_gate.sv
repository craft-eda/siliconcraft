// A sky130 clock gate cell: an unknown module the Liberty holds. The gated clock clocks nothing
// in the case, so it needs no procedural block.
module cells_gate (input logic clk, input logic en, output logic y);
  logic gclk;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk), .GATE(en), .GCLK(gclk));
  assign y = en;
endmodule
