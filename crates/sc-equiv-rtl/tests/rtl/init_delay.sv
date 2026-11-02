// A delay on a continuous assignment is ignored.
module init_delay (input logic a, output logic y);
  assign #1 y = a;
endmodule
