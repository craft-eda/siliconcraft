// Conditionals with a constant condition. A condition of 0 takes the false operand, so a read
// of the net in the true operand is dead; the same in a procedure, where the dead read must not
// make the variable read before it is assigned. A condition with an x bit takes neither: both
// operands are merged and the mux stays.
module cond_const_arms #(
    parameter int unsigned First = 0,
    parameter int unsigned K = 0
) (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y_false,
    output logic [3:0] y_proc,
    output logic [3:0] y_x,
    output logic [3:0] y_t
);
  // False condition, the dead read is in the true operand.
  logic [3:0] f;
  assign f = (First != 0) ? ~f : a;
  assign y_false = f;

  // The same in a procedure.
  logic [3:0] p;
  always_comb p = (K == 0) ? a : ~p;
  assign y_proc = p;

  // An x condition keeps both operands.
  assign y_x = (1'bx) ? a : b;

  // A temporary of one procedure, and a variable of two.
  logic [3:0] t, u;
  always_comb begin
    t = (K == 0) ? a : ~t;
    u = t;
  end
  assign y_t = u;

endmodule
