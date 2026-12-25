// Two operands of a concatenation that can be the same element: no clause says which is last.
module comb_dyn_concat_two (
    input  logic [1:0] a,
    input  logic [1:0] b,
    input  logic [7:0] d,
    output logic [3:0][3:0] m
);
  always_comb begin
    m = '0;
    {m[a], m[b]} = d;
  end
endmodule
