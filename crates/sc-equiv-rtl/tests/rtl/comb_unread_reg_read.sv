// The register that reads `n` is read by an output.
module comb_unread_reg_read (input logic clk, input logic c, input logic [3:0] a, output logic [3:0] y);
  logic [3:0] n, q;
  always_comb begin
    if (c) n = a;
  end
  always_ff @(posedge clk) q <= n;
  always_comb y = q;
endmodule
