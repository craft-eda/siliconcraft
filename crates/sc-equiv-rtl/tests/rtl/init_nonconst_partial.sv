// A variable driven in one bit only still reads its initial value in the others.
module init_nonconst_partial (input logic [3:0] a, input logic b, output logic [3:0] y);
  logic [3:0] p = a;
  assign p[0] = b;
  assign y = p;
endmodule
