// A constant with x or z bits assigned to a concatenation or a stream: an operand of a two-state
// type takes 0 for such a bit, an operand of a four-state type keeps it (IEEE 1800-2023 6.11.2,
// 11.4.14.3).
module two_state_concat (
    input  logic       clk,
    input  logic [1:0] s,
    output bit   [3:0] a2,
    output logic [3:0] a4,
    output bit   [3:0] b2,
    output logic [3:0] b4,
    output bit   [3:0] e2,
    output logic [3:0] e4,
    output bit   [7:0] r,
    output bit   [7:0] p,
    output bit   [3:0] f2,
    output logic [3:0] f4,
    output bit   [3:0] g2,
    output logic [3:0] g4,
    output bit   [7:0] t2,
    output logic [7:0] t4
);
  assign {a2, a4} = 8'b1x0z_x01x;
  // A constant made of constants.
  always_comb {b4, b2} = {2'b1x, {2{1'b0}}, 4'bx01x};
  always_ff @(posedge clk) {e2, e4} <= 8'b1x0x_x01x;
  assign {<<{r}} = 8'bx01x_0101;
  always_comb {>>{p}} = 8'b1x0x_x01x;
  // A value that is computed is no constant.
  assign {f2, f4} = {s, 6'b01_x01x};
  // The two-state operand takes defined bits only.
  assign {g4, g2} = 8'bxx10_0101;
  always_comb begin
    foreach (t2[i]) {t2[i], t4[i]} = 2'bx1;
  end
endmodule
