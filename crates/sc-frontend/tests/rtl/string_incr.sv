// An increment inside the formatted arguments is an effect, so `$swrite` is not dropped.
module string_incr (
    input  logic [3:0] a,
    output logic [3:0] y
);
  string s;
  int t;
  always_comb begin
    t = 0;
    $swrite(s, "%0d", t++);
    y = a;
  end
endmodule
