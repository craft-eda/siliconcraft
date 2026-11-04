// Two combinational blocks that read each other's variables (different bits of the data path)
// form a cycle of the item order; the block after the cycle still sees a defined index.
module array_order_cycle (input bit [1:0] s, output logic [1:0] o, output int unsigned y);
  localparam int unsigned TABLE[4] = '{10, 20, 30, 40};
  logic [1:0] x, w;
  always_comb begin
    x = s;
    o = w;
  end
  always_comb w = x;
  always_comb y = TABLE[w];
endmodule
