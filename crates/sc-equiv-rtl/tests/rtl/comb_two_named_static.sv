// A static local of a named block can be named from outside (23.6), so it stays a variable the
// x condition assigns.
module comb_two_named_static (input logic [3:0] a, output logic [3:0] y);
  logic c;
  assign c = 1'bx;
  always_comb begin
    y = '0;
    if (c) begin : blk
      bit [3:0] t;
      t = a;
      y = t;
    end
  end
endmodule
