// The gold of the implication test: a register on an enable and a register on a stronger enable,
// which a gate insertion puts behind one gate of the weaker enable.
module net_cg_imply (input logic clk_i, input logic rst_ni, input logic en_i, input logic sel_i,
                     input logic [1:0] d_i, input logic e_i, output logic [1:0] a_o, output logic b_o);
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) a_o <= 2'b00;
    else if (en_i) a_o <= d_i;
  end
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) b_o <= 1'b0;
    else if (en_i & sel_i) b_o <= e_i;
  end
endmodule
