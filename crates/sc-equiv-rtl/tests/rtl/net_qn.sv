// The gold of the netlist run test of a flop read through its inverted output: a register
// without a reset that loads `d_i` while `ld_i`.
module net_qn (input logic clk_i, input logic rst_ni, input logic ld_i, input logic d_i,
               output logic q_o);
  always_ff @(posedge clk_i) begin
    if (ld_i) q_o <= d_i;
  end
endmodule
