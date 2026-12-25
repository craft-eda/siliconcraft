// A constant with x bits assigned to a concatenation: a part of a two-state type takes 0 for an x or
// z bit, a part of a four-state type keeps it (IEEE 1800-2023 6.11.2).
module two_state_concat (
    input  logic       clk,
    input  logic [1:0] s,
    output bit   [3:0] a2,
    output logic [3:0] a4,
    output bit   [3:0] b2,
    output logic [3:0] b4,
    output bit   [3:0] c2,
    output bit   [3:0] c3,
    output bit   [3:0] e2,
    output logic [3:0] e4,
    output bit   [3:0] f2,
    output logic [3:0] f4,
    output bit   [3:0][3:0] g2,
    output logic [3:0] g4,
    output bit   [3:0] h2,
    output logic [3:0] h4,
    output bit   [7:0] t2,
    output logic [7:0] t4
);
  assign {a2, a4} = 8'b1x0x_x01x;
  always_comb {b4, b2} = 8'b1x0x_x01x;
  assign {c2, c3} = 8'b1x0x_x01x;
  always_ff @(posedge clk) {e2, e4} <= 8'b1x0x_x01x;
  // A value that is computed keeps its x (rule "two-state conversion" of the semantics page).
  assign {f2, f4} = {s, 6'b0x_x01x};
  always_comb begin
    g2 = '0;
    {g4, g2[s]} = 8'b1x0x_x01x;
  end
  // Nested, with parts of the variables.
  assign {h4[3], {h2[3:1], h4[2:0]}, h2[0]} = 8'b1x0x_x01x;
  always_comb begin
    foreach (t2[i]) {t2[i], t4[i]} = 2'bx1;
  end
endmodule
