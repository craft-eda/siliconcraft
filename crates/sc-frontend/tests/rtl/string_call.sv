// An assignment to a string variable that calls a user function may have effects that the
// frontend does not see, so it is not dropped.
module string_call (
    input  logic [3:0] a,
    output logic [3:0] y
);
  string s;
  function automatic string name(input logic [3:0] v);
    return v[0] ? "odd" : "even";
  endfunction
  always_comb begin
    s = name(a);
    y = a;
  end
endmodule
