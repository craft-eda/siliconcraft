// A continuous assignment to an input port.
module hier_inport (input wire a, output wire y);
  assign a = 1'b0;
  assign y = a;
endmodule
