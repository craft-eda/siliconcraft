// A buffer of a library on a wire of `inout` ports: the wire has no value that a function could read.
module cells_wire (
  output logic y_o,
  inout wire pad_io
);
  sky130_fd_sc_hd__buf_1 u_buf (.A(pad_io), .X(y_o));
endmodule
