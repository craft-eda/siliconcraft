// A sky130 clock gate cell that clocks a register: the enable reaches the output through it.
// The asynchronous reset `rst` gives the register a defined start.
module cells_gate_reg (input logic clk, input logic rst, input logic en, input logic d,
                       output logic q);
  logic gclk;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk), .GATE(en), .GCLK(gclk));
  always_ff @(posedge gclk or posedge rst) begin
    if (rst) q <= 1'b0;
    else q <= d;
  end
endmodule
