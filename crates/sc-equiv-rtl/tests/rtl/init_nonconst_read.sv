// A variable whose initial value reads signals and that the module reads is refused.
module init_nonconst_read (input logic [3:0] a, output logic y);
  logic v = &a;
  assign y = ~v;
endmodule
