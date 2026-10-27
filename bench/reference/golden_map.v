// 1:1 map of the generic gates of `abc -g` to sky130 hd cells, used by golden.ys.
module \$_NOT_ (input A, output Y);
  sky130_fd_sc_hd__inv_1 _TECHMAP_REPLACE_ (.A(A), .Y(Y));
endmodule
module \$_AND_ (input A, input B, output Y);
  sky130_fd_sc_hd__and2_1 _TECHMAP_REPLACE_ (.A(A), .B(B), .X(Y));
endmodule
module \$_NAND_ (input A, input B, output Y);
  sky130_fd_sc_hd__nand2_1 _TECHMAP_REPLACE_ (.A(A), .B(B), .Y(Y));
endmodule
module \$_OR_ (input A, input B, output Y);
  sky130_fd_sc_hd__or2_1 _TECHMAP_REPLACE_ (.A(A), .B(B), .X(Y));
endmodule
module \$_NOR_ (input A, input B, output Y);
  sky130_fd_sc_hd__nor2_1 _TECHMAP_REPLACE_ (.A(A), .B(B), .Y(Y));
endmodule
module \$_XOR_ (input A, input B, output Y);
  sky130_fd_sc_hd__xor2_1 _TECHMAP_REPLACE_ (.A(A), .B(B), .X(Y));
endmodule
module \$_XNOR_ (input A, input B, output Y);
  sky130_fd_sc_hd__xnor2_1 _TECHMAP_REPLACE_ (.A(A), .B(B), .Y(Y));
endmodule
// Y = A & ~B
module \$_ANDNOT_ (input A, input B, output Y);
  sky130_fd_sc_hd__and2b_1 _TECHMAP_REPLACE_ (.A_N(B), .B(A), .X(Y));
endmodule
// Y = A | ~B
module \$_ORNOT_ (input A, input B, output Y);
  sky130_fd_sc_hd__or2b_1 _TECHMAP_REPLACE_ (.A(A), .B_N(B), .X(Y));
endmodule
// Y = S ? B : A
module \$_MUX_ (input A, input B, input S, output Y);
  sky130_fd_sc_hd__mux2_1 _TECHMAP_REPLACE_ (.A0(A), .A1(B), .S(S), .X(Y));
endmodule
