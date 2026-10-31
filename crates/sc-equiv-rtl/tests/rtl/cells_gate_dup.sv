// The clock pin of a clock gate cell connected twice.
module cells_gate_dup (input logic clk, input logic other, input logic en, output logic y);
  logic gclk;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk), .CLK(other), .GATE(en), .GCLK(gclk));
  assign y = en;
endmodule
