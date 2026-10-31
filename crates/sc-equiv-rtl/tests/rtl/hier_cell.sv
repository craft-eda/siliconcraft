// A cell of a library the design does not define: an unknown module.
module hier_cell (input logic a, output logic y);
  HIER_CELL_INV u (.A(a), .Y(y));
endmodule
