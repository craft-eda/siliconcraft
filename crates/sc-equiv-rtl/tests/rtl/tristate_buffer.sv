// A buffer of the library that reads a three-state net in the RTL.
module tristate_buffer (
    input  logic en_n,
    input  logic d,
    output logic y
);
  tri t;
  sky130_fd_sc_hd__ebufn_1 u_tri (.A(d), .TE_B(en_n), .Z(t));
  sky130_fd_sc_hd__buf_1 u_buf (.A(t), .X(y));
endmodule
