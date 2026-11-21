// The gold of the clock gate sign-off tests: a two-bit register with an enable, which a gate
// insertion puts behind a library clock gate.
module net_cg_mux (input logic clk_i, input logic rst_ni, input logic en_i, input logic [1:0] d_i,
                   output logic [1:0] q_o);
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q_o <= 2'b00;
    else if (en_i) q_o <= d_i;
  end
endmodule
