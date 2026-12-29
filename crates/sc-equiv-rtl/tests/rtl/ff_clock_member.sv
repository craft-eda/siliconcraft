// A clock and a reset that are members of one struct port, and a clock that is a bit of a vector
// (IEEE 1800-2023 9.4.2).
module ff_clock_member (
    input struct packed {
      logic clk;
      logic rst_n;
    } ctl,
    input  logic [2:1] clks,
    input  logic       d,
    output logic       a_o,
    output logic       b_o
);
  always_ff @(posedge ctl.clk or negedge ctl.rst_n) begin
    if (!ctl.rst_n) a_o <= 1'b1;
    else a_o <= d;
  end

  always_ff @(negedge clks[2]) b_o <= d;
endmodule
