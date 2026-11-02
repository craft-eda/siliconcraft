// The only reader is an input of an instance.
module init_nonconst_rd_sub (input logic [3:0] i, output logic [3:0] o);
  assign o = ~i;
endmodule
module init_nonconst_rd_inst (input logic [3:0] a, output logic [3:0] y);
  logic [3:0] v = a;
  init_nonconst_rd_sub u (.i(v), .o(y));
endmodule
