// A wire that a continuous assignment drives from a defined source is a defined index where a
// combinational block reads it, also when the block comes first in the source.
module array_order_assign (input bit [1:0] s, output int unsigned y);
  localparam int unsigned TABLE[4] = '{10, 20, 30, 40};
  logic [1:0] w;
  always_comb y = TABLE[w];
  assign w = s;
endmodule
