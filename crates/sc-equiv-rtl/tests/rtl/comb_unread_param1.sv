// As comb_unread_param0 with the parameter 1: the register and the output read `n`.
module comb_unread_param1 #(
  parameter bit ALT = 1'b1
) (input logic clk, input logic c, input logic [3:0] a, output logic [3:0] y);
  logic [3:0] n, q;
  always_comb begin
    y = a;
    if (c) n = a;
    if (ALT) y = q;
  end
  always_ff @(posedge clk) begin
    if (ALT) q <= n;
  end
endmodule
