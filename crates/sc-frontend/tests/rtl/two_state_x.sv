// A value with x or z bits that becomes a two-state parameter, variable or assignment target
// is 0 (IEEE 1800-2023 6.11.2). Four-state objects keep the x and raise nothing.
package two_state_pkg;
  localparam bit K = 1'bX;
endpackage

module two_state_child #(
    parameter bit P = 1'b0,
    parameter logic Q = 1'b0
) (
    input  logic a,
    output logic y
);
  assign y = P ? a : ~a;
endmodule

module two_state_x #(
    parameter logic Free = 1'bx
) (
    input  logic a,
    output logic y_child,
    output logic y_free,
    output bit   q
);
  localparam bit L = 1'bX;
  localparam logic F = 1'bX;
  bit v = 1'bx;
  logic w = 1'bx;
  assign q = 1'bx;
  two_state_child #(.P(1'bx), .Q(1'bx)) u (.a(a), .y(y_child));
  assign y_free = Free & a;
endmodule
