// The gold of the netlist run tests: a register behind a library clock gate.
module net_gate (input logic clk_i, input logic rst_ni, input logic en_i, input logic d_i,
                 output logic q_o);
  logic gclk;
  sky130_fd_sc_hd__dlclkp_1 g0 (.CLK(clk_i), .GATE(en_i), .GCLK(gclk));
  always_ff @(posedge gclk or negedge rst_ni) begin
    if (!rst_ni) q_o <= 1'b0;
    else q_o <= d_i;
  end
endmodule
