// Vector constants and a constant on the right decide a logical operator by the rule of
// IEEE 1800-2023 11.4.7: an operand is false when every bit is 0 and true when some bit is 1.
module loop_gate_vec (input logic a, input logic b, input logic c, output logic pa, output logic qa,
                      output logic pb, output logic qb, output logic pc, output logic sc);
  localparam logic [1:0] ZERO2 = 2'b00;
  localparam logic [3:0] FOUR = 4'b0100;
  assign qa = a & ~pa;
  assign pa = ZERO2 && qa;
  assign qb = b & ~pb;
  assign pb = qb && ZERO2;
  assign sc = c | pc;
  assign pc = FOUR || sc;
endmodule
