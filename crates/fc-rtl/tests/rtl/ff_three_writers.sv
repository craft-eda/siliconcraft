// Three `always` blocks write a variable on one edge.
module ff_three_writers (
  input  logic       clk,
  input  logic       clk2,
  input  logic       a,
  input  logic       b,
  output logic       q
);
  always @(posedge clk) q <= a;
  always @(posedge clk) q <= b;
  always @(posedge clk) q <= a ^ b;
endmodule
