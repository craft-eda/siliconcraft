// One body, two instances: one fed from a defined signal, one from an instance output that may
// be x. The body is defined only if all its instances are.
module hier_defmix_leaf (input logic [3:0] x, output bit [3:0] y);
  assign y = x;
endmodule

module hier_defmix_src (input logic [3:0] d, output logic [3:0] q);
  assign q = ~d;
endmodule

module hier_defmix (input logic [3:0] a, output bit [3:0] o, output bit [3:0] p);
  wire [3:0] t;
  hier_defmix_src s (.d(a), .q(t));
  hier_defmix_leaf u0 (.x(t), .y(o));
  hier_defmix_leaf u1 (.x(a), .y(p));
endmodule
