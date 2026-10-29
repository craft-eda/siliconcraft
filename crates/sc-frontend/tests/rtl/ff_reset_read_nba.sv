// A nonblocking assignment does not change what a later statement of the reset branch reads
// (IEEE 1800-2023 10.4.2, page 252): `b` gets the register `a`, not 1, so its reset value is not
// a constant: `RTL0206`.
module ff_reset_read_nba (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] a,
    output logic [3:0] b
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      a <= 4'd1;
      b <= a;
    end else begin
      a <= d;
      b <= d;
    end
  end
endmodule
