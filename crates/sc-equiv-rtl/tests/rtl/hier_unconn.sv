// An unconnected input is not defined: the two-state conversion in the callee keeps the x.
module hier_unconn_leaf (input logic [3:0] x, output bit [3:0] y);
  assign y = x;
endmodule

module hier_unconn (input logic a, output bit [3:0] o);
  hier_unconn_leaf u (.x(), .y(o));
endmodule
