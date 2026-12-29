// Chains of a binary operator, which associates left (IEEE 1800-2023 11.3.2). The test makes each
// chain longer.
module expr_chain (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [7:0] a,
    input  logic [7:0] b,
    output logic [7:0] o_net,
    output logic [7:0] o_mix,
    output logic [7:0] o_comb,
    output logic       o_if,
    output logic [7:0] o_reg
);
  assign o_net = a - b;
  assign o_mix = (a - b) ^ b;

  always_comb begin
    o_comb = 8'h00;
    for (int i = 0; i < 2; i++) o_comb[i*4+:4] = a[i*4+:4] - b[3:0];
  end

  always_comb begin
    if (8'h03 == (a - b)) o_if = 1'b1;
    else o_if = 1'b0;
  end

  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) o_reg <= 8'h00;
    else o_reg <= a - b;
  end
endmodule
