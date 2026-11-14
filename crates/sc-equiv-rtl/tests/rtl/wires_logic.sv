// Logic reads an inout port: a tri-state bus, not a wire.
module wires_logic (input logic i, output logic y, inout wire p);
  PADC pad (.PAD(p), .I(i));
  assign y = p;
endmodule
