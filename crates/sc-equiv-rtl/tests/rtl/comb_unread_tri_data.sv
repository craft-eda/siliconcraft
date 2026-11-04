// The latch is read only as the data of a three-state driver.
module comb_unread_tri_data (input logic c, e, input logic [3:0] a, output tri [3:0] o);
  logic [3:0] n;
  always_comb begin
    if (c) n = a;
  end
  assign o = e ? n : 'z;
endmodule
