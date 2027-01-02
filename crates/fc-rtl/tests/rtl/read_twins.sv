// Two instances of one module: slang writes the body once, and the port symbols in the
// `connections` of the second instance link into it (IEEE 1800-2023 23.3).
module read_twins_leaf (input logic d, output logic q);
  assign q = ~d;
endmodule

module read_twins (input logic a, output logic y, output logic z);
  read_twins_leaf u0 (.d(a), .q(y));
  read_twins_leaf u1 (.d(a), .q(z));
endmodule
