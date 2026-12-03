// Source of the ops in the .sw file of the same name: a bit mask is a masked write with the mask
// as an input. Cut down to 2 rows of 3 bits.
module t7a (
  input  logic       clk, we, a,
  input  logic [2:0] d, m
);
  logic [2:0] m3 [0:1];
  always_ff @(posedge clk)
    if (we) m3[a] <= (m3[a] & ~m) | (d & m);
endmodule
