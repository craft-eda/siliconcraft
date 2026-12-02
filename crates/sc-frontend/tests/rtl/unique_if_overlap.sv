// A `unique if` whose conditions can hold together: the paths where both hold violate
// `unique` and the value is undefined (IEEE 1800-2023 12.4.2). The merge takes the raw
// conditions, with no `and` of a later one with the negation of the earlier ones.
module unique_if_overlap (
    input  logic       en,
    input  logic [1:0] s,
    input  logic [3:0] a,
    input  logic [3:0] b,
    input  logic [3:0] c,
    output logic [3:0] y
);
  always_comb begin
    unique if (en) y = a;
    else if (s == 2'd1) y = b;
    else y = c;
  end
endmodule
