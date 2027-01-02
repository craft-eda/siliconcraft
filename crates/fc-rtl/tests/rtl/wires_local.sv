// An inout pin joined to a local net, not to an inout port.
module wires_local (input logic i, output logic y, inout wire p);
  wire w;
  PADC pad (.PAD(w), .I(i));
  assign y = i;
endmodule
