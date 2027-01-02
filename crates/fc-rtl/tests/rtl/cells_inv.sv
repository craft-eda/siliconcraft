// A plain library cell with an input and an output pin.
module cells_inv (input logic a, output logic y);
  sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y));
endmodule
