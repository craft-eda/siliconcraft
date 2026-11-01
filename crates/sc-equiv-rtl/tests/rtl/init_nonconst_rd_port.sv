// A variable with a non-constant initial value and an output port that nothing else drives. The
// test moves the initial value onto the variable of the port (slang refuses it in the source).
module init_nonconst_rd_port (input logic [3:0] a, output logic y);
  logic unused = &a;
endmodule
