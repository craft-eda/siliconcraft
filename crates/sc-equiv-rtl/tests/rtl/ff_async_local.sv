// Locals with an initial value in front of the reset `if` (IEEE 1800-2023 6.21): assigned at the
// start of each pass of the block, whichever branch it takes.
module ff_async_local (
  input  logic       clk,
  input  logic       rst_n,
  input  logic [3:0] d,
  input  logic       en,
  output logic [3:0] q,
  output logic [3:0] p,
  output logic [3:0] h
);
  localparam logic [3:0] Base = 4'd5;
  always_ff @(posedge clk or negedge rst_n) begin : named
    automatic logic [3:0] sum = d + q;
    automatic logic [3:0] rv = Base ^ 4'd3;
    if (!rst_n) begin
      q <= rv;
      p <= 4'd9;
    end else begin
      if (en) sum = sum + 4'd1;
      q <= sum;
      p <= sum ^ rv;
    end
  end

  always_ff @(posedge clk or negedge rst_n) begin
    automatic logic [3:0] t;
    if (!rst_n) h <= '0;
    else begin
      t = d;
      for (int i = 0; i < 3; i++) t[i+1] = t[i] ^ d[i];
      h <= t;
    end
  end
endmodule
