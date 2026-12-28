// As `comb_case_wide_selector`, but one value of the selector has no item: -1 is 32'hffffffff and
// 3 is 32'd3, and the zero extension of `s` is never the first.
module comb_case_wide_open (
    input  logic [1:0] s,
    input  logic [7:0] d,
    output logic [3:0] y
);
  always @(*) begin
    case (s)
      0, 1: y = d[3:0];
      2, -1: y = d[7:4];
    endcase
  end
endmodule
