// Variables that the reset branch assigns on some constant paths only. A nonblocking assignment
// that does not run leaves the variable as it was (IEEE 1800-2023 10.4.2, page 252), so the
// bits that no path assigns have no reset and hold while the reset is active; the last
// assignment to a variable wins.
module ff_reset_partial_hold #(
    parameter bit P = 1'b1
) (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [7:0] d,
    output logic [3:0] lo_q,
    output logic [3:0] hi_q,
    output logic [7:0] w_q,
    output logic [3:0] k_q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      if (P) lo_q <= 4'h0;
      else hi_q <= 4'h0;
      w_q[3:0] <= 4'h6;
      k_q <= 4'h1;
      k_q <= 4'h2;
    end else begin
      lo_q <= d[3:0];
      hi_q <= d[7:4];
      w_q <= d;
      k_q <= d[3:0];
    end
  end
endmodule
