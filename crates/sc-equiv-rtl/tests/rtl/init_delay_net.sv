// A delay on a net declaration is ignored.
module init_delay_net (input logic a, output logic y);
  wire #1 w = a;
  assign y = w;
endmodule
