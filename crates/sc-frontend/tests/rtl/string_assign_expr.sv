// An assignment inside the value is an effect, so the assignment to the string is not dropped.
module string_assign_expr (
    input  logic [3:0] a,
    output logic [3:0] y
);
  string s;
  int t;
  always_comb begin
    s = $sformatf("%0d", (t = a));
    y = t[3:0];
  end
endmodule
