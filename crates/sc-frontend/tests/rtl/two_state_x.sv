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

module two_state_leaf (
    input  bit   c,
    output logic y
);
  assign y = c;
endmodule

function automatic bit two_state_ret(logic k);
  return 1'bx;
endfunction

function automatic logic two_state_arg(bit k, logic b);
  return k ^ b;
endfunction

module two_state_x #(
    parameter logic Free = 1'bx
) (
    input  logic a,
    output logic y_child,
    output logic y_free,
    output bit   q,
    output logic y_leaf,
    output logic y_cast,
    output logic y_fn,
    input  logic clk,
    output bit   q2,
    output bit   qn,
    output logic y_local
);
  localparam bit L = 1'bX;
  localparam logic F = 1'bX;
  bit v = 1'bx;
  logic w = 1'bx;
  assign q = 1'bx;
  two_state_child #(.P(1'bx), .Q(1'bx)) u (.a(a), .y(y_child));
  assign y_free = Free & a;
  two_state_leaf u2 (.c(1'bx), .y(y_leaf));
  logic [31:0] wide = int'(4'bx);
  assign y_cast = wide[0];
  assign y_fn = two_state_ret(a) ^ two_state_arg(1'bx, a);
  always_comb q2 = 1'bx;
  always_ff @(posedge clk) qn <= 'x;
  always_comb begin
    bit b = 1'bx;
    y_local = b ^ a;
  end
endmodule
