// An index that reads a variable the same concatenation writes: no clause says which value it has.
module comb_dyn_concat_index (
    input  logic [1:0] a,
    input  logic [5:0] d,
    output logic [1:0] i,
    output logic [3:0][3:0] m
);
  always_comb begin
    m = '0;
    i = a;
    {i, m[i]} = d;
  end
endmodule
