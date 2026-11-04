// A wire that a continuous assignment drives with an x bit stays an index that may be x in the
// combinational block that reads it: refused with its position.
module array_order_x (input bit [1:0] s, output int unsigned y);
  localparam int unsigned TABLE[4] = '{10, 20, 30, 40};
  logic [1:0] w;
  always_comb y = TABLE[w];
  assign w = {s[1], 1'bx};
endmodule
