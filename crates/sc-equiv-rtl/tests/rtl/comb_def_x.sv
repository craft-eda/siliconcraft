module comb_def_x (input logic c, input logic [3:0] a, output bit [3:0] o);
  logic [3:0] t;
  always_comb begin
    if (c) t = a; else t = 4'bx;
  end
  assign o = t;
endmodule
