// A string value that decides a hardware output is an error.
module string_read (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y
);
  string s;
  always_comb begin
    s = "go";
    if (s == "go") y = a;
    else y = b;
  end
endmodule
