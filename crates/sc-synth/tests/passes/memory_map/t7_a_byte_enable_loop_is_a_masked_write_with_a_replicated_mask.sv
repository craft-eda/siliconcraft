// Source of the ops in the .sw file of the same name: a byte enable loop is a masked write with a
// replicated mask. Cut down to 2 rows of 4 bits with 2-bit bytes.
module t7b (
  input  logic       clk, we, a,
  input  logic [3:0] d,
  input  logic [1:0] be
);
  logic [3:0] m2 [0:1];
  wire [3:0] bm = {{2{be[1]}}, {2{be[0]}}};
  always_ff @(posedge clk)
    if (we) m2[a] <= (m2[a] & ~bm) | (d & bm);
endmodule
