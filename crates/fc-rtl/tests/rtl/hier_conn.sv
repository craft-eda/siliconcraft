// Connection forms: positional, named, widening, a constant, an unconnected output, a net
// declared with an initial assignment, an implicit net.
module hier_conn_leaf (input logic [3:0] x, input logic en, output logic [3:0] y, output logic v);
  assign y = en ? x : 4'd0;
  assign v = |x;
endmodule

module hier_conn (input logic [1:0] a, input logic [3:0] b, output logic [3:0] y0, output logic [3:0] y1, output logic v1, output logic v2);
  wire [3:0] wide = {2'b01, a};
  hier_conn_leaf u0 (wide, 1'b1, y0, );
  hier_conn_leaf u1 (.x(b), .en(a[0]), .y(y1), .v(v1));
  hier_conn_leaf u2 (.x(b), .en(), .y(), .v(v2));
endmodule
