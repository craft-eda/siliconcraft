// One register without a reset that two outputs read; it loads `d_i` while `ld_i` and not in
// reset.
module run_two_reads (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic ld_i,
    input  logic d_i,
    output logic a_o,
    output logic b_o
);
  logic r;
  always_ff @(posedge clk_i) begin
    if (ld_i && rst_ni) begin
      r <= d_i;
    end
  end
  assign a_o = r;
  assign b_o = r;
endmodule
