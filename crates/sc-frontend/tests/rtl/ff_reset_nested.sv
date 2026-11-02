// Asynchronous reset branches with nested `if` and `case` on constants. Every condition is a
// parameter or a constant, so the branch folds to plain constants (IEEE 1800-2023 12.4, page
// 315, 12.5, page 320). An `else if` chain and a `case` with a default are taken by the value.
module ff_reset_nested #(
    parameter int KIND = 2,
    parameter int W = 6
) (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] x_q,
    output logic [3:0] y_q,
    output logic [3:0] z_q,
    output logic [3:0] v_q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      case (KIND)
        0: x_q <= 4'h1;
        1, 2: begin
          if (W > 4) x_q <= 4'h7;
          else x_q <= 4'h9;
          y_q <= 4'h2;
        end
        default: x_q <= 4'hf;
      endcase
      if (KIND > 1) begin
        if (KIND < 3) z_q <= 4'hc;
      end
      if (KIND == 0) v_q <= 4'h1;
      else if (KIND == 1) v_q <= 4'h2;
      else if (KIND == 2) v_q <= 4'h3;
      else v_q <= 4'h4;
    end else begin
      x_q <= d;
      y_q <= d;
      z_q <= d;
      v_q <= d;
    end
  end
endmodule
