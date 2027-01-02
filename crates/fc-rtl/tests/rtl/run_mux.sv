// A two-way select: the gold side of the run tests.
module run_mux (input logic c, input logic [1:0] a, b, output logic [1:0] y);
  assign y = c ? a : b;
endmodule
