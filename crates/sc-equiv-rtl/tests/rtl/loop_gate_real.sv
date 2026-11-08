// The same feedback with the other value of the parameter: `1 && q` is `q`, so `q` reads itself
// through `p`. This is a loop of bits, and the loop check refuses it.
module loop_gate_real (input logic a, output logic p, output logic q);
  localparam bit ON = 1'b1;
  assign q = a & ~p;
  assign p = ON && q;
endmodule
