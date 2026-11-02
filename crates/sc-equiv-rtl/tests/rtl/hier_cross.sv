// A reference into another instance (IEEE 1800-2023 23.6).
module hier_cross_leaf (input logic d, output logic q);
  assign q = ~d;
endmodule

module hier_cross (input logic a, output logic y, output logic z);
  hier_cross_leaf u0 (.d(a), .q(y));
  assign z = u0.q;
endmodule
