// Cells of the library on a three-state net and on a net without a driver in the RTL: a buffer always
// drives its output, a three-state buffer does not.
module tristate_cells (
    input  logic en_n,
    input  logic d,
    output tri   t_o,
    output logic f_o
);
  wire open;
  sky130_fd_sc_hd__ebufn_1 u_tri (.A(d), .TE_B(en_n), .Z(t_o));
  sky130_fd_sc_hd__buf_1 u_float (.A(open), .X(f_o));
endmodule
