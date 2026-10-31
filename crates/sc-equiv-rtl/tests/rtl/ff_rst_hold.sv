// A reset branch that assigns part of a register: the other bits have no reset and hold while
// the reset is active (10.4.2). The last assignment to a variable wins.
module ff_rst_hold (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [7:0] d,
    output logic [7:0] w_q,
    output logic [3:0] k_q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      w_q[3:0] <= 4'h6;
      k_q <= 4'h1;
      k_q <= 4'h2;
    end else begin
      w_q <= d;
      k_q <= d[3:0];
    end
  end
endmodule
