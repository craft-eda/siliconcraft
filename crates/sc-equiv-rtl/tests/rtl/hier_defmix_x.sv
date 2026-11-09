// One body, two instances: one fed from a defined signal, one from an instance output that an x
// source reaches (a division by a signal). The conversion in the body keeps the x: the body is
// analysed once for all its instances.
module hier_defmix_x_leaf (input logic [3:0] x, output bit [3:0] y);
  assign y = x;
endmodule

module hier_defmix_x_src (input logic [3:0] d, input logic [3:0] e, output logic [3:0] q);
  assign q = d / e;
endmodule

module hier_defmix_x (input logic [3:0] a, input logic [3:0] b, output bit [3:0] o, output bit [3:0] p);
  wire [3:0] t;
  hier_defmix_x_src s (.d(a), .e(b), .q(t));
  hier_defmix_x_leaf u0 (.x(t), .y(o));
  hier_defmix_x_leaf u1 (.x(a), .y(p));
endmodule
