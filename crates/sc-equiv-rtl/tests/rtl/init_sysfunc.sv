// A system function whose value is used is not a system task.
module init_sysfunc (output logic [31:0] y);
  always_comb y = $urandom;
endmodule
