// The shape of a FIFO with an optional FPGA path: `n` is assigned on some paths only and its
// only reader is a register, read by the output, under a parameter that is 0.
module comb_unread_param0 #(
  parameter bit ALT = 1'b0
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
