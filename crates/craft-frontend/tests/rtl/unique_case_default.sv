// The same `unique case` with a default: the paths where no item matches take it, and the
// value is defined for every selector.
module unique_case_default (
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
      default: y = 4'hf;
    endcase
  end
endmodule
