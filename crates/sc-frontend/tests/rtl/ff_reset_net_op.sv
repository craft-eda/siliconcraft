// An asynchronous reset value that an operator makes of a net that a constant drives. The value
// is a constant (the net is tied), so the register resets to it: `~v` is 4'ha and `v + 3` is 4'h8.
// The reset value of the net itself (no operator) is the same case with no operator.
module ff_reset_net_op (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] inv_q,
    output logic [3:0] sum_q,
    output logic [3:0] net_q
);
  wire [3:0] v;
  assign v = 4'h5;
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      inv_q <= ~v;
      sum_q <= v + 4'd3;
      net_q <= v;
    end else begin
      inv_q <= d;
      sum_q <= d;
      net_q <= d;
    end
  end
endmodule
