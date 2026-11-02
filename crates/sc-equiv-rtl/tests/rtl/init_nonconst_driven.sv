// A register with a non-constant initial value: the initial value is ignored.
module init_nonconst_driven (input logic clk, input logic [3:0] a, input logic [3:0] d, output logic [3:0] y);
  logic [3:0] q = a;
  always_ff @(posedge clk) q <= d;
  assign y = q;
endmodule
