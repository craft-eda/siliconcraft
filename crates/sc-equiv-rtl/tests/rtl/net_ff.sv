// The gold of the netlist run tests: a register with an active-low asynchronous reset whose
// next value reads its own output.
module net_ff (input logic clk_i, input logic rst_ni, input logic d_i, output logic q_o);
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q_o <= 1'b0;
    else q_o <= q_o ^ d_i;
  end
endmodule
