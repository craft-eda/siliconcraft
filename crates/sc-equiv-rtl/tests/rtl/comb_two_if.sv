// An x condition into a two-state variable.
module comb_two_if (output bit [3:0] y);
  logic c;
  assign c = 1'bx;
  always_comb begin
    if (c) y = 4'd1; else y = 4'd2;
  end
endmodule
