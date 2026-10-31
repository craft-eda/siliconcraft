// The reset edge is negedge but the first statement tests the signal as active high.
module ff_rst_polarity (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (rst_n) q <= 4'h0;
    else q <= d;
  end
endmodule
