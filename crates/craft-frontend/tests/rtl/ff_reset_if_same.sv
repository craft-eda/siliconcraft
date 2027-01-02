// Asynchronous reset branches with an `if` and a `case` on a signal where every path assigns the
// same constant: the value is one constant, so the register has an asynchronous reset to it.
module ff_reset_if_same (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       mode,
    input  logic [1:0] sel,
    input  logic [7:0] d,
    output logic [7:0] a_q,
    output logic [7:0] b_q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      if (mode) a_q <= 8'h11;
      else a_q <= 8'h11;
      case (sel)
        2'd0: b_q <= 8'h22;
        2'd1: b_q <= 8'h22;
        default: b_q <= 8'h22;
      endcase
    end else begin
      a_q <= d;
      b_q <= d;
    end
  end
endmodule
