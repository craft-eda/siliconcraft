// A pin of a library cell connected twice (illegal, 23.3.2.2; slang does not check an unknown module).
module cells_dup (input logic a, input logic b, output logic y);
  sky130_fd_sc_hd__inv_1 u (.A(a), .A(b), .Y(y));
endmodule
