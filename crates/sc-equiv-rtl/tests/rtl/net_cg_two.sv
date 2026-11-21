// The gold of the sibling gate test: two registers on two enables of one clock, one of them with
// the reset value 1, which a gate insertion puts behind two gates on that clock.
module net_cg_two (input logic clk_i, input logic rst_ni, input logic en_i, input logic ep_i,
                   input logic d_i, input logic e_i, output logic q_o, output logic p_o);
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q_o <= 1'b0;
    else if (en_i) q_o <= d_i;
  end
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) p_o <= 1'b1;
    else if (ep_i) p_o <= e_i;
  end
endmodule
