// A block reads bits of a variable it also writes, and another block drives those bits with an
// x bit: the index may be x, refused with its position.
module array_order_self (input bit [1:0] s, output int unsigned y);
  localparam int unsigned TABLE[4] = '{10, 20, 30, 40};
  logic [3:0] w;
  always_comb w[3:2] = {s[1], 1'bx};
  always_comb begin
    w[1:0] = s;
    y = TABLE[w[3:2]];
  end
endmodule
