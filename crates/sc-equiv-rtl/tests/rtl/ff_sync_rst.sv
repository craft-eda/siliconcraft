// A synchronous reset: the same `if` without the reset in the event list. The reset is read at
// the clock edge, so it loads at the next step (9.2.2.4); a value that depends on a signal is fine.
module ff_sync_rst (
    input  logic       clk,
    input  logic       rst,
    input  logic       mode,
    input  logic [3:0] d,
    output logic [3:0] q,
    output logic [3:0] r
);
  always_ff @(posedge clk) begin
    if (rst) begin
      q <= 4'h7;
      if (mode) r <= 4'h2;
    end else begin
      q <= d;
      r <= d;
    end
  end
endmodule
