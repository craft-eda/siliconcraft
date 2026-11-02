// `unique case` and `unique if` in the reset branch where every item assigns the same constant.
// The selector may be outside the items: a `unique` statement without a default is read as a
// full case (IEEE 1800-2023 12.5.3, 12.4.2), so the value is that constant on every path.
module ff_reset_unique_equal (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [1:0] sel,
    input  logic       a,
    input  logic       c,
    input  logic [3:0] d,
    output logic [3:0] q,
    output logic [3:0] b
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      unique case (sel)
        2'd0: q <= 4'd5;
        2'd1: q <= 4'd5;
      endcase
      unique if (a) b <= 4'd7;
      else if (c) b <= 4'd7;
    end else begin
      q <= d;
      b <= d;
    end
  end
endmodule
