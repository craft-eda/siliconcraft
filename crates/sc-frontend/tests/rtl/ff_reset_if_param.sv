// Asynchronous reset branches with an `if` on a parameter (a constant, IEEE 1800-2023 12.4,
// page 315). The test folds: the register of the taken path resets, and a register that only the
// path not taken assigns has no reset and holds while the reset is active (10.4.2, page 252).
module ff_reset_if_param_leaf #(
    parameter bit RESET_A = 1'b1,
    parameter int MODE = 2
) (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [7:0] d,
    output logic [7:0] a_q,
    output logic [7:0] b_q,
    output logic [7:0] c_q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      if (RESET_A) a_q <= 8'h5a;
      else b_q <= 8'h3c;
      if (MODE == 2) c_q <= 8'hff;
      else c_q <= 8'h00;
    end else begin
      a_q <= d;
      b_q <= d;
      c_q <= d;
    end
  end
endmodule

// The top: the leaf with its defaults, and with the other values of the parameters.
module ff_reset_if_param (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [7:0] d,
    output logic [7:0] a0,
    output logic [7:0] b0,
    output logic [7:0] c0,
    output logic [7:0] a1,
    output logic [7:0] b1,
    output logic [7:0] c1
);
  ff_reset_if_param_leaf u0 (
      .clk(clk),
      .rst_n(rst_n),
      .d(d),
      .a_q(a0),
      .b_q(b0),
      .c_q(c0)
  );
  ff_reset_if_param_leaf #(
      .RESET_A(1'b0),
      .MODE(1)
  ) u1 (
      .clk(clk),
      .rst_n(rst_n),
      .d(d),
      .a_q(a1),
      .b_q(b1),
      .c_q(c1)
  );
endmodule
