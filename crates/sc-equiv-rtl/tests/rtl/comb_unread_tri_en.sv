// The latch is read only as the enable of a three-state driver.
module comb_unread_tri_en (input logic c, e, input logic [3:0] a, output tri [3:0] o);
  logic [3:0] n;
  always_comb begin
    if (c) n = a;
  end
  assign o = n[0] ? a : 'z;
endmodule
