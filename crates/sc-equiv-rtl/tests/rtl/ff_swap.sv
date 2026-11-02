// Nonblocking assignments: every right side reads the value before the block (IEEE 1800-2023
// 10.4.2), so two registers swap. `ld` loads them; without a reset they start at a free value.
module ff_swap (
    input  logic       clk,
    input  logic       ld,
    input  logic [3:0] a_in,
    input  logic [3:0] b_in,
    output logic [3:0] a,
    output logic [3:0] b
);
  always_ff @(posedge clk) begin
    if (ld) begin
      a <= a_in;
      b <= b_in;
    end else begin
      a <= b;
      b <= a;
    end
  end
endmodule
