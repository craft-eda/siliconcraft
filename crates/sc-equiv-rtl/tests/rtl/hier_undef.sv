// An input fed from the output of an instance may be x: the two-state conversion in the callee
// keeps the x.
module hier_undef_leaf (input logic [3:0] x, output bit [3:0] y);
  assign y = x;
endmodule

module hier_undef_src (input logic [3:0] d, output logic [3:0] q);
  assign q = ~d;
endmodule

module hier_undef (input logic [3:0] a, output bit [3:0] o);
  wire [3:0] t;
  hier_undef_src u0 (.d(a), .q(t));
  hier_undef_leaf u1 (.x(t), .y(o));
endmodule
