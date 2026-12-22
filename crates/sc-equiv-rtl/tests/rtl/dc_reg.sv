// A two-state register whose enable may be x stores the merge of its two values: after the first
// clock the low bit is x in gold, and a downstream merge keeps the bits its branches agree on. The
// value under the x follows `s[0]`, so a netlist that resolves the x otherwise differs there.
module dc_reg (
  input  logic clk_i,
  input  logic rst_ni,
  input  bit [1:0] s,
  output bit [1:0] st,
  output bit [3:0] y_agree, y_x
);
  logic [1:0] xs;
  assign xs = {s[1], s[0] ^ 1'bx};
  bit [1:0] q;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) q <= 2'b00;
    else if (xs[0]) q <= 2'b01;
  assign st = q;
  assign y_agree = q[1] ? 4'b0101 : 4'b0110;
  assign y_x = q[0] ? 4'b1100 : 4'b1010;
endmodule
