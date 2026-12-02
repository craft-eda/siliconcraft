// A `unique case` over three of the four values of its selector and no default: the paths
// where no item matches violate `unique` and the value is undefined (IEEE 1800-2023 12.5.3).
module unique_case_no_match (
    input  logic [1:0] s,
    input  logic [3:0] a,
    input  logic [3:0] b,
    input  logic [3:0] c,
    output logic [3:0] y
);
  always_comb begin
    unique case (s)
      2'd0: y = a;
      2'd1: y = b;
      2'd2: y = c;
    endcase
  end
endmodule
