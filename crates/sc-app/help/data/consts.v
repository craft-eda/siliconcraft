// One input of an AND gate is the constant 1: `synth.insert_ties` gives it a tie cell.
module top (a, y);
  input a;
  output y;
  sky130_fd_sc_hd__and2_1 g0 (.A(a), .B(1'b1), .X(y));
endmodule
