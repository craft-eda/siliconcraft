// A user defined primitive (IEEE 1800-2023 29).
primitive hier_udp_inv (output y, input a);
  table
    0 : 1;
    1 : 0;
  endtable
endprimitive

module hier_udp (input logic a, output logic y);
  hier_udp_inv u (y, a);
endmodule
