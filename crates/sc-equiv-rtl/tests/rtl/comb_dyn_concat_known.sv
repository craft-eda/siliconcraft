// As `comb_dyn_concat_index`, with an index that is a constant in front of the assignment: the
// concatenation still gives it another value. The constant evaluation of slang writes `m[2]`,
// Verilator 5.052 writes the element that the new value of `i` names.
module comb_dyn_concat_known (
    input  logic [5:0] d,
    output logic [1:0] i,
    output logic [3:0][3:0] m
);
  always_comb begin
    m = '0;
    i = 2;
    {i, m[i]} = d;
  end
endmodule
