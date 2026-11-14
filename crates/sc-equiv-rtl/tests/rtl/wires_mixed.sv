// A load pin that takes a wire bit and a bit of logic.
module wires_mixed (input logic i, output logic y, inout wire p);
  PADC pad (.PAD(p), .I(i));
  TWOC two (.A({p, i}), .Y(y));
endmodule
