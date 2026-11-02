// An active-high asynchronous reset with `~` and the plain form, and a reset branch with an
// `if` and a `case` whose arms all assign the same constant.
module ff_async_high (
    input  logic       clk,
    input  logic       rst,
    input  logic       mode,
    input  logic [1:0] sel,
    input  logic [3:0] d,
    output logic [3:0] a_q,
    output logic [3:0] b_q
);
  always_ff @(posedge clk or posedge rst) begin
    if (rst) begin
      if (mode) a_q <= 4'h9;
      else a_q <= 4'h9;
    end else begin
      a_q <= d;
    end
  end

  always_ff @(posedge clk or posedge rst) begin
    if (rst) begin
      case (sel)
        2'd0: b_q <= 4'h6;
        2'd1: b_q <= 4'h6;
        default: b_q <= 4'h6;
      endcase
    end else begin
      b_q <= d;
    end
  end
endmodule
