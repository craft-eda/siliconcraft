// The gold of the sync reset test: a two-bit register whose sync reset wins over the enable,
// which a gate insertion puts behind a gate of the enable or the reset.
module net_cg_srst (input logic clk_i, input logic rst_ni, input logic srst_i, input logic en_i,
                    input logic [1:0] d_i, output logic [1:0] q_o);
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q_o <= 2'b00;
    else if (srst_i) q_o <= 2'b00;
    else if (en_i) q_o <= d_i;
  end
endmodule
