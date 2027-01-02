// A conditional expression with an x condition is not an if: its operands are merged
// (IEEE 1800-2023 11.4.11), and the frontend raises no unknown-condition warning for it.
module cond_unknown_ternary #(
    parameter logic Cfg = 1'bx
) (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y
);
  assign y = Cfg ? a : b;
endmodule
