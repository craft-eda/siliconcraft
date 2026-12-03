// Source of the ops in the .sw file of the same name: two partial writes are two write ports with
// constant masks. Cut down to 2 rows of 4 bits.
module t7c (
  input  logic       clk, we, a,
  input  logic [3:0] d,
  input  logic [1:0] be
);
  logic [3:0] m4 [0:1];
  always_ff @(posedge clk) begin
    if (we & be[0]) m4[a][1:0] <= d[1:0];
    if (we & be[1]) m4[a][3:2] <= d[3:2];
  end
endmodule
