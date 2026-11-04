// The only reader of `n` is a register that nothing reads.
module comb_unread_reg (input logic clk, input logic c, input logic [3:0] a, output logic [3:0] y);
  logic [3:0] n, q;
  always_comb begin
    y = a;
    if (c) n = a;
  end
  always_ff @(posedge clk) q <= n;
endmodule
