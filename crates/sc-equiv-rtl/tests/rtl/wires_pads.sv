// A pad ring: the inout ports of the top pass through a module to the inout pins of library
// cells. `DRVC` drives bit 0 of the wire and each `LOADC` reads one bit (a load). `spare` joins
// no cell.
module wires_pads_ring (input logic i, output logic [1:0] y, inout wire [1:0] a);
  PADC pad0 (.PAD(a[0]), .I(i));
  PADC pad1 (.PAD(a[1]), .I(i));
  DRVC drv (.O(a[0]));
  LOADC ld0 (.A(a[0]), .Y(y[0]));
  LOADC ld1 (.A(a[1]), .Y(y[1]));
endmodule

module wires_pads (input logic i, output logic [1:0] y, inout wire [1:0] p, inout wire spare);
  wires_pads_ring r (.i(i), .y(y), .a(p));
endmodule
