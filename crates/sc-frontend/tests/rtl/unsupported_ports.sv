// A port that joins two internal ports, and an explicit port with no internal symbol.
module unsupported_ports (a, b, .p({y, z}), .q());
  input a, b;
  output y, z;
  assign y = a;
  assign z = b;
endmodule
