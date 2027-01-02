// The only reader of a variable with a non-constant initial value is the data input of a register.
module init_nonconst_rd_reg (input logic clk, input logic [3:0] a, output logic [3:0] q);
  logic [3:0] v = a;
  always_ff @(posedge clk) q <= v;
endmodule
