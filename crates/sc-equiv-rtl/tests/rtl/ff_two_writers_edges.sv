// Two `always` blocks write a variable on the two edges of one clock.
module ff_two_writers_edges (
  input  logic       clk,
  input  logic       clk2,
  input  logic       a,
  input  logic       b,
  output logic       q
);
  always @(posedge clk) q <= a;
  always @(negedge clk) q <= b;
endmodule
