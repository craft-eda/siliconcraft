// A two-state register whose enable may be x stores the merge of its two values: the x stays in
// the register for the next cycle, and a downstream merge keeps the bits its branches agree on.
module conv_reg_x (
  input  logic clk,
  input  bit [1:0] s,
  output bit [1:0] st,
  output bit [3:0] y_agree, y_x
);
  logic [1:0] xs;
  assign xs = {s[1], 1'bx};
  bit [1:0] q;
  always_ff @(posedge clk)
    if (xs[0]) q <= 2'b01;
  assign st = q;
  assign y_agree = q[1] ? 4'b0101 : 4'b0110;
  assign y_x = q[0] ? 4'b1100 : 4'b1010;
endmodule
