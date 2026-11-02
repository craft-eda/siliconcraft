module comb_def_ok (input logic c, input logic [3:0] a, output bit [3:0] o);
  logic [3:0] t;
  always_comb begin
    t = 4'd0;
    t[1:0] = a[1:0];
    if (c) t = a; else t = 4'd1;
  end
  assign o = t;
endmodule
