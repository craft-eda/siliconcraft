// The only reader is the enable of a register.
module init_nonconst_rd_en (input logic clk, input logic [3:0] a, input logic [3:0] d, output logic [3:0] q);
  logic v = &a;
  always_ff @(posedge clk) if (v) q <= d;
endmodule
